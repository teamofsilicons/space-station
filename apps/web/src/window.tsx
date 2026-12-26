"use client";
// One Space Window: its live view (the runtime's host: processor sandbox and renderer iframe, which
// report to the tab, the toasts and the error drawer), the prompt for an agent, the access token, and
// the code beside it (workbench.tsx).
import { useEffect, useMemo, useRef, useState } from "react";
import { Badge } from "@teamofsilicons/silicon-ui/badge";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { CopyButton } from "@teamofsilicons/silicon-ui/copy-button";
import { Popover, PopoverContent, PopoverTrigger } from "@teamofsilicons/silicon-ui/popover";
import { agentPrompt } from "../lib/agent-prompt";
import { currentContext, wsUrl, type SpaceWindow } from "../lib/api";
import { backendUrl } from "../lib/endpoints";
import { loadRuntime, type Host, type RunError, type Status } from "../lib/runtime";
import { AccessToken } from "./access-token";
import { refresh, useApi, useTables } from "./data";
import { Icon } from "./icons";
import { useTab, useTitle } from "./tab";
import { useWorkspace } from "./tabs";
import { Empty, later, Loading, plural } from "./ui";

const Workbench = later(() => import("./workbench").then((m) => m.Workbench), <Loading lines={8} />);

export function WindowView() {
  const tab = useTab();
  const ws = useWorkspace();
  const id = tab.route.id;
  const path = `/windows/${id}`;
  const { data: w, error } = useApi<SpaceWindow>(path);
  const tables = useTables().data;
  const code = tab.route.kind === "code";
  useTitle(w && (code ? `${w.name} · code` : w.name));
  const prompt = useMemo(() => (w ? agentPrompt({ actor: ws.me.id, window: w, tables: (tables || []).map((t) => t.id) }) : ""), [w, tables, ws.me.id]);
  const [status, setStatus] = useState<Status>();
  const toggle = () => tab.go(`${ws.tabs.home}/windows/${id}${code ? "" : "/code"}`);
  if (!w)
    return (
      <div className="page-body">
        <Loading error={error} lines={8} />
      </div>
    );
  const live = !!status?.connected && !!status.is_live;
  return (
    <div className={code ? "window-page coding" : "window-page"}>
      <header className="window-head">
        <h1>{w.name}</h1>
        {w.version ? (
          <Badge size="sm" tone={live ? "success" : status ? "warning" : "neutral"}>
            {`${!status ? "Starting" : !status.connected ? "Reconnecting" : live ? "Live" : "Waiting for data"} · ${w.version.name}`}
          </Badge>
        ) : (
          <Badge size="sm">No version yet</Badge>
        )}
        <span className="window-actions">
          <Popover>
            <PopoverTrigger asChild>
              <Button variant="ghost" size="sm" title="Access token">
                <Icon name="key" /> <span className="label">Access token</span>
              </Button>
            </PopoverTrigger>
            <PopoverContent align="end" className="pop">
              <AccessToken />
            </PopoverContent>
          </Popover>
          <Popover>
            <PopoverTrigger asChild>
              <Button variant="ghost" size="sm" title="Agent prompt">
                <Icon name="prompt" /> <span className="label">Agent prompt</span>
              </Button>
            </PopoverTrigger>
            <PopoverContent align="end" className="pop pop-wide">
              <Prompt text={prompt} />
            </PopoverContent>
          </Popover>
          <Button variant="secondary" size="sm" onClick={toggle} title={code ? "Close the code" : "Open the code"} aria-expanded={code}>
            <Icon name={code ? "x" : "code"} /> <span className="label">{code ? "Close code" : "Code"}</span>
          </Button>
        </span>
      </header>
      <div className="window-body">
        {/* The live view holds this slot across the code toggle, so its iframes are never moved or rebuilt. */}
        {w.version ? (
          <Live window={w} onStatus={setStatus} />
        ) : (
          !code && (
            <div className="page-body narrow">
              <Empty
                icon="window"
                title="Nothing to show yet"
                description="Give this prompt to an AI agent. It writes two files, a processor and a renderer; add them under Code and publish."
                action={
                  <div className="row">
                    <CopyButton value={prompt} label="Copy prompt" />
                    <Button variant="secondary" size="sm" onClick={toggle}>
                      <Icon name="code" /> Add code
                    </Button>
                  </div>
                }
              />
              <Prompt text={prompt} />
            </div>
          )
        )}
        {code && <Workbench path={path} window={w} />}
      </div>
    </div>
  );
}

const Prompt = (p: { text: string }) => (
  <div className="prompt">
    <div className="section-head">
      <h2>Prompt for an agent</h2>
      <CopyButton value={p.text} label="Copy" />
    </div>
    <pre tabIndex={0}>{p.text}</pre>
  </div>
);

/** A row per error object, kept as older errors drop off the front of the list. */
const errorKeys = new WeakMap<RunError, number>();
let errorKey = 0;
const keyOf = (e: RunError) => errorKeys.get(e) ?? (errorKeys.set(e, ++errorKey), errorKey);

/**
 * The runtime's host, in a node only it fills. One host per window version and restart: it starts in
 * an effect and is destroyed in that effect's cleanup, so it lives on while the tab is hidden and
 * across the code toggle, and a StrictMode double mount never leaves a second one behind.
 */
function Live(p: { window: SpaceWindow; onStatus: (s: Status) => void }) {
  const tab = useTab();
  const ws = useWorkspace();
  const mount = useRef<HTMLDivElement>(null);
  const [errors, setErrors] = useState<RunError[]>([]),
    [attempt, setAttempt] = useState(0);
  // The host outlives renders; what it calls back is read from the latest one.
  const latest = useRef({ tab, p });
  latest.current = { tab, p };
  useEffect(() => {
    const w = p.window;
    let gone = false,
      refreshing = false,
      host: Host | undefined;
    setErrors([]);
    loadRuntime()
      .then((runtime) => {
        if (gone) return;
        host = runtime.host({
          runtimeUrl: location.origin + "/mission-control.js",
          api: { base: `${backendUrl()}/api`, credentials: "include", headers: { "x-spacestation-context": currentContext()! } },
          ws: wsUrl(),
          window: w,
          mount: mount.current!,
          onJson: () => latest.current.tab.mark({ activity: true }),
          onStatus: (s) => {
            latest.current.p.onStatus(s);
            latest.current.tab.mark({ live: s.connected && s.is_live ? "ok" : "stale" });
          },
          onError: (e) => {
            if (e.source === "server" && e.message.startsWith("version_not_current:")) {
              // Somebody published: the new version replaces this window, and with it this host.
              if (!refreshing) ((refreshing = true), refresh(`/windows/${w.id}`).finally(() => (refreshing = false)));
              return;
            }
            latest.current.tab.mark({ live: "error" });
            ws.report(w.name, e);
            setErrors((old) => [...old, e].slice(-10));
          },
        });
      })
      .catch((e) => setErrors([{ source: "host", message: e.message, detail: null }]));
    return () => {
      gone = true;
      host?.destroy();
      latest.current.tab.mark({ live: undefined, activity: false });
    };
  }, [p.window, attempt, ws]);
  return (
    <div className="live">
      <div className="live-mount" ref={mount} />
      {errors.length > 0 && (
        <div className="live-errors" role="alert">
          <div className="section-head">
            <h2>{plural(errors.length, "error")} in this window</h2>
            <span className="row">
              <Button variant="ghost" size="sm" onClick={ws.dev}>
                Details
              </Button>
              <Button variant="secondary" size="sm" onClick={() => setAttempt(attempt + 1)}>
                <Icon name="reload" /> Restart
              </Button>
            </span>
          </div>
          <ul>
            {errors.map((e) => (
              <li key={keyOf(e)}>
                <code>{e.source}</code> {e.message}
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
