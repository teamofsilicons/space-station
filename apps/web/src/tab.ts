"use client";
// The tab a page lives in: how a page navigates, names itself and signals.
import { createContext, useContext, useEffect } from "react";
import type { How, Route } from "../lib/tabs";

/** What the strip shows beside a tab's title. */
export type Mark = { live?: "ok" | "stale" | "error"; activity?: boolean };
export type TabApi = {
  id: string;
  route: Route;
  visible: boolean;
  go: (path: string) => void;
  open: (path: string, how?: How) => void;
  title: (title: string) => void;
  mark: (m: Mark) => void;
};
export const TabContext = createContext<TabApi | undefined>(undefined);
export const useTab = () => useContext(TabContext)!;
/** Names the tab this page is in. */
export function useTitle(title: string | undefined) {
  const tab = useContext(TabContext);
  useEffect(() => void (title && tab?.title(title)), [tab, title]);
}
