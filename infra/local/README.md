# Local services

Last updated: 2026-12-26

`docker compose -f infra/local/docker-compose.yml up -d --wait` starts PostgreSQL on port 5433, Redis on 6379, and ClickHouse on 8123. These are local development dependencies; production uses native system services.

ClickHouse mounts the shared configuration that disables crash and logical-error reports.
Run the Compose command again after updating this configuration to apply it to an existing container.

Use `python3 scripts/dev.py start` from the repository root to also start the backend and browser. Configure Silicon Accounts using `.env.example` and the [development guide](../../docs/DEVELOPING.md). No identity fixture, organization, or testing environment is used.

Cookies are scoped to hosts. Run separate browser stacks on separate loopback hostnames if they need independent sessions.

The names and passwords in `docker-compose.yml` are for this machine only; every port is open to this machine alone. The
data is in Docker volumes: `docker compose -f infra/local/docker-compose.yml down` keeps it, and adding `-v` deletes it.
The addresses the backend uses for these databases are in [`.env.example`](../../.env.example).

Things that surprise people:

- The versions are not production's: ClickHouse 25.8 and PostgreSQL 17 here, ClickHouse 26.8 and PostgreSQL 16 there.
- `dev.py` uses its own PostgreSQL database, `space_station_local`, and Redis database 6. A backend started by hand with
  `.env.example` uses `space_station` and database 0. Both write to the same ClickHouse database.
