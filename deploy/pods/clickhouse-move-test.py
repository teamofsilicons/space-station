#!/usr/bin/env python3
"""Moves made-up records with clickhouse-move.py from the ClickHouse of a running server to a new one, and
lets the server go on there with an empty Redis. It needs Docker and Python 3 and leaves nothing behind.

    clickhouse-move-test.py            builds the image first
    IMAGE=name clickhouse-move-test.py
"""
import json, os, subprocess, sys, time, uuid

import two_copies as pods
from kept import two_copies
from two_copies import docker, until

HERE = os.path.dirname(os.path.abspath(__file__))
OLD, NEW = "http://dev:dev@clickhouse:8123/space_station", "http://dev:dev@newclickhouse:8123/space_station"


def clickhouse(sql, rows=None, server="clickhouse"):
    lines = None if rows is None else "\n".join(json.dumps(row, ensure_ascii=False) for row in rows)
    return docker("exec", "-i", f"{pods.NAME}-{server}", "clickhouse-client", "--user", "dev", "--password", "dev",
                  "--query", sql, input=lines)


def move(*args, works=True, redis="redis", **env):
    """The tool, where it would run: in a container beside the servers."""
    box = f"{pods.NAME}-move"
    env = {"OLD_CLICKHOUSE_URL": OLD, "NEW_CLICKHOUSE_URL": NEW, "REDIS_URL": f"redis://{redis}", **env}
    docker("create", "--name", box, "--network", pods.NAME, *[part for k, v in env.items() if v for part in ("-e", f"{k}={v}")],
           "python:3-alpine", "python3", "-u", "/clickhouse-move.py", *args)
    docker("cp", f"{HERE}/clickhouse-move.py", f"{box}:/clickhouse-move.py")
    done = subprocess.run(["docker", "start", "-a", box], capture_output=True, text=True)
    docker("rm", box)
    said = (done.stdout + done.stderr).strip()
    assert (done.returncode == 0) == works, f"clickhouse-move.py {' '.join(args)} ended with {done.returncode}: {said}"
    return said


def carry(file):
    """What S3 does between two real servers."""
    boxes = [f"{pods.NAME}-{name}" for name in ("clickhouse", "newclickhouse")]
    path = f"/var/lib/clickhouse/backups/{file}"
    data = subprocess.run(["docker", "exec", boxes[0], "cat", path], capture_output=True, check=True).stdout
    into = f"mkdir -p {os.path.dirname(path)} && cat > {path} && chown -R clickhouse:clickhouse {os.path.dirname(path)}"
    subprocess.run(["docker", "exec", "-i", "-u", "0", boxes[1], "sh", "-c", into], input=data, check=True)


def migrate(image):
    done = pods.run(image, "migrate")
    assert done.returncode == 0, done.stdout + done.stderr


def row(org, table, cursor, record, metadata=None, at=1_700_000_000_000):
    return {"org_id": org, "table_id": table, "cursor": cursor, "record_id": str(uuid.uuid4()), "event_ts_ms": at,
            "registered_ts_ms": max(at, 1), "metadata": {} if metadata is None else metadata, "record": record}


ODD = [
    {}, {"empty": {}, "list": [], "nothing": None, "text": ""}, {"text": "x" * 250_000}, {"emoji": "\U0001f600 \u00e9 \u4e2d \u200d"},
    {"nul": "before\0after", "quote": "\"\\\n\t'"}, {"n": 1}, {"n": "1"}, {"n": 1.5}, {"n": True}, {"n": [1, "two", None, {"three": 3}]},
    {"big": 2**63 - 1, "small": -2**63, "more": 2**64 - 1, "float": 1e300, "tiny": 5e-324}, {"a.b": 1, "a": {"c": {"d": [[1], [2, 3]]}}},
    {"when": "2024-02-29", "at": "2024-02-29 23:59:60", "id": str(uuid.UUID(int=0))}, {" ": 1, "\U0001f600": 2, "select": 3},
]


def old_side(old):
    """Records of every age and shape, some written before the table had its present layout."""
    org = [str(uuid.uuid4()) for _ in range(3)]
    insert = lambda rows: clickhouse("INSERT INTO space_station.records FORMAT JSONEachRow", rows)
    # As the first version made the table: no projection, no index, no codecs.
    clickhouse("DROP TABLE space_station.records SYNC; CREATE TABLE space_station.records (org_id LowCardinality(String), "
               "table_id LowCardinality(String), cursor UInt64, record_id UUID, event_ts_ms Int64, registered_ts_ms Int64, metadata JSON, "
               "record JSON) ENGINE = MergeTree ORDER BY (org_id, table_id, event_ts_ms) SETTINGS non_replicated_deduplication_window = 100")
    insert([row(org[0], "odd", n + 1, record, at=n) for n, record in enumerate(ODD)])
    insert([row(org[1], "odd", n + 1, record, {"browser": record}) for n, record in enumerate(ODD)])
    migrate(old.image)
    # A thousand names of values in one table, more than ClickHouse gives columns of their own.
    insert([row(org[0], "wide", 10 * n + 7, {f"path{n % 1000}": n, "n": n}, {"country": "IN"}, 1_760_000_000_000 + n) for n in range(5000)])
    for table in ("deleted", "again"):
        insert([row(org[2], table, n + 1, {"n": n}) for n in range(500)])
    insert([row(org[2], "again", 20_000, {"n": "of the new table"}, at=1_800_000_000_000)])
    insert([row(org[1], "epoch", 1, {"n": 0}, at=0), row(org[1], "epoch", 2, {"n": -1}, at=-1), row(org[1], "epoch", 2**63, {"n": 1}, at=2**62)])
    clickhouse("DELETE FROM space_station.records WHERE table_id = 'deleted'; "
               "DELETE FROM space_station.records WHERE table_id = 'again' AND registered_ts_ms < 1750000000000")

    # What `migrate` sets has to arrive with it, not with the backup.
    clickhouse("ALTER TABLE space_station.records MODIFY SETTING non_replicated_deduplication_window = 100")
    # And some that came the usual way.
    status, me = old.ask("POST", "/api/auth/session", {"slt": "slt/si:mover"})
    assert status == 200, me
    pods.TOKEN = me["session_token"]
    pods.table(old, "events")
    id = pods.notification(old, [{"table": "events"}], "SELECT toString(record.n) AS dedup_key, 'x' AS text, map('a', 'b') AS metadata FROM events")
    for n, record in enumerate(ODD):
        pods.ingest(old, {**pods.record("events", 0), "record": {**record, "n": n}})
    until(lambda: len(pods.events(id)) == len(ODD), "the notification fires for each", 20)
    return id


def checks(old, two):
    everything = "SELECT * FROM events ORDER BY cursor"
    id = old_side(old)
    yield "records of every age and shape are on the old side", clickhouse("SELECT concat(toString(count()), ' in ', toString(uniqExact(org_id, table_id)), ' tables') FROM space_station.records")

    clickhouse("BACKUP DATABASE space_station TO File('night.zip')")
    carry("night.zip")
    pods.Copy.env = {**pods.Copy.env, "CLICKHOUSE_URL": NEW, "REDIS_URL": "redis://newredis"}
    new = lambda sql: clickhouse(sql, server="newclickhouse")
    for empty in ("DROP DATABASE IF EXISTS space_station SYNC", "DROP DATABASE space_station SYNC; CREATE DATABASE space_station"):
        new(empty)
        if "CREATE" in empty:
            migrate(old.image)  # it may come first too, as on a server that is set up before its records arrive
        said = move("restore", "File('night.zip')", "--practice", OLD_CLICKHOUSE_URL="")
        assert "NOT compared" in said and "in place" in said, said
    migrate(old.image)
    pods.ingest(old, {**pods.record("events", 0), "record": {"n": 98}})  # the old server goes on
    until(lambda: len(pods.events(id)) == len(ODD) + 1, "the record after the night")
    said = move("compare", "--practice")
    assert "the same on both sides" in said, said
    yield "a practice copy of last night's backup, while the old server goes on", said

    said = move("backup", "File('early.zip')", works=False)
    assert "still running" in said, said
    rows = old.api("POST", "/query", {"sql": everything})["rows"]
    for copy in (old, two):
        docker("stop", "-t", 30, copy.box)
    pods.redis("rpush", "staging", "{}")
    said = move("backup", "File('early.zip')", works=False)
    assert "still waiting" in said, said
    pods.redis("del", "staging")
    yield "no last copy while a server runs or a record waits in Redis", ""

    began = time.monotonic()
    said = move("backup", "File('last.zip')", "File('night.zip')")
    size = lambda file: int(docker("exec", f"{pods.NAME}-clickhouse", "stat", "-c", "%s", f"/var/lib/clickhouse/backups/{file}"))
    assert size("last.zip") < size("night.zip"), "the last backup holds everything again"
    carry("last.zip")
    refused = move("restore", "File('last.zip')", works=False)
    assert "--replace" in refused, refused
    said = move("restore", "File('last.zip')", "--replace")
    assert "the same on both sides" in said and "in place" in said, said
    yield f"the last copy, only what is new since the night, {time.monotonic() - began:.0f} s", said

    count = lambda: new("SELECT count() FROM space_station.records")
    before = count()
    said = move("restore", "File('last.zip')")
    assert "in place already" in said and count() == before, said
    yield "a second time changes nothing", said.splitlines()[-1]

    migrate(old.image)
    assert "deduplication_window = 10000" in new("SHOW CREATE TABLE space_station.records"), "`migrate` left the old window for repeated inserts"
    new("OPTIMIZE TABLE space_station.records FINAL")
    yield "still the same after `migrate` and after ClickHouse merged all of it", move("compare")

    old.start()
    now = old.api("POST", "/query", {"sql": everything})["rows"]
    assert now == rows, "the same question has another answer"
    highest = max(int(row["cursor"]) for row in rows)
    pods.ingest(old, {**pods.record("events", 0), "record": {"n": 99}})
    until(lambda: len(old.api("POST", "/query", {"sql": everything})["rows"]) == len(rows) + 1, "the new record", 15)
    cursor = max(int(row["cursor"]) for row in old.api("POST", "/query", {"sql": everything})["rows"])
    assert cursor > highest, f"cursor {cursor} after {highest}"
    until(lambda: len(pods.events(id)) == len(ODD) + 2, "the notification for the new record", 15)
    time.sleep(3)
    fired = [key for key, _ in pods.events(id)]
    assert fired[-2:] == ["98", "99"] and len(fired) == len(set(fired)), f"fired for {fired}"
    said = move("restore", "File('last.zip')", works=False)
    assert "--replace" in said and count() == str(int(before) + 1), said
    yield "the server goes on with an empty Redis: old answers, one new event, and a higher cursor", f"{cursor} after {highest}"

    # Does the proof see what it should? Each of these is undone by the next one.
    wrong = []
    for what in ("INSERT INTO {t} SELECT * FROM {t} WHERE table_id = 'epoch' AND cursor = 1",
                 "DELETE FROM {t} WHERE table_id = 'epoch' AND cursor = 1",
                 "INSERT INTO {t} SELECT * REPLACE('{{\"n\":\"-1\"}}'::JSON AS record) FROM {t} WHERE table_id = 'epoch' AND cursor = 2; "
                 "DELETE FROM {t} WHERE table_id = 'epoch' AND cursor = 2 AND dynamicType(record.n) = 'Int64'"):
        docker("rm", "-f", old.box, check=False)
        move("restore", "File('last.zip')", "--replace")
        new(what.format(t="space_station.records"))
        said = move("compare", works=False)
        assert "DIFFERENT" in said and "table epoch" in said, said
        wrong.append(said.splitlines()[-1].strip())
    yield "a record that is there twice, one that is missing and one that differs are found", "; ".join(wrong)


def main():
    failed = False
    with two_copies() as (old, two, _):
        run = lambda name, *args: docker("run", "-d", "--name", f"{pods.NAME}-{name}", "--network", pods.NAME, "--network-alias", name, *args)
        run("newredis", pods.STORES["redis"], "valkey-server", "--appendonly", "yes", "--maxmemory-policy", "noeviction")
        run("newclickhouse", "-e", "CLICKHOUSE_USER=dev", "-e", "CLICKHOUSE_PASSWORD=dev", "-e", "CLICKHOUSE_DEFAULT_ACCESS_MANAGEMENT=1",
            "--ulimit", "nofile=262144:262144", pods.STORES["clickhouse"])
        try:
            until(lambda: clickhouse("SELECT 1", server="newclickhouse"), "the new ClickHouse")
            for what, said in checks(old, two):
                print("\n      ".join([f"ok    {what}", *said.splitlines()]))
        except Exception as e:
            failed = True
            print(f"FAIL  {type(e).__name__}: {e}")
    sys.exit(failed)


if __name__ == "__main__":
    main()
