"use client";
// Creating a table: its name, then its key with a line to paste, and the first record arriving while
// you watch. A rotated key is shown the same way.
import { useState } from "react";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { Input } from "@teamofsilicons/silicon-ui/input";
import { api, TABLE_ID, type Table } from "../lib/api";
import { refresh, useApi } from "./data";
import { DialogFoot, Modal, Secret } from "./dialog";
import { SendRecord } from "./send-record";
import { useWorkspace } from "./tabs";
import { ErrorText, useAction } from "./ui";

export function NewTable(p: { close: () => void; rotated?: { table: string; key: string } }) {
  const [id, setId] = useState("");
  const [made, setMade] = useState(p.rotated);
  const a = useAction();
  if (made) return <Key table={made.table} secret={made.key} rotated={!!p.rotated} close={p.close} />;
  return (
    <Modal title="New table" description="One table for each kind of record an app sends, such as orders or signins." close={p.close}>
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          a.run(async () => {
            if (!TABLE_ID.test(id)) throw Error("Use 1 to 50 lowercase letters and digits.");
            const { key } = await api<{ key: string }>("/tables", "POST", { id });
            setMade({ table: id, key });
            refresh("/tables");
          });
        }}
      >
        <Input label="Name" description="Lowercase letters and digits. It cannot be changed later." required maxLength={50} placeholder="orders" autoComplete="off" spellCheck={false} value={id} onChange={(e) => setId(e.currentTarget.value.toLowerCase().replace(/[^a-z0-9]/g, ""))} />
        <ErrorText title="The table was not created" message={a.error} />
        <DialogFoot>
          <Button type="button" variant="secondary" onClick={p.close}>
            Cancel
          </Button>
          <Button type="submit" loading={a.busy} disabled={!id}>
            Create table
          </Button>
        </DialogFoot>
      </form>
    </Modal>
  );
}

function Key(p: { table: string; secret: string; rotated: boolean; close: () => void }) {
  const ws = useWorkspace();
  const table = useApi<Table[]>("/tables", 2000).data?.find((t) => t.id === p.table);
  const arrived = !p.rotated && !!table?.records;
  return (
    <Modal wide title={p.rotated ? `New key for ${p.table}` : `${p.table} is ready`} description={p.rotated ? "The old key has stopped working. Give this one to the apps that send here." : "Whoever has this key can send records to the table."} close={p.close}>
      <div className="form">
        <Secret value={p.secret} once />
        <SendRecord table={p.table} secret={p.secret} />
        {!p.rotated && (
          <p className="waiting" role="status">
            <i className={arrived ? "dot ok" : "dot wait"} />
            {arrived ? "The first record is here." : "Waiting for the first record. It shows up here by itself."}
          </p>
        )}
        <DialogFoot>
          <Button
            variant={arrived ? "primary" : "secondary"}
            onClick={() => {
              p.close();
              ws.tabs.reveal(`${ws.tabs.home}/tables/${p.table}`, "tab");
            }}
          >
            {arrived ? "See it" : `Open ${p.table}`}
          </Button>
        </DialogFoot>
      </div>
    </Modal>
  );
}
