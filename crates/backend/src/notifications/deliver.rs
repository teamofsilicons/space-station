//! Where a fired notification goes. The `notification` frame reaches every mission-control
//! socket the recipients name — that is what a `@carbon` gets, and a `@silicon` too when it has
//! one open — and the same event is POSTed to every webhook behind them: a silicon's own
//! delivery webhook, and any `webhook:{id}` of the account. The body is exactly
//! `{dedup_key, text, metadata}`, signed over `"{seconds}.{body}"`, tried at 0 s, 10 s and 60 s,
//! and only the last failure becomes a `dev_errors` row. Until then the delivery is a row stored
//! together with its event, so it outlives this process: at worst an event arrives twice, under
//! the same event id.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use futures_util::future::join_all;
use reqwest::Response;
use serde_json::{Value, json};
use tokio::sync::Notify;
use uuid::Uuid;

use crate::access::Entry;
use crate::http::AppState;
use crate::{crypto, dev_errors, lock, webhooks};

/// Seconds from one attempt to the next, so they land at 0 s, 10 s and 60 s.
const WAITS: [i32; 2] = [10, 50];
/// Events one webhook is sent at once.
const AT_ONCE: i64 = 8;
/// What we are willing to read back from a webhook; only its status matters.
const RESPONSE_MAX: usize = 1024 * 1024;

/// Deliveries were stored, or a webhook is free for its next ones.
static WAITING: Notify = Notify::const_new();

pub fn waiting() {
    WAITING.notify_one();
}

/// Who among `recipients` has a webhook: the actors (`@silicon` has its own delivery webhook, a
/// carbon has none) and the ids of the account's.
pub fn webhooks_of(recipients: &[String]) -> (Vec<&str>, Vec<Uuid>) {
    let (mut actors, mut ids) = (Vec::new(), Vec::new());
    for entry in recipients {
        match Entry::parse(entry) {
            Entry::Actor(actor) => actors.push(actor),
            Entry::Webhook(id) => ids.extend(Uuid::parse_str(id).ok()),
            Entry::Tag(_) => {}
        }
    }
    (actors, ids)
}

/// Sends what is due until the process stops. Every webhook is served by a task of its own, so a
/// slow one holds up only itself.
pub async fn run(state: AppState) {
    let served: Arc<Mutex<Vec<Uuid>>> = Arc::default();
    let mut stop = state.stop.clone();
    loop {
        let sql = "SELECT webhook, extract(epoch FROM min(due_at) - now())::float8 FROM deliveries \
                   WHERE webhook <> ALL($1) GROUP BY webhook";
        let others = lock(&served).clone();
        let next: Vec<(Uuid, f64)> =
            sqlx::query_as(sql).bind(others).fetch_all(&state.store.pg).await.unwrap_or_else(|e| {
                tracing::warn!("webhook deliveries could not be read: {e}");
                Vec::new()
            });
        let mut wait = 60.0_f64;
        for (webhook, due_in) in next {
            if due_in > 0.0 {
                wait = wait.min(due_in);
                continue;
            }
            lock(&served).push(webhook);
            let (worker, served) = (state.clone(), served.clone());
            state.spawn(async move {
                let state = worker;
                while !*state.stop.borrow() && serve(&state, webhook).await {}
                lock(&served).retain(|id| *id != webhook);
                waiting();
            });
        }
        tokio::select! {
            _ = WAITING.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs_f64(wait)) => {}
            _ = stop.changed() => return,
        }
    }
}

#[derive(sqlx::FromRow)]
struct Delivery {
    id: i64,
    attempts: i32,
    org: String,
    url: String,
    secret_enc: String,
    frame: Value,
}

/// The next few deliveries due at `webhook`; `false` when there is none. Taking one puts it off by
/// a minute, which is when it is tried again if this process does not live to say how it went.
async fn serve(state: &AppState, webhook: Uuid) -> bool {
    let sql = "UPDATE deliveries d SET attempts = d.attempts + 1, due_at = now() + interval '1 minute' \
               FROM webhooks w, notification_events e, notifications n, notification_versions v \
               WHERE d.id IN (SELECT id FROM deliveries WHERE webhook = $1 AND due_at <= now() \
                              ORDER BY due_at LIMIT $2 FOR UPDATE SKIP LOCKED) \
               AND w.id = d.webhook AND e.id = d.event AND n.id = e.notification AND v.id = n.current_version \
               RETURNING d.id, d.attempts, w.org, w.url, w.secret_enc, jsonb_build_object( \
                 'type', 'notification', 'event_id', e.id, 'notification', n.id, 'name', v.def->'name', \
                 'dedup_key', e.dedup_key, 'text', e.text, 'metadata', e.metadata, 'fired_at', e.created_at) AS frame";
    match sqlx::query_as::<_, Delivery>(sql).bind(webhook).bind(AT_ONCE).fetch_all(&state.store.pg).await {
        Ok(due) => !join_all(due.into_iter().map(|delivery| send(state, delivery))).await.is_empty(),
        Err(e) => {
            tracing::warn!("webhook deliveries could not be taken: {e}");
            tokio::time::sleep(Duration::from_secs(1)).await;
            false
        }
    }
}

/// One attempt and what follows from it; the final failure is the account's to see.
async fn send(state: &AppState, Delivery { id, attempts, org, url, secret_enc, frame }: Delivery) {
    let sent = match crypto::open(&state.cfg.key, &secret_enc) {
        Some(secret) => attempt(state, &url, &secret, &frame).await,
        None => Err("its secret does not open under this SS_KEY".into()),
    };
    let done = match (sent, WAITS.get(attempts as usize - 1)) {
        (Err(_), Some(wait)) => {
            sqlx::query("UPDATE deliveries SET due_at = now() + make_interval(secs => $2) WHERE id = $1")
                .bind(id)
                .bind(wait)
        }
        (sent, _) => {
            if let Err(failure) = sent {
                let reference = frame["notification"].as_str().unwrap_or_default();
                let message = format!("the webhook at {url} did not accept the event: {failure}");
                dev_errors::insert(&state.store, &org, "notification", reference, &message, frame.clone()).await;
            }
            sqlx::query("DELETE FROM deliveries WHERE id = $1").bind(id)
        }
    };
    if let Err(e) = done.execute(&state.store.pg).await {
        tracing::warn!("a webhook delivery could not be settled and will be made again: {e}");
    }
}

/// One attempt: the URL is checked again at send time and the connect is pinned to what that
/// check resolved, so DNS cannot answer differently in between; the signature covers this second.
async fn attempt(state: &AppState, url: &str, secret: &str, frame: &Value) -> Result<(), String> {
    let body =
        json!({"dedup_key": frame["dedup_key"], "text": frame["text"], "metadata": frame["metadata"]}).to_string();
    let vetted = webhooks::validate_url(url, state.cfg.allow_private_webhooks).await.map_err(|e| e.message)?;
    let seconds = Utc::now().timestamp();
    let sent = vetted
        .client()
        .post(&vetted.url)
        .header("content-type", "application/json")
        .header("x-space-station-event-id", frame["event_id"].to_string())
        .header("x-space-station-notification", frame["notification"].as_str().unwrap_or_default())
        .header("x-space-station-timestamp", seconds.to_string())
        .header("x-space-station-signature", webhooks::sign(secret, seconds, body.as_bytes()))
        .body(body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = sent.status();
    drain(sent).await;
    if status.is_success() { Ok(()) } else { Err(format!("HTTP {status}")) }
}

/// Read at most `RESPONSE_MAX` of whatever it answered and drop the rest; only the status counts.
async fn drain(mut sent: Response) {
    let mut left = RESPONSE_MAX;
    while left > 0
        && let Ok(Some(chunk)) = sent.chunk().await
    {
        left = left.saturating_sub(chunk.len());
    }
}
