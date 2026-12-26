//! Staging: how records get from every ingest connection into Redis. One task commits for all of
//! them: whatever arrived while the last script ran goes into the next one, so ten thousand
//! daemons cost Redis a few hundred calls a second, not ten thousand. A group lands whole or not
//! at all; an answer means its records survive this process. When more waits than the flusher can
//! clear, `stage` holds its callers, whose daemons keep the rest on their own disks.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use redis::aio::ConnectionManager;
use redis::{RedisResult, Script};
use tokio::sync::{Notify, Semaphore, mpsc, oneshot};
use uuid::Uuid;

use crate::news::CHANNEL;

/// The most one script carries, and the most one `staging` element holds.
const GROUP: usize = 4 << 20;
pub const BLOB: usize = 1 << 20;
/// Parsed batches waiting in this process, and rows waiting in Redis: past either, callers wait.
const IN_FLIGHT: usize = 64 << 20;
const STAGED_MAX: usize = 256 << 20;
/// Everything Redis holds, on a host of 2 GB it shares with Postgres and this process.
const REDIS_MAX: usize = 640 << 20;
/// How long a caller waits before its daemon is told to come back; daemons give up at 30 s.
const PATIENCE: Duration = Duration::from_secs(20);

/// ARGV is the two caps, the number of blobs, the blobs, then a 16-byte record id per row. Ids live
/// in one set per 100 s. Every set back to `dedup:oldest` is asked, which the flusher moves up as rows
/// land and keeps at least three sets back: a repeat is caught for five minutes and, however long
/// ClickHouse is away, until it has the first one. A group holding repeats is not staged: the
/// answer is their positions, and the caller tries again without them. `{-1}` means full;
/// with nothing left in `staging` that is the ids' doing, and the ones older than five minutes go.
/// Rows that find `staging` empty are announced: the flusher may be in another copy, and waits.
static SCRIPT: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        "local first = 4 + ARGV[3] \
         local now = math.floor(redis.call('TIME')[1] / 100) \
         local oldest = math.min(redis.call('GET', KEYS[3]) or now - 3, now - 3) \
         local used = string.match(redis.call('INFO', 'memory'), 'used_memory:(%d+)') \
         if tonumber(redis.call('GET', KEYS[2]) or 0) > tonumber(ARGV[1]) or tonumber(used) > tonumber(ARGV[2]) then \
           if redis.call('EXISTS', KEYS[1]) == 0 then \
             for set = oldest, now - 4 do redis.call('UNLINK', 'dedup:' .. set) end \
             redis.call('SET', KEYS[3], now - 3) \
           end \
           return {-1} \
         end \
         local seen = {} \
         for i = first, #ARGV, 1000 do \
           for set = oldest, now do \
             local hits = redis.call('SMISMEMBER', 'dedup:' .. set, unpack(ARGV, i, math.min(i + 999, #ARGV))) \
             for k = 1, #hits do if hits[k] == 1 then seen[#seen + 1] = i + k - 1 - first end end \
           end \
         end \
         if #seen > 0 then return seen end \
         local bytes = 0 \
         for i = 4, first - 1 do redis.call('RPUSH', KEYS[1], ARGV[i]) bytes = bytes + #ARGV[i] end \
         redis.call('INCRBY', KEYS[2], bytes) \
         if redis.call('LLEN', KEYS[1]) == first - 4 then redis.call('PUBLISH', KEYS[4], '[\"Staged\"]') end \
         for i = first, #ARGV, 1000 do \
           redis.call('SADD', 'dedup:' .. now, unpack(ARGV, i, math.min(i + 999, #ARGV))) \
         end \
         redis.call('EXPIRE', 'dedup:' .. now, 21600) \
         return seen",
    )
});

/// One record: its id and its line of `staging`.
pub struct Line {
    pub id: Uuid,
    pub json: String,
}

struct Batch {
    lines: Vec<Line>,
    done: oneshot::Sender<Result<Vec<Uuid>, String>>,
}

#[derive(Clone)]
pub struct Stager {
    batches: mpsc::UnboundedSender<Batch>,
    room: Arc<Semaphore>,
    /// Fires when rows land, for the flusher.
    pub landed: Arc<Notify>,
}

impl Stager {
    pub fn start(redis: ConnectionManager) -> Stager {
        let (batches, waiting) = mpsc::unbounded_channel();
        let landed = Arc::new(Notify::new());
        tokio::spawn(run(redis, waiting, landed.clone()));
        Stager { batches, room: Arc::new(Semaphore::new(IN_FLIGHT)), landed }
    }

    /// Stages `lines` and answers which of them were seen before; the rest are now in Redis.
    pub async fn stage(&self, lines: Vec<Line>) -> Result<Vec<Uuid>, String> {
        let bytes = lines.iter().map(|l| l.json.len()).sum::<usize>().min(IN_FLIGHT) as u32;
        let staged = async {
            let _room = self.room.acquire_many(bytes).await.map_err(|e| e.to_string())?;
            let (done, answer) = oneshot::channel();
            self.batches.send(Batch { lines, done }).map_err(|_| "the stager stopped")?;
            answer.await.map_err(|_| "the stager stopped")?
        };
        tokio::time::timeout(PATIENCE, staged).await.unwrap_or_else(|_| Err("staging is full".into()))
    }
}

async fn run(mut redis: ConnectionManager, mut waiting: mpsc::UnboundedReceiver<Batch>, landed: Arc<Notify>) {
    while let Some(first) = waiting.recv().await {
        let size = |b: &Batch| b.lines.iter().map(|l| l.json.len()).sum::<usize>();
        let (mut bytes, mut group) = (size(&first), vec![first]);
        while bytes < GROUP
            && let Ok(batch) = waiting.try_recv()
        {
            bytes += size(&batch);
            group.push(batch);
        }
        // A caller that gave up will send its records again: staging them now would only waste room.
        group.retain(|batch| !batch.done.is_closed());
        let answer = commit(&mut redis, &group).await.map_err(|e| e.to_string());
        landed.notify_one();
        match answer {
            Ok(seen) => {
                for (batch, seen) in group.into_iter().zip(seen) {
                    let _ = batch.done.send(Ok(seen));
                }
            }
            Err(e) => {
                for batch in group {
                    let _ = batch.done.send(Err(e.clone()));
                }
            }
        }
    }
}

/// Lands the group; per batch, the ids that were seen before, here or in this very group.
async fn commit(redis: &mut ConnectionManager, group: &[Batch]) -> RedisResult<Vec<Vec<Uuid>>> {
    let mut seen = vec![Vec::new(); group.len()];
    let (mut ids, mut rows) = (HashSet::new(), Vec::new());
    for (batch, lines) in group.iter().enumerate() {
        for line in &lines.lines {
            match ids.insert(line.id) {
                true => rows.push((batch, line)),
                false => seen[batch].push(line.id),
            }
        }
    }
    while !rows.is_empty() {
        let blobs = pack(rows.iter().map(|(_, line)| line.json.as_str()));
        let mut call = SCRIPT.key("staging");
        call.key("staging:bytes")
            .key("dedup:oldest")
            .key(CHANNEL)
            .arg(STAGED_MAX)
            .arg(REDIS_MAX)
            .arg(blobs.len())
            .arg(blobs);
        for (_, line) in &rows {
            call.arg(line.id.as_bytes().as_slice());
        }
        let repeats: HashSet<i64> = call.invoke_async(redis).await?;
        if repeats.is_empty() {
            break;
        }
        if repeats.contains(&-1) {
            if group.iter().all(|batch| batch.done.is_closed()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        }
        let mut position = -1;
        rows.retain(|(batch, line)| {
            position += 1;
            let repeat = repeats.contains(&position);
            if repeat {
                seen[*batch].push(line.id);
            }
            !repeat
        });
    }
    Ok(seen)
}

/// Lines joined into `staging` elements of about `BLOB` bytes.
fn pack<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut blobs: Vec<String> = Vec::new();
    for line in lines {
        match blobs.last_mut() {
            Some(blob) if blob.len() + line.len() < BLOB => {
                blob.push('\n');
                blob.push_str(line);
            }
            _ => blobs.push(line.to_owned()),
        }
    }
    blobs
}
