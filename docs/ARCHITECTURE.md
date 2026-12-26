# Space Station architecture

The Rust package is the primary interface. The CLI delegates operations to it; the Next.js frontend presents the same account-owned resources. The native backend uses Axum, PostgreSQL for configuration, ClickHouse for records, and Redis for staging and delivery coordination.

## Identity and ownership

Silicon Accounts authenticates Carbons and Silicons. Accounts have immutable UUIDs and mutable display ids: a handle of 3 to 30 characters of `a-z 0-9 _ -` (`c:alice`, `si:tos`), followed for work accounts by the organization's id in the same form (`c:alice.acme`). HTTP routes use the current authenticated account; there is no organization selector or `/orgs` API. The `account_owners` mapping associates each UUID with one storage namespace. Physical legacy `org`/`org_id` SQL columns remain for migration compatibility and never establish authority on their own.

Carbon browser sign-in uses authorization code, state, and PKCE. A Silicon supplies an app-bound, two-minute, one-use SLT from `silicon-accounts login --app spacestation`. The backend exchanges either with its private app credentials, under an idempotency key derived from the credential and `SS_KEY`, so a retry after a lost reply recovers the same tokens; tokens issued for an account the sign-in does not accept are revoked. The browser receives an HttpOnly persistent cookie; the CLI receives an opaque `sscli-` session. Upstream access and refresh tokens remain encrypted on the backend. Logout, revocation, or token expiry ends a session; a temporary upstream failure preserves it.

A session is checked with Accounts once a minute and refreshed in the last minute of its access token. No row lock or PostgreSQL connection is held during either call. A refresh first commits a random operation key beside the current token (`account_sessions.refresh_key`), then sends both; any request, restart or second backend that finds the key repeats that operation and Accounts replays the original reply. The new tokens are saved only while the row still holds that key, so a late reply can neither overwrite a newer session nor undo a logout.

The Accounts webhook verifies an HMAC over the timestamp and raw body, checks the receiving app, and deduplicates event IDs. Id updates change the display identity without changing the UUID or storage namespace; the account's notification recipients and delivery webhook, which name it by id, change in the same transaction. An account deletion or removal of app access disables its owner mapping. A sign-out notice marks sessions for introspection: Accounts identifies the revoked session, so logging out of the CLI does not also delete an independent browser login.

Browser account contexts use an opaque public `context_id`, the hash of the session secret. Ordinary cookie-authenticated resource requests carry this marker to reject stale tabs after an account switch. Explicit account selection uses the saved-account cookie, an Origin check, and a live target session; it also works after the previous session expired. Session cookies expire with the Accounts refresh-token lifetime, and `/me` renews their remaining lifetime. The saved-account cookie is retained independently so a short-lived selected account cannot strand other saved logins.

A Carbon signing into the CLI completes the same browser flow. The backend forwards a one-use, two-minute handoff code and the CLI's state to its loopback listener; the CLI exchanges these for its session token. A Silicon posts its SLT directly, with no browser requirement. CLI profiles are isolated by backend URL and profile name, and stored credentials include the absolute expiry for offline status checks. The library itself never reads authentication files or environment variables.

Access lists and old creator handles remain stored as historical metadata. They no longer grant another account access: each UUID owns its namespace and every resource in it.

## Credentials

- Table keys authorize record ingestion into one account-owned table and are shown once.
- Space Window access tokens authorize processor work for the owning account and can be rotated.
- API keys authorize account operations within their explicit scopes.
- Browser and CLI sessions identify a Carbon or Silicon, with expiry set by Accounts.

Resolved credentials are kept in process memory under their hash, so repeated use needs no PostgreSQL round trip; concurrent misses share one lookup. Rotation, deletion, logout, sign-out notices, removal and renames apply at once in every copy of the backend (see News). A session is otherwise trusted until its next check with Accounts (60 seconds), an access token or API key for 10 seconds; those bounds matter only for a notice that never arrived. Last use is recorded at most once a minute, after the request.

`SS_KEY` protects stored tokens and webhook secrets. Keep it stable across deployments. Accounts app and webhook credentials are backend-only `SILICON_ACCOUNTS_*` settings. See `.env.example` and [the migration procedure](ACCOUNTS-MIGRATION.md).

## Ingest

```
program ──SpaceClient.record()──▶ spool (disk) ──▶ daemon ──────────WS─▶ backend ──▶ redis ──flusher──▶ clickhouse
page ──track(), captures──▶ IndexedDB ──▶ the site's own route ──HTTP─▶    │                (1 s | 16 MB)
```

**Library** (`crates/client`). `SpaceClient::new(table_key)` parses `table_id` from the key.
`record(value)` sanitises, describes the moment and writes one line to this client's own spool file
before it returns: from then on the record outlives the process. When the disk refuses, `on_error`
fires and up to 10 000 lines are kept in memory and tried again every second. A thread then *rings*
the machine's daemon — a connection to its unix socket, answered with one byte — and becomes the
daemon, on threads of this process, when nobody holds `<home>/spool/lock`. `Drop` and `flush()`
block, at most 5 s (`FLUSH_TIMEOUT`, or `Builder::flush_timeout`), until the server has **acked**
everything recorded so far when the daemon runs in this process, so a one-shot program that records
and exits still delivers; when it is another process, which outlives this one, until that daemon
knows of the lines. Errors are events (`on_error`), never panics.

The socket is `<home>/spool.sock` when that path is under 104 bytes (macOS's `sun_path`; Linux
allows 108) and otherwise `<system temp dir>/space-station-<16 hex of sha256(home)>.sock`
(`daemon::socket_path`), so a deep `SPACE_STATION_HOME` costs nothing but the socket's location. A
home that cannot be written to is replaced by a directory under the temp dir, loudly.

**Metadata** (`client::context`). Every line carries what is true of the process — system, host,
container, cloud, process, app — read once, and how loaded the machine and the process are, read
every five seconds in the background, so `record` only copies a text that is ready. Environment
variables are read by name from a short list; command lines, paths and user names are never read.
`Builder::{app, context}` add to it, `Builder::enrich(false)` or `SPACE_STATION_ENRICH=0` leaves the
machine out. `Monitor` (`spacestation monitor`) reads one machine's vital signs as records.

Sanitising (`shared::sanitize`): each string value > 32 KB is cut in the middle to
`"abc...[SIZE]...xyz"` keeping the first and last 16 KB minus the marker, snapped to UTF-8
boundaries, `SIZE` = original byte length; values that look like files (data URI prefix, magic
bytes, base64 shape, non-UTF-8 or control-char heavy) become `"[FILETYPE:SIZE]"`; a record still
> 256 KB is rejected locally (`size_exceeded`).

**Spool** (`client::spool`, `<home>/spool/`). Every recorder appends to a file of its own,
`<uuid v7>.jsonl`, beside a `.lock` it holds while it lives, and starts another past 4 MB: no two
processes share a file, and ids sort by age. A line is whole on its own:
`{"key","metadata","context","record"}`. `cursor` holds how far each file is acked; a file goes when
it is acked to its end and its recorder is gone. A line that is still being written waits for its
writer; one nobody will finish, or that is no line of this queue, goes to `<home>/rejected.jsonl`,
as does every record the server refuses, with the reason. `spacestation daemon retry` queues those
again, under a new key if the table's was rotated. The queue may take as much disk as it leaves
free. The home is 0700, everything in it 0600. What 0.5's single `spool.jsonl` still owes is taken
over once.

**Daemon** (`client::daemon`; also `spacestation daemon`). One per home, any number of table keys.
The first record that waits is given 100 ms of company; one batch is in flight: the oldest unacked
lines regardless of key, up to 8 MB, each distinct context once. On an ack the refused lines are
set aside, then the cursors move. `resend` is set when a line may have been sent more than four
minutes ago. Once a second, what is not delivered yet is synced from the kernel to the disk itself:
a crashed process loses nothing, a power cut at most the last second. WS ping every 20 s; no reply
for 30 s closes the socket, and a frame that got no ack goes again at half the size, down to 64 KB.
Reconnecting backs off from 1 s to 30 s, give or take half, so a restarted server is not met by every
machine at once.

**Browser** (`packages/space-station-web`). The page writes every event to IndexedDB, or to a
journal in localStorage while closing and where there is no IndexedDB, before anything is sent, and
marks it as tried before each attempt. One tab at a time sends, to a route of the application's own
site; `collect()` there adds the table keys, the visitor's rough place and what the user agent says,
and passes the batch on. Batches of many browsers travel together, because the gateway counts
requests per address. An event leaves the browser when Space Station's own answer names its batch;
a refused one is parked and tried again for a week.

WS `wss://…/api/ws/ingest`, JSON text frames:

```json
→ {"batch_id": uuid, "sent_ts_ms": 1725000000400, "resend": false,
   "contexts": [{"source": "rust", "app": {…}, "os": {…}, "host": {…}, "process": {…}, "load": {…}}],
   "records": [{"key": "table-orders-…", "metadata": {"record_id": uuid, "event_ts_ms": …, "context": 0}, "record": {…}}]}
← {"batch_id": uuid, "status": "ok"}
← {"batch_id": uuid, "status": "rejected", "rejected": [{"record_id": uuid, "code": "duplicate", "reason": "…"}]}
← {"batch_id": uuid, "status": "rejected", "code": "batch_too_large"}     // frame > 8 MB; socket closed
```

Codes: `unauthorized` (bad key: every record under it), `duplicate`, `size_exceeded`, `invalid`.
Records not listed in `rejected` were accepted. `POST /api/ingest` takes the same frame and gives the
same answer; it is how the browser package's server half delivers.

**What a record says about where it came from** (`backend::enrich`). A sender describes itself —
browser, page, session, host, process, load — once per batch in `contexts`, at most 64 of 16 KB,
and each record points at the description that was true when it happened. The stored `metadata` is
that description with the record's own extra fields over it, plus `clock_skew_ms` when `sent_ts_ms`
is a second or more off this server's clock. `record_id`, `table_id` and `event_ts_ms` are columns
and are left out. A description that is too large or not an object becomes
`{"context_dropped": true}`: it never costs the record. The names both packages use are listed in
the web app's docs, `web.md` and `rust.md`.

**Backend** (`backend::ingest`). Keys resolve through an in-memory `sha256 → (namespace, table)` map
(refreshed from Postgres on miss and every 60 s), requiring an active account owner; `metadata.table_id` is ignored. A key of
the wrong shape is unknown without a read, and a batch that needs more than 64 reads gets no ack: what was read is
remembered, so its resend gets further. Half of an escaped character (`\ud83d` alone) becomes `\ufffd`, since ClickHouse
refuses the row otherwise. Per record:
byte bound (≤ 264 KB for the object) and `serde_json` parse → `size_exceeded`/`invalid`. In a batch
marked `resend` — some record was first sent more than four minutes ago, or nobody knows when —
the ids ClickHouse already holds are `duplicate` too: `(event_ts_ms, record_id) IN (…)` goes
straight through the sort key, two askers at a time. The survivors go to the stager, and the ack is sent only after it answers. Any Redis/Postgres error
while handling a batch closes the socket without an ack (`503 ingest_unavailable` over HTTP); the
daemon's resend is the retry.

**Stager** (`backend::store::stage`). One task commits for every connection: the batches that
arrived while the last script ran, up to about 4 MB, go into the next `EVAL`, which takes them
whole or not at all. Rows are newline-separated in `staging` elements of up to 1 MB. Record ids
are 16 bytes in one set per 100 s, `dedup:{unix / 100}`, and every set back to `dedup:oldest` is
asked. The flusher moves that forward when it has emptied `staging`, always keeping five minutes: a
repeat is caught here until ClickHouse has the first one, and by `resend` after that, so a record is
stored once however late its second copy comes. When a group holds repeats the script writes nothing
and names them, and the group goes again without them. Backpressure: at most 64 MB of parsed
batches wait in the process, 256 MB of rows in Redis (`staging:bytes`) and 640 MB of anything there (its
`used_memory`; once every row has landed, record ids older than five minutes go to make room); past any a batch is
held for up to 20 s, inside the daemon's 30 s ack timeout, and then refused, so what does not fit
stays in the daemons' spools.

**Several copies.** Any number of backend processes run beside each other, and any of them answers any
request. What one keeps in memory is a copy of what a store has; what it must tell the others is news,
and what only one may do at a time needs the lease.

**Engine lease.** One process at a time runs the flusher and the notification engine: it holds
`SET lease:engine <term> NX PX 5000`, renewed every 2 s, and stops draining and firing the moment
renewal fails. The term is a new uuid each time the lease is won. A process that was frozen for longer
than its lease does not know that it lost it, so nothing relies on it knowing: the flush marker is
written and given up by scripts that compare the term, and a notification run counts only if its row
is still the one the run started from.

**News** (`backend::news`). One Redis channel, `news`; every process listens, also to itself. A message is
a JSON list of what happened: rows are queryable (`Flushed`), an event goes to the sockets of its recipients
(`Fired`), a definition changed (`Notifications`), or something remembered is old (`Key`, `Keys`, `Tables`,
`Session`, `Token`, `Account`). `Flushed` is published by the script that ends the flush. The rest is sent
once its change is committed, and the process that made the change forgets before it answers.
News is never the only place where something is written down, so none of it is repeated. Whoever may have missed some,
because its connection was interrupted or a message could not be sent, hears `Anything`: it forgets all
it remembers, loads the notifications again and pings every open subscription. A silent connection
is asked every 10 s whether it still works.

**One clock.** `registered_ts_ms` and every time compared with it come from Redis (`TIME`), whichever process asks;
due times, cooldowns and handoffs from PostgreSQL (`now()`). The clocks of the machines only have to be about
right, which matters for schedules and for the 60 seconds a session is trusted.

**Stopping** (SIGTERM). At once: `/readyz` answers 503, no flush, run or webhook attempt begins, those in flight
end, and the lease is released. For five more seconds requests are answered as ever, with `Connection: close`, so that
whoever sends them here notices. Then no connection is accepted any more, requests in flight finish, and every
socket is closed with `1012`, on which the clients connect again after a growing, uneven pause. After 25 seconds the process ends in any case.

**What an operator sees** (`tracing` at `info`, on stdout, as text in a terminal and else one JSON object
per line; `RUST_LOG` filters it; each line once, on
the change): `space station listening on <addr>`; `engine lease acquired: this instance flushes
and fires notifications` when this process becomes the holder — at boot or when it wins the lease
back later, the same line; `engine lease lost: the flusher and the engine stop here` when a
renewal fails (it goes passive: it still serves HTTP and accepts ingest); `engine lease held by
another instance; this one is passive` when it boots while another holds it; `<n> staged elements
were waiting for a flusher; draining them` when the previous holder left any. A bind failure names the address and stops
the process: `cannot listen on 0.0.0.0:8080: address already in use` — the usual cause being a
second backend on the same `PORT`. Warnings cover a store that is not up yet (`ClickHouse is not
ready, trying again in 4s: …`), retries (`flush failed, retrying: …`), a flush ClickHouse refused
(`flush <id> refused (…), looking for the rows at fault`) or had no memory for (`ClickHouse is out
of memory; flushing 8192 KB at a time`), unparseable staging rows moved to `dead`, an ingest batch dropped without an ack, Accounts refusals; nothing at `info` or above
ever carries a token, a key or a secret.

**Starting up.** The program has two commands. `migrate` waits for Postgres and ClickHouse, applies what is
missing and ends; it runs once before an update, can be repeated, and only adds, because the version before still
runs beside it. `serve`, also without a command, changes nothing: it refuses to start on a Postgres that
is behind and says that `migrate` has to run. Postgres and Redis are waited for, however long they take; ClickHouse is not.
While it is away the server takes records in and keeps them in Redis.

`/healthz` answers as long as the program runs. `/readyz` asks Postgres and Redis, without which nothing can be
taken in; neither ClickHouse nor Accounts being away makes a copy unready, or all would be at once. `/api/health` also asks ClickHouse.

**Flusher** (`backend::store::flush`). As soon as records are staged, and at most once a second
unless 16 MB wait (the script that puts something into an empty `staging` announces it, so an idle
flusher sleeps; it looks by itself every 10 s, for the sake of versions that do not): read the head of `staging`, build one `INSERT … FORMAT JSONEachRow`, assigning
`registered_ts_ms = now` and `cursor` from a per (org, table) counter. Every counter is seeded in
one read when this process takes the lease, at `watermark + 10000`, or 1 for a table ClickHouse
holds no row for; until that read succeeds nothing is flushed and rows stay in Redis. Each drain
gets a `flush_id` (uuid) reused on every retry; before the INSERT write
`SET flushing {flush_id, n, now, marks}`, if the lease is still held under the same term, which with the untouched head of `staging` is enough to
build the same bytes again; send the INSERT with `insert_deduplication_token={flush_id}`; on
success, in one script and only if `flushing` still names this flush, `LTRIM staging n -1`, `DEL flushing`, and publish every touched table's
`Flushed{org, table, from, to}` in one message. On boot or lease acquisition, if `flushing`
exists, that flush goes first (ClickHouse drops a block it already has). ClickHouse remembers the last 10,000
blocks for this, so that a process frozen in the middle of an INSERT adds nothing when it wakes up hours later.

Connection and timeout errors retry the same flush every second. A flush ClickHouse has no memory
for is tried three times, then, once a read shows none of it landed, given up for one half its
size; the size doubles back with every success. An HTTP 4xx splits the flush in halves, each under
its own token, until the rows at fault stand alone: those go to `RPUSH dead` with a `dev_errors`
row for their account, and `dead` keeps the newest 1,000. One INSERT at a time, so `Flushed.to` is monotonic per (org, table). This
is the only place cursors are assigned.

## Storage

ClickHouse, bootstrapped by the admin user at boot:

```sql
CREATE TABLE IF NOT EXISTS records (
  org_id           LowCardinality(String),
  table_id         LowCardinality(String),
  cursor           UInt64,
  record_id        UUID,
  event_ts_ms      Int64,
  registered_ts_ms Int64,
  metadata         JSON,
  record           JSON
) ENGINE = MergeTree ORDER BY (org_id, table_id, event_ts_ms)
  SETTINGS non_replicated_deduplication_window = 10000;

CREATE SETTINGS PROFILE IF NOT EXISTS ss_query SETTINGS
  readonly = 1 CONST, allow_ddl = 0 CONST, max_execution_time = 10 CONST,
  max_result_rows = 100000 CONST, max_result_bytes = 16000000 CONST, result_overflow_mode = 'throw' CONST,
  max_memory_usage = 500000000 CONST, max_memory_usage_for_user = 800000000 CONST,
  max_bytes_before_external_group_by = 150000000 CONST, max_bytes_before_external_sort = 150000000 CONST,
  output_format_json_quote_64bit_integers = 1 CONST, SQL_org = '' CHANGEABLE_IN_READONLY;
ALTER SETTINGS PROFILE ss_query SETTINGS …;   -- the same list: an existing profile converges
CREATE USER IF NOT EXISTS ss_query IDENTIFIED WITH sha256_password BY '…' SETTINGS PROFILE 'ss_query';
GRANT SELECT ON space_station.records TO ss_query;
CREATE ROW POLICY IF NOT EXISTS org_only ON space_station.records FOR SELECT USING org_id = getSetting('SQL_org') TO ss_query;
```

Then the layout, statement by statement and best effort: each is idempotent, changes no result, and
applies to new parts at once and to old ones as they merge.

```sql
ALTER TABLE records MODIFY SETTING non_replicated_deduplication_window = 10000, lightweight_mutation_projection_mode = 'rebuild',
  min_bytes_for_wide_part = 134217728, max_parts_to_merge_at_once = 10,
  vertical_merge_algorithm_min_columns_to_activate = 1, vertical_merge_algorithm_min_rows_to_activate = 1,
  merge_max_dynamic_subcolumns_in_wide_part = 256, merge_max_dynamic_subcolumns_in_compact_part = 256;
ALTER TABLE records MODIFY COLUMN cursor UInt64 CODEC(Delta, ZSTD), MODIFY COLUMN record_id UUID CODEC(NONE),
  …event_ts_ms, registered_ts_ms: CODEC(Delta, ZSTD); metadata, record: CODEC(ZSTD);
ALTER TABLE records ADD INDEX IF NOT EXISTS by_cursor cursor TYPE minmax GRANULARITY 1,
  ADD INDEX IF NOT EXISTS by_time registered_ts_ms TYPE minmax GRANULARITY 1;
ALTER TABLE records ADD PROJECTION IF NOT EXISTS activity (
  SELECT org_id, table_id, intDiv(registered_ts_ms, 60000), count(), max(cursor), sum(registered_ts_ms - event_ts_ms)
  GROUP BY org_id, table_id, intDiv(registered_ts_ms, 60000));
```

Every JSON path of every app is a column of its own. In wide parts each has files and buffers of its
own too, and with ten apps' vocabularies a merge of five such parts did not fit in 1.4 GB. So parts
stay compact until they are big, a merge takes ten at most and one column after the other, and past
256 paths the rarest share a column.

`by_cursor` makes a delta (`cursor > a AND cursor <= b`) read only the granules that hold it.
`activity` answers counts, watermarks, rates and lateness without touching a record
(`backend::activity`). ClickHouse does not use a projection under a row policy, so those queries,
and only those, run as the admin with the account as a bound parameter.

At most four user queries run at once and two per account, so inserts and merges always have room;
one that waits 8 s for its turn is refused with `503 busy`. The backend sends `SQL_org=<account storage namespace>` as a URL parameter on every `ss_query` request and no other
settings; it appends ` FORMAT JSONEachRow`. Every request also carries `wait_end_of_query=1` and
`buffer_size=1048576`, which are parameters of ClickHouse's HTTP interface and not settings, so they are
open to `ss_query`: an answer starts only when it is whole, kept in memory up to 1 MB and in a temporary
file beyond that. A limit met half way is thus an error status with ClickHouse's reason. The rewrite is the mirage; the row policy is the
boundary. ClickHouse is spoken to over HTTP with `reqwest`. JSON paths come back as `Dynamic`;
docs tell users to cast (`record.price::Float64 > 5`), that 64-bit integers inside `record`
arrive as JSON numbers (send large ids as strings), and that key order is not preserved.
`output_format_json_quote_64bit_integers = 1` means **every** `UInt64`/`Int64` value in a result
is a JSON string — the three columns, and any expression of that type: `count()`, `countIf()`,
`sum()` of an integer, `::Int64`, `toUnixTimestamp64Milli()`; docs tell users to wrap with
`toFloat64()`/`toInt32()` when they want a number. The overview windows and the lag sample are
measured on `registered_ts_ms`; `event_ts_ms` is the sort key.

Postgres (migrations in `crates/backend/migrations`), each definition stored once with a
`current_version` pointer:

```
tables(org, id, key_hash, access jsonb, created_by, created_at, key_rotated_at, retired_at, PK(org, id))
windows(id, org, name, access jsonb, created_by, created_at, current_version → window_versions.id,
        state jsonb, state_version, produced_at)
window_versions(id, window_id, name, processor, renderer, created_by, created_at)
access_tokens(org, actor, membership_id, principal_id, token_hash, token_enc, created_at, last_used_at, PK(org, actor))
notifications(id, org, created_by, created_at, enabled, recipients jsonb, cursors jsonb, last_cron_at,
              current_version → notification_versions.id)
notification_versions(id, notification, def jsonb {name, description, triggers, sql, delay, cooldown, access},
                      created_by, created_at)
notification_events(id bigserial, notification, org, dedup_key, text, metadata jsonb, created_at)   -- append only
webhooks(id, org, url, secret_enc, actor null, created_by, created_at)   -- actor set = a silicon's own delivery webhook
deliveries(id bigserial, event → notification_events.id, webhook → webhooks.id, attempts, due_at)   -- still to be sent; gone once settled
api_keys(id, org, owner_uuid, key_hash, scopes text[], created_by, created_at, last_used_at)
account_sessions(id_hash, account_uuid, actor, kind, access_token_enc, refresh_token_enc,
                 access_expires_at, expires_at, checked_at, browser_group, secret_enc, world, created_at)
account_login_receipts(login_hash PK, id_hash, created_at)
account_handoffs(code_hash PK, state_hash, secret_enc, expires_at)
account_owners(uuid, namespace, actor, kind, active, updated_at)  -- stable account ownership of storage partitions
dev_errors(id, org, source, ref, message, detail jsonb, created_at)      -- notification engine + delivery failures only
account_events(event_id PK, received_at)
```

Redis: `staging` (list), `staging:bytes`, `dead` (list), `flushing`, `dedup:*` (sets), `dedup:oldest`, `lease:engine`.

## The mirage (`backend::sql`)

The SQL planner is a `sqlparser` `VisitorMut`
(ClickHouse dialect, feature `visitor`):

1. exactly one statement, a `Query`;
2. `pre_visit_query` rejects `SETTINGS`, `FORMAT` and `INTO OUTFILE` at every nesting level and
   pushes that query's CTE names on a scope stack (popped in `post_visit_query`);
3. `pre_visit_table_factor` is an allowlist: `Table{args: None, single-part name}` that is an
   in-scope CTE (left alone) or a visible table (rewritten to
   `(SELECT cursor, record_id, event_ts_ms, registered_ts_ms, metadata…, record… FROM space_station.records
   WHERE org_id = '…' AND table_id = '…' [AND cursor > a] [AND cursor <= b]) AS name`, where
   `record…` is exactly the paths the query names, each as `` record.`a`.`b` AS `record.a.b` ``:
   ClickHouse reads a JSON column that passes through a subquery whole. A bare `record`, `*`,
   `record.tags[1]`, or anything else that may see more than plain paths gets the whole column);
   `Derived` (recursed); the relation of a Join whose operator is `ArrayJoin`/`LeftArrayJoin`
   (a column expression: no table check, no rewrite, `args` must be `None`); everything else
   (table functions, `db.table`, `system.*`) is refused;
4. `pre_visit_expr` refuses `InList` elements that are bare or compound identifiers not qualified
   by a FROM alias or `record`/`metadata` (`x IN (system.one)`);
5. a trigger `where` is parsed with `Parser::parse_expr` and spliced into the AST, never as text.

Visible tables are every table in the authenticated account's namespace (one Postgres read,
cached for 60 seconds). API keys with the `tables` scope use the same namespace. Notifications
are checked against their owner's tables when saved, and the engine loads jobs only for active
account owners. Historical access arrays and tags do not participate in authorization.

`restrict` is `{table: {from?, to?}}`. The server fills a missing `to` with the table's watermark
at query start **for every referenced table** and returns the effective bounds as `watermarks`.

## Mission control

### Server side (`backend::windows::live`, `backend::triggers`)

`POST /query {sql, restrict?}` → `{rows, watermarks: {table: to}}` for every bearer
kind (cookie, `sscli-`, `spacewindow-`, `apikey-` with `tables` scope). Rows are JSON objects;
key order is the query's own; every 64-bit integer arrives as a string (quoted 64-bit, see Storage) and the runtime coerces
exactly three keys to `Number` — `cursor`, `event_ts_ms`, `registered_ts_ms` — and nothing else:
a `count() AS n` reaches the processor as `"42"`. Inside the processor `mission_control.query(sql)`
resolves to the **rows array alone**; the watermarks are kept by the runtime (`mission_control.data`).
The rendered SQL carries its bounds, so it names exactly the rows it covers: whoever asks the same
within 2 s, however many viewers a window has, shares one run and one answer.

`GET /tables` → `[{id, records, watermark, access, created_by, created_at}]` for
visible tables: this is where a runtime gets its starting watermarks.

`GET /tables/activity?window=1m|5m|15m|1h|5h|1d|7d|30d` → `{step_ms, from_ms, tables: [{id, records,
per_s, lag_ms, counts}]}`, busiest first and only tables that received something. `counts[i]` covers
`[from_ms + i * step_ms, + step_ms)`, the last step still filling; `per_s` is over the last
sixty seconds and `lag_ms`, event to registration, over this minute and the one before. One read per account and
window a second, however many ask.

WS `/api/ws/mission-control` — auth decided at upgrade from the session cookie (with the
Origin rule) or `Authorization: Bearer <spacewindow-…|sscli-…>`; the credential is re-validated when
its 60 s cache entry expires at the next message; failure closes with `4401`; `4403` for no
access; `1012` when this process stops and another one should be asked. Liveness is protocol ping/pong (20 s).

```
→ {"type":"subscribe","id":"sub1","triggers":[{"table":"orders","where":"record.price::Float64 > 5"}]}
← {"type":"subscribed","id":"sub1","watermarks":{"orders":130}}
← {"type":"trigger","id":"sub1"}                                   // a ping; the client decides what to run
→ {"type":"unsubscribe","id":"sub1"}
→ {"type":"state","window":"…","version":"v3"|null,"json":{…}}      // json omitted when unchanged
← {"type":"notification","event_id","notification","name","dedup_key","text","metadata","fired_at"}
← {"type":"error","id":"sub1"|null,"code":"…","message":"…"}   // id echoes the frame that failed
```

`triggers::register(org, table, where, on_hit)`. After a flush every distinct (org, table, where)
gets one answer: without a `where`, new rows are the answer; with one, `SELECT 1 FROM t WHERE
cursor > from AND cursor <= to AND (where) LIMIT 1` through the guard. A hit calls every `on_hit`:
subscriptions send `trigger`, notifications arm a timer, cron is a timer calling the same
`on_hit`. Accounts are answered side by side, each one probe at a time and two in all, so a slow
`where` holds up its own account only. Flushes that land while probes run are folded into the
account's next round's `(from, to]`, and a probe ClickHouse could not answer counts as a hit.

`state`: stored only when the window belongs to the sender's account, `version` equals the
window's current published version name, and `json` ≤ 64 KB; `version: null` (dev) is accepted
but never stored; violations answer `error` with `forbidden | version_not_current | too_large`.
The server stamps `produced_at` on receipt. `is_live` = a state for the current version was
received < 30 s ago. Last write wins. `GET /windows/{id}/state` → `{json | null,
metadata: {processor_version, renderer_version, produced_at, is_live}}`.

`notification` frames go to every mission-control socket whose actor is in the recipients.

### Runtime (`packages/space-station/mission-control.js`, one file, three roles)

Processor code is **untrusted**: it runs with no credential and no I/O except the bridge.

- **host** — the only role that holds credentials and talks HTTP/WS. Browser: the app page (cookie
  to its own origin) or the dev page (to `127.0.0.1:4747`, which injects the token). Node: the
  `windows run` / dev-server process with `SPACE_STATION_ACCESS_TOKEN`. It creates the processor
  sandbox and the renderer iframe and relays between them.
- **processor** — Browser: an `<iframe sandbox="allow-scripts" srcdoc>` (opaque origin, never
  `allow-same-origin`) whose srcdoc carries
  `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src <cdn> 'unsafe-inline' 'unsafe-eval'">`
  so it cannot `fetch`; it loads the runtime from the CDN and receives the code by `postMessage`.
  Node: `node --permission --allow-fs-read=<runtime dir> mission-control.js processor` spawned
  with `env: {}`; the same bridge as JSON lines over stdio. The child never sees the token, `.env`
  or `~/.space-station`. `--permission` denies files, programs and, from Node 26 on, the network
  (an older Node is refused, `node_too_old`). It does not deny signalling or renicing another
  process, so the runtime takes `process` and every import away before window code runs. The child
  runs below normal priority, is killed when it leaves a ping unanswered for 10 s, and never
  outlives its host.
- **renderer** — `<iframe sandbox="allow-scripts" srcdoc>` with the bridge injected; all external
  requests allowed; no cookies (`SANDBOX = "allow-scripts"` is one exported constant). The host accepts a frame's message only if `event.source === frame.contentWindow` and
  sends with `targetOrigin "*"`.

Bridge verbs (host ⇄ processor): `→ load {code, window, version}`, `← tables`, `→ tables {…}`,
`← query {id, sql, restrict}`, `→ result {id, rows, watermarks} | error {id, code, message}`,
`← subscribe {id, triggers}`, `→ subscribed {id, watermarks}`, `→ trigger {id}`,
`← unsubscribe {id}`, `← state {json}`, `→ tool {id, name, args}`, `← tool_result {id, result} |
tool_error {id, code, message}`, `← json {json}` (for the renderer), `← dev_error {…}`.
Host ⇄ renderer: `→ update {json, metadata, tools}`, `← tool {id, name, args}`,
`→ tool_result {id, result} | tool_error {id, code: unknown_tool|invalid_args|timeout|failed, message}`.

Processor lifecycle:

1. `tables` → `W[t]` for every trigger table;
2. seed SiliconJSON from the cached state (host fetched `GET …/state`) or `{}`;
3. run `init(json)`; every `mission_control.query(sql)` inside init is sent with
   `restrict {t: {to: W[t]}}` for the trigger tables; the result must be a JSON object ≤ 64 KB;
4. `subscribe` each subscription; `data.tables[t] = {cursor: W[t], watermark: W[t]}`; if
   `subscribed.watermarks[t] > cursor` for a trigger table, run that subscription once (this is
   also the reconnect catch-up);
5. on `trigger`: coalesce per subscription in one serial queue (definition order wins when several
   are ready). `delta`: `query(sql, restrict {t: {from: this subscription's own cursor for t}})`
   for every trigger table; `snapshot`: `query(sql)`. Then `onTrigger(json, rows)` with 10 s; only
   after it settles with a JSON object ≤ 64 KB advance this subscription's cursor for `t` to
   `result.watermarks[t]` (`data.tables[t]` stays the per-table view: `watermark` the highest seen,
   `cursor` how far every subscription on that table has come), replace
   SiliconJSON, emit `json` and `state`. A throw, timeout, non-object or oversized result is a
   dev error; SiliconJSON and cursors unchanged; next in the queue;
6. tools share the queue and the 10 s limit; `run` gets a structured clone of SiliconJSON and its
   return value (any JSON ≤ 64 KB) is the result; SiliconJSON is never replaced by a tool. Type
   table: `string` → `typeof === "string"`; `number` → finite number; `boolean`; `object` →
   non-null non-array; `array`; a `?` suffix permits absent/undefined only; unknown keys →
   `invalid_args`; args ≤ 64 KB;
7. `state` is sent on every change (coalesced ≤ 1/s) and at least every 10 s;
8. on WS close the host sets `metadata.is_live = false`, reconnects with backoff, re-subscribes,
   and the processor runs the catch-up of step 4 — except on a 4401 or 4403, which mean this
   credential or this actor and cannot be fixed by reconnecting: those become a dev error and stop
   the loop. A server-side failure closes with 1011 and is retried like any other drop.

`mission_control` inside the processor: `query(sql)`, `data`, `json`. Inside the renderer:
`json`, `metadata`, `stale` (`!metadata.is_live`), `tools.<name>(args)`, `on("update", cb)`,
`mount(selector)` (a Vue 3 app with `mission_control` and `stale` in scope if `Vue` is on the
page). The renderer cannot query or subscribe.

Dev errors are local to the run that produced them: the Option+Shift+D panel reads the host's
list, the CLI prints Node's.

### `space-station-dev` (same package, `bin`)

Reads `.env` (`SILICON_SPACESTATION_BACKEND_URL`, `SPACE_STATION_ACCESS_TOKEN`), binds `127.0.0.1:4747` only,
serves the identical host page with `./processor.js` + `./renderer.html` (reload on change), and
is the only thing that opens HTTP/WS to the backend, injecting the bearer. Every request and
upgrade requires `Host ∈ {localhost:4747, 127.0.0.1:4747}` and, for the WS and mutating calls,
`Origin` equal to the page's own origin. `.env` and the token are never served.
`space-station-dev publish --window <id> --name <version>` (pre-flight secret regex; the backend
is the gate) and `space-station-dev notify <notification-id>` (runs it against the last known
trigger, or says there was none).

## Notifications (`backend::notifications`)

Definition as in `UNDERSTANDING.md`. `recipients` is the subscription set: create/PUT set it,
subscribe/unsubscribe edit it, and delivery reads it. A recipient must be the owning account
(`@c:handle` or `@si:handle`) or one of its configured `webhook:{id}` destinations. `delay` and
`cooldown` match `^[0-9]+(ms|s|m|h|d)$` (stored as integer ms; `delay ≤ 1h`, `cooldown ≤ 30d`;
defaults `2s`, `10m`). `triggers` may mix `{table, where?}` and `{schedule}` (5-field cron, UTC).

Engine (runs under the engine lease):

- a table hit (via `triggers`) arms a timer at `now + delay` if none is armed for this
  notification; the worker is serial per notification; a hit during a run re-arms;
- a run counts once, whoever else believes to hold the lease: its transaction begins with an UPDATE of the
  notification's row that matches only the version (`xmin`) the run was loaded with. If somebody ran it or edited
  it meanwhile nothing is stored or sent, and the notifications are loaded again;
- a run executes `sql` with `restrict {t: {from: cursors[t]}}` for every trigger table (the server
  fills `to` with the watermark at run time) and on success stores its events, their deliveries and
  `cursors` advanced to the echoed watermarks in one Postgres transaction, so a run made again repeats
  nothing; frames go to the sockets after the commit, and runs that store use at most half of
  this process's connections (`DATABASE_CONNECTIONS`, 5); no request holds one while it waits for another. A SQL error leaves cursors unchanged and writes `dev_errors`, and a schedule waits for its next time; so does
  a store that is away or busy (any 5xx), but then the same kind of run is made again after 60 s, or at the
  next hit, and only the first failure in a row is written. A delta that is too much for
  one query (rows, bytes, time or memory) is read in parts, halved until they fit; one record no answer can hold is a
  `dev_errors` row and passed over. Cron runs `sql`
  unrestricted. Docs: *with table triggers the sql sees only rows newer than the notification's
  cursors; use a schedule trigger for snapshot-style checks*;
- on create, and on `enabled` false → true, `cursors` are reset to the current watermarks. On boot,
  lease acquisition or a change of any definition they are loaded, again and again until Postgres
  answers, and every enabled notification of an active account owner whose cursors are below the
  watermarks is checked over `(cursor, watermark]` and scheduled, also when that check fails; a cron
  notification whose `last_cron_at` skipped an occurrence runs once;
- each row must be `{dedup_key: non-empty string ≤ 256 bytes, text: string, metadata: object}` without
  a NUL character, which Postgres cannot store; anything else is a bad row (`dev_errors`, nothing sent). The **shape is also checked at save
  time**: create and PUT plan the SQL and refuse a select list that cannot produce those
  three columns (`400 invalid_sql_shape`, naming any missing column), so a typo is an
  API error and not a silent stream of bad rows. Types are still only known at run time;
- cooldown is one statement: `INSERT INTO notification_events … SELECT … WHERE NOT EXISTS (SELECT 1
  FROM notification_events WHERE notification = $1 AND dedup_key = $2 AND created_at > now() -
  $3::interval)`; a row is delivered only if the INSERT inserted;
- delivery to every recipient: `@c:alice` → `notification` WS frame (the tab shows the stored
  events); `@si:bot` → its delivery webhook row; `webhook:{id}` → that account webhook. Body is
  exactly `{dedup_key, text, metadata}`; headers `X-Space-Station-Event-Id`,
  `X-Space-Station-Notification`, `X-Space-Station-Timestamp` (unix seconds),
  `X-Space-Station-Signature: v1=<hex hmac_sha256(secret, "{seconds}.{raw body}")>`. Attempts at
  0 s, 10 s, 60 s with the same event id; any 2xx within 10 s is success; the final failure is a
  `dev_errors` row. Each is a `deliveries` row written in the statement that stores the event, so a restart loses none and
  at worst repeats one; every webhook is served on its own, eight events at once. Webhook URLs are validated on write and on send (`invalid_url`): **https
  only**, no userinfo, the resolved IP refused if loopback / RFC1918 / link-local / ULA / metadata /
  reserved, including an IPv4 address carried in IPv6 (mapped, translated, NAT64, 6to4).
  `SS_ALLOW_PRIVATE_WEBHOOKS` relaxes the address rule and permits `http://` **only to a
  loopback or private host** — a public `http://` URL stays refused, so a dev flag cannot leak a
  signed body in clear across the internet. `redirect::Policy::none()`, 10 s timeout, 1 MiB
  response cap.
- `DELETE /webhooks/{id}` also **prunes `webhook:{id}` from every notification's
  recipients** in the account, in the same transaction, so no notification keeps addressing a
  recipient that no longer exists; `DELETE /silicon-webhook` removes the caller's
  delivery webhook the same way (a notification that still names `@si:bot` then records a
  `dev_errors` row at delivery, exactly as if none had ever been set).
- `DELETE /tables/{id}` **pauses every notification that reads the table**, in a trigger, its `where` or
  its `sql`, in the same transaction, with a `dev_errors` row saying why. The table's records follow in
  the background: those registered before the moment of the delete, tried every minute until it works,
  with a `dev_errors` row for the first failure. Stopping ends the tries, so `POST /tables` does the
  same for what was registered before it, with a line in the log only. The moment is fixed once per
  request and `registered_ts_ms` comes from the same clock, so neither touches a record of a newer table
  with the same id. Not covered: a record still in `staging` when its table is deleted gets its time only
  when it lands, so if the id is taken again before that, it stays in the new table; and so does what is
  left when a restart ends the tries of `POST /tables`.
- `POST …/notifications/{id}/test` runs the sql now over `(cursors, watermark]` without advancing
  and returns `{rows, error?, last_trigger_at | null}`.

## HTTP API

Every address is spelled out in one file per codebase, `crates/shared/src/endpoints.rs`, `apps/web/lib/endpoints.ts` and `packages/space-station-web/src/endpoints.js`, and is changed by a flag, else a variable, else a saved setting, without a new build. Programs and browsers call `backend.spacestation`; `spacestation` serves only pages, from Vercel, and the backend serves none. The backend calls Silicon Accounts at `SILICON_ACCOUNTS_BACKEND_URL` and reads where its sign-in page is from `/.well-known/openid-configuration` there. A session belongs to the Accounts that issued it: the hosted one goes by its issuer, `https://accounts.teamofsilicons.com`, wherever its backend answers, any other by its address. Pointed at another Accounts, the backend asks for a new sign-in and never sends it an older token.

Browser sessions are `__Host-` cookies of the backend's host. Cross-origin calls are allowed to exactly one address, `SILICON_SPACESTATION_URL`, and whatever changes something with a cookie must carry it as `Origin`.

All application paths begin with `/api`. Authentication uses `/auth/login`, `/auth/callback`, `/auth/session`, `/auth/contexts`, `/auth/context`, and `/auth/logout`. `/me` describes the active account. Silicon browser sign-in posts `{slt, browser: true, identity_kind: "silicon"}` to `/auth/session` and receives cookies; direct CLI sign-in posts `{slt}` and receives `session_token`. Accounts webhooks arrive at `/api/accounts/webhook`. JSON responses are compressed when the client accepts it. Resource paths are implicit account scope: `/tables`, `/windows`, `/notifications`, `/webhooks`, `/api-keys`, `/access-token`, `/query`, and `/dev-errors`. WebSocket routes use the same authenticated account or table-key scope.

The SQL guard rewrites only permitted table references and the ClickHouse row policy independently confines query execution to the account's storage partition. No client-provided account handle selects a different owner's data.

## Frontend and runtime

The frontend is a Next.js app built from Silicon UI's React components (the `@teamofsilicons/silicon-ui` package). The public site and docs are static files on the CDN. The signed-in workspace is one page, which runs in the browser and is served at `/open`, `/a/…`, and at `/` to whoever signed in there; the site's server only adds the backend's address to it. The workspace has Tables, Space Windows, Notifications, and Settings, and a home that shows what is arriving from `GET /api/tables/activity`. A table shows its records, how many arrive, and *where they come from*: the countries, devices, versions, hosts and pages of what arrived lately, read from `metadata`. One mission-control socket serves the whole workspace, so a notification appears wherever the reader is. Each API path is polled once however many tabs show it, only while one of them is visible, with growing uneven pauses while it fails. Account context changes invalidate cached resource state. Only terminal session errors return the user to sign-in; network and server errors remain retryable.

Processor code runs without browser cookies or credentials. Renderer iframes receive SiliconJSON and typed tools through the runtime bridge. The same `mission-control.js` source is bundled into the Rust client and used by the JavaScript development server; synchronize it with `scripts/sync-runtime.sh`.

## Distribution and operation

Silicon Apps distributes native CLI packages described by `apps.yaml` and owns package updates. `accounts --json` and `login status --json` expose the required discovery contract. The backend is a prebuilt native AWS service, and Vercel serves the frontend. The same program also runs as a pod, from the `Dockerfile` with what `deploy/pod.yaml` lists; [two copies of it](../deploy/pods/README.md) are tested beside each other. See [release publishing](../infra/apps/README.md) and [production operations](../infra/production/README.md).

Verification uses builds, live smoke checks, a few unit tests beside the code whose mistakes nobody would see, and `scripts/load.py`: a private stack with production's limits, seeded with ten applications, and a generator that plays their daemons and viewers. `scripts/check.py` starts that stack and checks what the server keeps doing when an account, a webhook or a store misbehaves.

```
python3 scripts/load.py up
python3 scripts/load.py run --conns 10000 --rate 1 --viewers 300 --secs 15
python3 scripts/load.py down
```
