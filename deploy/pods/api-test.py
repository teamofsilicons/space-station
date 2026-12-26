#!/usr/bin/env python3
"""Asks every call of the server at least once, over HTTP and from two copies in turn: as it should be used,
without a sign-in, with somebody else's sign-in, and with wrong input. It needs Docker and Python 3, takes
about a minute and leaves nothing running.

    api-test.py                builds the image first
    IMAGE=name api-test.py

The list of calls comes from the server's source, so a new one fails this test until it is asked here too.
"""
import collections, glob, hashlib, hmac, http.client, itertools, json, os, re, secrets, socket, sys, time, traceback, urllib.parse, uuid

import two_copies as pods
from kept import two_copies
from two_copies import docker, until

WORKS, NOBODY, OTHER, WRONG = COLUMNS = "works", "not signed in", "someone else", "wrong input"
ORIGIN = pods.Copy.env["SILICON_SPACESTATION_URL"]

# What cannot be asked, because there is nothing to ask: `-` in the table.
PUBLIC = {"GET /healthz", "GET /readyz", "GET /api/health"}
NOTHING = {(route, column) for route in PUBLIC for column in (NOBODY, OTHER, WRONG)} | {(route, WRONG) for route in (
    "GET /api/me", "GET /api/auth/contexts", "POST /api/auth/logout", "GET /api/tables", "GET /api/tables/overview", "GET /api/access-token",
    "POST /api/access-token/rotate", "GET /api/api-keys", "GET /api/webhooks", "DELETE /api/silicon-webhook", "GET /api/windows",
    "GET /api/notifications", "GET /api/dev-errors")} | {("GET /api/auth/login", OTHER)}
# These have a credential of their own, or are how one gets it.
OWN = {route for route in ("GET /api/auth/login", "GET /api/auth/callback", "POST /api/auth/session", "POST /api/auth/logout", "GET /api/auth/contexts",
                           "POST /api/auth/context", "POST /api/accounts/webhook", "POST /api/ingest", "ANY /api/ws/ingest", "ANY /api/ws/mission-control")}
SQL = "SELECT toString(record.n) AS dedup_key, 'x' AS text, map('a', 'b') AS metadata FROM ourevents"


def notification(**other):
    return {"name": "check", "triggers": [{"table": "ourevents"}], "sql": SQL, "delay": "1ms", "cooldown": "1ms", **other}


# A right body for each call that takes one.
BODIES = {
    "POST /api/tables": {"id": "another"}, "PUT /api/tables/{table}": {"access": []}, "POST /api/query": {"sql": "SELECT count() AS n FROM ourevents"},
    "POST /api/api-keys": {"scopes": ["tables"]}, "POST /api/webhooks": {"url": "https://example.com/"}, "PUT /api/silicon-webhook": {"url": "https://example.com/"},
    "POST /api/windows": {"name": "Ours"}, "PUT /api/windows/{id}": {"name": "Ours too"},
    "POST /api/windows/{id}/versions": {"name": "1", "processor": "export default 1", "renderer": "export default 2"},
    "POST /api/notifications": {"def": notification()}, "PUT /api/notifications/{id}": {"def": notification(name="changed")},
}


def routes():
    """Every `.route(` in the source, as "GET /api/tables"."""
    found = set()
    for file in glob.glob(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../crates/backend/src/**/*.rs"), recursive=True):
        text = open(file).read()
        for match in re.finditer(r'\.route\(\s*"([^"]+)"', text):
            depth, end = 1, match.end()
            while depth:
                depth += {"(": 1, ")": -1}.get(text[end], 0)
                end += 1
            verbs = re.findall(r"\b(get|post|put|patch|delete|any)\(", text[match.end():end])
            assert verbs, f"{file}: cannot read {text[match.start():end]}"
            path = match[1] if match[1] in ("/healthz", "/readyz") else f"/api{match[1]}"
            found |= {f"{verb.upper()} {path}" for verb in verbs}
    return found


# ---- asking

TABLE, FAULTS, TURN = collections.defaultdict(lambda: collections.defaultdict(list)), [], None
Answer = collections.namedtuple("Answer", "said headers body text")


def fault(what):
    FAULTS.append(what)
    print(f"FAIL  {what}")


def note(column, route, said, want, more=""):
    TABLE[route][column].append(said.split()[0])
    if said != want:
        fault(f"{route}, {column}: {said} instead of {want} {more}"[:600])


class Browser:
    """Keeps the cookies, and sends what the pages send."""

    def __init__(self):
        self.cookies = {}

    def headers(self):
        session = hashlib.sha256(self.cookies.get("ss_session", "").encode()).hexdigest()
        return {"origin": ORIGIN, "cookie": "; ".join(f"{k}={v}" for k, v in self.cookies.items() if v), "x-spacestation-context": session}


def call(column, route, want, who=None, body=None, headers=(), query="", on=None, **ids):
    """One request to the copy whose turn it is. `who` is a token or a browser."""
    method, path = route.split()
    connection = http.client.HTTPConnection("127.0.0.1", (on or next(TURN)).port, timeout=30)
    sent = {"content-type": "application/json"}
    if who:
        sent |= who.headers() if isinstance(who, Browser) else {"authorization": f"Bearer {who}"}
    connection.request(method, path.format(**ids) + query, body if body is None or isinstance(body, str) else json.dumps(body), {**sent, **dict(headers)})
    answer = connection.getresponse()
    text = answer.read().decode()
    connection.close()
    body = json.loads(text) if text[:1] in ("{", "[") else text
    said = f"{answer.status} {body['error']['code']}" if answer.status >= 400 and isinstance(body, dict) else str(answer.status)
    if isinstance(who, Browser):
        who.cookies |= dict(line.split(";")[0].split("=", 1) for line in answer.headers.get_all("set-cookie") or [])
    note(column, route, said, want, text)
    if column == WORKS and method != "GET":
        time.sleep(0.05)  # what one copy changed, the other one hears a moment later
    return Answer(said, answer.headers, body, text)


class Socket(pods.Live):
    def __init__(self, path, headers=None):
        self.port, self.buffer, self.frames, self.code = next(TURN).port, b"", [], None
        self.socket = socket.create_connection(("127.0.0.1", self.port), 10)
        lines = {"host": "localhost", "connection": "Upgrade", "upgrade": "websocket", "sec-websocket-version": "13",
                 "sec-websocket-key": "AAAAAAAAAAAAAAAAAAAAAA==", **(headers or {})}
        self.socket.sendall("\r\n".join([f"GET {path} HTTP/1.1", *(f"{k}: {v}" for k, v in lines.items()), "", ""]).encode())
        while b"\r\n\r\n" not in self.buffer:
            self.buffer += self.socket.recv(4096)
        head, self.buffer = self.buffer.split(b"\r\n\r\n", 1)
        assert b" 101 " in head, head
        self.socket.settimeout(None)
        pods.threading.Thread(target=self.read, daemon=True).start()

    def say(self, frame):
        """The answer to one frame."""
        before = len(self.frames)
        self.send(frame)
        until(lambda: len(self.frames) > before or self.code, f"an answer to {frame}", 10)
        return self.frames[before] if len(self.frames) > before else {"type": "closed", "code": self.code}


def batch(key, *records, **more):
    entry = lambda record: {"key": key, "metadata": {"record_id": str(uuid.uuid4()), "event_ts_ms": int(time.time() * 1000)}, "record": record}
    return {"batch_id": str(uuid.uuid4()), "records": list(map(entry, records)), **more}


def same(what, ours, made_up):
    """Whoever asks for a thing of ours must hear exactly what they hear about one that does not exist."""
    if ours != made_up:
        fault(f"{what} shows that it exists: {ours!r}, and for one that does not: {made_up!r}")


def refusals(answer):
    """Why records of a batch were not taken."""
    return [each["code"] for each in answer.get("rejected", [])]


# ---- the checks, in an order in which each finds what it needs

def checks(one, two, accounts):
    global TURN
    TURN = itertools.cycle([one, two])
    for route in PUBLIC:
        for _ in range(2):
            call(WORKS, route, "200")

    sign_in = lambda who, **more: call(WORKS, "POST /api/auth/session", "200", body={"slt": f"slt/{who}"}, **more).body
    ours = sign_in("si:mine")
    me, stranger = ours["session_token"], sign_in("si:theirs")["session_token"]
    if call(WORKS, "GET /api/me", "200", me).body["id"] != "si:mine":
        fault("GET /api/me names somebody else")

    # ---- tables and records
    key = call(WORKS, "POST /api/tables", "201", me, {"id": "ourevents", "access": []}).body["key"]
    first = call(WORKS, "POST /api/ingest", "200", body=batch(key, {"n": 1})).body
    ingest = Socket("/api/ws/ingest")
    second = ingest.say(batch(key, {"n": 2}))
    note(WORKS, "ANY /api/ws/ingest", f"101 {second['status']}", "101 ok", second)
    assert first["status"] == "ok", first
    count = lambda: int(call(WORKS, "POST /api/query", "200", me, {"sql": "SELECT count() AS n FROM ourevents"}).body["rows"][0]["n"])
    until(lambda: count() == 2, "both records", 15)

    # Now, because it takes up to a minute until it fires.
    box = docker("inspect", "-f", "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}", f"{pods.NAME}-accounts")
    hook = {name: f"http://{box}:8080/hook/{name}" for name in ("shared", "broken", "silicon", "schedule")}
    hooks = {name: call(WORKS, "POST /api/webhooks", "201", me, {"url": hook[name]}).body for name in ("shared", "broken", "schedule")}
    each_minute = notification(name="on time", triggers=[{"schedule": "* * * * *"}], sql=SQL.replace("toString(record.n)", "toString(generateUUIDv4())") + " LIMIT 1")
    on_time = call(WORKS, "POST /api/notifications", "201", me, {"def": each_minute, "recipients": [f"webhook:{hooks['schedule']['id']}"]}).body["id"]

    until(lambda: call(WORKS, "GET /api/tables", "200", me).body[0]["records"] == 2, "the count of records", 10)
    overview = call(WORKS, "GET /api/tables/overview", "200", me).body
    assert (overview["tables"], overview["records"]) == (1, 2), overview
    activity = call(WORKS, "GET /api/tables/activity", "200", me, query="?window=1h").body
    assert [(t["id"], t["records"]) for t in activity["tables"]] == [("ourevents", 2)], activity
    call(WORKS, "PUT /api/tables/{table}", "200", me, {"access": ["@si:friend"]}, table="ourevents")

    call(WORKS, "POST /api/tables/{table}/retire", "204", me, table="ourevents")
    assert refusals(call(WORKS, "POST /api/ingest", "200", body=batch(key, {"n": 0})).body) == ["unauthorized"], "a retired table takes records"
    call(WORKS, "POST /api/tables/{table}/unretire", "204", me, table="ourevents")
    old, key = key, call(WORKS, "POST /api/tables/{table}/rotate-key", "200", me, table="ourevents").body["key"]
    assert refusals(call(NOBODY, "POST /api/ingest", "200", body=batch(old, {"n": 0})).body) == ["unauthorized"], "the old key still works"

    # ---- tokens and keys
    token = call(WORKS, "GET /api/access-token", "200", me).body["token"]
    assert call(WORKS, "GET /api/me", "200", token).body["id"] == "si:mine"
    fresh = call(WORKS, "POST /api/access-token/rotate", "200", me).body["token"]
    call(NOBODY, "GET /api/tables", "401 invalid_token", token)
    call(WORKS, "GET /api/tables", "200", fresh)
    made = call(WORKS, "POST /api/api-keys", "201", me, {"scopes": ["tables", "notifications"]}).body
    assert [k["id"] for k in call(WORKS, "GET /api/api-keys", "200", me).body] == [made["id"]]
    tables_only = call(WORKS, "POST /api/api-keys", "201", me, {"scopes": ["tables"]}).body
    call(NOBODY, "GET /api/notifications", "401 unauthorized", tables_only["key"])
    call(WORKS, "DELETE /api/api-keys/{id}", "204", me, id=tables_only["id"])
    call(NOBODY, "GET /api/tables", "401 invalid_key", tables_only["key"])

    # ---- webhooks and notifications
    assert {w["id"] for w in call(WORKS, "GET /api/webhooks", "200", me).body} == {h["id"] for h in hooks.values()}
    watch = call(WORKS, "POST /api/notifications", "201", me, {"def": notification(), "recipients": [f"webhook:{hooks[h]['id']}" for h in ("shared", "broken")]}).body["id"]
    call(WRONG, "POST /api/notifications/{id}/subscribe", "422 no_delivery_webhook", me, id=watch)
    hooks["silicon"] = call(WORKS, "PUT /api/silicon-webhook", "200", me, {"url": hook["silicon"]}).body
    assert "@si:mine" in call(WORKS, "POST /api/notifications/{id}/subscribe", "200", me, id=watch).body["recipients"]
    assert {n["id"] for n in call(WORKS, "GET /api/notifications", "200", me).body} == {watch, on_time}
    assert call(WORKS, "GET /api/notifications/{id}", "200", me, id=watch).body["def"]["name"] == "check"
    call(WORKS, "PUT /api/notifications/{id}", "200", me, {"def": notification(name="changed")}, id=watch)
    dry = call(WORKS, "POST /api/notifications/{id}/test", "200", me, id=watch).body
    assert "error" not in dry, dry

    # ---- windows and their socket
    window = call(WORKS, "POST /api/windows", "201", me, {"name": "Ours", "access": []}).body["id"]
    assert [w["id"] for w in call(WORKS, "GET /api/windows", "200", me).body] == [window]
    call(WORKS, "PUT /api/windows/{id}", "200", me, {"name": "Ours too"}, id=window)
    assert call(WORKS, "GET /api/windows/{id}", "200", me, id=window).body["name"] == "Ours too"
    version = BODIES["POST /api/windows/{id}/versions"]
    call(WORKS, "POST /api/windows/{id}/versions", "201", me, version, id=window)
    assert [v["name"] for v in call(WORKS, "GET /api/windows/{id}/versions", "200", me, id=window).body] == ["1"]
    page = Browser()
    call(WORKS, "POST /api/auth/session", "200", page, {"slt": "slt/si:mine", "browser": True})
    sockets = "ANY /api/ws/mission-control"
    context = page.headers()
    live = [Socket("/api/ws/mission-control", {"authorization": f"Bearer {me}"}),
            Socket(f"/api/ws/mission-control?account_context={context.pop('x-spacestation-context')}", context)]
    subscribe = {"type": "subscribe", "id": "s", "triggers": [{"table": "ourevents"}]}
    for each in live:
        answer = each.say(subscribe)
        note(WORKS, sockets, f"101 {answer['type']}", "101 subscribed", answer)
    live[0].send({"type": "state", "window": window, "version": "1", "json": {"shown": 7}})
    state = lambda: call(WORKS, "GET /api/windows/{id}/state", "200", me, id=window).body
    until(lambda: state()["json"] == {"shown": 7}, "the state of the window", 5)
    assert state()["metadata"]["is_live"], state()

    # ---- somebody else, before anything of ours is used again
    own_table = call(OTHER, "POST /api/tables", "201", stranger, {"id": "ourevents"}).body["key"]
    others = Socket("/api/ws/mission-control", {"authorization": f"Bearer {stranger}"})
    nobody = {"id": str(uuid.uuid4()), "table": "madeup"}
    made_table = call(OTHER, "POST /api/tables", "201", me, {"id": "onlyours"}).body["key"]
    things = {"tables": "onlyours", "api-keys": made["id"], "webhooks": hooks["shared"]["id"], "windows": window, "notifications": watch}
    known = sorted(routes() - PUBLIC - OWN)
    for route in known:
        if "{" in route:
            thing = things[route.split("/")[2]]
            said = [call(OTHER, route, "404 not_found", stranger, BODIES.get(route), id=id, table=id).text for id in (thing, nobody["table" if "{table}" in route else "id"])]
            same(f"{route} of somebody else", *said)
        elif route.startswith("GET"):
            text = call(OTHER, route, "200", stranger).text
            for mark in (*things.values(), "si:mine", ours["uuid"], *[h["id"] for h in hooks.values()], on_time, fresh, "Ours"):
                if mark in text:
                    fault(f"{route} tells somebody else about {mark}: {text[:300]}")
    # The words are the same but for the name that was asked for.
    of = lambda name, answer: answer.text.replace(name, "...")
    ask = lambda name: of(name, call(OTHER, "POST /api/query", "400 unknown_table", stranger, {"sql": f"SELECT count() FROM {name}"}))
    same("a query of somebody else's table", ask("onlyours"), ask("madeup"))
    save = lambda name: of(name, call(OTHER, "POST /api/notifications", "422 invalid_sql", stranger, {"def": notification(sql=SQL.replace("ourevents", name))}))
    same("a notification from somebody else's table", save("onlyours"), save("madeup"))
    send = lambda id: of(id, call(OTHER, "POST /api/notifications", "422 unknown_webhook", stranger, {"def": notification(), "recipients": [f"webhook:{id}"]}))
    same("a notification to somebody else's webhook", send(hooks["shared"]["id"]), send(nobody["id"]))
    call(OTHER, "POST /api/notifications", "422 invalid_recipient", stranger, {"def": notification(), "recipients": ["@si:mine"]})
    for name in ("onlyours", "madeup"):
        answer = others.say({**subscribe, "triggers": [{"table": name}]})
        note(OTHER, sockets, f"101 {answer.get('code')}", "101 forbidden", answer)
        same("a subscription to somebody else's table", answer["message"].replace(name, "..."), "table ... is not visible")
    said = [others.say({"type": "state", "window": id, "version": "1", "json": {}}) for id in (window, nobody["id"])]
    note(OTHER, sockets, f"101 {said[0].get('code')}", "101 forbidden", said[0])
    same("the state of somebody else's window", *said)
    # The same calls for things of their own leave ours alone, as the rest of this test shows.
    rows = call(OTHER, "POST /api/query", "200", stranger, {"sql": "SELECT record.n FROM ourevents"}).body["rows"]
    assert rows == [], f"a table with the name of ours has our records: {rows}"
    call(OTHER, "POST /api/access-token/rotate", "200", stranger)
    their_key = call(OTHER, "POST /api/api-keys", "201", stranger, {"scopes": ["tables"]}).body["key"]
    assert [t["id"] for t in call(OTHER, "GET /api/tables", "200", their_key).body] == ["ourevents"]
    call(OTHER, "POST /api/webhooks", "201", stranger, {"url": hook["shared"]})
    call(OTHER, "PUT /api/silicon-webhook", "200", stranger, {"url": hook["silicon"]})
    call(OTHER, "DELETE /api/silicon-webhook", "204", stranger)
    call(OTHER, "POST /api/windows", "201", stranger, {"name": "Ours"})
    assert refusals(call(OTHER, "POST /api/ingest", "200", body=batch(own_table, {"n": 500})).body) == []
    answer = ingest.say(batch(own_table, {"n": 501}))
    note(OTHER, "ANY /api/ws/ingest", f"101 {answer['status']}", "101 ok", answer)
    mixed = made_table.replace("onlyours", "ourevents")  # one table's key does not open another
    same("a table key", refusals(call(OTHER, "POST /api/ingest", "200", body=batch(mixed, {"n": 502})).body), ["unauthorized"])

    # ---- without a sign-in, or with one that does not reach
    may = {"GET /api/tables", "GET /api/tables/overview", "GET /api/tables/activity", "POST /api/query", "GET /api/notifications",
           "GET /api/notifications/{id}", "GET /api/notifications/{id}/events"}
    for route in known:
        ids = {"table": "ourevents", "id": things.get(route.split("/")[2])}
        call(NOBODY, route, "401 unauthenticated", headers={"origin": ORIGIN}, **ids)
        if not route.startswith("GET"):
            call(NOBODY, route, "403 bad_origin", **ids)
            call(NOBODY, route, "403 bad_origin", page, headers={"origin": "http://localhost:3001"}, **ids)
        call(NOBODY, route, "401 unsupported_bearer", "nonsense", **ids)
        call(NOBODY, route, "401 unauthenticated", f"sscli-{secrets.token_hex(32)}", **ids)
        if route != "GET /api/me":
            call(NOBODY, route, "409 context_changed", page, headers={"x-spacestation-context": "another"}, **ids)
        if route in may:
            call(WORKS, route, "200", made["key"], BODIES.get(route), **ids)
        else:
            call(NOBODY, route, "401 unsupported_bearer" if route == "GET /api/me" else "401 unauthorized", made["key"], BODIES.get(route), **ids)
    for headers, code in (({}, 4403), ({"origin": ORIGIN}, 4401), ({"authorization": f"Bearer {made['key']}"}, 4401), ({"authorization": "Bearer nonsense"}, 4401)):
        refused = Socket("/api/ws/mission-control", headers)
        until(lambda: refused.code, "the socket closes", 10)
        note(NOBODY, sockets, str(refused.code), str(code))
    unknown = batch(f"table-ourevents-{secrets.token_hex(16)}", {"n": 503})
    assert refusals(call(NOBODY, "POST /api/ingest", "200", body=unknown).body) == ["unauthorized"]
    note(NOBODY, "ANY /api/ws/ingest", f"101 {refusals(ingest.say(unknown))}", "101 ['unauthorized']")

    # ---- wrong input
    for route in known:
        if "{id}" in route:
            call(WRONG, route, "400 bad_path", me, BODIES.get(route), id="not-an-id")
        if "{table}" in route:
            call(WRONG, route, "404 not_found", me, BODIES.get(route), table="madeup")
        if route in BODIES:
            for body in ("{", "[]", ""):
                call(WRONG, route, "400 bad_json", me, body, **nobody)
    wrong = lambda route, *cases, **ids: [call(WRONG, route, want, me, body, **ids) for body, want in cases]
    wrong("POST /api/tables", ({"id": "Not one!"}, "400 invalid_table_id"), ({"id": "ourevents"}, "409 exists"), ({"id": "x", "access": ["@nobody"]}, "400 invalid_access"))
    wrong("PUT /api/tables/{table}", ({"access": ["@nobody"]}, "400 invalid_access"), table="ourevents")
    call(WRONG, "GET /api/tables/activity", "400 invalid_window", me, query="?window=7")
    wrong("POST /api/query", ({"sql": "SELEC 1"}, "400 parse"), ({"sql": "DROP TABLE ourevents"}, "400 not_a_query"), ({"sql": "SELECT 1; SELECT 2"}, "400 multiple_statements"),
          ({"sql": "SELECT * FROM system.users"}, "400 qualified_name"), ({"sql": "SELECT * FROM url('http://localhost/', 'CSV')"}, "400 table_function"),
          ({"sql": "SELECT nothing(1) FROM ourevents"}, "400 query_failed"))
    wrong("POST /api/api-keys", ({"scopes": []}, "400 invalid_scopes"), ({"scopes": ["all"]}, "400 invalid_scopes"))
    for route in ("POST /api/webhooks", "PUT /api/silicon-webhook"):
        wrong(route, *[({"url": url}, "400 invalid_url") for url in ("nonsense", "ftp://example.com/", "https://a:b@example.com/")])
    wrong("POST /api/windows", ({"name": ""}, "400 invalid_name"), ({"name": "x", "access": ["@nobody"]}, "400 invalid_access"))
    wrong("PUT /api/windows/{id}", ({"name": ""}, "400 invalid_name"), ({"access": ["@nobody"]}, "400 invalid_access"), id=window)
    wrong("POST /api/windows/{id}/versions", (version, "409 duplicate_name"), ({**version, "name": ""}, "400 invalid_name"),
          ({**version, "name": "2", "renderer": f"send('{key}')"}, "422 secret_in_code"), id=window)
    for route in ("POST /api/notifications", "PUT /api/notifications/{id}"):
        wrong(route, *[({"def": notification(**change)}, f"422 {code}") for change, code in (
            ({"name": " "}, "invalid_name"), ({"delay": "soon"}, "invalid_duration"), ({"triggers": []}, "invalid_trigger"), ({"triggers": [{"table": "madeup"}]}, "invalid_trigger"),
            ({"triggers": [{"schedule": "daily"}]}, "invalid_cron"), ({"sql": "SELECT"}, "invalid_sql"), ({"sql": "SELECT 1 AS n FROM ourevents"}, "invalid_sql_shape"))],
              ({"def": notification(), "recipients": ["webhook:none"]}, "422 unknown_webhook"), id=watch)
    call(WRONG, "POST /api/ingest", "400 bad_json", body="{")
    call(WRONG, "POST /api/ingest", "400 invalid_batch", body={"records": []})
    assert refusals(call(WRONG, "POST /api/ingest", "200", body=batch(key, ["a list"])).body) == ["invalid"]
    note(WRONG, "ANY /api/ws/ingest", f"101 {refusals(ingest.say(batch(key, ['a list'])))}", "101 ['invalid']")
    answer = ingest.say({"records": "none"})
    note(WRONG, "ANY /api/ws/ingest", f"{answer['code']} {answer['type']}", "1005 closed")
    for frame, code in (({"type": "dance"}, "bad_frame"), ({**subscribe, "triggers": [{"table": "ourevents", "where": "1 +"}]}, "invalid_trigger"),
                        ({"type": "state", "window": window, "version": "9", "json": {}}, "version_not_current")):
        answer = live[0].say(frame)
        note(WRONG, sockets, f"101 {answer.get('code')}", f"101 {code}", answer)

    browser(ours)
    from_accounts(accounts, me)
    renamed_cookies(me)

    # ---- one record, and everything that follows from it
    assert refusals(call(WORKS, "POST /api/ingest", "200", body=batch(key, {"n": 3})).body) == []
    for each in live:
        until(lambda: each.seen("trigger") and each.seen("notification"), f"both frames: {each.frames}", 15)
        each.send({"type": "unsubscribe", "id": "s"})
    if others.seen("trigger") or others.seen("notification"):
        fault(f"somebody else's socket heard of our record: {others.frames}")
    assert [e["dedup_key"] for e in call(WORKS, "GET /api/notifications/{id}/events", "200", me, id=watch).body] == ["3"]
    if count() != 3:
        fault(f"{count()} records instead of 3")
    sent = lambda name: [c for c in json.loads(get(accounts, "/hook/calls")) if c["path"] == f"/hook/{name}"]
    for name, times in (("shared", 1), ("silicon", 1), ("broken", 2), ("schedule", 1)):
        until(lambda: len(sent(name)) >= times, f"the webhook {name}", 75)
        for sending in sent(name):
            at = sending["headers"]["x-space-station-timestamp"]
            right = "v1=" + hmac.new(hooks[name]["secret"].encode(), f"{at}.{sending['body']}".encode(), "sha256").hexdigest()
            assert sending["headers"]["x-space-station-signature"] == right, f"the signature for {name}: {sending}"
            assert set(json.loads(sending["body"])) == {"dedup_key", "text", "metadata"}, sending
    assert len({c["headers"]["x-space-station-event-id"] for c in sent("broken")}) == 1, "the second try has another event id"
    assert call(WORKS, "GET /api/notifications/{id}/events", "200", me, id=on_time).body, "the schedule fired and left no event"
    print("ok    a record reached both sockets and three webhooks, one of them at the second try, and the schedule fired")

    # ---- and away with it
    assert call(WORKS, "DELETE /api/notifications/{id}/subscribe", "200", me, id=watch).body["recipients"] == [f"webhook:{hooks[h]['id']}" for h in ("shared", "broken")]
    call(WORKS, "DELETE /api/silicon-webhook", "204", me)
    call(WORKS, "DELETE /api/webhooks/{id}", "204", me, id=hooks["broken"]["id"])
    assert call(WORKS, "GET /api/notifications/{id}", "200", me, id=watch).body["recipients"] == [f"webhook:{hooks['shared']['id']}"]
    call(WORKS, "DELETE /api/notifications/{id}", "204", me, id=on_time)
    call(WORKS, "DELETE /api/windows/{id}", "204", me, id=window)
    call(WORKS, "DELETE /api/tables/{table}", "204", me, table="ourevents")
    assert not call(WORKS, "GET /api/notifications/{id}", "200", me, id=watch).body["enabled"]
    assert "ourevents was deleted" in call(WORKS, "GET /api/dev-errors", "200", me).body[0]["message"]
    call(WORKS, "POST /api/auth/logout", "204", me)
    call(NOBODY, "GET /api/me", "401 unauthenticated", me)


def get(address, path, method="GET", body=None):
    connection = http.client.HTTPConnection(address.split("//")[1], timeout=10)
    connection.request(method, path, body)
    return connection.getresponse().read().decode()


def browser(ours):
    """Signing in with Accounts' page, two accounts in one browser, and the way back to the command line."""
    login, callback, session = "GET /api/auth/login", "GET /api/auth/callback", "POST /api/auth/session"
    contexts, select, logout = "GET /api/auth/contexts", "POST /api/auth/context", "POST /api/auth/logout"
    asked = lambda answer: dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(answer.headers["location"]).query))

    def sign_in(page, who, query=""):
        state = asked(call(WORKS, login, "303", page, query=query))["state"]
        return call(WORKS, callback, "303", page, query=f"?code=code/{who}&state={state}")

    page, other = Browser(), Browser()
    assert sign_in(page, "c:person", "?next=/windows").headers["location"] == f"{ORIGIN}/windows"
    assert call(WORKS, "GET /api/me", "200", page).body["id"] == "c:person"
    call(WRONG, "PUT /api/silicon-webhook", "403 silicons_only", page, {"url": "https://example.com/"})
    call(WRONG, "DELETE /api/silicon-webhook", "403 silicons_only", page)
    sign_in(page, "c:second")
    sign_in(other, "c:stranger")
    both = {c["actor"]: c for c in call(WORKS, contexts, "200", page).body}
    assert set(both) == {"c:person", "c:second"} and both["c:second"]["selected"], both
    assert [c["actor"] for c in call(OTHER, contexts, "200", other).body] == ["c:stranger"], "a browser sees the accounts of another"
    assert call(NOBODY, contexts, "200").body == []

    first = both["c:person"]["context_id"]
    same("an account in somebody else's browser", *[call(OTHER, select, "401 session_expired", other, {"context_id": id}).text for id in (first, "0" * 64)])
    call(NOBODY, select, "401 session_expired", headers={"origin": ORIGIN}, body={"context_id": first})
    call(NOBODY, select, "403 bad_origin", body={"context_id": first})
    call(WRONG, select, "400 bad_json", page, "{")
    call(WORKS, select, "204", page, {"context_id": first})
    assert call(WORKS, "GET /api/me", "200", page).body["id"] == "c:person"

    call(NOBODY, logout, "403 bad_origin")
    call(NOBODY, logout, "401 unsupported_bearer", "nonsense")
    call(NOBODY, logout, "204", headers={"origin": ORIGIN})
    call(OTHER, logout, "409 context_changed", page, headers={"x-spacestation-context": first[::-1]})
    call(WORKS, logout, "204", page)
    assert call(WORKS, "GET /api/me", "200", page).body["id"] == "c:second", "the other account is not selected after signing out"

    # A sign-in belongs to the browser that began it.
    begun = Browser()
    state = asked(call(WORKS, login, "303", begun))["state"]
    back = f"?code=code/c:person&state={state}"
    call(NOBODY, callback, "401 session_expired", query=back)
    call(OTHER, callback, "401 session_expired", other, query=back)
    call(WRONG, callback, "401 session_expired", begun, query="?code=code/c:person&state=another")
    call(WRONG, callback, "400 login_refused", begun, query=f"?state={state}")
    for query, code in (("?cli=80&state=x", "invalid_cli"), ("?cli=8123", "invalid_state"), ("?identity_kind=silicon", "slt_required"), ("?attempt_id=1", "invalid_attempt")):
        call(WRONG, login, f"400 {code}", query=query)
    away = asked(call(WORKS, login, "303", query="?next=//example.com/"))
    assert away["redirect_uri"].endswith("/api/auth/callback"), away
    call(NOBODY, login, "303")

    # The command line gets a code, which works once and only with the word it began with.
    handoff = asked(sign_in(Browser(), "c:person", "?cli=8123&state=word"))
    assert handoff["state"] == "word", handoff
    call(OTHER, session, "401 session_expired", body={"code": handoff["code"], "state": "another"})
    token = call(WORKS, session, "200", body=handoff).body["session_token"]
    call(OTHER, session, "401 session_expired", body=handoff)
    assert call(WORKS, "GET /api/me", "200", token).body["id"] == "c:person"
    call(NOBODY, session, "401 invalid_slt", body={"slt": "refused"})
    call(NOBODY, session, "403 bad_origin", body={"slt": "slt/si:mine", "browser": True})
    call(WRONG, session, "400 invalid_exchange", body={})
    call(WRONG, session, "400 bad_json", body="{")
    print("ok    signing in and out, in the browser and for the command line")


def from_accounts(accounts, me):
    """What Accounts tells us holds at once, on both copies."""
    route, ours = "POST /api/accounts/webhook", pods.Copy.env["SILICON_ACCOUNTS_WEBHOOK_SECRET"]

    def tell(column, want, kind, uuid_, secret=ours, app="spacestation", at=None, id=None, **data):
        body = json.dumps({"event_id": (id := id or str(uuid.uuid4())), "app_id": app, "type": kind,
                           "occurred_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + 1)), "data": {"uuid": uuid_, **data}})
        at = str(at or int(time.time()))
        signature = hmac.new(secret.encode(), f"{at}.{body}".encode(), "sha256").hexdigest()
        return call(column, route, want, body=body, headers={"x-accounts-timestamp": at, "x-accounts-signature": f"v1={signature}",
                                                             "x-accounts-event-id": id, "x-accounts-event-type": kind})

    sign_in = lambda who: call(WORKS, "POST /api/auth/session", "200", body={"slt": f"slt/{who}"}).body
    says = lambda want, who: [call(WORKS if want == "200" else NOBODY, "GET /api/me", want, who["session_token"]).body for _ in range(2)]

    moves, leaves, ends = map(sign_in, ("si:moves", "si:leaves", "si:ends"))
    says("200", moves), says("200", leaves), says("200", ends)
    key = call(WORKS, "POST /api/tables", "201", leaves["session_token"], {"id": "last"}).body["key"]
    assert refusals(call(WORKS, "POST /api/ingest", "200", body=batch(key, {"n": 1})).body) == []

    refused = "401 invalid_webhook_signature"
    call(NOBODY, route, refused, body="{}")
    tell(OTHER, refused, "account.deleted", leaves["uuid"], secret="another")
    tell(OTHER, refused, "account.deleted", leaves["uuid"], app="another")
    tell(WRONG, refused, "account.deleted", leaves["uuid"], at=int(time.time()) - 400)
    at = str(int(time.time()))
    call(WRONG, route, "400 invalid_webhook", body="[]", headers={"x-accounts-timestamp": at, "x-accounts-signature": "v1=" + hmac.new(ours.encode(), f"{at}.[]".encode(), "sha256").hexdigest()})
    says("200", leaves)

    once = str(uuid.uuid4())
    tell(WORKS, "204", "account.id_changed", moves["uuid"], id=once, new_id="si:moved")
    tell(WORKS, "204", "account.id_changed", moves["uuid"], id=once, new_id="si:again")  # one event, told twice
    until(lambda: {answer["id"] for answer in says("200", moves)} == {"si:moved"}, "the new id", 5)
    get(accounts, "/v1/oauth/revoke", "POST", "token=oat/si:ends")
    tell(WORKS, "204", "membership.signed_out", ends["uuid"])
    call(NOBODY, "GET /api/me", "401 session_expired", ends["session_token"])  # whoever finds out removes it
    says("401 unauthenticated", ends)
    tell(WORKS, "204", "account.deleted", leaves["uuid"])
    says("401 unauthenticated", leaves)
    assert refusals(call(NOBODY, "POST /api/ingest", "200", body=batch(key, {"n": 2})).body) == ["unauthorized"], "a deleted account still takes records"
    call(WORKS, "GET /api/me", "200", me)
    print("ok    what Accounts says about a sign-in or an account holds on both copies")


def renamed_cookies(me):
    """Over https the cookies have other names than before: a browser signs in once more, a stored sign-in goes on."""
    env = pods.Copy.env
    pods.Copy.env = {**env, "SILICON_SPACESTATION_BACKEND_URL": "https://backend.spacestation.test"}
    try:
        copy = pods.Copy(docker("inspect", "-f", "{{.Config.Image}}", f"{pods.NAME}-one"), "https")
        copy.start()
    finally:
        pods.Copy.env = env
    page = Browser()
    call(WORKS, "POST /api/auth/session", "200", page, {"slt": "slt/si:mine", "browser": True}, on=copy)
    assert set(page.cookies) == {"__Host-ss_session", "__Host-ss_accounts"}, set(page.cookies)
    secret = page.cookies["__Host-ss_session"]
    context = {"origin": ORIGIN, "x-spacestation-context": hashlib.sha256(secret.encode()).hexdigest()}
    call(WORKS, "GET /api/tables", "200", headers={**context, "cookie": f"__Host-ss_session={secret}"}, on=copy)
    call(NOBODY, "GET /api/tables", "401 unauthenticated", headers={**context, "cookie": f"ss_session={secret}"}, on=copy)
    call(NOBODY, "GET /api/me", "401 unauthenticated", headers={**context, "cookie": f"ss_session={secret}"}, on=copy)
    call(WORKS, "GET /api/me", "200", me, on=copy)
    print("ok    a cookie under its old name is refused, and a stored sign-in goes on")


def report():
    """The table, and whether anything is missing in it."""
    there = routes()
    print(f"\n{'':44}" + "".join(f"{column:24}" for column in COLUMNS))
    for route in sorted(there | set(TABLE), key=lambda r: (r.split()[1], r)):
        cells = [" ".join(sorted(set(TABLE[route][column]))) or ("-" if (route, column) in NOTHING else "MISSING") for column in COLUMNS]
        print(f"{route:44}" + "".join(f"{cell:24}" for cell in cells).rstrip())
        for column, cell in zip(COLUMNS, cells):
            if cell == "MISSING":
                fault(f"nobody asks {route}, {column}")
        if route not in there:
            fault(f"{route} is not in the source")
    print(f"\n{len(there)} calls, asked {sum(len(said) for columns in TABLE.values() for said in columns.values())} times")


def main():
    began = time.monotonic()
    with two_copies() as (one, two, accounts):
        started = time.monotonic()
        try:
            checks(one, two, accounts)
            report()
        except Exception as e:
            fault(f"{type(e).__name__}: {e}")
            traceback.print_exc(file=sys.stdout)
            for copy in (one, two):
                print(f"---- the last lines of copy {copy.name}\n{copy.logs()[-3000:]}")
        print(f"{time.monotonic() - started:.0f} s, and {started - began:.0f} s to start the copies")
    sys.exit(bool(FAULTS))


if __name__ == "__main__":
    main()
