#!/usr/bin/env python3
"""Load-test the backend on a private stack shaped like production's two 2 vCPU / 2 GB hosts.

    python3 scripts/load.py up                      # PostgreSQL, Redis, ClickHouse and the backend, seeded
    python3 scripts/load.py run --conns 10000 --rate 1 --viewers 200 --secs 20
    python3 scripts/load.py down                    # stop them; --wipe also removes their data

Everything lives in --dir (default .local/load) on its own ports, so it never meets another stack.
Ten apps with three tables each are seeded straight into PostgreSQL. `run` reports the client's
view (throughput, ack latency, freshness) beside the CPU seconds and memory each server process used.
"""
import argparse, hashlib, json, os, secrets, shutil, signal, socket, subprocess, sys, time, urllib.request, uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PG, REDIS, CH, API = 5439, 6390, 8139, 8189
PGBIN = Path(os.environ.get("PGBIN", "/opt/homebrew/opt/postgresql@16/bin"))
DB = f"postgres://dev@127.0.0.1:{PG}/load"
CH_RAM = 1_375_000_000  # what a 2 GB host gives ClickHouse at the production ratio of 0.75


def up_(port):
    with socket.socket() as s:
        s.settimeout(1)
        return s.connect_ex(("127.0.0.1", port)) == 0


def wait(check, what, seconds=60):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if check():
            return
        time.sleep(0.1)
    sys.exit(f"timed out waiting for {what}")


def ok(url):
    try:
        return urllib.request.urlopen(url, timeout=3).status == 200
    except OSError:
        return False


def psql(sql, db="load"):
    subprocess.run([PGBIN / "psql", "-qv", "ON_ERROR_STOP=1", f"postgres://dev@127.0.0.1:{PG}/{db}"],
                   input=sql, text=True, check=True)


def services(d):
    env = {**os.environ, "LC_ALL": "C"}
    quiet = {"stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL}
    if not up_(PG):
        if not (d / "pg").exists():
            subprocess.run([PGBIN / "initdb", "-D", d / "pg", "-U", "dev", "--auth=trust", "--locale=C", "-E", "UTF8"],
                           env=env, check=True, **quiet)
        subprocess.run([PGBIN / "pg_ctl", "-D", d / "pg", "-l", d / "pg.log", "-w", "-o",
                        f"-p {PG} -h 127.0.0.1 -k ''", "start"], env=env, check=True, **quiet)
    if not up_(REDIS):
        (d / "redis").mkdir(exist_ok=True)
        subprocess.run([os.environ.get("REDIS_SERVER", "redis-server"), "--port", str(REDIS), "--bind", "127.0.0.1", "--dir", d / "redis",
                        "--appendonly", "yes", "--appendfsync", "everysec", "--maxmemory-policy", "noeviction",
                        "--save", "900 1 300 10 60 10000", "--daemonize", "yes", "--pidfile", d / "redis.pid",
                        "--logfile", d / "redis.log"], check=True)
    if not up_(CH):
        (d / "ch").mkdir(exist_ok=True)
        # On Linux ClickHouse counts its whole cgroup as its own memory. In production it has a host to
        # itself; here Redis, PostgreSQL and the backend are in the same one, so it must count only itself.
        (d / "ch/config.xml").write_text(f"""<clickhouse>
 <logger><level>warning</level><log>{d}/ch.log</log><errorlog>{d}/ch.err.log</errorlog></logger>
 <listen_host>127.0.0.1</listen_host><http_port>{CH}</http_port><path>{d}/ch/data/</path><tmp_path>{d}/ch/tmp/</tmp_path>
 <user_directories><users_xml><path>{d}/ch/users.xml</path></users_xml><local_directory><path>{d}/ch/access/</path></local_directory></user_directories>
 <default_profile>default</default_profile><default_database>default</default_database>
 <max_server_memory_usage>{CH_RAM}</max_server_memory_usage><mark_cache_size>268435456</mark_cache_size>
 <memory_worker_use_cgroup>0</memory_worker_use_cgroup>
 <query_log><database>system</database><table>query_log</table><flush_interval_milliseconds>2000</flush_interval_milliseconds></query_log>
 <custom_settings_prefixes>SQL_</custom_settings_prefixes></clickhouse>""")
        (d / "ch/users.xml").write_text("""<clickhouse><profiles><default><max_threads>2</max_threads></default></profiles>
 <quotas><default/></quotas><users><dev><password>dev</password><networks><ip>127.0.0.1</ip></networks>
 <profile>default</profile><quota>default</quota><access_management>1</access_management></dev></users></clickhouse>""")
        subprocess.Popen(["clickhouse", "server", f"--config-file={d}/ch/config.xml", f"--pid-file={d}/ch.pid"],
                         cwd=d / "ch", stdin=subprocess.DEVNULL, start_new_session=True, **quiet)
    wait(lambda: up_(PG) and up_(REDIS) and ok(f"http://127.0.0.1:{CH}/ping"), "the stores")


def backend(d, binary):
    if up_(API):
        return
    env = {**os.environ, "PORT": str(API), "SILICON_SPACESTATION_URL": "http://localhost:3000",
           "SILICON_SPACESTATION_BACKEND_URL": f"http://localhost:{API}", "SS_KEY": "ab" * 32,
           "CLICKHOUSE_URL": f"http://dev:dev@127.0.0.1:{CH}/space_station", "CLICKHOUSE_QUERY_PASSWORD": "load",
           "DATABASE_URL": DB, "REDIS_URL": f"redis://127.0.0.1:{REDIS}/0", "SILICON_ACCOUNTS_APP_ID": "spacestation",
           "SILICON_ACCOUNTS_APP_SECRET": "load-only", "SILICON_ACCOUNTS_WEBHOOK_SECRET": "load-only-" * 4,
           "TOKIO_WORKER_THREADS": "2"}
    with (d / "backend.log").open("a") as log:
        subprocess.run([binary, "migrate"], cwd=d, env=env, stdout=log, stderr=log, check=True)
        p = subprocess.Popen([binary], cwd=d, env=env, stdout=log, stderr=log, start_new_session=True)
    (d / "backend.pid").write_text(str(p.pid))
    wait(lambda: ok(f"http://127.0.0.1:{API}/api/health") or p.poll() is not None, "the backend")
    if p.poll() is not None:
        sys.exit(f"the backend exited; see {d}/backend.log")


def seed(d):
    """Ten accounts with three tables each, one ingest key per table, one access token per account."""
    if (d / "apps.json").exists():
        return
    sha = lambda s: hashlib.sha256(s.encode()).hexdigest()
    apps, sql = [], []
    for i in range(10):
        owner, token = str(uuid.uuid4()), "spacewindow-" + secrets.token_hex(24)
        keys = {t: f"table-{t}-{secrets.token_hex(16)}" for t in ("events", "errors", "metrics")}
        sql.append(f"INSERT INTO account_owners(uuid,namespace,actor,kind) VALUES('{owner}','{owner}','c:app{i}','carbon');"
                   f"INSERT INTO access_tokens(org,actor,token_hash,token_enc,principal_id) VALUES('{owner}','{owner}','{sha(token)}','-','{owner}');")
        sql += [f"INSERT INTO tables(org,id,key_hash,access,created_by) VALUES('{owner}','{t}','{sha(k)}','[]','c:app{i}');"
                for t, k in keys.items()]
        # Most traffic is events, as it is in real apps.
        apps.append({"org": owner, "token": token, "keys": [keys["events"]] * 3 + [keys["errors"], keys["metrics"]]})
    psql("\n".join(sql))
    (d / "apps.json").write_text(json.dumps(apps))


def usage():
    """{process: (cpu seconds, resident MB)} of whoever listens on the stack's ports."""
    out = {}
    for name, port in (("backend", API), ("redis", REDIS), ("clickhouse", CH), ("postgres", PG)):
        pid = subprocess.run(["lsof", "-nP", f"-iTCP:{port}", "-sTCP:LISTEN", "-t"], capture_output=True, text=True).stdout.split()[:1]
        if not pid:
            continue
        ps = subprocess.run(["ps", "-A", "-o", "pid=,ppid=,time=,rss="], capture_output=True, text=True).stdout
        rows = [line.split() for line in ps.splitlines()]
        rows = [r for r in rows if r[0] in pid or (name == "postgres" and r[1] in pid)]
        clock = lambda t: sum(float(x) * 60 ** i for i, x in enumerate(reversed(t.replace("-", ":").split(":"))))
        out[name] = (sum(clock(r[2]) for r in rows), sum(int(r[3]) for r in rows) // 1024)
    return out


def run(d, generator, options):
    p = subprocess.Popen([generator, "--url", f"http://127.0.0.1:{API}", "--apps", d / "apps.json", *options],
                         stdout=subprocess.PIPE, text=True)
    p.stdout.readline()
    before, began = usage(), time.monotonic()
    line = p.stdout.readline()
    after, took = usage(), time.monotonic() - began
    if p.wait() or not line:
        sys.exit("the generator failed")
    result = json.loads(line)
    result["server"] = {n: {"cpu_pct": round(100 * (after[n][0] - before[n][0]) / took), "rss_mb": after[n][1]} for n in after if n in before}
    print(json.dumps(result, indent=1))


def stop(d):
    pid = d / "backend.pid"
    if pid.exists():
        try:
            os.kill(int(pid.read_text()), signal.SIGTERM)
        except ProcessLookupError:
            pass  # it was killed, which is what a crash test does
        wait(lambda: not up_(API), "the backend to stop", 30)
        pid.unlink()


def down(d, wipe):
    stop(d)
    if up_(REDIS):
        subprocess.run(["redis-cli", "-p", str(REDIS), "shutdown", "nosave"], check=False)
    if up_(CH):
        subprocess.run(["pkill", "-TERM", "-f", f"{d}/ch/config.xml"], check=False)
    if up_(PG):
        subprocess.run([PGBIN / "pg_ctl", "-D", d / "pg", "-m", "fast", "-w", "stop"], check=False, stdout=subprocess.DEVNULL)
    wait(lambda: not any(map(up_, (PG, REDIS, CH))), "the stores to stop")
    if wipe:
        shutil.rmtree(d)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("action", choices=("up", "run", "restart", "down"))
    parser.add_argument("--dir", type=Path, default=ROOT / ".local/load")
    parser.add_argument("--binary", type=Path, help="a backend executable to test instead of building this checkout")
    parser.add_argument("--wipe", action="store_true")
    args, options = parser.parse_known_args()
    d, target = args.dir.resolve(), Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    if args.action == "down":
        return down(d, args.wipe)
    if args.action == "run":
        subprocess.run(["cargo", "build", "-q", "--release", "-p", "space-station-backend", "--example", "load"], cwd=ROOT, check=True)
        return run(d, target / "release/examples/load", options)
    d.mkdir(parents=True, exist_ok=True)
    binary = args.binary
    if not binary:
        subprocess.run(["cargo", "build", "-q", "--release", "-p", "space-station-backend"], cwd=ROOT, check=True)
        binary = target / "release/space-station-backend"
    if args.action == "restart":
        stop(d)
    fresh = not (d / "pg").exists()
    services(d)
    if fresh:
        psql("CREATE DATABASE load", "postgres")
        request = urllib.request.Request(f"http://127.0.0.1:{CH}/?user=dev&password=dev", b"CREATE DATABASE IF NOT EXISTS space_station")
        urllib.request.urlopen(request).read()
    backend(d, binary)
    seed(d)
    print(f"backend on http://127.0.0.1:{API}, logs and data in {d}")


if __name__ == "__main__":
    main()
