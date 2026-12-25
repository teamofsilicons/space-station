//! `/ws/ingest`: the daemon's batches become staged rows. A key resolves through a 60 s map to
//! its (org, table); every record is bounded, parsed and given its metadata; the stager dedups
//! and stages the survivors together with everyone else's; the ack goes out only after Redis said
//! yes. A store that is down or full closes the socket without an ack, so the daemon's resend is
//! the retry; one that comes long after the first try is checked against ClickHouse.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{any, post};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use space_station_shared::limits::{BATCH_MAX, RECORD_WIRE_MAX};
use space_station_shared::secrets::sha256_hex;
use space_station_shared::wire::{Ack, Code, Rejection};
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::accounts::CACHE_TTL;
use crate::cache::Cache;
use crate::enrich::{Contexts, Meta};
use crate::http::{ApiError, AppState, Json};
use crate::live::WS_BUFFER;
use crate::store::now_ms;
use crate::store::stage::Line;

/// Where a key's records go, by `sha256(key)`: `(org, table)`, or `None` for a key nobody has.
pub type Keys = Cache<Option<(String, String)>>;

async fn resolve(state: &AppState, key: &str) -> Result<Option<(String, String)>, Fault> {
    let (pg, hash) = (state.store.pg.clone(), sha256_hex(key));
    let id = hash.clone();
    let load = || async move {
        let until = Instant::now() + CACHE_TTL;
        let sql = "SELECT t.org, t.id FROM tables t JOIN account_owners o ON o.namespace=t.org AND o.active \
                   WHERE t.key_hash = $1 AND t.retired_at IS NULL";
        Ok((sqlx::query_as(sql).bind(&hash).fetch_optional(&pg).await?, until))
    };
    state.keys.get(&id, load).await.map_err(|e| Fault::Store(e.message))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/ws/ingest", any(upgrade))
        .route("/ingest", post(http_ingest).layer(DefaultBodyLimit::max(BATCH_MAX)))
}

/// Server-side web collectors can use HTTP with the same keys, limits, dedup and durable ack.
async fn http_ingest(State(state): State<AppState>, Json(batch): Json<Box<RawValue>>) -> Result<Json<Ack>, ApiError> {
    handle(&state, batch.get()).await.map(Json).map_err(|error| match error {
        Fault::TooLarge(_) => ApiError::bad_request("batch_too_large", "ingest batches must be at most 8 MiB"),
        Fault::Malformed => {
            ApiError::bad_request("invalid_batch", "expected batch_id UUID and records with key, metadata and record")
        }
        Fault::Store(error) => {
            tracing::warn!("ingest batch dropped, answering 503: {error}");
            let message = "records cannot be stored right now; send the same batch again";
            ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "ingest_unavailable", message)
        }
    })
}

async fn upgrade(ws: WebSocketUpgrade, State(state): State<AppState>) -> Response {
    ws.max_message_size(2 * BATCH_MAX)
        .read_buffer_size(WS_BUFFER)
        .write_buffer_size(WS_BUFFER)
        .on_upgrade(move |socket| session(socket, state))
}

async fn session(mut socket: WebSocket, state: AppState) {
    let mut stop = state.stop.clone();
    loop {
        let message = tokio::select! { m = socket.recv() => m, _ = stop.changed() => break };
        let text = match message {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
            Some(Ok(_)) => continue,
        };
        let (ack, close) = match handle(&state, &text).await {
            Ok(ack) => (ack, false),
            Err(Fault::TooLarge(ack)) => (ack, true),
            Err(Fault::Malformed) => break,
            Err(Fault::Store(e)) => {
                tracing::warn!("ingest batch dropped, closing without an ack: {e}");
                break;
            }
        };
        let frame = serde_json::to_string(&ack).unwrap_or_default();
        if socket.send(Message::Text(frame.into())).await.is_err() || close {
            break;
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}

enum Fault {
    TooLarge(Ack),
    Malformed,
    Store(String),
}

#[derive(Deserialize)]
struct Batch<'a> {
    batch_id: Uuid,
    /// The sender's clock as it sent this.
    sent_ts_ms: Option<i64>,
    /// Some record here may have been stored longer ago than the stager remembers.
    #[serde(default)]
    resend: bool,
    #[serde(borrow, default)]
    contexts: Vec<&'a RawValue>,
    #[serde(borrow)]
    records: Vec<Entry<'a>>,
}

#[derive(Deserialize)]
struct Entry<'a> {
    #[serde(borrow)]
    key: Cow<'a, str>,
    #[serde(borrow)]
    metadata: &'a RawValue,
    #[serde(borrow)]
    record: &'a RawValue,
}

/// A line of `staging`.
#[derive(Serialize)]
struct Staged<'a> {
    org: &'a str,
    table: &'a str,
    record_id: Uuid,
    event_ts_ms: i64,
    metadata: &'a RawValue,
    record: &'a RawValue,
}

fn reject(record_id: Uuid, code: Code, reason: impl Into<String>) -> Rejection {
    Rejection { record_id, code, reason: reason.into() }
}

/// Which of these records ClickHouse holds. A few askers at a time: when a fleet comes back after
/// an outage it all asks at once. No answer means no ack, and the records stay with their sender.
async fn stored(state: &AppState, resent: HashMap<(String, String), Vec<(i64, Uuid)>>) -> Result<HashSet<Uuid>, Fault> {
    static ASKERS: Semaphore = Semaphore::const_new(2);
    let mut stored = HashSet::new();
    for ((org, table), mut rows) in resent {
        rows.sort_unstable();
        for rows in rows.chunks(2_000) {
            let _turn = ASKERS.acquire().await;
            stored.extend(state.store.ch.stored(&org, &table, rows).await.map_err(|e| Fault::Store(e.to_string()))?);
        }
    }
    Ok(stored)
}

/// The ack for one frame.
async fn handle(state: &AppState, text: &str) -> Result<Ack, Fault> {
    if text.len() > BATCH_MAX {
        #[derive(Deserialize)]
        struct Head {
            batch_id: Uuid,
        }
        let id = serde_json::from_str::<Head>(text).map(|h| h.batch_id).unwrap_or_default();
        return Err(Fault::TooLarge(Ack::batch_too_large(id)));
    }
    let batch: Batch = serde_json::from_str(text).map_err(|_| Fault::Malformed)?;
    let contexts = Contexts::new(&batch.contexts, batch.sent_ts_ms.map(|sent| sent - now_ms()));
    let mut resent: HashMap<(String, String), Vec<(i64, Uuid)>> = HashMap::new();
    let (mut rejected, mut lines) = (Vec::new(), Vec::with_capacity(batch.records.len()));
    let mut last: Option<(&str, Option<(String, String)>)> = None;
    for entry in &batch.records {
        let meta: Meta = match serde_json::from_str(entry.metadata.get()) {
            Ok(meta) => meta,
            Err(e) => {
                rejected.push(reject(Uuid::nil(), Code::Invalid, format!("metadata: {e}")));
                continue;
            }
        };
        // A batch is mostly runs of one table.
        if last.as_ref().is_none_or(|(key, _)| *key != entry.key) {
            last = Some((&entry.key, resolve(state, &entry.key).await?));
        }
        let Some((org, table)) = last.as_ref().and_then(|(_, found)| found.as_ref()) else {
            rejected.push(reject(meta.record_id, Code::Unauthorized, "unknown table key"));
            continue;
        };
        let record = entry.record.get();
        if record.len() > RECORD_WIRE_MAX {
            let reason = format!("record is {} bytes, the limit is {RECORD_WIRE_MAX}", record.len());
            rejected.push(reject(meta.record_id, Code::SizeExceeded, reason));
            continue;
        }
        if !record.starts_with('{') {
            rejected.push(reject(meta.record_id, Code::Invalid, "record must be a JSON object"));
            continue;
        }
        let (record_id, event_ts_ms) = (meta.record_id, meta.event_ts_ms);
        if batch.resend {
            resent.entry((org.clone(), table.clone())).or_default().push((event_ts_ms, record_id));
        }
        let metadata = RawValue::from_string(contexts.metadata(meta)).map_err(|_| Fault::Malformed)?;
        let row = Staged { org, table, record_id, event_ts_ms, metadata: &metadata, record: entry.record };
        // A line break in valid JSON is only ever layout, and a staged row is one line.
        let json = serde_json::to_string(&row).map_err(|_| Fault::Malformed)?.replace('\n', " ");
        lines.push(Line { id: record_id, json });
    }
    if !resent.is_empty() {
        let stored = stored(state, resent).await?;
        lines.retain(|line| !stored.contains(&line.id));
        rejected.extend(stored.into_iter().map(|id| reject(id, Code::Duplicate, "stored already")));
    }
    if !lines.is_empty() {
        let seen = state.store.stager.stage(lines).await.map_err(Fault::Store)?;
        rejected.extend(seen.into_iter().map(|id| reject(id, Code::Duplicate, "seen in the last five minutes")));
    }
    Ok(if rejected.is_empty() { Ack::ok(batch.batch_id) } else { Ack::rejected(batch.batch_id, rejected) })
}
