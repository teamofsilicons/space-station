//! The recording half. `SpaceClient::record` describes the moment, sanitises the value and writes
//! one line to this client's own file in the spool, before it returns: from then on the record
//! outlives the process. A thread of the client's then rings the machine's daemon, and becomes it
//! when nobody on the machine is. Nothing here waits for the network but `flush` (and `Drop`),
//! which waits for the server's acks when the daemon runs in this process — a one-shot program
//! would otherwise exit with its records unsent. Never panics; every failure is an `on_error` event.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::context::{Context, Facts};
use crate::shared::limits::{CONTEXT_MAX, QUEUE_CAPACITY};
use crate::spool::{self, Writer};
use crate::{Error, Hook, daemon, default_home, default_url, lock, now_ms, shared};

/// How long `flush` waits for acks unless `Builder::flush_timeout` says otherwise.
pub const FLUSH_TIMEOUT: Duration = Duration::from_secs(5);
/// The daemon is told of new lines at most this often.
const RING_EVERY: Duration = Duration::from_millis(50);
/// How often lines the disk refused are tried again.
const RETRY_EVERY: Duration = Duration::from_secs(1);
/// How often somebody with undelivered lines makes sure that there still is a daemon.
const WATCH_EVERY: Duration = Duration::from_secs(5);
/// Room in a context for what changes after it was measured.
const SPARE: usize = 256;
/// Counts this process's records, so a gap in what arrived can be seen.
static SEQ: AtomicU64 = AtomicU64::new(0);

/// `SpaceClient::builder(key).url(..).home(..).flush_timeout(..).on_error(..).build()`. Defaults:
/// `default_url()`, `default_home()`, 5 s, and errors printed to stderr.
pub struct Builder {
    key: String,
    home: PathBuf,
    url: String,
    flush_timeout: Duration,
    on_error: Hook,
    app: Map<String, Value>,
    own: Value,
    enrich: bool,
}

impl Builder {
    pub fn url(mut self, url: impl Into<String>) -> Self {
        self.url = url.into();
        self
    }

    pub fn home(mut self, home: impl Into<PathBuf>) -> Self {
        self.home = home.into();
        self
    }

    /// How long `flush` and `Drop` may wait for the server to ack what was recorded, when the
    /// daemon runs inside this process. With a daemon in another process they return as soon as
    /// the lines are in the spool, whatever this says.
    pub fn flush_timeout(mut self, timeout: Duration) -> Self {
        self.flush_timeout = timeout;
        self
    }

    pub fn on_error(mut self, f: impl Fn(Error) + Send + Sync + 'static) -> Self {
        self.on_error = Arc::new(f);
        self
    }

    /// What `metadata.app` calls this program, instead of its file name.
    pub fn app(mut self, name: &str, version: &str) -> Self {
        self.app = Map::from_iter([("name".into(), name.into()), ("version".into(), version.into())]);
        self
    }

    /// Fields of your own for the metadata of every record, a JSON object of at most 16 KB with
    /// everything else in it. A name the library uses too, such as `host`, is yours.
    pub fn context(mut self, own: impl serde::Serialize) -> Self {
        self.own = serde_json::to_value(own).unwrap_or_default();
        self
    }

    /// `false`, or `SPACE_STATION_ENRICH=0` in the environment: say nothing about the system, the
    /// process and the deployment. `app` and `context` still apply.
    pub fn enrich(mut self, enrich: bool) -> Self {
        self.enrich = enrich;
        self
    }

    pub fn build(self) -> Result<SpaceClient, Error> {
        let table_id = shared::secrets::parse_table_key(&self.key).ok_or(Error::InvalidKey)?;
        let Value::Object(own) = self.own else {
            return Err(Error::Local("context must be a JSON object".into()));
        };
        let home = usable(self.home, &self.on_error);
        let enrich = self.enrich && std::env::var("SPACE_STATION_ENRICH").as_deref() != Ok("0");
        let mut context = Context::new(enrich.then(|| Facts::here(&home)), self.app, own);
        let size = context.text().len();
        if size + SPARE > CONTEXT_MAX {
            return Err(Error::Local(format!("context makes {size} bytes, the limit is {}", CONTEXT_MAX - SPARE)));
        }
        // Lines an earlier process left are a reason to look for a daemon at once.
        let desk = Desk {
            writer: Writer::new(&home),
            context,
            held: Vec::new(),
            news: !spool::is_empty(&home),
            fresh: false,
            closed: false,
        };
        let recorder = Arc::new(Recorder {
            before: format!("{{\"key\":\"{}\",\"metadata\":{{\"table_id\":\"{table_id}\",\"record_id\":\"", self.key),
            config: daemon::Config { home, url: self.url },
            on_error: self.on_error,
            desk: Mutex::new(desk),
            bell: Condvar::new(),
        });
        let ringer = recorder.clone();
        std::thread::spawn(move || ringer.run());
        Ok(SpaceClient { recorder, flush_timeout: self.flush_timeout })
    }
}

/// `home` if its spool can be written to. If not, a place in the temp directory, loudly: records
/// there still outlive the process, though perhaps not the machine.
fn usable(home: PathBuf, on_error: &Hook) -> PathBuf {
    let writable = |home: &PathBuf| spool::make(home).and_then(|dir| crate::local::try_lock(&dir.join("rejected")));
    let Err(e) = writable(&home) else { return home };
    let instead = std::env::temp_dir().join(format!("space-station-{}", daemon::short(&home)));
    let why = format!("{} cannot be used ({e}), so records are kept in {}", home.display(), instead.display());
    on_error(io::Error::new(e.kind(), why).into());
    if let Err(e) = writable(&instead) {
        on_error(io::Error::new(e.kind(), format!("nor can {}: {e}", instead.display())).into());
    }
    instead
}

/// One table key. Share it behind an `Arc`; `Drop` flushes.
pub struct SpaceClient {
    recorder: Arc<Recorder>,
    flush_timeout: Duration,
}

impl SpaceClient {
    pub fn new(table_key: &str) -> Result<SpaceClient, Error> {
        Self::builder(table_key).build()
    }

    pub fn builder(table_key: &str) -> Builder {
        Builder {
            key: table_key.into(),
            home: default_home(),
            url: default_url(),
            flush_timeout: FLUSH_TIMEOUT,
            on_error: Arc::new(|e: Error| eprintln!("space-station: {e}")),
            app: Map::new(),
            own: json!({}),
            enrich: true,
        }
    }

    /// Keep one record. When this returns the record is in the spool and survives the process,
    /// or the reason why not was reported.
    pub fn record(&self, value: impl serde::Serialize) {
        if let Err(e) = self.recorder.record(value) {
            (self.recorder.on_error)(e);
        }
    }

    /// Block until everything recorded so far has been acked by the server — when the daemon
    /// runs in this process — or is in the spool of the daemon another process runs, which
    /// outlives this one; `true` when that happened within `flush_timeout`. `false` means the
    /// lines are spooled at best and the next daemon on the machine ships them.
    pub fn flush(&self) -> bool {
        let deadline = Instant::now() + self.flush_timeout;
        lock(&self.recorder.desk).fresh = false;
        while !self.recorder.is_heard() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(RING_EVERY);
        }
        daemon::here(&self.recorder.config.home).is_none_or(|daemon| daemon.wait_acked(deadline))
    }
}

impl Drop for SpaceClient {
    fn drop(&mut self) {
        // Who flushed and was told `false` does not want to wait for the same again.
        if lock(&self.recorder.desk).fresh {
            self.flush();
        }
        let mut desk = lock(&self.recorder.desk);
        desk.closed = true;
        self.recorder.bell.notify_one();
        if !desk.write_held() {
            let records = desk.held.len();
            drop(desk);
            (self.recorder.on_error)(Error::Lost { records });
        }
    }
}

/// What a client shares with its thread.
struct Recorder {
    /// Every line up to its record id.
    before: String,
    config: daemon::Config,
    on_error: Hook,
    desk: Mutex<Desk>,
    bell: Condvar,
}

struct Desk {
    writer: Writer,
    context: Context,
    /// Lines the disk refused.
    held: Vec<String>,
    /// The daemon does not know of the latest lines.
    news: bool,
    /// There are lines no flush has waited for.
    fresh: bool,
    closed: bool,
}

impl Recorder {
    fn record(&self, value: impl serde::Serialize) -> Result<(), Error> {
        let mut record = serde_json::to_value(value).map_err(io::Error::from)?;
        if !record.is_object() {
            return Err(Error::Local("record must be a JSON object".into()));
        }
        shared::sanitize::record(&mut record).map_err(|e| Error::SizeExceeded { bytes: e.bytes })?;
        let (id, before) = (Uuid::new_v4(), &self.before);

        let mut desk = lock(&self.desk);
        let (now, seq) = (now_ms(), SEQ.fetch_add(1, Relaxed));
        let context = desk.context.text();
        let line = format!(
            "{before}{id}\",\"event_ts_ms\":{now},\"seq\":{seq}}},\"context\":{context},\"record\":{record}}}\n"
        );
        desk.fresh = true;
        desk.keep(line)?;
        if !std::mem::replace(&mut desk.news, true) {
            self.bell.notify_one();
        }
        Ok(())
    }

    /// Whether every line is in the spool and a daemon knows. With no lines there is no need of one.
    fn is_heard(&self) -> bool {
        let mut desk = lock(&self.desk);
        let (written, unused) = (desk.write_held(), desk.writer.is_unused());
        drop(desk);
        written && (unused || daemon::ring(&self.config, &self.on_error).is_ok_and(|heard| heard))
    }

    /// Ring the daemon after new lines, try the disk again while it refuses some, and look after
    /// the daemon while some are not delivered. With nothing to do this sleeps.
    fn run(&self) {
        let mut failing = false;
        loop {
            let mut desk = lock(&self.desk);
            let patience = match () {
                () if !desk.held.is_empty() => RETRY_EVERY,
                () if !desk.writer.settled() => WATCH_EVERY,
                () => Duration::MAX,
            };
            let quiet = |desk: &mut Desk| !desk.news && !desk.closed;
            desk = self.bell.wait_timeout_while(desk, patience, quiet).unwrap_or_else(|e| e.into_inner()).0;
            if desk.closed {
                return;
            }
            desk.write_held();
            desk.news = false;
            drop(desk);
            match daemon::ring(&self.config, &self.on_error) {
                Ok(heard) => {
                    lock(&self.desk).news |= !heard;
                    failing = false;
                }
                // Once is enough to say it.
                Err(e) if !std::mem::replace(&mut failing, true) => (self.on_error)(Error::Io(e)),
                Err(_) => {}
            }
            std::thread::sleep(if failing { RETRY_EVERY } else { RING_EVERY });
        }
    }
}

impl Desk {
    /// Put a line in the spool, or keep it in memory for a disk that refuses it, for as long as
    /// there is room.
    fn keep(&mut self, line: String) -> Result<(), Error> {
        if self.held.len() >= QUEUE_CAPACITY {
            return Err(Error::QueueFull);
        }
        if !self.held.is_empty() {
            self.held.push(line);
            return Ok(());
        }
        self.writer.append(line.as_bytes()).map_err(|e| {
            self.held.push(line);
            io::Error::new(e.kind(), format!("the spool takes no records, keeping them in memory: {e}")).into()
        })
    }

    /// Whether nothing waits for the disk any more.
    fn write_held(&mut self) -> bool {
        if !self.held.is_empty() && self.writer.append(self.held.concat().as_bytes()).is_ok() {
            self.held.clear();
        }
        self.held.is_empty()
    }
}
