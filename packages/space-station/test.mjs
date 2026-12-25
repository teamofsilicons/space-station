// The sandbox that `windows run` and `windows tool` put window code in: a real child process
// against a fake station on this machine. The browser's sandbox is the browser's own.

import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createSocket } from 'node:dgram';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { createServer as createTcp } from 'node:net';
import { getPriority, tmpdir } from 'node:os';
import { after, before, describe, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const runtime = fileURLToPath(new URL('./mission-control.js', import.meta.url));
const windows = [], contacts = [], pipe = process.platform === 'win32' ? '\\\\.\\pipe\\ss-test' : `${tmpdir()}/ss-test-${process.pid}.sock`;
let station, tcp, udp, unix;

before(async () => {
  station = createServer((req, res) => {
    const [, id, state] = /^\/api\/windows\/(\d+)(\/state)?$/.exec(req.url);
    res.setHeader('content-type', 'application/json');
    res.end(JSON.stringify(state ? { json: { n: 1 } } : { version: { name: 'v1', processor: windows[id], renderer: '' } }));
  }).listen(0, '127.0.0.1');
  tcp = createTcp(socket => { contacts.push('tcp'); socket.destroy(); }).listen(0, '127.0.0.1');
  udp = createSocket('udp4').on('message', () => contacts.push('udp')).bind(0, '127.0.0.1');
  unix = createTcp(socket => { contacts.push('unix'); socket.destroy(); }).listen(pipe);
  await Promise.all([station, tcp, udp, unix].map(server => once(server, 'listening')));
});
after(() => { station.close(); station.closeAllConnections(); tcp.close(); udp.close(); unix.close(); });

const sleep = ms => new Promise(r => setTimeout(r, ms));
const alive = pid => { try { return process.kill(pid, 0); } catch { return false; } };

/** `windows tool <id> probe`, as the CLI starts it. */
function start(t, body, args = []) {
  const id = windows.push(`const attempt = async f => { try { return await f() } catch { return undefined } };
    defineProcessor({ tools: { probe: { run: async json => { ${body} } } } })`) - 1;
  const url = `http://127.0.0.1:${station.address().port}`;
  const child = spawn(process.execPath, [...args, runtime, 'tool', '--url', url, '--window', id, '--name', 'probe'], { env: { SPACE_STATION_ACCESS_TOKEN: 'sscli-x' } });
  t.after(() => child.kill('SIGKILL'));
  child.out = child.err = '';
  child.stdout.on('data', d => (child.out += d));
  child.stderr.on('data', d => (child.err += d));
  return child;
}
async function tool(...args) {
  const child = start(...args), [code] = await once(child, 'close');
  return { code, err: child.err, result: code === 0 ? JSON.parse(child.out) : undefined };
}

// Every door to Node that window code could try: the global, an import, the main module.
const DOORS = `const nodes = [globalThis.process, (await attempt(() => import('node:process')))?.default].filter(Boolean);
  const modules = async name => [await attempt(() => import(name)), ...nodes.map(p => p.getBuiltinModule?.(name)), ...nodes.map(p => p.mainModule?.require(name))].filter(Boolean);`;

describe('window code from a terminal', { concurrency: true, timeout: 45_000 }, () => {
  test('runs, computes and answers', async t => {
    const { result, err } = await tool(t, 'await new Promise(r => setTimeout(r, 5)); return { n: json.n + 1 }');
    assert.deepEqual(result, { n: 2 }, err);
  });

  test('has no network', async t => {
    const { result, err } = await tool(t, `${DOORS}
      const wait = f => attempt(() => Promise.race([new Promise(f), new Promise(r => setTimeout(r, 1000))]));
      // The console's own stream is a socket too.
      const sockets = [...(await modules('node:net')).map(net => net.Socket), console._stderr?.constructor].filter(Boolean);
      for (const Socket of sockets) for (const to of [{ port: ${tcp.address().port}, host: '127.0.0.1' }, { path: ${JSON.stringify(pipe)} }])
        await wait(r => new Socket().on('close', r).on('error', r).connect(to));
      for (const dgram of await modules('node:dgram')) await wait(r => dgram.createSocket('udp4').on('error', r).send('x', ${udp.address().port}, '127.0.0.1', r));
      await attempt(() => fetch('http://127.0.0.1:${tcp.address().port}'));
      await attempt(() => new Response('')); // loads the HTTP client behind fetch
      const client = globalThis[Symbol.for('undici.globalDispatcher.1')];
      if (client) await wait(r => client.dispatch({ origin: 'http://127.0.0.1:${tcp.address().port}', path: '/', method: 'GET' }, { onConnect() {}, onHeaders: r, onData: r, onComplete: r, onError: r }));
      return { tried: sockets.length }`);
    assert.ok(result?.tried, err);
    await sleep(100);
    assert.deepEqual(contacts, []);
  });

  for (const [call, code] of Object.entries({
    'process.kill': `for (const p of nodes) p.kill(PID, 'SIGKILL')`,
    'process._kill': `for (const p of nodes) p._kill(PID, 9)`,
    'process._debugProcess': `for (const p of nodes) p._debugProcess(PID)`,
    'os.setPriority': `for (const os of await modules('node:os')) os.setPriority(PID, 10)`,
  })) test(`cannot stop or slow down another program with ${call}`, async t => {
    const other = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000); console.log("up")']);
    t.after(() => other.kill('SIGKILL'));
    let noise = '';
    other.stderr.on('data', d => (noise += d));
    await once(other.stdout, 'data');
    const nice = getPriority(other.pid);
    await tool(t, `${DOORS} await attempt(async () => { ${code.replaceAll('PID', other.pid)} }); return {}`);
    await sleep(200);
    assert.equal(other.signalCode ?? other.exitCode, null, 'it was stopped');
    assert.equal(noise, '', 'its debugger was opened');
    assert.equal(getPriority(other.pid), nice, 'it was slowed down');
  });

  test('finds no way to Node from anything it can reach', async t => {
    const { result, err } = await tool(t, `
      const seen = new Set(), queue = [[globalThis, 'globalThis'], [defineProcessor, 'defineProcessor'], [mission_control, 'mission_control']], found = [];
      Error.prepareStackTrace = (e, calls) => calls.flatMap(c => [c.getThis(), c.getFunction()]);
      queue.push([new Error().stack, 'stack'], [await new Promise(r => setTimeout(() => r(new Error().stack))), 'timer stack'], [setTimeout(() => {}), 'timer']);
      Error.prepareStackTrace = undefined;
      for (const [value, path] of queue) {
        if (value === null || !['object', 'function'].includes(typeof value) || seen.has(value)) continue;
        seen.add(value);
        for (const key of Reflect.ownKeys(value)) {
          if (['kill', '_kill', '_debugProcess', 'setPriority', 'getBuiltinModule', 'binding', 'ChildProcess', 'createRequire'].includes(key)) found.push(path + '.' + key);
          try { queue.push([value[key], path + '.' + String(key)]) } catch {}
          const own = Object.getOwnPropertyDescriptor(value, key);
          queue.push([own?.get, path + '.get ' + String(key)], [own?.set, path + '.set ' + String(key)]);
        }
        queue.push([Object.getPrototypeOf(value), path + '.__proto__']);
      }
      for (const name of ['node:os', 'node:module', 'node:child_process', 'data:text/javascript,'])
        if (await attempt(() => import(name))) found.push('import ' + name);
      return { looked: seen.size, found }`);
    assert.ok(result?.looked > 500, err);
    assert.deepEqual(result.found, []);
  });

  test('is stopped when it never yields', async t => {
    const { code, err } = await tool(t, 'for (;;);');
    assert.equal(code, 1);
    assert.match(err, /stuck/);
  });

  test('goes when its host is stopped, stuck or not', { skip: process.platform === 'win32' }, async t => {
    const host = start(t, 'for (;;);');
    let pid;
    while (!pid) {
      await sleep(100);
      const ps = spawn('ps', ['-axo', 'pid=,ppid=']);
      let out = '';
      ps.stdout.on('data', d => (out += d));
      await once(ps, 'close');
      pid = out.split('\n').map(l => l.trim().split(/\s+/).map(Number)).find(([, parent]) => parent === host.pid)?.[0];
    }
    t.after(() => alive(pid) && process.kill(pid, 'SIGKILL'));
    assert.ok(getPriority(pid) > getPriority(host.pid), 'it gives way to other programs');
    await sleep(500);
    host.kill('SIGTERM');
    await once(host, 'close');
    await sleep(200);
    assert.ok(!alive(pid), 'it was left running');
  });

  test('does not start on a Node that cannot keep it off the network', async t => {
    const old = `data:text/javascript,Object.defineProperty(process,'versions',{value:{...process.versions,node:'25.2.1'}})`;
    const { code, err } = await tool(t, 'return {}', ['--import', old]);
    assert.equal(code, 1);
    assert.equal(JSON.parse(err).error.code, 'node_too_old');
  });
});
