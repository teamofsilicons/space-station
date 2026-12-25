//! Trigger fan-out. Subscriptions and notifications register `(org, table, where)` with a
//! channel; after a flush each distinct registration gets one answer for everyone who holds it.
//! Without a `where`, new rows are the answer; with one, `trigger_sql` is probed over
//! `(from, to]`. Flushes that land while probes run are folded into the next round, so a slow
//! ClickHouse makes hits later, never lost. A `where` that fails at run time is a `dev_errors`
//! row for its account, at most once a minute.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use futures_util::stream::iter;
use serde_json::json;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc::UnboundedSender;

use crate::http::AppState;
use crate::store::{ChError, Flushed};
use crate::{dev_errors, lock, sql};

/// Probes in flight: they share ClickHouse with everyone's queries.
const PROBES: usize = 2;

/// A flush `(from, to]` of `table` held a row matching `where_`.
#[derive(Debug, Clone)]
pub struct Hit {
    pub org: String,
    pub table: String,
    pub where_: Option<String>,
    pub from: u64,
    pub to: u64,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct Key {
    org: String,
    table: String,
    where_: Option<String>,
}

#[derive(Default)]
pub struct Registry {
    inner: Mutex<Inner>,
    next: AtomicU64,
}

type Senders = Vec<(u64, UnboundedSender<Hit>)>;

#[derive(Default)]
struct Inner {
    /// By (org, table), then by `where`.
    subs: HashMap<(String, String), HashMap<Option<String>, Senders>>,
    /// When a `where` was last reported to `dev_errors`.
    reported: HashMap<Key, Instant>,
}

/// A live registration; dropping it unregisters.
pub struct Registration {
    registry: Arc<Registry>,
    key: Key,
    id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut inner = lock(&self.registry.inner);
        let table = (self.key.org.clone(), self.key.table.clone());
        let Some(wheres) = inner.subs.get_mut(&table) else { return };
        if let Some(senders) = wheres.get_mut(&self.key.where_) {
            senders.retain(|(id, _)| *id != self.id);
            if senders.is_empty() {
                wheres.remove(&self.key.where_);
            }
        }
        if wheres.is_empty() {
            inner.subs.remove(&table);
        }
    }
}

impl Registry {
    pub fn register(
        self: &Arc<Self>,
        org: &str,
        table: &str,
        where_: Option<&str>,
        hit: UnboundedSender<Hit>,
    ) -> Registration {
        let key = Key { org: org.to_owned(), table: table.to_owned(), where_: where_.map(str::to_owned) };
        let id = self.next.fetch_add(1, Relaxed);
        let table = (key.org.clone(), key.table.clone());
        lock(&self.inner).subs.entry(table).or_default().entry(key.where_.clone()).or_default().push((id, hit));
        Registration { registry: self.clone(), key, id }
    }

    /// The distinct `where`s registered for each flushed table, each with what to probe.
    fn watching(&self, flushes: HashMap<(String, String), (u64, u64)>) -> Vec<(Key, u64, u64)> {
        let inner = lock(&self.inner);
        let mut keys = Vec::new();
        for ((org, table), (from, to)) in flushes {
            let key = |where_: &Option<String>| Key { org: org.clone(), table: table.clone(), where_: where_.clone() };
            let wheres = inner.subs.get(&(org.clone(), table.clone())).into_iter().flat_map(HashMap::keys);
            keys.extend(wheres.map(|w| (key(w), from, to)));
        }
        keys
    }

    fn hit(&self, key: Key, from: u64, to: u64) {
        let inner = lock(&self.inner);
        let senders = inner.subs.get(&(key.org.clone(), key.table.clone())).and_then(|w| w.get(&key.where_));
        let hit = Hit { org: key.org, table: key.table, where_: key.where_, from, to };
        for (_, sender) in senders.into_iter().flatten() {
            let _ = sender.send(hit.clone());
        }
    }
}

/// Runs the fan-out on the store's `Flushed` stream for the life of the process.
pub fn start(state: AppState) {
    tokio::spawn(async move {
        let mut flushes = state.store.flushed.subscribe();
        loop {
            let mut landed = HashMap::new();
            match flushes.recv().await {
                Ok(first) => fold(&mut landed, &first),
                Err(RecvError::Lagged(n)) => tracing::warn!("trigger fan-out skipped {n} flushes"),
                Err(RecvError::Closed) => return,
            }
            while let Ok(next) = flushes.try_recv() {
                fold(&mut landed, &next);
            }
            let keys = state.triggers.watching(landed);
            iter(keys).for_each_concurrent(PROBES, |(key, from, to)| probe(&state, key, from, to)).await;
        }
    });
}

/// One `(from, to]` per table, however many flushes it took.
fn fold(landed: &mut HashMap<(String, String), (u64, u64)>, flushes: &[Flushed]) {
    for f in flushes {
        let span = landed.entry((f.org.clone(), f.table.clone())).or_insert((f.from, f.to));
        *span = (span.0.min(f.from), span.1.max(f.to));
    }
}

async fn probe(state: &AppState, key: Key, from: u64, to: u64) {
    if key.where_.is_some() {
        let sql = match sql::trigger_sql(&key.org, &key.table, key.where_.as_deref(), from, to) {
            Ok(sql) => sql,
            Err(e) => return report(state, &key, &e.to_string()).await,
        };
        match state.store.ch.query_org(&key.org, &sql).await {
            Ok(rows) if rows.is_empty() => return,
            Ok(_) => {}
            Err(ChError::Http { message, .. }) => return report(state, &key, &message).await,
            // Nobody knows whether it matched. Asking for nothing costs less than missing it.
            Err(e) => tracing::warn!("trigger probe failed, taken as a hit: {e}"),
        }
    }
    state.triggers.hit(key, from, to);
}

/// A `dev_errors` row for the account, once a minute per `where`.
async fn report(state: &AppState, key: &Key, message: &str) {
    {
        let mut inner = lock(&state.triggers.inner);
        if inner.reported.get(key).is_some_and(|at| at.elapsed() < Duration::from_secs(60)) {
            return;
        }
        inner.reported.retain(|_, at| at.elapsed() < Duration::from_secs(60));
        inner.reported.insert(key.clone(), Instant::now());
    }
    dev_errors::insert(&state.store, &key.org, "trigger", &key.table, message, json!({"where": key.where_})).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flushes_fold_into_one_span_per_table_and_reach_who_registered() {
        let flush = |table: &str, from, to| Flushed { org: "acme".into(), table: table.into(), from, to };
        let mut landed = HashMap::new();
        fold(&mut landed, &[flush("a", 0, 5), flush("b", 2, 3)]);
        fold(&mut landed, &[flush("a", 5, 9)]);
        let registry = Arc::new(Registry::default());
        let (tx, mut hits) = tokio::sync::mpsc::unbounded_channel();
        let all = registry.register("acme", "a", None, tx.clone());
        let same = registry.register("acme", "a", None, tx.clone());
        let _elsewhere = registry.register("other", "a", None, tx);
        let mut keys = registry.watching(landed);
        assert_eq!(keys.len(), 1, "two registrations, one probe; another account's table is not theirs");
        let (key, from, to) = keys.remove(0);
        registry.hit(key.clone(), from, to);
        assert!((0..2).all(|_| hits.try_recv().is_ok_and(|h| (h.from, h.to) == (0, 9))));
        drop((all, same));
        registry.hit(key, from, to);
        assert!(hits.try_recv().is_err());
        assert_eq!(lock(&registry.inner).subs.len(), 1);
    }
}
