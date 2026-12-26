"use client";
// What pages read from the backend, one copy per path. However many tabs and lists show a path they
// share its value, its request in flight and one timer. A path is polled only while something on
// screen asks for it in a browser tab that is itself on screen; a path that fails waits twice as long
// each time, unevenly, so a backend that comes back is not met by everyone at once.
import { useCallback, useContext, useEffect, useMemo, useRef, useSyncExternalStore } from "react";
import { api, ApiError, type SpaceWindow, type Table } from "../lib/api";
import { store } from "./store";
import { TabContext } from "./tab";

type State = { data?: unknown; error?: Error };
type Entry = { state: State; text?: string; at: number; fails: number; passing?: boolean; old?: boolean; loading?: Promise<void>; timer?: ReturnType<typeof setTimeout>; polls: Map<symbol, number>; followers: Set<() => void> };

const SLOWEST = 60_000;
/** How soon after an answer the next one is worth asking for. */
export const GAP = 2000;
const entries = new Map<string, Entry>();
const entryOf = (path: string) => {
  let e = entries.get(path);
  if (!e) entries.set(path, (e = { state: {}, at: 0, fails: 0, polls: new Map(), followers: new Set() }));
  return e;
};

/** Since when nothing answers; undefined while the backend does. */
export const outage = store<number | undefined>(undefined);
const answered = (yes: boolean) => {
  if (!yes) return void (outage.get() ?? outage.set(Date.now()));
  if (outage.get() === undefined) return;
  outage.set(undefined);
  // It is back: everything on screen catches up, each at its own moment.
  for (const [path, e] of entries) if (e.fails) ((e.fails = 0), plan(path, Math.random() * 3000));
};

/** Asks for a path now, or joins the request already on its way. */
export function load(path: string): Promise<void> {
  const e = entryOf(path);
  if (!e.loading) e.old = false;
  return (e.loading ??= api<unknown>(path)
    .then(
      (data) => {
        const text = JSON.stringify(data);
        e.fails = 0;
        // The same answer keeps the same objects, so nothing that shows it does any work.
        if (text !== e.text || e.state.error) ((e.text = text), (e.state = { data }));
        answered(true);
      },
      (cause) => {
        const error = cause instanceof Error ? cause : new Error(String(cause));
        e.fails++;
        // A refusal stays one; a backend that could not answer is worth asking again.
        e.passing = !(error instanceof ApiError) || error.code === "backend_unreachable" || error.status >= 500 || error.status === 429;
        e.state = { data: e.state.data, error };
        answered(!(error instanceof ApiError && error.code === "backend_unreachable"));
      },
    )
    .then(() => {
      e.at = Date.now();
      e.loading = undefined;
      e.followers.forEach((fn) => fn());
      plan(path);
    }));
}

/** Sets when the path is asked for next: after its interval (or `wait`), or once more if it could not be answered. */
function plan(path: string, wait?: number) {
  const e = entryOf(path);
  clearTimeout(e.timer);
  const every = e.polls.size ? Math.min(...e.polls.values(), e.old ? GAP : Infinity) : e.fails && e.passing && e.followers.size ? 3000 : 0;
  if (!every || document.hidden) return;
  const due = e.fails ? Math.min(SLOWEST, every * 2 ** e.fails) * (0.5 + Math.random() / 2) : every;
  e.timer = setTimeout(() => load(path), Math.max(0, wait ?? e.at + due - Date.now()));
}

/** The backend said that what a path answers has changed: it is asked again, but not all the time. */
export function changed(path: string) {
  const e = entryOf(path);
  e.old = true;
  if (!e.loading) plan(path);
}

if (typeof document !== "undefined") document.addEventListener("visibilitychange", () => entries.forEach((_, path) => plan(path)));

/** Loads again every path in use that starts with `prefix`, after a change: an answer already on its way may predate it. */
export async function refresh(prefix: string) {
  const stale = [...entries].filter(([path]) => path.startsWith(prefix));
  await Promise.all(stale.map(([path, e]) => (e.followers.size ? (e.loading ?? Promise.resolve()).then(() => load(path)) : (e.at = 0))));
}

export type Resource<T> = {
  data: T | undefined;
  /** Why there is no `data`. A refresh that fails keeps the last value and says nothing here. */
  error: Error | undefined;
  /** `data` still belongs to the previous path while this one loads. */
  held: boolean;
  reload: () => Promise<void>;
};

/** A path's value: loaded now, and again every `every` ms while this tab is on screen. */
export function useApi<T>(path: string, every?: number): Resource<T> {
  const visible = useContext(TabContext)?.visible !== false;
  const follow = useCallback((fn: () => void) => (entryOf(path).followers.add(fn), () => void entryOf(path).followers.delete(fn)), [path]);
  const state = useSyncExternalStore(follow, () => entryOf(path).state, () => entryOf(path).state);
  useEffect(() => {
    const e = entryOf(path);
    if (!every) {
      if (Date.now() - e.at > 1000) load(path);
      return;
    }
    if (!visible) return;
    const poll = Symbol();
    e.polls.set(poll, every);
    if (!e.at) load(path);
    else plan(path);
    return () => (e.polls.delete(poll), plan(path));
  }, [path, every, visible]);
  const last = useRef<unknown>(undefined);
  if (state.data !== undefined) last.current = state.data;
  const held = state.data === undefined && !state.error && last.current !== undefined;
  return useMemo(() => {
    const data = (held ? last.current : state.data) as T | undefined;
    return { data, held, error: data === undefined ? state.error : undefined, reload: () => refresh(path) };
  }, [state, held, path]);
}

/** The account's tables and windows: what the sidebar, the search and most pages list. */
export const useTables = () => useApi<Table[]>("/tables", 15_000);
export const useWindows = () => useApi<SpaceWindow[]>("/windows", 30_000);
