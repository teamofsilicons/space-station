//! Tables: an account's mirage tables as Postgres rows — id, hashed key, access list — with record
//! counts and watermarks from ClickHouse, the one-time key on create and rotate, the overview the
//! Tables tab polls, and the delete that takes the records with it.

use std::collections::HashMap;
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use space_station_shared::secrets::{sha256_hex, table_key, valid_table_id};

use crate::accounts::Identity;
use crate::http::auth::Auth;
use crate::http::{ApiError, AppState, Json, Path, Query};
use crate::news::{self, News};
use crate::{access, activity, dev_errors, notifications};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/tables", get(list).post(create))
        .route("/tables/overview", get(overview))
        .route("/tables/activity", get(activity::activity))
        .route("/tables/{table}", put(update).delete(remove))
        .route("/tables/{table}/retire", post(retire))
        .route("/tables/{table}/unretire", post(unretire))
        .route("/tables/{table}/rotate-key", post(rotate))
}

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    key_hash: String,
    access: Value,
    created_by: String,
    created_at: DateTime<Utc>,
    retired_at: Option<DateTime<Utc>>,
}

const SELECT: &str = "SELECT id, key_hash, access, created_by, created_at, retired_at FROM tables";

/// The account's tables, visible ones only, with counts and watermarks.
async fn list(
    State(state): State<AppState>,
    auth: Auth,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<Value>>, ApiError> {
    auth.allow("tables")?;
    let org = auth.org();
    let predicate = match q.get("retired").map(String::as_str) {
        Some("1" | "true" | "yes") => "retired_at IS NOT NULL",
        Some("all") => "TRUE",
        _ => "retired_at IS NULL",
    };
    let sql = format!("{SELECT} WHERE org = $1 AND {predicate} ORDER BY id");
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(org).fetch_all(&state.store.pg).await?;
    let visible = auth.visible_tables(&state).await?;
    let totals = activity::totals(&state, org).await?;
    let rows = rows.into_iter().filter(|r| visible.as_ref().is_none_or(|v| v.contains(&r.id)));
    Ok(Json(rows.map(|row| item(row, &totals)).collect()))
}

fn item(row: Row, totals: &activity::Totals) -> Value {
    let (records, watermark) = totals.get(&row.id).copied().unwrap_or_default();
    json!({"id": row.id, "records": records, "watermark": watermark, "access": row.access,
           "created_by": row.created_by, "created_at": row.created_at, "retired_at": row.retired_at})
}

/// The table if it exists and `me` is on its access list: the one test every write shares.
async fn mine(state: &AppState, me: &Identity, table: &str) -> Result<Row, ApiError> {
    let sql = format!("{SELECT} WHERE org = $1 AND id = $2");
    let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(&me.org)
        .bind(table)
        .fetch_optional(&state.store.pg)
        .await?
        .ok_or_else(|| ApiError::not_found("table"))?;
    Ok(row)
}

#[derive(Deserialize)]
struct Create {
    id: String,
    #[serde(default)]
    access: Vec<String>,
}

async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Json(body): Json<Create>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let me = auth.actor()?;
    if !valid_table_id(&body.id) {
        return Err(ApiError::bad_request("invalid_table_id", "table ids are 1-50 lowercase letters or digits"));
    }
    access::validate(&body.access)?;
    let (key, before) = (table_key(&body.id), state.store.now_ms().await?);
    let insert = sqlx::query("INSERT INTO tables (org, id, key_hash, access, created_by) VALUES ($1, $2, $3, $4, $5)")
        .bind(&me.org)
        .bind(&body.id)
        .bind(sha256_hex(&key))
        .bind(Value::from(access::with_actor(body.access, &me.id)))
        .bind(&me.id)
        .execute(&state.store.pg)
        .await;
    match insert {
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
            return Err(ApiError::new(StatusCode::CONFLICT, "exists", "a table with this id exists"));
        }
        other => other?,
    };
    news::tell(&state, vec![News::Tables(me.org.clone())]).await;
    // Whatever a deleted table with this id left behind, because its delete was lost or came too early.
    state.spawn(drop_records(state.clone(), me.org.clone(), body.id, before, false));
    Ok((StatusCode::CREATED, Json(json!({"key": key}))))
}

#[derive(Deserialize)]
struct Update {
    access: Vec<String>,
}

async fn update(
    State(state): State<AppState>,
    auth: Auth,
    Path(table): Path<String>,
    Json(body): Json<Update>,
) -> Result<Json<Value>, ApiError> {
    let me = auth.actor()?;
    let row = mine(&state, me, &table).await?;
    access::validate(&body.access)?;
    let access = Value::from(access::with_actor(body.access, &me.id));
    let update = sqlx::query("UPDATE tables SET access = $3 WHERE org = $1 AND id = $2");
    update.bind(&me.org).bind(&table).bind(&access).execute(&state.store.pg).await?;
    news::tell(&state, vec![News::Tables(me.org.clone())]).await;
    let totals = activity::totals(&state, &me.org).await?;
    Ok(Json(item(Row { access, ..row }, &totals)))
}

async fn retire(State(state): State<AppState>, auth: Auth, Path(table): Path<String>) -> Result<StatusCode, ApiError> {
    let me = auth.actor()?;
    let row = mine(&state, me, &table).await?;
    let result = sqlx::query("UPDATE tables SET retired_at = COALESCE(retired_at, now()) WHERE org = $1 AND id = $2")
        .bind(&me.org)
        .bind(&table)
        .execute(&state.store.pg)
        .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("table"));
    }
    news::tell(&state, vec![News::Key(row.key_hash), News::Tables(me.org.clone())]).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn unretire(
    State(state): State<AppState>,
    auth: Auth,
    Path(table): Path<String>,
) -> Result<StatusCode, ApiError> {
    let me = auth.actor()?;
    let row = mine(&state, me, &table).await?;
    let result = sqlx::query("UPDATE tables SET retired_at = NULL WHERE org = $1 AND id = $2")
        .bind(&me.org)
        .bind(&table)
        .execute(&state.store.pg)
        .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("table"));
    }
    news::tell(&state, vec![News::Key(row.key_hash), News::Tables(me.org.clone())]).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn rotate(State(state): State<AppState>, auth: Auth, Path(table): Path<String>) -> Result<Json<Value>, ApiError> {
    let me = auth.actor()?;
    let row = mine(&state, me, &table).await?;
    let key = table_key(&table);
    let update = sqlx::query("UPDATE tables SET key_hash = $3, key_rotated_at = now() WHERE org = $1 AND id = $2");
    update.bind(&me.org).bind(&table).bind(sha256_hex(&key)).execute(&state.store.pg).await?;
    news::tell(&state, vec![News::Key(row.key_hash)]).await;
    Ok(Json(json!({"key": key})))
}

/// The definition goes now — so the id is free to reuse at once and the key stops resolving —
/// and the notifications that read the table pause with it; the records follow on ClickHouse's own
/// clock.
async fn remove(State(state): State<AppState>, auth: Auth, Path(table): Path<String>) -> Result<StatusCode, ApiError> {
    let me = auth.actor()?;
    let row = mine(&state, me, &table).await?;
    let mut tx = state.store.pg.begin().await?;
    let delete = sqlx::query("DELETE FROM tables WHERE org = $1 AND id = $2");
    if delete.bind(&me.org).bind(&table).execute(&mut *tx).await?.rows_affected() == 0 {
        return Err(ApiError::not_found("table")); // someone else was quicker, and the id may be in use again
    }
    let paused = notifications::pause_readers(&mut tx, &me.org, &table).await?;
    // Nobody can take the id again before the commit, so a new table's records are all later than this.
    let before = state.store.now_ms().await?;
    tx.commit().await?;
    let mut news = vec![News::Key(row.key_hash), News::Tables(me.org.clone())];
    news.extend((paused > 0).then_some(News::Notifications));
    news::tell(&state, news).await;
    state.spawn(drop_records(state.clone(), me.org.clone(), table, before, true));
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes the records of `table` registered before the moment `before`, again and again until it
/// works. The moment is fixed by whoever asks and never moves, so however late or often this runs, it
/// spares a newer table with the same id: `registered_ts_ms` is stamped with the same clock,
/// `Store::now_ms`, when a record lands. A ClickHouse delete is a mutation, so nobody waits for it, and
/// it asks first whether there is anything to delete. With `tell`, the first failure is a dev error for the account.
async fn drop_records(state: AppState, org: String, table: String, before: i64, mut tell: bool) {
    let mut stop = state.stop.clone();
    let old = "FROM records WHERE org_id = {org:String} AND table_id = {table:String} \
               AND registered_ts_ms < {before:Int64}";
    let (any, delete) = (format!("SELECT 1 {old} LIMIT 1 FORMAT JSONEachRow"), format!("DELETE {old}"));
    let (ch, before) = (&state.store.ch, before.to_string());
    let params: [(&str, &str); 3] = [("org", &org), ("table", &table), ("before", &before)];
    loop {
        let failed = match ch.query_admin(&any, &params).await {
            Ok(found) if found.is_empty() => return,
            Ok(_) => ch.query_admin(&delete, &params).await,
            failed => failed,
        };
        let Err(e) = failed else { return };
        let message = format!("the old records of table {table} are not deleted yet, trying again every minute: {e}");
        tracing::warn!("{org}: {message}");
        if std::mem::take(&mut tell) {
            dev_errors::insert(&state.store, &org, "tables", &table, &message, json!({})).await;
        }
        tokio::select! { _ = tokio::time::sleep(Duration::from_secs(60)) => {}, _ = stop.changed() => return }
    }
}

/// `{tables, records, top: [{id, records}], avg_lag_ms}` over the visible tables; `top` counts
/// records registered inside `window` (default `5h`), the lag averages the last minute or two.
async fn overview(
    State(state): State<AppState>,
    auth: Auth,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    auth.allow("tables")?;
    let org = auth.org();
    let predicate = match q.get("retired").map(String::as_str) {
        Some("1" | "true" | "yes") => "retired_at IS NOT NULL",
        Some("all") => "TRUE",
        _ => "retired_at IS NULL",
    };
    let sql = format!("SELECT id FROM tables WHERE org = $1 AND {predicate} ORDER BY id");
    let mut ids: Vec<String> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(org).fetch_all(&state.store.pg).await?;
    if let Some(visible) = auth.visible_tables(&state).await? {
        ids.retain(|id| visible.contains(id));
    }
    let (totals, recent) = tokio::try_join!(
        activity::totals(&state, org),
        activity::recent(&state, org, q.get("window").map_or("5h", String::as_str))
    )?;
    let records: u64 = ids.iter().filter_map(|id| totals.get(id)).map(|(records, _)| records).sum();
    let mine: Vec<_> = recent.tables.iter().filter(|t| ids.contains(&t.id)).collect();
    let top: Vec<Value> = mine.iter().take(5).map(|t| json!({"id": t.id, "records": t.records})).collect();
    let lags: Vec<f64> = mine.iter().filter_map(|t| t.lag_ms).collect();
    let avg_lag_ms = (!lags.is_empty()).then(|| lags.iter().sum::<f64>() / lags.len() as f64);
    Ok(Json(json!({"tables": ids.len(), "records": records, "top": top, "avg_lag_ms": avg_lag_ms})))
}
