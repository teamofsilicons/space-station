"use client";
// Where a table's newest records come from: what the senders say about themselves and the server adds,
// by most common value. Choosing one narrows the records to it; what is the same for all of them takes
// one line. Tables whose senders say nothing show nothing here.
import { useEffect, useState, type CSSProperties } from "react";
import { Button } from "@teamofsilicons/silicon-ui/button";
import { api, TABLE_ID } from "../lib/api";
import { count } from "./ui";

const FACTS = [
  ["Country", "geo.country"],
  ["City", "geo.city"],
  ["Device", "device.type"],
  ["System", "os.name"],
  ["Browser", "browser.name"],
  ["Page", "page.path"],
  ["Campaign", "campaign.source"],
  ["App version", "app.version"],
  ["Host", "host.name"],
  ["Sent by", "sdk.name"],
] as const;
/** About how many records are looked at: enough to tell, few enough to ask every minute. */
const ENOUGH = 200_000;

type Top = { item: string; count: number }[];
const is = (path: string, value: string) => `metadata.${path}::String = '${value.replace(/[\\']/g, "\\$&")}'`;

export function Sources(p: { table: string; perSecond: number; period: number; visible: boolean; narrow: (where: string) => void }) {
  const [row, setRow] = useState<Record<string, Top | string>>();
  const span = Math.round(Math.min(p.period, (ENOUGH / Math.max(p.perSecond, 0.01)) * 1000) / 6e4) || 1;
  useEffect(() => {
    if (!p.visible || !TABLE_ID.test(p.table)) return;
    const tops = FACTS.map(([, path], i) => `topKIf(5, 3, 'counts')(metadata.${path}::String, metadata.${path}::String != '') AS f${i}`);
    const read = () =>
      document.hidden ||
      api<{ rows: Record<string, Top | string>[] }>("/query", "POST", {
        sql: `SELECT ${tops.join(", ")}, count() AS n FROM \`${p.table}\` WHERE registered_ts_ms > ${Date.now() - span * 6e4}`,
      }).then(
        ({ rows }) => setRow(rows[0]),
        () => {}, // The page does without; the records below say what is wrong.
      );
    read();
    const timer = setInterval(read, 60_000);
    return () => clearInterval(timer);
  }, [p.table, p.visible, span]);
  const known = FACTS.map(([label, path], i) => ({ label, path, top: (row?.[`f${i}`] as Top | undefined) ?? [] })).filter((f) => f.top.length);
  if (!row || !known.length) return null;
  const n = Number(row.n);
  const same = known.filter((f) => f.top[0].count >= 0.995 * n);
  return (
    <section className="section">
      <div className="section-head">
        <h2>Where they come from</h2>
        <small>
          {count(n)} {n === 1 ? "record" : "records"} of the last {span >= 120 ? `${Math.round(span / 60)} hours` : span === 60 ? "hour" : span === 1 ? "minute" : `${span} minutes`}
        </small>
      </div>
      {same.length > 0 && (
        <p className="note">
          The same for all: {same.map((f) => `${f.label.toLowerCase()} ${f.top[0].item}`).join(", ")}
        </p>
      )}
      <div className="sources">
        {known.filter((f) => !same.includes(f)).map((f) => (
          <div key={f.path} className="card">
            <h3>{f.label}</h3>
            {f.top.map((t) => (
              <p key={t.item} style={{ "--share": t.count / n } as CSSProperties}>
                <span title={t.item}>{t.item}</span> <small>{Math.max(1, Math.round((100 * t.count) / n))}%</small>
                <Button variant="ghost" className="cover" aria-label={`Only records from ${t.item}`} onClick={() => p.narrow(is(f.path, t.item))} />
              </p>
            ))}
          </div>
        ))}
      </div>
    </section>
  );
}
