# space-station

Last updated: 2026-12-26

The [Space Station](https://github.com/teamofsilicons/space-station) interface, in Rust. Two
halves, one dependency: **recording** sends events to a table, **managing** is everything else —
account tables, space windows, notifications, webhooks, keys and queries.

Everything Space Station can do is a method here. The `spacestation` command is a shell over this
crate and has no capability of its own; the web app is a subset.

```toml
[dependencies]
space-station = "0.6"
```

## Recording

```rust
use space_station::SpaceClient;

let ss = SpaceClient::new("table-orders-…")?;                 // the key shown once when the table was created
ss.record(serde_json::json!({"order": 42, "price": 9.5}));    // on disk when it returns, never panics
ss.flush();                                                   // optional: wait ≤ 5 s for delivery; Drop does the same
```

Anything that implements `serde::Serialize` can be recorded; send a JSON object. Errors are events,
not panics: `SpaceClient::builder(key).on_error(|e| …).build()` receives every one of them (the
default prints to stderr). `.url(..)` and `.home(..)` override `$SILICON_SPACESTATION_BACKEND_URL`
(else the address saved with `spacestation config set`, else
`https://backend.spacestation.teamofsilicons.com`) and the default home
(`$SILICON_HOME/.space-station`, else `$SPACE_STATION_HOME`, else `~/.space-station`).

Every record also says where it happened: the system, the machine, the process, the deployment and
how loaded they were ([Metadata](#metadata)). It sends nothing but your records with that
description, and `.enrich(false)` or `SPACE_STATION_ENRICH=0` leaves the description out.

## Managing

```rust
use space_station::{Auth, Space};

let url = space_station::default_url();
let auth = space_station::exchange(&url, slt)?;          // slt: what `silicon-accounts login --app spacestation -q` printed
let space = Space::new(&url, auth)?;

let key = space.create_table("orders")?;   // the table key, shown exactly once
let rows = space.query("SELECT count() FROM orders", &Default::default())?;
let window = &space.windows()?[0];
let link = space.window_url(&window.id)?;                       // graphs live in the app; this is the way there
```

This half is stateless: no file, no environment, no browser. `Auth` is a value you build, `Space`
is a function of `(url, Auth)`, and nothing here ever rotates — the backend holds the session and
refreshes it. A confirmed expired or revoked session means *sign in again*. `Auth` is `Serialize`/`Deserialize` so
it can be persisted verbatim, and `describe()` names what it is without revealing what it holds.

| | for | credential |
|---|---|---|
| `Auth::session(sscli)` | a carbon or a silicon signed in from a terminal | the `sscli-` session the backend minted, holds and refreshes |
| `Auth::access_token(t)` | window and processor code | a `spacewindow-` token |
| `Auth::api_key(k)` | a program acting for the account | an `apikey-` key |

The client never receives an STK, Accounts access token, or refresh token. Two functions produce
a session without storing it:

- `space_station::exchange(url, slt)` sends an app-bound `slt_` token from
  `silicon-accounts login --app spacestation -q` to `POST /api/auth/session {slt}`. The backend
  exchanges it with Accounts and returns a stable `Auth` carrying its absolute session expiry.
- `space_station::login(url, visit)` opens a loopback listener and calls `visit(link)` so the host
  can open or print the sign-in URL. The backend uses authorization code and PKCE, then redirects
  a one-time handoff to loopback. The client checks state and exchanges `{code, state}` for a
  session. It never opens a browser itself.

Every request acts as the credential's carbon or silicon account. Keep separate `Auth` values
for separate accounts. The CLI isolates profiles and backend URLs automatically. Serialize
`Auth` to persist the session until expiry or logout; `expires_at()` exposes its server-issued
expiration and `is_expired()` checks it without a network call. Temporary transport failures
must not discard an unexpired session. The backend refreshes Accounts
access tokens while the absolute session lifetime remains valid.

`Space` is one method per operation, synchronous, each returning a typed value or `Error`:

```
me() app_url()                                   whoami and where the UI lives
tables() table(id) create_table(id) -> Key
rotate_table_key(id) -> Key  delete_table(id)  overview(window)
windows() window(id) create_window(name) update_window(id, name) delete_window(id)
versions(id) publish(id, name, processor, renderer) window_state(id)
run_window(id, runtime_dir, on_line) window_tool(id, runtime_dir, name, args) window_url(id)
logout()
notifications() notification(id) create_notification(def, recipients) update_notification(id, …)
delete_notification(id) events(id) subscribe(id) unsubscribe(id) test_notification(id)
webhooks() create_webhook(url) -> Key delete_webhook(id) set_silicon_webhook(url) -> Key
api_keys() create_api_key(scopes) -> Key delete_api_key(id)
access_token() rotate_access_token()
query(sql, restrict) dev_errors()
```

`me()` returns `Identity { kind, id, uuid, context_id, expires_at }`. UUID identifies an account
permanently; `c:<handle>` and `si:<handle>` are display IDs that can change. A refused request is
`Error::Api { status, code, message }`; branch on the stable code. Confirmed expiry or revocation
requires a fresh sign-in, while temporary failures preserve saved credentials. `window_url(id)`
returns the account-bound browser page.

`publish` refuses code carrying a secret — Space Station's or Silicon Accounts' credentials — before it leaves the machine, and `run_window` unpacks
the mission-control runtime into the directory you name and runs the window's processor in `node`
with only `PATH`, the access token and Windows `SystemRoot` in its environment, one output line per callback,
until the window goes idle. Its callback receives `WindowOutput::Json(line)` for SiliconJSON
and `WindowOutput::Diagnostic(line)` for status and errors, keeping data separate from diagnostics.

## What happens to a record

1. `record()` sanitises the value (below), adds the metadata and appends one line to this client's
   own file in `<home>/spool/`. When it returns, the record survives `kill -9`.
2. A thread rings the machine's daemon through `<home>/spool.sock`. When nobody is listening it takes
   the lock on `<home>/spool/lock`; the winner is the daemon, on threads inside your process.
3. The daemon ships the oldest unacked lines, from every key on the machine, as one in-flight batch
   over a WebSocket. Only the server's ack moves the cursor; anything unacked is sent again. The
   server drops what it has seen, so a record arrives exactly once, days later if need be.

`flush()` waits up to five seconds for the server to acknowledge everything recorded so far when
this process runs the daemon. If another process owns the daemon, it returns once that daemon
knows of the records. `false` means delivery was not confirmed before the deadline; the records
stay on disk and the next daemon ships them. Set `.flush_timeout(Duration)` on the builder to
change the wait.

What happens when something is wrong:

| | |
|---|---|
| your process is killed | nothing recorded is lost; the next daemon on the machine ships it |
| the power goes | records are synced to the disk about once a second, so up to the last second can be lost |
| the server is away, or closes without an ack | records wait on disk; it is asked again after 1 s, doubling to 30 s, give or take half |
| the server refuses a record | it moves to `<home>/rejected.jsonl` with the reason, and `on_error` gets `Error::Rejected { record_id, code, reason }`; `daemon::retry` queues it again |
| the disk is full, or undelivered records take as much of it as is left | reported; records wait in memory and are tried every second; from 10 000 on each one lost is reported as `QueueFull` |
| the home cannot be written to | reported; records are kept in a directory under the temp dir instead |
| a line cannot be read | it moves to `rejected.jsonl` and is reported; the others go on |

## The daemon

One per home, any number of table keys and processes. It lives in the home it is given,
`~/.space-station/` by default (0700, its files 0600; owner-only Windows DACLs). Windows requires
Windows 10 1803 or newer for native AF_UNIX sockets. The first waiting record waits 100 ms for
company, a flush for nobody; a batch is up to 8 MB. It pings an idle connection every 20 s and gives
up on a batch after 30 s without an ack.

`spacestation daemon` (the `space-station-cli` crate) runs the very same daemon in the foreground,
for a service manager, so records ship even when no application is running. Programmatically:
`space_station::daemon::run(space_station::daemon::Config::default())`,
`daemon::status(home)` says whether one is listening, how many records wait and how many were
refused, and `daemon::retry(home, key)` queues the refused ones again — with `Some(key)` those of
that key's table, under that key, for a table whose key was rotated.

## Metadata

`record_id`, `table_id` and `event_ts_ms` are columns; everything else is `metadata` on the server:

```json
{
  "seq": 41,
  "source": "rust",
  "sdk": {"name": "space-station", "version": "0.6.2"},
  "app": {"name": "checkout", "version": "1.4.0", "env": "production", "commit": "9f2c…", "region": "eu-west-1", "instance": "checkout-7d9f-x2x"},
  "os": {"name": "Ubuntu", "version": "24.04", "kernel": "6.8.0-41-generic", "arch": "x86_64"},
  "host": {"name": "checkout-7d9f-x2x", "id": "…uuid…", "cpu": "AMD EPYC 9R14", "cores": 2, "threads": 4,
           "ram_mb": 7936, "disk_mb": 81106, "boot_ts_ms": 1724900000000, "timezone": "Etc/UTC", "locale": "C.UTF-8",
           "virtualization": "Amazon EC2", "cloud": "aws", "container": "kubernetes",
           "limits": {"cpus": 0.5, "ram_mb": 512}, "k8s": {"namespace": "shop", "pod": "checkout-7d9f-x2x"}},
  "process": {"name": "checkout", "pid": 1, "started_ts_ms": 1724990000000},
  "load": {"cpu_pct": 12.5, "ram_pct": 41, "load1": 0.8, "disk_free_mb": 60210, "process_cpu_pct": 3.1,
           "process_ram_mb": 84, "threads": 19, "open_files": 41}
}
```

What is unknown is left out. The facts are read once per process; `load` is sampled in the
background every 5 s, so `record()` waits for none of it and the numbers are of the moment of the
record, however late it is delivered. `seq` counts the records of one process: a gap is a record
that did not arrive. `process_cpu_pct` is 100 for one busy core. `host.id` is random and kept in the
home. Cloud, hypervisor and container are told from local files; no metadata service is asked.

`app.name` is the program's file name and the rest of `app` comes from the variables hosts set
(`APP_ENV`, `NODE_ENV`, `RUST_ENV`, `APP_VERSION`, `GIT_COMMIT`, `GITHUB_SHA`, `AWS_REGION`, and
those of Vercel, Railway, Fly, Render, Heroku, Cloud Run and Lambda). No other environment variable
is sent, and no command line, path or user name.

```rust
let ss = SpaceClient::builder(&key)
    .app("checkout", env!("CARGO_PKG_VERSION"))
    .context(serde_json::json!({"tenant": "acme", "shard": 7}))   // your own fields, on every record
    .build()?;
```

## Watching a machine

`Monitor` reads the whole machine as a record: cpu in total and per core, memory, swap, load, disks
with their traffic, network rates, the busiest processes by name, temperatures, uptime.

```rust
let mut monitor = space_station::Monitor::new();
loop {
    std::thread::sleep(std::time::Duration::from_secs(10));
    ss.record(monitor.read());
}
```

`spacestation monitor --table-key "$TABLE_KEY"` is this loop as one command.

## Limits

| | |
|---|---|
| string value | over 32 KB is cut in the middle: `"abc...[SIZE]...xyz"`, `SIZE` the original byte length |
| file-looking string | data URI, magic bytes, base64 shape or control-character heavy becomes `"[FILETYPE:SIZE]"` |
| record | over 256 KB after sanitising is refused locally: `SizeExceeded` |
| context | 16 KB with everything in it: `build()` fails |
| spool | as much of the disk as it leaves free; then 10 000 records in memory, then `QueueFull` |
| batch | 8 MB per frame |
| SiliconJSON | 64 KB per processor result or tool answer |

Sizes are UTF-8 byte lengths of the JSON text as sent.

## How the code works

| File in `src/` | What it does |
|---|---|
| `record.rs` | `SpaceClient`: cleans a value, adds the metadata, writes it to disk, rings the daemon |
| `context.rs` | What a record says about the system, machine, process and load |
| `spool.rs` | The files on disk: what waits, what was acknowledged, what was refused |
| `daemon.rs` | Sends what waits over one WebSocket; the socket other programs ring |
| `settings.rs` | Which server to use: flag, variable, saved setting, default |
| `api.rs`, `auth.rs`, `types.rs` | `Space`, signing in, and the answers |
| `windows.rs` | Runs a window in Node, with the runtime built into this crate |
| `monitor.rs`, `local.rs` | Reading a machine; private files and locks on each system |

```sh
cargo test -p space-station
```

Every address is in `crates/shared/src/endpoints.rs`. `default_url()` and `default_home()` are the only places that read
`SILICON_SPACESTATION_BACKEND_URL`, `SILICON_HOME` and `SPACE_STATION_HOME`. In the home: `config.json` (saved settings), `spool/` (waiting records),
`rejected.jsonl` (refused ones), `host-id`, and `spool.sock`.

Things that surprise people:

- The daemon is usually not a separate program. It runs inside whichever program recorded first.
- All programs that share a home share one daemon, so the server address of the program that became the daemon is used
  for everyone's records.
- `runtime/mission-control.js` is a copy. Change `packages/space-station/mission-control.js`, then run
  `scripts/sync-runtime.sh`.
