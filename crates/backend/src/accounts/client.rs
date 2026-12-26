//! Silicon Accounts OAuth endpoints; app credentials stay on the server. Every grant travels under
//! an idempotency key, so a reply that never arrived is asked for again instead of being lost.
use super::{Kind, session::Session};
use crate::{
    cache::Cache,
    config::Config,
    http::{ApiError, auth::Principal},
};
use axum::http::StatusCode;
use chrono::{DateTime, TimeDelta, Utc};
use serde::Deserialize;
use serde_json::Value;
use space_station_shared::endpoints::{self, ACCOUNTS_BACKEND, ACCOUNTS_PAGES};
use space_station_shared::secrets::sha256_hex;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Semaphore};
use url::Url;
use uuid::Uuid;

const TIMEOUT: Duration = Duration::from_secs(15);
/// Requests in flight at once: every browser reconnecting after a deploy must not become a flood.
const IN_FLIGHT: usize = 64;
/// How long the address of the sign-in page is believed.
const SIGN_IN_PAGE_FOR: Duration = Duration::from_secs(3600);

pub struct Client {
    http: reqwest::Client,
    url: String,
    app: String,
    secret: String,
    turns: Semaphore,
    sign_in_page: Mutex<Option<(Instant, Url)>>,
    /// Which Accounts and app a session belongs to: a token is never sent to another one.
    pub world: String,
    /// What live credentials resolved to, keyed by their hash.
    pub sessions: Cache<Session>,
    pub tokens: Cache<Principal>,
}
#[derive(Deserialize)]
pub struct Account {
    pub uuid: Uuid,
    pub id: String,
    pub kind: Kind,
}
pub struct Tokens {
    pub oat: String,
    pub ort: String,
    pub account: Account,
    pub access_expires_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}
#[derive(Deserialize)]
pub struct Introspection {
    pub active: bool,
    pub sub: Option<Uuid>,
    pub kind: Option<Kind>,
    pub exp: Option<i64>,
    pub aud: Option<String>,
    pub client_id: Option<String>,
}
#[derive(Debug)]
pub enum AccountsError {
    Refused {
        code: String,
    },
    /// Tokens arrived for an account this sign-in cannot use, and were revoked.
    Rejected,
    Unavailable(String),
}
impl From<AccountsError> for ApiError {
    fn from(e: AccountsError) -> Self {
        match e {
            AccountsError::Refused { code } => ApiError::new(
                StatusCode::BAD_GATEWAY,
                "accounts_refused",
                format!("Silicon Accounts refused the request ({code})"),
            ),
            AccountsError::Rejected => ApiError::new(
                StatusCode::BAD_GATEWAY,
                "accounts_inconsistent",
                "Silicon Accounts returned a different account",
            ),
            AccountsError::Unavailable(message) => {
                ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "accounts_unavailable", message)
            }
        }
    }
}
/// Who issues the tokens, and to whom. The hosted Accounts goes by the address of its pages, its issuer,
/// wherever its backend answers; any other one by its only address.
fn world(accounts: &str, app: &str) -> String {
    let issuer = if accounts == ACCOUNTS_BACKEND.default { ACCOUNTS_PAGES.default } else { accounts };
    sha256_hex(&format!("{issuer}:{app}"))
}

impl Client {
    pub async fn connect(cfg: &Config) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .user_agent("space-station")
                .build()?,
            url: cfg.accounts_backend_url.clone(),
            app: cfg.accounts_app_id.clone(),
            secret: cfg.accounts_app_secret.clone(),
            turns: Semaphore::new(IN_FLIGHT),
            sign_in_page: Mutex::default(),
            world: world(&cfg.accounts_backend_url, &cfg.accounts_app_id),
            sessions: Cache::default(),
            tokens: Cache::default(),
        })
    }
    /// The account signed out, was renamed or lost access: the next use of any of its credentials
    /// reads PostgreSQL. Call it once the change is committed.
    pub fn forget(&self, owner: Uuid) {
        self.sessions.forget_if(|session| session.identity.uuid == owner);
        self.tokens.forget_if(|principal| principal.owner() == owner);
    }
    /// Where people sign in, as this Accounts says itself. While it cannot be asked, its last answer stands.
    pub async fn sign_in_page(&self) -> Result<Url, AccountsError> {
        let mut known = self.sign_in_page.lock().await;
        if let Some((asked, page)) = &*known
            && asked.elapsed() < SIGN_IN_PAGE_FOR
        {
            return Ok(page.clone());
        }
        let ask = async || {
            let request = self.http.get(format!("{}/.well-known/openid-configuration", self.url));
            let about: Value = request.send().await?.error_for_status()?.json().await?;
            let page = Url::parse(about["authorization_endpoint"].as_str().unwrap_or_default())?;
            endpoints::checked(&page.origin().ascii_serialization())?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(page)
        };
        match (ask().await, &*known) {
            (Ok(page), _) => {
                *known = Some((Instant::now(), page.clone()));
                Ok(page)
            }
            (Err(_), Some((_, page))) => Ok(page.clone()),
            (Err(e), None) => {
                tracing::warn!("where to sign in could not be read from Silicon Accounts: {e}");
                Err(AccountsError::Unavailable("Silicon Accounts could not be reached; retry shortly".into()))
            }
        }
    }
    async fn request(&self, path: &str, form: &[(&str, &str)], key: Option<&str>) -> Result<Value, AccountsError> {
        let unavailable = |why: &str| AccountsError::Unavailable(format!("Silicon Accounts {why}; retry shortly"));
        let _turn =
            tokio::time::timeout(TIMEOUT, self.turns.acquire()).await.map_err(|_| unavailable("is not keeping up"))?;
        let mut request =
            self.http.post(format!("{}{path}", self.url)).basic_auth(&self.app, Some(&self.secret)).form(form);
        if let Some(key) = key {
            request = request.header("idempotency-key", key);
        }
        let response = request.send().await.map_err(|_| unavailable("could not be reached"))?;
        let status = response.status();
        let body: Value = response.json().await.map_err(|_| unavailable("returned an unreadable response"))?;
        if status.is_success() {
            return Ok(body);
        }
        let code = body["error"].as_str().or(body["error"]["code"].as_str()).unwrap_or("unknown_error");
        // `refresh_in_progress` and `exchange_in_progress`: the first copy of this request still runs.
        if status.is_server_error() || status.as_u16() == 429 || code.ends_with("_in_progress") {
            return Err(unavailable("is temporarily unavailable"));
        }
        Err(AccountsError::Refused { code: code.into() })
    }
    /// One grant under its saved key. Accounts answers a repeated key with the original tokens, so
    /// a lost reply is simply asked for again, here for a few seconds and later by the next caller.
    /// Tokens for an account `accept` turns down are revoked: nobody will ever hold them.
    async fn token(
        &self,
        form: &[(&str, &str)],
        key: &str,
        accept: impl Fn(&Account) -> bool,
    ) -> Result<Tokens, AccountsError> {
        #[derive(Deserialize)]
        struct Reply {
            access_token: String,
            refresh_token: String,
            token_type: String,
            /// What is left of the access token: zero when an old reply is replayed.
            expires_in: i64,
            refresh_token_expires_at: DateTime<Utc>,
            account: Account,
        }
        let began = Instant::now();
        let body = loop {
            match self.request("/v1/oauth/token", form, Some(key)).await {
                Err(AccountsError::Unavailable(_)) if began.elapsed() < Duration::from_secs(5) => {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                answer => break answer?,
            }
        };
        let r: Reply = serde_json::from_value(body)
            .map_err(|_| AccountsError::Unavailable("Silicon Accounts returned an invalid token response".into()))?;
        if r.token_type != "Bearer"
            || r.access_token.is_empty()
            || r.refresh_token.is_empty()
            || r.refresh_token_expires_at <= Utc::now()
            || r.account.uuid.is_nil()
            || Kind::of(&r.account.id) != Some(r.account.kind)
            || !accept(&r.account)
        {
            if let Err(e) = self.revoke(&r.refresh_token).await {
                tracing::warn!("rejected account tokens could not be revoked: {e:?}");
            }
            return Err(AccountsError::Rejected);
        }
        Ok(Tokens {
            oat: r.access_token,
            ort: r.refresh_token,
            account: r.account,
            access_expires_at: Utc::now() + TimeDelta::seconds(r.expires_in.clamp(0, 1800)),
            expires_at: r.refresh_token_expires_at,
        })
    }
    pub async fn exchange(
        &self,
        slt: &str,
        key: &str,
        accept: impl Fn(&Account) -> bool,
    ) -> Result<Tokens, AccountsError> {
        self.token(&[("grant_type", "urn:silicon:params:oauth:grant-type:slt"), ("slt", slt)], key, accept).await
    }
    pub async fn code(
        &self,
        code: &str,
        redirect: &str,
        verifier: &str,
        key: &str,
        accept: impl Fn(&Account) -> bool,
    ) -> Result<Tokens, AccountsError> {
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect),
            ("code_verifier", verifier),
        ];
        self.token(&form, key, accept).await
    }
    pub async fn refresh(
        &self,
        token: &str,
        key: &str,
        accept: impl Fn(&Account) -> bool,
    ) -> Result<Tokens, AccountsError> {
        self.token(&[("grant_type", "refresh_token"), ("refresh_token", token)], key, accept).await
    }
    pub async fn introspect(&self, token: &str) -> Result<Introspection, AccountsError> {
        let proof: Introspection =
            serde_json::from_value(self.request("/v1/oauth/introspect", &[("token", token)], None).await?)
                .map_err(|_| AccountsError::Unavailable("Silicon Accounts returned an invalid introspection".into()))?;
        if proof.active
            && (proof.aud.as_deref() != Some(&self.app)
                || proof.client_id.as_deref() != Some(&self.app)
                || proof.sub.is_none()
                || proof.exp.is_none_or(|e| e <= Utc::now().timestamp()))
        {
            return Err(AccountsError::Unavailable("Silicon Accounts returned a mismatched token audience".into()));
        }
        Ok(proof)
    }
    pub async fn revoke(&self, token: &str) -> Result<(), AccountsError> {
        self.request("/v1/oauth/revoke", &[("token", token)], None).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_belongs_to_an_accounts_and_not_to_where_it_answers() {
        // What production has stored since before its backend had an address of its own.
        let hosted = "34ca595ffc3685e89a9c2786c063b1e2f8c4eb970d66cf8a0c4877cba86e49e2";
        assert_eq!(world("https://backend.accounts.teamofsilicons.com", "spacestation"), hosted);
        for (accounts, app) in [
            ("https://backend.accounts.example", "spacestation"),
            ("http://localhost:9000", "spacestation"),
            ("https://backend.accounts.teamofsilicons.com", "another"),
        ] {
            assert_ne!(world(accounts, app), hosted, "{accounts} {app}");
        }
    }
}
