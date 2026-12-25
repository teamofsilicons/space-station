"use client";
// The signed-in station: the sidebar, a strip of tabs over up to three panes, the ⌘K search, a
// drawer of developer errors (⌥⇧D), and the keyboard. Every page, dialog and drawer is its own chunk,
// fetched when shown, pointed at, or once the first page has settled.
import { useEffect, useRef, useState } from "react";
import { Button } from "@teamofsilicons/silicon-ui/button";
import type { Me } from "../lib/api";
import type { RunError } from "../lib/runtime";
import * as T from "../lib/tabs";
import { outage, refresh } from "./data";
import { closeMenu, MenuHost, MenuList } from "./menu";
import { Home } from "./home";
import { Icon } from "./icons";
import { listen } from "./listen";
import { Sidebar } from "./sidebar";
import { useStore } from "./store";
import { createTabs, Panes, TabStrip, WorkspaceContext, type Workspace as W } from "./tabs";
import { Toasts } from "./toasts";
import { later, Loading } from "./ui";

const waiting = (
  <div className="page-body">
    <Loading lines={6} />
  </div>
);
const window = later(() => import("./window").then((m) => m.WindowView), waiting);
const PAGES = {
  home: Home,
  tables: later(() => import("./tables").then((m) => m.Tables), waiting),
  table: later(() => import("./table").then((m) => m.TableView), waiting),
  windows: later(() => import("./windows").then((m) => m.Windows), waiting),
  window,
  code: window,
  notifications: later(() => import("./notifications").then((m) => m.Notifications), waiting),
  settings: later(() => import("./settings").then((m) => m.Settings), waiting),
  docs: later(() => import("./docs-page").then((m) => m.DocsPage), waiting),
};
const Palette = later(() => import("./palette").then((m) => m.Palette));
const NewTable = later(() => import("./new-table").then((m) => m.NewTable));
const NewWindow = later(() => import("./windows").then((m) => m.NewWindow));
const Drawer = later(() => import("./drawer").then((m) => m.Drawer));
/** Fetches the page behind an address before it is opened. */
const ahead = (path: string) => {
  const page = PAGES[T.route(path)?.kind || "home"];
  if ("ahead" in page) page.ahead();
};

export type RunErrors = { window: string; error: RunError; at: number; n: number }[];
let reports = 0;

export function Workspace(p: { me: Me; path: string }) {
  const actor = p.me.uuid,
    home = `/a/${actor}`;
  const [palette, setPalette] = useState(false);
  const [creating, setCreating] = useState<"table" | "window">();
  const [dev, setDev] = useState(false);
  const [runErrors, setRunErrors] = useState<RunErrors>([]);
  const [rail, setRail] = useState(() => localStorage.getItem("ss-sidebar") === "collapsed");
  const [nav, setNav] = useState(false);
  const paletteOpen = useRef(palette);
  paletteOpen.current = palette;
  const [ws] = useState<W>(() => ({
    actor,
    me: p.me,
    tabs: createTabs(actor, home, T.route(p.path) ? p.path : home, p.me.context_id, p.path),
    palette: () => {
      closeMenu();
      setNav(false);
      setPalette(true);
    },
    create: setCreating,
    dev: () => setDev((d) => !d),
    report: (window, error) => setRunErrors((old) => [{ window, error, at: Date.now(), n: ++reports }, ...old].slice(0, 50)),
  }));
  const tabs = ws.tabs;
  useEffect(() => tabs.attach(), [tabs]);
  useEffect(() => listen(() => tabs.reveal(`${home}/notifications`)), [tabs, home]);

  useEffect(() => {
    const soon = globalThis.requestIdleCallback ?? ((fn: () => void) => setTimeout(fn, 1500));
    soon(() => [Palette, MenuList, PAGES.tables, PAGES.table, PAGES.windows, PAGES.window].forEach((part) => part.ahead()), { timeout: 4000 });
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = tabs.now(),
        cur = tabs.active();
      if ((e.metaKey || e.ctrlKey) && !e.altKey && e.code === "KeyK") {
        e.preventDefault();
        if (paletteOpen.current) setPalette(false);
        else ws.palette();
        return;
      }
      // Fields keep their keys (⌥ also types [ ] { } | on many layouts and moves by word), and so does an open dialog.
      if ((e.target as Element).closest?.("input, textarea, select, [contenteditable]") || document.querySelector('[role="dialog"][data-state="open"]')) return;
      const act = (fn: () => unknown) => {
        e.preventDefault();
        fn();
      };
      if (e.key === "/" && !e.altKey && !e.metaKey && !e.ctrlKey) return act(ws.palette);
      if (e.key === "Escape") setNav(false);
      if (!e.altKey || e.metaKey || e.ctrlKey) return;
      if (e.shiftKey) {
        if (e.code === "KeyD") act(ws.dev);
        else if (e.code === "KeyT") act(tabs.reopen);
        return;
      }
      const digit = /^Digit([1-9])$/.exec(e.code);
      if (digit) act(() => tabs.show(t.tabs[digit[1] === "9" ? t.tabs.length - 1 : Math.min(Number(digit[1]) - 1, t.tabs.length - 1)].id));
      else if (e.code === "KeyT") act(() => tabs.open(home, "tab", true));
      else if (e.code === "KeyW" && cur) act(() => tabs.close([cur.id]));
      else if (e.code === "BracketLeft") act(() => tabs.cycle(-1));
      else if (e.code === "BracketRight") act(() => tabs.cycle(1));
      else if (e.code === "ArrowLeft" && cur) act(() => tabs.walk(cur.id, -1));
      else if (e.code === "ArrowRight" && cur) act(() => tabs.walk(cur.id, 1));
      else if (e.code === "Backslash") act(() => (t.panes.length > 1 ? tabs.unsplit(t.focus) : tabs.open(home, "split")));
    };
    // Clicking into a live window's iframe focuses its pane; the page only sees its own window blur.
    const onBlur = () =>
      setTimeout(() => {
        const id = document.activeElement?.closest?.(".frame")?.getAttribute("data-tab");
        if (id) tabs.show(id);
      });
    addEventListener("keydown", onKey);
    addEventListener("blur", onBlur);
    return () => {
      removeEventListener("keydown", onKey);
      removeEventListener("blur", onBlur);
    };
  }, [tabs, ws, home]);

  const toggle = () => {
    setRail(!rail);
    localStorage.setItem("ss-sidebar", rail ? "open" : "collapsed");
  };
  return (
    <WorkspaceContext.Provider value={ws}>
      <div className={["station", rail && "rail", nav && "nav-open"].filter(Boolean).join(" ")}>
        <Sidebar rail={rail && !nav} toggle={() => (nav ? setNav(false) : toggle())} chosen={() => setNav(false)} ahead={ahead} dev={dev} />
        {nav && <div className="nav-scrim" onClick={() => setNav(false)} />}
        <main className="main" inert={nav}>
          <Outage />
          <div className="strip-row">
            <Button variant="ghost" size="xs" className="nav-open-button" aria-label="Open the menu" onClick={() => setNav(true)}>
              <Icon name="menu" />
            </Button>
            <TabStrip />
          </div>
          <Panes pages={PAGES} />
          {dev && <Drawer close={() => setDev(false)} runErrors={runErrors} />}
        </main>
      </div>
      {palette && <Palette close={() => setPalette(false)} />}
      {creating === "table" && <NewTable close={() => setCreating(undefined)} />}
      {creating === "window" && <NewWindow close={() => setCreating(undefined)} />}
      <MenuHost />
      <Toasts />
    </WorkspaceContext.Provider>
  );
}

/** One line over everything while the backend is away: the pages below keep what they last showed. */
function Outage() {
  const since = useStore(outage);
  if (!since) return null;
  return (
    <div className="outage" role="status">
      <Icon name="offline" />
      <span>
        <strong>Space Station is not answering.</strong> You see what was loaded before {new Date(since).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}. It is asked again by itself.
      </span>
      <Button variant="secondary" size="xs" onClick={() => refresh("/")}>
        Try now
      </Button>
    </div>
  );
}
