// The browser client: records what happens on the page and hands it to the store, which keeps it on
// this device until Space Station has it. It must never break or slow the page it lives in, so
// everything runs guarded, listens passively, and can be taken out again without a trace.

import { captureClicks, captureClipboard, captureForms, captureMedia, capturePages } from './capture.js';
import { createContext } from './context.js';
import { captureConsole, captureErrors, captureNetwork, capturePerformance, captureReports, errorEvent } from './diagnose.js';
import { createSender } from './send.js';
import { createStore } from './store.js';
import { clip, PREFIX, shared, toJson, uuid } from './util.js';

const VERSION = '0.2.0';
const INSTANCE = Symbol.for('space-station');
const RECORD_MAX = 200 * 1024; // the server takes 256 KB
const CAPTURES = ['session', 'pages', 'clicks', 'forms', 'clipboard', 'media', 'errors', 'console', 'reports', 'vitals', 'performance', 'network', 'connection'];

/** On a server there is nothing to observe: every call is accepted and does nothing. */
const nowhere = {
  track() {}, page() {}, identify() {}, reset() {}, setContext() {}, captureError() {},
  optOut: async () => {}, optIn() {}, isEnabled: () => false, setEnabled: () => false,
  flush: async () => ({ sent: 0, queued: 0 }), destroy: async () => {},
};

/** Starts recording and returns the client. One per page: calling it again returns the same one. */
export function createSpaceStationWeb(options = {}) {
  if (typeof window === 'undefined' || typeof document === 'undefined') return nowhere;
  if (window[INSTANCE]) return window[INSTANCE];
  try {
    return (window[INSTANCE] = createClient(options));
  } catch (error) {
    try { options.onError?.({ code: 'unavailable', reason: String(error) }); } catch { /* theirs */ }
    return nowhere;
  }
}
export default createSpaceStationWeb;

function createClient(options) {
  const {
    endpoint = '/api/space-station', analyticsTable = 'analytics', eventsTable = 'events',
    flushMs = 5000, sampleRate = 1, maxEvents = 20_000, maxBytes = 20 * 1024 * 1024,
    respectPrivacySignals = true, capture = {}, beforeSend,
  } = options;
  const transport = options.fetch ?? window.fetch.bind(window);
  const wants = Object.fromEntries(CAPTURES.map((name) => [name, capture !== false && capture[name] !== false]));
  const quiet = respectPrivacySignals && (navigator.globalPrivacyControl === true || (navigator.doNotTrack ?? window.doNotTrack) === '1');

  const context = createContext(options, quiet, VERSION);
  let on = false;
  let sender;
  let pages;
  let crumbs = [];
  let undo = [];

  const tell = (problem) => { try { options.onError?.(problem); } catch { /* theirs */ } };
  /** Our mistakes stay ours: a guarded function never throws into the page. */
  const guard = (fn) => (...args) => {
    try { return fn(...args); } catch (error) { tell({ code: 'internal', reason: `${error?.message}` }); return undefined; }
  };

  const store = createStore({
    maxEvents,
    maxBytes,
    onLoss(reason, count) {
      tell({ code: reason, reason: 'events were given up', count });
      emit('events_lost', { reason, count }, { explicit: true });
    },
  });
  /** Whole sessions are in the sample or out of it, in every tab alike. */
  const sampled = () => sampleRate >= 1 || parseInt(context.get('session')?.id.slice(-8), 16) / 2 ** 32 < sampleRate;

  /** Every event passes here: it becomes a row in the store, in the words it will be sent in. */
  const emit = guard((type, data, { explicit = false, at = Date.now(), table = analyticsTable } = {}) => {
    if (!on || !table || (!explicit && (quiet || !sampled()))) return;
    let said = { event: type, data };
    if (beforeSend) said = beforeSend(said);
    if (!said) return;
    if (quiet && context.page?.url !== context.locate().url) context.setPage();
    let record = toJson({ event: said.event, data: said.data });
    if (record.length * 3 > RECORD_MAX && new TextEncoder().encode(record).length > RECORD_MAX) {
      tell({ code: 'size_exceeded', reason: `${type} is ${record.length} characters`, count: 1 });
      record = toJson({ event: said.event, data: { too_large: true, characters: record.length, start: record.slice(0, 2000) } });
    }
    const id = uuid(at);
    const metadata = { record_id: id, event_ts_ms: Math.round(at) };
    const { tab } = context;
    if (tab) metadata.seq = tab.next(table);
    const about = context.json();
    crumbs.push({ at, type, what: clip(data?.text ?? data?.url ?? data?.path ?? data?.message ?? data?.selector ?? (type === 'page_view' ? context.page.path : undefined), 60), status: data?.status });
    if (crumbs.length > 20) crumbs.shift();
    store.add({ key: `${explicit ? 'a' : 'b'}${id}:${record.length + about.length + 200}`, at, table, metadata, record, context: about });
    sender.wake();
  });

  // Work that waits a moment, for a title, a late answer or repetitions. A page that hides or
  // closes gets it done at once.
  const waiting = new Map();
  function defer(fn, delay) {
    const run = () => {
      clearTimeout(waiting.get(run));
      if (waiting.delete(run)) guard(fn)();
    };
    waiting.set(run, setTimeout(run, delay));
  }
  const settle = () => [...waiting.keys()].forEach((run) => run());

  /** Repetitions of one thing become few events: the first at once, then a sum per window, and the
   *  windows grow. `sum(count)` stays exact. */
  const bursts = new Map();
  function burst(type, name, data, explicit) {
    let key = `${type}:${name}`;
    if (!bursts.has(key) && bursts.size >= 100) key = `${type}:others`;
    const known = bursts.get(key);
    if (known) {
      known.count += 1;
      known.total += data.duration_ms ?? 0;
      known.max = Math.max(known.max, data.duration_ms ?? 0);
      known.data = data;
      return;
    }
    const state = { count: 0, total: 0, max: 0 };
    const windowOf = (delay) => defer(() => {
      if (!state.count) { bursts.delete(key); return; }
      const { count, total, max, data: latest } = state;
      emit(type, { ...latest, count, ...(latest.duration_ms !== undefined && { duration_ms: Math.round(total / count), max_ms: max }) }, { explicit });
      Object.assign(state, { count: 0, total: 0, max: 0 });
      windowOf(Math.min(delay * 3, 300e3));
    }, delay);
    bursts.set(key, state);
    emit(type, { ...data, count: 1 }, { explicit });
    windowOf(5000);
  }

  const listen = (target, type, fn, capturing = false) => {
    const handler = guard(fn);
    const how = { capture: capturing, passive: true };
    target.addEventListener(type, handler, how);
    undo.push(() => target.removeEventListener(type, handler, how));
  };

  /** Wraps a function of the page through a Proxy, which keeps its name, statics and `instanceof`.
   *  If somebody wrapped it again after us, undoing leaves ours in place as a plain passage. */
  function patch(owner, name, traps) {
    const original = owner[name];
    if (typeof original !== 'function') return;
    const own = Object.hasOwn(owner, name);
    let live = true;
    const through = Object.entries(traps).map(([kind, trap]) => [kind, (...args) => (live ? trap : Reflect[kind])(...args)]);
    const ours = new Proxy(original, Object.fromEntries(through));
    owner[name] = ours;
    undo.push(() => {
      live = false;
      if (owner[name] !== ours) return;
      if (own) owner[name] = original; else delete owner[name];
    });
  }

  function start() {
    if (on || shared.get('off')) return;
    on = true;
    sender = createSender({ store, endpoint, flushMs, fetch: transport, onRefused: tell });
    sender.wake(1500); // what an earlier page left behind
    if (quiet) {
      context.setPage();
      watchHiding();
    } else if (document.prerendering) {
      context.setPage();
      listen(document, 'prerenderingchange', () => { if (!pages) observe('prerender'); });
      undo.push(() => { pages = undefined; });
    } else observe();
  }

  function observe(kind) {
    const crash = context.openTab();
    const [entry] = performance.getEntriesByType('navigation');
    let moves = 0;
    const client = {
      context, emit, burst, defer, settle, guard, patch, undo, on: listen,
      endpoint: new URL(endpoint, document.baseURI).href,
      breadcrumbs: () => crumbs.map(({ at, ...crumb }) => ({ ago_ms: Date.now() - at, ...crumb })),
      later(type, data, delay) { const at = Date.now(); defer(() => emit(type, data, { at }), delay); },
      /** Counts signs that the page answered a click. */
      moved: () => { moves += 1; },
      moves: () => moves,
      hiding: new Set(), // when the page is hidden
      leaving: new Set(), // when a page view ends
      arrival: { kind: kind ?? ({ reload: 'reload', back_forward: 'back_forward' }[entry?.type] ?? 'load'), discarded: document.wasDiscarded || undefined },
    };
    watchHiding(client); // first, to have woken when the others hear of a page's return
    pages = capturePages(client, wants);
    context.tab.save(true, document.visibilityState === 'visible' && Date.now());
    if (crash && entry?.type === 'reload' && wants.errors) emit('page_crash', { path: crash.path, visible_since_ms: Date.now() - crash.seen });
    if (wants.clicks) captureClicks(client);
    if (wants.forms) captureForms(client);
    if (wants.clipboard) captureClipboard(client);
    if (wants.media) captureMedia(client);
    if (wants.errors) captureErrors(client);
    if (wants.reports) captureReports(client);
    if (wants.console) captureConsole(client);
    if (wants.network) captureNetwork(client);
    if (wants.vitals || wants.performance) capturePerformance(client, wants);
    let offlineAt;
    listen(window, 'offline', () => {
      offlineAt = performance.now();
      context.network();
      if (wants.connection) emit('offline');
    });
    listen(window, 'online', () => {
      context.network();
      if (wants.connection) emit('online', { offline_ms: offlineAt && Math.round(performance.now() - offlineAt) });
    });
    if (navigator.connection?.addEventListener) listen(navigator.connection, 'change', context.network);
    let resizing;
    listen(window, 'resize', () => { resizing ??= setTimeout(() => { resizing = undefined; context.view(); }, 300); });
  }

  /** Hiding is often the last a page hears, on phones above all: finish, write down, and send. */
  function watchHiding(client) {
    let closed = false;
    const hide = (reason) => {
      closed = reason === 'unload';
      if (client) {
        client.moved();
        pages.leave(reason);
        client.hiding.forEach((fn) => fn());
        if (closed) client.leaving.forEach((fn) => fn());
        settle();
        context.tab.save(!closed, false);
      }
      sender.leave(closed);
    };
    listen(document, 'visibilitychange', () => {
      if (closed) sender.leave(true); // a page that navigates is closed first and hidden second
      else if (document.visibilityState === 'hidden') hide('hidden');
      else if (client) { context.tab.save(true, Date.now()); pages.back(); }
    });
    listen(window, 'pagehide', () => hide('unload'));
    listen(window, 'pageshow', ({ persisted }) => {
      closed = false;
      store.wake();
      if (!client || !persisted) return;
      context.openTab(true); // pages in between went on counting, and this one may not see how far
      context.tab.save(true, Date.now());
    });
    listen(window, 'online', () => sender.online());
  }

  /** Takes every hook out of the page. The sender may still have something to finish. */
  function stop() {
    if (!on) return;
    settle();
    on = false;
    pages = undefined;
    undo.splice(0).reverse().forEach((fn) => guard(fn)());
    waiting.forEach((timer) => clearTimeout(timer));
    waiting.clear();
    bursts.clear();
  }

  async function erase() {
    stop();
    sender?.stop();
    crumbs = [];
    for (const area of [() => localStorage, () => sessionStorage]) {
      try { for (const name of Object.keys(area())) if (name.startsWith(PREFIX) && name !== `${PREFIX}off`) area().removeItem(name); } catch { /* blocked */ }
    }
    await store.clear();
  }

  // Opting out counts for every tab of the site, at once.
  const onStorage = guard(({ key }) => {
    if (key !== `${PREFIX}off`) return;
    if (shared.get('off')) erase(); else if (options.enabled !== false) start();
  });
  window.addEventListener('storage', onStorage);

  const client = {
    track: guard((name, data) => emit(String(name), data, { explicit: true, table: eventsTable })),
    captureError: guard((error, data) => {
      if (!on || quiet) return;
      const event = errorEvent(error, 'handled', () => crumbs.map(({ at, ...crumb }) => ({ ago_ms: Date.now() - at, ...crumb })), { data });
      burst('error', `handled${event.name}${event.message}`, event, true);
    }),
    page: guard((name, data) => pages?.view('manual', name, data)),
    identify: guard((id, traits) => {
      if (quiet || !on || id === undefined || id === null) return;
      const known = context.get('user');
      const user = { id: String(id), traits: { ...(known?.id === String(id) && known.traits), ...traits } };
      if (toJson(user) === toJson(known)) return;
      shared.set('user', user);
      context.set('user', user);
      emit('identify', user, { explicit: true });
    }),
    /** After a sign-out: whoever comes next is somebody else. */
    reset: guard(() => {
      if (quiet || !on) return;
      settle();
      shared.set('user');
      context.set('user');
      context.set('custom');
      const id = uuid();
      shared.set('anonymous', id);
      pages?.session(true);
      context.set('anonymous_id', id);
    }),
    /** Fields for the context of every later event, under `custom`. `null` removes one. */
    setContext: guard((values) => {
      const custom = { ...context.get('custom'), ...values };
      for (const key in custom) if (custom[key] === null || custom[key] === undefined) delete custom[key];
      context.set('custom', custom);
    }),
    isEnabled: () => on,
    /** Pauses or resumes recording on this page. Nothing already recorded is deleted. */
    setEnabled(value) {
      if (value === false) { stop(); sender?.stop(); } else guard(start)();
      return on;
    },
    /** Remembers the refusal on this device and erases everything stored, unsent events included. */
    async optOut() { shared.set('off', 1); await erase(); },
    optIn() { shared.set('off'); guard(start)(); },
    /** Sends everything now. Resolves with `{sent, queued}` and never rejects. */
    async flush() {
      if (!on) return { sent: 0, queued: 0 };
      settle();
      return sender.flush().catch(() => ({ sent: 0, queued: 0 }));
    },
    /** Sends what it can, then takes every hook out of the page. Unsent events stay stored. */
    async destroy() {
      stop();
      window.removeEventListener('storage', onStorage);
      if (window[INSTANCE] === client) delete window[INSTANCE];
      await sender?.flush().catch(() => {});
      sender?.stop();
    },
  };
  if (options.enabled !== false) start();
  return client;
}
