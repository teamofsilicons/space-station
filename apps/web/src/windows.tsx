"use client";
// Space Windows: the list, and creating one.
import { useState } from "react";
import { Badge } from "@teamofsilicons/silicon-ui/badge";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { Input } from "@teamofsilicons/silicon-ui/input";
import { api, type SpaceWindow } from "../lib/api";
import { refresh, useWindows } from "./data";
import { DialogFoot, Modal } from "./dialog";
import { Icon } from "./icons";
import { Link, useTabs, useWorkspace } from "./tabs";
import { useTitle } from "./tab";
import { Ago, Empty, ErrorText, keys, Loading, Page, useAction } from "./ui";

export function NewWindow(p: { close: () => void }) {
  const ws = useWorkspace();
  const [name, setName] = useState("");
  const a = useAction();
  return (
    <Modal title="New Space Window" description="A live view made from your tables. Next you get a prompt an agent can build it from." close={p.close}>
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          a.run(async () => {
            const w = await api<SpaceWindow>("/windows", "POST", { name: name.trim() });
            await refresh("/windows");
            p.close();
            ws.tabs.reveal(`${ws.tabs.home}/windows/${w.id}`, "tab");
          });
        }}
      >
        <Input label="Name" description="Under 20 characters; it titles the window's tab." required maxLength={19} value={name} onChange={(e) => setName(e.currentTarget.value)} placeholder="Orders live" />
        <ErrorText title="The window was not created" message={a.error} />
        <DialogFoot>
          <Button type="button" variant="secondary" onClick={p.close}>
            Cancel
          </Button>
          <Button type="submit" loading={a.busy} disabled={!name.trim()}>
            Create window
          </Button>
        </DialogFoot>
      </form>
    </Modal>
  );
}

export function Windows() {
  const ws = useWorkspace();
  const { data: windows, error } = useWindows();
  const { s, marks } = useTabs();
  useTitle("Space Windows");
  const create = (
    <Button size={windows?.length ? "sm" : "md"} onClick={() => ws.create("window")}>
      <Icon name="plus" /> New window
    </Button>
  );
  return (
    <Page title="Space Windows" about="Live views made from your tables. A window keeps running in its tab, also behind others." actions={!!windows?.length && create}>
      {!windows ? (
        <Loading error={error} lines={6} />
      ) : !windows.length ? (
        <Empty icon="window" title="No windows yet" description="Name one, then hand its prompt to an AI agent. It writes the code that turns records into the view." action={create} />
      ) : (
        <>
          <div className="cards">
            {windows.map((w) => {
              const path = `${ws.tabs.home}/windows/${w.id}`;
              const live = s.tabs.map((t) => (t.path === path || t.path === path + "/code") && marks[t.id]?.live).find(Boolean);
              return (
                <Link key={w.id} href={path} className="card">
                  <strong>{w.name}</strong>
                  <span className="card-state">
                    {!w.version ? <Badge size="sm">No version yet</Badge> : live === "ok" ? <Badge size="sm" tone="success">{`Live here · ${w.version.name}`}</Badge> : <Badge size="sm" tone="info">{w.version.name}</Badge>}
                  </span>
                  <small>
                    {w.created_by}, <Ago at={w.created_at} />
                  </small>
                </Link>
              );
            })}
          </div>
          <p className="note pointer-only">
            {keys("⌘")}click opens a window behind this tab, {keys("⇧")}click beside it.
          </p>
        </>
      )}
    </Page>
  );
}
