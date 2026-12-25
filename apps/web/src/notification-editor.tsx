"use client";
// A notification as JSON, checked while it is written, before the backend checks it again.
import { useState } from "react";
import { Alert } from "@teamofsilicons/silicon-ui/alert";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { ConfirmMorph } from "@teamofsilicons/silicon-ui/confirm-morph";
import { Textarea } from "@teamofsilicons/silicon-ui/textarea";
import { api } from "../lib/api";
import { parseDefinition } from "../lib/notification-def";
import { refresh } from "./data";
import { DialogFoot, Modal } from "./dialog";
import { ErrorText, useAction } from "./ui";

export function NotificationEditor(p: { initial: string; id?: string; close: () => void }) {
  const [text, setText] = useState(p.initial);
  const a = useAction();
  const { body, errors } = parseDefinition(text);
  const done = async () => (await refresh("/notifications"), p.close());
  return (
    <Modal
      wide
      title={p.id ? "Edit notification" : "New notification"}
      close={p.close}
      description={
        <>
          The query returns <code>dedup_key</code>, <code>text</code> and <code>metadata</code>. Recipients are @c:name, @si:name or webhook:id.{" "}
          <a href="/docs/notifications" target="_blank">
            How it works
          </a>
        </>
      }
    >
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          a.run(async () => {
            await api("/notifications" + (p.id ? "/" + p.id : ""), p.id ? "PUT" : "POST", body);
            await done();
          });
        }}
      >
        <Textarea label="Definition" className="code" rows={16} spellCheck={false} value={text} onChange={(e) => setText(e.currentTarget.value)} />
        <Alert tone={errors.length ? "warning" : "success"} title={errors.length ? "Not ready yet" : "Ready to save"}>
          {errors.join("\n")}
        </Alert>
        <ErrorText title="The notification was not saved" message={a.error} />
        <DialogFoot>
          {p.id && (
            <span className="foot-start">
              <ConfirmMorph label="Delete" prompt="Delete it and what it sent?" confirmLabel="Delete" onConfirm={async () => (await api("/notifications/" + p.id, "DELETE"), await done())} />
            </span>
          )}
          <Button type="button" variant="secondary" onClick={p.close}>
            Cancel
          </Button>
          <Button type="submit" loading={a.busy} disabled={!body}>
            Save
          </Button>
        </DialogFoot>
      </form>
    </Modal>
  );
}
