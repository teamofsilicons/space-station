// Who, where and on what: the context sent once per batch with everything people filter by, and
// the fuller picture of the device that goes out once per session.

import { clip, cleanUrl, PREFIX, routeOf, shared, toJson, uuid } from './util.js';

const IDLE_MS = 30 * 60e3;
const CLICK_IDS = ['gclid', 'gbraid', 'wbraid', 'dclid', 'fbclid', 'msclkid', 'ttclid', 'twclid', 'li_fat_id', 'yclid', 'rdt_cid', 'ScCid', 'epik', 'igshid'];
const media = (query) => matchMedia(`(${query})`).matches;
const firstOf = (feature, values) => values.find((value) => media(`${feature}: ${value}`));

/** The campaign in a landing URL: utm parameters and ad click ids. */
export function readCampaign(search) {
  const params = new URLSearchParams(search);
  const found = {};
  for (const name of ['source', 'medium', 'campaign', 'term', 'content']) {
    const value = clip(params.get(`utm_${name}`));
    if (value) found[name === 'campaign' ? 'name' : name] = value;
  }
  for (const name of CLICK_IDS) if (params.get(name)) found[name] = params.get(name).slice(0, 200);
  return Object.keys(found).length ? found : undefined;
}

/** The site that led here, when it was another one. */
function visitedFrom() {
  try { return new URL(document.referrer).host.replace(location.host, '') || undefined; } catch { return undefined; }
}

export function createContext(options, quiet, version) {
  const link = navigator.connection;
  const privacy = { gpc: navigator.globalPrivacyControl || undefined, dnt: (navigator.doNotTrack ?? window.doNotTrack) === '1' || undefined };
  const keep = (key) => /^utm_/.test(key) || !!options.allowQuery?.includes(key);
  const context = {
    source: 'web',
    sdk: { name: '@teamofsilicons/space-station-web', version },
    app: typeof options.app === 'string' ? { name: options.app } : options.app,
    agent: { ua: navigator.userAgent, touch_points: navigator.maxTouchPoints, brave: navigator.brave && true }, // the server reads browser, OS and device from it
    privacy: privacy.gpc || privacy.dnt ? privacy : undefined,
    sample_rate: options.sampleRate < 1 ? options.sampleRate : undefined,
  };
  let session;
  let checked = 0;
  let json;
  let title;
  let tab;

  const refresh = () => { json = undefined; };
  const locate = () => {
    const url = cleanUrl(location.href, keep);
    const hash = options.hashRoutes && /^#!?\//.test(location.hash) ? clip(location.hash.split('?')[0], 200) : '';
    return { url: url && url + hash, path: clip(location.pathname, 300) + hash, route: routeOf(location.pathname + hash) };
  };

  function setPage(name) {
    const from = context.page;
    context.page = {
      id: quiet ? undefined : uuid(),
      name: clip(name),
      ...locate(),
      title: undefined,
      referrer: from?.url ?? cleanUrl(document.referrer, keep),
      canonical: cleanUrl(document.querySelector('link[rel=canonical]')?.href, keep),
    };
    if (context.page.canonical === context.page.url) context.page.canonical = undefined;
    refresh();
  }

  function view() {
    context.viewport = { width: innerWidth, height: innerHeight };
    refresh();
  }
  function network() {
    context.net = {
      type: link?.type, effective: link?.effectiveType, downlink: link?.downlink, rtt: link?.rtt,
      save_data: link?.saveData || undefined, online: navigator.onLine,
    };
    refresh();
  }

  /** The id of this tab and its place in the numbering of events. sessionStorage says whether its page
   *  is still open, so a duplicated tab, which copies that storage, gets an id of its own. */
  function openTab(fresh) {
    const name = `${PREFIX}tab`;
    let saved;
    try { saved = JSON.parse(sessionStorage.getItem(name)); } catch { /* blocked */ }
    const goesOn = saved && !saved.open && !fresh;
    tab = { id: goesOn ? saved.id : uuid(), seq: goesOn ? saved.seq : {} };
    tab.save = (open, seen) => {
      tab.closed = !open;
      try { sessionStorage.setItem(name, JSON.stringify({ id: tab.id, seq: tab.seq, open, seen, path: context.page?.path })); } catch { /* blocked */ }
    };
    /** The number of the next event for a table. The app's own closing handlers may run after ours. */
    tab.next = (table) => {
      tab.seq[table] = (tab.seq[table] ?? 0) + 1;
      if (tab.closed) tab.save(false);
      return tab.seq[table];
    };
    context.tab_id = tab.id;
    refresh();
    // Still marked as open and visible, and yet reloaded: the page before this one died.
    return saved?.open && saved.seen ? { path: saved.path, seen: saved.seen } : undefined;
  }

  /** Keeps the session going, or starts the next one after 30 idle minutes. `onEnd` runs while the
   *  context is still that of the session that ended. Returns whether a session began. */
  function touch(now, fresh, onEnd) {
    if (quiet || (!fresh && now - checked < 1000 && now >= checked)) return false;
    checked = now;
    const saved = shared.get('session');
    const idle = now - saved?.last;
    const alive = !!saved && !fresh && Math.abs(idle) < IDLE_MS;
    const show = (it) => {
      if (context.session?.id === it.id) return;
      context.session = { id: it.id, started_ms: it.started_ms, number: it.number, landing: clip(it.landing, 200), referrer: it.referrer };
      context.timezone = it.timezone;
      refresh();
    };
    if (saved && !alive) { show(saved); onEnd(saved); }
    session = alive ? saved : { id: uuid(), started_ms: now, number: (saved?.number ?? 0) + 1, landing: location.pathname, referrer: visitedFrom(), pages: 0, timezone: Intl.DateTimeFormat().resolvedOptions().timeZone }; // slow to ask, so once
    session.last = now;
    shared.set('session', session);
    show(session);
    return !alive;
  }

  if (!quiet) {
    Object.assign(context, {
      anonymous_id: shared.get('anonymous') ?? uuid(),
      user: shared.get('user'),
      browser: { language: navigator.language },
      device: { cores: navigator.hardwareConcurrency, memory_gb: navigator.deviceMemory, touch: navigator.maxTouchPoints > 0 },
      screen: { width: screen.width, height: screen.height, ratio: devicePixelRatio },
      display: {
        color_scheme: firstOf('prefers-color-scheme', ['dark', 'light']),
        reduced_motion: media('prefers-reduced-motion: reduce') || undefined,
        mode: navigator.standalone ? 'standalone' : firstOf('display-mode', ['fullscreen', 'standalone', 'minimal-ui', 'browser']),
      },
      automation: navigator.webdriver || undefined,
    });
    shared.set('anonymous', context.anonymous_id);
    const campaign = readCampaign(location.search);
    if (campaign) {
      const { first, ...before } = shared.get('campaign') ?? {};
      shared.set('campaign', { ...campaign, at: Date.now(), first: first ?? (before.at ? before : undefined) });
    }
    context.campaign = shared.get('campaign');
    view();
    network();
    navigator.userAgentData?.getHighEntropyValues(['architecture', 'bitness', 'model', 'platformVersion', 'fullVersionList']).then((hints) => {
      Object.assign(context.agent, hints, { brands: undefined, mobile: undefined, platform: undefined });
      refresh();
    }).catch(() => {});
  }

  return {
    setPage,
    locate,
    view,
    network,
    openTab,
    touch,
    get tab() { return tab; },
    get page() { return context.page; },
    /** Looking at a page counts as the session, up to the idle limit. */
    extend() {
      if (!session || Date.now() - session.last > IDLE_MS) return;
      session.last = Date.now();
      shared.set('session', session);
    },
    /** Totals for the session's end; the tabs of a site share them. */
    countPage() {
      session.pages += 1;
      session.exit = location.pathname;
      shared.set('session', session);
    },
    set(name, value) { context[name] = value; refresh(); },
    get: (name) => context[name],
    /** The context as JSON, rebuilt only when something in it changed. */
    json() {
      if (document.title !== title) { title = document.title; refresh(); }
      if (json) return json;
      if (context.page) context.page.title = clip(title, 150);
      json = toJson(context);
      if (json.length > 12_000) { // the server takes 16 KB
        json = toJson({ ...context, custom: undefined, user: context.user && { id: context.user.id }, truncated: true });
      }
      return json;
    },
    /** Fills `into` with the whole device: slow answers arrive later, so send it a moment after. */
    survey(into) {
      const n = navigator;
      Object.assign(into, {
        user_agent: n.userAgent,
        languages: n.languages,
        cookies: n.cookieEnabled,
        pdf_viewer: n.pdfViewerEnabled,
        touch_points: n.maxTouchPoints,
        pointer: firstOf('pointer', ['fine', 'coarse', 'none']),
        hover: media('hover: hover'),
        utc_offset_min: -new Date().getTimezoneOffset(),
        screen: { available_width: screen.availWidth, available_height: screen.availHeight, color_depth: screen.colorDepth, orientation: screen.orientation?.type, extended: screen.isExtended },
        display: {
          contrast: firstOf('prefers-contrast', ['more', 'less', 'custom']),
          gamut: firstOf('color-gamut', ['rec2020', 'p3', 'srgb']),
          hdr: media('dynamic-range: high'),
          forced_colors: media('forced-colors: active'),
          reduced_transparency: media('prefers-reduced-transparency: reduce'),
        },
        features: { webgpu: 'gpu' in n, service_worker: !!n.serviceWorker?.controller, notifications: window.Notification?.permission },
      });
      const later = (promise, use) => Promise.resolve(promise).then((value) => value && use(value)).catch(() => {});
      later(n.storage?.estimate?.(), ({ quota, usage }) => { into.storage = { ...into.storage, quota_mb: Math.round(quota / 1e6), usage_mb: Math.round(usage / 1e6) }; });
      later(n.storage?.persisted?.().then((persisted) => ({ persisted })), (value) => { into.storage = { ...into.storage, ...value }; });
      later(n.getBattery?.(), ({ level, charging }) => { into.battery = { level, charging }; });
      later(n.gpu?.requestAdapter({ powerPreference: 'low-power' }), ({ info }) => { into.gpu = { vendor: info?.vendor, architecture: info?.architecture }; });
    },
  };
}
