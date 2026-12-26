// The logic that needs no browser: masking, batches, eviction, backoff, the collector. What needs
// one (storage, tabs, capture) was exercised in a real Chrome; see the README.

import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { test } from 'node:test';
import { gzipSync } from 'node:zlib';

globalThis.document = { baseURI: 'https://shop.test/' };
const { clip, cleanUrl, mask, routeOf, toJson, uuid } = await import('./src/util.js');
const { evict, isStale } = await import('./src/store.js');
const { backoff, toBatch } = await import('./src/send.js');
const { readCampaign } = await import('./src/context.js');
const { backendUrl } = await import('./src/endpoints.js');
const { channelOf, collect, readAgent, toNodeHandler, truncateIp } = await import('./src/server.js');

const id = () => uuid();
const posted = (records, more) => ({ batch_id: id(), sent_ts_ms: Date.now(), contexts: [{ source: 'web', page: { path: '/' }, net: { online: true } }], records, ...more });
const row = (table = 'events', record = { event: 'x', data: {} }) => ({ table, metadata: { record_id: id(), event_ts_ms: 5, context: 0, seq: 1 }, record });
const post = (body, headers = {}, init = {}) => new Request('https://shop.test/api/space-station', { method: 'POST', body: typeof body === 'string' || body instanceof Uint8Array ? body : JSON.stringify(body), headers: { origin: 'https://shop.test', host: 'shop.test', ...headers }, ...init });
function station(answer) {
  const calls = [];
  const send = async (url, init) => {
    const batch = JSON.parse(init.body);
    calls.push({ url, batch });
    return answer ? answer(batch) : Response.json({ batch_id: batch.batch_id, status: 'ok' });
  };
  return { calls, options: { url: 'https://station.test/', tables: { events: 'table-events-k', analytics: 'table-analytics-k' }, fetch: send, onError() {} } };
}

test('packages load on a server and do nothing there', async () => {
  const require = createRequire(import.meta.url);
  for (const sdk of [await import('./dist/index.js'), require('./dist/index.cjs')]) {
    const client = sdk.createSpaceStationWeb({ onError() { assert.fail(); } });
    client.track('x', { a: 1 });
    client.identify('u');
    client.captureError(new Error('x'));
    assert.equal(client.isEnabled(), false);
    assert.deepEqual(await client.flush(), { sent: 0, queued: 0 });
    await client.destroy();
  }
  assert.equal(typeof require('./dist/server.cjs').collect, 'function');
  assert.equal(typeof (await import('./dist/server.js')).collect, 'function');
});

test('ids are valid UUIDs in the order they were made', () => {
  const ids = Array.from({ length: 2000 }, () => uuid(1_700_000_000_000));
  assert.ok(ids.every((it) => /^[\da-f]{8}-[\da-f]{4}-7[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/.test(it)));
  assert.equal(new Set(ids).size, ids.length);
  assert.ok(uuid(1000) < uuid(2000));
});

test('secrets in text are masked, ordinary text is not', () => {
  for (const [text, expected] of [
    ['mail ada@example.com now', 'mail [email] now'],
    ['card 4242 4242 4242 4242.', 'card [card].'],
    ['key sk-proj-abcdefghij1234', 'key [token]'],
    ['eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig', '[token]'],
    ['table-orders-0123456789abcdef0123456789abcdef', 'table-orders-[token]'],
    ['order 1725000000000 of 2026-12-25, skills-and-experience', 'order 1725000000000 of 2026-12-25, skills-and-experience'],
    ['01a2ac8f-db8e-7001-b3b6-7c6eaca301a0', '01a2ac8f-db8e-7001-b3b6-7c6eaca301a0'],
  ]) assert.equal(mask(text), expected);
  assert.equal(clip('  a \n b '), 'a b');
  assert.equal(clip(`${'x '.repeat(45)}someone@example.com`, 100).includes('someone'), false);
  const started = performance.now();
  mask('a'.repeat(100_000)); mask('1 '.repeat(50_000)); mask('a@'.repeat(50_000));
  assert.ok(performance.now() - started < 1000, 'masking stays linear');
});

test('URLs lose credentials, queries and fragments', () => {
  assert.equal(cleanUrl('https://u:p@x.test/a?token=1&utm_source=n#f'), 'https://x.test/a');
  assert.equal(cleanUrl('/a?token=1&utm_source=n&tab=2', (key) => key !== 'token'), 'https://shop.test/a?utm_source=n&tab=2');
  assert.equal(cleanUrl('/reset/ada%40example.com'), 'https://shop.test/reset/[email]');
  assert.equal(cleanUrl('data:text/plain,secret'), 'data:');
  assert.equal(cleanUrl(''), undefined);
  assert.equal(routeOf('/orders/8123/items/01a2ac8f-db8e-7001-b3b6-7c6eaca301a0/top-10-films'), '/orders/:id/items/:id/top-10-films');
  assert.deepEqual(readCampaign('?utm_source=news&utm_campaign=may&gclid=abc&x=1'), { source: 'news', name: 'may', gclid: 'abc' });
});

test('anything the host passes becomes JSON', () => {
  const cycle = { a: 1 };
  cycle.self = cycle;
  assert.deepEqual(JSON.parse(toJson(cycle)), { a: 1, self: '[seen]' });
  assert.deepEqual(JSON.parse(toJson({ n: 10n, e: new TypeError('x') })).n, '10');
  assert.equal(JSON.parse(toJson({ get x() { throw new Error('no'); } })).unserializable, true);
  assert.ok(toJson({ s: 'x'.repeat(100_000) }).length < 33_000);
});

test('a full store gives up automatic events first, the oldest first', () => {
  const keys = ['a1:10', 'a2:10', 'b1:10', 'b2:10', 'b3:10', 'pb0:10', 'pa0:10'];
  assert.deepEqual(evict(keys, 7, 1000), []);
  assert.deepEqual(evict(keys, 5, 1000), ['b1:10', 'b2:10', 'b3:10']);
  assert.deepEqual(evict(keys, 100, 33), ['b1:10', 'b2:10', 'b3:10', 'pb0:10', 'a1:10']);
});

test('a batch sends each context once and asks for a lookup only when an attempt is old', () => {
  const rows = ['{"p":1}', '{"p":1}', '{"p":2}'].map((context, i) => ({ table: 'events', metadata: { record_id: `r${i}` }, record: `{"i":${i}}`, context, tried: 1000 }));
  const batch = JSON.parse(toBatch(rows, 'id', 2000));
  assert.deepEqual(batch.contexts, [{ p: 1 }, { p: 2 }]);
  assert.deepEqual(batch.records.map((it) => it.metadata.context), [0, 0, 1]);
  assert.equal('resend' in batch, false);
  assert.equal(JSON.parse(toBatch(rows, 'id', 1000 + 241e3)).resend, true);
  assert.equal(isStale({ tried: 5000 }, 1000), true, 'a clock that went back proves nothing');
  assert.equal(isStale({}, 1000), false);
});

test('waiting grows with failures, listens to Retry-After and has an end', () => {
  const between = (value, low, high) => assert.ok(value >= low && value <= high, `${value} not in ${low}..${high}`);
  between(backoff(0, 503), 1000, 2000);
  between(backoff(4, 0), 16e3, 32e3);
  between(backoff(50, 503), 150e3, 300e3);
  between(backoff(0, 404), 30e3, 60e3);
  between(backoff(0, 429, '120'), 120e3, 120e3);
  between(backoff(0, 503, '999999'), 3600e3, 3600e3);
});

test('collect adds the keys and the context, and returns the answer of Space Station', async () => {
  const { calls, options } = station();
  const headers = {
    'user-agent': 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_4 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Mobile/15E148 Safari/604.1',
    'accept-language': 'pt-BR', 'x-vercel-ip-country': 'BR', 'x-vercel-ip-city': 'S%C3%A3o%20Paulo', 'x-vercel-ip-latitude': '-23.5505', 'x-forwarded-for': '203.0.113.77, 10.0.0.1',
  };
  const body = posted([row(), row('analytics')], { resend: true });
  body.contexts[0].agent = { ua: headers['user-agent'], touch_points: 5 };
  const response = await collect({ ...options, enrich: () => ({ region_server: 'eu' }) })(post(body, headers));
  assert.equal(response.status, 200);
  assert.deepEqual(await response.json(), { batch_id: body.batch_id, status: 'ok' });
  const [{ url, batch }] = calls;
  assert.equal(url, 'https://station.test/api/ingest');
  assert.equal(batch.resend, true);
  assert.deepEqual(batch.records.map((it) => it.key), ['table-events-k', 'table-analytics-k']);
  assert.deepEqual(batch.records[0].metadata, body.records[0].metadata);
  const [context] = batch.contexts;
  assert.deepEqual(context.geo, { country: 'BR', city: 'São Paulo', lat: -23.55 });
  assert.deepEqual(context.net, { online: true, ip: '203.0.113.0' });
  assert.deepEqual([context.browser.name, context.os, context.device.type, context.bot, context.region_server, context.agent], ['Safari', { name: 'iOS', version: '17.4' }, 'mobile', false, 'eu', undefined]);
});

test('collect takes gzip, whatever the headers say', async () => {
  const { calls, options } = station();
  assert.equal((await collect(options)(post(gzipSync(JSON.stringify(posted([row()])))))).status, 200);
  assert.equal(calls.length, 1);
  const bomb = gzipSync(Buffer.alloc(5 * 1024 * 1024));
  assert.equal((await collect(options)(post(bomb))).status, 413);
});

test('collect refuses what is not a batch from this site', async () => {
  const { calls, options } = station();
  const handler = collect({ ...options, origins: ['https://www.shop.test'], maxBytes: 5000 });
  const status = async (...args) => (await handler(post(...args))).status;
  assert.equal(await status(posted([row()]), { origin: 'https://evil.test' }), 403);
  assert.equal(await status(posted([row()]), { origin: 'null' }), 403);
  for (const body of ['{', '[]', '{}', posted([]), posted([row()], { batch_id: 'x' }), posted([row()], { contexts: Array(65).fill({}) }), posted([{ table: 'events' }])]) assert.equal(await status(body), 400);
  assert.equal(await status('x'.repeat(6000)), 413);
  assert.equal((await handler(new Request('https://shop.test/', { headers: { origin: 'https://shop.test' } }))).status, 405);
  assert.equal(calls.length, 0);
  const other = await handler(post(posted([row()]), { origin: 'https://www.shop.test' }));
  assert.deepEqual([other.status, other.headers.get('access-control-allow-origin')], [200, 'https://www.shop.test']);
});

test('collect sorts out tables without a key and forwards the rest', async () => {
  const { calls, options } = station();
  const good = row();
  const bad = [row('nope'), row('constructor')];
  const answer = await (await collect(options)(post(posted([good, ...bad])))).json();
  assert.equal(answer.status, 'rejected');
  assert.deepEqual(answer.rejected.map((it) => [it.record_id, it.code]), bad.map((it) => [it.metadata.record_id, 'unauthorized']));
  assert.equal(calls[0].batch.records.length, 1);
});

test('collect turns every failure of Space Station into "keep it"', async () => {
  for (const answer of [() => { throw new TypeError('unreachable'); }, () => new Response('<html>', { status: 200 }), () => new Response('{}', { status: 502 }), () => Response.json({ batch_id: 'other', status: 'ok' })]) {
    const { options } = station(answer);
    const response = await collect(options)(post(posted([row()])));
    assert.equal(response.status, 503);
    assert.ok(response.headers.get('retry-after'));
  }
  const { options } = station(() => Response.json({ error: { code: 'invalid_batch' } }, { status: 400 }));
  assert.equal((await collect(options)(post(posted([row()])))).status, 400);
});

const later = (ms) => new Promise((done) => setTimeout(done, ms));

test('two hundred browsers at once share a few requests, and each gets its own answer', async () => {
  const stored = [];
  const { calls, options } = station(async ({ batch_id, contexts, records }) => {
    await later(50);
    const rejected = records.filter(({ record }) => record.bad).map(({ metadata }) => ({ record_id: metadata.record_id, code: 'invalid', reason: 'bad' }));
    stored.push(...records.map((it) => ({ browser: it.record.browser, context: contexts[it.metadata.context]?.browser_number })));
    return Response.json({ batch_id, status: rejected.length ? 'rejected' : 'ok', rejected });
  });
  const handler = collect(options);
  await Promise.all(Array.from({ length: 200 }, async (_, browser) => {
    const body = posted([row('events', { browser, bad: browser % 3 === 0 }), row('events', { browser }), row('nope', { browser })], { contexts: [{ browser_number: browser }] });
    const answer = await (await handler(post(body))).json();
    assert.equal(answer.batch_id, body.batch_id);
    const expected = [...(browser % 3 === 0 ? [[body.records[0].metadata.record_id, 'invalid']] : []), [body.records[2].metadata.record_id, 'unauthorized']];
    assert.deepEqual(answer.rejected.map((it) => [it.record_id, it.code]), expected);
  }));
  assert.equal(stored.length, 400);
  assert.ok(stored.every(({ browser, context }) => browser === context), 'every record kept its own context');
  assert.ok(calls.length <= 6, `${calls.length} requests for 200 posts`);
  assert.ok(calls.every(({ batch }) => batch.contexts.length <= 64));
  assert.equal(new Set(calls.map(({ batch }) => batch.batch_id)).size, calls.length);
  console.log(`# ${calls.length} requests to Space Station for 200 posts`);
});

test('a refused group is sent again one by one; "too many requests" is not', async () => {
  const { calls, options } = station(async ({ batch_id, records }) => {
    await later(10);
    return records.some(({ record }) => record.poison) ? new Response('<html>413', { status: 413 }) : Response.json({ batch_id, status: 'ok' });
  });
  const handler = collect(options);
  const statuses = await Promise.all(Array.from({ length: 10 }, async (_, i) => (await handler(post(posted([row('events', { poison: i === 5 })])))).status));
  assert.deepEqual(statuses, [200, 200, 200, 200, 200, 413, 200, 200, 200, 200]);
  assert.equal(calls.length, 1 + 1 + 9);

  const busy = station(async () => { await later(10); return Response.json({}, { status: 429, headers: { 'retry-after': '7' } }); });
  const refusing = collect(busy.options);
  const answers = await Promise.all(Array.from({ length: 10 }, () => refusing(post(posted([row()])))));
  assert.ok(answers.every((it) => it.status === 429 && it.headers.get('retry-after') === '7'));
  assert.equal(busy.calls.length, 2);
});

test('a failure reaches every browser of the group, before which none is answered', async () => {
  let answered = 0;
  const { calls, options } = station(async () => { await later(30); assert.equal(answered, calls.length === 1 ? 0 : 1); return new Response('', { status: 503 }); });
  const handler = collect(options);
  const statuses = await Promise.all(Array.from({ length: 20 }, async () => { const { status } = await handler(post(posted([row()]))); answered += 1; return status; }));
  assert.deepEqual([...new Set(statuses)], [503]);
  assert.equal(calls.length, 2);
});

test('resends, retries and clocks keep to themselves in a group', async () => {
  const { calls, options } = station(async ({ batch_id }) => { await later(20); return Response.json({ batch_id, status: 'ok' }); });
  const handler = collect(options);
  const twice = posted([row()], { contexts: [] });
  await Promise.all([
    posted([row()]), twice, { ...twice, batch_id: id() }, posted([row()], { resend: true }), posted([row()], { sent_ts_ms: Date.now() + 90_000, contexts: [] }), posted([row()], { resend: true }),
  ].map((body) => handler(post(body))));
  const groups = calls.map(({ batch }) => batch);
  assert.deepEqual(groups.map((it) => [it.records.length, !!it.resend]), [[1, false], [2, false], [1, false], [2, true]]);
  const skews = groups.flatMap((it) => it.records.map(({ metadata }) => it.contexts[metadata.context].clock_skew_ms));
  assert.equal(skews.filter(Boolean).length, 1);
  assert.ok(Math.abs(skews.find(Boolean) - 90_000) < 1000);
  assert.ok(groups.every((it) => Math.abs(it.sent_ts_ms - Date.now()) < 1000));
});

test('an answer that takes long does not hold up the others', async () => {
  const { options } = station(async ({ batch_id, records }) => { await later(records[0].record.slow ? 1500 : 5); return Response.json({ batch_id, status: 'ok' }); });
  const handler = collect(options);
  const slow = handler(post(posted([row('events', { slow: true })])));
  await later(300);
  const started = performance.now();
  await Promise.all(Array.from({ length: 20 }, () => handler(post(posted([row()])))));
  assert.ok(performance.now() - started < 600);
  assert.equal((await slow).status, 200);
});

test('a batch is not held up by a slow answer that came just before it', async () => {
  const { options } = station(async ({ batch_id, records }) => { await later(records[0].record.slow ? 1500 : 5); return Response.json({ batch_id, status: 'ok' }); });
  const handler = collect(options);
  const slow = handler(post(posted([row('events', { slow: true })])));
  await later(20);
  const started = performance.now();
  await handler(post(posted([row()])));
  assert.ok(performance.now() - started < 800);
  await slow;
});

test('a refusal that names no record is never passed on as stored', async () => {
  const nil = '00000000-0000-0000-0000-000000000000';
  const { calls, options } = station(async ({ batch_id, records }) => {
    await later(10);
    const bad = records.some(({ record }) => record.bad);
    return Response.json({ batch_id, status: bad ? 'rejected' : 'ok', ...(bad && { rejected: [{ record_id: nil, code: 'invalid', reason: 'metadata' }] }) });
  });
  const handler = collect(options);
  const statuses = await Promise.all(Array.from({ length: 6 }, async (_, i) => (await handler(post(posted([row('events', { bad: i === 0 || i === 3 })])))).status));
  assert.deepEqual(statuses, [400, 200, 200, 400, 200, 200]);
  assert.equal(calls.length, 1 + 1 + 5);
});

test('the Node adapter carries bodies, streams and answers', async () => {
  const { createServer } = await import('node:http');
  const { calls, options } = station();
  const server = createServer(toNodeHandler(collect({ ...options, ip: 'full' })));
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  const site = `http://127.0.0.1:${server.address().port}`;
  const response = await fetch(`${site}/api/space-station`, { method: 'POST', headers: { origin: site }, body: JSON.stringify(posted([row()])) });
  assert.deepEqual([response.status, (await response.json()).status], [200, 'ok']);
  assert.match(calls[0].batch.contexts[0].net.ip, /127\.0\.0\.1/);
  server.close();
});

test('addresses, agents and channels are read right', () => {
  assert.deepEqual(['203.0.113.7', '::ffff:203.0.113.7', '2001:db8:85a3::8a2e:370:7334', '::1'].map(truncateIp), ['203.0.113.0', '203.0.113.0', '2001:db8:85a3::', '0:0:0::']);
  const read = (ua, more) => { const { browser, os, device } = readAgent({ ua, ...more }); return [browser.name, os.name, os.version, device.type, device.model]; };
  assert.deepEqual(read('Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36 Edg/159.0.0.0', { platformVersion: '15.0.0' }), ['Edge', 'Windows', '11', 'desktop', undefined]);
  assert.deepEqual(read('Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15', { touch_points: 5 }), ['Safari', 'iOS', undefined, 'tablet', 'iPad']);
  assert.deepEqual(read('Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Mobile Safari/537.36', { model: 'Pixel 9', platformVersion: '16' }), ['Chrome', 'Android', '16', 'mobile', 'Pixel 9']);
  assert.deepEqual(read('Mozilla/5.0 (Android 14; Mobile; rv:147.0) Gecko/147.0 Firefox/147.0'), ['Firefox', 'Android', '14', 'mobile', undefined]);
  assert.deepEqual(read('Mozilla/5.0 (Linux; Android 13; SM-G991B) AppleWebKit/537.36 (KHTML, like Gecko) SamsungBrowser/27.0 Chrome/125.0.0.0 Mobile Safari/537.36'), ['Samsung Internet', 'Android', '13', 'mobile', 'SM-G991B']);
  const session = { started_ms: 1000 };
  const channel = (referrer, campaign) => channelOf({ session: { ...session, referrer }, campaign });
  assert.deepEqual([channel(), channel('www.google.com'), channel('chatgpt.com'), channel('mail.google.com'), channel('t.co'), channel('blog.example')], ['direct', 'search', 'ai', 'email', 'social', 'referral']);
  assert.deepEqual([channel('www.google.com', { gclid: 'x', at: 1000 }), channel(undefined, { source: 'n', medium: 'email', at: 1000 }), channel(undefined, { gclid: 'x', at: -9000 })], ['paid', 'email', 'direct']);
});

test('the address: the option, then the variable, then the hosted one', () => {
  const env = { SILICON_SPACESTATION_BACKEND_URL: 'https://station.test/' };
  assert.equal(backendUrl('http://localhost:8080/', env), 'http://localhost:8080');
  assert.equal(backendUrl(undefined, env), 'https://station.test');
  assert.equal(backendUrl(undefined, {}), 'https://backend.spacestation.teamofsilicons.com');
  assert.throws(() => backendUrl(undefined, { SPACE_STATION_URL: 'https://station.test' }), /now called SILICON_SPACESTATION_BACKEND_URL/);
  for (const bad of ['http://station.test', 'http://localhost.station.test', 'http://localhost@station.test', 'ftp://localhost', 'station.test']) assert.throws(() => backendUrl(bad, {}), bad);
});
