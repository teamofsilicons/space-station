// Sends what the store holds, one tab at a time, and lets go only of what Space Station confirmed.
// Company is cheap: events wait a few seconds for each other, longer when the server is slow, and
// failures back off for every tab of the site at once.

import { isStale } from './store.js';
import { shared, uuid } from './util.js';

const MAX_ROWS = 250;
const MAX_BYTES = 512 * 1024;
const MAX_CONTEXTS = 60;
const LEAVING_BYTES = 60_000; // browsers allow 64 KB in flight from pages that are gone
const TIMEOUT_MS = 20e3;
const HOUR = 3600e3;

/** The request body for `rows`: each distinct context once, and records pointing at theirs. */
export function toBatch(rows, id = uuid(), now = Date.now()) {
  const contexts = [...new Set(rows.map((row) => row.context))];
  const records = rows.map(({ table, metadata, context, record }) => `{"table":${JSON.stringify(table)},"metadata":${JSON.stringify({ ...metadata, context: contexts.indexOf(context) })},"record":${record}}`);
  const resend = rows.some((row) => isStale(row, now)) ? '"resend":true,' : '';
  return `{"batch_id":"${id}","sent_ts_ms":${now},${resend}"contexts":[${contexts}],"records":[${records}]}`;
}

/** How long to wait after `fails` failures in a row. A refusal of the endpoint itself needs a
 *  person to fix it, so it waits longer than an outage does. */
export function backoff(fails, status, retryAfter) {
  const [first, most] = status >= 300 && status < 500 && ![408, 425, 429].includes(status) ? [60e3, HOUR] : [2e3, 300e3];
  const asked = Number(retryAfter) * 1000 || Date.parse(retryAfter) - Date.now() || 0;
  return Math.min(HOUR, Math.max(asked, Math.min(most, first * 2 ** Math.min(fails, 12)) * (0.5 + Math.random() / 2)));
}

export function createSender({ store, endpoint, fetch, flushMs, onRefused }) {
  const canOutlive = 'keepalive' in Request.prototype;
  const flying = new Set();
  const requests = new Set();
  let flyingBytes = 0;
  let pace = flushMs;
  let timer;
  let wakeAt = Infinity;
  let running;
  let stopped = false;

  const heldFor = () => {
    const left = (shared.get('hold')?.until ?? 0) - Date.now();
    return left > 0 && left <= HOUR ? left : 0; // more than an hour means the clock was moved
  };
  function hold(status, retryAfter) {
    const fails = shared.get('hold')?.fails ?? 0;
    shared.set('hold', { until: Date.now() + backoff(fails, status, retryAfter), fails: fails + 1, status });
  }

  function wake(delay = pace * (0.8 + Math.random() * 0.4)) {
    if (stopped || Date.now() + delay >= wakeAt) return;
    clearTimeout(timer);
    wakeAt = Date.now() + delay;
    timer = setTimeout(() => { wakeAt = Infinity; run(); }, delay);
  }

  /** One request. Resolves with the refused records, or with the HTTP status when nothing is confirmed. */
  async function attempt(rows, leaving) {
    const id = uuid();
    let body = toBatch(rows, id);
    const abort = new AbortController();
    const timeout = setTimeout(() => abort.abort(), TIMEOUT_MS);
    let reserved = 0;
    requests.add(abort);
    rows.forEach((row) => flying.add(row.key));
    try {
      if (!leaving && body.length > 4096 && window.CompressionStream) {
        body = await new Response(new Blob([body]).stream().pipeThrough(new CompressionStream('gzip'))).arrayBuffer();
      }
      if (leaving && !canOutlive) { navigator.sendBeacon(endpoint, body); return { status: 0 }; }
      const bytes = body.byteLength ?? body.length;
      const keepalive = canOutlive && flyingBytes + bytes < LEAVING_BYTES;
      if (keepalive) flyingBytes += reserved = bytes;
      const response = await fetch(endpoint, { method: 'POST', body, keepalive, signal: abort.signal });
      // Only Space Station's own answer counts: login pages and captive portals say 200 too.
      const answer = await response.json().catch(() => undefined);
      if (response.ok && answer?.batch_id === id) return { refused: answer.rejected ?? [] };
      return { status: response.ok ? 404 : response.status, retryAfter: response.headers.get('retry-after') };
    } catch {
      return { status: 0 };
    } finally {
      clearTimeout(timeout);
      requests.delete(abort);
      flyingBytes -= reserved;
      rows.forEach((row) => flying.delete(row.key));
    }
  }

  async function settle(rows, refused) {
    const codes = new Map(refused.map(({ record_id, code, reason }) => [record_id, { code, reason }]));
    const parked = rows.filter(({ metadata }) => (codes.get(metadata.record_id)?.code ?? 'duplicate') !== 'duplicate');
    await store.settle(rows.filter((row) => !parked.includes(row)), parked);
    if (parked.length) onRefused({ ...codes.get(parked[0].metadata.record_id), count: parked.length });
  }

  /** Empties the store, holding the lock. `force` tries once even while backing off. */
  async function drain(force) {
    await store.commit();
    await store.adopt();
    await store.unpark();
    let limit = MAX_ROWS;
    let sent = 0;
    while (!stopped && (force || !heldFor())) {
      let rows = await store.take(limit, MAX_BYTES);
      const contexts = new Set();
      rows = rows.filter((row) => contexts.size < MAX_CONTEXTS && contexts.add(row.context));
      if (!rows.length || stopped) break;
      const started = performance.now();
      const { refused, status, retryAfter } = await attempt(rows);
      if (refused) {
        await settle(rows, refused);
        shared.set('hold');
        pace = Math.min(60e3, Math.max(flushMs, 10 * (performance.now() - started)));
        sent += rows.length - refused.length;
        if (rows.length < Math.min(limit, 20)) break; // the rest is still gathering company
        limit = Math.min(MAX_ROWS, limit * 2);
      } else if ([400, 413, 422].includes(status) && rows.length > 1) {
        limit = Math.ceil(rows.length / 2); // something in here is refused: halve until it stands alone
      } else if (!stopped) {
        if ([400, 413, 422].includes(status)) await settle(rows, [{ record_id: rows[0].metadata.record_id, code: 'refused', reason: `HTTP ${status}` }]);
        hold(status, retryAfter);
        break;
      }
    }
    return sent;
  }

  /** One sender per site. Without Web Locks a lease in localStorage does nearly as well: when two
   *  tabs do race, Space Station drops the second copy. */
  async function locked(wait, work) {
    if (navigator.locks) {
      const abort = new AbortController();
      const timeout = wait && setTimeout(() => abort.abort(), TIMEOUT_MS);
      return navigator.locks.request('space-station', wait ? { signal: abort.signal } : { ifAvailable: true }, (lock) => {
        clearTimeout(timeout);
        return lock ? work() : 0;
      });
    }
    const left = (shared.get('lease') ?? 0) - Date.now();
    if (!wait && left > 0 && left <= TIMEOUT_MS) return 0;
    shared.set('lease', Date.now() + TIMEOUT_MS);
    try { return await work(); } finally { shared.set('lease'); }
  }

  async function run(force = false) {
    if (running) {
      const before = await running;
      return force ? before + await run(true) : before;
    }
    running = locked(force, () => drain(force)).catch(() => 0);
    const sent = await running;
    running = undefined;
    if (!stopped && await store.count()) wake(heldFor() ? heldFor() + Math.random() * 1000 : undefined);
    return sent;
  }

  return {
    wake,
    /** Sends everything now; resolves with how many events were stored and how many still wait here. */
    flush: async () => ({ sent: await run(true), queued: await store.count() }),
    /** The connection is back: forget the outage, but do not come back all at the same moment. */
    online() {
      if (shared.get('hold')?.status === 0) shared.set('hold');
      wake(Math.random() * 3000);
    },
    /** The last chance of a page that is hidden or closing: one request that outlives it. */
    leave(closing) {
      let bytes = flyingBytes;
      const contexts = new Set();
      const rows = heldFor() || navigator.onLine === false ? [] : store.recent().filter((row) => {
        const size = row.record.length + 250 + (contexts.has(row.context) ? 0 : row.context.length);
        if (flying.has(row.key) || bytes + size > LEAVING_BYTES) return false;
        contexts.add(row.context);
        bytes += size;
        return true;
      });
      store.leave(rows, closing);
      if (rows.length) attempt(rows, true).then(({ refused }) => refused && settle(rows, refused));
    },
    stop() {
      stopped = true;
      clearTimeout(timer);
      requests.forEach((request) => request.abort());
    },
  };
}
