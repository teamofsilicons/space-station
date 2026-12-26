"use client";
// Developer errors, under the panes like a browser's console: what this browser's windows reported,
// then what the server recorded (SQL, triggers, webhooks), newest first.
import { useState } from "react";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { JsonViewer } from "@teamofsilicons/silicon-ui/json-viewer";
import { Timeline } from "@teamofsilicons/silicon-ui/timeline";
import type { DevError } from "../lib/api";
import { useApi } from "./data";
import { Icon } from "./icons";
import type { RunErrors } from "./workspace";
import { Empty, Loading, Segmented, useNow } from "./ui";

const PAGE = 40;
const ICON: Record<string, string> = { webhook: "link", notification: "bell", trigger: "table" };

export function Drawer(p: { close: () => void; runErrors: RunErrors }) {
  const errors = useApi<DevError[]>("/dev-errors", 5000);
  const [from, setFrom] = useState<"all" | "browser" | "server">("all");
  const [shown, setShown] = useState(PAGE);
  const now = Math.max(useNow(), Date.now());
  const all = [
    ...(from === "server" ? [] : p.runErrors.map((r) => ({ id: `run-${r.n}`, at: r.at, source: r.error.source, ref: r.window, message: r.error.message, detail: r.error.detail }))),
    ...(from === "browser" ? [] : (errors.data || []).map((e) => ({ ...e, id: String(e.id), at: Date.parse(e.created_at) }))),
  ].sort((x, y) => y.at - x.at);
  return (
    <section className="drawer" aria-label="Developer errors">
      <div className="drawer-head">
        <h2>Developer errors</h2>
        <Segmented label="Where the error happened" value={from} options={["all", "browser", "server"]} names={{ all: "All", browser: "This browser", server: "Server" }} onChange={setFrom} />
        <Button variant="ghost" size="xs" aria-label="Close developer errors" title="Close" onClick={p.close}>
          <Icon name="x" />
        </Button>
      </div>
      <div className="drawer-body">
        {!errors.data && from !== "browser" && !all.length ? (
          <Loading error={errors.error} />
        ) : !all.length ? (
          <Empty icon="check" title="No errors" description="Failed queries, webhooks and window code show up here as they happen." />
        ) : (
          <>
            <Timeline
              label="Developer errors"
              now={now}
              timeZone={Intl.DateTimeFormat().resolvedOptions().timeZone}
              events={all.slice(0, shown).map((e) => ({
                id: e.id,
                at: e.at,
                title: e.message,
                meta: `${e.source}${e.ref ? ` · ${e.ref}` : ""}`,
                icon: <Icon name={ICON[e.source] || "bug"} size={14} />,
                tone: "danger" as const,
                detail: e.detail == null ? undefined : <JsonViewer data={e.detail} rootName="detail" defaultExpandDepth={2} searchable={false} maxHeight="20rem" />,
              }))}
            />
            {all.length > shown && (
              <Button variant="secondary" size="sm" onClick={() => setShown(shown + PAGE)}>
                {`Show ${Math.min(PAGE, all.length - shown)} more`}
              </Button>
            )}
          </>
        )}
      </div>
    </section>
  );
}
