"use client";
// The small pieces every page shares: how times, counts and rates read, a busy action, errors and
// loading, a page and its header, and parts that arrive when they are first drawn.
import { lazy, Suspense, useCallback, useRef, useState, type ComponentType, type ReactNode } from "react";
import SegmentedControl from "@teamofsilicons/silicon-ui/segmented-control";
import { ApiError } from "../lib/api";
import { store, useStore } from "./store";
import { Icon } from "./icons";

// ─── Words for numbers ────────────────────────────────────────────────────────────────────────────

export const when = (at: string | number | null) => (at === null ? "never" : new Date(at).toLocaleString());
/** "just now", "5m ago", "3h ago", "2d ago", then the date. */
export function ago(at: string | number | null, now = Date.now()) {
  if (at === null) return "never";
  const t = typeof at === "number" ? at : Date.parse(at);
  const m = Math.round((now - t) / 6e4);
  if (m < 1) return "just now";
  if (m < 60) return `${m}m ago`;
  if (m < 1440) return `${Math.round(m / 60)}h ago`;
  if (m < 43200) return `${Math.round(m / 1440)}d ago`;
  return new Date(t).toLocaleDateString();
}
const compact = new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 });
export const count = (n: number) => (n < 1e4 ? n.toLocaleString("en") : compact.format(n));
/** Records a second, or a minute when they are few. */
export const rate = (perSecond: number) => (perSecond >= 1 ? `${count(Math.round(perSecond))}/s` : perSecond > 0 ? `${Math.max(1, Math.round(perSecond * 60))}/min` : "0/s");
export const duration = (ms: number) => (ms < 995 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(1)} s`);
export const plural = (n: number, one: string, many = one + "s") => `${n.toLocaleString("en")} ${n === 1 ? one : many}`;

/** The time, for words like "5m ago"; it moves twice a minute. */
const clock = store(Date.now());
if (typeof window !== "undefined") setInterval(() => document.hidden || clock.set(Date.now()), 30_000);
export const useNow = () => useStore(clock);
export function Ago(p: { at: string | number | null; className?: string }) {
  const now = useNow();
  return (
    <time className={p.className} title={when(p.at)}>
      {ago(p.at, Math.max(now, Date.now()))}
    </time>
  );
}

const MAC = typeof navigator !== "undefined" && /Mac|iP(hone|ad)/.test(navigator.platform);
/** Shortcut keys as this computer names them. */
export const keys = (k: string) => (MAC ? k : k.replaceAll("⌘", "Ctrl+").replaceAll("⌥", "Alt+").replaceAll("⇧", "Shift+").replace(/\+(-|$)/g, "$1"));

// ─── Acting, failing, waiting ─────────────────────────────────────────────────────────────────────

export function useAction() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const running = useRef(false);
  const run = useCallback(async (fn: () => Promise<unknown>) => {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    setError("");
    try {
      await fn();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      running.current = false;
      setBusy(false);
    }
  }, []);
  return { busy, error, run };
}

/** A part that is fetched when first drawn, or sooner with `ahead()`; it stands in as `waiting`. */
export function later<P extends object>(fetch: () => Promise<ComponentType<P>>, waiting: ReactNode = null) {
  const Part = lazy(() => fetch().then((part) => ({ default: part })));
  const Later = (p: P) => (
    <Suspense fallback={waiting}>
      <Part {...p} />
    </Suspense>
  );
  return Object.assign(Later, { ahead: () => void fetch().catch(() => {}) });
}

const Alert = later(() => import("@teamofsilicons/silicon-ui/alert").then((m) => m.Alert));
export function ErrorText(p: { message?: string; title?: string }) {
  if (!p.message) return null;
  return (
    <Alert tone="danger" title={p.title || "That did not work"} className="alert">
      {p.message}
    </Alert>
  );
}

const Skeleton = later(() => import("@teamofsilicons/silicon-ui/skeleton").then((m) => m.Skeleton));
/** Stands in for what is loading; a backend that is away keeps it standing (the station says so once, on top). */
export function Loading(p: { error?: Error; lines?: number }) {
  if (p.error && !(p.error instanceof ApiError && p.error.code === "backend_unreachable")) return <ErrorText message={p.error.message} />;
  return <Skeleton lines={p.lines ?? 4} className="loading" />;
}

// ─── Pages ────────────────────────────────────────────────────────────────────────────────────────

/** A page: its title, one line on what it is for, its actions, then what it holds. The toolbar above it already
 * says where it is, so this is a plain heading rather than Silicon UI's PageBar and the menus that brings. */
export function Page(p: { title: ReactNode; about?: ReactNode; actions?: ReactNode; className?: string; children: ReactNode }) {
  return (
    <div className={`page-body ${p.className || ""}`}>
      <header className="page-head">
        <div>
          <h1>{p.title}</h1>
          {p.about && <p>{p.about}</p>}
        </div>
        {p.actions && <div className="page-actions">{p.actions}</div>}
      </header>
      {p.children}
    </div>
  );
}

/** One choice of a few, always visible. */
export function Segmented<T extends string>(p: { value: T; options: readonly T[]; label: string; onChange: (v: T) => void; onIntent?: (v: T) => void; names?: Partial<Record<T, string>> }) {
  return (
    <SegmentedControl
      size="xs"
      label={p.label}
      value={p.value}
      onValueChange={(v) => p.onChange(v as T)}
      onOptionIntent={p.onIntent && ((v) => p.onIntent!(v as T))}
      options={p.options.map((o) => ({ value: o, label: p.names?.[o] ?? o }))}
    />
  );
}

const EmptyState = later(() => import("@teamofsilicons/silicon-ui/empty-state").then((m) => m.EmptyState));
export function Empty(p: { icon: string; title: string; description: string; action?: ReactNode }) {
  return <EmptyState icon={<Icon name={p.icon} size={20} />} title={p.title} description={p.description} action={p.action} />;
}
