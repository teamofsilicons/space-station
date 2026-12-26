# Development

Requires Rust 1.98+, Node.js 26+, Docker for local databases, and `psql`.

Copy `.env.example` to `.env`, set an app secret from Silicon Developer, and register `http://localhost:8080/api/auth/callback` as a redirect URI. Set the Accounts webhook secret if receiving events locally. Never commit credentials.

```sh
python3 scripts/dev.py start
python3 scripts/dev.py status
python3 scripts/dev.py stop
```

The launcher starts local PostgreSQL, Redis, and ClickHouse dependencies, compiles the backend and CLI, then serves the app on localhost:3000 and API on localhost:8080. It uses real Silicon Accounts sign-in and a separate local database. Its encryption key and logs persist in `.local/run`.

```sh
cargo check --workspace
npm --prefix apps/web run build
SILICON_SPACESTATION_BACKEND_URL=http://localhost:8080 cargo run -p space-station-cli -- accounts --json
SILICON_SPACESTATION_BACKEND_URL=http://localhost:8080 cargo run -p space-station-cli -- login
```

For a Silicon, request an app SLT with `silicon-accounts login --app spacestation -q` and pipe it to `spacestation login --slt-stdin`. Browser sign-in is for Carbons. Session refresh belongs to the backend; do not put upstream account credentials in the browser or CLI.

Exercise table creation, recording, query, window rendering, notification delivery, reload, and logout against the running app. Run `cargo test --workspace`, `npm --prefix packages/space-station-web test`, and `npm --prefix packages/space-station test`, which checks the sandbox Space Window code runs in.

## Tests on GitHub

[`test.yml`](../.github/workflows/test.yml) runs on every pull request and every push to `main`. A first job, `changes`, looks at which files changed; only the jobs that read one of them run, side by side. None holds a secret:

| Job | What it runs | When one of these changed |
|---|---|---|
| `rust` | `cargo fmt --check`, `cargo test --workspace` and `infra/production/test_no_telemetry.py` on Linux | `crates`, `Cargo.*`, `rustfmt.toml`, `infra/production` |
| `clients` | The tests of the shared crate, the library and the CLI on macOS and Windows, with Rust 1.89, the oldest they support | `crates/shared`, `crates/client`, `crates/cli`, `Cargo.*` |
| `server` | `scripts/check.py`: the server against PostgreSQL 16, Redis 7 and ClickHouse 26.8, on ARM Linux as in production | `crates/shared`, `crates/backend`, `Cargo.*`, `scripts/check.py`, `scripts/load.py` |
| `website` | `npm run check` and `npm run build` in `apps/web` | `apps/web`, the runtime in `packages/space-station` |
| `packages` | `npm test` in the folder of `packages/` that changed | That folder |

A change of text (`*.md`) runs nothing. A change of `test.yml` runs everything, and so does a forced push to `main`. Before a release, run everything by hand: `gh workflow run test.yml`. When a job starts to read a file from another folder, add that file to its list in `changes`.
