# space-station-backend

Last updated: 2026-12-26

The Space Station server: one Rust program (axum on tokio) that answers everything under `/api`. The website, the
`spacestation` command, the Rust library, the ingest daemons, running Space Windows and other sites' collector routes
call it. Silicon Accounts calls its webhook. It is not published as a crate; production runs one prebuilt executable.
Any number of copies can run beside each other; see [pods](../../deploy/pods/README.md).

The reasons behind the design are in [the architecture](../../docs/ARCHITECTURE.md). This page says where things happen.

## How it works

**Start.** `src/main.rs` reads the settings (`src/config.rs`) and runs one of two commands. `migrate` runs the numbered
SQL files in `migrations/` and prepares ClickHouse, once before an update. `serve`, also without a command, calls
`App::start` in `src/lib.rs`: that waits for PostgreSQL and Redis, checks that `migrate` ran, competes for the engine
lease, and serves. On SIGTERM it finishes what is in progress, gives the lease back and tells open sockets to connect again.

**Several copies.** `news.rs` tells all of them what one did: records landed, an event for open sockets, a changed
notification, a credential that is over. Only the copy with the lease flushes and runs notifications.

**A record comes in** (`/ws/ingest` from daemons, `POST /ingest` from web servers):

1. `ingest.rs` finds the table of each key, checks the size and shape of each record, and `enrich.rs` adds what is
   known about the sender.
2. `store/stage.rs` puts the records in the Redis list `staging`, dropping ids seen in the last five minutes. Only then
   is the batch acknowledged. When Redis is full or away there is no acknowledgement, and the sender tries again.
3. `store/flush.rs` moves them to ClickHouse at most once a second, or 16 MB at a time. It is the only place that gives
   a record its cursor. Rows ClickHouse refuses go to the Redis list `dead`, which keeps the last 1,000.
4. `triggers.rs` tells whoever waits for that table: open Space Windows (`live.rs`) and notifications
   (`notifications/engine.rs`, which `notifications/deliver.rs` sends to browsers and webhooks).

**A query** (`POST /query`): `sql/mod.rs` accepts one SELECT, allows only the account's own tables, and rewrites their
names to the one real ClickHouse table. `query.rs` runs it as the read-only user `ss_query`, whose row policy limits it
to the account a second time. The limits are 10 seconds, 100,000 rows and 16 MB.

**Who is asking** (`http/auth.rs`): a browser cookie, or a bearer that starts with `sscli-` (a terminal session),
`spacewindow-` (an access token) or `apikey-`. `accounts/session.rs` does sign-in and keeps the Accounts tokens,
encrypted. `accounts/client.rs` is the only code that calls Accounts.

## Routes

All under `/api`, except `/healthz` (the program runs) and `/readyz` (PostgreSQL and Redis answer, and it is not
stopping). There is no OpenAPI file; requests and answers are described in [the HTTP docs](../../apps/web/docs/api.md).

| Route | What it does | File in `src/` |
|---|---|---|
| `/health` | Whether all three stores answer | `http/mod.rs` |
| `/auth/login`, `/callback`, `/session`, `/logout`, `/contexts`, `/context` | Sign-in and saved accounts | `accounts/session.rs` |
| `/me` | Who the credential belongs to | `http/auth.rs` |
| `/accounts/webhook` | Signed news from Silicon Accounts | `accounts/webhook.rs` |
| `/ws/ingest`, `/ingest` | Records in | `ingest.rs` |
| `/tables…` | Tables, their keys, counts and activity | `tables.rs`, `activity.rs` |
| `/query` | Read-only SQL | `query.rs` |
| `/windows…` | Space Windows, versions and last state | `windows.rs` |
| `/ws/mission-control` | Live socket of windows and notifications | `live.rs` |
| `/notifications…` | Definitions, events, subscribing, test runs | `notifications/mod.rs` |
| `/webhooks…`, `/silicon-webhook` | Where notifications are delivered | `webhooks.rs` |
| `/access-token…`, `/api-keys…` | Credentials of the account | `tokens.rs` |
| `/dev-errors` | What went wrong in the account's own SQL and deliveries | `dev_errors.rs` |

## Run and test

```sh
python3 scripts/dev.py start                 # databases, backend on 8080 and website on 3000
cargo test -p space-station-backend          # needs no database
python3 scripts/check.py                     # a private server with real stores, about five minutes
deploy/pods/two-copies.sh                    # two copies of the image, with Docker, about six minutes
```

`examples/load.rs` is the load generator that `scripts/load.py` runs. See [the scripts](../../scripts/README.md).

## Settings

`src/config.rs` is the only file that reads them: from the environment, and in a debug build also from `.env` in the
working folder.
[`.env.example`](../../.env.example) has working local values.

| Name | Meaning |
|---|---|
| `SILICON_SPACESTATION_URL` | Address of the website, the only one whose scripts may call with the session cookie |
| `SILICON_SPACESTATION_BACKEND_URL` | Address of this server, as browsers and Accounts reach it |
| `SILICON_ACCOUNTS_BACKEND_URL` | The Silicon Accounts to use. Its sign-in page is read from there |
| `SS_KEY` | 64 hex characters that encrypt stored tokens and webhook secrets. Losing it loses them |
| `DATABASE_URL`, `REDIS_URL`, `CLICKHOUSE_URL` | The three stores |
| `DATABASE_CONNECTIONS` | The most connections one copy has to PostgreSQL, 5 unless set |
| `CLICKHOUSE_QUERY_PASSWORD` | Password the server gives the read-only user `ss_query` |
| `SILICON_ACCOUNTS_APP_ID`, `_APP_SECRET`, `_WEBHOOK_SECRET` | This app at Silicon Accounts |
| `SILICON_ACCOUNTS_WEBHOOK_SECRET_PREVIOUS` | The old webhook secret, while it is being replaced |
| `PORT` | 8080 unless set |
| `TOKIO_WORKER_THREADS` | Threads that answer requests, 2 unless set |
| `SS_ALLOW_PRIVATE_WEBHOOKS` | Development only: allows webhooks on private networks |

The three addresses are also flags: `--spacestation-url`, `--spacestation-backend-url`, `--accounts-backend-url`. Their
defaults are in `crates/shared/src/endpoints.rs`. `RUST_LOG` sets how much is logged.

## Where data is kept

- **PostgreSQL**: accounts, sessions, tables, windows, notifications, webhooks, keys and waiting deliveries. Keys are
  stored as hashes; what must be shown or used again is encrypted.
- **ClickHouse**: the records, all accounts in one table, `space_station.records`.
- **Redis**: records on their way to ClickHouse, recently seen ids, and the lease. It must be durable (append-only
  file): a record here is already acknowledged.

## Things that surprise people

- Columns called `org` or `namespace` hold an account's partition, normally its UUID. There are no organizations.
- Only one copy flushes and sends notifications: the one that holds the lease. The others still take records and
  answer queries.
- The server does not start before `migrate` ran for its version. It says so.
- `/health` fails when ClickHouse is away, but records are still accepted and wait in Redis.
- The ClickHouse database must exist and be named `space_station`. The server makes everything inside it.
- Another Accounts (not another address of the hosted one) asks everybody to sign in again. Their tables and records stay.
- The server does not start when only an old setting name is set, such as `SS_ORIGIN`. It says the new name.
- Never edit an old migration. The server checks them against what was applied and will not start.
- A signed-out session can work for up to 60 seconds if the notice from Accounts never arrived.
