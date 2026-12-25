"use client";
// Notifications: each definition with what sets it off, on or paused, a test run and what it sent;
// and the JSON editor (notification-editor.tsx).
import { useState } from "react";
import { Alert } from "@teamofsilicons/silicon-ui/alert";
import { Badge } from "@teamofsilicons/silicon-ui/badge";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { Switch } from "@teamofsilicons/silicon-ui/switch";
import { Timeline } from "@teamofsilicons/silicon-ui/timeline";
import { api, type Notification, type NotificationEvent, type TestResult } from "../lib/api";
import { testSummary } from "../lib/notification-def";
import { refresh, useApi, useTables } from "./data";
import { Icon } from "./icons";
import { useWorkspace } from "./tabs";
import { useTitle } from "./tab";
import { Ago, Empty, ErrorText, later, Loading, Page, plural, useAction, useNow } from "./ui";

const Editor = later(() => import("./notification-editor").then((m) => m.NotificationEditor));
const PAGE = 20;

export function Notifications() {
  const ws = useWorkspace();
  const table = useTables().data?.[0]?.id || "orders";
  const { data: rows, error } = useApi<Notification[]>("/notifications", 15_000);
  const [editing, setEditing] = useState<{ id?: string; text: string }>();
  useTitle("Notifications");
  const text = (definition: object) => JSON.stringify(definition, null, 2);
  const edit = (n: Notification) => {
    const { access: _legacyAccess, ...definition } = n.def as Notification["def"] & { access?: string[] };
    setEditing({ id: n.id, text: text({ ...definition, enabled: n.enabled, recipients: n.recipients }) });
  };
  const draft = () =>
    setEditing({
      text: text({
        name: `New ${table} record`,
        description: "Notify when a record arrives.",
        enabled: true,
        triggers: [{ table }],
        sql: `SELECT toString(record_id) AS dedup_key, 'New record in ${table}' AS text, map('table', '${table}') AS metadata FROM ${table}`,
        delay: "2s",
        cooldown: "10m",
        recipients: [`@${ws.me.id}`],
      }),
    });
  const create = (
    <Button size={rows?.length ? "sm" : "md"} onPointerEnter={Editor.ahead} onClick={draft}>
      <Icon name="plus" /> New notification
    </Button>
  );
  return (
    <Page title="Notifications" about="A query that runs when records arrive, or on a schedule, and tells people and webhooks what it found." actions={!!rows?.length && create}>
      {!rows ? (
        <Loading error={error} lines={8} />
      ) : !rows.length ? (
        <Empty icon="bell" title="No notifications yet" description="Watch a table for something that matters. Each finding is sent once, then kept quiet for a while." action={create} />
      ) : (
        <div className="stack">
          {rows.map((n) => (
            <Card key={n.id} n={n} actor={ws.me.id} edit={() => edit(n)} />
          ))}
        </div>
      )}
      {editing && <Editor initial={editing.text} id={editing.id} close={() => setEditing(undefined)} />}
    </Page>
  );
}

function Card(p: { n: Notification; actor: string; edit: () => void }) {
  const { n } = p;
  const a = useAction();
  const [showing, setShowing] = useState(false);
  const [result, setResult] = useState("");
  const path = "/notifications/" + n.id;
  const subscribed = n.recipients.includes("@" + p.actor);
  const change = (fn: () => Promise<unknown>) => () => a.run(async () => (await fn(), await refresh("/notifications")));
  return (
    <section className="panel notification" data-paused={!n.enabled || undefined}>
      <div className="section-head">
        <div>
          <h2>{n.def.name}</h2>
          {n.def.description && <p>{n.def.description}</p>}
        </div>
        <Switch checked={n.enabled} label={n.enabled ? "On" : "Paused"} disabled={a.busy} onCheckedChange={change(() => api(path, "PUT", { def: { ...n.def, enabled: !n.enabled }, recipients: n.recipients }))} />
      </div>
      <p className="facts">
        {n.def.triggers.map((t, i) => (
          <Badge key={i} icon={<Icon name={"schedule" in t ? "clock" : "table"} />}>
            {"schedule" in t ? t.schedule : t.table + (t.where ? ` where ${t.where}` : "")}
          </Badge>
        ))}
        <span>
          waits {n.def.delay || "2s"}, repeats after {n.def.cooldown || "10m"}
        </span>
        <span title={n.recipients.join(", ")}>{n.recipients.length ? `sent to ${plural(n.recipients.length, "recipient")}` : "sent to nobody"}</span>
        <span>
          by {n.created_by} <Ago at={n.created_at} />
        </span>
      </p>
      <div className="row">
        <Button variant="secondary" size="sm" aria-pressed={subscribed} disabled={a.busy} onClick={change(() => api(path + "/subscribe", subscribed ? "DELETE" : "POST"))}>
          <Icon name={subscribed ? "check" : "bell"} /> {subscribed ? "Subscribed" : "Subscribe"}
        </Button>
        <Button variant="secondary" size="sm" aria-expanded={showing} onClick={() => setShowing(!showing)}>
          {showing ? "Hide history" : "History"}
        </Button>
        <Button variant="ghost" size="sm" disabled={a.busy} onClick={() => a.run(async () => setResult(testSummary(await api<TestResult>(path + "/test", "POST"))))}>
          Test
        </Button>
        <Button variant="ghost" size="sm" onPointerEnter={Editor.ahead} onClick={p.edit}>
          Edit
        </Button>
      </div>
      <ErrorText message={a.error} />
      {result && (
        <Alert tone="info" title="Test run, nothing was sent" onDismiss={() => setResult("")} className="alert">
          <code className="pre">{result}</code>
        </Alert>
      )}
      {showing && <Sent path={path + "/events"} />}
    </section>
  );
}

function Sent(p: { path: string }) {
  const { data: events, error } = useApi<NotificationEvent[]>(p.path, 15_000);
  const [shown, setShown] = useState(PAGE);
  const now = Math.max(useNow(), Date.now());
  if (!events) return <Loading error={error} />;
  if (!events.length) return <p className="note">It has not found anything yet.</p>;
  return (
    <>
      <Timeline
        label="What it sent"
        now={now}
        timeZone={Intl.DateTimeFormat().resolvedOptions().timeZone}
        headingLevel={3}
        maxHeight="24rem"
        events={events.slice(0, shown).map((e) => ({ id: String(e.id), at: e.created_at, title: e.text, meta: e.dedup_key, icon: <Icon name="bell" size={14} /> }))}
      />
      {events.length > shown && (
        <Button variant="secondary" size="sm" onClick={() => setShown(shown + PAGE * 2)}>
          Show older
        </Button>
      )}
    </>
  );
}
