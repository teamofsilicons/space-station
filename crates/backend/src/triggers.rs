//! Trigger fan-out. Subscriptions and notifications register `(org, table, where)` with a
//! channel; after a flush, by whichever copy, each distinct registration gets one answer for everyone
//! in this process who holds it.
//! Without a `where`, new rows are the answer; with one, `trigger_sql` is probed over
//! `(from, to]`. Accounts are answered side by side, each one probe at a time, so a slow `where`
//! holds up its own account only. Flushes that land while probes run are folded into the account's
//! next round, so a slow ClickHouse makes hits later, never lost. A `where` that fails at run time
//! is a `dev_errors` row for its account, at most once a minute.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::sync::Semaphore;
use tokio::sync::mpsc::UnboundedSender;

use crate::http::AppState;
use crate::store::{ChError, Flushed};
use crate::{dev_errors, lock, sql};

/// Probes in flight, one of any account: they share ClickHouse with everyone's queries.
static PROBES: Semaphore = Semaphore::const_new(2);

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
/// What landed and is not answered yet, by account and table.
type Landed = HashMap<String, HashMap<String, (u64, u64)>>;

#[derive(Default)]
struct Inner {
    /// By (org, table), then by `where`.
    subs: HashMap<(String, String), HashMap<Option<String>, Senders>>,
    /// Holds an account for as long as someone is answering it.
    landed: Landed,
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

    /// The distinct `where`s to answer for what has landed for `org` since the last round, each with
    /// what to probe; `None` ends the rounds.
    fn round(&self, org: &str) -> Option<Vec<(Key, u64, u64)>> {
        let mut inner = lock(&self.inner);
        let tables = std::mem::take(inner.landed.get_mut(org)?);
        if tables.is_empty() {
            inner.landed.remove(org);
            return None;
        }
        let mut keys = Vec::new();
        for (table, (from, to)) in tables {
            let key = |where_: &Option<String>| Key { org: org.into(), table: table.clone(), where_: where_.clone() };
            let wheres = inner.subs.get(&(org.to_owned(), table.clone())).into_iter().flat_map(HashMap::keys);
            keys.extend(wheres.map(|w| (key(w), from, to)));
        }
        keys.sort_by_key(|(key, ..)| key.where_.is_some()); // those without one need no probe
        Some(keys)
    }

    /// Something may have landed unheard: everybody who registered looks, as after a hit.
    pub fn look_again(&self) {
        let each = |((org, table), wheres): (&(String, String), &HashMap<Option<String>, Senders>)| {
            let key = |where_: &Option<String>| Key { org: org.clone(), table: table.clone(), where_: where_.clone() };
            wheres.keys().map(key).collect::<Vec<_>>()
        };
        let keys: Vec<Key> = lock(&self.inner).subs.iter().flat_map(each).collect();
        for key in keys {
            self.hit(key, 0, 0);
        }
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

/// A flush landed, here or in another copy. Whoever is told of it reads up to it at once, so the
/// watermarks go first.
pub fn landed(state: &AppState, flushes: &[Flushed]) {
    for f in flushes {
        state.store.watermarks.landed(&f.org, &f.table, f.to);
    }
    let idle = fold(&mut lock(&state.triggers.inner).landed, flushes);
    for org in idle {
        tokio::spawn(answer(state.clone(), org));
    }
}

/// One `(from, to]` per table, however many flushes it took. Returns the accounts that had nothing
/// waiting, which nobody is answering.
fn fold(landed: &mut Landed, flushes: &[Flushed]) -> Vec<String> {
    let mut idle = Vec::new();
    for f in flushes {
        let tables = landed.entry(f.org.clone()).or_insert_with(|| {
            idle.push(f.org.clone());
            HashMap::new()
        });
        let span = tables.entry(f.table.clone()).or_insert((f.from, f.to));
        *span = (span.0.min(f.from), span.1.max(f.to));
    }
    idle
}

/// One account's rounds, one probe after the other, until nothing more has landed for it.
async fn answer(state: AppState, org: String) {
    while let Some(keys) = state.triggers.round(&org) {
        for (key, from, to) in keys {
            probe(&state, key, from, to).await;
        }
    }
}

async fn probe(state: &AppState, key: Key, from: u64, to: u64) {
    if key.where_.is_some() {
        let sql = match sql::trigger_sql(&key.org, &key.table, key.where_.as_deref(), from, to) {
            Ok(sql) => sql,
            Err(e) => return report(state, &key, &e.to_string()).await,
        };
        let turn = PROBES.acquire().await;
        let answer = state.store.ch.query_org(&key.org, &sql).await;
        drop(turn);
        match answer {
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
        let registry = Arc::new(Registry::default());
        let (tx, mut hits) = tokio::sync::mpsc::unbounded_channel();
        let all = registry.register("acme", "a", None, tx.clone());
        let same = registry.register("acme", "a", None, tx.clone());
        let _elsewhere = registry.register("other", "a", None, tx);
        let land = |flushes: &[Flushed]| fold(&mut lock(&registry.inner).landed, flushes);
        assert_eq!(land(&[flush("a", 0, 5), flush("b", 2, 3)]), ["acme"]);
        assert!(land(&[flush("a", 5, 9)]).is_empty(), "somebody is answering it");
        let mut keys = registry.round("acme").unwrap();
        assert_eq!(keys.len(), 1, "two registrations, one probe; another account's table is not theirs");
        assert!(registry.round("acme").is_none() && registry.round("other").is_none());
        assert_eq!(land(&[flush("a", 9, 10)]), ["acme"], "the next flush starts over");
        let (key, from, to) = keys.remove(0);
        registry.hit(key.clone(), from, to);
        assert!((0..2).all(|_| hits.try_recv().is_ok_and(|h| (h.from, h.to) == (0, 9))));
        drop((all, same));
        registry.hit(key, from, to);
        assert!(hits.try_recv().is_err());
        assert_eq!(lock(&registry.inner).subs.len(), 1);
    }
}
