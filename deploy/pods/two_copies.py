"""Two copies of the server beside each other: what one does shows on the other, and nothing is lost or done
twice when one is frozen, stopped or started anew. Run it with two-copies.sh.

PostgreSQL, Redis, ClickHouse and a stand-in for Silicon Accounts (this file too, in a container of its
own) are made for the test and removed at its end. Every port on this computer is one that was free.
"""
import base64, collections, concurrent.futures, hashlib, http.client, http.server, json, os, secrets, signal
import socket, struct, subprocess, sys, threading, time, urllib.parse, uuid

NAME = f"space-station-pods-{secrets.token_hex(3)}"
STORES = {"postgres": "postgres:17-alpine", "redis": "valkey/valkey:8-alpine", "clickhouse": "clickhouse/clickhouse-server:26.8"}
ACCOUNTS = "http://accounts.localhost:8080"
LEASE = 5  # seconds a copy may say nothing before another one takes over


# ---- the stand-in for Silicon Accounts, which also receives webhooks

class StandIn(http.server.BaseHTTPRequestHandler):
    """Whoever brings the token `slt/si:<handle>`, or `code/c:<handle>` from a browser, is signed in as that
    account until they sign out. A POST to /hook... takes a webhook, but the first one to /hook/broken fails.
    GET /hook shows the ids of the events so far, GET /hook/calls every such request as it was."""
    protocol_version = "HTTP/1.1"
    uuids, live, calls = {}, {}, []

    def answer(self, status, body):
        body = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/hook":
            return self.answer(200, [call["headers"]["x-space-station-event-id"] for call in StandIn.calls])
        self.answer(200, StandIn.calls if self.path == "/hook/calls" else {"authorization_endpoint": f"{ACCOUNTS}/authorize"})

    def do_POST(self):
        body = self.rfile.read(int(self.headers["content-length"])).decode()
        if self.path.startswith("/hook"):
            first = self.path not in [call["path"] for call in StandIn.calls]
            headers = {name.lower(): value for name, value in self.headers.items()}
            StandIn.calls.append({"path": self.path, "headers": headers, "body": body})
            return self.answer(500 if first and self.path == "/hook/broken" else 200, {})
        form = dict(urllib.parse.parse_qsl(body))
        token = form.get("slt") or form.get("code") or form.get("refresh_token") or form.get("token") or ""
        _, slash, id = token.partition("/")
        if not slash:
            return self.answer(400, {"error": "invalid_grant"})
        if self.path.endswith("/revoke"):
            StandIn.live[id] = False
            return self.answer(200, {})
        owner, kind = StandIn.uuids.setdefault(id, str(uuid.uuid4())), "carbon" if id.startswith("c:") else "silicon"
        if self.path.endswith("/introspect"):
            return self.answer(200, {"active": StandIn.live.get(id, False), "sub": owner, "kind": kind,
                                     "exp": int(time.time()) + 900, "aud": "spacestation", "client_id": "spacestation"})
        StandIn.live[id] = True
        self.answer(200, {"access_token": f"oat/{id}", "refresh_token": f"ort/{id}", "token_type": "Bearer", "expires_in": 900,
                          "refresh_token_expires_at": "2099-01-01T00:00:00Z", "account": {"uuid": owner, "id": id, "kind": kind}})

    def log_message(self, *_):
        pass


# ---- Docker

def docker(*args, check=True, **kw):
    done = subprocess.run(["docker", *map(str, args)], capture_output=True, text=True, **kw)
    if check and done.returncode:
        raise RuntimeError(f"docker {' '.join(map(str, args[:3]))}: {done.stderr.strip()}")
    return done.stdout.strip()


def port(name, inside):
    """The one Docker chose; it is another after each start."""
    return int(docker("port", f"{NAME}-{name}", inside).splitlines()[0].rsplit(":", 1)[1])


def until(check, what, seconds=60):
    end = time.monotonic() + seconds
    while True:
        try:
            if found := check():
                return found
        except (OSError, http.client.HTTPException, RuntimeError):
            pass
        if time.monotonic() > end:
            raise AssertionError(f"{what}: not within {seconds} s")
        time.sleep(0.2)


def stores():
    docker("network", "create", NAME)
    run = lambda name, *args: docker("run", "-d", "--name", f"{NAME}-{name}", "--network", NAME, "--network-alias", name, *args)
    run("postgres", "-e", "POSTGRES_USER=dev", "-e", "POSTGRES_PASSWORD=dev", "-e", "POSTGRES_DB=space_station", STORES["postgres"])
    run("redis", STORES["redis"], "valkey-server", "--appendonly", "yes", "--maxmemory-policy", "noeviction")
    run("clickhouse", "-e", "CLICKHOUSE_USER=dev", "-e", "CLICKHOUSE_PASSWORD=dev", "-e", "CLICKHOUSE_DB=space_station",
        "-e", "CLICKHOUSE_DEFAULT_ACCESS_MANAGEMENT=1", "--ulimit", "nofile=262144:262144", STORES["clickhouse"])
    docker("create", "--name", f"{NAME}-accounts", "--network", NAME, "-p", "127.0.0.1::8080", "python:3-alpine",
           "python3", "-u", "/two_copies.py", "accounts")
    docker("cp", os.path.abspath(__file__), f"{NAME}-accounts:/two_copies.py")
    docker("start", f"{NAME}-accounts")


class Copy:
    """One copy of the server: a read-only disk, no rights, and the memory of a small pod."""
    env = {"SILICON_SPACESTATION_URL": "http://localhost:3000", "SILICON_SPACESTATION_BACKEND_URL": "http://localhost:8080",
           "SS_KEY": secrets.token_hex(32), "DATABASE_URL": "postgres://dev:dev@postgres/space_station",
           "REDIS_URL": "redis://redis", "CLICKHOUSE_URL": "http://dev:dev@clickhouse:8123/space_station",
           "CLICKHOUSE_QUERY_PASSWORD": "query", "SILICON_ACCOUNTS_BACKEND_URL": ACCOUNTS,
           "SILICON_ACCOUNTS_APP_ID": "spacestation", "SILICON_ACCOUNTS_APP_SECRET": "stand-in",
           "SILICON_ACCOUNTS_WEBHOOK_SECRET": "stand-in-" * 4, "SS_ALLOW_PRIVATE_WEBHOOKS": "1"}

    hosts = []

    def __init__(self, image, name):
        self.image, self.name, self.box = image, name, f"{NAME}-{name}"

    @staticmethod
    def options():
        accounts = docker("inspect", "-f", "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}", f"{NAME}-accounts")
        settings = [part for item in Copy.env.items() for part in ("-e", "=".join(item))]
        return ["--network", NAME, "--add-host", f"accounts.localhost:{accounts}", *Copy.hosts, "--read-only", "--cap-drop", "ALL",
                "--security-opt", "no-new-privileges", "--memory", "256m", *settings]

    def start(self):
        """Always a new container: nothing is kept."""
        docker("rm", "-f", self.box, check=False)
        docker("run", "-d", "--name", self.box, *self.options(), "-p", "127.0.0.1::8080", self.image, "serve")
        self.port = port(self.name, 8080)
        until(self.ready, f"{self.name} is ready", 30)

    def ask(self, method, path, body=None, token=None, timeout=30, kept=None):
        """`kept` holds one open connection per copy from one call to the next."""
        connection = kept is not None and kept.pop(self.port, None)
        connection = connection or http.client.HTTPConnection("127.0.0.1", self.port, timeout=timeout)
        try:
            headers = {"content-type": "application/json", **({"authorization": f"Bearer {token}"} if token else {})}
            connection.request(method, path, None if body is None else json.dumps(body), headers)
            answer = connection.getresponse()
            text = answer.read()
            if kept is not None:
                kept[self.port], connection = connection, None
            return answer.status, json.loads(text) if text[:1] in (b"{", b"[") else text.decode()
        finally:
            if connection:
                connection.close()

    def api(self, method, path, body=None, token=None):
        status, answer = self.ask(method, f"/api{path}", body, token or TOKEN)
        assert status < 300, f"{method} {path} on copy {self.name}: {status} {answer}"
        return answer

    def ready(self):
        return self.ask("GET", "/readyz", timeout=2)[0] == 200

    def logs(self):
        done = subprocess.run(["docker", "logs", self.box], capture_output=True, text=True)
        return done.stdout + done.stderr


class Live:
    """A live window's socket."""

    def __init__(self, copy, token):
        self.socket, self.buffer, self.frames, self.code = socket.create_connection(("127.0.0.1", copy.port), 10), b"", [], None
        key = base64.b64encode(secrets.token_bytes(16)).decode()
        self.socket.sendall(f"GET /api/ws/mission-control HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"
                            f"Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\nAuthorization: Bearer {token}\r\n\r\n".encode())
        while b"\r\n\r\n" not in self.buffer:
            self.buffer += self.socket.recv(4096)
        head, self.buffer = self.buffer.split(b"\r\n\r\n", 1)
        assert b" 101 " in head, head
        self.socket.settimeout(None)
        threading.Thread(target=self.read, daemon=True).start()

    def send(self, frame, kind=1):
        data, mask = json.dumps(frame).encode() if kind == 1 else frame, secrets.token_bytes(4)
        size = bytes([0x80 | len(data)]) if len(data) < 126 else b"\xfe" + struct.pack(">H", len(data))
        self.socket.sendall(bytes([0x80 | kind]) + size + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

    def take(self, n):
        while len(self.buffer) < n:
            more = self.socket.recv(65536)
            if not more:
                raise OSError("closed")
            self.buffer += more
        part, self.buffer = self.buffer[:n], self.buffer[n:]
        return part

    def read(self):
        try:
            while True:
                kind, size = self.take(2)
                if size > 125:
                    size = int.from_bytes(self.take(2 if size == 126 else 8), "big")
                data = self.take(size)
                if kind & 15 == 1:
                    self.frames.append(json.loads(data))
                elif kind & 15 == 9:
                    self.send(data, 10)
                elif kind & 15 == 8:
                    self.code = int.from_bytes(data[:2], "big") or 1005
                    self.send(data[:2], 8)
        except OSError:
            self.code = self.code or 1006  # gone without a word

    def subscribe(self, table):
        self.send({"type": "subscribe", "id": "s", "triggers": [{"table": table}]})
        until(lambda: self.seen("subscribed"), "the subscription", 10)

    def seen(self, kind):
        return [frame for frame in self.frames if frame["type"] == kind]


# ---- what the test does over and over

TOKEN, KEY = None, {}


def record(table, n):
    return {"key": KEY[table], "metadata": {"record_id": str(uuid.uuid4()), "event_ts_ms": int(time.time() * 1000)}, "record": {"n": n}}


def ingest(copy, *records):
    answer = copy.api("POST", "/ingest", {"batch_id": str(uuid.uuid4()), "records": records})
    assert not answer.get("rejected"), answer


def rows(copy, sql):
    return copy.api("POST", "/query", {"sql": sql})["rows"]


def table(copy, name):
    KEY[name] = copy.api("POST", "/tables", {"id": name, "access": []})["key"]


def notification(copy, triggers, sql, recipients=()):
    made = {"name": "check", "triggers": triggers, "sql": sql, "delay": "1ms", "cooldown": "1ms"}
    return copy.api("POST", "/notifications", {"def": made, "recipients": list(recipients)})["id"]


def events(id):
    """What fired, from the database: one line per event."""
    sql = f"SELECT dedup_key, extract(epoch FROM created_at) FROM notification_events WHERE notification = '{id}' ORDER BY id"
    out = docker("exec", f"{NAME}-postgres", "psql", "-U", "dev", "-d", "space_station", "-tAF", " ", "-c", sql)
    return [(key, float(at)) for key, at in map(str.split, out.splitlines())]


def redis(*args):
    return docker("exec", f"{NAME}-redis", "valkey-cli", *args)


def hooks():
    connection = http.client.HTTPConnection("127.0.0.1", port("accounts", 8080), timeout=5)
    connection.request("GET", "/hook")
    return json.loads(connection.getresponse().read())


def holder(copies):
    """The copy with the lease is the one whose log says so last."""
    won = [(line["timestamp"], copy.name) for copy in copies for line in map(json.loads, copy.logs().splitlines())
           if "engine lease acquired" in line["fields"].get("message", "")]
    first = max(won)[1]
    return sorted(copies, key=lambda copy: copy.name != first)


class Stream:
    """Records and queries without a pause. Like a load balancer it asks every copy whether it is ready, twice a
    second, and sends to one that was. With `retry` a request that fails is made again elsewhere, as our clients do."""

    def __init__(self, copies, retry=False, senders=6):
        self.copies, self.retry, self.sent, self.failed, self.on = copies, retry, [], [], True
        self.targets = list(copies)
        jobs = [self.watch, self.look, *[lambda i=i: self.send(i) for i in range(senders)]]
        self.threads = [threading.Thread(target=job, daemon=True) for job in jobs]
        for thread in self.threads:
            thread.start()

    def watch(self):
        def ready(copy):
            try:
                return copy.ready()
            except (OSError, http.client.HTTPException):
                return False
        with concurrent.futures.ThreadPoolExecutor(2) as pool:
            while self.on:
                self.targets = [copy for copy, yes in zip(self.copies, pool.map(ready, self.copies)) if yes]
                time.sleep(0.5)

    def request(self, i, method, path, body, kept):
        while True:
            targets = self.targets
            if not targets:
                time.sleep(0.1)
                continue
            copy = targets[i % len(targets)]
            try:
                status, answer = copy.ask(method, path, body, TOKEN, timeout=3 if self.retry else 30, kept=kept)
                if status == 200:
                    return answer
                why = f"{status} {answer}"
            except (OSError, http.client.HTTPException) as e:
                why = repr(e)
            if not self.retry:
                return self.failed.append(f"{path} on copy {copy.name}: {why}")
            i += 1

    def send(self, i):
        kept = {}
        while self.on:
            batch = [record("stream", i) for _ in range(40)]
            i += 1
            if self.request(i, "POST", "/api/ingest", {"batch_id": str(uuid.uuid4()), "records": batch}, kept):
                self.sent += [r["metadata"]["record_id"] for r in batch]
            time.sleep(0.05)

    def look(self):
        i, kept = 0, {}
        while self.on:
            i += 1
            self.request(i, "POST", "/api/query", {"sql": "SELECT count() AS n FROM stream"}, kept)
            time.sleep(0.1)

    def end(self):
        self.on = False
        for thread in self.threads:
            thread.join(40)


def counted(copy, stream):
    """Every record that was answered is in ClickHouse, and none twice."""
    count = "SELECT toFloat64(count()) AS n, toFloat64(uniqExact(metadata.record_id::String)) AS ids FROM stream"
    SENT.extend(stream.sent)
    assert len(stream.sent) > 200, f"only {len(stream.sent)} records went out"
    until(lambda: rows(copy, count)[0]["n"] >= len(SENT), "all records are stored", 60)
    time.sleep(3)
    found = rows(copy, count)[0]
    assert found["n"] == found["ids"] == len(SENT), f"{len(SENT)} sent, {found} stored"
    return f"{len(stream.sent)} records, each stored once"


SENT = []


# ---- the checks

def run(image, command):
    return subprocess.run(["docker", "run", "--rm", *Copy.options(), image, command], capture_output=True, text=True, timeout=200)


def migrated(image, one, two):
    """`serve` refuses a database that is not up to date and names the command; `migrate` can run twice."""
    early = run(image, "serve")
    assert early.returncode == 1 and "run `migrate`" in early.stdout, early
    for _ in range(2):
        done = run(image, "migrate")
        assert done.returncode == 0, done.stdout + done.stderr
    one.start()
    two.start()


def shared(one, two):
    """What one copy saves, the other has at once: sign-in, tables, records, and that something ended."""
    global TOKEN
    status, me = one.ask("POST", "/api/auth/session", {"slt": "slt/si:pod"})
    assert status == 200, me
    TOKEN = me["session_token"]
    assert two.api("GET", "/me") == one.api("GET", "/me")
    for name in ("events", "stream"):
        table(one, name)
    ingest(two, record("events", 1))
    until(lambda: rows(one, "SELECT record.n FROM events"), "the record on the other copy", 10)
    ingest(one, record("events", 2))
    until(lambda: len(rows(two, "SELECT record.n FROM events")) == 2, "the record on the other copy", 10)

    # Both remember this key and this session; what ends on one is over on the other.
    table(one, "short")
    ingest(two, record("short", 1))
    one.api("POST", "/tables/short/retire")
    answer = two.api("POST", "/ingest", {"batch_id": str(uuid.uuid4()), "records": [record("short", 2)]})
    assert answer["rejected"], "a retired table took a record"
    second = one.ask("POST", "/api/auth/session", {"slt": "slt/si:other"})[1]["session_token"]
    assert two.ask("GET", "/api/me", token=second)[0] == 200
    assert one.ask("POST", "/api/auth/logout", token=second)[0] == 204
    assert two.ask("GET", "/api/me", token=second)[0] == 401, "signed out on one copy, still signed in on the other"


def live(one, two):
    """A socket on either copy hears of a record and of a notification, whichever copy took it in."""
    sockets = [Live(copy, TOKEN) for copy in (one, two)]
    for each in sockets:
        each.subscribe("events")
    id = notification(two, [{"table": "events"}], "SELECT toString(record.n) AS dedup_key, 'x' AS text, map('a', 'b') AS metadata FROM events",
                      ["@si:pod"])
    for n, copy in enumerate((one, two), 1):
        ingest(copy, record("events", 10 + n))
        for each in sockets:
            until(lambda: len(each.seen("trigger")) >= n and len(each.seen("notification")) >= n, f"frames of record {n}: {each.frames}", 10)
    # The connection that carries the news breaks; what was said meanwhile is not lost.
    before = [len(each.seen("trigger")) for each in sockets]
    redis("client", "kill", "type", "pubsub")
    ingest(one, record("events", 13))
    for each, n in zip(sockets, before):
        until(lambda: len(each.seen("trigger")) > n, "a trigger after the news was interrupted", 10)
    one.api("DELETE", f"/notifications/{id}")
    for each in sockets:
        each.socket.close()


def frozen(one, two):
    """A copy frozen for longer than its lease wakes up and does nothing twice: no record, event or webhook."""
    hook = one.api("POST", "/webhooks", {"url": f"http://{docker('inspect', '-f', '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}', f'{NAME}-accounts')}:8080/hook"})["id"]
    table(one, "ticks")
    # Every run makes a new key, so one run too many is one event too many.
    now = "toString(generateUUIDv4()) AS dedup_key"
    each = notification(one, [{"table": "ticks"}], "SELECT concat(toString(record.n), '/', toString(generateUUIDv4())) AS dedup_key, 'x' AS text, map('a', 'b') AS metadata FROM ticks", [f"webhook:{hook}"])
    cron = notification(two, [{"schedule": "* * * * *"}], f"SELECT {now}, 'x' AS text, map('a', 'b') AS metadata FROM ticks LIMIT 1")
    both = notification(two, [{"table": "ticks"}, {"schedule": "* * * * *"}], f"SELECT {now}, 'x' AS text, map('a', 'b') AS metadata FROM ticks LIMIT 1")
    began, n, stream = time.time(), 0, Stream([one, two], retry=True)
    freezes = 0
    while freezes < 5 or time.time() - began < 125:
        first, second = holder([one, two])
        # Now and then in the seconds around a full minute, when the schedules are due.
        docker("pause", first.box)
        time.sleep(LEASE + 2 + secrets.randbelow(1000) / 1000)
        ingest(second, record("ticks", n := n + 1))
        until(lambda: sum(key.startswith(f"{n}/") for key, _ in events(each)) >= 1, "the other copy fires", 15)
        docker("unpause", first.box)
        freezes += 1
        time.sleep(1 + secrets.randbelow(3000) / 1000)
    stream.end()
    time.sleep(5)
    fired = collections.Counter(key.split("/")[0] for key, _ in events(each))
    assert fired == {str(i): 1 for i in range(1, n + 1)}, f"events per record: {fired}"
    until(lambda: len(hooks()) >= n, "the webhooks", 20)
    assert len(hooks()) == len(set(hooks())) == n, f"{len(hooks())} webhook calls for {n} events"
    minutes = [int(at // 60) for _, at in events(cron)]
    assert len(minutes) == len(set(minutes)) >= 2, f"the schedule fired in the minutes {minutes}"
    ran = [int(at // 60) for _, at in events(both)]
    assert set(minutes) <= set(ran), f"with trigger and schedule in one: {ran}, the schedule alone: {minutes}"
    for id in (each, cron, both):
        one.api("DELETE", f"/notifications/{id}")
    return f"{freezes} times; {counted(one, stream)}; {n} triggers and {len(minutes)} schedules fired once"


def stopped(one, two):
    """SIGTERM in a stream of records and requests: none fails, none is lost, and sockets are told to come back."""
    said = []
    for turn in ("the copy with the lease", "the other one"):
        copies = holder([one, two])
        leaving, staying = copies if turn.startswith("the copy") else copies[::-1]
        window, stream = Live(leaving, TOKEN), Stream([one, two])
        window.subscribe("events")
        time.sleep(3)
        began = time.monotonic()
        docker("kill", "--signal", "TERM", leaving.box)
        until(lambda: leaving.ask("GET", "/readyz", timeout=2)[0] == 503, "/readyz says no", 3)
        code = int(docker("wait", leaving.box))
        took = time.monotonic() - began
        time.sleep(2)
        stream.end()
        assert not stream.failed, f"{len(stream.failed)} requests failed: {stream.failed[:3]}"
        assert window.code == 1012, f"the socket was closed with {window.code}"
        assert code == 0 and took < 25, f"ended with {code} after {took:.0f} s: {leaving.logs()[-2000:]}"
        said.append(f"{counted(staying, stream)}, gone in {took:.0f} s")
        leaving.start()
    return "; ".join(said)


def anew(one, two):
    """Both stop and start with nothing kept, and everything is still there."""
    id = notification(one, [{"table": "events"}], "SELECT toString(record.n) AS dedup_key, 'x' AS text, map('a', 'b') AS metadata FROM events")
    before = rows(one, "SELECT count() AS n FROM events")
    ingest(one, record("events", 98))  # answered, and still in Redis
    for copy in (one, two):
        docker("kill", copy.box)
    for copy in (one, two):
        copy.start()
    assert two.api("GET", "/me")["id"] == "si:pod"
    until(lambda: rows(two, "SELECT count() AS n FROM events") != before, "the last record before the end", 15)
    ingest(two, record("events", 99))
    until(lambda: [key for key, _ in events(id)] == ["98", "99"], f"both fire: {events(id)}", 20)


def remove(name):
    boxes = docker("ps", "-aq", "--filter", f"name={name}-", check=False).split()
    if boxes:
        docker("rm", "-fv", *boxes, check=False)
    docker("network", "rm", name, check=False)


def moved(one, two):
    """Accounts answers at another address: who was signed in with it stays so, on both copies. The session of
    another Accounts is not used."""
    psql = lambda sql: docker("exec", f"{NAME}-postgres", "psql", "-U", "dev", "-d", "space_station", "-tAc", sql)
    foreign = one.ask("POST", "/api/auth/session", {"slt": "slt/si:foreign"})[1]["session_token"]
    del Copy.env["SILICON_ACCOUNTS_BACKEND_URL"]  # the default from now on, but nobody answers there
    Copy.hosts = ["--add-host", "backend.accounts.teamofsilicons.com:127.0.0.1"]
    for copy in (one, two):
        copy.start()
    # What the version before stored, when Accounts and its pages had one address. Checked just now, so nobody asks.
    world = hashlib.sha256(b"https://accounts.teamofsilicons.com:spacestation").hexdigest()
    psql(f"UPDATE account_sessions SET world = '{world}', checked_at = now() WHERE id_hash = '{hashlib.sha256(TOKEN.encode()).hexdigest()}'")
    for copy in (one, two):
        assert copy.ask("GET", "/api/me", token=TOKEN)[0] == 200, "signed out by the new address"
        assert copy.ask("GET", "/api/me", token=foreign)[0] == 401, "the session of another Accounts was used"


def main(image, keep):
    one, two = Copy(image, "one"), Copy(image, "two")
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    failed = kept = False
    try:
        stores()
        until(lambda: docker("exec", f"{NAME}-postgres", "pg_isready", "-h", "127.0.0.1", "-U", "dev"), "PostgreSQL")
        if keep:
            migrated(image, one, two)
            kept = True
            url = lambda name: f"http://127.0.0.1:{port(name, 8080)}"
            return print(json.dumps({"name": NAME, "one": url("one"), "two": url("two"), "accounts": url("accounts"), "env": Copy.env}))
        for check in (lambda: migrated(image, one, two), lambda: shared(one, two), lambda: live(one, two),
                      lambda: frozen(one, two), lambda: stopped(one, two), lambda: anew(one, two), lambda: moved(one, two)):
            name = check.__code__.co_names[0]
            print(f"      {globals()[name].__doc__}")
            began = time.monotonic()
            said = check()
            print(f"ok    {name}, {time.monotonic() - began:.0f} s{': ' + said if said else ''}")
        size = int(docker("image", "inspect", "-f", "{{.Size}}", image)) / 1e6
        use = [docker("stats", "--no-stream", "--format", "{{.MemUsage}}", copy.box).split(" /")[0] for copy in (one, two)]
        print(f"      The image has {size:.0f} MB; after all this the copies use {' and '.join(use)}.")
    except BaseException as e:
        failed = True
        print(f"FAIL  {type(e).__name__}: {e}")
        for copy in (one, two):
            print(f"---- the last lines of copy {copy.name}\n{copy.logs()[-6000:]}")
        if not isinstance(e, Exception):
            raise
    finally:
        if not kept:
            remove(NAME)
    sys.exit(failed)


if __name__ == "__main__":
    if sys.argv[1] == "accounts":
        http.server.ThreadingHTTPServer(("", 8080), StandIn).serve_forever()
    if sys.argv[1] == "--remove":
        sys.exit(remove(sys.argv[2]))
    main(sys.argv[1], "--keep" in sys.argv)
