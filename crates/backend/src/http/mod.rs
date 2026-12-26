//! The HTTP layer: the router that mounts every module under `/api`, the shared `AppState`, and
//! `ApiError`, the one error shape every response uses: `{"error": {"code", "message"}}`. The
//! `Json`, `Path` and `Query` extractors here are axum's with that envelope on rejection.

pub mod auth;

use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use axum::Router;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts, State};
use axum::http::{HeaderName, HeaderValue, Method, Request, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Serialize;
use serde_json::json;
use serde_json::value::RawValue;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tower_http::CompressionLevel;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::SizeAbove;
use tower_http::cors::CorsLayer;

use crate::accounts;
use crate::cache::Cache;
use crate::config::Config;
use crate::sql::GuardError;
use crate::store::{ChError, Lease, Store};
use crate::{
    access, activity, dev_errors, ingest, live, notifications, query, tables, tokens, triggers, webhooks, windows,
};

#[derive(Clone)]
pub struct AppState(pub Arc<Inner>);

pub struct Inner {
    pub cfg: Config,
    pub store: Store,
    pub accounts: accounts::Client,
    pub lease: Lease,
    /// Set first on a stop: this process is not ready any more, and no timed work begins.
    pub stop: watch::Receiver<bool>,
    /// Set once nobody is sent here any more: open connections end.
    pub closing: watch::Receiver<bool>,
    /// A permit for each piece of work that the end of the process waits for; see `hold`.
    pub busy: Arc<Semaphore>,
    /// Runs that store at once. Each keeps a Postgres connection until it is done, and requests need
    /// the rest of the pool.
    pub storing: Semaphore,
    /// The other copies are still to be told of something (`news::tell`).
    pub untold: AtomicBool,
    pub triggers: Arc<triggers::Registry>,
    pub hub: live::Hub,
    pub keys: ingest::Keys,
    pub visible: access::Cache,
    pub answers: Cache<Arc<RawValue>>,
    pub activity: Cache<activity::Activity>,
    pub totals: Cache<activity::Totals>,
}

impl Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

/// The pages live at another address, and theirs is the only one whose scripts may call with the
/// session cookie and read the answer.
fn pages_only(origin: &str) -> CorsLayer {
    CorsLayer::new()
        .allow_origin(HeaderValue::from_str(origin).expect("an origin is ASCII"))
        .allow_credentials(true)
        .allow_methods([Method::GET, Method::POST, Method::PUT, Method::DELETE])
        .allow_headers([header::CONTENT_TYPE, HeaderName::from_static("x-spacestation-context")])
        .max_age(std::time::Duration::from_secs(7200))
}

impl AppState {
    /// The process does not end before this is dropped, if that is soon.
    pub fn hold(&self) -> Option<OwnedSemaphorePermit> {
        self.busy.clone().try_acquire_owned().ok()
    }

    /// Work nobody waits for but the end of the process.
    pub fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) {
        let hold = self.hold();
        tokio::spawn(async move {
            work.await;
            drop(hold);
        });
    }
}

pub fn router(state: AppState) -> Router {
    let cors = pages_only(&state.cfg.origin);
    let api = Router::new()
        .route("/health", get(health))
        .merge(auth::routes())
        .merge(accounts::session::routes())
        .merge(accounts::webhook::routes())
        .merge(tables::routes())
        .merge(query::routes())
        .merge(tokens::routes())
        .merge(webhooks::routes())
        .merge(windows::routes())
        .merge(dev_errors::routes())
        .merge(ingest::routes())
        .merge(live::routes())
        .merge(notifications::routes());
    Router::new()
        .nest("/api", api)
        .route("/healthz", get(async || "ok"))
        .route("/readyz", get(ready))
        .fallback(async || ApiError::not_found("route"))
        .layer(CompressionLayer::new().quality(CompressionLevel::Fastest).compress_when(SizeAbove::new(1024)))
        .layer(middleware::from_fn_with_state(state.clone(), every_response))
        .layer(cors)
        .with_state(state)
}

/// Keep account data and credentials out of browser and proxy caches. On a stop, whoever asks here
/// goes elsewhere with the next request, before this connection is closed under it.
async fn every_response(State(state): State<AppState>, req: Request<axum::body::Body>, next: Next) -> Response {
    let mut response = next.run(req).await;
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if *state.stop.borrow() && response.status() != StatusCode::SWITCHING_PROTOCOLS {
        response.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    response
}

/// Whether requests should be sent here: without Postgres and Redis nothing can be taken in. ClickHouse
/// or Silicon Accounts being away is no reason to send everybody away from every copy.
async fn ready(State(state): State<AppState>) -> Response {
    answers(&state, false).await
}

/// Readiness checks the stores used by real requests. Failures reveal no connection details,
/// and a stuck dependency cannot keep a proxy's health probe waiting indefinitely. Not ready is
/// not down: while ClickHouse is away, records are still taken in and wait in Redis.
async fn health(State(state): State<AppState>) -> Response {
    answers(&state, true).await
}

async fn answers(state: &AppState, clickhouse: bool) -> Response {
    let check = async {
        let mut redis = state.store.redis.clone();
        let ping = redis::cmd("PING");
        let (pg, redis, ch) = tokio::join!(
            sqlx::query("SELECT 1").execute(&state.store.pg),
            ping.query_async::<String>(&mut redis),
            async { !clickhouse || state.store.ch.query_admin("SELECT 1 FORMAT JSONEachRow", &[]).await.is_ok() },
        );
        pg.is_ok() && redis.is_ok() && ch
    };
    let ready =
        !*state.stop.borrow() && tokio::time::timeout(std::time::Duration::from_secs(3), check).await.unwrap_or(false);
    if ready {
        Json(json!({"status": "ok"})).into_response()
    } else {
        ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "not_ready", "a required service is unavailable").into_response()
    }
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: impl Into<String>, message: impl Into<String>) -> Self {
        ApiError { status, code: code.into(), message: message.into() }
    }

    pub fn bad_request(code: &str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    pub fn unauthorized(code: &str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, code, message)
    }

    pub fn forbidden() -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", "no access")
    }

    pub fn not_found(what: &str) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", format!("{what} not found"))
    }

    /// Logged in full, answered without detail.
    pub fn internal(what: &str, e: impl std::fmt::Display) -> Self {
        tracing::warn!("{what}: {e}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, what, format!("{what} error"))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, axum::Json(json!({"error": {"code": self.code, "message": self.message}}))).into_response()
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        Self::internal("database", e)
    }
}

impl From<redis::RedisError> for ApiError {
    fn from(e: redis::RedisError) -> Self {
        Self::internal("redis", e)
    }
}

impl From<ChError> for ApiError {
    fn from(e: ChError) -> Self {
        match e {
            ChError::Transport(e) => Self::new(StatusCode::SERVICE_UNAVAILABLE, "clickhouse_unavailable", e),
            ChError::Http { message, .. } => Self::bad_request("query_failed", message),
            ChError::Busy => Self::new(StatusCode::SERVICE_UNAVAILABLE, "busy", e.to_string()),
        }
    }
}

impl From<GuardError> for ApiError {
    fn from(e: GuardError) -> Self {
        Self::bad_request(e.code(), e.to_string())
    }
}

impl From<JsonRejection> for ApiError {
    fn from(e: JsonRejection) -> Self {
        Self::bad_request("bad_json", e.body_text())
    }
}

impl From<PathRejection> for ApiError {
    fn from(e: PathRejection) -> Self {
        Self::bad_request("bad_path", e.body_text())
    }
}

impl From<QueryRejection> for ApiError {
    fn from(e: QueryRejection) -> Self {
        Self::bad_request("bad_query", e.body_text())
    }
}

#[derive(FromRequest)]
#[from_request(via(axum::Json), rejection(ApiError))]
pub struct Json<T>(pub T);

impl<T: Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        axum::Json(self.0).into_response()
    }
}

#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(ApiError))]
pub struct Path<T>(pub T);

#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Query), rejection(ApiError))]
pub struct Query<T>(pub T);
