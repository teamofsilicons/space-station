# Production readiness — Silicon Accounts cutover

Live application: https://spacestation.teamofsilicons.com
API: https://backend.spacestation.teamofsilicons.com
Publisher: `si:tos`; Silicon Apps ID: `spacestation`.

The frontend is Next.js (React, TypeScript) built from Silicon UI components, hosted on Vercel. The backend is a native Rust executable on a private EC2 instance with PostgreSQL and Redis. ClickHouse runs on a second private EC2 instance. The stack is `space-station-production` in `us-east-1`.

## Next server — on `main`, not live

The live server is `7aa76ae`. `main` has newer server code: triggers answered per account, limits for what Redis holds, webhook deliveries that survive a restart, large notification backlogs read in parts, and records with a cut-off character kept.

- Migration 0013 adds the `deliveries` table at start and changes nothing that exists.
- `deploy.py --rollback` cannot restore the server before it by itself: that executable refuses a database with migration 0013. Delete its row from `_sqlx_migrations` first; the table is harmless to the older server, and the migration can run again later. Webhook deliveries still waiting then stay unsent until the newer server is back.
- Before a deploy, `python3 scripts/check.py` must pass.

## 0.6.2 — CLI and Rust packages, live

Two fixes in the Rust package on top of 0.6.1: text in any language, and apps that bring their own TLS setup. CLI and crates 0.6.2; the npm packages and the server did not change.

- `v0.6.2` is the latest GitHub release, which is what the installer downloads, and the website carries the same signed files. Tested from the release files on macOS: a new install, an update from 0.6.1, an update from 0.5.1 with records still waiting to be sent, and windows with no system Node.
- Silicon Apps serves the same signed package for Linux, macOS and Windows on Intel and ARM. Installed from the store on macOS and checked.
- A release is not marked latest as it is created. Install it by hand first, then run `gh release edit vX.Y.Z --latest`.

## 0.6.1 — server live, packages replaced by 0.6.2

Two security fixes on top of 0.6.0: the server refuses every internal address a webhook can name, and window code run from a terminal has no network and cannot reach another process. CLI and crates 0.6.1, Space Window runtime 0.2.2; the browser package stays at 0.2.0.

- The server went live on 2026-12-25 (`7aa76ae`), with no migration. `deploy.py --rollback` puts 0.6.0 (`59256cf`) back. No webhook was saved in production that day, so none stopped. On the live server two internal addresses were refused and a public one was accepted.
- `spacestation windows run` and `windows tool` need Node 26 and refuse an older one with `node_too_old`. The installer brings a private Node 26.15.1.
- Silicon Apps went from 0.5.1 to 0.6.1 on 2026-12-26, and to 0.6.2 the same day.

## 0.6.0 — server, website and packages, live from 2026-12-25

What this holds beyond 0.5.1: Rust shared/client/CLI 0.6.0, browser package 0.2.0, Space Window runtime 0.2.1, and the server that goes with them.

- The server went live on 2026-12-25 (`59256cf`), after a PostgreSQL and a ClickHouse backup that day. All 9,054,483 records kept the same checksum, every PostgreSQL count matched, and migration 0012 and the new records layout applied at start. The website followed the same day; a push to `main` deploys it.
- All three crates are on crates.io at 0.6.0, and `@teamofsilicons/space-station-web` 0.2.0 and `@teamofsilicons/space-station` 0.2.1 are on npm. Installed from the registries, the CLI and both npm packages run and the Rust sample in the docs builds. It never had a GitHub release or signed downloads: people go from 0.5.1 to 0.6.1.
- The outage before it (2026-12-24 to 25) was ClickHouse's own `system.*_log` tables: 40 GB of them left no memory for queries. They were removed and `/etc/clickhouse-server/config.d/log-retention.xml` now keeps 3 days. The same file is `infra/production/clickhouse-log-retention.xml`, which `deploy.py --setup` installs.
- `deploy.py --rollback` cannot restore 0.5.1 by itself: that executable refuses a database with migration 0012. Delete its row from `_sqlx_migrations` first; the columns it added are harmless to 0.5.1.
- Order: server first, then the packages. An older server accepts the new batches and drops their descriptions; an older client works with the new server unchanged.
- The Rust and browser packages describe where a record came from again, now for the application that uses them and in its own records only. This replaces the retired browser SDK 0.1 and the "automatic host/resource metadata" removed in 0.5.1. Space Station itself still reports nothing.
- Migration 0012 and the new layout of the records table apply themselves at start. Stop the old binary first: it keeps writing the old staging format.
- `spacestation` exits with 3 when sign-in is needed and 4 when the server cannot be reached; both were 1.

## Telemetry removal — 0.5.1

The 0.5.1 release removes CLI/backend reporting, the browser collector endpoint, and automatic host/resource metadata. Browser SDK 0.1.2 is an inert compatibility release. Explicit application records retain their payload plus routing and deduplication metadata. Production setup removes CloudWatch forwarders and backup metrics and disables ClickHouse crash reporting; infrastructure disables optional WAF/EC2 telemetry. Daily backups and local diagnostic logs remain.

Privacy regression tests, workspace tests, Rust formatting, the frontend build/typecheck, and infrastructure configuration checks pass. Live recording and query checks confirm both native CLI records and legacy HTTP batches retain only routing identifiers and timestamps, while explicit payloads survive. The native client uses a constant User-Agent without version or machine information because the gateway requires that HTTP header.

On 2026-10-12 the production frontend and telemetry-free backend were deployed; the retired collector returns HTTP 404. The three internal telemetry tables were retired and their keys revoked; runtime and GitHub telemetry credentials were removed. Both host forwarding agents are uninstalled, ClickHouse crash/logical-error reporting is disabled, backup timers remain active, and the API is healthy. Vercel Web Analytics, Speed Insights and optional Observability are disabled, with no drains configured. AWS basic service metrics remain provider-managed.

Rust shared/client/CLI 0.5.1 and browser SDK 0.1.2 are published. Prior emitting npm versions are deprecated; broken client/CLI 0.5.0 crates are yanked. Silicon Apps serves production 0.5.1 for both Linux targets, and signed native downloads for all six targets are live on GitHub and the website. All website archive checksums match the release manifest; the downloaded native CLI passed the live recording/privacy test. The active local CLI is also 0.5.1. Public browser navigation/reload checks passed with no errors; the deployed JavaScript matches the tested build and contains none of the removed telemetry code. Full browser network tracing was unavailable through the browser tools.

## Accounts migration

All application routes operate on the signed-in Carbon or Silicon account. Permanent Accounts UUIDs own data; mutable handles identify accounts in the UI. Organization selectors, organization routes, IAM dependencies and fixtures, the previous updater, and automated test suites are removed.

Migration 0011 assigns the retained `tos` storage partition to the verified `si:tos` UUID. The pre-cutover production inventory contained 40 tables, 25 windows and no notifications. Existing record partitions and table keys remain in place. Historical numbered migrations are immutable. Old IAM sessions require a new Accounts sign-in.

Browser cookies and protected CLI credentials retain the session until refresh-token expiry, revocation or logout. Temporary network failures preserve the saved session. The backend serializes refreshes and verifies signed Accounts events; account switching and logout affect the selected session.

## Release verification

The workspace compilation, frontend TypeScript/production build, shell syntax, Python compilation and whitespace checks passed. Frontend dependency audit reported no vulnerabilities. The real Accounts SLT grant and introspection returned the expected `si:tos` UUID and application audience. A fresh production PostgreSQL backup completed successfully before the migration.

Release versions are Rust shared/client/CLI `0.4.0`, npm runtime `0.2.0`, and browser telemetry `0.1.1`. All three Rust crates and both npm packages are published. Local checks against real Silicon Accounts passed CLI persistence across invocations, single-use token replay rejection, table creation, record ingest and query, window creation, access-token refresh, and logout. The browser passed real SLT login, reload persistence, independence from CLI logout, saved-account controls and persistent logout. Six native binaries were built, and the Silicon Apps manifest validator accepted the package. The GitHub release workflow also runs each discovery command on its native target. Production backend deployment passed its store health checks with auth contract `accounts-1`. Direct database verification retained all 40 tables (38 active, two retired) and 25 windows under the `si:tos` UUID. Real production CLI checks passed sign-in persistence, SLT replay rejection, create/record/query, window create/read/delete, and logout. Temporary check resources were removed.

The real Accounts webhook delivered both a signed ping and a session sign-out event with HTTP 204. The production frontend uses the Accounts endpoints and Silicon UI. Silicon Apps validated both Linux targets, promoted release `0.4.0` to production and published the public catalog entry under `si:tos`.

GitHub release `v0.4.0` built and executed discovery on all six native targets. Downloaded website archives match the release checksums; the Ed25519 checksum signature and GitHub asset digests were verified. The website distributes these signed release assets.

## Operations

See [production operations](../infra/production/README.md) and [Accounts cutover](ACCOUNTS-MIGRATION.md). This deployment has one API/database host and one ClickHouse host, retained encrypted disks, daily logical backups and EBS snapshots. It has no database replica or automatic application failover; service restarts briefly interrupt requests. The installer refuses rollback across the Accounts migration boundary.

Silicon Apps currently validates Linux targets only. macOS and Windows binaries are distributed through the website and GitHub release until Apps workers for those targets become available.
