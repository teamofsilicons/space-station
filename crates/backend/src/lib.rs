//! The Space Station server. `App::start` boots everything on one tokio runtime — the stores,
//! Silicon Accounts, the engine lease, the flusher, the news of the other copies, the notification
//! engine and the HTTP router — and `App::stop` unwinds it in the order that loses nothing. Any number
//! of copies run side by side; what one of them holds in memory is only a copy of what a store has.
//! Each module owns one idea from docs/ARCHITECTURE.md.

#![forbid(unsafe_code)]

pub mod access;
pub mod accounts;
pub mod activity;
pub mod cache;
pub mod config;
pub mod crypto;
pub mod dev_errors;
pub mod enrich;
pub mod http;
pub mod ingest;
pub mod live;
pub mod news;
pub mod notifications;
pub mod query;
pub mod sql;
pub mod store;
pub mod tables;
pub mod tokens;
pub mod triggers;
pub mod webhooks;
pub mod windows;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use std::time::Duration;

use tokio::sync::{Semaphore, watch};
use tokio::task::JoinHandle;

use crate::config::Config;
use crate::http::{AppState, Inner};

pub struct App {
    pub addr: SocketAddr,
    server: JoinHandle<()>,
    /// The timed work, which gives the lease away when it ends.
    work: JoinHandle<()>,
    busy: Arc<Semaphore>,
    stop: watch::Sender<bool>,
    close: watch::Sender<bool>,
}

/// More than there will ever be open connections in one process.
const BUSY: u32 = 1 << 24;
/// Whoever runs this process kills it after thirty seconds.
const END_WITHIN: Duration = Duration::from_secs(25);

impl App {
    /// Connects, checks that `migrate` ran, binds `cfg.bind` and serves in the background.
    pub async fn start(cfg: Config) -> Result<App, Box<dyn std::error::Error + Send + Sync>> {
        let store = store::Store::connect(&cfg).await?;
        let accounts = accounts::Client::connect(&cfg).await?;
        let (stop_tx, stop) = watch::channel(false);
        let (close, closing) = watch::channel(false);
        let busy = Arc::new(Semaphore::new(BUSY as usize));
        let storing = Semaphore::new((cfg.database_connections as usize / 2).max(1));
        let lease = store::Lease::start(store.redis.clone());
        let state = AppState(Arc::new(Inner {
            cfg,
            store,
            accounts,
            lease,
            stop,
            closing,
            busy: busy.clone(),
            storing,
            untold: Default::default(),
            triggers: Arc::default(),
            hub: Default::default(),
            keys: Default::default(),
            visible: Default::default(),
            answers: Default::default(),
            activity: Default::default(),
            totals: Default::default(),
        }));
        let listener = listen(state.cfg.bind).await?;
        let addr = listener.local_addr()?;
        tokio::spawn(news::listen(state.clone()));
        let flusher = tokio::spawn(store::flush::run(state.store.clone(), state.lease.clone(), state.stop.clone()));
        let engine = notifications::Engine::start(state.clone());
        let mut closed = state.closing.clone();
        let server = axum::serve(listener, http::router(state.clone())).with_graceful_shutdown(async move {
            let _ = closed.changed().await;
        });
        let server = tokio::spawn(async move {
            if let Err(e) = server.await {
                tracing::error!("server stopped: {e}");
            }
        });
        let lease = state.lease.clone();
        let work = tokio::spawn(async move {
            let _ = (engine.await, flusher.await);
            lease.release().await;
        });
        tracing::info!("space station listening on {addr}");
        Ok(App { addr, server, work, busy, stop: stop_tx, close })
    }

    /// At once: `/readyz` says 503, and once the run and the flush in flight have landed another copy
    /// may have the lease. After `grace`, in which whoever sends requests here notices: accept no more,
    /// ask open sockets to connect again, and let what is in flight finish.
    pub async fn stop(self, grace: Duration) {
        self.stop.send_replace(true);
        let quiet = async {
            tokio::time::sleep(grace).await;
            self.close.send_replace(true);
            let _ = (self.server.await, self.busy.acquire_many(BUSY).await);
        };
        if tokio::time::timeout(END_WITHIN, async { tokio::join!(self.work, quiet) }).await.is_err() {
            tracing::warn!("stopped with work still in flight");
        }
    }
}

/// Binds `addr`, naming it and the reason when it cannot: `cannot listen on 0.0.0.0:8080: address
/// already in use` is what an operator starting a second instance by mistake needs to read.
pub async fn listen(addr: SocketAddr) -> Result<tokio::net::TcpListener, String> {
    tokio::net::TcpListener::bind(addr).await.map_err(|e| {
        let why = match e.kind() {
            std::io::ErrorKind::AddrInUse => "address already in use".to_owned(),
            _ => e.to_string(),
        };
        format!("cannot listen on {addr}: {why}")
    })
}

/// Lock a mutex, recovering the data if a panicking thread poisoned it.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
