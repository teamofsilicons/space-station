// The server half: one route of the application's own site. The browser posts here, this adds the
// table keys and what only a server can know, passes the batch on, and returns Space Station's own
// answer, so that the browser deletes only what is really stored. It keeps nothing itself. Batches
// that arrive together travel together, so a busy site is a few requests a second, not hundreds.

import { uuid } from './util.js';

const DEFAULT_URL = 'https://backend.spacestation.teamofsilicons.com';
const UUID = /^[\da-f]{8}(-[\da-f]{4}){3}-[\da-f]{12}$/i;
const MAX_CONTEXTS = 64; // Space Station's limits for one request, the second one halved
const MAX_COMBINED = 4 * 1024 * 1024;
const LANES = 4;
const SLOW_MS = 250;
const BUSY = { status: 503, retryAfter: '5', body: { error: { code: 'ingest_unavailable', message: 'keep the batch and try later' } } };
/** Refused for what it is. 408, 425 and 429 only say "later". */
const isRefusal = (status) => status >= 400 && status < 500 && ![408, 425, 429].includes(status);
const isObject = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);

class Refusal extends Error {
  constructor(status, code, message) { super(message); Object.assign(this, { status, code }); }
}

/** Where the visitor is, as told by the network in front: Vercel, Cloudflare, CloudFront, Netlify. */
const GEO = {
  continent: ['x-vercel-ip-continent', 'cf-ipcontinent'],
  country: ['x-vercel-ip-country', 'cf-ipcountry', 'cloudfront-viewer-country'],
  region: ['x-vercel-ip-country-region', 'cf-region-code', 'cloudfront-viewer-country-region'],
  city: ['x-vercel-ip-city', 'cf-ipcity', 'cloudfront-viewer-city'],
  timezone: ['x-vercel-ip-timezone', 'cf-timezone', 'cloudfront-viewer-time-zone'],
  lat: ['x-vercel-ip-latitude', 'cf-iplatitude', 'cloudfront-viewer-latitude'],
  lon: ['x-vercel-ip-longitude', 'cf-iplongitude', 'cloudfront-viewer-longitude'],
};
const IP = ['cf-connecting-ip', 'x-vercel-forwarded-for', 'cloudfront-viewer-address', 'x-nf-client-connection-ip', 'fly-client-ip', 'x-real-ip', 'x-forwarded-for'];

const BROWSERS = [
  ['Edge', /\bEdg(?:e|A|iOS)?\/([\d.]+)/], ['Opera', /\b(?:OPR|OPT|OPiOS)\/([\d.]+)/], ['Samsung Internet', /SamsungBrowser\/([\d.]+)/],
  ['Firefox', /\b(?:Firefox|FxiOS)\/([\d.]+)/], ['Chrome', /\b(?:HeadlessChrome|Chrome|CriOS)\/([\d.]+)/], ['Safari', /Version\/([\d.]+).*Safari/],
];
const IN_APP = /\b(Instagram|FBAN|FBAV|Line|MicroMessenger|BytedanceWebview|musical_ly|Snapchat|Pinterest|LinkedInApp|Twitter|GSA)\b/;
const VENDORS = [['Apple', /iPhone|iPad|Mac/], ['Samsung', /SM-|Samsung/i], ['Google', /Pixel/], ['Xiaomi', /Redmi|POCO|\bMi /], ['Motorola', /moto/i], ['OnePlus', /OnePlus/i], ['Huawei', /Huawei/i]];

const first = (headers, names) => names.map((name) => headers.get(name)).find(Boolean);
const decode = (text) => { try { return decodeURIComponent(text); } catch { return text; } };
const netlify = (text) => { try { return JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(text), (c) => c.charCodeAt(0)))); } catch { return {}; } };
const degrees = (value) => (value === undefined || value === null || value === '' || Number.isNaN(Number(value)) ? undefined : Math.round(value * 100) / 100);
const tidy = (object) => {
  const kept = Object.entries(object).filter(([, value]) => value !== undefined && value !== null && value !== '');
  return kept.length ? Object.fromEntries(kept) : undefined;
};

function geoOf({ headers, cf = {} }) {
  const at = netlify(headers.get('x-nf-geo') ?? '');
  const other = {
    continent: cf.continent, country: cf.country ?? at.country?.code, region: cf.regionCode ?? at.subdivision?.code, city: cf.city ?? at.city,
    timezone: cf.timezone ?? at.timezone, lat: cf.latitude ?? at.latitude, lon: cf.longitude ?? at.longitude,
  };
  const geo = Object.fromEntries(Object.entries(GEO).map(([name, headerNames]) => [name, first(headers, headerNames) ?? other[name]]));
  if (geo.country === 'XX') delete geo.country; // Cloudflare's "unknown"
  return tidy({ ...geo, city: geo.city && decode(geo.city), region: geo.region && decode(geo.region), lat: degrees(geo.lat), lon: degrees(geo.lon) });
}

/** The address without the part that points at one household: a /24 for IPv4, a /48 for IPv6. */
export function truncateIp(ip) {
  const v4 = ip.match(/(\d+\.\d+\.\d+)\.\d+$/);
  if (v4) return `${v4[1]}.0`;
  const [head] = ip.split('::');
  const groups = head.split(':').filter(Boolean);
  while (groups.length < 3) groups.push('0');
  return `${groups.slice(0, 3).join(':')}::`;
}

function ipOf(headers, how) {
  const ip = first(headers, IP)?.split(',')[0].trim().replace(/^\[|\]?:\d+$/g, (part, at, whole) => (at === 0 || whole.includes('.') || whole.startsWith('[') ? '' : part));
  if (!ip || !how) return undefined;
  return how === 'full' ? ip : truncateIp(ip);
}

const BOT = /[\w.-]*(?:bot|crawl|spider|slurp|scrap|headless|lighthouse|pingdom|uptime|monitor|preview|externalhit|externalagent|python-|curl|wget|okhttp|axios|phantom)[\w.-]*/i;
const REFERRERS = [
  ['ai', /chatgpt|openai|claude\.ai|perplexity|gemini\.google|copilot\.microsoft|deepseek|grok|mistral/],
  ['email', /^(mail|outlook|webmail)\./],
  ['search', /google\.|bing\.|duckduckgo|yahoo\.|baidu|yandex|ecosia|kagi|search\.brave|startpage/],
  ['social', /facebook|instagram|threads\.|^t\.co$|twitter|(^|\.)x\.com|linkedin|lnkd|reddit|youtube|tiktok|pinterest|bsky|mastodon|ycombinator|discord|slack|telegram|whatsapp/],
];

/** How the session came here: paid, email, social, ai, search, referral, campaign or direct. */
export function channelOf({ session, campaign }) {
  if (!session) return undefined;
  if (campaign?.at >= session.started_ms - 5000) {
    const medium = String(campaign.medium ?? '').toLowerCase();
    if (/cpc|ppc|paid|display|retarget/.test(medium) || (!medium && Object.keys(campaign).some((key) => /clid$|braid$|clickid/i.test(key)))) return 'paid';
    if (/e-?mail|newsletter/.test(medium)) return 'email';
    if (/social/.test(medium)) return 'social';
    if (!session.referrer) return 'campaign';
  }
  if (!session.referrer) return 'direct';
  return REFERRERS.find(([, pattern]) => pattern.test(session.referrer))?.[0] ?? 'referral';
}

/** Browser, OS and device from what the browser says of itself: the user agent string, improved by
 *  client hints where they exist. */
export function readAgent({ ua = '', touch_points: touchPoints = 0, brave, ...hints } = {}) {
  const [name, version] = BROWSERS.map(([label, pattern]) => [label, ua.match(pattern)?.[1]]).find(([, found]) => found) ?? [];
  const full = [hints.fullVersionList ?? []].flat().find(({ brand }) => brand !== 'Chromium' && !/not/i.test(brand))?.version;
  const iPad = /iPad/.test(ua) || (/Macintosh/.test(ua) && touchPoints > 1); // iPads say they are Macs
  const android = ua.match(/Android [\d.]+(?:;[^;)]*)*?; (?!rv:|Mobile|Tablet|K\b)([^;)]+?)(?: Build|\))/)?.[1];
  const os = iPad || /iPhone|iPod/.test(ua) ? ['iOS', ua.match(/OS (\d+[\d_]*)/)?.[1].replace(/_/g, '.')]
    : /Android/.test(ua) ? ['Android', ua.match(/Android ([\d.]+)/)?.[1]]
      : /Windows/.test(ua) ? ['Windows'] : /Mac OS X/.test(ua) ? ['macOS'] : /CrOS/.test(ua) ? ['ChromeOS'] : /Linux/.test(ua) ? ['Linux'] : [];
  // Windows and macOS stopped telling their version in the user agent; hints still know it.
  const platform = hints.platformVersion;
  if (platform) os[1] = os[0] === 'Windows' ? (parseInt(platform, 10) >= 13 ? '11' : '10') : platform;
  const model = hints.model || (iPad ? 'iPad' : /iPhone/.test(ua) ? 'iPhone' : android);
  return {
    browser: {
      name: brave ? 'Brave' : name ?? 'unknown',
      version: full ?? version,
      engine: /Firefox/.test(ua) ? 'gecko' : /Chrom/.test(ua) ? 'blink' : /AppleWebKit/.test(ua) ? 'webkit' : undefined,
      app: ua.match(IN_APP)?.[1] ?? (/; wv\)/.test(ua) ? 'webview' : undefined),
    },
    os: { name: os[0] ?? 'unknown', version: os[1], arch: hints.architecture && (hints.architecture === 'x86' && hints.bitness === '64' ? 'x64' : hints.architecture + (hints.bitness === '64' ? '64' : '')) },
    device: {
      type: /TV|BRAVIA|AFT[A-Z]/.test(ua) ? 'tv' : iPad || /Tablet|Android(?!.*Mobile)/.test(ua) ? 'tablet' : /Mobi|iPhone|Android/.test(ua) ? 'mobile' : 'desktop',
      vendor: VENDORS.find(([, pattern]) => pattern.test(`${hints.model ?? ''} ${ua}`))?.[0],
      model,
    },
  };
}

/** What the server adds to each context. */
function describeRequest(request, { ip, geo }) {
  const { headers, cf = {} } = request;
  const agent = headers.get('user-agent') ?? '';
  const bot = agent.match(BOT)?.[0];
  return {
    geo: geo ? geoOf(request) : undefined,
    net: tidy({ ip: ipOf(headers, ip), asn: Number(cf.asn ?? headers.get('cloudfront-viewer-asn') ?? headers.get('x-vercel-ip-as-number')) || undefined, isp: cf.asOrganization ?? headers.get('cloudfront-viewer-isp') }),
    bot: !agent || !!bot,
    bot_name: bot,
    accept_language: headers.get('accept-language')?.slice(0, 100),
  };
}

/** Turns what the browser posted into the batch Space Station takes: `{batch, unknown}`, where
 *  `unknown` are the records whose table has no key here. `now` is when it arrived. For a proxy of
 *  your own; `collect` uses it. */
export function toIngestBatch(posted, tables, added = {}, now = Date.now()) {
  // Everything Space Station would refuse without naming the record is refused here.
  const fine = isObject(posted) && UUID.test(posted.batch_id) && Array.isArray(posted.contexts) && posted.contexts.length <= MAX_CONTEXTS && posted.contexts.every(isObject)
    && Array.isArray(posted.records) && posted.records.length > 0 && posted.records.length <= 1000
    && posted.records.every((it) => isObject(it) && isObject(it.metadata) && UUID.test(it.metadata.record_id) && Number.isSafeInteger(it.metadata.event_ts_ms) && isObject(it.record));
  if (!fine) throw new Refusal(400, 'invalid_batch', 'this is not a batch of the Space Station browser package');
  // Space Station compares clocks once per request, and that is this server's: the browser's goes here.
  const skew = Number.isSafeInteger(posted.sent_ts_ms) ? posted.sent_ts_ms - now : 0;
  const keyOf = (table) => (Object.hasOwn(tables, table) ? tables[table] : undefined);
  const contexts = (posted.contexts.length ? posted.contexts : [{}]).map(({ agent, ...context }) => {
    const { browser, os, device } = readAgent(isObject(agent) ? { ...agent, ua: String(agent.ua).slice(0, 500) } : {});
    return {
      ...context, ...added, channel: channelOf(context), net: { ...context.net, ...added.net },
      browser: { ...browser, ...context.browser }, os, device: { ...device, ...context.device },
      clock_skew_ms: Math.abs(skew) >= 1000 ? skew : undefined,
    };
  });
  const indexOf = (context) => (!posted.contexts.length ? 0 : contexts[context] && Number.isInteger(context) ? context : undefined);
  const known = posted.records.filter(({ table }) => keyOf(table));
  return {
    batch: {
      batch_id: posted.batch_id, sent_ts_ms: Date.now(), ...(posted.resend === true && { resend: true }), contexts,
      records: known.map(({ table, metadata, record }) => ({ key: keyOf(table), metadata: { ...metadata, context: indexOf(metadata.context) }, record })),
    },
    unknown: posted.records.filter(({ table }) => !keyOf(table)),
  };
}

/** Several browsers' batches as one: each points at its own contexts, further down the list. */
function merge(group) {
  const contexts = [];
  const records = group.flatMap(({ batch }) => {
    const shift = contexts.length;
    contexts.push(...batch.contexts);
    return batch.records.map((it) => ({ ...it, metadata: { ...it.metadata, context: it.metadata.context === undefined ? undefined : it.metadata.context + shift } }));
  });
  return { batch_id: uuid(), sent_ts_ms: Date.now(), ...(group[0].batch.resend && { resend: true }), contexts, records };
}

/** The batches that can go with the first one waiting, and whether there were more than fit.
 *  Resends stay among themselves, because they cost Space Station a lookup; and a retry never
 *  travels with its original, because an answer names records, not browsers. */
function gather(waiting) {
  const [first] = waiting;
  const group = [];
  const ids = new Set();
  let [contexts, bytes, full] = [0, 0, false];
  for (const it of first.alone ? [first] : waiting) {
    if (it.alone !== first.alone || it.batch.resend !== first.batch.resend || it.ids.some((id) => ids.has(id))) continue;
    full = contexts + it.batch.contexts.length > MAX_CONTEXTS || bytes + it.bytes > MAX_COMBINED;
    if (full && group.length) break;
    group.push(it);
    contexts += it.batch.contexts.length;
    bytes += it.bytes;
    it.ids.forEach((id) => ids.add(id));
  }
  return { group, full };
}

/** Group commit. With nothing under way a batch goes at once; those that arrive meanwhile wait for
 *  the answer and then go as one request. A full request does not wait, nor does anybody for an
 *  answer that takes long: up to four are under way at a time. */
function createRelay(deliver, patienceMs) {
  const waiting = [];
  let flying = 0;
  let launchedAt = 0;
  let overtaking;

  function pump(returned = false) {
    const now = performance.now();
    // Whoever waited this long is about to give up; its browser keeps the batch.
    while (waiting.length && now - waiting[0].since > patienceMs) waiting.shift().answer(BUSY);
    while (waiting.length && flying < LANES) {
      const { group, full } = gather(waiting);
      const early = SLOW_MS - (now - launchedAt);
      if (flying && !returned && !full && !group[0].alone && early > 0) {
        overtaking ??= setTimeout(() => { overtaking = undefined; pump(); }, early);
        return;
      }
      returned = false;
      group.forEach((it) => waiting.splice(waiting.indexOf(it), 1));
      launchedAt = now;
      launch(group);
    }
  }
  async function launch(group) {
    flying += 1;
    const answer = await deliver(merge(group));
    flying -= 1;
    const mine = ({ ids }) => answer.rejected.filter(({ record_id }) => ids.includes(String(record_id).toLowerCase()));
    // One bad batch must not refuse the others: then each goes alone, once.
    if (group.length > 1 && isRefusal(answer.status)) waiting.unshift(...group.map((it) => ({ ...it, alone: true, since: performance.now() })));
    else group.forEach((it) => it.answer(answer.rejected ? { ...answer, rejected: mine(it) } : answer));
    pump(true);
  }

  return (batch, bytes) => new Promise((answer) => {
    waiting.push({ batch, bytes, answer, alone: false, since: performance.now(), ids: batch.records.map(({ metadata }) => metadata.record_id.toLowerCase()) });
    pump();
  });
}

/** Reads at most `max` bytes, gunzipped when they are gzip: proxies lose the header, never the magic. */
async function readBody(request, max) {
  const tooLarge = () => new Refusal(413, 'batch_too_large', `at most ${max} bytes`);
  const read = async (stream) => {
    const chunks = [];
    let size = 0;
    for (const reader = stream.getReader(); ;) {
      const { done, value } = await reader.read();
      if (done) break;
      size += value.length;
      if (size > max) { reader.cancel().catch(() => {}); throw tooLarge(); }
      chunks.push(value);
    }
    const bytes = new Uint8Array(size);
    let at = 0;
    for (const chunk of chunks) { bytes.set(chunk, at); at += chunk.length; }
    return bytes;
  };
  if (Number(request.headers.get('content-length')) > max) throw tooLarge();
  if (!request.body) throw new Refusal(400, 'invalid_batch', 'the body is empty');
  try {
    let bytes = await read(request.body);
    if (bytes[0] === 0x1f && bytes[1] === 0x8b) bytes = await read(new Blob([bytes]).stream().pipeThrough(new DecompressionStream('gzip')));
    return { posted: JSON.parse(new TextDecoder().decode(bytes)), bytes: bytes.length };
  } catch (error) {
    if (error instanceof Refusal) throw error;
    throw new Refusal(400, 'invalid_json', 'the body is not JSON');
  }
}

/** Browsers say where a request comes from, and only this site or `origins` may post. */
function checkOrigin(request, origins) {
  const { headers } = request;
  const origin = headers.get('origin');
  if (origin) {
    if (origins.includes(origin)) return origin;
    const own = [headers.get('host'), headers.get('x-forwarded-host'), new URL(request.url).host];
    try { if (own.includes(new URL(origin).host)) return undefined; } catch { /* "null" */ }
  } else if (['same-origin', 'none', null].includes(headers.get('sec-fetch-site'))) return undefined;
  throw new Refusal(403, 'cross_origin', 'telemetry is only accepted from this site');
}

/** The route: `export const POST = collect({ tables: { analytics: key, events: key } })`. */
export function collect({
  url = globalThis.process?.env?.SPACE_STATION_URL || DEFAULT_URL, tables = {}, origins = [],
  ip = 'truncated', geo = true, enrich, maxBytes = 2 * 1024 * 1024, timeoutMs = 10_000, fetch: send = fetch,
  onError = (error) => console.error(`[space-station] ${error.message}`),
} = {}) {
  let quietUntil = 0; // an outage is worth a line now and then, not one per request
  const report = (message) => {
    if (Date.now() < quietUntil) return;
    quietUntil = Date.now() + 10_000;
    try { onError(new Error(message)); } catch { /* theirs */ }
  };

  /** One request to Space Station. Never throws: `{status, rejected}`, or `{status, body, retryAfter}`. */
  async function deliver(batch) {
    let answer;
    try {
      answer = await send(`${String(url).replace(/\/$/, '')}/api/ingest`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(batch), signal: AbortSignal.timeout(timeoutMs) });
      const body = await answer.json().catch(() => undefined);
      if (answer.ok && body?.batch_id === batch.batch_id) {
        const rejected = body.rejected ?? [];
        const ids = new Set(batch.records.map(({ metadata }) => metadata.record_id.toLowerCase()));
        if (rejected.every(({ record_id }) => ids.has(String(record_id).toLowerCase()))) return { status: 200, rejected };
        // A refusal that names none of these records: nobody may take his for stored.
        report(`Space Station refused a record without naming it: ${JSON.stringify(rejected).slice(0, 300)}`);
        return { status: 400, body: { error: { code: 'invalid_batch', message: 'a record was refused without its id' } } };
      }
      if (answer.status < 400 || answer.status >= 500) throw new Error(`Space Station answered ${answer.status}`);
      report(`Space Station answered ${answer.status}: ${JSON.stringify(body)?.slice(0, 300)}`);
      return { status: answer.status, retryAfter: answer.headers.get('retry-after'), body: body ?? { error: { code: 'refused', message: 'refused on the way to Space Station' } } };
    } catch (error) {
      report(`batch not stored, the browser keeps it: ${error.message}`);
      return { ...BUSY, retryAfter: answer?.headers.get('retry-after') ?? BUSY.retryAfter };
    }
  }
  const relay = createRelay(deliver, timeoutMs);
  // Workers may not answer one request with what another one fetched.
  const alone = globalThis.navigator?.userAgent === 'Cloudflare-Workers';

  async function handle(request) {
    const now = Date.now();
    if (request.method !== 'POST') throw new Refusal(405, 'method_not_allowed', 'POST a batch');
    const { posted, bytes } = await readBody(request, maxBytes);
    const added = { ...describeRequest(request, { ip, geo }), ...await enrich?.(request) };
    const { batch, unknown } = toIngestBatch(posted, tables, added, now);
    const unauthorized = unknown.map(({ table, metadata }) => ({ record_id: metadata.record_id, code: 'unauthorized', reason: `no key here for table ${String(table).slice(0, 50)}` }));
    if (unauthorized.length) report(unauthorized[0].reason);

    const size = bytes + 1000 * batch.contexts.length + 100 * batch.records.length; // with what was added
    const { status, body, retryAfter, rejected } = !batch.records.length ? { status: 200, rejected: [] } : await (alone ? deliver(batch) : relay(batch, size));
    if (!rejected) return Response.json(body, { status, headers: tidy({ 'retry-after': retryAfter }) });
    const all = [...rejected, ...unauthorized];
    return Response.json({ batch_id: batch.batch_id, status: all.length ? 'rejected' : 'ok', ...(all.length && { rejected: all }) });
  }

  return async function collector(request) {
    let allowed;
    let response;
    try {
      allowed = checkOrigin(request, origins);
      response = request.method === 'OPTIONS' ? new Response(null, { status: 204 }) : await handle(request);
    } catch (error) {
      if (!(error instanceof Refusal)) report(error.message);
      const { status = 500, code = 'internal', message } = error instanceof Refusal ? error : { message: 'the collector failed' };
      response = Response.json({ error: { code, message } }, { status });
    }
    response.headers.set('cache-control', 'no-store');
    if (allowed) {
      response.headers.set('access-control-allow-origin', allowed);
      response.headers.set('access-control-expose-headers', 'retry-after');
      response.headers.set('vary', 'origin');
      if (request.method === 'OPTIONS') response.headers.set('access-control-allow-methods', 'POST');
    }
    return response;
  };
}

/** The same route for Node's `(req, res)`, Express and Fastify's raw objects included. */
export function toNodeHandler(collector) {
  return async (req, res) => {
    const headers = new Headers();
    for (const [name, value] of Object.entries(req.headers)) headers.set(name, [value].flat().join(', '));
    if (!first(headers, IP) && req.socket?.remoteAddress) headers.set('x-real-ip', req.socket.remoteAddress);
    const parsed = req.body === undefined ? undefined : typeof req.body === 'string' || req.body instanceof Uint8Array ? req.body : JSON.stringify(req.body);
    const response = await collector(new Request(`http://${req.headers.host ?? 'localhost'}${req.originalUrl ?? req.url}`, {
      method: req.method, headers, ...(req.method === 'POST' && { body: parsed ?? req, duplex: 'half' }),
    }));
    res.writeHead(response.status, Object.fromEntries(response.headers));
    res.end(await response.text());
  };
}
