//! Account sessions survive browser and CLI restarts until Accounts expires or revokes them.
//! A session is checked with Accounts once a minute and refreshed before its access token ends. No
//! row is locked meanwhile: each step saves only over what it read, and transient failures never
//! erase a login.
use super::{
    Identity, Kind,
    client::{Account, AccountsError},
    rename,
};
use crate::{
    cache::Answer,
    crypto,
    http::{
        ApiError, AppState, Json, Query,
        auth::{bad_origin, bearer, origin_ok},
    },
    notifications::engine,
};
use axum::{
    Router,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{AppendHeaders, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use space_station_shared::secrets::sha256_hex;
use std::{collections::HashMap, time::Instant};
use uuid::Uuid;
const COOKIE: &str = "ss_session";
const LOGIN_COOKIE: &str = "ss_login";
const GROUP_COOKIE: &str = "ss_accounts";
pub const CLI_PREFIX: &str = "sscli-";
/// How long a check with Accounts is believed, and how early an access token is refreshed.
const MARGIN: TimeDelta = TimeDelta::seconds(60);
#[derive(Clone)]
pub struct Session {
    pub id_hash: String,
    pub identity: Identity,
    pub expires_at: DateTime<Utc>,
}
impl Session {
    pub fn public(&self, state: &AppState) -> Value {
        let me = &self.identity;
        json!({"context_id":self.id_hash,"id":me.id,"uuid":me.uuid,"kind":me.kind,"app":state.cfg.origin,"expires_at":self.expires_at,"expires_at_unix":self.expires_at.timestamp()})
    }
}
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/login", get(login))
        .route("/auth/callback", get(callback))
        .route("/auth/session", post(exchange))
        .route("/auth/logout", post(logout))
        .route("/auth/contexts", get(contexts))
        .route("/auth/context", post(select_context))
}
pub fn cookie_value(state: &AppState, headers: &HeaderMap) -> Option<String> {
    read_cookie(state, headers, COOKIE)
}
/// `__Host-` has browsers refuse the cookie for any host but this one. It needs `Secure`, and so https.
fn cookie_name(state: &AppState, name: &str) -> String {
    format!("{}{name}", if state.cfg.backend_url.starts_with("https://") { "__Host-" } else { "" })
}
fn read_cookie(state: &AppState, headers: &HeaderMap, name: &str) -> Option<String> {
    let name = cookie_name(state, name);
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|v| v.trim().split_once('='))
        .find(|(k, _)| **k == name)
        .map(|(_, v)| v.into())
}
fn cookie(state: &AppState, name: &str, value: &str, max_age: i64) -> (header::HeaderName, HeaderValue) {
    let name = cookie_name(state, name);
    let secure = if name.starts_with("__Host-") { "; Secure" } else { "" };
    (
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "{name}={value}; Max-Age={}; Path=/; HttpOnly; SameSite=Lax{secure}",
            max_age.max(0)
        ))
        .expect("ASCII cookie"),
    )
}
pub fn renew_cookies(
    state: &AppState,
    headers: &HeaderMap,
    secret: &str,
    session: &Session,
) -> Vec<(header::HeaderName, HeaderValue)> {
    let mut cookies = vec![cookie(state, COOKIE, secret, max_age(session.expires_at))];
    if let Some(group) = read_cookie(state, headers, GROUP_COOKIE) {
        cookies.push(cookie(state, GROUP_COOKIE, &group, 900 * 86_400));
    }
    cookies
}

fn max_age(expires: DateTime<Utc>) -> i64 {
    (expires - Utc::now()).num_seconds().max(0)
}
fn unauthenticated() -> ApiError {
    ApiError::unauthorized("unauthenticated", "log in")
}
fn expired() -> ApiError {
    ApiError::unauthorized("session_expired", "this session expired or was revoked; log in again")
}
fn group(state: &AppState, headers: &HeaderMap) -> String {
    read_cookie(state, headers, GROUP_COOKIE)
        .filter(|v| v.len() == 43 && v.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
        .unwrap_or_else(|| URL_SAFE_NO_PAD.encode(crypto::random::<32>()))
}
fn callback_url(state: &AppState) -> String {
    format!("{}/api/auth/callback", state.cfg.backend_url)
}
#[derive(Serialize, Deserialize)]
struct Landing {
    nonce: String,
    verifier: String,
    expires_at: i64,
    next: String,
    attempt_id: Option<Uuid>,
    group: String,
    cli: Option<u16>,
    state: Option<String>,
}
async fn login(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if q.get("identity_kind").is_some_and(|v| v != "carbon") {
        return Err(ApiError::bad_request(
            "slt_required",
            "Silicons sign in with a short-lived token from silicon-accounts",
        ));
    }
    let cli =
        q.get("cli")
            .map(|v| {
                v.parse::<u16>().ok().filter(|v| *v >= 1024).ok_or_else(|| {
                    ApiError::bad_request("invalid_cli", "cli must be a loopback port from 1024 to 65535")
                })
            })
            .transpose()?;
    let client_state = q.get("state").cloned();
    if cli.is_some()
        && client_state.as_ref().is_none_or(|s| {
            s.is_empty()
                || s.len() > 128
                || !s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
        })
    {
        return Err(ApiError::bad_request("invalid_state", "CLI login requires a nonce state"));
    }
    let next = q
        .get("next")
        .filter(|n| {
            n.starts_with('/')
                && !n.starts_with("//")
                && !n.contains('\\')
                && n.len() <= 1024
                && n.bytes().all(|b| b.is_ascii_graphic())
        })
        .cloned()
        .unwrap_or_else(|| "/".into());
    let attempt_id = q
        .get("attempt_id")
        .map(|v| Uuid::parse_str(v).map_err(|_| ApiError::bad_request("invalid_attempt", "attempt_id must be a UUID")))
        .transpose()?;
    let landing = Landing {
        nonce: URL_SAFE_NO_PAD.encode(crypto::random::<32>()),
        verifier: URL_SAFE_NO_PAD.encode(crypto::random::<32>()),
        expires_at: Utc::now().timestamp() + 600,
        next,
        attempt_id,
        group: group(&state, &headers),
        cli,
        state: client_state,
    };
    let mut url = match state.accounts.sign_in_page().await {
        Err(_) if landing.attempt_id.is_some() => return Ok(popup(&state, &landing, false)),
        page => page?,
    };
    url.query_pairs_mut()
        .append_pair("app_id", &state.cfg.accounts_app_id)
        .append_pair("redirect_uri", &callback_url(&state))
        .append_pair("state", &landing.nonce)
        .append_pair("response_type", "code")
        .append_pair("scope", "profile")
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", &URL_SAFE_NO_PAD.encode(Sha256::digest(landing.verifier.as_bytes())))
        .append_pair("prompt", "select_account");
    let sealed = crypto::seal(&state.cfg.key, &serde_json::to_string(&landing).expect("landing JSON"));
    Ok(([cookie(&state, LOGIN_COOKIE, &sealed, 600)], Redirect::to(url.as_str())).into_response())
}
async fn callback(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let landing: Landing = read_cookie(&state, &headers, LOGIN_COOKIE)
        .and_then(|v| crypto::open(&state.cfg.key, &v))
        .and_then(|s| serde_json::from_str(&s).ok())
        .ok_or_else(expired)?;
    if landing.expires_at <= Utc::now().timestamp()
        || !q.get("state").is_some_and(|s| crypto::ct_eq(s.as_bytes(), landing.nonce.as_bytes()))
    {
        return Err(expired());
    }
    let result = complete_callback(&state, &landing, &q).await;
    let mut response = match result {
        Err(_) if landing.attempt_id.is_some() => popup(&state, &landing, false),
        other => other?,
    };
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    Ok(response)
}
async fn complete_callback(
    state: &AppState,
    landing: &Landing,
    q: &HashMap<String, String>,
) -> Result<Response, ApiError> {
    let code = q.get("code").filter(|v| !v.is_empty()).ok_or_else(|| {
        ApiError::bad_request("login_refused", "Silicon Accounts did not return an authorization code")
    })?;
    let cli = landing.cli.is_some();
    let secret =
        open(state, code, Some(landing), cli, if cli { None } else { Some(&landing.group) }, Some(Kind::Carbon))
            .await?;
    let s = load(state, &secret).await?;
    let done = cookie(state, LOGIN_COOKIE, "", 0);
    if let Some(port) = landing.cli {
        let handoff = URL_SAFE_NO_PAD.encode(crypto::random::<32>());
        sqlx::query("INSERT INTO account_handoffs (code_hash,state_hash,secret_enc,expires_at) VALUES ($1,$2,$3,now()+interval '2 minutes')")
            .bind(sha256_hex(&handoff)).bind(sha256_hex(landing.state.as_deref().unwrap_or_default())).bind(crypto::seal(&state.cfg.key,&secret)).execute(&state.store.pg).await?;
        let mut url = url::Url::parse(&format!("http://127.0.0.1:{port}/")).expect("loopback URL");
        url.query_pairs_mut()
            .append_pair("code", &handoff)
            .append_pair("state", landing.state.as_deref().unwrap_or_default());
        return Ok(([done], Redirect::to(url.as_str())).into_response());
    }
    let response = if landing.attempt_id.is_some() {
        popup(state, landing, true)
    } else {
        Redirect::to(&format!("{}{}", state.cfg.origin, landing.next)).into_response()
    };
    Ok((
        AppendHeaders([
            cookie(state, COOKIE, &secret, max_age(s.expires_at)),
            cookie(state, GROUP_COOKIE, &landing.group, 900 * 86_400),
            done,
        ]),
        response,
    )
        .into_response())
}
/// To the page that tells whoever opened the sign-in window how it went, and closes the window.
fn popup(state: &AppState, landing: &Landing, success: bool) -> Response {
    let attempt = landing.attempt_id.unwrap_or_default();
    let status = if success { "success" } else { "error" };
    Redirect::to(&format!("{}/signed-in.html?attempt_id={attempt}&status={status}", state.cfg.origin)).into_response()
}
#[derive(Deserialize)]
struct Exchange {
    slt: Option<String>,
    code: Option<String>,
    state: Option<String>,
    #[serde(default)]
    browser: bool,
    identity_kind: Option<Kind>,
}
async fn exchange(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Exchange>,
) -> Result<Response, ApiError> {
    if body.browser && !origin_ok(&headers, &state.cfg.origin) {
        return Err(bad_origin());
    }
    let browser_group = body.browser.then(|| group(&state, &headers));
    let secret = match (body.slt, body.code) {
        (Some(slt), None) if !slt.is_empty() => {
            open(&state, &slt, None, !body.browser, browser_group.as_deref(), body.identity_kind).await?
        }
        (None, Some(code)) if !body.browser => {
            let sealed:Option<String>=sqlx::query_scalar("DELETE FROM account_handoffs WHERE code_hash=$1 AND state_hash=$2 AND expires_at>now() RETURNING secret_enc")
                .bind(sha256_hex(&code)).bind(sha256_hex(body.state.as_deref().unwrap_or_default())).fetch_optional(&state.store.pg).await?;
            sealed.and_then(|s| crypto::open(&state.cfg.key, &s)).ok_or_else(expired)?
        }
        _ => {
            return Err(ApiError::bad_request("invalid_exchange", "provide one short-lived token or CLI handoff code"));
        }
    };
    let s = load(&state, &secret).await?;
    let mut response = s.public(&state);
    if let Some(group) = browser_group {
        return Ok((
            AppendHeaders([
                cookie(&state, COOKIE, &secret, max_age(s.expires_at)),
                cookie(&state, GROUP_COOKIE, &group, 900 * 86_400),
            ]),
            Json(response),
        )
            .into_response());
    }
    response["session_token"] = json!(secret);
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(response)).into_response())
}
async fn open(
    state: &AppState,
    credential: &str,
    landing: Option<&Landing>,
    cli: bool,
    group: Option<&str>,
    kind: Option<Kind>,
) -> Result<String, ApiError> {
    let login_hash =
        sha256_hex(&format!("accounts:{}:{credential}", landing.map(|l| l.nonce.as_str()).unwrap_or("slt")));
    let derive = |what: &str| crypto::hmac_sha256_hex(&state.cfg.key, format!("{what}:{login_hash}").as_bytes());
    let secret = derive(&format!("accounts-session:{cli}"));
    let secret = if cli { format!("{CLI_PREFIX}{secret}") } else { secret };
    let id_hash = sha256_hex(&secret);
    let group = group.map(sha256_hex);
    // Whether this sign-in already finished here. Only the sealed browser landing can recover a
    // callback response; an SLT stays single-use.
    let finished = async || {
        let sql = "SELECT r.id_hash=$2 AND r.created_at>now()-interval '2 minutes' AND EXISTS (SELECT 1 FROM account_sessions s WHERE s.id_hash=$2 AND s.browser_group IS NOT DISTINCT FROM $3 AND s.expires_at>now()) FROM account_login_receipts r WHERE r.login_hash=$1";
        let ours: Option<bool> = sqlx::query_scalar(sql)
            .bind(&login_hash)
            .bind(&id_hash)
            .bind(&group)
            .fetch_optional(&state.store.pg)
            .await?;
        match ours {
            Some(ours) if !ours || landing.is_none() => Err(expired()),
            ours => Ok(ours.is_some()),
        }
    };
    if finished().await? {
        return Ok(secret);
    }
    // Whoever retries a sign-in presents the same credential, so its key is derived from that and
    // needs no row: Accounts replays the first exchange instead of refusing a spent grant.
    let (key, asked) = (derive("accounts-exchange"), Utc::now());
    let accept = |account: &Account| kind.is_none_or(|kind| kind == account.kind);
    let tokens = match landing {
        Some(landing) => state.accounts.code(credential, &callback_url(state), &landing.verifier, &key, accept).await,
        None => state.accounts.exchange(credential, &key, accept).await,
    }
    .map_err(|e| match e {
        AccountsError::Refused { code } if code == "invalid_grant" || code.starts_with("exchange_") => {
            ApiError::unauthorized("invalid_slt", "Silicon Accounts refused the expired or already used login token")
        }
        AccountsError::Rejected => ApiError::unauthorized(
            "identity_kind_mismatch",
            "Silicon Accounts returned an account this sign-in does not accept",
        ),
        e => e.into(),
    })?;
    let account = &tokens.account;
    let mut tx = state.store.pg.begin().await?;
    let receipt =
        sqlx::query("INSERT INTO account_login_receipts (login_hash,id_hash) VALUES ($1,$2) ON CONFLICT DO NOTHING")
            .bind(&login_hash)
            .bind(&id_hash)
            .execute(&mut *tx)
            .await?;
    if receipt.rows_affected() == 0 {
        // The same sign-in, sent twice, finished first with these same tokens.
        tx.rollback().await?;
        return finished().await?.then_some(secret).ok_or_else(expired);
    }
    sqlx::query("INSERT INTO account_owners (uuid,namespace,actor,kind) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING")
        .bind(account.uuid)
        .bind(account.uuid.to_string())
        .bind(&account.id)
        .bind(account.kind.as_str())
        .execute(&mut *tx)
        .await?;
    let revived = sqlx::query("UPDATE account_owners SET active=true WHERE uuid=$1 AND NOT active")
        .bind(account.uuid)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        > 0;
    let renamed = rename(&mut tx, account.uuid, &account.id, asked).await?;
    sqlx::query("INSERT INTO account_sessions (id_hash,account_uuid,actor,kind,access_token_enc,refresh_token_enc,access_expires_at,expires_at,browser_group,secret_enc,world) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)")
        .bind(&id_hash).bind(account.uuid).bind(&account.id).bind(account.kind.as_str()).bind(crypto::seal(&state.cfg.key,&tokens.oat)).bind(crypto::seal(&state.cfg.key,&tokens.ort)).bind(tokens.access_expires_at).bind(tokens.expires_at).bind(&group).bind(crypto::seal(&state.cfg.key,&secret)).bind(&state.accounts.world).execute(&mut *tx).await?;
    tx.commit().await?;
    if revived || renamed {
        state.accounts.forget(account.uuid);
        engine::changed();
    }
    Ok(secret)
}
/// The session behind a secret, from memory while it is trusted.
///
/// Worst-case staleness: logout, refresh, sign-out notices and account changes handled by this
/// process apply at once. A sign-out at Accounts whose notice never came, or a change made by the
/// other backend while a deploy hands over, is seen within `MARGIN` (60 s) of the last check: the
/// promise sessions already had, because the cached answer ends when that check does.
pub async fn load(state: &AppState, secret: &str) -> Result<Session, ApiError> {
    let id = sha256_hex(secret);
    state.accounts.sessions.get(&id, || settle(state.clone(), id.clone())).await
}
#[derive(sqlx::FromRow)]
struct Stored {
    uuid: Uuid,
    actor: String,
    namespace: String,
    access_token_enc: String,
    refresh_token_enc: String,
    access_expires_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    checked_at: DateTime<Utc>,
}
/// Refreshes or checks the session until its row needs neither. Every step is one compare-and-swap
/// on what was read, so whoever loses a race, to another process, a logout or a notice, reads again.
async fn settle(state: AppState, id: String) -> Answer<Session> {
    for _ in 0..8 {
        let sql = "SELECT o.uuid,o.actor,o.namespace,s.access_token_enc,s.refresh_token_enc,s.access_expires_at,s.expires_at,s.checked_at FROM account_sessions s JOIN account_owners o ON o.uuid=s.account_uuid AND o.active WHERE s.id_hash=$1 AND s.world=$2";
        let row: Option<Stored> =
            sqlx::query_as(sql).bind(&id).bind(&state.accounts.world).fetch_optional(&state.store.pg).await?;
        let s = row.ok_or_else(unauthenticated)?;
        let now = Utc::now();
        if s.expires_at <= now {
            return Err(expired());
        }
        // In a sign-in's last minutes its access token ends with it, and no refresh can extend that.
        let last = s.expires_at - s.access_expires_at < MARGIN;
        if s.access_expires_at - now < MARGIN && !last {
            refresh(&state, &id, &s).await?;
        } else if now - s.checked_at >= MARGIN {
            check(&state, &id, &s).await?;
        } else {
            let kind = Kind::of(&s.actor).ok_or_else(unauthenticated)?;
            let end = if last { s.expires_at } else { s.access_expires_at - MARGIN };
            let trusted = ((s.checked_at + MARGIN).min(end) - now).to_std().unwrap_or_default();
            let identity = Identity { uuid: s.uuid, id: s.actor, kind, org: s.namespace };
            return Ok((Session { id_hash: id, identity, expires_at: s.expires_at }, Instant::now() + trusted));
        }
    }
    Err(AccountsError::Unavailable("this session is being renewed; retry shortly".into()).into())
}
fn unseal(state: &AppState, sealed: &str) -> Result<String, ApiError> {
    crypto::open(&state.cfg.key, sealed).ok_or_else(unauthenticated)
}
/// One rotation of the refresh token. Its key is committed before anything is sent, so after a lost
/// reply, a crash or beside another process everyone repeats the same operation and is answered
/// with the same tokens; a spent token under any other key would revoke the whole sign-in.
async fn refresh(state: &AppState, id: &str, s: &Stored) -> Result<(), ApiError> {
    let sql = "UPDATE account_sessions SET refresh_key=COALESCE(refresh_key,$3),refresh_started_at=COALESCE(refresh_started_at,now()) WHERE id_hash=$1 AND refresh_token_enc=$2 RETURNING refresh_key,refresh_started_at";
    let operation: Option<(String, DateTime<Utc>)> = sqlx::query_as(sql)
        .bind(id)
        .bind(&s.refresh_token_enc)
        .bind(Uuid::new_v4().to_string())
        .fetch_optional(&state.store.pg)
        .await?;
    let Some((key, started)) = operation else { return Ok(()) };
    let asked = Utc::now();
    let token = unseal(state, &s.refresh_token_enc)?;
    let same = |account: &Account| account.uuid == s.uuid && Kind::of(&s.actor) == Some(account.kind);
    match state.accounts.refresh(&token, &key, same).await {
        Ok(tokens) => {
            let mut tx = state.store.pg.begin().await?;
            // A sign-out notice that arrived meanwhile reset `checked_at`; it still wants its check.
            let saved = sqlx::query("UPDATE account_sessions SET access_token_enc=$3,refresh_token_enc=$4,access_expires_at=$5,expires_at=$6,checked_at=CASE WHEN checked_at=$7 THEN $8 ELSE checked_at END,refresh_key=NULL,refresh_started_at=NULL WHERE id_hash=$1 AND refresh_key=$2")
                .bind(id).bind(&key).bind(crypto::seal(&state.cfg.key,&tokens.oat)).bind(crypto::seal(&state.cfg.key,&tokens.ort)).bind(tokens.access_expires_at).bind(tokens.expires_at).bind(s.checked_at).bind(asked).execute(&mut *tx).await?;
            // Signed out, or saved by another process: a late reply changes nothing.
            if saved.rows_affected() == 0 {
                return Ok(());
            }
            let renamed = rename(&mut tx, s.uuid, &tokens.account.id, started).await?;
            tx.commit().await?;
            if renamed {
                state.accounts.forget(s.uuid);
                engine::changed();
            }
            Ok(())
        }
        // The last two mean a successor exists. If another process saved it, this row has moved on
        // and is read again; if nobody did, only a new sign-in helps.
        Err(AccountsError::Refused { code })
            if matches!(code.as_str(), "invalid_grant" | "refresh_superseded" | "refresh_result_unavailable") =>
        {
            let gone = sqlx::query("DELETE FROM account_sessions WHERE id_hash=$1 AND refresh_key=$2");
            ended(gone.bind(id).bind(&key).execute(&state.store.pg).await?.rows_affected())
        }
        Err(e) => Err(e.into()),
    }
}
/// Asks Accounts whether the sign-in is still live.
async fn check(state: &AppState, id: &str, s: &Stored) -> Result<(), ApiError> {
    let asked = Utc::now();
    let proof = state.accounts.introspect(&unseal(state, &s.access_token_enc)?).await?;
    if !proof.active {
        let gone = sqlx::query("DELETE FROM account_sessions WHERE id_hash=$1 AND access_token_enc=$2");
        return ended(gone.bind(id).bind(&s.access_token_enc).execute(&state.store.pg).await?.rows_affected());
    }
    if proof.sub != Some(s.uuid) || proof.kind != Kind::of(&s.actor) {
        return Err(AccountsError::Rejected.into());
    }
    sqlx::query("UPDATE account_sessions SET checked_at=$3 WHERE id_hash=$1 AND checked_at=$2")
        .bind(id)
        .bind(s.checked_at)
        .bind(asked)
        .execute(&state.store.pg)
        .await?;
    Ok(())
}
fn ended(rows: u64) -> Result<(), ApiError> {
    if rows == 0 { Ok(()) } else { Err(expired()) }
}
pub fn guard_context(headers: &HeaderMap, secret: &str) -> Result<(), ApiError> {
    if headers.get("x-spacestation-context").and_then(|v| v.to_str().ok()) != Some(sha256_hex(secret).as_str()) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "context_changed",
            "The selected account changed. Reload this page before continuing.",
        ));
    }
    Ok(())
}
async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let cli = bearer(&headers);
    if cli.is_some_and(|s| !s.starts_with(CLI_PREFIX)) {
        return Err(ApiError::unauthorized("unsupported_bearer", "log out with a session credential"));
    }
    if cli.is_none() && !origin_ok(&headers, &state.cfg.origin) {
        return Err(bad_origin());
    }
    let secret = cli.map(str::to_owned).or_else(|| cookie_value(&state, &headers));
    if let Some(secret) = secret {
        if cli.is_none() {
            guard_context(&headers, &secret)?;
        }
        let id = sha256_hex(&secret);
        let gone: Option<(String, String)> =
            sqlx::query_as("DELETE FROM account_sessions WHERE id_hash=$1 RETURNING refresh_token_enc,world")
                .bind(&id)
                .fetch_optional(&state.store.pg)
                .await?;
        state.accounts.sessions.forget(&id);
        // A token another Accounts issued, before the address changed, is not this one's to see.
        let token = gone.filter(|(_, world)| *world == state.accounts.world).map(|(token, _)| token);
        if let Some(token) = token.and_then(|t| crypto::open(&state.cfg.key, &t)) {
            let state = state.clone();
            tokio::spawn(async move {
                if let Err(e) = state.accounts.revoke(&token).await {
                    tracing::warn!("account logout revocation unavailable: {e:?}");
                }
            });
        }
    }
    if cli.is_some() {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let next:Option<(String,DateTime<Utc>)>=sqlx::query_as("SELECT secret_enc,expires_at FROM account_sessions WHERE browser_group=$1 AND world=$2 AND expires_at>now() ORDER BY created_at DESC LIMIT 1").bind(sha256_hex(&group(&state, &headers))).bind(&state.accounts.world).fetch_optional(&state.store.pg).await?;
    let (secret, age) =
        next.and_then(|(s, e)| crypto::open(&state.cfg.key, &s).map(|s| (s, max_age(e)))).unwrap_or_default();
    Ok(([cookie(&state, COOKIE, &secret, age)], StatusCode::NO_CONTENT).into_response())
}
async fn contexts(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let selected = cookie_value(&state, &headers).map(|s| sha256_hex(&s));
    let rows:Vec<(String,Uuid,String,DateTime<Utc>)>=sqlx::query_as("SELECT s.id_hash,o.uuid,o.actor,s.expires_at FROM account_sessions s JOIN account_owners o ON o.uuid=s.account_uuid AND o.active WHERE s.browser_group=$1 AND s.world=$2 AND s.expires_at>now() ORDER BY s.created_at DESC").bind(sha256_hex(&group(&state, &headers))).bind(&state.accounts.world).fetch_all(&state.store.pg).await?;
    Ok(Json(json!(rows.into_iter().map(|(context_id,uuid,actor,expires_at)|json!({"selected":selected.as_ref()==Some(&context_id),"context_id":context_id,"uuid":uuid,"actor":actor,"expires_at":expires_at})).collect::<Vec<_>>())))
}
#[derive(Deserialize)]
struct Selection {
    context_id: String,
}
async fn select_context(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Selection>,
) -> Result<Response, ApiError> {
    if !origin_ok(&headers, &state.cfg.origin) {
        return Err(bad_origin());
    }
    // Selection names its target explicitly; the saved-account cookie proves ownership even
    // after the previously selected session expired or was revoked.
    let secret:Option<String>=sqlx::query_scalar("SELECT secret_enc FROM account_sessions WHERE id_hash=$1 AND browser_group=$2 AND world=$3 AND expires_at>now()").bind(&body.context_id).bind(sha256_hex(&group(&state, &headers))).bind(&state.accounts.world).fetch_optional(&state.store.pg).await?;
    let secret = secret.and_then(|s| crypto::open(&state.cfg.key, &s)).ok_or_else(expired)?;
    let s = load(&state, &secret).await?;
    Ok(([cookie(&state, COOKIE, &secret, max_age(s.expires_at))], StatusCode::NO_CONTENT).into_response())
}
