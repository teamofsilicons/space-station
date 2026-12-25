"use client";
// Search and jump, like Chrome's omnibox: open tabs, windows, tables, pages, docs and actions in
// Silicon UI's command palette. ↵ switches to a tab already showing it (or opens it), ⌘↵ opens it
// behind, ⇧↵ in a split.
import { useMemo, useRef } from "react";
import { CommandPalette } from "@teamofsilicons/silicon-ui/command-palette";
import { Dialog, DialogContent } from "@teamofsilicons/silicon-ui/dialog";
import * as T from "../lib/tabs";
import type { SpaceWindow, Table } from "../lib/api";
import { useTables, useWindows } from "./data";
import { useDocs } from "./docs-page";
import type { DocEntry } from "./docs-content";
import { Icon } from "./icons";
import { KIND_ICON, useTabs, useWorkspace, type Workspace } from "./tabs";
import { count, keys } from "./ui";

type Item = { id?: string; label: string; group: string; icon: string; hint?: string; keys?: string; words?: string[]; path?: string; run?: () => void };

function items(ws: Workspace, s: T.Tabs, windows: SpaceWindow[] = [], tables: Table[] = [], docs: DocEntry[] = []): Item[] {
  const t = ws.tabs,
    here = T.active(s)?.path;
  const page = (label: string, path: string, icon: string): Item => ({ label, group: "Pages", icon, path: t.home + path });
  const places: Item[] = [
    ...windows.map((w): Item => ({ label: w.name, group: "Space Windows", icon: "window", hint: w.version ? `Version ${w.version.name}` : "No version yet", path: `${t.home}/windows/${w.id}` })),
    ...tables.map((x): Item => ({ label: x.id, group: "Tables", icon: "table", hint: `${count(x.records)} records`, path: `${t.home}/tables/${x.id}` })),
    page("Home", "", "home"),
    page("Tables", "/tables", "table"),
    page("Space Windows", "/windows", "window"),
    page("Notifications", "/notifications", "bell"),
    page("Settings", "/settings", "settings"),
    ...docs.map((d): Item => ({ label: d.title, group: "Docs", icon: "docs", path: `${t.home}/docs/${d.slug}` })),
  ].filter((x) => x.path !== here);
  // A place already open in a tab is offered as a switch; tabs showing anything else are listed as tabs.
  const open = new Set(s.tabs.map((x) => x.path));
  const known = new Set(places.map((x) => x.path));
  return [
    ...s.tabs
      .filter((x) => x.path !== here && !known.has(x.path))
      .map((x): Item => ({ id: `tab:${x.id}`, label: x.title, group: "Open tabs", icon: KIND_ICON[T.route(x.path)?.kind || "home"], hint: "Switch to tab", run: () => t.show(x.id) })),
    ...places.map((x) => (open.has(x.path!) ? { ...x, hint: "Switch to tab" } : x)),
    { label: "New table", group: "Actions", icon: "plus", words: ["create", "key", "ingest"], run: () => ws.create("table") },
    { label: "New Space Window", group: "Actions", icon: "plus", words: ["create", "view"], run: () => ws.create("window") },
    { label: "New tab", group: "Actions", icon: "plus", keys: keys("⌥T"), run: () => t.open(t.home, "tab", true) },
    { label: "Split view", group: "Actions", icon: "split", keys: keys("⌥\\"), words: ["side by side"], run: () => t.open(t.home, "split") },
    { label: "Reopen closed tab", group: "Actions", icon: "reload", keys: keys("⌥⇧T"), run: t.reopen },
    { label: "Developer errors", group: "Actions", icon: "bug", keys: keys("⌥⇧D"), words: ["logs", "debug"], run: ws.dev },
  ];
}

export function Palette(p: { close: () => void }) {
  const ws = useWorkspace();
  const { s } = useTabs();
  const windows = useWindows().data,
    tables = useTables().data,
    docs = useDocs();
  const byId = useMemo(() => new Map(items(ws, s, windows, tables, Array.isArray(docs) ? docs : []).map((x) => [x.id || x.path || `${x.group}:${x.label}`, x])), [ws, s, windows, tables, docs]);
  // The palette reports only what was chosen; how it was chosen is read on the way in.
  const how = useRef<T.How | undefined>(undefined);
  const note = (e: { metaKey: boolean; ctrlKey: boolean; shiftKey: boolean }) => (how.current = e.metaKey || e.ctrlKey ? "background" : e.shiftKey ? "split" : undefined);
  return (
    <Dialog open onOpenChange={(open) => !open && p.close()}>
      <DialogContent title="Search" hideHeader placement="top" className="palette" onKeyDownCapture={(e) => e.key === "Enter" && note(e)} onClickCapture={note}>
        <CommandPalette
          label="Search"
          autoFocus
          placeholder="Search tabs, windows, tables, docs and actions"
          items={[...byId].map(([id, x]) => ({ id, label: x.label, group: x.group, description: x.hint, keywords: x.words, shortcut: x.keys, icon: <Icon name={x.icon} /> }))}
          onClose={p.close}
          onSelect={(chosen) => {
            const item = byId.get(chosen.id);
            if (!item) return;
            p.close();
            if (item.run) item.run();
            else ws.tabs.reveal(item.path!, how.current);
          }}
        />
        <p className="palette-foot">
          <span><kbd>↵</kbd> open</span>
          <span><kbd>{keys("⌘↵")}</kbd> open behind</span>
          <span><kbd>{keys("⇧↵")}</kbd> beside</span>
        </p>
      </DialogContent>
    </Dialog>
  );
}
