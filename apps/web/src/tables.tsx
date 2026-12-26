"use client";
// Tables: every table with what arrived in the period, how fast and how late, sortable; the quiet and
// the retired ones; and what can be done to one (open, rotate its key, retire, restore).
import { useMemo, useState, type MouseEvent } from "react";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { SearchField } from "@teamofsilicons/silicon-ui/search-field";
import { SortableDataTable, type DataColumn } from "@teamofsilicons/silicon-ui/sortable-data-table";
import { api, type Table } from "../lib/api";
import { refresh, useApi } from "./data";
import { Confirm, type Question } from "./dialog";
import { Icon } from "./icons";
import { openMenu } from "./menu";
import { NewTable } from "./new-table";
import { PeriodPicker, showing, Spark, useActivity } from "./overview";
import { useStore } from "./store";
import { Link, useWorkspace } from "./tabs";
import { useTitle } from "./tab";
import { Ago, count, duration, Empty, ErrorText, Loading, Page, plural, rate, Segmented, useAction } from "./ui";

type Row = { id: string; shape: string; arrived: number; perSecond: number; late: number; records: number; created: number; menu: string };

export function Tables() {
  const ws = useWorkspace();
  const shown = useStore(showing);
  const retired = shown === "retired";
  const tables = useApi<Table[]>(retired ? "/tables?retired=true" : "/tables", 15_000);
  const { period, of, missing, data: activity } = useActivity(retired ? [] : tables.data?.map((t) => t.id));
  const [query, setQuery] = useState("");
  const [asking, setAsking] = useState<Question>();
  const [rotated, setRotated] = useState<{ table: string; key: string }>();
  const a = useAction();
  useTitle("Tables");

  const byId = useMemo(() => new Map(tables.data?.map((t) => [t.id, t])), [tables.data]);
  const all = tables.held ? undefined : tables.data;
  const quiet = activity ? all?.filter((t) => !of.has(t.id)) : [];
  const list = (shown === "quiet" ? quiet : all)?.filter((t) => t.id.includes(query.trim().toLowerCase()));
  const act = (what: string, id: string) => async () => (await api(`/tables/${id}/${what}`, "POST"), await refresh("/tables"));

  const menu = (e: MouseEvent, id: string) => {
    const path = `${ws.tabs.home}/tables/${id}`;
    openMenu(e, [
      { label: "Open in new tab", icon: "external", run: () => ws.tabs.open(path, "tab") },
      { label: "Open in split view", icon: "split", run: () => ws.tabs.open(path, "split") },
      { label: "Copy name", icon: "copy", run: () => navigator.clipboard?.writeText(id) },
      "-",
      ...(byId.get(id)?.retired_at
        ? [{ label: "Restore", icon: "reload", run: () => a.run(act("unretire", id)) }]
        : [
            {
              label: "Rotate key…",
              icon: "key",
              run: () =>
                setAsking({
                  title: `Rotate the key of ${id}?`,
                  text: "The current key stops working at once. Apps that send with it are refused until they have the new one.",
                  yes: "Rotate key",
                  run: async () => setRotated({ table: id, key: (await api<{ key: string }>(`/tables/${id}/rotate-key`, "POST")).key }),
                }),
            },
            {
              label: "Retire…",
              icon: "archive",
              danger: true,
              run: () => setAsking({ title: `Retire ${id}?`, text: "It stops accepting records. What it holds stays readable, and it can be restored.", yes: "Retire table", run: act("retire", id) }),
            },
          ]),
    ]);
  };

  const columns: DataColumn<Row>[] = [
    {
      key: "id",
      label: "Table",
      width: retired || missing ? undefined : "24%",
      render: (_, r) => (
        <Link href={`${ws.tabs.home}/tables/${r.id}`} className="cell-link" data-table={r.id}>
          {r.id}
        </Link>
      ),
    },
    ...(retired || missing
      ? []
      : ([
          { key: "shape", label: `Last ${period.name}`, sortable: false, width: "20%", render: (_, r) => (of.has(r.id) ? <Spark of={of.get(r.id)!} plain /> : <span className="quiet">Quiet</span>) },
          { key: "arrived", label: "Arrived", numeric: true, render: (_, r) => count(r.arrived) },
          { key: "perSecond", label: "Now", numeric: true, render: (_, r) => (r.perSecond ? rate(r.perSecond) : "–") },
          { key: "late", label: "Delay", numeric: true, render: (_, r) => (r.late < 0 ? "–" : duration(r.late)) },
        ] satisfies DataColumn<Row>[])),
    { key: "records", label: "Kept", numeric: true, render: (_, r) => <span title={r.records.toLocaleString()}>{count(r.records)}</span> },
    ...(retired ? ([{ key: "created", label: "Created", render: (_, r) => <Ago at={r.created} /> }] satisfies DataColumn<Row>[]) : []),
    {
      key: "menu",
      label: " ",
      sortable: false,
      width: 56,
      render: (_, r) => (
        <Button variant="ghost" size="xs" aria-label={`Actions for ${r.id}`} disabled={a.busy} onClick={(e) => menu(e, r.id)}>
          <Icon name="more" />
        </Button>
      ),
    },
  ];

  const total = all?.reduce((n, t) => n + t.records, 0) ?? 0;
  const none = shown === "active" && all?.length === 0;
  return (
    <Page
      title="Tables"
      about={all?.length && !retired ? `${plural(all.length, "table")} holding ${count(total)} ${total === 1 ? "record" : "records"}` : "Where your apps' records land."}
      actions={
        <Button size="sm" onClick={() => ws.create("table")}>
          <Icon name="plus" /> New table
        </Button>
      }
    >
      <div className="filters">
        <Segmented
          label="Which tables"
          value={shown}
          options={missing ? ["active", "retired"] : ["active", "quiet", "retired"]}
          names={{ active: "All", quiet: activity && all && !retired ? `Quiet ${quiet?.length}` : "Quiet", retired: "Retired" }}
          onChange={showing.set}
        />
        <SearchField label="Find a table" hideLabel placeholder="Find a table" value={query} onValueChange={setQuery} />
        {!retired && !missing && <PeriodPicker />}
      </div>
      <ErrorText message={a.error} />
      {!list ? (
        <Loading error={tables.error} lines={8} />
      ) : none ? (
        <Empty
          icon="table"
          title="No tables yet"
          description="A table is where one app's records land. It needs only a name, and gives you a key to send with."
          action={
            <Button onClick={() => ws.create("table")}>
              <Icon name="plus" /> Create your first table
            </Button>
          }
        />
      ) : (
        <div
          className="tables-list"
          onContextMenu={(e) => {
            const id = (e.target as Element).closest("tr")?.querySelector("[data-table]")?.getAttribute("data-table");
            if (id) menu(e, id);
          }}
        >
          <SortableDataTable
            key={retired ? "retired" : missing ? "plain" : "active"}
            caption="Tables"
            rowKey="id"
            columns={columns}
            defaultSort={{ key: retired || missing ? "records" : "arrived", direction: "desc" }}
            emptyMessage={query ? `No table is named like “${query}”.` : shown === "quiet" ? `Every table received something in the last ${period.name}.` : "No retired tables."}
            rows={list.map((t) => {
              const now = of.get(t.id);
              return { id: t.id, shape: "", arrived: now?.records ?? 0, perSecond: now?.per_s ?? 0, late: now?.lag_ms ?? -1, records: t.records, created: Date.parse(t.created_at), menu: "" };
            })}
          />
        </div>
      )}
      {asking && <Confirm {...asking} close={() => setAsking(undefined)} />}
      {rotated && <NewTable key={rotated.key} rotated={rotated} close={() => setRotated(undefined)} />}
    </Page>
  );
}
