//! The machine's one ingest daemon: ships what the recorders of a home put in its spool, the oldest
//! unacked lines as one in-flight batch over a WebSocket. A recorder writes the disk itself and
//! then *rings*: a connection to the daemon's socket says "there is more", a byte back "I know". Nothing polls: a
//! ring, a flush or a due ping wakes the send loop, and the WebSocket is read only for the reply
//! to what was just sent.
//!
//! Whoever holds `<home>/spool/lock` is the daemon; a `SpaceClient` becomes it when nobody is, and
//! then its `flush` waits on the same spool for the server's acks. The socket is
//! `<home>/spool.sock` when that fits a socket address, else a short path under the temp dir
//! ([`socket_path`]).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use std::{fmt, thread};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

use rustls::crypto::{CryptoProvider, ring};
use rustls::{ClientConfig, RootCertStore};
use space_station_shared::limits::BATCH_MAX;
use space_station_shared::secrets::{parse_table_key, sha256_hex};
use space_station_shared::wire::{Ack, Code};
use tungstenite::client::IntoClientRequest;
use tungstenite::{Bytes, Connector, Message, WebSocket, client_tls_with_config, stream::MaybeTlsStream};
use uuid::Uuid;

use crate::spool::{self, Spool};
use crate::{Error, Hook, local, lock};

/// An idle connection is pinged this often, so proxies keep it and a dead one is noticed.
const PING_EVERY: Duration = Duration::from_secs(20);
/// How long the server may take to connect, to ack a batch, or to answer a ping.
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the first waiting record waits for company, so a busy machine sends ten frames a
/// second and not one per record. A flush ends it early.
const LINGER: Duration = Duration::from_millis(100);
/// How often what is not delivered yet is forced from the kernel to the disk itself.
const SYNC_EVERY: Duration = Duration::from_secs(1);
/// How long a ring may go unanswered.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(1);
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// A frame that got no ack is tried again at half the size, down to this.
const BATCH_MIN: usize = 64 << 10;
/// A unix socket path must be shorter than `sun_path`: 108 bytes on Linux, 104 on macOS and the
/// BSDs. The daemon keeps its socket under the smaller of the two so one home works everywhere.
pub const SOCKET_PATH_MAX: usize = 104;
/// The daemons this process runs, by home: their spools are what a flush waits on, whichever
/// client of the home asks.
static HERE: Mutex<BTreeMap<PathBuf, Arc<Shared>>> = Mutex::new(BTreeMap::new());

#[derive(Clone)]
pub struct Config {
    pub home: PathBuf,
    pub url: String,
}

impl Default for Config {
    fn default() -> Self {
        Config { home: crate::default_home(), url: crate::default_url() }
    }
}

/// What a daemon says as it works — up, connected, sent, acked, reconnecting. The foreground
/// daemon prints it; the one inside a `SpaceClient` keeps quiet, because a library does not write
/// to its host's stderr.
type Log = Arc<dyn Fn(fmt::Arguments<'_>) + Send + Sync>;

/// What the threads of one daemon share, with the `flush` of every client of its home in this
/// process.
pub(crate) struct Shared {
    state: Mutex<State>,
    rang: Condvar,
    acked: Condvar,
}

struct State {
    spool: Spool,
    /// Somebody recorded since the last look.
    rung: bool,
    /// Something was recorded or delivered since the last sync.
    dirty: bool,
    /// Flushes waiting.
    urgent: usize,
}

impl Shared {
    pub fn ring(&self) {
        let mut state = lock(&self.state);
        (state.rung, state.dirty) = (true, true);
        self.rang.notify_all();
    }

    /// Whether everything now in the spool is acked by `deadline`.
    pub fn wait_acked(&self, deadline: Instant) -> bool {
        let mut state = lock(&self.state);
        state.spool.scan();
        let owed = state.spool.owed();
        state.urgent += 1;
        self.rang.notify_all();
        let left = deadline.saturating_duration_since(Instant::now());
        let mut state = wait_while(&self.acked, state, left, |state| !state.spool.has_acked(&owed));
        state.urgent -= 1;
        state.spool.has_acked(&owed)
    }

    /// Wait for something to send; `false` when nothing came within `PING_EVERY`.
    fn wait_ready(&self, on_error: &Hook) -> bool {
        let nothing = |state: &mut State| !state.rung && state.spool.waiting() == 0;
        let mut state = wait_while(&self.rang, lock(&self.state), PING_EVERY, nothing);
        if nothing(&mut state) {
            return false;
        }
        if state.spool.waiting() == 0 {
            state = wait_while(&self.rang, state, LINGER, |state| state.urgent == 0);
        }
        state.rung = false;
        state.spool.scan();
        let trouble = std::mem::take(&mut state.spool.trouble);
        // The hook is the caller's code, which may record or flush.
        drop(state);
        trouble.into_iter().for_each(|e| on_error(Error::Io(e)));
        true
    }

    /// Once a second while there is news: what is not delivered yet goes to the disk itself, and
    /// what is delivered goes away.
    fn tend(&self, dir: &Path, on_error: &Hook) {
        loop {
            let news = self.rang.wait_while(lock(&self.state), |state| !state.dirty);
            news.unwrap_or_else(|poisoned| poisoned.into_inner()).dirty = false;
            thread::sleep(SYNC_EVERY);
            let late = {
                let mut state = lock(&self.state);
                state.spool.scan();
                state.spool.sweep();
                state.spool.unsynced()
            };
            // A directory only opens as a file on unix, where its entries need a sync of their own.
            let dir = File::open(dir).ok().filter(|_| !late.is_empty());
            for file in late.iter().chain(&dir) {
                if let Err(e) = file.sync_data() {
                    on_error(Error::Io(e));
                }
            }
        }
    }
}

/// Sleep on `signal` while `waiting` holds, for at most `limit`.
fn wait_while<'a>(
    signal: &Condvar,
    state: MutexGuard<'a, State>,
    limit: Duration,
    waiting: impl FnMut(&mut State) -> bool,
) -> MutexGuard<'a, State> {
    signal.wait_timeout_while(state, limit, waiting).unwrap_or_else(|poisoned| poisoned.into_inner()).0
}

/// Where the daemon of `home` listens: `<home>/spool.sock` when that fits a socket address, else
/// `<temp dir>/space-station-<hash of home>.sock`, so a long `SPACE_STATION_HOME` (or `SILICON_HOME`) costs nothing
/// but the socket's location. Processes sharing a home share a temp dir, as one user's do.
pub fn socket_path(home: &Path) -> PathBuf {
    let path = home.join("spool.sock");
    if path.as_os_str().len() < SOCKET_PATH_MAX {
        return path;
    }
    std::env::temp_dir().join(format!("space-station-{}.sock", short(home)))
}

/// `home` as a name.
pub(crate) fn short(home: &Path) -> String {
    sha256_hex(&home.to_string_lossy())[..16].into()
}

/// `e`, naming the path and the limit when the path itself is what the OS refused.
fn named(path: &Path, e: io::Error) -> io::Error {
    match e.kind() {
        io::ErrorKind::InvalidInput => {
            let len = path.as_os_str().len();
            let why =
                format!("{}: {e} ({len} bytes; a unix socket path must be under {SOCKET_PATH_MAX})", path.display());
            io::Error::new(e.kind(), why)
        }
        _ => e,
    }
}

/// Whether a daemon is listening for `home`, how many of its records are not acked, and how many
/// the server refused. Answers without a credential and without a network, because all of it is
/// about this machine alone.
pub fn status(home: &Path) -> Result<crate::DaemonStatus, Error> {
    let (unacked, rejected) = spool::count(home)?;
    let (home, socket) = (home.to_path_buf(), socket_path(home));
    Ok(crate::DaemonStatus { running: UnixStream::connect(&socket).is_ok(), unacked, rejected, home, socket })
}

/// Queue the refused records of `rejected.jsonl` again — with `key`, only those of its table, and
/// under it, for a table whose key was rotated. The next daemon to look delivers them; how many.
pub fn retry(home: &Path, key: Option<&str>) -> Result<usize, Error> {
    if key.is_some_and(|key| parse_table_key(key).is_none()) {
        return Err(Error::InvalidKey);
    }
    let count = spool::retry(home, key)?;
    let _ = UnixStream::connect(socket_path(home));
    Ok(count)
}

/// Run the daemon in the foreground until the process ends, logging every event to stderr.
/// Fails when another daemon holds the lock or the home is unusable.
pub fn run(config: Config) -> Result<(), Error> {
    let taken = format!("another daemon holds {}", config.home.join("spool").join("lock").display());
    let on_error: Hook = Arc::new(|e: Error| eprintln!("spacestation daemon: {e}"));
    if !elect(&config, &on_error, Arc::new(|what| eprintln!("spacestation daemon: {what}")))? {
        return Err(io::Error::new(io::ErrorKind::AddrInUse, taken).into());
    }
    loop {
        thread::park();
    }
}

/// The daemon of `home`, when it runs in this process.
pub(crate) fn here(home: &Path) -> Option<Arc<Shared>> {
    lock(&HERE).get(home).cloned()
}

/// Tell the daemon that there are new lines, wherever it runs, and become it when nobody is.
/// `false` when the election was lost to somebody who does not listen yet, or no longer: ask again.
pub(crate) fn ring(config: &Config, on_error: &Hook) -> io::Result<bool> {
    if let Some(shared) = here(&config.home) {
        shared.ring();
        return Ok(true);
    }
    let path = socket_path(&config.home);
    match UnixStream::connect(&path) {
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
            elect(config, on_error, Arc::new(|_| {}))
        }
        Err(e) => Err(named(&path, e)),
        // The system still takes connections for a process that is dying; only a living one answers.
        Ok(mut stream) => {
            stream.set_read_timeout(Some(ANSWER_TIMEOUT))?;
            Ok(stream.read(&mut [0]).is_ok_and(|bytes| bytes == 1))
        }
    }
}

/// Take the lock and start the daemon's threads; `false` when another process holds it.
fn elect(config: &Config, on_error: &Hook, log: Log) -> io::Result<bool> {
    let dir = spool::make(&config.home)?;
    let Some(held) = local::try_lock(&dir.join("lock"))? else { return Ok(false) };
    let path = socket_path(&config.home);
    let _ = fs::remove_file(&path);
    let listener = UnixListener::bind(&path).map_err(|e| named(&path, e))?;
    local::private(&path, false)?;
    if let Err(e) = spool::import(&config.home) {
        on_error(Error::Io(e));
    }
    let state = State { spool: Spool::open(&config.home), rung: true, dirty: true, urgent: 0 };
    let shared = Arc::new(Shared { state: Mutex::new(state), rang: Condvar::new(), acked: Condvar::new() });
    lock(&HERE).insert(config.home.clone(), shared.clone());
    log(format_args!("up at {}", config.home.display()));

    let (rung, hook) = (shared.clone(), on_error.clone());
    thread::spawn(move || {
        for ring in listener.incoming() {
            match ring {
                Ok(mut stream) => {
                    rung.ring();
                    let _ = stream.write_all(b"\n");
                }
                // Out of file handles, most likely: that does not pass by asking faster.
                Err(e) => {
                    hook(Error::Io(e));
                    thread::sleep(BACKOFF_MIN);
                }
            }
        }
    });
    let (tended, hook) = (shared.clone(), on_error.clone());
    thread::spawn(move || tended.tend(&dir, &hook));
    let (config, hook) = (config.clone(), on_error.clone());
    thread::spawn(move || {
        let _held = held;
        ship(&shared, &config, &hook, &log);
    });
    Ok(true)
}

type Ws = WebSocket<MaybeTlsStream<TcpStream>>;

/// Connect, ship until the socket fails, reconnect. Forever.
fn ship(shared: &Shared, config: &Config, on_error: &Hook, log: &Log) {
    let url = ws_url(&config.url);
    let (mut backoff, mut max) = (BACKOFF_MIN, BATCH_MAX);
    loop {
        let error = match connect_ws(&url) {
            Ok(mut ws) => {
                log(format_args!("connected to {url}"));
                session(&mut ws, shared, on_error, log, &mut backoff, &mut max)
            }
            Err(e) => e,
        };
        on_error(error);
        // Give or take half: a server restart cuts every machine off at the same moment, and they
        // must not all come back at the same moment too.
        let wait = backoff.mul_f64(0.5 + Uuid::new_v4().as_u128() as f64 / u128::MAX as f64);
        log(format_args!("reconnecting in {wait:.1?}"));
        thread::sleep(wait);
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

/// `https://host` → `wss://host/api/ws/ingest`; a `ws(s)://` base only gets the path.
fn ws_url(base: &str) -> String {
    let base = base.trim_end_matches('/');
    let base = base.strip_prefix("http").map_or_else(|| base.to_string(), |rest| format!("ws{rest}"));
    format!("{base}/api/ws/ingest")
}

/// TCP with a 10 s connect timeout, then TLS and the WebSocket handshake. Every address the host
/// resolves to is tried in turn — a dual-stack `localhost` hands out `::1` first and an IPv4-only
/// server is behind it — and the error that ends the last attempt names its address.
fn connect_ws(url: &str) -> Result<Ws, Error> {
    let uri: tungstenite::http::Uri = url.parse().map_err(|e| Error::Ws(format!("{url}: {e}")))?;
    let host = uri.host().ok_or_else(|| Error::Ws(format!("{url}: no host")))?.trim_matches(['[', ']']);
    let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("wss") { 443 } else { 80 });
    let mut refused = None;
    let tcp = (host, port)
        .to_socket_addrs()?
        .find_map(|addr| {
            TcpStream::connect_timeout(&addr, Duration::from_secs(10))
                .map_err(|e| refused = Some(io::Error::new(e.kind(), format!("{addr}: {e}"))))
                .ok()
        })
        .ok_or_else(|| refused.map_or_else(|| Error::Ws(format!("{host} did not resolve")), Error::Io))?;
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(REPLY_TIMEOUT))?;
    tcp.set_write_timeout(Some(REPLY_TIMEOUT))?;
    let mut request = url.into_client_request().map_err(|e| Error::Ws(e.to_string()))?;
    // The production gateway requires a User-Agent; omit versions and device information.
    request
        .headers_mut()
        .insert(tungstenite::http::header::USER_AGENT, tungstenite::http::HeaderValue::from_static("space-station"));
    let (ws, _) = client_tls_with_config(request, tcp, None, Some(Connector::Rustls(tls()?)))
        .map_err(|e| Error::Ws(e.to_string()))?;
    Ok(ws)
}

/// The provider the app chose for its process, else ring: rustls itself panics when asked to choose
/// in an app that has two built in.
fn tls() -> Result<Arc<ClientConfig>, Error> {
    let provider = CryptoProvider::get_default().cloned().unwrap_or_else(|| Arc::new(ring::default_provider()));
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Ws(e.to_string()))?
        .with_root_certificates(RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() })
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// One connection, one exchange at a time: a batch and its ack, or on an idle connection a ping and
/// its pong. Only a finished exchange proves the server works and resets `backoff`. Returns the
/// error that ended it.
fn session(ws: &mut Ws, shared: &Shared, on_error: &Hook, log: &Log, backoff: &mut Duration, max: &mut usize) -> Error {
    loop {
        let done = match shared.wait_ready(on_error) {
            true => deliver(ws, shared, on_error, log, max),
            false => exchange(ws, Message::Ping(Bytes::new()), |m| Ok(matches!(m, Message::Pong(_)).then_some(()))),
        };
        if let Err(e) = done {
            return e;
        }
        *backoff = BACKOFF_MIN;
    }
}

/// Send `message` and read until `reply` recognises its answer.
fn exchange<T>(ws: &mut Ws, message: Message, reply: impl Fn(Message) -> Result<Option<T>, Error>) -> Result<T, Error> {
    ws.send(message).map_err(|e| Error::Ws(e.to_string()))?;
    let sent = Instant::now();
    while sent.elapsed() < REPLY_TIMEOUT {
        match ws.read() {
            Ok(Message::Close(_)) => return Err(Error::Ws("server closed the connection".into())),
            Ok(message) => {
                if let Some(answer) = reply(message)? {
                    return Ok(answer);
                }
            }
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) =>
            {
                break;
            }
            Err(e) => return Err(Error::Ws(e.to_string())),
        }
    }
    Err(Error::Ws(format!("no reply within {REPLY_TIMEOUT:?}")))
}

/// Ship the oldest unacked lines and apply their ack: duplicates are silently accepted, every other
/// rejection is reported and set aside, and the cursor moves past the whole batch.
fn deliver(ws: &mut Ws, shared: &Shared, on_error: &Hook, log: &Log, max: &mut usize) -> Result<(), Error> {
    let Some(mut batch) = lock(&shared.state).spool.batch(*max)? else { return Ok(()) };
    // Until its ack says otherwise the frame was too much for somebody on the way.
    *max = (*max / 2).max(BATCH_MIN);
    let (id, count, sent) = (batch.id, batch.count, Instant::now());
    let mut ack = Ack::ok(id);
    if count > 0 {
        // Anything but this batch's ack, such as a late one, is not the answer.
        ack = exchange(ws, Message::text(std::mem::take(&mut batch.frame)), |message| match message {
            Message::Text(text) => serde_json::from_str::<Ack>(&text)
                .map(|ack| (ack.batch_id == id).then_some(ack))
                .map_err(|_| Error::Ws(format!("unreadable ack: {text}"))),
            _ => Ok(None),
        })?;
    }
    if let Some(code) = ack.code {
        if count > 1 {
            return Err(Error::Ws(format!("a batch of {count} records was refused as {code:?}")));
        }
        ack.rejected = lock(&shared.state).spool.all_of(&batch, code)?;
    }
    ack.rejected.retain(|r| r.code != Code::Duplicate);
    let acked = {
        let mut state = lock(&shared.state);
        state.dirty = true;
        state.spool.ack(&batch, &ack.rejected)
    };
    shared.acked.notify_all();
    shared.rang.notify_all();
    acked?;
    *max = (*max * 4).min(BATCH_MAX);
    log(format_args!("batch {id}: {count} records, {} rejected, {:.0?}", ack.rejected.len(), sent.elapsed()));
    for r in ack.rejected {
        on_error(Error::Rejected { record_id: r.record_id, code: r.code, reason: r.reason });
    }
    for line in batch.unreadable {
        on_error(Error::Local(format!("an unreadable line of the spool was set aside: {line:.80}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::connect_ws;
    use std::net::TcpListener;
    use std::thread;
    use tungstenite::handshake::server::{Request, Response};

    #[test]
    #[allow(clippy::result_large_err)] // tungstenite's own callback type
    fn websocket_handshake_supplies_generic_user_agent_for_gateway_compatibility() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            tungstenite::accept_hdr(stream, |request: &Request, response: Response| {
                assert_eq!(request.headers().get("user-agent").unwrap(), "space-station");
                Ok(response)
            })
            .unwrap();
        });

        connect_ws(&format!("ws://{addr}/api/ws/ingest")).unwrap();
        server.join().unwrap();
    }

    /// Choosing the process's TLS provider belongs to the app: with two built in, rustls panics
    /// when a library leaves the choice to it, and this thread would be gone for good.
    #[test]
    fn tls_leaves_the_process_default_alone() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || drop(listener.accept()));
        assert!(connect_ws(&format!("wss://{addr}/api/ws/ingest")).is_err());
        assert!(rustls::crypto::CryptoProvider::get_default().is_none());
    }
}
