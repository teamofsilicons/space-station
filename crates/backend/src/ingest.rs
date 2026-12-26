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
use space_station_shared::secrets::{parse_table_key, sha256_hex};
use space_station_shared::wire::{Ack, Code, Rejection};
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::accounts::CACHE_TTL;
use crate::cache::Cache;
use crate::enrich::{Contexts, Meta};
use crate::http::{ApiError, AppState, Json};
use crate::live::{WS_BUFFER, restart};
use crate::store::now_ms;
use crate::store::stage::Line;

/// Where a key's records go, by `sha256(key)`: `(org, table)`, or `None` for a key nobody has.
pub type Keys = Cache<Option<(String, String)>>;

/// The most keys one batch may have read from Postgres. A sender with more gets no ack; what was
/// read is remembered, so sending the batch again gets further.
const LOOKUPS: usize = 64;

async fn resolve(state: &AppState, key: &str, lookups: &mut usize) -> Result<Option<(String, String)>, Fault> {
    if parse_table_key(key).is_none() {
        return Ok(None);
    }
    let (pg, hash) = (state.store.pg.clone(), sha256_hex(key));
    let id = hash.clone();
    let load = || {
        *lookups += 1;
        async move {
            let until = Instant::now() + CACHE_TTL;
            let sql = "SELECT t.org, t.id FROM tables t JOIN account_owners o ON o.namespace=t.org AND o.active \
                       WHERE t.key_hash = $1 AND t.retired_at IS NULL";
            Ok((sqlx::query_as(sql).bind(&hash).fetch_optional(&pg).await?, until))
        }
    };
    let found = state.keys.get(&id, load).await.map_err(|e| Fault::Store(e.message))?;
    if *lookups > LOOKUPS {
        Err(Fault::Store(format!("more than {LOOKUPS} new table keys in one batch")))
    } else {
        Ok(found)
    }
}

/// Half of a character, escaped on its own, becomes U+FFFD. JavaScript writes that when a string
/// was cut inside an emoji, and ClickHouse refuses the whole row for it.
fn mend(json: &str) -> Cow<'_, str> {
    if !json.contains("\\ud") && !json.contains("\\uD") {
        return json.into();
    }
    let unit = |s: &str| u16::from_str_radix(s.strip_prefix("\\u")?.get(..4)?, 16).ok();
    let (mut whole, mut rest) = (String::with_capacity(json.len()), json);
    while let Some(at) = rest.find('\\') {
        whole.push_str(&rest[..at]);
        rest = &rest[at..];
        let pair = || rest.get(6..).and_then(unit).is_some_and(|low| (0xDC00..0xE000).contains(&low));
        let (escape, len) = match unit(rest) {
            Some(0xD800..0xDC00) if pair() => (&rest[..12], 12),
            Some(0xD800..0xE000) => ("\\ufffd", 6),
            _ => (rest.get(..2).unwrap_or(rest), 2),
        };
        whole.push_str(escape);
        rest = rest.get(len..).unwrap_or_default();
    }
    whole.push_str(rest);
    whole.into()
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
    let hold = state.hold();
    ws.max_message_size(2 * BATCH_MAX).read_buffer_size(WS_BUFFER).write_buffer_size(WS_BUFFER).on_upgrade(
        async move |socket| {
            session(socket, state).await;
            drop(hold);
        },
    )
}

async fn session(mut socket: WebSocket, state: AppState) {
    let mut closing = state.closing.clone();
    loop {
        // A batch that was read gets its answer; one that was not is sent again, to another copy.
        let message = tokio::select! { m = socket.recv() => m, _ = closing.changed() => return restart(socket).await };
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
    let text = mend(text);
    let batch: Batch = serde_json::from_str(&text).map_err(|_| Fault::Malformed)?;
    let contexts = Contexts::new(&batch.contexts, batch.sent_ts_ms.map(|sent| sent - now_ms()));
    let mut resent: HashMap<(String, String), Vec<(i64, Uuid)>> = HashMap::new();
    let (mut rejected, mut lines) = (Vec::new(), Vec::with_capacity(batch.records.len()));
    let mut last: Option<(&str, Option<(String, String)>)> = None;
    let mut lookups = 0;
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
            last = Some((&entry.key, resolve(state, &entry.key, &mut lookups).await?));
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

#[cfg(test)]
mod tests {
    use super::mend;

    #[test]
    fn only_half_of_a_character_is_mended() {
        for (json, mended) in [
            (r#""\ud83d""#, r#""\ufffd""#),
            (r#""\uDE00 \ud83d\ud83d\ude00""#, r#""\ufffd \ufffd\ud83d\ude00""#),
            (r#""\\ud83d \\\ud83d \"é""#, r#""\\ud83d \\\ufffd \"é""#),
            (r#""\ud83d\"#, r#""\ufffd\"#),
            (r#""\ud83d\é""#, r#""\ufffd\é""#),
            (r#""\ud8"#, r#""\ud8"#),
        ] {
            assert_eq!(mend(json), mended, "{json}");
        }
    }
}
