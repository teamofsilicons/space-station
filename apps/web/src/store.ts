"use client";
// A value anything can follow: whoever uses it re-renders when it changes.
import { useSyncExternalStore } from "react";

export type Store<T> = { get: () => T; set: (next: T | ((old: T) => T)) => void; subscribe: (fn: () => void) => () => void };
export function store<T>(value: T): Store<T> {
  const listeners = new Set<() => void>();
  return {
    get: () => value,
    set: (next) => {
      const v = typeof next === "function" ? (next as (old: T) => T)(value) : next;
      if (Object.is(v, value)) return;
      value = v;
      listeners.forEach((fn) => fn());
    },
    subscribe: (fn) => (listeners.add(fn), () => void listeners.delete(fn)),
  };
}
export const useStore = <T,>(s: Store<T>) => useSyncExternalStore(s.subscribe, s.get, s.get);
