//! The flusher: the only place cursors are assigned. As soon as records are staged, and at most
//! once a second, it turns the head of `staging` into one `INSERT … FORMAT JSONEachRow`, survives
//! a crash through the `flushing` marker and ClickHouse's deduplication token, takes smaller bites
//! when ClickHouse is short of memory, quarantines rows it refuses in `dead`, and tells every copy
//! what landed. `Watermarks` is what everyone else reads: the last cursor a successful flush landed
//! while this process is the flusher, else `max(cursor)` from ClickHouse, re-read at most once a
//! flush interval, or what the flusher said since.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use serde_json::json;
use serde_json::value::RawValue;
use space_station_shared::limits::{CURSOR_BOOT_SHIFT, FLUSH_BYTES, FLUSH_INTERVAL_MS};
use tokio::sync::watch;
use uuid::Uuid;

use super::clickhouse::u64_of;
use super::stage::BLOB;
use super::{ChError, Clickhouse, Lease, Store};
use crate::news::{self, News};
use crate::{dev_errors, lock};

/// Rows `(from, to]` of `table` are now in ClickHouse.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Flushed {
    pub org: String,
    pub table: String,
    pub from: u64,
    pub to: u64,
}

/// Elements read from `staging` at a time; an element is up to 1 MB of lines.
const PAGE: isize = 16;
/// The smallest bite taken when ClickHouse keeps running out of memory.
const FLUSH_MIN: usize = 512 << 10;
/// Refused rows kept for a look, the newest.
const DEAD_MAX: isize = 1_000;
/// Failures of one flush before it is given up for a smaller one.
const TRIES: u32 = 3;

const INTERVAL: Duration = Duration::from_millis(FLUSH_INTERVAL_MS);
/// How often an empty `staging` is looked at all the same: a version that announces nothing may run beside this one.
const UNTOLD: Duration = Duration::from_secs(10);

/// `flushing` is written and given up only under the lease it was decided under. Whoever was frozen
/// since would otherwise mark, and later trim, records that others have staged in the meantime.
const MARK: &str = "if redis.call('GET', KEYS[1]) ~= ARGV[1] then return 0 end\n\
    if ARGV[2] == '' then redis.call('DEL', KEYS[2]) else redis.call('SET', KEYS[2], ARGV[2]) end\n\
    return 1";

/// Cleanup must be atomic: a crash after trimming staging but before clearing the marker would
/// replay the same trim against the next records, and one before the news would leave live windows
/// waiting. The identity check also makes a stale holder
/// harmless if another holder has already completed this flush or begun the next one. A flush that
/// emptied `staging` says how many seconds ago it began: what was staged before that has landed,
/// so ids older than five minutes at that point need no remembering.
const FINISH: &str = "local pending = redis.call('GET', KEYS[2])\n\
    if not pending or cjson.decode(pending).flush_id ~= ARGV[1] then return 0 end\n\
    redis.call('LTRIM', KEYS[1], ARGV[2], -1)\n\
    redis.call('DEL', KEYS[2])\n\
    if redis.call('DECRBY', KEYS[3], ARGV[3]) < 0 or redis.call('EXISTS', KEYS[1]) == 0 then\n\
      redis.call('DEL', KEYS[3])\n\
    end\n\
    if ARGV[4] ~= '' then\n\
      local oldest = math.floor((redis.call('TIME')[1] - ARGV[4]) / 100) - 3\n\
      for set = redis.call('GET', KEYS[4]) or oldest - 4, oldest - 1 do redis.call('UNLINK', 'dedup:' .. set) end\n\
      redis.call('SET', KEYS[4], oldest)\n\
    end\n\
    redis.call('PUBLISH', ARGV[5], ARGV[6])\n\
    return 1";

/// Per (org, table): the watermark, the cursor counter once this process has assigned one, and
/// when ClickHouse was last read for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mark {
    watermark: u64,
    next: Option<u64>,
    read_at: Instant,
}

impl Default for Mark {
    fn default() -> Self {
        Mark { watermark: 0, next: None, read_at: Instant::now() }
    }
}

impl Mark {
    /// The first of `n` fresh cursors. A table starts at 1; once ClickHouse holds a row for it,
    /// the counter starts at `watermark + CURSOR_BOOT_SHIFT` on its first use, so a restart
    /// leaves room for rows a previous holder landed but this read cannot see yet. There is no
    /// such room to leave above zero: a watermark of 0 is a table ClickHouse answers nothing for,
    /// which +10000 would not make any safer.
    fn reserve(&mut self, n: u64) -> u64 {
        let seed = if self.watermark == 0 { 1 } else { self.watermark + CURSOR_BOOT_SHIFT };
        let first = self.next.unwrap_or(seed);
        self.next = Some(first + n);
        first
    }
}

#[derive(Clone)]
pub struct Watermarks {
    ch: Clickhouse,
    marks: Arc<Mutex<HashMap<(String, String), Mark>>>,
    /// Set while this process is the flusher, which is the only thing that makes a mark the
    /// truth rather than a reading of ClickHouse.
    flushing: Arc<AtomicBool>,
}

impl Watermarks {
    pub fn new(ch: Clickhouse) -> Self {
        Watermarks { ch, marks: Arc::default(), flushing: Arc::default() }
    }

    /// The watermark of (org, table): what the flusher last landed while this process is the
    /// flusher, else `max(cursor)` from ClickHouse, re-read at most once a flush interval.
    pub async fn get(&self, org: &str, table: &str) -> Result<u64, ChError> {
        Ok(self.mark(org, table).await?.watermark)
    }

    async fn mark(&self, org: &str, table: &str) -> Result<Mark, ChError> {
        let key = (org.to_owned(), table.to_owned());
        let fresh =
            |m: &Mark| self.flushing.load(Relaxed) || m.read_at.elapsed().as_millis() < FLUSH_INTERVAL_MS.into();
        if let Some(mark) = lock(&self.marks).get(&key).filter(|m| fresh(m)) {
            return Ok(*mark);
        }
        let sql = "SELECT max(cursor) AS m FROM records WHERE org_id = {org:String} AND table_id = {table:String} \
                   FORMAT JSONEachRow";
        let rows = self.ch.query_admin(sql, &[("org", org), ("table", table)]).await?;
        let watermark = rows.first().and_then(|r| u64_of(&r["m"])).unwrap_or(0);
        let mut marks = lock(&self.marks);
        let mark = marks.entry(key).or_default();
        mark.watermark = mark.watermark.max(watermark);
        mark.read_at = Instant::now();
        Ok(*mark)
    }

    /// `(watermark, first cursor)` for `n` rows about to be inserted.
    async fn reserve(&self, org: &str, table: &str, n: u64) -> Result<(u64, u64), ChError> {
        self.mark(org, table).await?;
        let mut marks = lock(&self.marks);
        let mark = marks.entry((org.to_owned(), table.to_owned())).or_default();
        Ok((mark.watermark, mark.reserve(n)))
    }

    /// The flusher landed rows up to `to`.
    pub fn landed(&self, org: &str, table: &str, to: u64) {
        let mut marks = lock(&self.marks);
        let mark = marks.entry((org.to_owned(), table.to_owned())).or_default();
        (mark.watermark, mark.read_at) = (mark.watermark.max(to), Instant::now());
    }

    /// News may have been missed: ask ClickHouse again, unless this process is the one who knows.
    pub fn doubt(&self) {
        if !self.flushing.load(Relaxed) {
            lock(&self.marks).clear();
        }
    }

    /// This process took the flusher's role: start over from what ClickHouse holds, every table
    /// in one read, which re-seeds the counters. Until this succeeds nothing may be flushed.
    async fn take(&self) -> Result<(), ChError> {
        let sql = "SELECT org_id, table_id, max(cursor) AS m FROM records GROUP BY org_id, table_id FORMAT JSONEachRow";
        let rows = self.ch.query_admin(sql, &[]).await?;
        let mark = |r: &serde_json::Value| {
            let key = (r["org_id"].as_str()?.to_owned(), r["table_id"].as_str()?.to_owned());
            Some((key, Mark { watermark: u64_of(&r["m"])?, ..Mark::default() }))
        };
        *lock(&self.marks) = rows.iter().filter_map(mark).collect();
        self.flushing.store(true, Relaxed);
        Ok(())
    }

    /// The role is gone: forget everything, so the next use re-reads ClickHouse.
    fn leave(&self) {
        self.flushing.store(false, Relaxed);
        lock(&self.marks).clear();
    }
}

/// A line of `staging`, as ingest wrote it.
#[derive(Deserialize)]
struct Staged<'a> {
    org: &'a str,
    table: &'a str,
    record_id: &'a str,
    event_ts_ms: i64,
    #[serde(borrow)]
    metadata: &'a RawValue,
    #[serde(borrow)]
    record: &'a RawValue,
}

/// A line of the INSERT body: a `records` row.
#[derive(Serialize)]
struct Row<'a> {
    org_id: &'a str,
    table_id: &'a str,
    cursor: u64,
    record_id: &'a str,
    event_ts_ms: i64,
    registered_ts_ms: i64,
    metadata: &'a RawValue,
    record: &'a RawValue,
}

#[derive(Deserialize)]
struct RowHead {
    org_id: String,
    record_id: String,
    cursor: u64,
}

/// One drain, kept in Redis under `flushing` from before its INSERT until it has landed. The rows
/// stay at the head of `staging`, so this is all it takes to build the very same INSERT again.
#[derive(Serialize, Deserialize)]
struct Pending {
    flush_id: String,
    /// Elements of `staging` this covers, trimmed once landed.
    n: usize,
    now: i64,
    marks: Vec<Flushed>,
}

/// A `Pending` with its INSERT body, and what else the head of `staging` held.
struct Flush {
    pending: Pending,
    body: Bytes,
    dead: Vec<String>,
    /// Bytes of `staging` this covers.
    bytes: usize,
    /// When it was read, if it held all there was.
    drained: Option<Instant>,
}

type Fault = Box<dyn std::error::Error + Send + Sync>;

/// Drains while the lease is held; returns once `stop` is set and the in-flight flush is done.
pub async fn run(store: Store, mut lease: Lease, mut stop: watch::Receiver<bool>) {
    let mut flusher = Flusher { store, term: None, bite: FLUSH_BYTES, failures: 0 };
    while !*stop.borrow() {
        let Some(term) = lease.term() else {
            if flusher.term.take().is_some() {
                flusher.store.watermarks.leave();
            }
            tokio::select! { _ = lease.changed() => {}, _ = stop.changed() => {} }
            continue;
        };
        let started = tokio::time::Instant::now();
        let (failed, wait) = match flusher.step(term).await {
            Ok(Next::More) => continue,
            Ok(Next::Later) => (false, INTERVAL),
            Ok(Next::Told) => (false, UNTOLD),
            Err(e) => {
                tracing::warn!("flush failed, retrying: {e}");
                (true, INTERVAL)
            }
        };
        // Records that arrive after a quiet second are flushed at once.
        tokio::select! {
            _ = flusher.store.stager.landed.notified(), if !failed => {
                tokio::select! {
                    _ = tokio::time::sleep_until(started + INTERVAL) => {}
                    _ = stop.changed() => {}
                }
            }
            _ = tokio::time::sleep(wait) => {}
            _ = lease.changed() => {}
            _ = stop.changed() => {}
        }
    }
    flusher.store.watermarks.leave();
}

/// When to look at `staging` again.
enum Next {
    More,
    /// It was not empty, so what came since was not announced.
    Later,
    /// It was, and whoever puts something in says so.
    Told,
}

struct Flusher {
    store: Store,
    /// The lease under which `watermarks` were taken over.
    term: Option<Uuid>,
    /// How much to take next: `FLUSH_BYTES`, halved while ClickHouse is out of memory.
    bite: usize,
    failures: u32,
}

impl Flusher {
    /// Lands the interrupted flush if there is one, else the next bite.
    async fn step(&mut self, term: Uuid) -> Result<Next, Fault> {
        let mut redis = self.store.redis.clone();
        if self.term != Some(term) {
            self.store.watermarks.take().await?;
            self.term = Some(term);
            let waiting: usize = redis.llen("staging").await?;
            if waiting > 0 {
                tracing::info!("{waiting} staged elements were waiting for a flusher; draining them");
            }
        }
        let flush = match redis.get::<_, Option<String>>("flushing").await? {
            Some(json) => rebuild(&self.store, &json).await?,
            None => match prepare(&self.store, term, self.bite).await? {
                Some(flush) => flush,
                None => return Ok(Next::Told),
            },
        };
        let more = flush.bytes + BLOB >= self.bite;
        match land(&self.store, &flush).await {
            Ok(()) => {}
            Err(ChError::Http { message, .. }) if message.contains("MEMORY_LIMIT_EXCEEDED") => {
                self.failures += 1;
                if self.failures >= TRIES && flush.pending.n > 1 && !landed(&self.store, &flush.pending).await? {
                    self.failures = 0;
                    self.bite = (flush.bytes / 2).max(FLUSH_MIN);
                    mark(&self.store, term, "").await?;
                    tracing::warn!("ClickHouse is out of memory; flushing {} KB at a time", self.bite >> 10);
                }
                return Err(message.into());
            }
            Err(e) => return Err(e.into()),
        }
        self.failures = 0;
        self.bite = (self.bite * 2).min(FLUSH_BYTES);
        finish(&self.store, flush).await?;
        Ok(if more { Next::More } else { Next::Later })
    }
}

/// The first elements of `staging`: exactly `n` when given, else about `bytes` worth.
/// Also says whether that was all of them.
async fn head(store: &Store, n: Option<usize>, bytes: usize) -> Result<(Vec<String>, bool), Fault> {
    let (mut redis, mut lines, mut size, mut page) = (store.redis.clone(), Vec::<String>::new(), 0, PAGE);
    loop {
        let from = lines.len();
        let last = n.map_or(from as isize + page, |n| n as isize) - 1;
        let more: Vec<String> = redis.lrange("staging", from as isize, last).await?;
        let read = more.len() as isize;
        for line in more {
            if n.is_none() && size > 0 && size + line.len() > bytes {
                return Ok((lines, false));
            }
            size += line.len();
            lines.push(line);
        }
        if n.is_some() || read < page || size >= bytes {
            return Ok((lines, n.is_none() && read < page));
        }
        // Small elements: ask for as many as would fill the bite, going by the ones seen so far.
        page = ((bytes - size) * lines.len() / size.max(1)).clamp(PAGE as usize, 10_000) as isize;
    }
}

/// Takes a bite of `staging`, assigns cursors and `registered_ts_ms`, and writes `flushing`.
async fn prepare(store: &Store, term: Uuid, bite: usize) -> Result<Option<Flush>, Fault> {
    let began = Instant::now();
    let (elements, all) = head(store, None, bite).await?;
    if elements.is_empty() {
        return Ok(None);
    }
    let mut counts: BTreeMap<(&str, &str), u64> = BTreeMap::new();
    let rows = parse(&elements);
    for row in rows.iter().filter_map(|row| row.as_ref().ok()) {
        *counts.entry((row.org, row.table)).or_default() += 1;
    }
    let mut marks = Vec::with_capacity(counts.len());
    for ((org, table), count) in counts {
        let (from, first) = store.watermarks.reserve(org, table, count).await?;
        marks.push(Flushed { org: org.into(), table: table.into(), from, to: first + count - 1 });
    }
    let now = store.now_ms().await?;
    let pending = Pending { flush_id: Uuid::new_v4().to_string(), n: elements.len(), now, marks };
    let mut flush = build(pending, &elements, rows)?;
    flush.drained = all.then_some(began);
    mark(store, term, &serde_json::to_string(&flush.pending)?).await?;
    Ok(Some(flush))
}

async fn mark(store: &Store, term: Uuid, marker: &str) -> Result<(), Fault> {
    let script = redis::Script::new(MARK);
    let mut script = script.key(super::lease::KEY);
    script.key("flushing").arg(term.to_string()).arg(marker);
    match script.invoke_async(&mut store.redis.clone()).await? {
        true => Ok(()),
        false => Err("another copy has the lease now".into()),
    }
}

/// The flush a marker describes, from the elements it covers, which are still where they were. A
/// marker written before 0.6 carries its body and no time.
async fn rebuild(store: &Store, marker: &str) -> Result<Flush, Fault> {
    #[derive(Deserialize)]
    struct Old {
        flush_id: String,
        n: usize,
        body: String,
        marks: Vec<Flushed>,
    }
    if let Ok(Old { flush_id, n, body, marks }) = serde_json::from_str(marker) {
        let pending = Pending { flush_id, n, now: 0, marks };
        return Ok(Flush { pending, body: body.into(), dead: Vec::new(), bytes: 0, drained: None });
    }
    let pending: Pending = serde_json::from_str(marker)?;
    let (elements, _) = head(store, Some(pending.n), 0).await?;
    // Whoever began it may have finished it meanwhile, and these are other records.
    if store.redis.clone().get::<_, Option<String>>("flushing").await?.as_deref() != Some(marker) {
        return Err("another copy finished this flush".into());
    }
    build(pending, &elements, parse(&elements))
}

type Parsed<'a> = Vec<Result<Staged<'a>, &'a str>>;

/// Every line of every element: a row, or the text that is not one.
fn parse(elements: &[String]) -> Parsed<'_> {
    elements.iter().flat_map(|e| e.lines()).map(|line| serde_json::from_str(line).map_err(|_| line)).collect()
}

/// The INSERT body. Cursors count up to each mark's `to` in staging order, so the same marker
/// over the same elements gives the same bytes.
fn build(pending: Pending, elements: &[String], rows: Parsed) -> Result<Flush, Fault> {
    let bytes = elements.iter().map(String::len).sum();
    let mut counts: HashMap<(&str, &str), u64> = HashMap::new();
    for row in rows.iter().filter_map(|row| row.as_ref().ok()) {
        *counts.entry((row.org, row.table)).or_default() += 1;
    }
    let mut next: HashMap<(&str, &str), u64> = HashMap::with_capacity(counts.len());
    for mark in &pending.marks {
        let key = (mark.org.as_str(), mark.table.as_str());
        next.insert(key, mark.to + 1 - counts.get(&key).copied().unwrap_or(0));
    }
    let (mut body, mut dead) = (Vec::with_capacity(bytes + 64 * rows.len()), Vec::new());
    for row in rows {
        let row = match row {
            Ok(row) => row,
            Err(line) => {
                dead.push(line.to_owned());
                continue;
            }
        };
        let next = next.get_mut(&(row.org, row.table)).ok_or("the flushing marker does not match staging")?;
        let out = Row {
            org_id: row.org,
            table_id: row.table,
            cursor: *next,
            record_id: row.record_id,
            event_ts_ms: row.event_ts_ms,
            registered_ts_ms: pending.now,
            metadata: row.metadata,
            record: row.record,
        };
        *next += 1;
        serde_json::to_writer(&mut body, &out)?;
        body.push(b'\n');
    }
    Ok(Flush { pending, body: body.into(), dead, bytes, drained: None })
}

/// The INSERT; when ClickHouse refuses the block, halves of it until the bad rows stand alone.
async fn land(store: &Store, flush: &Flush) -> Result<(), ChError> {
    let id = &flush.pending.flush_id;
    if flush.body.is_empty() {
        return Ok(());
    }
    let message = match store.ch.insert(flush.body.clone(), id).await {
        Err(ChError::Http { status: 400 | 413 | 422, message }) => message,
        other => return other,
    };
    // ClickHouse quotes the row it refuses, and that is the account's: only the name goes to the log.
    let name = message.rsplit_once('(').map_or("", |(_, name)| name.trim_end_matches(')'));
    tracing::warn!("flush {id} refused ({name}), looking for the rows at fault");
    let ends: Vec<usize> = flush.body.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i + 1).collect();
    let start = |row: usize| if row == 0 { 0 } else { ends[row - 1] };
    let mut spans = halves(0, ends.len());
    while let Some((from, to)) = spans.pop() {
        let rows = flush.body.slice(start(from)..start(to));
        match store.ch.insert(rows.clone(), &format!("{id}/{from}-{to}")).await {
            Ok(()) => {}
            Err(ChError::Http { status: 400 | 413 | 422, message }) if to - from == 1 => {
                quarantine(store, &rows, id, &message).await;
            }
            Err(ChError::Http { status: 400 | 413 | 422, .. }) => spans.extend(halves(from, to)),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn halves(from: usize, to: usize) -> Vec<(usize, usize)> {
    let middle = from + (to - from) / 2;
    [(middle, to), (from, middle)].into_iter().filter(|(a, b)| a < b).collect()
}

/// A row ClickHouse refused goes to `dead`, with a `dev_errors` entry for its account.
async fn quarantine(store: &Store, line: &[u8], flush_id: &str, message: &str) {
    if let Err(e) = bury(store, line).await {
        tracing::warn!("a refused row was not kept in dead: {e}");
    }
    if let Ok(head) = serde_json::from_slice::<RowHead>(line) {
        let detail = json!({"cursor": head.cursor, "flush_id": flush_id});
        dev_errors::insert(store, &head.org_id, "flush", &head.record_id, message, detail).await;
    }
}

async fn bury(store: &Store, rows: impl redis::ToRedisArgs + Send + Sync) -> redis::RedisResult<()> {
    redis::pipe().rpush("dead", rows).ltrim("dead", -DEAD_MAX, -1).query_async(&mut store.redis.clone()).await
}

/// Is any of this flush in ClickHouse after all? Asked before giving up on its token.
async fn landed(store: &Store, pending: &Pending) -> Result<bool, ChError> {
    let Some(mark) = pending.marks.first() else { return Ok(false) };
    let sql = "SELECT 1 FROM records WHERE org_id = {org:String} AND table_id = {table:String} \
               AND cursor = {to:UInt64} LIMIT 1 FORMAT JSONEachRow";
    let params = [("org", mark.org.as_str()), ("table", mark.table.as_str()), ("to", &mark.to.to_string())];
    Ok(!store.ch.query_admin(sql, &params).await?.is_empty())
}

/// What could not be read goes to `dead`, what landed out of `staging`, and every copy hears of it.
async fn finish(store: &Store, flush: Flush) -> Result<(), Fault> {
    if !flush.dead.is_empty() {
        tracing::warn!("{} unparseable staging rows moved to dead", flush.dead.len());
        bury(store, flush.dead).await?;
    }
    let marks = flush.pending.marks;
    let news = serde_json::to_string(&[News::Flushed(marks.clone())])?;
    let ours: bool = redis::Script::new(FINISH)
        .key("staging")
        .key("flushing")
        .key("staging:bytes")
        .key("dedup:oldest")
        .arg(&flush.pending.flush_id)
        .arg(flush.pending.n)
        .arg(flush.bytes)
        .arg(flush.drained.map_or(String::new(), |at| (at.elapsed().as_secs() + 1).to_string()))
        .arg(news::CHANNEL)
        .arg(news)
        .invoke_async(&mut store.redis.clone())
        .await?;
    if ours {
        for mark in marks {
            store.watermarks.landed(&mark.org, &mark.table, mark.to);
        }
    }
    Ok(())
}
