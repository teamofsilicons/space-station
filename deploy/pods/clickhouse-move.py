#!/usr/bin/env python3
"""Copies the records to a new ClickHouse and proves that every one of them arrived.

    clickhouse-move.py backup TO [BASE]                         the old one writes a backup: everything, or
                                                                only what the backup BASE does not have
    clickhouse-move.py restore FROM [--practice] [--replace]    the new one reads it
    clickhouse-move.py compare [--practice]                     the proof alone

TO, BASE and FROM are places in ClickHouse's own words, such as "S3('https://bucket.example/last')" or
"File('last.zip')". The environment says where the servers are, written as for the server itself:
OLD_CLICKHOUSE_URL, NEW_CLICKHOUSE_URL and, for `backup`, REDIS_URL.

`--practice` is for a backup of an earlier hour while the old server goes on: it compares what the backup
can have, and without OLD_CLICKHOUSE_URL nothing at all. `--replace` puts other records that the new one
already has aside, under another name; without it they are a reason to stop.

The old one is only ever read. Everything can be run again. After `restore` comes the server's `migrate`:
a backup holds no users, profiles or row policies.
"""
import argparse, base64, os, re, socket, ssl, sys, time, urllib.error, urllib.parse, urllib.request, uuid

ARRIVING = "records_arriving"


class ClickHouse:
    def __init__(self, name):
        url = urllib.parse.urlsplit(os.environ[f"{name.upper()}_CLICKHOUSE_URL"])
        self.name, self.database = name, url.path.strip("/")
        if not re.fullmatch(r"\w+", self.database):
            sys.exit(f"{name.upper()}_CLICKHOUSE_URL is http(s)://user:password@host:port/database")
        self.url = f"{url.scheme}://{url.hostname}:{url.port or (8443 if url.scheme == 'https' else 8123)}/"
        user, password = (urllib.parse.unquote(part or "") for part in (url.username, url.password))
        self.sign_in = "Basic " + base64.b64encode(f"{user}:{password}".encode()).decode()

    def ask(self, sql, **settings):
        """The answer's lines, each split into its columns."""
        query = urllib.parse.urlencode({"wait_end_of_query": 1, "default_format": "TSV", **settings})
        request = urllib.request.Request(f"{self.url}?{query}", sql.encode(), {"authorization": self.sign_in})
        try:
            with urllib.request.urlopen(request, timeout=6 * 3600) as answer:
                return [line.split("\t") for line in answer.read().decode().splitlines()]
        except urllib.error.HTTPError as e:
            sys.exit(f"the {self.name} ClickHouse: {e.read().decode().strip()[:2000]}")
        except OSError as e:
            sys.exit(f"the {self.name} ClickHouse does not answer: {e}")

    def work(self, sql, base=None):
        """BACKUP or RESTORE. It can take long, so nobody holds a connection open for it."""
        id = str(uuid.uuid4())
        self.ask(f"{sql} SETTINGS id = '{id}'{f', base_backup = {base}' if base else ''} ASYNC")
        while True:
            [[status, error, files, size]] = self.ask(f"SELECT status, error, num_files, formatReadableSize(total_size) FROM system.backups WHERE id = '{id}'")
            if status in ("BACKUP_CREATED", "RESTORED"):
                return f"{files} files, {size}"
            if not status.startswith(("CREATING", "RESTORING")):
                sys.exit(f"the {self.name} ClickHouse: {status}: {error[:2000]}")
            time.sleep(1)

    def has(self, table):
        return self.ask(f"EXISTS TABLE {self.database}.{table}") == [["1"]]


def sums(server, table="records", upto=None):
    """Per account and table: how many records, the highest cursor, and one number made of every column of
    every record, in which their order does not count and one that is there twice does. JSON goes in with the
    type of each value, so that 1 and "1" are different. `upto`, an earlier answer, says up to which cursors to look."""
    columns = server.ask(f"SELECT name, type FROM system.columns WHERE database = '{server.database}' AND table = '{table}' ORDER BY position", readonly=1)
    parts = [f"toJSONString({name}), toString(JSONAllPathsWithTypes({name}))" if type.startswith("JSON") else name for name, type in columns]
    where = ""
    if upto:  # the names are escaped already, as the answer they come from has them
        names, cursors = ",".join(f"'{org}/{table}'" for org, table in upto), ",".join(str(cursor) for _, cursor, _ in upto.values())
        where = f"WHERE cursor <= transform(concat(org_id, '/', table_id), [{names}], [{cursors}], 0)"
    # One core and small blocks: a small server has other work, and a record can be large.
    found = server.ask(f"SELECT org_id, table_id, count(), max(cursor), sum(sipHash64({', '.join(parts)})) FROM {server.database}.{table} {where} "
                       "GROUP BY org_id, table_id ORDER BY org_id, table_id",
                       readonly=1, max_threads=1, max_block_size=1024, max_query_size=1 << 30, output_format_json_quote_64bit_integers=0)
    return columns, {(org, table): (int(n), int(cursor), checksum) for org, table, n, cursor, checksum in found}


def prove(old, new, table, practice):
    """Ends the program at the first difference."""
    layout, copy = sums(new, table)
    if old:
        before, there = sums(old, upto=copy if practice else None)
        if before != layout:
            sys.exit(f"DIFFERENT: the old one has the columns {before}, the new one {layout}")
        for key in sorted({*there, *copy}):
            if practice and key not in there:
                print(f"account {key[0]}, table {key[1]}: deleted since the backup")
            elif there.get(key) != copy.get(key):
                told = [f"{n} records, highest cursor {cursor}, checksum {checksum}" for n, cursor, checksum in (side.get(key, (0, 0, 0)) for side in (there, copy))]
                sys.exit(f"DIFFERENT: account {key[0]}, table {key[1]}\n  old: {told[0]}\n  new: {told[1]}")
    records = f"{sum(n for n, _, _ in copy.values())} records in {len(copy)} tables of {len({org for org, _ in copy})} accounts"
    print(f"{records}: {'the same on both sides' if old else 'NOT compared, OLD_CLICKHOUSE_URL is not set'}")
    return copy


def backup(old, to, base):
    # A record that was answered may still be in Redis alone, and whoever holds the lease writes.
    url = urllib.parse.urlsplit(os.environ["REDIS_URL"])
    redis = socket.create_connection((url.hostname, url.port or 6379), 10)
    if url.scheme == "rediss":
        redis = ssl.create_default_context().wrap_socket(redis, server_hostname=url.hostname)
    answers = redis.makefile("rb")

    def ask(*command):
        redis.sendall(b"".join([b"*%d\r\n" % len(command), *(b"$%d\r\n%s\r\n" % (len(word), word) for word in map(str.encode, command))]))
        answer = answers.readline().decode().strip()
        if answer[:1] not in ("+", ":"):
            sys.exit(f"Redis: {answer or 'no answer'}")
        return answer[1:]

    if url.password:
        ask("AUTH", *([urllib.parse.unquote(url.username)] if url.username else []), urllib.parse.unquote(url.password))
    ask("SELECT", url.path.strip("/") or "0")
    if ask("EXISTS", "lease:engine") != "0":
        sys.exit("a server is still running: stop every copy first")
    if (ask("LLEN", "staging"), ask("EXISTS", "flushing")) != ("0", "0"):
        sys.exit("records are still waiting in Redis: start a server, wait until `staging` and `flushing` are gone, and stop it")
    before = sums(old)
    print("written:", old.work(f"BACKUP TABLE {old.database}.records TO {to}", base))
    if sums(old) != before:
        sys.exit("DIFFERENT: records changed while the backup was made")


def restore(old, new, place, practice, replace):
    name = f"{new.database}.records"
    new.ask(f"CREATE DATABASE IF NOT EXISTS {new.database}")
    new.ask(f"DROP TABLE IF EXISTS {new.database}.{ARRIVING} SYNC")  # of a run that was interrupted
    print("read:", new.work(f"RESTORE TABLE {(old or new).database}.records AS {new.database}.{ARRIVING} FROM {place}"))
    arrived = prove(old, new, ARRIVING, practice)
    there = sums(new)[1] if new.has("records") else None
    if there and there != arrived:
        if not replace:
            sys.exit(f"the new one has other records already: {sum(n for n, _, _ in there.values())} in {len(there)} tables. --replace puts them aside")
        aside = f"records_before_{int(time.time())}"
        new.ask(f"RENAME TABLE {name} TO {new.database}.{aside}, {new.database}.{ARRIVING} TO {name}")
        return print(f"in place; what was there is now {aside}")
    if there:
        new.ask(f"DROP TABLE {new.database}.{ARRIVING} SYNC")
        return print("they were in place already")
    if there is not None:
        new.ask(f"DROP TABLE {name} SYNC")  # empty, as `migrate` makes it
    new.ask(f"RENAME TABLE {new.database}.{ARRIVING} TO {name}")
    print("in place; now run `migrate`")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", choices=("backup", "restore", "compare"))
    parser.add_argument("places", nargs="*")
    parser.add_argument("--practice", action="store_true")
    parser.add_argument("--replace", action="store_true")
    args = parser.parse_args()
    if len(args.places) not in {"backup": (1, 2), "restore": (1,), "compare": (0,)}[args.command]:
        parser.error("backup TO [BASE], restore FROM or compare")
    old = None if args.practice and "OLD_CLICKHOUSE_URL" not in os.environ else ClickHouse("old")
    if args.command == "backup":
        return backup(old, *(args.places + [None])[:2])
    new = ClickHouse("new")
    if args.command == "restore":
        return restore(old, new, args.places[0], args.practice, args.replace)
    prove(old, new, "records", args.practice)


if __name__ == "__main__":
    main()
