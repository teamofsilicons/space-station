#!/usr/bin/env python3
"""What the server must keep doing when an account, a webhook or a store misbehaves.

    python3 scripts/check.py                    # builds this checkout
    python3 scripts/check.py --binary PATH      # or checks a server you have

Starts the private stack of scripts/load.py, runs every check and prints a table. About five minutes.
"""
import argparse, concurrent.futures, http.server, json, os, subprocess, sys, threading, time, urllib.error, urllib.request, uuid

import load

ROOT = load.ROOT
DIR = ROOT / ".local/load"
APPS = []


def call(method, path, body=None, app=None):
    data = body if isinstance(body, bytes) else None if body is None else json.dumps(body).encode()
    headers = {"content-type": "application/json", **({"authorization": f"Bearer {app['token']}"} if app else {})}
    request = urllib.request.Request(f"http://127.0.0.1:{load.API}/api{path}", data, headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=40) as answer:
            return answer.status, json.loads(answer.read() or b"null")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"null")


def entry(key, record):
    return {"key": key, "metadata": {"record_id": str(uuid.uuid4()), "event_ts_ms": int(time.time() * 1000)}, "record": record}


def ingest(*entries):
    return call("POST", "/ingest", {"batch_id": str(uuid.uuid4()), "records": entries})


def notification(app, table, sql, where=None, recipients=(), schedule=None, delay="1ms"):
    triggers = [{"table": table, **({"where": where} if where else {})}, *([{"schedule": schedule}] if schedule else [])]
    definition = {"name": "check", "triggers": triggers, "sql": sql, "delay": delay, "cooldown": "1ms"}
    code, made = call("POST", "/notifications", {"def": definition, "recipients": list(recipients)}, app)
    assert code == 201, made
    return made["id"]


def events(app, id):
    return call("GET", f"/notifications/{id}/events", app=app)[1]


def errors(app, ref):
    return [e["message"] for e in call("GET", "/dev-errors", app=app)[1] if e["ref"] == ref]


def until(check, seconds):
    """How long `check` took to hold, or None."""
    began = time.monotonic()
    while time.monotonic() - began < seconds:
        if check():
            return time.monotonic() - began
        time.sleep(0.2)


def redis(*args):
    return subprocess.run(["redis-cli", "-p", str(load.REDIS), *map(str, args)], capture_output=True, text=True).stdout.strip()


def postgres(sql):
    return subprocess.run([load.PGBIN / "psql", "-tA", load.DB, "-c", sql], capture_output=True, text=True, check=True).stdout.strip()


def clickhouse(sql):
    urllib.request.urlopen(f"http://127.0.0.1:{load.CH}/?user=dev&password=dev&database=space_station", sql.encode()).read()


SIMPLE = "SELECT toString(record.n) AS dedup_key, 'x' AS text, map('n', toString(record.n)) AS metadata FROM events"


def triggers():
    """One account's slow triggers do not hold up another account's."""
    slow, quick = APPS[0], APPS[1]
    made = [notification(slow, "events", SIMPLE, f"sleep(3) = {i}") for i in range(8)]
    id = notification(quick, "events", SIMPLE, "record.n::Int64 = 7")
    ingest(entry(slow["keys"][0], {"n": 1}))
    time.sleep(2)
    ingest(entry(quick["keys"][0], {"n": 7}))
    took = until(lambda: events(quick, id), 40)
    for each in made:
        call("DELETE", f"/notifications/{each}", app=slow)
    return took is not None and took < 5, f"the other account waited {took and round(took, 1)} s"


def keys():
    """A batch of unknown keys costs a bounded number of lookups, and never a known key's record."""
    looked = lambda: int(postgres("SELECT coalesce(sum(idx_scan + seq_scan), 0) FROM pg_stat_user_tables WHERE relname = 'tables'"))
    before = looked()
    unknown = [entry(f"table-events-{uuid.uuid4().hex}", {}) for _ in range(2000)]
    ingest(*unknown)
    time.sleep(12)  # an idle connection reports its counts after ten seconds
    cost = looked() - before
    ours = entry(APPS[2]["keys"][0], {"n": 1})
    batch, tries, code = [*unknown[:150], ours], 0, 0
    while code != 200 and tries < 10:
        code, ack = ingest(*batch)
        tries += 1
    kept = code == 200 and ours["metadata"]["record_id"] not in [r["record_id"] for r in ack.get("rejected", [])]
    return cost <= 100 and kept, f"2000 unknown keys: {cost} lookups; a known key among 150 unknown ones: {'kept' if kept else 'lost'} after {tries}"


def half():
    """Half of an escaped character costs that character, not the record."""
    app, run = APPS[3], uuid.uuid4().hex
    text = json.dumps({"batch_id": str(uuid.uuid4()), "records": [entry(app["keys"][3], {"run": run, "n": "HERE"})]})
    code, ack = call("POST", "/ingest", text.replace("HERE", r"cut \ud83d, whole \ud83d\ude00, escaped \\ud83d").encode())
    rows = lambda: call("POST", "/query", {"sql": f"SELECT record.n AS n FROM errors WHERE record.run::String = '{run}'"}, app)[1].get("rows") or []
    until(rows, 8)
    stored = [r["n"] for r in rows()]
    return stored == ["cut \ufffd, whole \U0001f600, escaped \\ud83d"], f"answer {code} {ack.get('status', ack)}, stored {ascii(stored)}"


def backlog():
    """A notification with more to read than one answer may hold reads it in parts."""
    app = APPS[4]
    sql = "SELECT toString(record.n) AS dedup_key, repeat(repeat('x', toUInt32(record.size::Int64 / 1000)), 1000) AS text, map('a', 'b') AS metadata FROM events"
    id = notification(app, "events", sql)
    sizes = [1_000_000] * 12 + [17_000_000] + [1_000_000] * 12
    ingest(*[entry(app["keys"][0], {"n": n, "size": size}) for n, size in enumerate(sizes)])
    until(lambda: len(events(app, id)) >= 24, 25)
    ingest(entry(app["keys"][0], {"n": 99, "size": 1000}))
    until(lambda: any(e["dedup_key"] == "99" for e in events(app, id)), 10)
    seen = sorted(int(e["dedup_key"]) for e in events(app, id))
    told = errors(app, id)
    # The same when ClickHouse is well into its answer before that is too much, as it is with big records.
    id = notification(app, "metrics", "SELECT toString(record.n) AS dedup_key, record.pad::String AS text, map('a', 'b') AS metadata FROM metrics", delay="6s")
    for part in range(3):
        ingest(*[entry(app["keys"][4], {"n": 30 * part + n, "pad": "x" * 250_000}) for n in range(30)])
    big = lambda: int(postgres(f"SELECT count(*) FROM notification_events WHERE notification = '{id}'"))
    until(lambda: big() >= 90, 40)
    code, answer = call("POST", "/query", {"sql": "SELECT record.pad AS pad FROM metrics"}, app)
    why = answer["error"]["message"] if code == 400 else ""
    good = seen == [n for n in range(25) if n != 12] + [99] and len(told) == 1 and big() == 90 and "TOO_MANY_ROWS_OR_BYTES" in why
    return good, f"{len(seen)} of 25 events, {len(told)} dev errors for the one no answer can hold; {big()} of 90 big ones; as a query {code} {why[:90]}"


def stored():
    """What could not be stored is stored a minute later, once; a row that never can be is reported."""
    app = APPS[8]
    ingest(*[entry(app["keys"][4], {"n": n}) for n in range(3)])  # metrics
    count = lambda: call("POST", "/query", {"sql": "SELECT toFloat64(count()) AS n FROM metrics"}, app)[1].get("rows")
    until(lambda: count() == [{"n": 3}], 10)
    shape = "SELECT toString({}) AS dedup_key, {} AS text, map('a', 'b') AS metadata FROM {}"
    delta = notification(app, "events", shape.format("record.n", "if(record.n::Int64 = 1, char(0), 'x')", "events"))
    # The next minute that is at least five seconds away. Only the whole table has three records.
    at = time.gmtime(time.time() + 65)
    whole = notification(app, "metrics", shape.format("count()", "'x'", "metrics"), schedule=f"{at.tm_min} {at.tm_hour} * * *")
    postgres(f"""CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE 'refused'; END $$;
                 CREATE TRIGGER refuse BEFORE INSERT ON notification_events FOR EACH ROW
                 WHEN (NEW.org = '{app['org']}' AND NEW.dedup_key IN ('2', '3')) EXECUTE FUNCTION refuse()""")
    ingest(*[entry(app["keys"][0], {"n": n}) for n in range(3)])
    until(lambda: errors(app, delta) and errors(app, whole), 75)
    early = len(events(app, delta) + events(app, whole))
    postgres("DROP TRIGGER refuse ON notification_events; DROP FUNCTION refuse()")
    until(lambda: events(app, delta) and events(app, whole), 70)
    time.sleep(2)
    found = [sorted(e["dedup_key"] for e in events(app, id)) for id in (delta, whole)]
    told = [sorted(message.split()[0] for message in errors(app, id)) for id in (delta, whole)]
    good = (early, found, told) == (0, [["0", "2"], ["3"]], [["a", "database"], ["database"]])
    return good, f"{early} events while refused, then {found}; dev errors {told}"


def probe():
    """What landed while a notification was reloaded is looked at even when its trigger cannot say."""
    app = APPS[9]
    id = notification(app, "events", SIMPLE, "throwIf(record.n::Int64 = 5) = 0")
    ingest(entry(app["keys"][0], {"n": 5}))
    until(lambda: errors(app, "events"), 10)
    before = len(events(app, id))
    notification(app, "errors", SIMPLE.replace("events", "errors"))  # any change reloads them all
    took = until(lambda: events(app, id), 15)
    return before == 0 and took is not None, f"{before} events before the reload, {len(events(app, id))} after it"


def loading():
    """Notifications that could not be loaded are loaded once they can be."""
    app = APPS[2]
    id = notification(app, "events", SIMPLE)
    postgres("ALTER TABLE notification_versions RENAME TO away")
    # Another server has the lease for a moment, so this one loads the notifications anew.
    redis("SET", "lease:engine", "another", "PX", 4000)
    until(lambda: redis("GET", "lease:engine") not in ("", "another"), 15)
    time.sleep(1)
    postgres("ALTER TABLE away RENAME TO notification_versions")
    ingest(entry(app["keys"][0], {"n": 1}))
    took = until(lambda: events(app, id), 20)
    return took is not None, f"the first event {took and round(took, 1)} s after they could be"


def deleted():
    """A deleted table pauses the notifications that read it and takes its records along, not those of a new one."""
    app = APPS[3]
    make = lambda id: call("POST", "/tables", {"id": id}, app)[1]["key"]
    rows = lambda id: [int(r["n"]) for r in call("POST", "/query", {"sql": f"SELECT record.n::Int64 AS n FROM {id} ORDER BY n"}, app)[1].get("rows") or []]
    deletes = lambda mode: clickhouse(f"ALTER TABLE records MODIFY SETTING lightweight_mutation_projection_mode = '{mode}'")
    for id in ("lost", "gone"):
        ingest(entry(make(id), {"n": 1}))
        until(lambda: rows(id), 8)
    # Only the row goes, as when the server stops right after that: the next table with the id cleans up.
    postgres(f"DELETE FROM tables WHERE org = '{app['org']}' AND id = 'lost'")
    ingest(entry(make("lost"), {"n": 2}))
    until(lambda: rows("lost") == [2], 20)
    ids = [notification(app, "gone", SIMPLE), notification(app, "events", SIMPLE.replace("events", "gone")), notification(app, "events", SIMPLE)]
    # ClickHouse refuses to delete until the new table has a record of its own.
    deletes("throw")
    assert call("DELETE", "/tables/gone", app=app)[0] == 204
    seen = [(call("GET", f"/notifications/{id}", app=app)[1]["enabled"], errors(app, id)) for id in ids]
    ingest(entry(make("gone"), {"n": 2}))
    until(lambda: len(rows("gone")) == 2, 8)
    both = rows("gone")
    deletes("rebuild")
    until(lambda: rows("gone") == [2], 80)
    time.sleep(5)  # for the other one of the two that try again
    lost, left, told, why = rows("lost"), rows("gone"), errors(app, "gone"), ["paused: table gone was deleted"]
    good = seen == [(False, why), (False, why), (True, [])] and both == [1, 2] and lost == left == [2] and len(told) == 1
    return good, f"on, and why not: {seen}; records {both}, then {left}; {len(told)} dev errors for the delete; {lost} after one that never ran"


class Receiver(http.server.BaseHTTPRequestHandler):
    status, got = 500, []

    def do_POST(self):
        self.rfile.read(int(self.headers["content-length"]))
        Receiver.got.append((Receiver.status, self.headers["x-space-station-event-id"]))
        self.send_response(Receiver.status)
        self.end_headers()

    def log_message(self, *_):
        pass


def webhooks(binary):
    """A webhook that was down gets its event after the server restarted, once."""
    app, server = APPS[5], http.server.ThreadingHTTPServer(("127.0.0.1", 0), Receiver)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    code, hook = call("POST", "/webhooks", {"url": f"http://127.0.0.1:{server.server_port}/"}, app)
    assert code == 201, hook
    notification(app, "events", SIMPLE, recipients=[f"webhook:{hook['id']}"])
    ingest(entry(app["keys"][0], {"n": 1}))
    until(lambda: Receiver.got, 10)
    load.stop(DIR)
    Receiver.status = 200
    load.backend(DIR, binary)
    took = until(lambda: any(status == 200 for status, _ in Receiver.got), 75)
    time.sleep(3)
    good = [id for status, id in Receiver.got if status == 200]
    return len(good) == 1, f"delivered {len(good)} times, {took and round(took)} s after the restart"


def memory():
    """Redis stays below its limit whatever fills it, and records are taken again once there is room."""
    app = APPS[6]
    for part in ("filler:a", "filler:b"):
        redis("SETRANGE", part, 400 << 20, "x")
    full = ingest(entry(app["keys"][0], {"n": 1}))[0]
    redis("DEL", "filler:a", "filler:b")
    after = ingest(entry(app["keys"][0], {"n": 1}))[0]
    # Ids of records that landed long ago must make room by themselves.
    old = int(time.time() / 100) - 20
    redis("SETRANGE", f"dedup:{old}", 500 << 20, "x")
    redis("SETRANGE", f"dedup:{old + 1}", 300 << 20, "x")
    redis("SET", "dedup:oldest", old)
    time.sleep(2)
    ids = ingest(entry(app["keys"][0], {"n": 2}))[0]
    redis("DEL", f"dedup:{old}", f"dedup:{old + 1}")
    return (full, after, ids) == (503, 200, 200), f"full {full}, with room {after}, full of old ids {ids}"


def refused():
    """The rows ClickHouse refused are kept for a look, not for ever."""
    redis("EVAL", "for i = 1, 5000 do redis.call('RPUSH', 'dead', '{}') end", 0)
    redis("RPUSH", "staging", "not a row")
    ingest(entry(APPS[7]["keys"][0], {"n": 1}))
    time.sleep(3)
    left = int(redis("LLEN", "dead"))
    return left <= 1000, f"{left} kept of 5001"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--binary", type=os.path.abspath)
    parser.add_argument("only", nargs="*")
    args = parser.parse_args()
    binary = args.binary
    if not binary:
        subprocess.run(["cargo", "build", "-q", "-p", "space-station-backend"], cwd=ROOT, check=True)
        binary = ROOT / "target/debug/space-station-backend"
    os.environ["SS_ALLOW_PRIVATE_WEBHOOKS"] = "1"
    sys.argv = ["load.py", "restart", "--binary", str(binary)]
    load.main()
    APPS.extend(json.loads((DIR / "apps.json").read_text()))
    for app in APPS:
        app["token"] = "spacewindow-" + uuid.uuid4().hex
        postgres(f"UPDATE access_tokens SET token_hash = encode(sha256('{app['token']}'), 'hex') WHERE org = '{app['org']}'")
    # Only the first two leave each other alone: the others reload the notifications, restart the server
    # or fill a store.
    groups = [triggers, half], [backlog], [probe], [stored], [loading], [deleted], [keys], [refused], [memory], [webhooks]
    results = {}
    def one(check):
        try:
            results[check] = check(binary) if check is webhooks else check()
        except Exception as e:
            results[check] = False, f"{type(e).__name__}: {e}"
    with concurrent.futures.ThreadPoolExecutor() as pool:
        for group in groups:
            list(pool.map(one, [check for check in group if not args.only or check.__name__ in args.only]))
    for check, (ok, seen) in results.items():
        print(f"{'ok  ' if ok else 'FAIL'}  {check.__name__:9} {check.__doc__}\n                {seen}")
    sys.exit(not all(ok for ok, _ in results.values()))


if __name__ == "__main__":
    main()
