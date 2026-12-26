# Scripts

Last updated: 2026-12-26

What developers run by hand and GitHub's workflows run for them. Nothing here runs on a server. Python 3.11 or newer.

| Script | What it does |
|---|---|
| `dev.py start`, `stop`, `status` | Runs everything on this machine: databases in Docker, backend on 8080, website on 3000 |
| `check.py` | Eleven checks of what the server keeps doing when an account, a webhook or a store misbehaves |
| `load.py up`, `run`, `restart`, `down` | A private stack with production's limits, ten seeded accounts, and a load test |
| `build-cli-release.sh` | Builds the CLI for all six systems on a Mac, then packages it |
| `package-cli-release.py` | Packs six finished builds for the website and Silicon Apps and writes the checksums |
| `install.sh` | The installer for macOS and Linux that people download |
| `sync-runtime.sh` | Copies the Space Window runtime from `packages/space-station` into the Rust library |

## How they work

`dev.py` starts Docker only when the database ports are not in use, creates its own database
`space_station_local`, builds the backend and the CLI, runs the backend's `migrate`, starts both servers in the background, and waits until they
answer. It needs `SILICON_ACCOUNTS_APP_SECRET` in `.env`; see [development](../docs/DEVELOPING.md).

`load.py` needs no Docker. It starts PostgreSQL, Redis and ClickHouse itself on ports 5439, 6390 and 8139 and the backend
on 8189, so it can run beside the development stack. `run` uses the generator in `crates/backend/examples/load.rs` and
prints throughput, delays and what each server used. `check.py` uses the same stack;
[the test workflow](../.github/workflows/test.yml) runs it on Linux when the server or these two scripts change.

A release is built by [the GitHub workflow](../.github/workflows/release.yml) when a `v*` tag is pushed: it builds on six
systems, runs `package-cli-release.py`, signs the checksums and creates the GitHub release. The remaining steps are in
[Silicon Apps releases](../infra/apps/README.md).

## Run and test

```sh
python3 scripts/dev.py start
python3 scripts/check.py [--binary PATH] [name of one check]
python3 scripts/load.py up && python3 scripts/load.py run --conns 1000 --rate 1 --viewers 50 --secs 20
python3 scripts/load.py down --wipe
```

## Settings

| Name | Used by |
|---|---|
| `CARGO_TARGET_DIR` | All that build: where the build output goes |
| `PGBIN`, `REDIS_SERVER` | `load.py`: the PostgreSQL 16 programs and `redis-server`, when they are not where Homebrew puts them. On Ubuntu `PGBIN` is `/usr/lib/postgresql/16/bin` |
| `SPACE_STATION_DOWNLOAD_URL`, `SPACE_STATION_SKIP_NODE`, `SPACE_STATION_SKIP_DAEMON` | `install.sh`: another download address, and `1` to leave out Node or the background daemon |
| Names in `.env.example` | `dev.py`; the environment wins over `.env`, and `.env` over the example |

## Where data is kept

`.local/run` has the development stack's logs, process ids and encryption key. `.local/load` has all data of the private
stack. Git ignores both. The development records are in Docker volumes.

## Things that surprise people

- `check.py` leaves its stack running. Stop it with `load.py down`; `--wipe` also deletes its data.
- `check.py` builds the server but looks for it in `target/debug`. With `CARGO_TARGET_DIR` set, pass `--binary`.
- `install.sh` is also in `apps/web/public`. Packaging copies it there: change it here.
- The installer takes the newest GitHub release marked "latest". The workflow never marks one, so a new release reaches
  people only after somebody has tried it and marked it.
