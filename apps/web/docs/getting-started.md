# Getting started

Space Station takes JSON records for a **table** owned by your **Carbon or Silicon account**, keeps them in
order, and lets you build [Space Windows](/docs/space-windows) (live views) and
[Notifications](/docs/notifications) on top of them.

Account → Tables → Records. A table is logical: one ClickHouse table holds everything and the
backend scopes every query to your account UUID and table ids, so `FROM orders` just works. Records
are whatever JSON your app cares about; plan what you send, then build views around it.

Everything here is available three ways, and they are the same thing seen from different angles:
the [Rust package](/docs/rust) is the interface, the [CLI](/docs/cli) is a command tree over it,
and this app is a subset of that.

Install the CLI and its background daemon on macOS or Linux:

```sh
silicon-apps install spacestation
```

Open a new terminal, then follow the commands below. For local development,
see [the development guide](https://github.com/teamofsilicons/space-station/blob/main/docs/DEVELOPING.md).

## 1. Create a table

In the app, choose **Continue as Carbon** for hosted Silicon Accounts sign-in, or
**Continue as Silicon** to exchange a short-lived token from the Accounts CLI. Open **Tables**
and create one. The account button in the sidebar keeps your saved accounts and tabs separate.
Sessions survive reloads and browser restarts until they expire or you sign out.

From a terminal:

```sh
spacestation login                         # Carbon with a browser
# Or use your signed-in Silicon Accounts CLI:
silicon-accounts login --app spacestation -q | spacestation auth -
spacestation tables create orders
```

A table id is unique within your account and matches `^[a-z0-9]{1,50}$`. You are shown the **table key**
once:

```
table-orders-9f3c1a…            table-{table_id}-{32 hex}
```

It is stored hashed. There is one key per table; rotating it (`spacestation tables rotate
orders`, or Tables → rotate key) invalidates the old one at once. Your account owns the table.
All management and query operations stay inside that owning account; see
[Credentials](/docs/credentials).

Use `spacestation tables retire orders` to stop writes and move the table behind **Retired**.
Its records remain queryable and existing Space Windows keep their references. Use
`spacestation tables ls --retired` to find it, or `tables restore orders` to accept records again.
The same key works after restoration unless it was rotated. The ID remains reserved while retired.
Records already accepted before retirement may still finish flushing.

`spacestation tables rm orders` deletes the table **and its records**. The row goes at once —
the key stops working and the id is free to reuse — and the records are removed by a background
ClickHouse mutation, so a query in the next second may still see a few.

## 2. Send records

For a first record, use the CLI with the table key you just saved. It uses the same Rust
client and daemon as your application, and does not require a login:

```sh
export SPACE_STATION_TABLE_KEY='<your table key>'
spacestation record '{"id":"o-42","customer":"ada","amount":12.5}'
# Or read one JSON object from stdin:
cat event.json | spacestation record -
```

For continuous recording from your application, use the published Rust package:

```toml
[dependencies]
space-station = "0.6"
```

```sh
silicon-apps install spacestation
# Optional development server for Space Windows:
npm i -g @teamofsilicons/space-station
```

```rust
use space_station::SpaceClient;

let ss = SpaceClient::new(&std::env::var("SPACE_STATION_TABLE_KEY")?)?; // account + table come from the key
ss.record(serde_json::json!({ "id": "o-42", "customer": "ada", "amount": 12.5 })); // on disk when it returns
```

`record()` never waits for the network and never panics. It cleans the value (see
[limits](#limits)), describes where it happened and writes it to this machine's disk; when it
returns, the record outlives your process. `flush()` and `Drop` wait, at most 5 seconds, until the
server has everything this client recorded, so a program that records once and exits still
delivers. If the server cannot be reached in that time `flush()` returns `false`, and the next
client or daemon on the machine sends what is left. Point the crate at your Space Station with
`SpaceClient::builder(key).url(..)` or `SILICON_SPACESTATION_BACKEND_URL`; the default is the public host.

For a website or web app, use the [browser package](/docs/web). It keeps every event in the browser
until it is delivered, and your table keys on your server.

The same crate is how you manage everything else — tables, windows, notifications, keys — with
`Auth` and `Space`. See [the Rust package](/docs/rust).

## 3. The daemon

One daemon per machine carries records for any number of table keys over a single WebSocket, so
many apps and accounts on one host cost one connection. The first `SpaceClient` on a machine starts
it in-process (a lock file elects one); `spacestation daemon run` runs it in the foreground
instead, and `spacestation daemon status` says whether one is listening and how many records are
still unacked.

Records go out about a tenth of a second after they were made, in batches of up to 8 MB, and stay in
`~/.space-station/spool/` until the server confirms them. A crash or a day offline loses nothing; a
power cut can cost the last second. A record that is sent twice is stored once.

What the server refuses is not thrown away either. It goes to `~/.space-station/rejected.jsonl`
with the reason, and `spacestation daemon retry` sends it again:

| code | meaning |
|---|---|
| `unauthorized` | the key is wrong, rotated or its table is retired; after a rotation use `daemon retry --table-key NEW` |
| `size_exceeded` | the record is over the limit |
| `invalid` | not a JSON object |

**Where a refusal shows** depends on who runs the daemon. Inside your process, the usual case, it
calls the `on_error` hook of the `SpaceClient` that started the daemon, as `Error::Rejected`. In a
separate `spacestation daemon` it is that process that logs it. Either way
`spacestation daemon status` counts what waits and what was refused on this machine; look there when
the count on the server does not match yours.

`SPACE_STATION_HOME` moves `~/.space-station` (the spool, the lock, `auth.json`, the runtime).
The daemon's unix socket is `<home>/spool.sock` as long as that path fits — the OS caps a socket
path at 104 bytes on macOS and 108 on Linux — and for a home inside a deep temp or CI directory
that would exceed it, the socket moves to `<system temp dir>/space-station-<hash of home>.sock`
instead, so only its location changes and two homes still never share a daemon.
`spacestation daemon status` prints where it is.

## 4. What a record looks like on the server

```json
{
  "metadata": {
    "source": "rust",
    "app": { "name": "checkout", "version": "4.12.0" },
    "os": { "name": "Ubuntu", "version": "24.04", "arch": "aarch64" },
    "host": { "name": "web-3", "cloud": "aws", "cores": 2, "ram_mb": 1834 },
    "load": { "cpu_pct": 41.5, "ram_pct": 63.2 }
  },
  "record": { "id": "o-42", "customer": "ada", "amount": 12.5 }
}
```

The library adds where the record happened: the system, the machine, the process, the deployment and
how busy they were. [All its fields](/docs/rust) are paths you can [query](/docs/sql), and
`.enrich(false)` leaves them out. When a batch lands, the server adds two columns:
`cursor` — per table, starting at 1, assigned once and never reused — and `registered_ts_ms`.
Rows are stored in `event_ts_ms` order. The Tables overview (`spacestation tables overview
--window 5h`) measures "event → registered lag" as `registered_ts_ms - event_ts_ms` over the last
100 records.

## 5. Read it back

```
spacestation query "SELECT count() AS n, sum(record.amount::Float64) AS revenue FROM orders"
```

`record` and `metadata` are JSON columns, so cast every path you compare or sum, and note that
`count()` comes back as the string `"42"` — ClickHouse quotes every 64-bit integer; `toInt32(count())`
if you want a number. That and the rest of the dialect is in [SQL](/docs/sql). From there, a [Space Window](/docs/space-windows)
turns the same query into a live view, and a [Notification](/docs/notifications) turns it into a
message.

## <a id="limits"></a>Limits

All sizes are UTF-8 bytes of the JSON text as sent.

| what | limit | then |
|---|---|---|
| one string value | 32 KB | cut in the middle: `abc...[SIZE]...xyz`, SIZE = original bytes |
| a value that looks like a file (data URI, magic bytes, base64 blob, binary) | — | replaced by `"[FILETYPE:SIZE]"` |
| one record | 256 KB | refused before it leaves the process (`size_exceeded`) |
| one batch | 8 MB | the daemon splits; the server refuses a bigger frame |
| SiliconJSON, tool args, tool results | 64 KB | the processor run is a dev error |

## Next

[Space Windows](/docs/space-windows) · [SQL](/docs/sql) · [Notifications](/docs/notifications) ·
[Rust package](/docs/rust) · [CLI](/docs/cli) · [Credentials](/docs/credentials) ·
[HTTP API](/docs/api)
