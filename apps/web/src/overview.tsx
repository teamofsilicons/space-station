"use client";
// How much is arriving, for every page that shows it: one period for the whole station, the activity
// of its tables, and the charts of it, which are fetched after the numbers.
import { useContext, useEffect, useMemo } from "react";
import { ApiError, type Activity } from "../lib/api";
import { changed, GAP, useApi } from "./data";
import { connected, watch } from "./listen";
import { store, useStore } from "./store";
import { TabContext } from "./tab";
import { later, Segmented } from "./ui";

export const PERIODS = ["5m", "15m", "1h", "5h", "1d", "7d", "30d"] as const;
export type Period = (typeof PERIODS)[number];
const NAMED: Record<Period, { name: string; ms: number }> = {
  "5m": { name: "5 minutes", ms: 3e5 },
  "15m": { name: "15 minutes", ms: 9e5 },
  "1h": { name: "hour", ms: 36e5 },
  "5h": { name: "5 hours", ms: 18e6 },
  "1d": { name: "day", ms: 864e5 },
  "7d": { name: "7 days", ms: 6048e5 },
  "30d": { name: "30 days", ms: 2592e6 },
};
const period = store<Period>("1h");
/** Which tables the Tables page lists; Home sends you there with the answer to its number. */
export const showing = store<"active" | "quiet" | "retired">("active");

/** More tables than this are asked about regularly instead of being watched one by one. */
const WATCHED = 20;

/** What is arriving. The backend says when records land in one of `ids`; in between the time moves on slowly. */
export function useActivity(ids: string[] = []) {
  const chosen = useStore(period);
  const path = `/tables/activity?window=${chosen}`;
  const close = NAMED[chosen].ms <= 36e5;
  const told = useStore(connected) && ids.length > 0 && ids.length <= WATCHED;
  const activity = useApi<Activity>(path, !close ? 10_000 : told ? 15_000 : GAP);
  const visible = useContext(TabContext)?.visible !== false;
  const names = told && close && visible ? ids.join() : "";
  useEffect(() => {
    if (!names) return;
    const watches = names.split(",").map((id) => watch(id, () => changed(path)));
    return () => watches.forEach((stop) => stop());
  }, [names, path]);
  return {
    ...activity,
    /** The period in words, as in "last hour", and its length. */
    period: NAMED[chosen],
    /** The backend answers, but not this: the pages do without charts. */
    missing: activity.error instanceof ApiError && activity.error.code !== "backend_unreachable",
    of: useMemo(() => new Map(activity.data?.tables.map((t) => [t.id, t])), [activity.data]),
  };
}
export type TableActivity = Activity["tables"][number];

export const PeriodPicker = () => <Segmented label="Period" value={useStore(period)} options={PERIODS} onChange={period.set} />;

const blank = <div className="chart-blank" />;
/** Records over time: every table's together, or one table's. */
export const Throughput = later(() => import("./charts").then((m) => m.Throughput), blank);
/** One table's shape over the period, small. */
export const Spark = later(() => import("./charts").then((m) => m.Spark), blank);
