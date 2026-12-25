"use client";
// Dialogs: a modal that belongs to its tab, a question before something that cannot be undone, and a
// secret, shown in full only once.
import { useContext, useState, type ReactNode } from "react";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { CopyButton } from "@teamofsilicons/silicon-ui/copy-button";
import { Dialog, DialogContent } from "@teamofsilicons/silicon-ui/dialog";
import { TabContext } from "./tab";
import { ErrorText, useAction } from "./ui";

/** A modal dialog. In a tab that leaves the screen it steps aside, and comes back with the tab. */
export function Modal(p: { title: string; description?: ReactNode; close: () => void; children: ReactNode; wide?: boolean }) {
  const tab = useContext(TabContext);
  return (
    <Dialog open={!tab || tab.visible} onOpenChange={(open) => !open && p.close()}>
      <DialogContent
        title={p.title}
        description={p.description}
        className={p.wide ? "dialog-wide" : undefined}
        // Like a native modal: Escape or the close button, never a stray click outside (a key shown once must survive one).
        onPointerDownOutside={(e) => e.preventDefault()}
        // It opens on its field, on Copy or on Cancel, not on the close button.
        onOpenAutoFocus={(e) => {
          const field = (e.currentTarget as HTMLElement).querySelector<HTMLElement>("input:not([type=hidden]):not(:disabled), textarea:not(:disabled), .secret button, .dialog-foot button");
          if (field) (e.preventDefault(), field.focus());
        }}
      >
        {p.children}
      </DialogContent>
    </Dialog>
  );
}

export const DialogFoot = (p: { children: ReactNode }) => <div className="dialog-foot">{p.children}</div>;

export type Question = { title: string; text: string; yes: string; run: () => Promise<unknown> };
/** Asks before doing something others would notice; stays open and says why if it fails. */
export function Confirm(p: Question & { close: () => void }) {
  const a = useAction();
  return (
    <Modal title={p.title} description={p.text} close={p.close}>
      <ErrorText message={a.error} />
      <DialogFoot>
        <Button variant="secondary" onClick={p.close}>
          Cancel
        </Button>
        <Button variant="danger" loading={a.busy} onClick={() => a.run(async () => (await p.run(), p.close()))}>
          {p.yes}
        </Button>
      </DialogFoot>
    </Modal>
  );
}

export function Secret(p: { value: string; once?: boolean }) {
  const [visible, setVisible] = useState(!!p.once);
  return (
    <div className="secret">
      <code>{visible ? p.value : "•".repeat(32)}</code>
      <div className="row">
        {!p.once && (
          <Button variant="secondary" size="sm" onClick={() => setVisible(!visible)}>
            {visible ? "Hide" : "Reveal"}
          </Button>
        )}
        <CopyButton value={p.value} label="Copy" />
        {p.once && <span className="warn">Save it now. It is shown only once.</span>}
      </div>
    </div>
  );
}
