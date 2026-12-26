//! One handle to the three stores. Postgres (sqlx) keeps every definition, Redis stages records
//! and holds the engine lease, ClickHouse holds the records. `migrate` brings all three up to date,
//! once before an update; no copy of the server does so when it starts.

pub mod clickhouse;
pub mod flush;
pub mod lease;
pub mod stage;

use std::time::Duration;

pub use clickhouse::{ChError, Clickhouse};
pub use flush::{Flushed, Watermarks};
pub use lease::Lease;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use sqlx::PgPool;
use sqlx::migrate::Migrator;
use sqlx::postgres::PgPoolOptions;
pub use stage::Stager;

use crate::config::Config;

#[derive(Clone)]
pub struct Store {
    pub pg: PgPool,
    pub redis: ConnectionManager,
    /// For a connection that listens, which the shared one cannot.
    pub redis_client: redis::Client,
    pub ch: Clickhouse,
    pub watermarks: Watermarks,
    pub stager: Stager,
}

impl Store {
    /// Postgres and Redis are waited for, saying so: after a reboot they come up in any order.
    /// ClickHouse is not, since records can be taken in without it.
    pub async fn connect(cfg: &Config) -> Result<Store, Fault> {
        let pg = postgres(cfg).await;
        up_to_date(&pg).await?;
        let client = redis::Client::open(cfg.redis_url.as_str())?;
        // The default gives up on an answer after half a second, which a rewrite of its log can take.
        let config = ConnectionManagerConfig::new().set_response_timeout(Some(Duration::from_secs(10)));
        let redis = patiently("Redis", || ConnectionManager::new_with_config(client.clone(), config.clone())).await;
        let ch = Clickhouse::new(&cfg.clickhouse_url, &cfg.clickhouse_query_password)?;
        let (watermarks, stager) = (Watermarks::new(ch.clone()), Stager::start(redis.clone()));
        Ok(Store { pg, redis, redis_client: client, ch, watermarks, stager })
    }
}

impl Store {
    /// The time of the one clock that every copy reads, Redis'. For times that are compared with what
    /// another copy wrote.
    pub async fn now_ms(&self) -> redis::RedisResult<i64> {
        let (seconds, micros): (i64, i64) = redis::cmd("TIME").query_async(&mut self.redis.clone()).await?;
        Ok(seconds * 1000 + micros / 1000)
    }
}

type Fault = Box<dyn std::error::Error + Send + Sync>;

async fn postgres(cfg: &Config) -> PgPool {
    let pool = || PgPoolOptions::new().max_connections(cfg.database_connections).connect(&cfg.database_url);
    patiently("Postgres", pool).await
}

/// Everything `migrate` does. It only ever adds, because the version before still runs beside this
/// one, and it can run again: also the version before, on what this one left.
pub async fn migrate(cfg: &Config) -> Result<(), Fault> {
    let pg = postgres(cfg).await;
    let mut migrations = MIGRATIONS;
    migrations.set_ignore_missing(true).run(&pg).await?;
    let ch = Clickhouse::new(&cfg.clickhouse_url, &cfg.clickhouse_query_password)?;
    patiently("ClickHouse", || ch.bootstrap(&cfg.clickhouse_query_password)).await;
    Ok(())
}

const MIGRATIONS: Migrator = sqlx::migrate!("./migrations");

/// A database that is newer is fine.
async fn up_to_date(pg: &PgPool) -> Result<(), Fault> {
    let needed = MIGRATIONS.iter().map(|m| m.version).max();
    let applied = "SELECT max(version) FROM _sqlx_migrations WHERE success";
    let applied: Option<i64> = match sqlx::query_scalar(applied).fetch_one(pg).await {
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("42P01") => None, // no such table
        answer => answer?,
    };
    if applied < needed {
        let [applied, needed] = [applied, needed].map(|version| version.unwrap_or(0));
        return Err(
            format!("the database is at version {applied} and this server needs {needed}: run `migrate`").into()
        );
    }
    Ok(())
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
