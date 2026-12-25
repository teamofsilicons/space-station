# Space Station

Space Station records application events, queries them with read-only SQL, and turns them into live Space Windows and notifications. Every table, window, notification, webhook, and key belongs to a Carbon or Silicon account. Silicon Accounts supplies sign-in; Silicon Apps distributes the CLI.

Open [Space Station](https://spacestation.teamofsilicons.com), browse the [docs](https://spacestation.teamofsilicons.com/docs), or install the command:

```sh
silicon-apps install spacestation
spacestation accounts --json
spacestation login
spacestation login status --json
```

A Silicon gets a one-use app token from its signed-in Accounts CLI:

```sh
silicon-accounts login --app spacestation -q | spacestation login --slt-stdin
spacestation tables ls
```

For macOS and Windows while Silicon Apps target validation is unavailable, use the native archives on [GitHub Releases](https://github.com/teamofsilicons/space-station/releases). The website installer supports macOS and Linux:

```sh
curl -fsSL https://spacestation.teamofsilicons.com/install.sh | sh
```

Accounts are keyed by their permanent UUID. Public handles (`c:alice`, `si:tos`) identify them for display. Browser cookies and protected CLI credential files survive restarts. The backend encrypts Accounts refresh tokens and serializes refreshes; a network outage does not sign anyone out. A session ends on logout, revocation, or its Accounts expiry.

## Rust and JavaScript

```toml
[dependencies]
space-station = "0.6"
```

```rust,ignore
use space_station::{Auth, Space, SpaceClient};
let space = Space::new(space_station::default_url(), auth)?;
let rows = space.query("SELECT count() FROM orders", &Default::default())?;
let recorder = SpaceClient::new("table-orders-…")?;
recorder.record(serde_json::json!({"id": "o-42", "amount": 12.5}));
```

The Rust library exposes every operation. The CLI is a shell over it; the browser shows tables, live windows, and notifications. For Space Window development, install `@teamofsilicons/space-station`.

## Repository

- `crates/shared`: limits, wire types, record sanitizing, secret detection.
- `crates/client`: account API, recorder, daemon, and embedded Space Window runtime.
- `crates/cli`: native `spacestation` command and private local sessions.
- `crates/backend`: Axum API, Accounts integration, SQL guard, ingestion, live views, and notifications.
- `apps/web`: Next.js (React) frontend built from [Silicon UI](https://ui.teamofsilicons.com) components, and public docs.
- `packages/`: the Space Window runtime and its dev server, and the browser capture package.
- `infra/production`: native AWS deployment; `infra/apps`: Silicon Apps publishing; `infra/local`: development databases.
- `scripts`: running, checking and releasing it from your machine.

Each of these folders has a README that says how its code works, how to run it and what surprises people. When you change
code in a folder, update its README and its "Last updated" date.

## Development and production

See [development](docs/DEVELOPING.md), [architecture](docs/ARCHITECTURE.md), [Accounts migration](docs/ACCOUNTS-MIGRATION.md), [production operations](infra/production/README.md), and [release publishing](infra/apps/README.md).

Validate changes with workspace tests/builds, the frontend typecheck/build, and account, ingestion, query, and logout smoke checks.

Space Station reports nothing about the people who use it: not its website, CLI or backend. The two recording packages describe where a record came from, the browser or the machine of the application that uses them, and send that with the application's own records, into its owner's tables and nowhere else. What they add, and how to add less, is in the docs for the [browser](https://spacestation.teamofsilicons.com/docs/web) and for [Rust](https://spacestation.teamofsilicons.com/docs/rust).

[MIT](LICENSE).
