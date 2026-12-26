//! Dev errors: what went wrong server-side for an account — a flushed row ClickHouse refused, a
//! trigger `where` that fails, a notification run or delivery that failed. `insert` never fails
//! its caller; the Option+Shift+D panel and the CLI read the newest 200.

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;

use crate::http::auth::Auth;
use crate::http::{ApiError, AppState, Json};
use crate::store::Store;

pub async fn insert(store: &Store, org: &str, source: &str, ref_: &str, message: &str, detail: Value) {
    let insert = sqlx::query("INSERT INTO dev_errors (org, source, ref, message, detail) VALUES ($1, $2, $3, $4, $5)");
    let (message, detail) = (storable(&message.into()), storable(&detail));
    let insert = insert.bind(org).bind(source).bind(ref_).bind(message.as_str()).bind(detail);
    if let Err(e) = insert.execute(&store.pg).await {
        tracing::warn!("dev_errors insert failed: {e}");
    }
}

/// `value` with U+FFFD for every NUL character, the one thing Postgres refuses in text and in JSON.
pub fn storable(value: &Value) -> Value {
    let text = |s: &str| s.replace('\0', "\u{fffd}");
    match value {
        Value::String(s) => text(s).into(),
        Value::Array(items) => items.iter().map(storable).collect(),
        Value::Object(map) => map.iter().map(|(k, v)| (text(k), storable(v))).collect(),
        other => other.clone(),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/dev-errors", get(list))
}

#[derive(sqlx::FromRow, Serialize)]
struct DevError {
    id: i64,
    source: String,
    #[sqlx(rename = "ref")]
    #[serde(rename = "ref")]
    reference: String,
    message: String,
    detail: Value,
    created_at: DateTime<Utc>,
}

async fn list(State(state): State<AppState>, auth: Auth) -> Result<Json<Vec<DevError>>, ApiError> {
    auth.actor()?;
    let sql =
        "SELECT id, source, ref, message, detail, created_at FROM dev_errors WHERE org = $1 ORDER BY id DESC LIMIT 200";
    Ok(Json(sqlx::query_as(sql).bind(auth.org()).fetch_all(&state.store.pg).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_nul_is_replaced() {
        let value = json!({"a\0": ["\0b", 1, null, {"c": r"\u0000"}]});
        assert_eq!(storable(&value), json!({"a\u{fffd}": ["\u{fffd}b", 1, null, {"c": r"\u0000"}]}));
    }
}
