//! Space Station, as a Rust crate. Everything Space Station can do is a method here; the
//! `spacestation` command is a shell over this crate and the web app is a subset of it.
//!
//! Two halves, one dependency:
//!
//! * **recording** — [`SpaceClient`] takes a table key and a JSON value per event ([`record`]),
//!   writes it to a spool on disk with a description of the system it runs on, and a background
//!   [`daemon`] ships the spool over one WebSocket.
//! * **managing** — [`Auth`] proves who you are (a session, an access token, an API key) and
//!   [`Space`] is every HTTP call, typed, synchronous, one request per method.
//!
//! The managing half is stateless: `Auth` is a value the caller builds and `Space` is a function
//! of `(url, Auth)`. Nothing here talks to Silicon Accounts: a carbon or a silicon obtains a *short-lived
//! token* from the `silicon-accounts` CLI (or the browser), [`exchange`] hands it to the backend once, and the
//! backend holds and refreshes the session. Only confirmed expiry or revocation requires signing
//! in again. The recording half keeps a spool on purpose, in the home it is given, and its
//! `flush` waits for the server's acks when this process is the one running the daemon, so a
//! one-shot program delivers before it exits. What it says about the system it can be told to
//! keep to itself ([`Builder::enrich`]). [`default_url`] and [`default_home`] are the environment's
//! answers for a program that wants those conventions.
//!
//! ```no_run
//! use space_station::{Auth, Space, SpaceClient};
//!
//! # fn main() -> Result<(), space_station::Error> {
//! let ss = SpaceClient::new("table-orders-0123456789abcdef0123456789abcdef")?;
//! ss.record(serde_json::json!({"id": "o-42", "amount": 12.5}));
//!
//! let url = space_station::default_url();
//! let auth = space_station::exchange(&url, "<what `silicon-accounts login --app spacestation -q` printed>")?;
//! let space = Space::new(url, auth)?;
//! let tables = space.tables()?;
//! let rows = space.query("SELECT count() FROM orders", &Default::default())?;
//! # Ok(()) }
//! ```
//!
//! [`record`]: SpaceClient::record

mod api;
mod auth;
mod context;
pub mod daemon;
#[doc(hidden)]
pub mod local;
mod monitor;
mod record;
pub mod settings;
mod spool;
mod types;
mod windows;

pub use space_station_shared as shared;

pub use api::Space;
pub use auth::{Auth, exchange, login};
pub use monitor::Monitor;
pub use record::{Builder, SpaceClient};
pub use types::{
    AccessToken, ApiKey, Bounds, DaemonStatus, Def, DevError, Event, Identity, Key, Kind, Notification, Overview,
    Restrict, Rows, StateMetadata, Table, TestRun, TopTable, Trigger, Version, Webhook, Window, WindowState,
};
pub use windows::WindowOutput;

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use shared::limits::{QUEUE_CAPACITY, RECORD_MAX};
use shared::wire::Code;
use uuid::Uuid;

/// Where the daemon connects unless [`default_url`] or `Builder::url` says otherwise.
pub const DEFAULT_URL: &str = shared::endpoints::BACKEND.default;

/// `$SILICON_HOME/.space-station`, else `$SPACE_STATION_HOME`, else `~/.space-station`.
pub fn default_home() -> PathBuf {
    std::env::var_os("SILICON_HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".space-station"))
        .or_else(|| std::env::var_os("SPACE_STATION_HOME").map(PathBuf::from))
        .or_else(|| std::env::home_dir().map(|home| home.join(".space-station")))
        .unwrap_or_else(|| PathBuf::from(".space-station"))
}

/// `$SILICON_SPACESTATION_BACKEND_URL`, else the address saved with `spacestation config set`, else
/// `DEFAULT_URL`. When one of them cannot be used this is the reason why instead, which nothing
/// connects to: records then wait on disk, rather than go to a server nobody chose.
pub fn default_url() -> String {
    settings::address(&shared::endpoints::BACKEND, None).unwrap_or_else(|why| why.to_string())
}

/// Everything that can go wrong, whichever half you use. `Rejected` is the server's verdict on
/// one record and `Api` its verdict on one request: branch on `code`, never on the message. A
/// confirmed `session_expired` or `unauthenticated` refusal requires signing in again. Transport
/// failures and unrecognized proxy refusals must preserve saved credentials. A `status` of 0 is a
/// refusal relayed by the local window runtime (`window_tool`), which carries the code but not
/// the HTTP status.
#[derive(Debug)]
pub enum Error {
    InvalidKey,
    SizeExceeded {
        bytes: usize,
    },
    QueueFull,
    /// A client was dropped with records in memory that the disk had refused to the end.
    Lost {
        records: usize,
    },
    Rejected {
        record_id: Uuid,
        code: Code,
        reason: String,
    },
    Io(io::Error),
    Ws(String),
    /// Space Station could not be reached, or answered something that is not its API.
    Transport(String),
    /// It answered, and said no. `code` is snake_case and stable.
    Api {
        status: u16,
        code: String,
        message: String,
    },
    /// Nothing left the machine: no credential, no `node`, a secret in the code.
    Local(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::InvalidKey => write!(f, "not a table key (expected table-<table_id>-<32 hex>)"),
            Error::SizeExceeded { bytes } => {
                write!(f, "record is {bytes} bytes, the limit is {RECORD_MAX}")
            }
            Error::QueueFull => write!(f, "{QUEUE_CAPACITY} records already wait for the disk, record dropped"),
            Error::Lost { records } => write!(f, "{records} records lost, the disk never took them"),
            Error::Rejected { record_id, code, reason } => {
                write!(f, "record {record_id} rejected as {code:?}: {reason}")
            }
            Error::Io(e) => write!(f, "io: {e}"),
            Error::Ws(e) => write!(f, "websocket: {e}"),
            Error::Transport(e) => write!(f, "{e}"),
            Error::Api { code, message, .. } => write!(f, "{code}: {message}"),
            Error::Local(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub(crate) type Hook = Arc<dyn Fn(Error) + Send + Sync>;

pub(crate) fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

/// Lock a mutex, recovering the data if a panicking thread poisoned it.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}
