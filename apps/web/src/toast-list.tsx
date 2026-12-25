"use client";
// The stack of toasts: Silicon UI's, fed from what was said.
import { useEffect } from "react";
import { ToastStack, ToastStackProvider, useToastStack } from "@teamofsilicons/silicon-ui/toast-stack";
import { useStore } from "./store";
import { said } from "./toasts";

const TYPES = { ok: "success", bad: "error", note: "info" } as const;

function Feed() {
  const waiting = useStore(said);
  const { toast } = useToastStack();
  useEffect(() => {
    if (!waiting.length) return;
    said.set([]);
    for (const t of waiting) toast({ type: TYPES[t.tone ?? "note"], title: t.title || t.text, description: t.title ? t.text : undefined, action: t.action && { label: t.action.label, onClick: () => t.action!.run() } });
  }, [waiting, toast]);
  return <ToastStack label="Station notifications" hotkey={false} />;
}

export const ToastList = () => (
  <ToastStackProvider duration={7000} limit={4}>
    <Feed />
  </ToastStackProvider>
);
