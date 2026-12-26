"use client";
// The line that sends a first record: over HTTP from anywhere, or with the CLI. With the key at hand
// it can be pasted as it is.
import { useState } from "react";
import { CodeBlock } from "@teamofsilicons/silicon-ui/code-block";
import { backendUrl } from "../lib/endpoints";
import { Segmented } from "./ui";

const RECORD = '{"id":"o-42","customer":"ada","amount":12.5}';

export function SendRecord(p: { table: string; secret?: string }) {
  const [how, setHow] = useState<"http" | "cli">("http");
  const key = p.secret || `table-${p.table}-…`;
  // Ids and the time are the sender's to give; these make the line work as pasted, once.
  const [batch] = useState(() => {
    const metadata = { record_id: crypto.randomUUID(), table_id: p.table, event_ts_ms: Date.now() };
    return `{"batch_id":"${crypto.randomUUID()}","records":[{"key":"${key}","metadata":${JSON.stringify(metadata)},"record":${RECORD}}]}`;
  });
  return (
    <div className="send">
      <div className="section-head">
        <h3>Send a record</h3>
        <Segmented label="How to send" value={how} options={["http", "cli"]} names={{ http: "HTTP", cli: "CLI" }} onChange={setHow} />
      </div>
      <CodeBlock
        key={how}
        filename="Terminal"
        language="sh"
        code={
          how === "http"
            ? `curl '${backendUrl()}/api/ingest' \\\n  -H 'content-type: application/json' \\\n  -d '${batch}'`
            : `silicon-apps install spacestation\nexport SPACE_STATION_TABLE_KEY='${key}'\nspacestation record '${RECORD}'`
        }
      />
      {!p.secret && (
        <p className="small">
          Put the key you saved in place of <code>{key}</code>. If it is lost, rotate it from the table&apos;s menu under Tables.
        </p>
      )}
      <p className="small">
        Sending from an app? See the <a href="/docs/rust" target="_blank">Rust package</a>, the <a href="/docs/cli" target="_blank">CLI</a> and the <a href="/docs/api" target="_blank">HTTP API</a>.
      </p>
    </div>
  );
}
