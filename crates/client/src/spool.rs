//! The on-disk queue, `<home>/spool/`. Every recorder appends to a file of its own, `<id>.jsonl`,
//! beside an `<id>.lock` it holds while it lives: recording is one write, and no two processes
//! share a file. Ids sort by age. The daemon reads all the files, keeps in `cursor` how far each
//! is acked, and deletes one when it is acked to the end and its recorder is gone.
//!
//! A line is whole on its own: `{"key","metadata","context","record"}`. Nothing leaves the queue
//! before the server's ack, and what the server refuses moves to `<home>/rejected.jsonl`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use space_station_shared::limits::{CONTEXTS_MAX, SPOOL_FILE_BYTES};
use space_station_shared::secrets::parse_table_key;
use space_station_shared::wire::{Code, Rejection};
use uuid::Uuid;

use crate::local::{self, open_private};
use crate::now_ms;

/// The server remembers record ids for five minutes. A record that may have been sent longer ago
/// than this goes out marked `resend`, so the server looks for it in storage first.
const RESEND_AFTER: Duration = Duration::from_secs(240);

/// One recorder's end of the queue.
pub struct Writer {
    dir: PathBuf,
    open: Option<Open>,
}

struct Open {
    id: String,
    file: File,
    len: u64,
    _held: File,
}

impl Writer {
    pub fn new(home: &Path) -> Writer {
        Writer { dir: home.join("spool"), open: None }
    }

    /// Append whole lines: with the kernel, so safe from this process dying, when it returns. A
    /// torn write is rolled back, or its file abandoned, so nothing glues.
    pub fn append(&mut self, lines: &[u8]) -> io::Result<()> {
        if self.open.as_ref().is_none_or(|open| open.len >= SPOOL_FILE_BYTES) {
            self.open = Some(self.create()?);
        }
        let Some(open) = &mut self.open else { return Ok(()) };
        if let Err(e) = open.file.write_all(lines) {
            if open.file.set_len(open.len).is_err() {
                self.open = None;
            }
            return Err(e);
        }
        open.len += lines.len() as u64;
        Ok(())
    }

    fn create(&self) -> io::Result<Open> {
        room(&self.dir)?;
        loop {
            let id = Uuid::now_v7().to_string();
            let lock = lock_path(&self.dir, &id);
            let held = open_private(&lock, OpenOptions::new().write(true).create_new(true))?;
            held.lock()?;
            // A daemon may have taken it for a dead recorder's in between.
            if lock.exists() {
                let file = open_private(&path(&self.dir, &id), OpenOptions::new().append(true).create_new(true))?;
                return Ok(Open { id, file, len: 0, _held: held });
            }
        }
    }

    pub fn is_unused(&self) -> bool {
        self.open.is_none()
    }

    /// Whether the daemon, in whichever process, has had everything in the current file acked.
    pub fn settled(&self) -> bool {
        self.open.as_ref().is_none_or(|open| cursors(&self.dir).get(&open.id).is_some_and(|pos| *pos >= open.len))
    }
}

/// What a line holds. The daemon moves these texts, it never looks inside a record.
#[derive(Deserialize)]
struct Line<'a> {
    key: &'a str,
    #[serde(borrow)]
    metadata: &'a RawValue,
    #[serde(borrow, default)]
    context: Option<&'a RawValue>,
    #[serde(borrow)]
    record: &'a RawValue,
}

#[derive(Deserialize)]
struct Stamp {
    record_id: Uuid,
    event_ts_ms: i64,
}

impl<'a> Line<'a> {
    /// Nothing a server could choke on: one bad line must not hold up a frame for ever.
    fn parse(line: &'a [u8]) -> Option<(Line<'a>, Stamp)> {
        let line: Line = serde_json::from_slice(line).ok()?;
        let stamp = serde_json::from_str(line.metadata.get()).ok()?;
        line.metadata.get().starts_with('{').then_some((line, stamp))
    }
}

/// The daemon's view of one recorder's file.
struct Queue {
    file: File,
    /// Acked up to here.
    pos: u64,
    /// Written up to here, when last looked.
    len: u64,
    synced: u64,
    /// What was there at first sight an earlier daemon may have sent, nobody knows when.
    old: u64,
    /// Up to here this daemon has sent it, first at `tried_at`.
    tried: u64,
    tried_at: (Instant, SystemTime),
}

pub struct Spool {
    home: PathBuf,
    dir: PathBuf,
    queues: BTreeMap<String, Queue>,
    unreadable: BTreeSet<String>,
    /// What went wrong while looking, for the daemon to report.
    pub trouble: Vec<io::Error>,
}

/// One frame ready to send, and what its ack will move.
pub struct Batch {
    pub id: Uuid,
    pub frame: String,
    pub count: usize,
    pub unreadable: Vec<String>,
    /// `(id, from, to)` of every file it reads.
    moves: Vec<(String, u64, u64)>,
}

impl Spool {
    /// The queue as the last daemon left it. Only the holder of the daemon's lock may.
    pub fn open(home: &Path) -> Spool {
        let dir = home.join("spool");
        for id in names(&dir, "lock") {
            when_gone(&dir, &id, || !path(&dir, &id).exists() && fs::remove_file(lock_path(&dir, &id)).is_ok());
        }
        Spool { home: home.into(), dir, queues: BTreeMap::new(), unreadable: BTreeSet::new(), trouble: Vec::new() }
    }

    /// Look for new files and new lines. A file that cannot be opened is reported once, holds up
    /// no other, and is tried again every time.
    pub fn scan(&mut self) {
        let new = |id: &String| !self.queues.contains_key(id);
        let new: Vec<String> = names(&self.dir, "jsonl").into_iter().filter(new).collect();
        let acked = if new.is_empty() { BTreeMap::new() } else { cursors(&self.dir) };
        for id in new {
            let path = path(&self.dir, &id);
            // Windows only syncs a file it may write.
            let opened = OpenOptions::new().read(true).write(true).open(&path);
            match opened.and_then(|file| Ok((file.metadata()?.len(), file))) {
                Ok((len, file)) => {
                    let pos = acked.get(&id).copied().unwrap_or(0);
                    let tried_at = (Instant::now(), SystemTime::now());
                    self.queues.insert(id, Queue { file, pos, len, synced: 0, old: len, tried: 0, tried_at });
                }
                Err(e) if self.unreadable.insert(id) => {
                    self.trouble.push(io::Error::new(e.kind(), format!("{}: {e}", path.display())));
                }
                Err(_) => {}
            }
        }
        for queue in self.queues.values_mut() {
            queue.len = queue.file.metadata().map_or(queue.len, |now| now.len());
            queue.pos = queue.pos.min(queue.len);
        }
    }

    /// Bytes not acked, as of the last look.
    pub fn waiting(&self) -> u64 {
        self.queues.values().map(|queue| queue.len - queue.pos).sum()
    }

    /// Where every file must be acked to for all of them to be delivered as they are now.
    pub fn owed(&self) -> Vec<(String, u64)> {
        self.queues.iter().filter(|(_, q)| q.pos < q.len).map(|(id, q)| (id.clone(), q.len)).collect()
    }

    /// A file that is no longer here was delivered whole.
    pub fn has_acked(&self, owed: &[(String, u64)]) -> bool {
        owed.iter().all(|(id, len)| self.queues.get(id).is_none_or(|queue| queue.pos >= *len))
    }

    /// The oldest unacked lines, any key, as one frame of at most `max` bytes or one line.
    pub fn batch(&mut self, max: usize) -> io::Result<Option<Batch>> {
        let id = Uuid::new_v4();
        let mut frame = format!("{{\"batch_id\":\"{id}\",\"records\":[");
        let (mut count, mut unreadable, mut moves) = (0, Vec::new(), Vec::new());
        let (mut contexts, mut described) = (Vec::<String>::new(), 0);
        let (mut bytes, mut resend, mut full) = (Vec::new(), false, false);
        for (id, queue) in &mut self.queues {
            if full || queue.pos == queue.len {
                continue;
            }
            let mut reader = BufReader::with_capacity(64 << 10, &queue.file);
            reader.seek(SeekFrom::Start(queue.pos))?;
            let mut end = queue.pos;
            while end < queue.len && !full {
                bytes.clear();
                let read = reader.read_until(b'\n', &mut bytes)? as u64;
                if read == 0 || !bytes.ends_with(b"\n") && !when_gone(&self.dir, id, || true) {
                    // Being written right now: the next look sees all of it.
                    queue.len = end;
                    break;
                }
                let Some((line, stamp)) = Line::parse(&bytes) else {
                    // A power cut can leave zeros where the end of a file was.
                    let text = String::from_utf8_lossy(&bytes);
                    let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
                    unreadable.extend((!text.is_empty()).then(|| text.to_string()));
                    end += read;
                    continue;
                };
                let context = line.context.map(|context| context.get());
                let known = contexts.iter().rposition(|known| Some(known.as_str()) == context);
                let fresh = context.filter(|_| known.is_none());
                let size = frame.len() + described + bytes.len() + 256;
                full = size > max || fresh.is_some() && contexts.len() == CONTEXTS_MAX;
                if full && count > 0 {
                    break;
                }
                if end < queue.old {
                    let age = now_ms() - stamp.event_ts_ms;
                    resend |= !(0..=RESEND_AFTER.as_millis() as i64).contains(&age);
                }
                if let Some(fresh) = fresh {
                    described += fresh.len() + 1;
                    contexts.push(fresh.into());
                }
                let comma = if count > 0 { "," } else { "" };
                let metadata = line.metadata.get();
                let _ =
                    write!(frame, "{comma}{{\"key\":\"{}\",\"metadata\":{}", line.key, &metadata[..metadata.len() - 1]);
                if context.is_some() {
                    let _ = write!(frame, ",\"context\":{}", known.unwrap_or(contexts.len() - 1));
                }
                let _ = write!(frame, "}},\"record\":{}}}", line.record.get());
                count += 1;
                end += read;
            }
            if end == queue.pos {
                continue;
            }
            if queue.pos >= queue.tried {
                queue.tried_at = (Instant::now(), SystemTime::now());
            }
            // Whichever clock saw more time pass: one stops while the machine sleeps, one jumps.
            let (clock, wall) = queue.tried_at;
            resend |= clock.elapsed().max(wall.elapsed().unwrap_or_default()) > RESEND_AFTER;
            queue.tried = queue.tried.max(end);
            moves.push((id.clone(), queue.pos, end));
        }
        let (contexts, now) = (contexts.join(","), now_ms());
        let _ = write!(frame, "],\"contexts\":[{contexts}],\"sent_ts_ms\":{now},\"resend\":{resend}}}");
        Ok((!moves.is_empty()).then_some(Batch { id, frame, count, unreadable, moves }))
    }

    /// Everything in `batch` is the server's now, except what it refused: that is kept aside first.
    pub fn ack(&mut self, batch: &Batch, refused: &[Rejection]) -> io::Result<()> {
        let mut aside = Vec::new();
        for line in &batch.unreadable {
            aside.push(Refused::new("unreadable", "not a line of this queue", RawValue::from_string(quote(line)?)?));
        }
        if !refused.is_empty() {
            let refused: HashMap<Uuid, &Rejection> = refused.iter().map(|r| (r.record_id, r)).collect();
            self.reread(batch, |line| {
                if let Some(why) = Line::parse(line).and_then(|(_, stamp)| refused.get(&stamp.record_id)) {
                    aside.push(Refused::new(name(why.code), &why.reason, serde_json::from_slice(line)?));
                }
                Ok(())
            })?;
        }
        set_aside(&self.home, &aside)?;
        for (id, _, to) in &batch.moves {
            if let Some(queue) = self.queues.get_mut(id) {
                queue.pos = *to;
                queue.len = queue.len.max(*to);
            }
        }
        let cursors: BTreeMap<&String, u64> = self.queues.iter().map(|(id, queue)| (id, queue.pos)).collect();
        replace(&self.dir.join("cursor"), &serde_json::to_vec(&cursors)?)
    }

    /// The verdict on every record of a frame the server refused as a whole.
    pub fn all_of(&self, batch: &Batch, code: Code) -> io::Result<Vec<Rejection>> {
        let mut refused = Vec::new();
        self.reread(batch, |line| {
            refused.extend(Line::parse(line).map(|(_, stamp)| Rejection {
                record_id: stamp.record_id,
                code,
                reason: "refused with its frame".into(),
            }));
            Ok(())
        })?;
        Ok(refused)
    }

    fn reread(&self, batch: &Batch, mut each: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        for (id, from, to) in &batch.moves {
            let Some(queue) = self.queues.get(id) else { continue };
            (&queue.file).seek(SeekFrom::Start(*from))?;
            for line in BufReader::new((&queue.file).take(to - from)).split(b'\n') {
                each(&line?)?;
            }
        }
        Ok(())
    }

    /// Delete what is delivered to the end and has nobody left to write to it.
    pub fn sweep(&mut self) {
        let dir = &self.dir;
        self.queues.retain(|id, queue| {
            let delete = || {
                let whole = queue.file.metadata().is_ok_and(|now| now.len() == queue.pos);
                let deleted = whole && fs::remove_file(path(dir, id)).or_else(|e| absent(e).map(|_| ())).is_ok();
                if deleted {
                    let _ = fs::remove_file(lock_path(dir, id));
                }
                deleted
            };
            queue.pos < queue.len || !when_gone(dir, id, delete)
        });
    }

    /// The files holding lines that are neither acked nor on the disk itself, now taken for synced.
    pub fn unsynced(&mut self) -> Vec<File> {
        let late = self.queues.values_mut().filter(|queue| queue.pos < queue.len && queue.synced < queue.len);
        late.filter_map(|queue| {
            queue.synced = queue.len;
            queue.file.try_clone().ok()
        })
        .collect()
    }
}

/// A line of `rejected.jsonl`.
#[derive(Serialize, Deserialize)]
struct Refused {
    code: String,
    reason: String,
    rejected_ts_ms: i64,
    line: Box<RawValue>,
}

impl Refused {
    fn new(code: &str, reason: &str, line: Box<RawValue>) -> Refused {
        Refused { code: code.into(), reason: reason.into(), rejected_ts_ms: now_ms(), line }
    }
}

/// Append to `rejected.jsonl`, on the disk itself when it returns.
fn set_aside(home: &Path, lines: &[Refused]) -> io::Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    let _held = hold_rejected(home)?;
    room(&home.join("spool"))?;
    let mut text = Vec::new();
    for line in lines {
        serde_json::to_writer(&mut text, line)?;
        text.push(b'\n');
    }
    let mut file = open_private(&home.join("rejected.jsonl"), OpenOptions::new().append(true).create(true))?;
    file.write_all(&text)?;
    file.sync_data()
}

/// Queue the refused records again, all of them, or with `key` only its table's and under it.
pub fn retry(home: &Path, key: Option<&str>) -> io::Result<usize> {
    let _held = hold_rejected(home)?;
    let path = home.join("rejected.jsonl");
    let (mut again, mut keep, mut count) = (String::new(), String::new(), 0);
    for text in fs::read_to_string(&path).or_else(absent)?.lines() {
        let refused = serde_json::from_str::<Refused>(text).ok();
        let line = refused.as_ref().and_then(|refused| {
            let (mut line, _) = Line::parse(refused.line.get().as_bytes())?;
            if let Some(key) = key {
                line.key = (parse_table_key(line.key) == parse_table_key(key)).then_some(key)?;
            }
            Some(line)
        });
        match line {
            Some(Line { key, metadata, context, record }) => {
                let context = context.map(|context| format!("\"context\":{context},")).unwrap_or_default();
                writeln!(again, "{{\"key\":\"{key}\",\"metadata\":{metadata},{context}\"record\":{record}}}").ok();
                count += 1;
            }
            None => keep.extend([text, "\n"]),
        }
    }
    if count > 0 {
        // In this order: a crash between the two queues them twice, under the same record ids.
        Writer::new(home).append(again.as_bytes())?;
        replace(&path, keep.as_bytes())?;
    }
    Ok(count)
}

fn hold_rejected(home: &Path) -> io::Result<File> {
    let path = make(home)?.join("rejected");
    let held = open_private(&path, OpenOptions::new().write(true).create(true).truncate(false))?;
    held.lock()?;
    Ok(held)
}

/// How many records wait for an ack, and how many the server refused.
pub fn count(home: &Path) -> io::Result<(u64, u64)> {
    let (dir, mut waiting) = (home.join("spool"), 0);
    let acked = cursors(&dir);
    for id in names(&dir, "jsonl") {
        waiting += lines(&path(&dir, &id), acked.get(&id).copied().unwrap_or(0))?;
    }
    Ok((waiting, lines(&home.join("rejected.jsonl"), 0)?))
}

fn lines(path: &Path, from: u64) -> io::Result<u64> {
    let mut file = match File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        file => file?,
    };
    file.seek(SeekFrom::Start(from))?;
    let (mut reader, mut count) = (BufReader::with_capacity(64 << 10, file), 0);
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return Ok(count);
        }
        count += chunk.iter().filter(|b| **b == b'\n').count() as u64;
        let read = chunk.len();
        reader.consume(read);
    }
}

/// Version 0.5 kept every record of the machine in `spool.jsonl`, with the last acked seq beside
/// it. Take over what it still owes, unless such a daemon is at work.
pub fn import(home: &Path) -> io::Result<()> {
    #[derive(Deserialize)]
    struct Seq {
        seq: u64,
    }
    let path = home.join("spool.jsonl");
    if !path.metadata().is_ok_and(|file| file.len() > 0) {
        return Ok(());
    }
    let Some(_held) = local::try_lock(&home.join("daemon.lock"))? else { return Ok(()) };
    let acked = fs::read_to_string(home.join("spool.cursor")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    let mut owed = Vec::new();
    for line in BufReader::new(File::open(&path)?).split(b'\n') {
        let mut line = line?;
        let old = serde_json::from_slice(&line).is_ok_and(|line: Seq| line.seq <= acked);
        if !old && !line.is_empty() {
            line.push(b'\n');
            owed.append(&mut line);
        }
    }
    if !owed.is_empty() {
        Writer::new(home).append(&owed)?;
    }
    OpenOptions::new().write(true).open(&path)?.set_len(0)
}

/// Create the queue's directory, private.
pub fn make(home: &Path) -> io::Result<PathBuf> {
    let dir = home.join("spool");
    local::private_dir(home)?;
    local::private_dir(&dir)?;
    Ok(dir)
}

/// Whether there may be records an earlier process left.
pub fn is_empty(home: &Path) -> bool {
    names(&home.join("spool"), "jsonl").is_empty()
}

/// What waits here and what was refused may take as much of the disk as they leave free.
fn room(dir: &Path) -> io::Result<()> {
    let free = local::disk(dir).map_or(u64::MAX, |(_, free)| free);
    let files = names(dir, "jsonl").into_iter().map(|id| path(dir, &id)).chain([dir.with_file_name("rejected.jsonl")]);
    let used: u64 = files.filter_map(|file| Some(file.metadata().ok()?.len())).sum();
    if used <= free {
        return Ok(());
    }
    let why = format!("undelivered records take {} MB of the disk of {}, more than is left", used >> 20, dir.display());
    Err(io::Error::new(io::ErrorKind::StorageFull, why))
}

/// `f`, if the recorder that writes `<id>.jsonl` has let go of it, while none can take its lock.
fn when_gone(dir: &Path, id: &str, f: impl FnOnce() -> bool) -> bool {
    match OpenOptions::new().write(true).open(lock_path(dir, id)) {
        Ok(lock) => lock.try_lock().is_ok() && f(),
        Err(e) => e.kind() == io::ErrorKind::NotFound && f(),
    }
}

fn path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.jsonl"))
}

fn lock_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.lock"))
}

/// The ids that have a file with this extension.
fn names(dir: &Path, extension: &str) -> Vec<String> {
    let files = fs::read_dir(dir).into_iter().flatten().filter_map(|entry| Some(entry.ok()?.path()));
    files
        .filter(|path| path.extension().is_some_and(|e| e == extension))
        .filter_map(|path| Some(path.file_stem()?.to_str()?.to_string()))
        .collect()
}

/// How far each file is acked. Without a readable answer everything goes again, marked `resend`.
fn cursors(dir: &Path) -> BTreeMap<String, u64> {
    fs::read(dir.join("cursor")).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
}

/// Replace `path` with `bytes` atomically, mode 0600.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    open_private(&tmp, OpenOptions::new().write(true).create(true).truncate(true))?.write_all(bytes)?;
    fs::rename(tmp, path)
}

fn absent(e: io::Error) -> io::Result<String> {
    if e.kind() == io::ErrorKind::NotFound { Ok(String::new()) } else { Err(e) }
}

fn quote(text: &str) -> io::Result<String> {
    Ok(serde_json::to_string(text)?)
}

/// `code` as the wire spells it.
fn name(code: Code) -> &'static str {
    match code {
        Code::Unauthorized => "unauthorized",
        Code::Duplicate => "duplicate",
        Code::SizeExceeded => "size_exceeded",
        Code::Invalid => "invalid",
        Code::BatchTooLarge => "batch_too_large",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const KEY: &str = "table-orders-0123456789abcdef0123456789abcdef";

    struct Home(PathBuf);
    impl Home {
        fn new() -> Home {
            let home = Home(std::env::temp_dir().join(format!("ss-{}", Uuid::new_v4())));
            make(&home.0).unwrap();
            home
        }
        fn spool(&self) -> Spool {
            let mut spool = Spool::open(&self.0);
            spool.scan();
            spool
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A line recorded `ago` ms ago, on a machine described as `host`.
    fn line(i: u32, ago: i64, host: &str) -> String {
        let metadata = json!({"record_id": Uuid::from_u128(i.into()), "event_ts_ms": now_ms() - ago});
        format!("{}\n", json!({"key": KEY, "metadata": metadata, "context": {"host": host}, "record": {"i": i}}))
    }

    /// The numbers of a frame's records with the host each points at, and its `resend`.
    fn sent(batch: &Batch) -> (Vec<(u64, String)>, bool) {
        let frame: Value = serde_json::from_str(&batch.frame).unwrap();
        let of = |r: &Value| {
            let host = &frame["contexts"][r["metadata"]["context"].as_u64().unwrap() as usize]["host"];
            (r["record"]["i"].as_u64().unwrap(), host.as_str().unwrap().to_string())
        };
        (frame["records"].as_array().unwrap().iter().map(of).collect(), frame["resend"] == true)
    }

    #[test]
    fn a_frame_says_each_context_once_and_an_ack_is_remembered() {
        let home = Home::new();
        let (mut one, mut two) = (Writer::new(&home.0), Writer::new(&home.0));
        one.append((line(1, 0, "a") + &line(2, 0, "b") + &line(3, 0, "a")).as_bytes()).unwrap();
        two.append(line(4, 0, "b").as_bytes()).unwrap();
        let mut spool = home.spool();
        let first = spool.batch(1).unwrap().unwrap();
        assert_eq!(sent(&first), (vec![(1, "a".into())], false), "one line however small the frame");
        spool.ack(&first, &[]).unwrap();

        let mut spool = home.spool();
        let rest = spool.batch(1 << 20).unwrap().unwrap();
        assert_eq!(sent(&rest).0, [(2, "b".into()), (3, "a".into()), (4, "b".into())]);
        assert_eq!(rest.frame.matches("host").count(), 2);
        assert!(!one.settled());
        spool.ack(&rest, &[]).unwrap();
        assert!(one.settled() && spool.waiting() == 0 && spool.batch(1 << 20).unwrap().is_none());

        drop(one);
        spool.sweep();
        assert_eq!(names(&spool.dir, "jsonl").len(), 1, "the file of a living recorder stays");
        two.append(line(5, 0, "b").as_bytes()).unwrap();
        spool.scan();
        assert_eq!(sent(&spool.batch(1 << 20).unwrap().unwrap()).0, [(5, "b".into())]);
    }

    #[test]
    fn only_what_may_have_been_sent_long_ago_is_marked_resend() {
        let home = Home::new();
        for (ago, resend) in [(1_000, false), (300_000, true), (-60_000, true)] {
            let mut writer = Writer::new(&home.0);
            writer.append(line(1, ago, "a").as_bytes()).unwrap();
            let mut spool = home.spool();
            let batch = spool.batch(1 << 20).unwrap().unwrap();
            assert_eq!(sent(&batch).1, resend, "found {ago} ms old");
            // Seen being written, a line waits for the network as long as it likes.
            spool.ack(&batch, &[]).unwrap();
            writer.append(line(2, 300_000, "a").as_bytes()).unwrap();
            spool.scan();
            assert!(!sent(&spool.batch(1 << 20).unwrap().unwrap()).1);
            drop(writer);
            spool.scan();
            let batch = spool.batch(1 << 20).unwrap().unwrap();
            spool.ack(&batch, &[]).unwrap();
            spool.sweep();
        }
    }

    #[test]
    fn a_broken_line_is_set_aside_and_a_torn_one_waits_for_its_writer() {
        let home = Home::new();
        let mut writer = Writer::new(&home.0);
        writer.append((line(1, 0, "a") + "{\"key\": nonsense\n" + &line(2, 0, "a")).as_bytes()).unwrap();
        let (start, end) = (&line(3, 0, "a")[..40], &line(4, 0, "a"));
        writer.append(start.as_bytes()).unwrap();
        let mut spool = home.spool();
        let batch = spool.batch(1 << 20).unwrap().unwrap();
        assert_eq!(sent(&batch).0, [(1, "a".into()), (2, "a".into())]);
        spool.ack(&batch, &[]).unwrap();
        spool.scan();
        assert!(spool.batch(1 << 20).unwrap().is_none());

        // The power went: the line ends in zeros, and nobody will finish it.
        writer.append(&[0; 64]).unwrap();
        drop(writer);
        Writer::new(&home.0).append(end.as_bytes()).unwrap();
        spool.scan();
        let batch = spool.batch(1 << 20).unwrap().unwrap();
        assert_eq!(sent(&batch).0, [(4, "a".into())]);
        spool.ack(&batch, &[]).unwrap();
        assert_eq!(count(&home.0).unwrap(), (0, 2));
        assert_eq!(retry(&home.0, None).unwrap(), 0, "nobody could send these");
    }

    #[test]
    fn a_refused_record_is_kept_and_goes_again_under_a_new_key() {
        let home = Home::new();
        Writer::new(&home.0).append((line(1, 0, "a") + &line(2, 0, "a")).as_bytes()).unwrap();
        let mut spool = home.spool();
        let batch = spool.batch(1 << 20).unwrap().unwrap();
        let mut refused = spool.all_of(&batch, Code::Unauthorized).unwrap();
        refused.remove(0);
        spool.ack(&batch, &refused).unwrap();
        assert_eq!(count(&home.0).unwrap(), (0, 1));

        let (other, new) = ("table-users-0123456789abcdef0123456789abcdef", KEY.replace("0123", "ffff"));
        assert_eq!(retry(&home.0, Some(other)).unwrap(), 0);
        assert_eq!(retry(&home.0, Some(&new)).unwrap(), 1);
        assert_eq!(count(&home.0).unwrap(), (1, 0));
        spool.scan();
        let batch = spool.batch(1 << 20).unwrap().unwrap();
        assert!(sent(&batch).0 == [(2, "a".into())] && batch.frame.contains(&new));
    }

    #[test]
    fn the_spool_of_version_0_5_is_taken_over_once() {
        let home = Home::new();
        let old = |seq: u32| {
            let metadata = json!({"record_id": Uuid::from_u128(seq.into()), "table_id": "orders", "event_ts_ms": 1});
            format!("{}\n", json!({"seq": seq, "key": KEY, "metadata": metadata, "record": {"i": seq}}))
        };
        fs::write(home.0.join("spool.jsonl"), old(1) + &old(2) + &old(3)).unwrap();
        fs::write(home.0.join("spool.cursor"), "1").unwrap();
        import(&home.0).unwrap();
        import(&home.0).unwrap();
        let batch = home.spool().batch(1 << 20).unwrap().unwrap();
        assert!(batch.count == 2 && batch.frame.contains("\"resend\":true") && !batch.frame.contains("\"i\":1"));
    }
}
