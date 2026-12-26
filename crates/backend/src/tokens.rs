//! Account-owned access tokens and scoped API keys. Immutable account UUIDs resolve the
//! owner; public handles are only display and audit information. Both record their last use, and
//! `resolve` answers a busy one from memory.

use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use space_station_shared::secrets::{access_token, api_key, sha256_hex};
use uuid::Uuid;

use crate::accounts::{Identity, Kind};
use crate::cache::Answer;
use crate::crypto;
use crate::http::auth::{Auth, Principal};
use crate::http::{ApiError, AppState, Json, Path};
use crate::news::{self, News};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/access-token", get(show))
        .route("/access-token/rotate", post(rotate))
        .route("/api-keys", get(list_keys).post(create_key))
        .route("/api-keys/{id}", delete(delete_key))
}

/// The caller's token, minted on first sight.
async fn show(State(state): State<AppState>, auth: Auth) -> Result<Json<Value>, ApiError> {
    let me = auth.actor()?;
    let sql = "SELECT token_enc, last_used_at FROM access_tokens WHERE org = $1 AND actor = $2 AND principal_id = $3";
    let row: Option<(String, Option<DateTime<Utc>>)> = sqlx::query_as(sql)
        .bind(&me.org)
        .bind(me.uuid.to_string())
        .bind(me.uuid.to_string())
        .fetch_optional(&state.store.pg)
        .await?;
    if let Some((sealed, last_used_at)) = row
        && let Some(token) = crypto::open(&state.cfg.key, &sealed)
    {
        return Ok(Json(json!({"token": token, "last_used_at": last_used_at})));
    }
    // Insert-if-absent closes the first-use race: concurrent callers all read back the one
    // committed token, so nobody receives a token that the next request already replaced.
    Ok(Json(json!({"token": mint_if_absent(&state, me).await?, "last_used_at": null})))
}

async fn rotate(State(state): State<AppState>, auth: Auth) -> Result<Json<Value>, ApiError> {
    let me = auth.actor()?;
    Ok(Json(json!({"token": mint(&state, me).await?, "last_used_at": null})))
}

/// Replace this account UUID's access token.
async fn mint(state: &AppState, me: &Identity) -> Result<String, ApiError> {
    let token = access_token();
    let membership_id = format!("{}:{}", state.cfg.accounts_app_id, me.uuid);
    let principal_id = me.uuid.to_string();
    sqlx::query(
        "INSERT INTO access_tokens (org, actor, token_hash, token_enc, membership_id, principal_id) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (org, actor) DO UPDATE SET token_hash = EXCLUDED.token_hash, token_enc = EXCLUDED.token_enc, \
         membership_id = EXCLUDED.membership_id, principal_id = EXCLUDED.principal_id, created_at = now(), \
         last_used_at = NULL",
    )
    .bind(&me.org)
    .bind(me.uuid.to_string())
    .bind(sha256_hex(&token))
    .bind(crypto::seal(&state.cfg.key, &token))
    .bind(&membership_id)
    .bind(&principal_id)
    .execute(&state.store.pg)
    .await?;
    news::tell(state, vec![News::Account(me.uuid)]).await;
    Ok(token)
}

async fn mint_if_absent(state: &AppState, me: &Identity) -> Result<String, ApiError> {
    let token = access_token();
    let membership_id = format!("{}:{}", state.cfg.accounts_app_id, me.uuid);
    let principal_id = me.uuid.to_string();
    sqlx::query(
        "INSERT INTO access_tokens (org, actor, token_hash, token_enc, membership_id, principal_id) \
         VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (org, actor) DO UPDATE SET token_hash=EXCLUDED.token_hash, token_enc=EXCLUDED.token_enc, principal_id=EXCLUDED.principal_id, membership_id=EXCLUDED.membership_id WHERE access_tokens.principal_id IS DISTINCT FROM EXCLUDED.principal_id",
    )
    .bind(&me.org)
    .bind(me.uuid.to_string())
    .bind(sha256_hex(&token))
    .bind(crypto::seal(&state.cfg.key, &token))
    .bind(&membership_id)
    .bind(&principal_id)
    .execute(&state.store.pg)
    .await?;
    let sealed: String = sqlx::query_scalar("SELECT token_enc FROM access_tokens WHERE org = $1 AND actor = $2")
        .bind(&me.org)
        .bind(me.uuid.to_string())
        .fetch_one(&state.store.pg)
        .await?;
    match crypto::open(&state.cfg.key, &sealed) {
        Some(token) => Ok(token),
        None => mint(state, me).await,
    }
}

/// How long a resolved token or key is reused. Rotating, deleting or deactivating one drops it at
/// once, in every copy; this bounds only what was missed, while any number of viewers sharing a token
/// cost one lookup per interval.
const TRUST: Duration = Duration::from_secs(10);

/// Whoever a `spacewindow-` or `apikey-` bearer speaks for.
pub async fn resolve(state: &AppState, secret: &str) -> Result<Principal, ApiError> {
    let hash = sha256_hex(secret);
    let key = secret.starts_with("apikey-");
    state.accounts.tokens.get(&hash, || lookup(state.clone(), hash.clone(), key)).await
}

type LastUsed = Option<DateTime<Utc>>;

async fn lookup(state: AppState, hash: String, key: bool) -> Answer<Principal> {
    let until = Instant::now() + TRUST;
    let (principal, last_used_at, touch) = if key {
        let sql = "SELECT k.org, k.scopes, o.uuid, k.last_used_at FROM api_keys k JOIN account_owners o \
                   ON o.namespace = k.org AND o.uuid = k.owner_uuid AND o.active WHERE k.key_hash = $1";
        let row: Option<(String, Vec<String>, Uuid, LastUsed)> =
            sqlx::query_as(sql).bind(&hash).fetch_optional(&state.store.pg).await?;
        let (org, scopes, owner, used) = row.ok_or_else(|| ApiError::unauthorized("invalid_key", "unknown API key"))?;
        (Principal::Key { org, scopes, owner }, used, "UPDATE api_keys SET last_used_at = now() WHERE key_hash = $1")
    } else {
        let sql = "SELECT t.org, o.actor, o.uuid, t.last_used_at FROM access_tokens t JOIN account_owners o \
                   ON o.namespace = t.org AND o.uuid::text = t.principal_id AND o.active WHERE t.token_hash = $1";
        let row: Option<(String, String, Uuid, LastUsed)> =
            sqlx::query_as(sql).bind(&hash).fetch_optional(&state.store.pg).await?;
        let unknown = || ApiError::unauthorized("invalid_token", "unknown access token");
        let (org, id, uuid, used) = row.ok_or_else(unknown)?;
        let kind = Kind::of(&id).ok_or_else(unknown)?;
        let touch = "UPDATE access_tokens SET last_used_at = now() WHERE token_hash = $1";
        (Principal::Actor(Identity { kind, id, uuid, org }), used, touch)
    };
    // Nobody waits for the bookkeeping, and once a minute is precise enough for it.
    if last_used_at.is_none_or(|at| Utc::now() - at > TimeDelta::minutes(1)) {
        tokio::spawn(async move {
            if let Err(e) = sqlx::query(touch).bind(&hash).execute(&state.store.pg).await {
                tracing::warn!("last_used_at could not be saved: {e}");
            }
        });
    }
    Ok((principal, until))
}

#[derive(sqlx::FromRow, Serialize)]
struct ApiKey {
    id: Uuid,
    scopes: Vec<String>,
    created_by: String,
    created_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
}

async fn list_keys(State(state): State<AppState>, auth: Auth) -> Result<Json<Vec<ApiKey>>, ApiError> {
    auth.actor()?;
    let sql =
        "SELECT id, scopes, created_by, created_at, last_used_at FROM api_keys WHERE org = $1 ORDER BY created_at";
    Ok(Json(sqlx::query_as(sql).bind(auth.org()).fetch_all(&state.store.pg).await?))
}

const SCOPES: [&str; 2] = ["tables", "notifications"];

#[derive(Deserialize)]
struct CreateKey {
    scopes: Vec<String>,
}

async fn create_key(
    State(state): State<AppState>,
    auth: Auth,
    Json(body): Json<CreateKey>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let me = auth.actor()?;
    if body.scopes.is_empty() || body.scopes.iter().any(|s| !SCOPES.contains(&s.as_str())) {
        return Err(ApiError::bad_request("invalid_scopes", "scopes are a non-empty subset of tables, notifications"));
    }
    let (id, key) = (Uuid::new_v4(), api_key());
    sqlx::query(
        "INSERT INTO api_keys (id, org, key_hash, scopes, created_by, owner_uuid) VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id)
    .bind(&me.org)
    .bind(sha256_hex(&key))
    .bind(&body.scopes)
    .bind(&me.id)
    .bind(me.uuid)
    .execute(&state.store.pg)
    .await?;
    Ok((StatusCode::CREATED, Json(json!({"id": id, "key": key}))))
}

async fn delete_key(State(state): State<AppState>, auth: Auth, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    auth.actor()?;
    let hash: Option<String> = sqlx::query_scalar("DELETE FROM api_keys WHERE org = $1 AND id = $2 RETURNING key_hash")
        .bind(auth.org())
        .bind(id)
        .fetch_optional(&state.store.pg)
        .await?;
    let hash = hash.ok_or_else(|| ApiError::not_found("api key"))?;
    news::tell(&state, vec![News::Token(hash)]).await;
    Ok(StatusCode::NO_CONTENT)
}
