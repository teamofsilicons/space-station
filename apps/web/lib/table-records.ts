// Reading a table's records newest first: pages below a cursor, so what arrives meanwhile never
// shifts them, optionally only those matching a SQL condition.
import { api, TABLE_ID } from "./api";

export type TableRecord = {
  cursor: string;
  record_id: string;
  event_ts_ms: string;
  registered_ts_ms: string;
  metadata: Record<string, unknown>;
  record: unknown;
};

/** Up to `limit` records below `before` (the newest when undefined). */
export async function recordsBefore(table: string, before: string | undefined, limit: number, where = "") {
  if (!TABLE_ID.test(table)) throw Error("Invalid table name.");
  if (before !== undefined && !/^\d+$/.test(before)) throw Error("Invalid record cursor.");
  const conditions = [before && `cursor < ${before}`, where.trim() && `(${where.trim()}\n)`].filter(Boolean);
  const sql = `SELECT cursor, record_id, event_ts_ms, registered_ts_ms, metadata, record FROM \`${table}\`${conditions.length ? ` WHERE ${conditions.join(" AND ")}` : ""} ORDER BY cursor DESC LIMIT ${limit}`;
  return (await api<{ rows: TableRecord[] }>("/query", "POST", { sql })).rows;
}
