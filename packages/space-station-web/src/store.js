// Every event is on this device before it goes anywhere, and leaves it only when Space Station has
// it. IndexedDB is the store. What IndexedDB has not confirmed yet (`dirty`) can also be written to
// localStorage at once, as this page's journal: that covers a closing page, whose database writes
// may never finish, and browsers without IndexedDB. A later page adopts the journals it finds.
//
// A row is {key, at, table, metadata, record, context, tried?, parked?}; record and context are
// JSON text as it goes on the wire, so any version of this package can send any other's rows.
// Keys sort in sending order: `a` explicit events, `b` automatic ones, `p` + key is parked.
// They end in the row's size, so the keys alone say how full the store is.

import { PREFIX, uuid } from './util.js';

const DEDUP_MS = 240e3; // Space Station itself recognises a repeated id for 300 s
const PARK_MS = 3600e3;
const PARK_MAX_MS = 7 * 86400e3;
const JOURNAL_MAX = 1024 * 1024; // the host app needs localStorage too
const JOURNALS = `${PREFIX}journal:`;

const sizeOf = (key) => Number(key.split(':')[1]) || 0;
const byKey = (a, b) => (a.key < b.key ? -1 : 1);
const isExplicit = (key) => /^p?a/.test(key);
/** Tried so long ago that only a look in the database can tell whether it arrived. */
export const isStale = (row, now = Date.now()) => row.tried !== undefined && !(now - row.tried >= 0 && now - row.tried < DEDUP_MS);

/** Which keys go to make room: automatic events before explicit ones, the oldest first. */
export function evict(keys, maxEvents, maxBytes) {
  let bytes = keys.reduce((sum, key) => sum + sizeOf(key), 0);
  let count = keys.length;
  if (count <= maxEvents && bytes <= maxBytes) return [];
  const order = [...keys].sort((a, b) => isExplicit(a) - isExplicit(b) || (a < b ? -1 : 1));
  return order.filter((key) => {
    if (count <= maxEvents * 0.9 && bytes <= maxBytes * 0.9) return false;
    count -= 1;
    bytes -= sizeOf(key);
    return true;
  });
}

export function createStore({ maxEvents, maxBytes, onLoss }) {
  const journal = JOURNALS + uuid();
  const dirty = new Map();
  const mine = new Map(); // this page's latest rows, for the last request of a closing page
  let journaled = false;
  let asleep = false; // closed, and perhaps kept in the back/forward cache
  let database;
  let opening;
  let failures = 0;
  let writing;
  let pausing;
  let unchecked = Infinity;

  const open = () => (opening ??= connect().finally(() => { opening = undefined; }));
  function connect() {
    return new Promise((resolve) => {
      const giveUp = setTimeout(resolve, 3000); // Safari can leave this request unanswered
      const attempt = (version) => {
        const request = indexedDB.open('space-station', version);
        request.onupgradeneeded = () => request.result.createObjectStore('events', { keyPath: 'key' });
        // A newer version of this package may have upgraded the store: then take it as it is.
        request.onerror = () => (version ? attempt() : resolve());
        request.onsuccess = () => {
          clearTimeout(giveUp);
          database = request.result;
          database.onclose = database.onversionchange = close;
          resolve();
        };
      };
      try { attempt(1); } catch { resolve(); }
    });
  }
  function close() {
    database?.close();
    database = undefined;
  }

  /** One transaction; resolves with what `work` passed to `done` once the disk has it. */
  function transact(work, retry = true) {
    if (!database) {
      if (failures > 2) return Promise.reject(new Error('no IndexedDB'));
      return open().then(() => {
        if (database) return transact(work, false);
        failures += 1;
        throw new Error('no IndexedDB');
      });
    }
    return new Promise((resolve, reject) => {
      let result;
      const transaction = database.transaction('events', 'readwrite', { durability: 'relaxed' });
      transaction.oncomplete = () => resolve(result);
      transaction.onabort = () => reject(transaction.error);
      work(transaction.objectStore('events'), (value) => { result = value; });
    }).catch((error) => {
      if (error?.name === 'QuotaExceededError') throw error;
      close(); // browsers drop connections of pages in the background
      if (retry) return transact(work, false);
      failures += 1;
      throw error;
    });
  }

  /** Writes the unconfirmed rows to localStorage, synchronously. Returns whether all of them fit. */
  function stash() {
    let size = 0;
    const rows = [...dirty.values()].sort(byKey).filter((row) => (size += sizeOf(row.key)) < JOURNAL_MAX);
    for (let count = rows.length; ; count >>= 1) {
      try {
        if (count) localStorage.setItem(journal, JSON.stringify(rows.slice(0, count)));
        else localStorage.removeItem(journal);
        journaled = count > 0;
        return count === dirty.size;
      } catch { if (!count) return false; }
    }
  }

  function add(row) {
    // The app's own `pagehide` handler may run after ours. Another page may send this row before
    // this one wakes, so it counts as tried.
    if (asleep) row = { tried: Date.now(), ...row };
    dirty.set(row.key, row);
    mine.set(row.key, row);
    for (const [key, { at }] of mine) if (Date.now() - at > DEDUP_MS - 40e3) mine.delete(key); else break;
    if (dirty.size % 100 === 0) {
      const lost = evict([...dirty.keys()], maxEvents, maxBytes);
      lost.forEach((key) => dirty.delete(key));
      if (lost.length) onLoss('storage_full', lost.length);
    }
    // Without IndexedDB every write is the whole journal, so then they wait for each other.
    if (asleep) stash();
    else if (failures > 2) pausing ??= setTimeout(() => { pausing = undefined; commit(); }, 200);
    else queueMicrotask(commit);
  }

  /** Moves the unconfirmed rows into IndexedDB, 100 at a time. True once every row is on disk. */
  function commit() {
    if (asleep) return Promise.resolve(false);
    return (writing ??= write().finally(() => { writing = undefined; }));
  }
  async function write() {
    let mayTrim = true;
    while (dirty.size && !asleep) {
      const rows = [...dirty.values()].slice(0, 100);
      try {
        await transact((events) => {
          rows.forEach((row) => events.put(row));
          events.transaction.commit?.(); // rather than when this page gets round to it
        });
      } catch (error) {
        if (error?.name === 'QuotaExceededError' && mayTrim) {
          mayTrim = false;
          if (await trim(0.5)) continue;
        }
        return stash();
      }
      for (const row of rows) if (dirty.get(row.key) === row) dirty.delete(row.key);
      if (journaled) stash();
      unchecked += rows.length;
      if (unchecked > maxEvents / 20) { unchecked = 0; await trim(); }
    }
    return !dirty.size;
  }

  /** Keeps the store within its limits, or, when the disk is full, within a share of what it holds. */
  async function trim(share) {
    const lost = await transact((events, done) => {
      events.getAllKeys().onsuccess = ({ target }) => {
        const keys = target.result;
        const limits = share ? [keys.length * share, keys.reduce((sum, key) => sum + sizeOf(key), 0) * share] : [maxEvents, maxBytes];
        const out = evict(keys, ...limits);
        out.forEach((key) => events.delete(key));
        done(out.length);
      };
    }).catch(() => 0);
    if (lost) onLoss('storage_full', lost);
    return lost;
  }

  /** Takes over what closed pages left in localStorage. Call it holding the lock. */
  async function adopt() {
    let names = [];
    try { names = Object.keys(localStorage).filter((name) => name.startsWith(JOURNALS) && name !== journal); } catch { /* blocked */ }
    for (const name of names) {
      const text = localStorage.getItem(name);
      try { for (const row of JSON.parse(text)) if (!dirty.has(row.key)) dirty.set(row.key, { tried: Date.now(), ...row }); } catch { /* cut short by a crash */ }
      if (await commit() && localStorage.getItem(name) === text) localStorage.removeItem(name);
    }
  }

  /** The next rows to send, marked as tried on disk first, so that no crash can hide an attempt.
   *  Stale rows travel apart from fresh ones: they cost Space Station a lookup. */
  async function take(count, bytes) {
    const now = Date.now();
    let total = 0;
    const fits = (key, i) => (total += sizeOf(key)) <= bytes || i === 0;
    const choose = (rows, save) => {
      const chosen = rows.filter((row) => isStale(row, now) === isStale(rows[0], now));
      return chosen.map((row) => {
        if (row.tried !== undefined) return row;
        const marked = { ...row, tried: now };
        save(marked);
        return marked;
      });
    };
    const stored = await transact((events, done) => {
      events.getAllKeys(IDBKeyRange.upperBound('c'), count).onsuccess = ({ target: { result } }) => {
        const keys = result.filter(fits);
        if (!keys.length) return done([]);
        events.getAll(IDBKeyRange.upperBound(keys.at(-1))).onsuccess = ({ target }) => done(choose(target.result, (row) => events.put(row)));
      };
    }).catch(() => []);
    if (stored.length || !dirty.size) return stored;
    // IndexedDB takes nothing: send from memory, with localStorage as the record of the attempt.
    const rows = [...dirty.values()].sort(byKey).slice(0, count).filter((row, i) => fits(row.key, i));
    const chosen = choose(rows, (row) => dirty.set(row.key, row));
    stash();
    return chosen;
  }

  /** Forgets rows Space Station has; parks refused ones, to be tried again hourly for a week. */
  async function settle(delivered, refused = []) {
    for (const { key } of [...delivered, ...refused]) { dirty.delete(key); mine.delete(key); }
    if (journaled) stash();
    try {
      await transact((events) => {
        for (const { key } of [...delivered, ...refused]) events.delete(key);
        for (const row of refused) events.put({ ...row, key: `p${row.key}`, parked: Date.now() });
      });
    } catch { if (refused.length) onLoss('refused', refused.length); }
  }

  /** Gives parked rows another chance, and gives up on those a week old. */
  async function unpark() {
    const lost = await transact((events, done) => {
      let old = 0;
      events.openCursor(IDBKeyRange.bound('p', 'q')).onsuccess = ({ target: { result: cursor } }) => {
        if (!cursor) return done(old);
        const { parked, ...row } = cursor.value;
        if (Math.abs(Date.now() - parked) > PARK_MS) {
          cursor.delete();
          if (Date.now() - row.at > PARK_MAX_MS) old += 1;
          else events.put({ ...row, key: row.key.slice(1) });
        }
        cursor.continue();
      };
    }).catch(() => 0);
    if (lost) onLoss('refused', lost);
  }

  return {
    add,
    commit,
    adopt,
    take,
    settle,
    unpark,
    /** For a page that is hidden or closing: `rows` are being sent now, and everything unconfirmed is
     *  journaled. A closing page leaves IndexedDB alone, because an answer that finds the page
     *  asleep would evict it from the back/forward cache. */
    leave(rows, closing) {
      const now = Date.now();
      for (const row of new Set([...rows, ...dirty.values()])) dirty.set(row.key, { tried: now, ...row });
      const safe = !dirty.size || stash();
      if (closing) { asleep = safe; close(); }
      commit();
    },
    wake() {
      asleep = false;
      commit();
    },
    recent: () => [...mine.values()],
    /** How many rows wait to be sent; parked ones do not count. */
    count: () => transact((events, done) => { events.count(IDBKeyRange.upperBound('c')).onsuccess = ({ target }) => done(target.result || dirty.size); }).catch(() => dirty.size),
    async clear() {
      dirty.clear();
      mine.clear();
      try { for (const name of Object.keys(localStorage)) if (name.startsWith(JOURNALS)) localStorage.removeItem(name); } catch { /* blocked */ }
      await transact((events) => events.clear()).catch(() => {});
    },
  };
}
