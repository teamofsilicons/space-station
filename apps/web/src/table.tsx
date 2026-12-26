"use client";
// One table: how much it is receiving, and its records, newest first. Following shows records as they
// arrive; otherwise pages are cut below a cursor and stay put while new records are only counted. A
// table that holds nothing yet follows by itself and says how to send the first record.
import { useCallback, useEffect, useRef, useState } from "react";
import { Badge } from "@teamofsilicons/silicon-ui/badge";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { Input } from "@teamofsilicons/silicon-ui/input";
import { Switch } from "@teamofsilicons/silicon-ui/switch";
import type { Table } from "../lib/api";
import { recordsBefore, type TableRecord } from "../lib/table-records";
import { GAP, useApi } from "./data";
import { Icon } from "./icons";
import { connected, watch } from "./listen";
import { PeriodPicker, Throughput, useActivity } from "./overview";
import { Sources } from "./sources";
import { onScreen, useStore } from "./store";
import { useTab, useTitle } from "./tab";
import { Ago, count, duration, ErrorText, later, Loading, Page, plural, rate, Segmented } from "./ui";

const JsonViewer = later(() => import("@teamofsilicons/silicon-ui/json-viewer").then((m) => m.JsonViewer));
const SendRecord = later(() => import("./send-record").then((m) => m.SendRecord));
const SIZES = ["25", "50", "100"] as const;

export function TableView() {
  const { route, visible } = useTab();
  const id = route.id;
  useTitle(id);
  const tables = useApi<Table[]>("/tables?retired=all", 15_000);
  const { data: activity, held, of, period } = useActivity([id]);
  const table = tables.data?.find((t) => t.id === id);
  if (!tables.data) return <div className="page-body"><Loading error={tables.error} lines={8} /></div>;
  if (!table) return <Page title={id} about="This table does not exist, or this account cannot read it." className="narrow">{null}</Page>;
  const now = of.get(id);
  return (
    <Page
      className="wide"
      title={<code>{id}</code>}
      about={
        <>
          {table.retired_at && <Badge size="sm">Retired</Badge>} {plural(table.records, "record")}
          {now && ` · ${rate(now.per_s)} now`}
          {now?.lag_ms != null && ` · ${duration(now.lag_ms)} delay`} · created by {table.created_by} <Ago at={table.created_at} />
        </>
      }
      actions={activity && !table.retired_at && <PeriodPicker />}
    >
      {activity && now && (
        <div className="panel">
          <Throughput activity={activity} table={id} held={held} height={140} />
        </div>
      )}
      <Records table={table} visible={visible} perSecond={now && (now.per_s || now.records / (period.ms / 1000))} period={period.ms} />
    </Page>
  );
}

function Records({ table, visible, perSecond, period }: { table: Table; visible: boolean; perSecond?: number; period: number }) {
  const [pages, setPages] = useState<TableRecord[][]>([]);
  const [page, setPage] = useState(0);
  const [size, setSize] = useState<(typeof SIZES)[number]>("25");
  const [draft, setDraft] = useState("");
  const [where, setWhere] = useState("");
  const [following, setFollowing] = useState(!table.records && !table.retired_at);
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState("");
  const [open, setOpen] = useState<string>();
  /** How many records the table held when the first page was read: anything past it is new. */
  const [seen, setSeen] = useState(table.records);
  const total = useRef(table.records);
  total.current = table.records;
  const run = useRef(0);
  const answered = useRef(0);

  /** Reads page `index`, below the last record of the one before. A newer read makes this one void. */
  const read = useCallback(
    async (index: number, before?: string) => {
      const n = ++run.current;
      const held = total.current;
      setBusy(true);
      try {
        const rows = await recordsBefore(table.id, before, Number(size), where);
        if (n !== run.current) return;
        setPages((old) => [...old.slice(0, index), rows]);
        setPage(index);
        setError("");
        if (!index) setSeen(Math.max(held, rows.length));
      } catch (e) {
        if (n === run.current) setError((e as Error).message);
      } finally {
        answered.current = Date.now();
        if (n === run.current) setBusy(false);
      }
    },
    [table.id, size, where],
  );
  useEffect(() => void read(0), [read]);
  // Following reads the newest page again when records landed, but not all the time and not while a record is
  // being read. While the backend cannot say that some did, it just reads.
  const seeing = useStore(onScreen);
  const pause = !following || !visible || !seeing || !!open || page > 0;
  const told = useStore(connected);
  const [landed, setLanded] = useState(false);
  useEffect(() => (pause ? undefined : watch(table.id, () => setLanded(true))), [pause, table.id]);
  useEffect(() => {
    if (pause || busy || (told && !landed && !error)) return;
    const next = () => (setLanded(false), read(0));
    const timer = setTimeout(next, answered.current + (error ? 10_000 : GAP) - Date.now());
    return () => clearTimeout(timer);
  }, [pause, busy, pages, error, read, told, landed]);

  const rows = pages[page];
  // The list of tables is polled more slowly than records arrive, so what is already shown is not counted as new.
  const top = Number(pages[0]?.[0]?.cursor ?? table.watermark);
  const fresh = Math.min(table.records - seen, table.watermark - top);
  const go = (index: number) => {
    setOpen(undefined);
    if (pages[index]) setPage(index);
    else read(index, pages[index - 1]?.at(-1)?.cursor);
  };
  const more = !!pages[page + 1] || rows?.length === Number(size);
  const narrow = (to: string) => {
    if (where.includes(to)) return;
    const both = where ? `${where} AND ${to}` : to;
    setOpen(undefined);
    setDraft(both);
    setWhere(both);
  };
  return (
    <>
      {perSecond ? <Sources table={table.id} perSecond={perSecond} period={period} visible={visible} narrow={narrow} /> : null}
      <section className="section">
        <div className="section-head">
          <h2>Records</h2>
          <Switch label={following && open ? "Paused while a record is open" : "Follow"} checked={following} disabled={!!table.retired_at} onCheckedChange={(on) => (setFollowing(on), on && (setPage(0), read(0)))} />
        </div>
        <form
          className="filters"
          onSubmit={(e) => {
            e.preventDefault();
            setOpen(undefined);
            if (draft === where) read(0);
            else setWhere(draft);
          }}
        >
          <Input label="Only records where" prefix={"where\u00a0"} placeholder="record.amount::Float64 > 5" spellCheck={false} autoComplete="off" autoCapitalize="off" className="code" value={draft} onChange={(e) => setDraft(e.currentTarget.value)} />
          <Button type="submit" variant="secondary" size="md">
            {where && !draft ? "Show all" : "Filter"}
          </Button>
          <Segmented label="Records per page" value={size} options={SIZES} onChange={(v) => (setOpen(undefined), setSize(v))} />
        </form>
        <ErrorText title="The records could not be read" message={error} />
        <div className="records">
          {fresh > 0 && !following && !where && (
            <Button variant="soft" size="sm" className="fresh" onClick={() => (setOpen(undefined), read(0))}>
              {`Show ${count(fresh)} new ${fresh === 1 ? "record" : "records"}`}
            </Button>
          )}
          {!rows ? (
            !error && <Loading lines={8} />
          ) : rows.length ? (
            <ol data-following={following || undefined}>
              {rows.map((row) => (
                <li key={row.cursor}>
                  <Record row={row} open={open === row.cursor} toggle={(on) => setOpen(on ? row.cursor : undefined)} />
                </li>
              ))}
            </ol>
          ) : where ? (
            <p className="note">No record matches.</p>
          ) : (
            <div className="first-record">
              <p className="waiting" role="status">
                <i className="dot wait" /> {table.retired_at ? "This table is retired and holds no records." : "Waiting for the first record. It shows up here by itself."}
              </p>
              {!table.retired_at && <SendRecord table={table.id} />}
            </div>
          )}
        </div>
        {(page > 0 || more) && (
          <div className="pager">
            <span>Page {page + 1}, newest first</span>
            <Button variant="secondary" size="sm" disabled={busy || !page} onClick={() => go(page - 1)}>
              <Icon name="back" /> Newer
            </Button>
            <Button variant="secondary" size="sm" disabled={busy || !more} onClick={() => go(page + 1)}>
              Older <Icon name="forward" />
            </Button>
          </div>
        )}
      </section>
    </>
  );
}

const time = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit", second: "2-digit" });
const day = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" });
const short = (v: unknown) => {
  const s = typeof v === "string" ? v : (JSON.stringify(v) ?? "");
  return s.length > 48 ? s.slice(0, 47) + "…" : s;
};

/** A record in one line, its fields as key and value; opened, all of it. */
function Record(p: { row: TableRecord; open: boolean; toggle: (on: boolean) => void }) {
  const { row } = p;
  const at = Number(row.registered_ts_ms);
  const fields = row.record && typeof row.record === "object" && !Array.isArray(row.record) ? Object.entries(row.record).slice(0, 14) : [["", row.record] as const];
  return (
    <details open={p.open} onToggle={(e) => e.currentTarget.open !== p.open && p.toggle(e.currentTarget.open)}>
      <summary onPointerEnter={JsonViewer.ahead}>
        <time title={new Date(at).toLocaleString()}>
          {time.format(at)} <small>{day.format(at)}</small>
        </time>
        <span className="record-line">
          {fields.map(([k, v]) => (
            <span key={k}>
              {k && <i>{k}</i>} {short(v)}
            </span>
          ))}
        </span>
      </summary>
      {p.open && (
        <div className="record-body">
          <JsonViewer data={row.record} rootName="record" label="Record" defaultExpandDepth={6} maxHeight="28rem" searchable={fields.length > 12} />
          <small>
            Happened {new Date(Number(row.event_ts_ms)).toLocaleString()}, received {duration(Math.max(0, at - Number(row.event_ts_ms)))} later, cursor {row.cursor}.
          </small>
          {!!Object.keys(row.metadata).length && <JsonViewer data={row.metadata} rootName="metadata" label="Where it came from" defaultExpandDepth={1} maxHeight="28rem" searchable />}
        </div>
      )}
    </details>
  );
}
