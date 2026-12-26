# Native production deployment

Last updated: 2026-12-26

Frontend: https://spacestation.teamofsilicons.com (Next.js, Vercel).
API: https://backend.spacestation.teamofsilicons.com (Rust executable under systemd).

The `space-station-production` CloudFormation stack is in AWS `us-east-1`.
The API host (`t4g.small`, 2 vCPU, 2 GB, 64 GB encrypted gp3) also runs PostgreSQL 16 and Redis 7.
A separate `t4g.small` with 128 GB encrypted gp3 runs ClickHouse 26.8 LTS. The backend and its
ClickHouse settings are made to fit this size. There are no containers or virtualized application
runtimes. Both EC2 instances are private,
managed through SSM, and require IMDSv2. Only the dedicated HTTPS load balancer can reach the
API, and only the API security group can reach ClickHouse. PostgreSQL and Redis bind locally.
Docker Compose in `infra/local/` supplies local development dependencies
only. Production runs one prebuilt backend executable: it is compiled off the servers, and no
server has a Rust toolchain in the deploy path.

Verified live on 2026-09-16: both native application services and backup timers are active,
neither host has a Docker or containerd service, the ALB target is healthy, and the public
API health endpoint returns `{"status":"ok"}`.

The application intentionally accepts processor JavaScript and renderer HTML in authenticated
version uploads. Its dedicated WAF counts common body-content rules that would reject this
code, while retaining IP reputation, request rate and other common checks. SQL is independently
restricted by the backend, and processors and renderers run in separate sandboxes.

## What is here

| File | What it does |
|---|---|
| `template.py`, `stack.json` | The AWS stack, and the JSON it produces. Change the first and write the second again |
| `deploy.py` | Builds the backend, uploads it, and installs it on the API host |
| `install-backend.sh` | On the API host: runs `migrate`, swaps the executable, checks health, puts the old one back if it fails |
| `setup-native.sh`, `configure-native.py`, `operations.py` | On both hosts: packages, configuration, services, logs, backups |
| `ssm.py` | Runs a script on one host |
| `verify-backup.sh` | Proves that the newest backup can be restored |
| `clickhouse-*.xml` | ClickHouse without crash reports, and how long its own logs are kept |
| `test_no_telemetry.py` | Checks that nothing here reports to anybody, and that `stack.json` is current |

Settings of the backend are listed in [its README](../../crates/backend/README.md).

## Deploy

The Accounts cutover is described in [Accounts migration](../../docs/ACCOUNTS-MIGRATION.md). It preserves records and configuration, maps the legacy `tos` namespace to the verified `si:tos` UUID, and invalidates only old IAM sessions. Store the new app and webhook credentials in the existing runtime secret while retaining the database credentials and `SS_KEY`.

`template.py` emits `stack.json`. The parameters select the VPC, private subnet, Ubuntu ARM64
AMI and ACM certificate; the public gateway spans two public subnets in that VPC.
Apply stack changes with CloudFormation, preserving existing parameters and IAM capabilities.
Do not delete retained instances, volumes, secrets or the artifact bucket during updates.

```sh
python3 infra/production/template.py > infra/production/stack.json
# After the infrastructure is CREATE_COMPLETE or UPDATE_COMPLETE:
python3 infra/production/deploy.py              # build, ship and install the backend executable
python3 infra/production/deploy.py --setup      # also converge both hosts' native services
python3 infra/production/deploy.py --rollback   # put the previous executable back
```

**The backend ships as one executable.** `deploy.py` builds it on the machine you run it from —
`cargo zigbuild -p space-station-backend --release --locked --target aarch64-unknown-linux-gnu.2.31`,
which needs Rust 1.98, Zig and `cargo-zigbuild`, the same tools as `scripts/build-cli-release.sh` —
or ships the one `--binary PATH` names, after checking it is an aarch64 Linux ELF. The result
links only glibc (2.31 or newer, so any Ubuntu from 20.04), with rustls instead of OpenSSL.
It goes into one release archive with this directory's host scripts, uploaded to the artifact
bucket under `releases/<sha256>.tar.gz`. Each host downloads it, checks that digest, and unpacks it
to `/opt/space-station/release`; nothing is compiled there.

On the API host `install-backend.sh` first runs the new executable's `migrate` while the old one serves, and ends there
if that fails. Then it keeps the running executable as
`/opt/space-station/bin/space-station-backend.previous`, installs the new one atomically, restarts
`space-station.service` and waits up to a minute for `/api/health`. If the API is not healthy, it
restores the previous executable only when it enforces the same Accounts contract. `--rollback` swaps that eligible executable back by hand. The installer records `accounts-1` beside each binary and refuses to restore an IAM executable after cutover; repair a failed initial cutover with another Accounts build.

`--setup` first runs `setup-native.sh` on each host, ClickHouse first: apt packages (PostgreSQL
and Redis on the API host, ClickHouse from its LTS repository), `configure-native.py`
(configuration, the Postgres role and database, the systemd unit) and `operations.py` (local
logging and daily backups). The initial deployment alone uses `--initialize`, which implies
`--setup` and refuses existing secrets. Runtime credentials are fetched using each instance role
from its own Secrets Manager secret, and written only to root-readable
`/etc/space-station/runtime.env`. No credentials are in CloudFormation or SSM command strings.

`deploy.py` waits for each SSM command and prints its output; command IDs are also written to
`.local/production-commands.json`. `ssm.py api <script>` or `ssm.py clickhouse <script>` runs an
operator script.

By hand, the same deploy is: build the executable as above, then on the API host (as root) put it
at `/opt/space-station/release/space-station-backend` next to this directory's scripts and run
`bash /opt/space-station/release/infra/production/install-backend.sh`.

Hosts deployed before 2026-09-26 compiled the backend in place. After the first executable deploy
passes, their build leftovers can go: `/opt/space-station/source` (with its Cargo target cache),
`/root/.cargo` and `/root/.rustup`. The instances' first-boot user data still installs
`build-essential`, `pkg-config` and `libssl-dev`; they are unused, but changing EC2 user data
stops and restarts the instance on the next stack update, so remove them only with a planned
restart.
Do not put secrets in those scripts or print the runtime environment.

For the frontend, run `npm --prefix apps/web run build`. Vercel uses `apps/web` as the project
root. Upload only frontend source, public assets and project configuration: do not upload the
repository's `.local`, environment files, Cargo targets or credentials. Nothing at the
page address leads to the API: browsers, programs, Accounts and its webhooks all call
`backend.spacestation.teamofsilicons.com`. Session and login cookies are Secure, HttpOnly and
belong to that host alone.

## Operations and recovery

Application diagnostics stay in local log files and the systemd journal. Setup removes any
previously installed CloudWatch agent and disables ClickHouse crash reporting before installation.
The stack has no telemetry IAM policy, log groups or alarms; WAF request sampling, WAF metrics
and EC2 detailed monitoring are disabled. AWS still generates its built-in service metrics for
EC2, EBS and the load balancer; these are part of the hosting services, not application senders.

At 03:15 UTC daily, systemd timers create PostgreSQL custom dumps and ClickHouse native backups,
upload them to encrypted, versioned S3. Failures remain visible in the local service status and
journal. Logical backups expire after
30 days; previous object versions after 7 days. EBS snapshots run daily at 03:30 UTC and retain
7 snapshots. Secrets and encrypted data volumes are retained when a stack is removed.

`verify-backup.sh <api|clickhouse>` creates a fresh backup, downloads the latest S3 object,
restores it to an isolated probe database, checks its contents and removes that probe. Run it
through SSM after copying it from the release source. It does not overwrite the live database.
Both PostgreSQL and ClickHouse restore probes passed on 2026-09-06.

For the telemetry-removal deployment, apply the stack update and deploy with `--setup` so both
hosts lose their existing forwarders and backup scripts are replaced. Remove obsolete
`SPACE_STATION_TELEMETRY*`, `SPACE_STATION_FRONTEND_ANALYTICS_KEY` and
`SPACE_STATION_FRONTEND_EVENTS_KEY` entries from the API runtime secret; configuration excludes
them from the runtime environment. Previously collected CloudWatch log groups remain retained
under their existing 30-day retention; no new data is sent to them. Historical application
records are preserved. Check `systemctl status space-station-backup.timer` and the local journal
when operating backups, as there are no longer capacity, backup or recovery alarms.

For disaster recovery, provision native replacement hosts with the same software versions,
attach retained volumes or download the selected logical backups, restore PostgreSQL with
`pg_restore` and ClickHouse with `RESTORE DATABASE`, then update runtime connection addresses and
target registration. Keep the old disks until the restored services pass readiness and queries.
The current deployment has one API/database host and one ClickHouse host; backups support recovery,
but there is no database replica or automatic application failover. A native restart briefly
interrupts service. Redis uses AOF; loss of both its durable storage and client spools can lose
records that have not yet reached ClickHouse.

## Silicon Accounts

The app ID is `spacestation`, authored by `si:tos`. Manage catalog details and releases through `silicon-apps`; manage sign-in through Silicon Developer or `silicon-accounts app`.

- Callback: `https://backend.spacestation.teamofsilicons.com/api/auth/callback`.
- Signed webhook: `https://backend.spacestation.teamofsilicons.com/api/accounts/webhook`.
- Runtime: `SILICON_ACCOUNTS_APP_ID`, `SILICON_ACCOUNTS_APP_SECRET`, and `SILICON_ACCOUNTS_WEBHOOK_SECRET`.

`SS_ORIGIN` and `SILICON_ACCOUNTS_URL` are the names of 0.6 and earlier. The backend does not start with only those set: add `SILICON_SPACESTATION_URL` and `SILICON_ACCOUNTS_BACKEND_URL` to the secret beside them, and keep the old ones for as long as a rollback to such a version may be needed.

Credentials live in AWS Secrets Manager and the root-readable runtime environment. After changing the secret, refresh that file before restarting the API. Do not print tokens or copy credentials into SSM command text. Use `silicon-accounts app webhook deliveries` to inspect delivery status and `app webhook replay --failed` to retry after a receiver repair.

## Things that surprise people

- A new value in Secrets Manager does nothing by itself, and neither does a normal deploy. `deploy.py --setup` writes it
  to `/etc/space-station/runtime.env`.
- `deploy.py` ships the checkout as it is. Uncommitted changes go too; the release is then marked `-dirty`.
- Database migrations run before the new backend starts. `--rollback` changes the executable, not the database.
- `ssm.py` reads `.local/production-outputs.json`, which `deploy.py` writes, and must be run from the repository root.
- A merge to `main` puts the website live, but never the backend.
