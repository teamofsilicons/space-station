# The server as a pod

Last updated: 2026-12-26

A pod is one running copy of the server in a small box of its own. Any copy can answer any request, and any copy can
stop at any moment without losing anything. Nothing here is live yet: [production](../../infra/production/README.md) runs one copy as a system service.

| File | What it does |
|---|---|
| [`../../Dockerfile`](../../Dockerfile) | The image: the server program and nothing else, for ARM Linux |
| [`../pod.yaml`](../pod.yaml) | What the server needs: stores, settings, secrets, size, how many copies |
| `two-copies.sh`, `two_copies.py` | Proves that two copies work as one |
| [`../../.github/workflows/pod.yml`](../../.github/workflows/pod.yml) | Runs that on GitHub |

## How it works

The image has one program, `/server`, with two commands. `migrate` prepares PostgreSQL and ClickHouse, once before an
update and never by a copy at its start. `serve` answers on port 8080. The disk can be read-only, the program is not an administrator, it needs
no scratch space, and all settings come from the environment. The log goes to the output, one JSON object per line.

| Address | Answers |
|---|---|
| `/healthz` | 200 as long as the program runs. It asks nobody |
| `/readyz` | 200 while PostgreSQL and Redis answer, 503 once the copy is stopping |
| `/api/health` | 200 while all three stores answer |

**What the copies share.** PostgreSQL has everything that people make, ClickHouse the records. Redis holds a record
from the moment it is answered until ClickHouse has it, the ids of recent records, the lease, and a channel on which the copies tell each
other news. The copy with the lease flushes records and runs notifications; if it is gone, another one takes over
within five seconds. The reasons are in [the architecture](../../docs/ARCHITECTURE.md#ingest).

**Stopping.** On `SIGTERM` a copy says at `/readyz` that it is not ready, gives the lease away, answers requests for five more seconds, closes open sockets with
code 1012 and ends, within 25 seconds at most. Our clients connect again by themselves, after pauses that grow and differ.

## Run and test

With Docker and Python 3, on an ARM or Intel computer:

```sh
deploy/pods/two-copies.sh                    # builds the image, about six minutes of checks, removes everything
deploy/pods/two-copies.sh --keep             # leaves two copies running and prints where, for another test
deploy/pods/two-copies.sh --remove NAME      # removes those
```

It checks that `serve` refuses to start before `migrate`, and then, with two copies on a read-only disk:

1. A sign-in, a table and a record made on one copy work on the other at once, and what ends on one is over on the other.
2. A live socket on either copy hears of records and notifications that the other one took in.
3. A trigger, a schedule and a webhook happen once, also when the copy with the lease is frozen for longer than its lease, in the middle of
   a stream of records, and then wakes up.
4. `SIGTERM` in a stream of requests: none fails, every record is in ClickHouse exactly once.
5. Both start again with nothing kept, and everything is there.
6. Accounts answers at another address, and who was signed in stays so.

Silicon Accounts is a small stand-in inside the test. `slt/si:<handle>` signs in as that silicon.

## Where data is kept

None is in the pod. **Redis is a store here, not a cache.** Records that were answered may be only there, so it must write to disk
(`appendonly yes`) and must never evict (`maxmemory-policy noeviction`). Do not share it with something that is emptied.
Today PostgreSQL and Redis run on the API's own server and ClickHouse on another one, so this data moves when the pods go live.
No tool for that is here.

## Things that surprise people

- Old and new versions run side by side during an update. A migration may only add; what is not needed any more goes in a later release.
- A frozen copy that wakes up believes for a moment that it still has the lease. Nothing it does in that moment counts: see *Engine lease*.
  If it was in the middle of an insert, ClickHouse recognises the block among its last 10,000, which is hours of flushing.
- A webhook that a copy was sending when it was frozen for over a minute, or killed, can arrive twice, with the same event id.
- Limits are per copy: five connections to PostgreSQL, four queries at a time. More copies ask more of the stores.
- The clocks of the machines should be right to about a second. Times that are compared exactly come from Redis or PostgreSQL.
- The port on your computer is another one after each start. `--keep` prints them.
