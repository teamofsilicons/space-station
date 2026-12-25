// What people do: page views and leaves, clicks, forms, clipboard, media. Facts and descriptions
// only: nothing here reads a value, a key or the clipboard.

import { ACTIONABLE, clip, cleanUrl, describe, isField, isSecret, within } from './util.js';

const DOWNLOAD = /\.(zip|gz|tgz|dmg|pkg|exe|msi|apk|deb|rpm|pdf|docx?|xlsx?|pptx?|csv|txt|mp3|mp4|mov|epub)$/i;
const ENGAGED_MS = 5000; // one sign of life counts for at most this much time

/** Page views, how each was spent, and the session around them. Always on, because the context needs
 *  the page and the session; `wants` decides which events come out of it. */
export function capturePages(client, wants) {
  const { context, emit, later, defer, on } = client;
  let stats;
  let left = true;
  let hiddenAt;
  let key;
  let last = 0;

  function begin() {
    stats = { started: performance.now(), engaged: 0, scroll: 0, counts: {} };
    left = false;
  }

  /** One row each time a page is left or hidden. Its numbers count from the previous such row, so
   *  that `sum()` over them is right however often somebody looks away. */
  function leave(reason) {
    if (left) return;
    left = true;
    context.extend();
    if (!wants.pages) return;
    emit('page_leave', {
      reason,
      visible_ms: Math.round(performance.now() - stats.started),
      engaged_ms: Math.round(stats.engaged),
      scroll_pct: stats.scroll || undefined,
      ...stats.counts,
      heap_mb: performance.memory && Math.round(performance.memory.usedJSHeapSize / 1e6),
      ...client.sincePageBegan?.(),
    });
  }

  /** Continues the session, or starts the next one and says how the last one went. */
  function session(fresh) {
    const began = context.touch(Date.now(), fresh, (ended) => {
      leave('idle');
      if (!wants.session) return;
      emit('session_end', { duration_ms: ended.last - ended.started_ms, pages: ended.pages, landing: clip(ended.landing, 200), exit: clip(ended.exit, 200) }, { at: ended.last });
    });
    if (began && wants.session) {
      const device = {};
      (window.requestIdleCallback ?? setTimeout)(client.guard(() => context.survey(device))); // it waits for the answers below
      later('session_start', device, 1000);
    }
    return began;
  }

  function view(kind, name, data) {
    hiddenAt = undefined;
    client.moved();
    client.settle(); // whatever still waits belongs to the page before
    leave('navigate');
    client.leaving.forEach((done) => done());
    const from = context.page?.path;
    key = context.locate().url;
    context.setPage(name);
    session();
    context.countPage();
    begin();
    // Frameworks set the title a moment after the URL.
    if (wants.pages || kind === 'manual') later('page_view', { kind, from, ...data }, 100);
  }

  /** A sign of life: a key, a pointer, a scroll. */
  function active(what) {
    const now = performance.now();
    stats.engaged += Math.min(now - Math.max(last, stats.started), ENGAGED_MS);
    if (what) stats.counts[what] = (stats.counts[what] ?? 0) + 1;
    last = now;
    if (session()) view('resume'); // back after half an hour: a new session, looking at this page
  }

  const navigated = (kind) => { if (context.locate().url !== key) view(kind); };

  view('load', undefined, client.arrival);

  on(document, 'pointerdown', () => active());
  on(document, 'keydown', ({ target }) => active(isSecret(target) ? undefined : 'keys'));
  on(document, 'click', () => active('clicks'));
  let scrolling;
  on(document, 'scroll', ({ target }) => {
    client.moved();
    scrolling ??= setTimeout(client.guard(() => {
      scrolling = undefined;
      const el = target === document ? document.scrollingElement : target;
      if (!el || el.clientHeight < innerHeight / 2) return; // a small box inside the page
      active();
      stats.scroll = Math.max(stats.scroll, Math.min(100, Math.round((100 * (el.scrollTop + el.clientHeight)) / el.scrollHeight)));
    }), 250);
  }, true);

  // Single-page navigation. The Navigation API tells without touching the page's own objects.
  if (window.navigation?.addEventListener) {
    on(navigation, 'currententrychange', ({ navigationType }) => navigated(navigationType ?? 'push'));
  } else {
    for (const [name, kind] of [['pushState', 'push'], ['replaceState', 'replace']]) {
      client.patch(history, name, {
        apply(original, self, args) {
          Reflect.apply(original, self, args);
          client.guard(navigated)(kind);
        },
      });
    }
    on(window, 'popstate', () => navigated('traverse'));
    on(window, 'hashchange', () => navigated('traverse'));
  }
  on(window, 'pageshow', ({ persisted }) => { if (persisted) view('bfcache'); });

  // Another window in front of a page that stays visible.
  let blurredAt;
  on(window, 'blur', () => { client.moved(); blurredAt = performance.now(); });
  on(window, 'focus', () => {
    if (blurredAt && !left && wants.pages) emit('window_focus', { away_ms: Math.round(performance.now() - blurredAt) });
    blurredAt = undefined;
  });

  return {
    view,
    session,
    leave(reason) {
      hiddenAt ??= performance.now();
      leave(reason);
    },
    back() {
      const away = Math.round(performance.now() - hiddenAt);
      // A page restored from the back/forward cache begins a view of its own instead.
      defer(() => {
        if (!hiddenAt || !left) return;
        hiddenAt = blurredAt = undefined;
        begin();
        if (wants.pages) emit('page_return', { away_ms: away });
      }, 50);
    },
  };
}

/** Clicks and what they say about the page: nothing answered, or answered too slowly. */
export function captureClicks({ emit, on, defer, moves }) {
  let run = { count: 0 };
  const clicked = (event) => {
    if (!event.isTrusted || (event.type === 'auxclick' && event.button !== 1)) return;
    const target = event.composedPath()[0];
    const element = target.closest?.(ACTIONABLE) ?? target;
    if (isSecret(target)) return;
    const about = describe(element);
    if (!about) return;
    const spot = { x: Math.round(event.pageX), y: Math.round(event.pageY) };
    emit('click', { ...about, ...spot });

    const link = target.closest?.('a[href]');
    if (link && /^https?:$/.test(link.protocol)) {
      if (link.hasAttribute('download') || DOWNLOAD.test(link.pathname)) emit('download', { href: about.href ?? cleanUrl(link.href), text: about.text, file: clip(link.pathname.split('/').pop()) });
      else if (link.host !== location.host) emit('outbound_link', { href: about.href ?? cleanUrl(link.href), host: link.host, text: about.text });
    }

    // Three quick clicks on one spot.
    if (event.timeStamp - run.at > 1000 || Math.hypot(event.clientX - run.x, event.clientY - run.y) > 30) run = { count: 0 };
    Object.assign(run, { at: event.timeStamp, x: event.clientX, y: event.clientY, count: run.count + 1 });
    const { count } = run;
    if (count === 3) {
      const rage = run;
      defer(() => emit('rage_click', { ...about, ...spot, clicks: rage.count }), 1500);
    }

    // Something that looks clickable, and then nothing at all happens.
    if (count > 1 || !element.matches(ACTIONABLE) || isField(target) || element.matches('label') || link?.target || link?.hasAttribute('download')) return;
    const before = moves();
    let changed = false;
    const watch = new MutationObserver(() => { changed = true; watch.disconnect(); });
    watch.observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
    defer(() => {
      watch.disconnect();
      if (!changed && moves() === before) emit('dead_click', { ...about, ...spot });
    }, 1500);
  };
  on(document, 'click', clicked, true);
  on(document, 'auxclick', clicked, true);
}

/** Which forms people start, finish and give up on, and at which field. Names and types, never values. */
export function captureForms({ emit, on, leaving }) {
  const open = new Map();
  const nameOf = (field) => clip(field.name || field.id || field.type, 80);
  const about = (form) => {
    const { id, name, selector, marks } = describe(form);
    return { form: name ?? id ?? selector, action: form.getAttribute('action') ? cleanUrl(form.action) : undefined, marks };
  };
  const watch = (field) => {
    const { form } = field;
    if (!form || !isField(field) || isSecret(field) || within(field, '[data-ss-ignore]')) return undefined;
    if (!open.has(form)) {
      open.set(form, { at: performance.now(), fields: new Set(), invalid: new Set() });
      emit('form_start', { ...about(form), field: nameOf(field) });
    }
    return open.get(form);
  };
  const finish = (type, form) => {
    const state = open.get(form);
    if (!open.delete(form) && type === 'form_abandon') return;
    emit(type, {
      ...about(form),
      fields: state && [...state.fields],
      last_field: state?.last,
      invalid: state?.invalid.size ? [...state.invalid] : undefined,
      duration_ms: state && Math.round(performance.now() - state.at),
    });
  };
  on(document, 'input', ({ target }) => { watch(target); }, true);
  on(document, 'change', ({ target }) => {
    if (!isField(target) || isSecret(target) || within(target, '[data-ss-ignore]')) return;
    const state = watch(target);
    if (state) state.fields.add(state.last = nameOf(target));
    emit('field_change', { field: nameOf(target), type: target.type, form: target.form ? about(target.form).form : undefined });
  }, true);
  on(document, 'invalid', ({ target }) => { if (!isSecret(target)) watch(target)?.invalid.add(nameOf(target)); }, true);
  on(document, 'submit', ({ target }) => { if (!within(target, '[data-ss-ignore]')) finish('form_submit', target); }, true);
  leaving.add(() => { for (const form of [...open.keys()]) finish('form_abandon', form); });
}

export function captureClipboard({ emit, on }) {
  for (const type of ['copy', 'cut', 'paste']) {
    on(document, type, ({ target }) => {
      const about = describe(target.nodeType === 1 ? target : target.parentElement ?? document.body);
      if (about) emit(type, { tag: about.tag, name: about.name, id: about.id, selector: about.selector });
    }, true);
  }
  on(window, 'beforeprint', () => emit('print'));
  on(document, 'fullscreenchange', () => emit('fullscreen', { on: !!document.fullscreenElement, ...(document.fullscreenElement && { tag: document.fullscreenElement.tagName.toLowerCase() }) }));
}

export function captureMedia({ emit, on }) {
  const quarters = new WeakMap();
  const report = (type) => ({ target: el }) => {
    if (!(el instanceof HTMLMediaElement) || within(el, '[data-ss-ignore]')) return;
    const at = el.duration ? Math.floor((4 * el.currentTime) / el.duration) : 0;
    if (type === 'media_progress') {
      if (!(at > (quarters.get(el) ?? 0)) || at > 3) return;
      quarters.set(el, at);
    }
    if (type === 'media_pause' && el.ended) return;
    const { selector, id, marks } = describe(el);
    emit(type, {
      tag: el.tagName.toLowerCase(), id, marks, selector, src: cleanUrl(el.currentSrc),
      position_s: Math.round(el.currentTime), duration_s: Number.isFinite(el.duration) ? Math.round(el.duration) : undefined,
      percent: type === 'media_progress' ? at * 25 : undefined, muted: el.muted, autoplay: el.autoplay || undefined, error: el.error?.code,
    });
  };
  for (const [event, type] of [['play', 'media_play'], ['pause', 'media_pause'], ['ended', 'media_end'], ['timeupdate', 'media_progress'], ['error', 'media_error']]) on(document, event, report(type), true);
}
