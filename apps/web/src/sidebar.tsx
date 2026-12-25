"use client";
// The sidebar: where to go, the account's windows and tables, and the account itself. It is Silicon
// UI's navigation list and account menu; as a rail it keeps only the icons.
import { useState, type ReactNode } from "react";
import { AccountMenu, AccountMenuAvatar, AccountMenuItem, AccountMenuLabel, AccountMenuSeparator } from "@teamofsilicons/silicon-ui/account-menu";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { NavItem, NavList, NavSection } from "@teamofsilicons/silicon-ui/nav-list";
import { SidebarRailContext } from "@teamofsilicons/silicon-ui/lib/sidebar-rail";
import { SiliconProvider, type SiliconLinkProps } from "@teamofsilicons/silicon-ui/provider";
import { api, type SavedContext } from "../lib/api";
import * as T from "../lib/tabs";
import { useApi, useTables, useWindows } from "./data";
import { Icon, Mark } from "./icons";
import { Link, useTabs, useWorkspace } from "./tabs";
import { setTheme, useTheme, type Theme } from "./theme";
import { say } from "./toasts";
import { count, keys, later, Segmented } from "./ui";

const AddAccount = later(() => import("./login").then((m) => m.AddAccount));
/** The sidebar opens what it names where it already is. */
const Reuse = (p: SiliconLinkProps) => <Link {...p} reuse />;

export function Sidebar(p: { rail: boolean; toggle: () => void; chosen: () => void; ahead: (path: string) => void; dev: boolean }) {
  const ws = useWorkspace();
  const tables = useTables().data;
  const windows = useWindows().data;
  const { s, marks } = useTabs();
  const [adding, setAdding] = useState(false);
  const here = T.active(s)?.path.replace(/\/code$/, "");
  const item = (path: string, icon: string, label: string, trailing?: ReactNode) => (
    <NavItem key={path} href={path} icon={<Icon name={icon} />} active={here === path} trailing={trailing} onIntent={() => p.ahead(path)}>
      {label}
    </NavItem>
  );
  const add = (kind: "table" | "window", label: string) => (
    <Button variant="ghost" size="xs" aria-label={label} title={label} onClick={() => (p.chosen(), ws.create(kind))}>
      <Icon name="plus" size={14} />
    </Button>
  );
  const live = (id: string) => {
    const at = `${ws.tabs.home}/windows/${id}`;
    const state = s.tabs.map((t) => (t.path === at || t.path === at + "/code") && marks[t.id]?.live).find(Boolean);
    return state ? <i className={`dot ${state}`} /> : undefined;
  };
  return (
    <SiliconProvider link={Reuse}>
      <SidebarRailContext value={p.rail}>
        <aside className="sidebar" aria-label="Station">
          <div className="side-head">
            <Reuse href={ws.tabs.home} className="brand" aria-label="Space Station, home" onClick={p.chosen}>
              <Mark size={18} />
              <span>Space Station</span>
            </Reuse>
            <Button variant="ghost" size="xs" aria-label={p.rail ? "Widen the sidebar" : "Narrow the sidebar"} title={p.rail ? "Widen the sidebar" : "Narrow the sidebar"} onClick={p.toggle}>
              <Icon name="panel" />
            </Button>
          </div>
          <div className="side-scroll">
            <NavList label="Station" onNavigate={p.chosen}>
              <NavItem icon={<Icon name="search" />} trailing={<kbd>{keys("⌘K")}</kbd>} onSelect={ws.palette}>
                Search
              </NavItem>
              {item(ws.tabs.home, "home", "Home")}
              {item(`${ws.tabs.home}/tables`, "table", "Tables")}
              {item(`${ws.tabs.home}/windows`, "window", "Space Windows")}
              {item(`${ws.tabs.home}/notifications`, "bell", "Notifications")}
              {!p.rail && (
                <NavSection label="Windows" trailing={add("window", "New Space Window")}>
                  {windows?.length ? windows.map((w) => item(`${ws.tabs.home}/windows/${w.id}`, "window", w.name, live(w.id))) : <li className="side-empty">{windows ? "None yet" : ""}</li>}
                </NavSection>
              )}
              {!p.rail && (
                <NavSection label="Tables" trailing={add("table", "New table")}>
                  {tables?.length ? tables.map((t) => item(`${ws.tabs.home}/tables/${t.id}`, "table", t.id, count(t.records))) : <li className="side-empty">{tables ? "None yet" : ""}</li>}
                </NavSection>
              )}
            </NavList>
          </div>
          <div className="side-foot">
            <NavList label="Help and account" onNavigate={p.chosen}>
              {item(`${ws.tabs.home}/docs`, "docs", "Documentation")}
              <NavItem icon={<Icon name="bug" />} active={p.dev} trailing={<kbd>{keys("⌥⇧D")}</kbd>} onSelect={ws.dev}>
                Developer errors
              </NavItem>
            </NavList>
            <Account add={() => setAdding(true)} chosen={p.chosen} />
          </div>
        </aside>
      </SidebarRailContext>
      {adding && <AddAccount close={() => setAdding(false)} />}
    </SiliconProvider>
  );
}

const bare = (id: string) => id.replace(/^(c|si):/, "");

function Account(p: { add: () => void; chosen: () => void }) {
  const ws = useWorkspace();
  const theme = useTheme();
  const [wanted, setWanted] = useState(false);
  const failing = (title: string, fn: () => Promise<unknown>) => () => fn().catch((e: Error) => say({ tone: "bad", title, text: e.message }));
  return (
    // The other accounts are asked for once the pointer or the keyboard comes near.
    <div className="side-account" onPointerEnter={() => setWanted(true)} onFocus={() => setWanted(true)}>
      <AccountMenu name={bare(ws.me.id)} detail={`${ws.me.id} · ${ws.me.kind === "carbon" ? "Carbon" : "Silicon"}`} showIdentity={false}>
        <AccountMenuLabel>Accounts on this browser</AccountMenuLabel>
        <AccountMenuItem icon={<AccountMenuAvatar name={bare(ws.me.id)} />} description={ws.me.kind === "carbon" ? "Carbon" : "Silicon"} current>
          {ws.me.id}
        </AccountMenuItem>
        {wanted && <OtherAccounts />}
        <AccountMenuItem icon={<Icon name="plus" />} onClick={p.add}>
          Add account
        </AccountMenuItem>
        <AccountMenuSeparator />
        <div className="side-theme">
          <Segmented<Theme> label="Theme" value={theme} options={["system", "light", "dark"]} names={{ system: "System", light: "Light", dark: "Dark" }} onChange={setTheme} />
        </div>
        <AccountMenuItem icon={<Icon name="settings" />} onClick={() => (p.chosen(), ws.tabs.reveal(`${ws.tabs.home}/settings`))}>
          Settings
        </AccountMenuItem>
        <AccountMenuItem icon={<Icon name="logout" />} onClick={failing("Sign out failed", async () => (await api("/auth/logout", "POST"), location.assign("/")))}>
          Sign out
        </AccountMenuItem>
      </AccountMenu>
    </div>
  );
}

function OtherAccounts() {
  const accounts = useApi<SavedContext[]>("/auth/contexts").data;
  const choose = async (x: SavedContext) => {
    try {
      await api("/auth/context", "POST", { context_id: x.context_id });
      location.assign(`/a/${encodeURIComponent(x.uuid)}`);
    } catch (e) {
      say({ tone: "bad", title: "Account switch failed", text: (e as Error).message });
    }
  };
  return accounts
    ?.filter((x) => !x.selected)
    .map((x) => (
      <AccountMenuItem key={x.context_id} icon={<AccountMenuAvatar name={bare(x.actor)} />} description={x.actor.startsWith("si:") ? "Silicon" : "Carbon"} onClick={() => choose(x)}>
        {x.actor}
      </AccountMenuItem>
    ));
}
