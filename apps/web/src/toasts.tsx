"use client";
// Toasts: what the station says in passing. Anything may `say` something; the stack that shows it
// (toast-list.tsx) is fetched with the first one.
import { store, useStore } from "./store";
import { later } from "./ui";

export type Toast = { text: string; title?: string; tone?: "ok" | "bad" | "note"; action?: { label: string; run: () => void } };
export const said = store<Toast[]>([]);
const seen = new Set<string>();

/** Shows a toast; one with a `key` already shown is not shown again (a socket that reconnects may hear one twice). */
export function say({ key, ...toast }: Toast & { key?: string }) {
  if (key && seen.has(key)) return;
  if (key) seen.add(key);
  said.set((old) => [...old, toast]);
}

const ToastList = later(() => import("./toast-list").then((m) => m.ToastList));
let used = false;
export function Toasts() {
  used ||= useStore(said).length > 0;
  return used ? <ToastList /> : null;
}
