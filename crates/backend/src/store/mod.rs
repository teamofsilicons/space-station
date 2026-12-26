//! One handle to the three stores. Postgres (sqlx) keeps every definition, Redis stages records
//! and holds the engine lease, ClickHouse holds the records. `Flushed` is what the flusher
//! broadcasts once rows are queryable, a whole flush at a time.

pub mod clickhouse;
pub mod flush;
pub mod lease;
pub mod stage;

use std::sync::Arc;
use std::time::Duration;

pub use clickhouse::{ChError, Clickhouse};
pub use flush::{Flushed, Watermarks};
pub use lease::Lease;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
pub use stage::Stager;
use tokio::sync::broadcast;

use crate::config::Config;

#[derive(Clone)]
pub struct Store {
    pub pg: PgPool,
    pub redis: ConnectionManager,
    pub ch: Clickhouse,
    pub watermarks: Watermarks,
    pub flushed: broadcast::Sender<Arc<[Flushed]>>,
    pub stager: Stager,
}

impl Store {
    /// Connects to all three and runs the migrations. A store that is still starting is waited
    /// for, saying so: after a reboot they come up in any order. ClickHouse gets a moment and is
    /// then left to catch up on its own, since records can be taken in without it.
    pub async fn connect(cfg: &Config) -> Result<Store, Box<dyn std::error::Error + Send + Sync>> {
        let pg = patiently("Postgres", || PgPoolOptions::new().max_connections(16).connect(&cfg.database_url)).await;
        sqlx::migrate!("./migrations").run(&pg).await?;
        let client = redis::Client::open(cfg.redis_url.as_str())?;
        // The default gives up on an answer after half a second, which a rewrite of its log can take.
        let config = ConnectionManagerConfig::new().set_response_timeout(Some(Duration::from_secs(10)));
        let redis = patiently("Redis", || ConnectionManager::new_with_config(client.clone(), config.clone())).await;
        let ch = Clickhouse::new(&cfg.clickhouse_url, &cfg.clickhouse_query_password)?;
        let (bootstrap, password) = (ch.clone(), cfg.clickhouse_query_password.clone());
        let bootstrap = tokio::spawn(async move { patiently("ClickHouse", || bootstrap.bootstrap(&password)).await });
        let _ = tokio::time::timeout(Duration::from_secs(5), bootstrap).await;
        let (watermarks, stager) = (Watermarks::new(ch.clone()), Stager::start(redis.clone()));
        Ok(Store { pg, redis, ch, watermarks, flushed: broadcast::channel(1024).0, stager })
    }
}

/// `start` until it works, a little later each time, with a line in the log for every failure.
pub async fn patiently<T, E: std::fmt::Display, F: Future<Output = Result<T, E>>>(
    what: &str,
    start: impl Fn() -> F,
) -> T {
    let mut wait = Duration::from_secs(1);
    loop {
        match start().await {
            Ok(up) => return up,
            Err(e) => tracing::warn!("{what} is not ready, trying again in {wait:?}: {e}"),
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(15));
    }
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
