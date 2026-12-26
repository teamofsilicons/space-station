"use client";
// Home, and every new tab: what is arriving right now and what needs a look. Each number leads to
// where it comes from. An account that holds no records gets the three steps to its first live one.
import type { ReactNode } from "react";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { ButtonLink } from "@teamofsilicons/silicon-ui/button-link";
import { MetricCard } from "@teamofsilicons/silicon-ui/metric-card";
import type { DevError } from "../lib/api";
import { useApi, useTables, useWindows } from "./data";
import { PeriodPicker, showing, Spark, Throughput, useActivity } from "./overview";
import { Link, useTabs, useWorkspace } from "./tabs";
import { useTitle } from "./tab";
import { Ago, count, duration, Loading, Page, plural } from "./ui";
import { Icon } from "./icons";

/** A number short enough for a tile, whose counter has no decimals, yet seen to move: 84,213, then 14,204k, then 2,888M. */
const metric = (n: number) => (n < 1e6 ? { value: n } : n < 1e8 ? { value: Math.round(n / 1e3), suffix: "k" } : { value: Math.round(n / 1e6), suffix: "M" });

function Tile(p: { label: string; value: number; suffix?: string; context: string; open: string; to: string | (() => void); onOpen?: () => void }) {
  return (
    <div className="tile">
      <MetricCard label={p.label} value={p.value} suffix={p.suffix} context={p.context} />
      {typeof p.to === "string" ? <Link href={p.to} className="cover" aria-label={p.open} onClick={p.onOpen} /> : <Button variant="ghost" className="cover" aria-label={p.open} onClick={p.to} />}
    </div>
  );
}

const Section = (p: { title: string; more?: ReactNode; children: ReactNode }) => (
  <section className="section">
    <div className="section-head">
      <h2>{p.title}</h2>
      {p.more}
    </div>
    {p.children}
  </section>
);

const More = (p: { href: string; children: ReactNode }) => (
  <ButtonLink as={Link} variant="link" size="sm" href={p.href}>
    {p.children}
  </ButtonLink>
);

export function Home() {
  const ws = useWorkspace();
  const tables = useTables();
  useTitle("Home");
  const hour = new Date().getHours();
  const hello = hour < 5 ? "Night shift" : hour < 12 ? "Good morning" : hour < 18 ? "Good afternoon" : "Good evening";
  const empty = tables.data?.every((t) => !t.records);
  return (
    <Page title={`${hello}, ${ws.me.id.replace(/^(c|si):/, "")}`} actions={!empty && <PeriodPicker />}>
      {empty ? <FirstSteps table={tables.data![0]?.id} /> : <Overview />}
    </Page>
  );
}

function Overview() {
  const ws = useWorkspace();
  const o = ws.tabs.home;
  const { marks } = useTabs();
  const tables = useTables().data;
  const windows = useWindows().data;
  const errors = useApi<DevError[]>("/dev-errors", 15_000).data;
  const { data: activity, period, missing, held, of } = useActivity(tables?.map((t) => t.id));
  if (!tables || !windows || !errors || (!activity && !missing)) return <Loading lines={8} />;

  const active = activity?.tables || [];
  const perSecond = active.reduce((n, t) => n + t.per_s, 0);
  const arrived = active.reduce((n, t) => n + t.records, 0);
  const late = active.filter((t) => t.lag_ms !== null);
  const lag = late.reduce((n, t) => n + t.lag_ms! * (t.per_s || 0.01), 0) / late.reduce((n, t) => n + (t.per_s || 0.01), 0);
  const slowest = late.reduce<(typeof late)[number] | undefined>((a, t) => (!a || t.lag_ms! > a.lag_ms! ? t : a), undefined);
  const quiet = activity ? tables.filter((t) => !of.has(t.id)) : [];
  const recent = errors.filter((e) => Date.now() - Date.parse(e.created_at) < period.ms);
  const running = Object.values(marks).filter((m) => m.live).length;
  const total = tables.reduce((n, t) => n + t.records, 0);

  return (
    <>
      <div className="tiles">
        {activity && (
          <>
            <Tile label="Arriving now" {...(perSecond >= 10 ? { value: Math.round(perSecond), suffix: " /s" } : { value: Math.round(perSecond * 60), suffix: " /min" })} context={perSecond ? `into ${plural(late.length, "table")}` : "Nothing in the last minute"} open="See what is arriving, by table" to={`${o}/tables`} onOpen={() => showing.set("active")} />
            <Tile label={`Last ${period.name}`} {...metric(arrived)} context={`${count(total)} kept in all`} open="Open the tables" to={`${o}/tables`} onOpen={() => showing.set("active")} />
            {slowest && <Tile label="Delivery delay" {...(lag < 1e4 ? { value: Math.round(lag), suffix: " ms" } : { value: Math.round(lag / 1e3), suffix: " s" })} context={`Up to ${duration(slowest.lag_ms!)}, ${slowest.id}`} open={`Open ${slowest.id}, the slowest table`} to={`${o}/tables/${slowest.id}`} />}
            <Tile label="Quiet tables" value={quiet.length} context={quiet.length ? quiet.slice(0, 2).map((t) => t.id).join(", ") + (quiet.length > 2 ? ` and ${quiet.length - 2} more` : "") : tables.length === 1 ? `${tables[0].id} is receiving` : `All ${tables.length} are receiving`} open="See the quiet tables" to={`${o}/tables`} onOpen={() => showing.set(quiet.length ? "quiet" : "active")} />
          </>
        )}
        {!activity && <Tile label="Records" {...metric(total)} context={`in ${plural(tables.length, "table")}`} open="Open the tables" to={`${o}/tables`} />}
        <Tile label="Errors" value={recent.length} suffix={recent.length === 200 ? "+" : undefined} context={recent.length ? recent[0].message : `None in the last ${period.name}`} open="Open developer errors" to={ws.dev} />
        <Tile label="Space Windows" value={windows.length} context={running ? `${running} running in this browser` : "None running in this browser"} open="Open Space Windows" to={`${o}/windows`} />
      </div>

      {activity && (
        <div className="panel">
          <Throughput activity={activity} held={held} />
        </div>
      )}
      <Section title={activity ? "Busiest tables" : "Tables"} more={<More href={`${o}/tables`}>All tables</More>}>
        {activity ? (
          active.length ? (
            <div className="sparks">
              {active.slice(0, 8).map((t) => (
                <Link key={t.id} href={`${o}/tables/${t.id}`} className="card">
                  <Spark of={t} />
                </Link>
              ))}
            </div>
          ) : (
            <p className="note">Nothing arrived in the last {period.name}. Try a longer period, or check that your apps are sending.</p>
          )
        ) : (
          <ul className="rows">
            {[...tables].sort((x, y) => y.records - x.records).slice(0, 8).map((t) => (
              <li key={t.id}>
                <Link href={`${o}/tables/${t.id}`}>
                  <Icon name="table" /> <span>{t.id}</span> <small>{count(t.records)} records</small>
                </Link>
              </li>
            ))}
          </ul>
        )}
      </Section>
      <div className="two">
        <Section title="Space Windows" more={<More href={`${o}/windows`}>All windows</More>}>
          {windows.length ? (
            <ul className="rows">
              {windows.slice(0, 5).map((w) => (
                <li key={w.id}>
                  <Link href={`${o}/windows/${w.id}`}>
                    <Icon name="window" /> <span>{w.name}</span> <small>{w.version ? w.version.name : "No version yet"}</small>
                  </Link>
                </li>
              ))}
            </ul>
          ) : (
            <p className="note">
              A window turns records into a live view.{" "}
              <Button variant="link" size="sm" onClick={() => ws.create("window")}>
                Create one
              </Button>
            </p>
          )}
        </Section>
        <Section
          title="Latest errors"
          more={
            <Button variant="link" size="sm" onClick={ws.dev}>
              All errors
            </Button>
          }
        >
          {errors.length ? (
            <ul className="rows">
              {errors.slice(0, 5).map((e) => (
                <li key={e.id}>
                  <div>
                    <Icon name="bug" />
                    <span>{e.message}</span>
                    <small>
                      <Ago at={e.created_at} />
                    </small>
                  </div>
                </li>
              ))}
            </ul>
          ) : (
            <p className="note">Failed queries, webhooks and window code would show up here.</p>
          )}
        </Section>
      </div>
    </>
  );
}

function FirstSteps({ table }: { table?: string }) {
  const ws = useWorkspace();
  return (
    <ol className="steps">
      <li>
        <h2>Create a table</h2>
        <p>A table is where one app&apos;s records land. It needs only a name, and gives you a key.</p>
        <Button variant={table ? "secondary" : "primary"} onClick={() => ws.create("table")}>
          <Icon name="plus" /> {table ? "Create another table" : "Create your first table"}
        </Button>
      </li>
      <li>
        <h2>Send a record</h2>
        <p>You get one line to paste. Any JSON object is a record, and it shows up here within a second.</p>
        {table && (
          <ButtonLink as={Link} href={`${ws.tabs.home}/tables/${table}`}>
            {`Send one to ${table}`} <Icon name="forward" />
          </ButtonLink>
        )}
      </li>
      <li>
        <h2>Watch it live</h2>
        <p>A Space Window turns records into a live view, and a notification tells you when something happens. An AI agent can write both from a prompt you copy.</p>
      </li>
    </ol>
  );
}
