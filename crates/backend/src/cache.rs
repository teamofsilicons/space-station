//! Answers worth keeping for a moment, so the hot path need not ask a store again. One load runs
//! per key at a time and everyone who arrives meanwhile shares its answer, errors included. A good
//! answer is reused until the instant its loader set; a failure is never reused.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::http::ApiError;
use crate::lock;

/// Answers can be megabytes, so spent ones are swept this often while new ones arrive.
const SWEEP: Duration = Duration::from_secs(1);
/// And at this size, so guessed credentials cannot grow the map.
const MAX: usize = 65_536;

/// What a load found, and the instant it may no longer be trusted.
pub type Answer<T> = Result<(T, Instant), ApiError>;
type Slot<T> = watch::Receiver<Option<Answer<T>>>;

pub struct Cache<T>(Mutex<Slots<T>>);

struct Slots<T> {
    map: HashMap<String, Slot<T>>,
    swept: Instant,
}

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Self(Mutex::new(Slots { map: HashMap::new(), swept: Instant::now() }))
    }
}

impl<T> Slots<T> {
    fn sweep(&mut self) {
        let full = self.map.len() >= MAX;
        if full || self.swept.elapsed() >= SWEEP {
            self.map.retain(|_, slot| usable(slot));
            self.swept = Instant::now();
            // Starting over beats sweeping a map that stays nearly full on every insert.
            if full && self.map.len() >= MAX / 2 {
                self.map.clear();
            }
        }
    }
}

impl<T: Clone + Send + Sync + 'static> Cache<T> {
    pub async fn get<F>(&self, key: &str, load: impl FnOnce() -> F) -> Result<T, ApiError>
    where
        F: Future<Output = Answer<T>> + Send + 'static,
    {
        let mut slot = {
            let mut slots = lock(&self.0);
            match slots.map.get(key).filter(|slot| usable(slot)) {
                Some(slot) => slot.clone(),
                None => {
                    slots.sweep();
                    let (answer, slot) = watch::channel(None);
                    let load = load();
                    // Its own task: a caller that hangs up must not abandon a refresh half way.
                    tokio::spawn(async move { answer.send_replace(Some(load.await)) });
                    slots.map.insert(key.to_owned(), slot.clone());
                    slot
                }
            }
        };
        match slot.wait_for(Option::is_some).await.as_deref() {
            Ok(Some(Ok((value, _)))) => Ok(value.clone()),
            Ok(Some(Err(e))) => Err(e.clone()),
            _ => Err(ApiError::internal("load", "a cached load did not finish")),
        }
    }

    /// Call after the change is committed: the next `get` reads it.
    pub fn forget(&self, key: &str) {
        lock(&self.0).map.remove(key);
    }

    /// Forgets every answer `stale` picks, and every running load: it may have read the old state.
    pub fn forget_if(&self, stale: impl Fn(&T) -> bool) {
        lock(&self.0).map.retain(|_, slot| matches!(&*slot.borrow(), Some(Ok((value, _))) if !stale(value)));
    }
}

/// Still loading, or loaded and still trusted.
fn usable<T>(slot: &Slot<T>) -> bool {
    match &*slot.borrow() {
        None => slot.has_changed().is_ok(),
        Some(Ok((_, until))) => Instant::now() < *until,
        Some(Err(_)) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    /// The nth load answers `n`, after a beat, trusted for `ttl`; `fail` answers an error.
    fn load(
        n: &Arc<AtomicUsize>,
        ttl: Duration,
        fail: bool,
    ) -> impl FnOnce() -> futures_util::future::BoxFuture<'static, Answer<usize>> {
        let n = n.clone();
        move || {
            Box::pin(async move {
                let nth = n.fetch_add(1, SeqCst) + 1;
                tokio::time::sleep(Duration::from_millis(20)).await;
                if fail { Err(ApiError::forbidden()) } else { Ok((nth, Instant::now() + ttl)) }
            })
        }
    }

    #[tokio::test]
    async fn answers_are_shared_kept_and_expire() {
        let (cache, n) = (Cache::default(), Arc::new(AtomicUsize::new(0)));
        let ttl = Duration::from_millis(100);
        let all = futures_util::future::join_all((0..50).map(|_| cache.get("a", load(&n, ttl, false)))).await;
        assert!(all.into_iter().all(|v| v.unwrap() == 1), "concurrent misses share one load");
        assert_eq!(cache.get("a", load(&n, ttl, false)).await.unwrap(), 1, "then it is remembered");
        tokio::time::sleep(ttl).await;
        assert_eq!(cache.get("a", load(&n, ttl, false)).await.unwrap(), 2, "until it expires");
    }

    #[tokio::test]
    async fn failures_reach_the_waiting_and_are_not_reused() {
        let (cache, n) = (Cache::default(), Arc::new(AtomicUsize::new(0)));
        let ttl = Duration::from_secs(60);
        let all = futures_util::future::join_all((0..50).map(|_| cache.get("a", load(&n, ttl, true)))).await;
        assert!(all.iter().all(Result::is_err));
        assert_eq!(n.load(SeqCst), 1);
        assert_eq!(cache.get("a", load(&n, ttl, false)).await.unwrap(), 2);
        let panics = || async { panic!("a load that never answers") };
        assert!(cache.get("b", panics).await.is_err());
        assert_eq!(cache.get("b", load(&n, ttl, false)).await.unwrap(), 3, "a dead load does not hold its key");
    }

    #[tokio::test]
    async fn forgetting_covers_loads_in_flight() {
        let (cache, n) = (Cache::default(), Arc::new(AtomicUsize::new(0)));
        let ttl = Duration::from_secs(60);
        let (old, _) = tokio::join!(cache.get("a", load(&n, ttl, false)), async { cache.forget_if(|_| false) });
        assert_eq!(old.unwrap(), 1, "whoever asked before the change may see the old answer");
        assert_eq!(cache.get("a", load(&n, ttl, false)).await.unwrap(), 2, "nobody after it does");
        cache.forget_if(|v| *v != 2);
        assert_eq!(cache.get("a", load(&n, ttl, false)).await.unwrap(), 2);
        cache.forget("a");
        assert_eq!(cache.get("a", load(&n, ttl, false)).await.unwrap(), 3);
    }

    #[tokio::test]
    async fn spent_answers_are_swept() {
        let (cache, n) = (Cache::default(), Arc::new(AtomicUsize::new(0)));
        for (key, ttl) in [("spent", 0), ("kept", 60)] {
            cache.get(key, load(&n, Duration::from_secs(ttl), false)).await.unwrap();
        }
        tokio::time::sleep(SWEEP).await;
        cache.get("new", load(&n, SWEEP, false)).await.unwrap();
        let mut keys: Vec<String> = lock(&cache.0).map.keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["kept", "new"]);
    }
}
