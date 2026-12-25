// How the page is doing: errors with their story, web vitals, loading, slow frames, and the
// requests it makes. Facts about requests only: never a body, a header or a query string.

import { clip, cleanUrl, isSecret, mask, routeOf, selectorOf, within } from './util.js';

const cleanStack = (stack, max = 8000) => stack && mask(String(stack).slice(0, max).replace(/\?[^\s:)]*/g, ''));
const ms = (value) => (value > 0 ? Math.round(value) : undefined);

function describeError(error) {
  if (!(error instanceof Error) && typeof error?.message !== 'string') return { name: typeof error, message: clip(typeof error === 'object' ? 'a value that is not an Error' : error, 1000) };
  const causes = [];
  for (let cause = error.cause; cause && causes.length < 3; cause = cause.cause) causes.push({ name: cause.name, message: clip(cause.message ?? cause, 500), stack: cleanStack(cause.stack, 2000) });
  return { name: error.name, message: clip(error.message, 1000), stack: cleanStack(error.stack), cause: causes.length ? causes : undefined };
}

/** The `error` event of anything thrown. The breadcrumbs say what led up to it. */
export function errorEvent(error, kind, breadcrumbs, more) {
  return { kind, ...describeError(error), ...more, breadcrumbs: breadcrumbs() };
}
const errorKey = ({ kind, name, message, stack }) => `${kind}${name}${message?.replace(/\d+/g, '#')}${stack?.split('\n')[1]}`;

export function captureErrors({ burst, on, breadcrumbs }) {
  const report = (error, kind, more) => {
    const event = errorEvent(error, kind, breadcrumbs, more);
    burst('error', errorKey(event), event);
  };
  on(window, 'error', (event) => {
    const { target, error, message, filename, lineno, colno } = event;
    if (target && target !== window) {
      const url = cleanUrl(target.currentSrc || target.src || target.href);
      if (url && !within(target, '[data-ss-ignore]')) burst('resource_error', url, { tag: target.tagName.toLowerCase(), url, selector: selectorOf(target) });
    } else {
      report(error ?? { name: 'Error', message }, 'uncaught', { source: cleanUrl(filename), line: lineno || undefined, column: colno || undefined });
    }
  }, true);
  on(window, 'unhandledrejection', ({ reason }) => report(reason, 'unhandled_rejection'));
}

export function captureReports({ burst, on, undo, guard }) {
  on(document, 'securitypolicyviolation', ({ effectiveDirective, blockedURI, disposition, sourceFile, lineNumber }) => {
    const blocked = cleanUrl(blockedURI) ?? blockedURI;
    burst('csp_violation', effectiveDirective + blocked, { directive: effectiveDirective, blocked, disposition, source: cleanUrl(sourceFile), line: lineNumber });
  });
  if (!window.ReportingObserver) return;
  const observer = new ReportingObserver(guard((reports) => {
    for (const { type, body } of reports) burst('browser_report', type + body.id, { kind: type, id: body.id, message: clip(body.message, 500), source: cleanUrl(body.sourceFile), line: body.lineNumber });
  }), { types: ['deprecation', 'intervention'], buffered: true });
  observer.observe();
  undo.push(() => observer.disconnect());
}

/** `console.error`: texts and error messages; objects are only counted as "[object]". */
export function captureConsole({ burst, patch, guard }) {
  let busy = false;
  const report = guard((args) => {
    const message = clip(args.map((arg) => (arg instanceof Error ? `${arg.name}: ${arg.message}` : typeof arg === 'object' ? '[object]' : String(arg))).join(' '), 500);
    burst('console_error', message?.replace(/\d+/g, '#'), { message, stack: cleanStack(args.find((arg) => arg instanceof Error)?.stack, 2000) });
  });
  patch(console, 'error', {
    apply(original, self, args) {
      if (!busy) { busy = true; report(args); busy = false; }
      return Reflect.apply(original, self, args);
    },
  });
}

/** Web vitals and slow frames. The vitals go out once per page load, when it is first hidden. */
export function capturePerformance(client, wants) {
  const { emit, burst, defer, on, undo, guard } = client;
  const observers = [];
  const observe = (type, use, options) => {
    if (!window.PerformanceObserver?.supportedEntryTypes?.includes(type)) return false;
    const each = guard((list) => list.forEach(use));
    const observer = new PerformanceObserver((list) => each(list.getEntries()));
    observer.observe({ type, buffered: true, ...options });
    observers.push(() => each(observer.takeRecords()));
    undo.push(() => observer.disconnect());
    return true;
  };

  const [entry] = performance.getEntriesByType('navigation');
  const start = entry?.activationStart ?? 0; // a prerendered page starts when it is shown
  const vitals = { ttfb_ms: entry && Math.round(Math.max(0, entry.responseStart - start)) };
  const hidden = document.visibilityState === 'hidden'; // paints wait for a page in the background
  const nameOf = (node) => (node?.nodeType === 1 && !isSecret(node) && !within(node, '[data-ss-ignore]') ? selectorOf(node) : undefined);

  if (wants.vitals) {
    observe('paint', ({ name, startTime }) => { if (!hidden && name === 'first-contentful-paint') vitals.fcp_ms = Math.round(Math.max(0, startTime - start)); });
    observe('largest-contentful-paint', ({ startTime, element, url, size }) => {
      if (hidden) return;
      const resource = url ? performance.getEntriesByName(url, 'resource')[0] : undefined;
      vitals.lcp_ms = Math.round(Math.max(0, startTime - start));
      vitals.lcp = { selector: nameOf(element), url: cleanUrl(url), size, load_start_ms: ms(resource?.startTime - start), load_end_ms: ms(resource?.responseEnd - start) };
    });
    let shift = 0;
    let shiftStart = 0;
    let shiftLast = 0;
    let worst = 0;
    vitals.cls = observe('layout-shift', ({ value, hadRecentInput, startTime, sources }) => {
      if (hadRecentInput) return;
      if (startTime - shiftLast > 1000 || startTime - shiftStart > 5000) { shift = 0; shiftStart = startTime; }
      shift += value;
      shiftLast = startTime;
      if (shift > vitals.cls) vitals.cls = Math.round(shift * 1e4) / 1e4;
      if (value > worst) { worst = value; vitals.cls_selector = nameOf(sources?.[0]?.node) ?? vitals.cls_selector; }
    }) ? 0 : undefined;
  }

  // The slowest interactions: INP is the worst, forgiving one in every fifty.
  const slow = [];
  let worstNow = 0;
  const interaction = ({ interactionId, duration, name, target, startTime, processingStart, processingEnd }) => {
    if (!interactionId) return;
    worstNow = Math.max(worstNow, duration);
    const known = slow.find(({ id }) => id === interactionId);
    if (known?.duration >= duration) return;
    if (known) slow.splice(slow.indexOf(known), 1);
    slow.push({ id: interactionId, duration, type: name, selector: nameOf(target), input_delay_ms: Math.round(processingStart - startTime), processing_ms: Math.round(processingEnd - processingStart), presentation_ms: Math.round(startTime + duration - processingEnd) });
    slow.sort((a, b) => b.duration - a.duration).splice(10);
  };
  observe('event', interaction, { durationThreshold: 40 });
  observe('first-input', interaction);

  const frames = { count: 0, blocked: 0, worst: 0 };
  const frame = ({ duration, blockingDuration = duration - 50, scripts }) => {
    frames.count += 1;
    frames.blocked += blockingDuration;
    frames.worst = Math.max(frames.worst, duration);
    if (duration < 500 || !wants.performance) return;
    const script = scripts?.reduce((a, b) => (b.duration > a.duration ? b : a), scripts[0]);
    burst('long_frame', `${script?.sourceURL}${script?.sourceFunctionName}`, {
      duration_ms: Math.round(duration), blocking_ms: Math.round(blockingDuration),
      script: cleanUrl(script?.sourceURL), function: script?.sourceFunctionName || undefined, invoker: clip(script?.invoker, 100),
    });
  };
  if (!observe('long-animation-frame', frame)) observe('longtask', frame);

  /** What page_leave says about performance since the previous one. */
  client.sincePageBegan = () => {
    observers.forEach((flush) => flush());
    const result = { worst_interaction_ms: ms(worstNow), long_frames: frames.count || undefined, blocked_ms: ms(frames.blocked), worst_frame_ms: ms(frames.worst) };
    worstNow = frames.count = frames.blocked = frames.worst = 0;
    return result;
  };

  let reported = !wants.vitals;
  client.hiding.add(() => {
    if (reported) return;
    reported = true;
    const { id, duration, ...details } = slow[Math.min(slow.length - 1, Math.floor((performance.interactionCount ?? 0) / 50))] ?? {};
    emit('web_vitals', { ...vitals, inp_ms: duration && Math.round(duration), inp: id && details, hidden_at_start: hidden || undefined });
  });

  if (wants.performance) {
    const loaded = () => defer(() => emit('page_load', summary(entry, start)), 2000);
    if (document.readyState === 'complete') loaded();
    else on(window, 'load', loaded);
  }
}

function summary(entry, start) {
  const types = {};
  const resources = performance.getEntriesByType('resource');
  for (const { initiatorType, transferSize = 0, decodedBodySize = 0, duration } of resources) {
    const type = (types[initiatorType] ??= { count: 0, bytes: 0, cached: 0, slowest_ms: 0 });
    type.count += 1;
    type.bytes += transferSize;
    if (!transferSize && decodedBodySize) type.cached += 1;
    type.slowest_ms = Math.max(type.slowest_ms, Math.round(duration));
  }
  const at = (name) => ms(entry?.[name] - start);
  return {
    type: entry?.type, protocol: entry?.nextHopProtocol || undefined, redirects: entry?.redirectCount || undefined, cached: entry ? !entry.transferSize && entry.decodedBodySize > 0 : undefined,
    dns_ms: ms(entry?.domainLookupEnd - entry?.domainLookupStart), connect_ms: ms(entry?.connectEnd - entry?.connectStart), tls_ms: entry?.secureConnectionStart ? ms(entry.connectEnd - entry.secureConnectionStart) : undefined,
    request_ms: ms(entry?.responseStart - entry?.requestStart), response_ms: ms(entry?.responseEnd - entry?.responseStart),
    dom_interactive_ms: at('domInteractive'), dom_ready_ms: at('domContentLoadedEventEnd'), load_ms: at('loadEventEnd'),
    bytes: entry?.transferSize, decoded_bytes: entry?.decodedBodySize, dom_nodes: document.getElementsByTagName('*').length,
    resources: types,
    slowest: [...resources].sort((a, b) => b.duration - a.duration).slice(0, 5).map(({ name, initiatorType, duration, transferSize, startTime }) => ({ url: cleanUrl(name), type: initiatorType, start_ms: Math.round(startTime), duration_ms: Math.round(duration), bytes: transferSize })),
  };
}

/** Requests through fetch and XMLHttpRequest, and the life of sockets. */
export function captureNetwork({ burst, patch, guard, defer, moved, endpoint }) {
  const sizeOf = (body) => (typeof body === 'string' ? body.length : body?.size ?? body?.byteLength);
  const begin = guard((api, method, input, body) => {
    moved();
    const full = new URL(input, document.baseURI).href;
    if (full === endpoint) return undefined;
    const started = performance.now();
    return guard((status, error) => {
      const duration = Math.round(performance.now() - started);
      const url = cleanUrl(full);
      const route = routeOf(new URL(full).pathname);
      // The browser files the sizes a moment after the answer.
      defer(() => {
        const entry = performance.getEntriesByName(full, 'resource').filter(({ startTime }) => startTime >= started - 1).pop();
        burst('request', `${api}${method}${new URL(full).host}${route}${status}${error}`, {
          api, method, url, route, status, ok: !error && status < 400, error, duration_ms: duration,
          ttfb_ms: entry?.responseStart ? ms(entry.responseStart - entry.startTime) : undefined,
          request_bytes: sizeOf(body), response_bytes: entry?.encodedBodySize || undefined, cached: entry ? !entry.transferSize && entry.decodedBodySize > 0 || undefined : undefined,
        });
      }, 300);
    });
  });
  const failure = (error) => ({ AbortError: 'aborted', TimeoutError: 'timeout' }[error?.name] ?? (navigator.onLine ? 'network' : 'offline'));

  patch(window, 'fetch', {
    apply(original, self, args) {
      const [input, init] = args;
      const done = begin('fetch', (init?.method ?? input?.method ?? 'GET').toUpperCase(), input?.url ?? input, init?.body);
      const answer = Reflect.apply(original, self, args);
      if (!done) return answer;
      return answer.then((response) => { done(response.status); return response; }, (error) => { done(0, failure(error)); throw error; });
    },
  });

  const opened = new WeakMap();
  patch(XMLHttpRequest.prototype, 'open', {
    apply(original, self, args) {
      opened.set(self, args);
      return Reflect.apply(original, self, args);
    },
  });
  patch(XMLHttpRequest.prototype, 'send', {
    apply(original, self, args) {
      const [method, url] = opened.get(self) ?? [];
      const done = method && begin('xhr', String(method).toUpperCase(), url, args[0]);
      if (done) {
        let error;
        for (const type of ['abort', 'error', 'timeout']) self.addEventListener(type, () => { error = type === 'abort' ? 'aborted' : type === 'timeout' ? type : failure(); }, { once: true });
        self.addEventListener('loadend', () => done(self.status, error), { once: true });
      }
      return Reflect.apply(original, self, args);
    },
  });

  for (const name of ['WebSocket', 'EventSource']) {
    patch(window, name, {
      construct(Original, args, target) {
        const socket = Reflect.construct(Original, args, target);
        const started = performance.now();
        const url = cleanUrl(args[0]);
        let openedAt;
        const report = guard((state, more) => burst('socket', name + url + state, { kind: name.toLowerCase(), url, state, ...more }));
        socket.addEventListener('open', () => { openedAt ??= performance.now(); report('open', { duration_ms: Math.round(openedAt - started) }); });
        socket.addEventListener(name === 'WebSocket' ? 'close' : 'error', ({ code, wasClean }) => report(name === 'WebSocket' || socket.readyState === 2 ? 'close' : 'reconnect', {
          code, clean: wasClean, open_ms: openedAt && Math.round(performance.now() - openedAt),
        }));
        return socket;
      },
    });
  }
}
