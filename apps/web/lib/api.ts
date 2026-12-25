// The one way pages talk to the backend: same-origin `/api`, JSON in, JSON out, `{error}` thrown
// as `ApiError`. Also the response shapes the pages rely on.

import type { NotificationDef } from "./notification-def";

export class ApiError extends Error {
  constructor(
    public code: string,
    message: string,
    public status: number,
  ) {
    super(message);
  }
}

const unreachable = (status: number) => new ApiError("backend_unreachable", "Space Station did not answer. Try again in a moment.", status);

type Envelope = { error?: { code: string; message: string } };

/** Fires when the session is gone or another account was chosen, whichever widget asked. The front door listens and re-checks /me. */
export const signedOut = new EventTarget();
let accountContext: string | undefined;
export function currentContext() { return accountContext; }
function contextChanged() { return new ApiError("context_changed", "The selected account changed. Reload this page before continuing.", 409); }
// A page keeps its original identity for its entire lifetime. Account selection performs a full
// navigation, which also destroys forms, caches, sockets and pending rendering work together.
export function establishContext(context: string) {
  if (accountContext && accountContext !== context) throw contextChanged();
  accountContext = context;
}

/** The id shape a table may have; the backend refuses anything else. */
export const TABLE_ID = /^[a-z0-9]{1,50}$/;

export async function api<T = void>(
  path: string,
  method = "GET",
  body?: unknown,
): Promise<T> {
  const context = accountContext;
  const res = await fetch(`/api${path}`, {
    method,
    // A reading that hangs would hold up its polls; a change is left to finish.
    signal: method === "GET" ? AbortSignal.timeout(30_000) : undefined,
    headers: { ...(body === undefined ? {} : { "content-type": "application/json" }), ...(context ? { "x-spacestation-context": context } : {}) },
    body: body === undefined ? undefined : JSON.stringify(body),
  }).catch(() => {
    throw unreachable(0);
  });
  const data =
    res.status === 204
      ? undefined
      : ((await res.json().catch(() => undefined)) as
          (T & Envelope) | undefined);
  if (context !== accountContext) throw contextChanged();
  if (res.status === 401 && path !== "/me") signedOut.dispatchEvent(new Event("signedout"));
  if (res.ok) {
    if (path === "/me" && (data as Me | undefined)?.context_id) establishContext((data as unknown as Me).context_id);
    return data as T;
  }
  // Every backend error carries `{error}`; a bare status is a proxy answering for a backend that did not.
  if (!data?.error) throw unreachable(res.status);
  if (data.error.code === "context_changed") signedOut.dispatchEvent(new Event("signedout"));
  throw new ApiError(data.error.code, data.error.message, res.status);
}

export function wsUrl(override?: string) {
  const base =
    override || process.env.NEXT_PUBLIC_WS_URL ||
    (location.hostname === "localhost"
      ? "ws://localhost:8080/api/ws"
      : "wss://backend.spacestation.teamofsilicons.com/api/ws");
  return `${base}/mission-control${accountContext ? `?account_context=${encodeURIComponent(accountContext)}` : ""}`;
}

/** The selected Silicon Accounts identity; secrets stay in the HTTP-only session cookie. */
export type SavedContext = { context_id: string; actor: string; uuid: string; expires_at: string; selected: boolean };
export type Me = {
  context_id: string;
  id: string;
  uuid: string;
  kind: "carbon" | "silicon";
  app: string;
  expires_at: string;
};
export type Table = {
  id: string;
  records: number;
  watermark: number;
  access: string[];
  created_by: string;
  created_at: string;
  retired_at: string | null;
};
/** Records per table over a window, in equal steps; the last step is still filling. */
export type Activity = {
  step_ms: number;
  from_ms: number;
  tables: { id: string; records: number; per_s: number; lag_ms: number | null; counts: number[] }[];
};
/** One named pair of processor and renderer; `version` on a window is the current one, inline. */
export type Code = { name: string; processor: string; renderer: string };
export type Version = Code & {
  id: string;
  created_by: string;
  created_at: string;
};
export type SpaceWindow = {
  id: string;
  name: string;
  access: string[];
  created_by: string;
  created_at: string;
  version: Code | null;
};
export type Notification = {
  id: string;
  def: NotificationDef;
  recipients: string[];
  enabled: boolean;
  created_by: string;
  created_at: string;
};
export type NotificationEvent = {
  id: number;
  dedup_key: string;
  text: string;
  metadata: unknown;
  created_at: string;
};
export type TestResult = {
  rows: unknown[];
  error?: string;
  last_trigger_at: string | null;
};
export type Webhook = {
  id: string;
  url: string;
  created_by: string;
  created_at: string;
};
export type ApiKey = {
  id: string;
  scopes: string[];
  created_by: string;
  created_at: string;
  last_used_at: string | null;
};
export type DevError = {
  id: number;
  source: string;
  ref: string;
  message: string;
  detail: unknown;
  created_at: string;
};
