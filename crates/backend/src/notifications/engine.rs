//! The engine: one task per enabled notification, alive only while this process holds the engine
//! lease. A worker owns its trigger registrations, its timer and its cursors; a hit arms
//! `now + delay`, a hit during a run re-arms it, and the run happens inline, so a notification is
//! serial with itself. What keeps it so when two processes both believe they hold the lease is
//! `store`: a run counts only if nothing about the notification changed since it was loaded. Saving, subscribing and taking the lease rebuild the fleet, and every
//! worker opens by asking what landed while it was away — which makes a rebuild lose nothing.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use space_station_shared::limits::DEDUP_KEY_MAX;
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{Duration, Instant, sleep_until};
use uuid::Uuid;

use super::cron::Cron;
use super::{Def, SHAPE, deliver, duration_ms};
use crate::http::{ApiError, AppState};
use crate::news::{self, News};
use crate::query::Restrict;
use crate::store::patiently;
use crate::{dev_errors, query, sql};

/// A definition, or a subscription, changed, in whichever copy (`News::Notifications`).
static CHANGED: Notify = Notify::const_new();
/// What ClickHouse says when there was too much to read or to answer, not something wrong.
const TOO_MUCH: [&str; 3] = [ONE_ANSWER, "TIMEOUT_EXCEEDED", "MEMORY_LIMIT_EXCEEDED"];
const ONE_ANSWER: &str = "TOO_MANY_ROWS_OR_BYTES";
/// How long a worker with nothing armed sleeps before looking again.
const IDLE: Duration = Duration::from_secs(3600);
/// How long after a run that a store failed the same run is made again.
const AGAIN: Duration = Duration::from_secs(60);
/// How much the frames of one message to the other copies weigh together, unless it is a single one.
const NEWS_MAX: usize = 1 << 20;

pub fn changed() {
    CHANGED.notify_one();
}

pub struct Engine;

impl Engine {
    /// Starts the supervisor, which does nothing until this process holds the lease, and the
    /// webhook deliveries. The supervisor ends on a stop, when no run is in flight any more.
    pub fn start(state: AppState) -> JoinHandle<()> {
        tokio::spawn(deliver::run(state.clone()));
        tokio::spawn(supervise(state))
    }
}

/// The fleet exists exactly while the lease is held, and is rebuilt whenever a definition moves.
async fn supervise(state: AppState) {
    let (mut lease, mut stop) = (state.lease.clone(), state.stop.clone());
    let mut fleet = None;
    loop {
        if !lease.held() {
            stand_down(&mut fleet).await;
        }
        tokio::select! {
            // Loads for as long as it takes; dropped before it is done, it has started nobody.
            loaded = spawn_all(&state), if lease.held() && fleet.is_none() => {
                fleet = Some(loaded);
                deliver::waiting(); // whoever had the lease may have left some behind
            }
            _ = lease.changed() => {}
            _ = CHANGED.notified() => stand_down(&mut fleet).await,
            _ = stop.changed() => break,
        }
    }
    stand_down(&mut fleet).await;
}

type Fleet = (watch::Sender<()>, Vec<JoinHandle<()>>);
/// One `notifications` row joined to its current definition, as Postgres hands it over.
type Loaded = (Uuid, String, Value, Value, Option<DateTime<Utc>>, Value, DateTime<Utc>, String);

/// Dropping the generation asks every worker to leave; they leave at the top of their loop, so a
/// run in flight finishes first and its cursors land.
async fn stand_down(fleet: &mut Option<Fleet>) {
    if let Some((generation, workers)) = fleet.take() {
        drop(generation);
        for worker in workers {
            let _ = worker.await;
        }
    }
}

/// One worker per enabled notification, in every account.
async fn spawn_all(state: &AppState) -> Fleet {
    let (generation, leaving) = watch::channel(());
    let sql = "SELECT n.id, n.org, n.recipients, n.cursors, n.last_cron_at, v.def, v.created_at, n.xmin::text \
               FROM notifications n \
               JOIN notification_versions v ON v.id = n.current_version JOIN account_owners o ON o.namespace=n.org AND o.active WHERE n.enabled";
    let rows: Vec<Loaded> =
        patiently("The list of notifications", || sqlx::query_as(sql).fetch_all(&state.store.pg)).await;
    let workers = rows
        .into_iter()
        .filter_map(|(id, org, recipients, cursors, last_cron_at, def, since, row)| {
            let job = Job {
                id,
                org,
                def: serde_json::from_value(def)
                    .inspect_err(|e| tracing::error!("notification {id} has an unreadable definition: {e}"))
                    .ok()?,
                recipients: crate::access::list(&recipients),
                cursors: serde_json::from_value(cursors).unwrap_or_default(),
                span: u64::MAX,
                skipped: false,
                last_cron_at,
                since,
                row,
            };
            Some(tokio::spawn(work(state.clone(), job, leaving.clone())))
        })
        .collect();
    (generation, workers)
}

/// One notification as the engine holds it: the definition, who it goes to, and what moves.
struct Job {
    id: Uuid,
    org: String,
    def: Def,
    recipients: Vec<String>,
    cursors: BTreeMap<String, u64>,
    /// How many cursors of a table one run reads at most: halved when that was too much, doubled
    /// when it was not.
    span: u64,
    /// The last run passed over a record no answer can hold.
    skipped: bool,
    last_cron_at: Option<DateTime<Utc>>,
    /// When this definition was saved.
    since: DateTime<Utc>,
    /// Which version of its row this was read from: Postgres' `xmin`, new after every UPDATE.
    row: String,
}

async fn work(state: AppState, mut job: Job, mut leaving: watch::Receiver<()>) {
    let (hit_tx, mut hits) = mpsc::unbounded_channel();
    let _registered: Vec<_> =
        job.def.tables().map(|(t, w)| state.triggers.register(&job.org, t, w, hit_tx.clone())).collect();
    let delay = Duration::from_millis(duration_ms(&job.def.delay).unwrap_or(2_000));
    let mut armed = behind(&state, &job).await.then(|| Instant::now() + delay);
    let mut cron = next_cron(&job);
    let mut failing = false;
    loop {
        let cron_at = cron.map(|at| Instant::now() + (at - Utc::now()).to_std().unwrap_or_default());
        let wake = [armed, cron_at].into_iter().flatten().min().unwrap_or_else(|| Instant::now() + IDLE);
        tokio::select! {
            _ = leaving.changed() => return,
            // A hit brings forward a run that is made again later.
            Some(_) = hits.recv() => armed = armed.into_iter().chain([Instant::now() + delay]).min(),
            _ = sleep_until(wake) => {
                let due = |at: &Instant| *at <= Instant::now();
                let (scheduled, armed_now) = (cron_at.as_ref().is_some_and(due), armed.as_ref().is_some_and(due));
                let before = job.last_cron_at;
                if scheduled {
                    // Never before the time that is due, or a clock that was set back would find it due again.
                    job.last_cron_at = cron.max(Some(Utc::now()));
                    cron = next_cron(&job);
                }
                if armed_now {
                    armed = None;
                }
                if scheduled || armed_now {
                    // A schedule reads the whole table; a table trigger reads only its delta. Made
                    // again, a run is of the same kind.
                    match run(&state, &mut job, scheduled).await {
                        Ok(more) => {
                            failing = false;
                            armed = armed.or(more.then(Instant::now));
                        }
                        Err(e) => {
                            // A worker that was asked to leave has a successor, which starts over.
                            if leaving.has_changed().is_ok() && !std::mem::replace(&mut failing, true) {
                                let message = format!("{}; trying again every minute", e.message);
                                report(&state, &job, &message, json!({"code": e.code})).await;
                            }
                            if scheduled {
                                job.last_cron_at = before;
                                cron = cron.into_iter().chain([Utc::now() + AGAIN]).min();
                            } else {
                                armed = Some(Instant::now() + AGAIN);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Did anything the triggers care about land while this worker was away? The same probe the
/// trigger fan-out runs after a flush, over `(cursor, watermark]`. No answer means maybe: a run
/// that finds nothing costs less than an event nobody hears of.
async fn behind(state: &AppState, job: &Job) -> bool {
    for (table, where_) in job.def.tables() {
        let Ok(to) = state.store.watermarks.get(&job.org, table).await else { return true };
        let from = job.cursors.get(table).copied().unwrap_or(0);
        if to <= from {
            continue;
        }
        let Ok(sql) = sql::trigger_sql(&job.org, table, where_, from, to) else { continue };
        if !state.store.ch.query_org(&job.org, &sql).await.is_ok_and(|rows| rows.is_empty()) {
            return true;
        }
    }
    false
}

/// The next occurrence of any schedule after the last cron run. One that was missed while the
/// engine was away, or changed hands, is already in the past, so the worker fires it once, at once.
fn next_cron(job: &Job) -> Option<DateTime<Utc>> {
    let after = job.last_cron_at.unwrap_or(job.since);
    job.def.schedules().filter_map(|s| Cron::parse(s)?.next_after(after)).min()
}

/// `{table: {from: cursor}}` for every table trigger: the delta rule, shared with `POST …/test`.
pub fn restrict(def: &Def, cursors: &BTreeMap<String, u64>) -> BTreeMap<String, Restrict> {
    def.tables().map(|(t, _)| (t.to_owned(), Restrict { from: cursors.get(t).copied(), to: None })).collect()
}

/// One run: the sql over the delta (or over everything, for a schedule), then every good row through
/// the cooldown and the cursors to the watermarks the query echoed, stored as one, and out. A bad
/// row is a dev error and nothing else — the cursors still move, or every later run would meet it
/// again. A delta that is too much for one query is read in parts, each a run of its own; `true`
/// asks for the next. A record too big for any answer is reported and passed over. An error is a
/// store that is away or busy: nothing moved, and the same run may well succeed later.
async fn run(state: &AppState, job: &mut Job, whole: bool) -> Result<bool, ApiError> {
    let (mut delta, mut widest, mut more) = (BTreeMap::new(), 0, false);
    for (table, _) in job.def.tables().filter(|_| !whole) {
        let from = job.cursors.get(table).copied().unwrap_or(0);
        let end = state.store.watermarks.get(&job.org, table).await?;
        let to = end.min(from.saturating_add(job.span));
        (widest, more) = (widest.max(to.saturating_sub(from)), more || to < end);
        delta.insert(table.to_owned(), Restrict { from: Some(from), to: Some(to) });
    }
    let (mut cursors, mut good, mut bad, mut skipped) = (job.cursors.clone(), Vec::new(), Vec::new(), false);
    match query::run(state, &job.org, None, &job.def.sql, &delta).await {
        Err(e) if widest > 1 && TOO_MUCH.iter().any(|m| e.message.contains(m)) => {
            job.span = widest / 2;
            return Ok(true);
        }
        Err(e) if e.status.is_server_error() => return Err(e),
        Err(e) if widest == 1 && e.message.contains(ONE_ANSWER) => {
            cursors.extend(delta.into_iter().filter_map(|(table, read)| Some((table, read.to?))));
            bad.push((e.message, json!({"code": e.code})));
            skipped = true;
        }
        Err(e) => {
            bad.push((e.message, json!({"code": e.code})));
            more = false;
        }
        Ok(result) => {
            for row in serde_json::from_str::<Vec<&RawValue>>(result.rows.get()).unwrap_or_default() {
                // One nested too deep to be read is null, and so a bad row.
                let row: Value = row.get().parse().unwrap_or_default();
                match fault(&row) {
                    None => good.push(row),
                    Some(why) => bad.push((why.to_owned(), row)),
                }
            }
            cursors.extend(result.watermarks);
            job.span = job.span.saturating_mul(2);
        }
    }
    let Some(frames) = store(state, job, &good, &cursors).await? else {
        // Another copy made this run, or somebody edited the notification: start over from what is
        // stored now.
        CHANGED.notify_one();
        return Ok(false);
    };
    job.cursors = cursors;
    // Twice in a row, and it is the sql that is too big, whatever the record.
    more &= !(std::mem::replace(&mut job.skipped, skipped) && skipped);
    if !frames.is_empty() {
        deliver::waiting();
    }
    let mut frames = frames.into_iter().peekable();
    while frames.peek().is_some() {
        let mut size = 0;
        let some = std::iter::from_fn(|| {
            let frame = frames.next_if(|frame| size == 0 || size + frame.len() <= NEWS_MAX)?;
            size += frame.len();
            Some(frame)
        });
        let (org, recipients, frames) = (job.org.clone(), job.recipients.clone(), some.collect());
        news::tell(state, vec![News::Fired { org, recipients, frames }]).await;
    }
    for (message, detail) in bad {
        report(state, job, &message, detail).await;
    }
    Ok(more)
}

/// Why a row the sql returned is not an event: `{dedup_key: a non-empty string of at most 256 bytes,
/// text: a string, metadata: an object}`, with nothing in them that Postgres cannot store.
fn fault(row: &Value) -> Option<&'static str> {
    let keyed = row["dedup_key"].as_str().is_some_and(|k| !k.is_empty() && k.len() <= DEDUP_KEY_MAX);
    if !keyed || !row["text"].is_string() || !row["metadata"].is_object() {
        return Some("a row is not {dedup_key, text, metadata}");
    }
    let lossy = SHAPE.iter().any(|column| dev_errors::storable(&row[column]) != row[column]);
    lossy.then_some("a row holds a NUL character, which cannot be stored")
}

/// What a run leaves in Postgres, all of it or nothing, so that one made again repeats nothing: its
/// events, their deliveries and the cursors. It is `None`, and leaves nothing, when the row is no
/// longer the one this run started from. The cursors go first: they lock the row, so of two copies
/// the later one waits here and then finds it changed. The cooldown and the webhook deliveries are one
/// statement: the event is delivered only if this INSERT inserted it. Returns the frames of those
/// that were.
async fn store(
    state: &AppState,
    job: &mut Job,
    rows: &[Value],
    cursors: &BTreeMap<String, u64>,
) -> sqlx::Result<Option<Vec<String>>> {
    let insert = "WITH event AS (INSERT INTO notification_events (notification, org, dedup_key, text, metadata) \
                  SELECT $1, $2, $3, $4, $5 WHERE NOT EXISTS (SELECT 1 FROM notification_events \
                  WHERE notification = $1 AND dedup_key = $3 AND created_at > now() - $6::interval) \
                  RETURNING id, created_at), \
                  deliveries AS (INSERT INTO deliveries (event, webhook) SELECT event.id, w.id FROM event, webhooks w \
                  WHERE w.org = $2 AND (w.actor = ANY($7) OR w.id = ANY($8))) \
                  SELECT id, created_at FROM event";
    let (actors, ids) = deliver::webhooks_of(&job.recipients);
    let cooldown = format!("{} milliseconds", duration_ms(&job.def.cooldown).unwrap_or(600_000));
    let mut frames = Vec::new();
    let _turn = state.storing.acquire().await;
    let mut tx = state.store.pg.begin().await?;
    let sql = "UPDATE notifications SET cursors = $3, last_cron_at = $4 WHERE id = $1 AND xmin::text = $2 \
               RETURNING xmin::text";
    let moved = sqlx::query_scalar(sql).bind(job.id).bind(&job.row).bind(json!(cursors)).bind(job.last_cron_at);
    let Some(row) = moved.fetch_optional(&mut *tx).await? else { return Ok(None) };
    for row in rows {
        let (dedup_key, text, metadata) = (&row["dedup_key"], &row["text"], &row["metadata"]);
        let event: Option<(i64, DateTime<Utc>)> = sqlx::query_as(insert)
            .bind(job.id)
            .bind(&job.org)
            .bind(dedup_key.as_str())
            .bind(text.as_str())
            .bind(metadata)
            .bind(&cooldown)
            .bind(&actors)
            .bind(&ids)
            .fetch_optional(&mut *tx)
            .await?;
        let Some((event_id, fired_at)) = event else { continue };
        let frame = json!({"type": "notification", "event_id": event_id, "notification": job.id,
                           "name": job.def.name, "dedup_key": dedup_key, "text": text, "metadata": metadata,
                           "fired_at": fired_at});
        frames.push(frame.to_string());
    }
    tx.commit().await?;
    job.row = row;
    Ok(Some(frames))
}

/// Whatever went wrong, for the account's dev errors: `source` is `notification`, `ref` is its id.
async fn report(state: &AppState, job: &Job, message: &str, detail: Value) {
    dev_errors::insert(&state.store, &job.org, "notification", &job.id.to_string(), message, detail).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_an_event_only_if_postgres_can_hold_it() {
        let row =
            |key: &str, text: &str, metadata: Value| json!({"dedup_key": key, "text": text, "metadata": metadata});
        let more = json!({"dedup_key": "a", "text": "", "metadata": {}, "more": "\0"});
        for good in [more, row("a", r"\u0000 and \0", json!({"a": [1, "é"]}))] {
            assert_eq!(fault(&good), None, "{good}");
        }
        let bad = [
            row("", "", json!({})),
            row(&"a".repeat(DEDUP_KEY_MAX + 1), "", json!({})),
            row("a", "", json!("a")),
            json!({"dedup_key": 1, "text": "", "metadata": {}}),
            Value::Null,
            row("a\0", "", json!({})),
            row("a", "\0", json!({})),
            row("a", "", json!({"a": [{"b": "\0"}]})),
            row("a", "", json!({"\0": 1})),
        ];
        for bad in bad {
            assert!(fault(&bad).is_some(), "{bad}");
        }
    }
}
