"use client";
// The charts, drawn by Silicon UI. A chart shows finished steps only: the one still filling would
// always dip, and would redraw the line (and drop what is being pointed at) with every poll. Only
// when nothing arrived before it is it drawn too, so that a first record is seen at once.
import { useMemo } from "react";
import { LineChart } from "@teamofsilicons/silicon-ui/line-chart";
import { Sparkline } from "@teamofsilicons/silicon-ui/sparkline";
import type { Activity } from "../lib/api";
import type { TableActivity } from "./overview";
import { rate } from "./ui";

const finished = (counts: number[]) => (counts.slice(0, -1).some(Boolean) ? counts.slice(0, -1) : counts);

/** Keeps an array while its numbers stay the same, so a chart redraws once per step, not once per poll. */
const useSteady = (numbers: number[], key: string) => useMemo(() => numbers, [key, numbers.join()]); // eslint-disable-line react-hooks/exhaustive-deps

const SERIES = [{ key: "records", label: "Records" }];

export function Throughput(p: { activity: Activity; table?: string; held: boolean; height?: number }) {
  const { step_ms, from_ms, tables } = p.activity;
  const shown = p.table ? tables.filter((t) => t.id === p.table) : tables;
  const totals = useSteady(finished((shown[0]?.counts ?? []).map((_, i) => shown.reduce((n, t) => n + t.counts[i], 0))), `${from_ms}/${step_ms}`);
  const steps = totals.length;
  const perSecond = totals.some((n) => n * 1000 >= step_ms);
  const data = useMemo(() => {
    const days = step_ms * steps > 864e5;
    const point = new Intl.DateTimeFormat(undefined, days ? { month: "short", day: "numeric", hour: "numeric" } : { hour: "numeric", minute: "2-digit", ...(step_ms < 6e4 && { second: "2-digit" }) });
    const axis = new Intl.DateTimeFormat(undefined, days ? { month: "short", day: "numeric" } : { hour: "numeric", minute: "2-digit" });
    const every = Math.ceil(steps / 5);
    return totals.map((n, i) => {
      const at = from_ms + i * step_ms;
      return { key: String(at), label: point.format(at), axisLabel: i % every ? undefined : axis.format(at), values: { records: (n * (perSecond ? 1000 : 6e4)) / step_ms } };
    });
  }, [totals, perSecond, from_ms, step_ms, steps]);
  const unit = `Records per ${perSecond ? "second" : "minute"}`;
  return (
    <>
      <h2 className="chart-title">{unit}</h2>
      <LineChart
        data={data}
        series={SERIES}
        label={p.table ? `${unit} into ${p.table}` : unit}
        height={p.height ?? 220}
        loading={p.held}
        formatValue={(v) => rate(perSecond ? v : v / 60)}
        emptyLabel="Nothing arrived in this period."
      />
    </>
  );
}

export function Spark(p: { of: TableActivity; plain?: boolean }) {
  const counts = useSteady(finished(p.of.counts), "");
  return (
    <div className={p.plain ? "spark plain" : "spark"}>
      <Sparkline data={counts} label={p.of.id} value={rate(p.of.per_s)} width={220} height={p.plain ? 28 : 44} area />
    </div>
  );
}
