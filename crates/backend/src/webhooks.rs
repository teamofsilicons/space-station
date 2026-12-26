//! Webhook settings. Org webhooks are notification recipients (`webhook:{id}`), and deleting one
//! takes it out of every recipients list in the same transaction; a silicon's own delivery webhook
//! is where `@silicon` recipients land, set with PUT and dropped with DELETE. Secrets are sealed
//! and shown once. `validate_url` and `sign` are what the notification engine uses on every send.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{delete, get, put};
use chrono::{DateTime, Utc};
use reqwest::Client;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use space_station_shared::secrets::webhook_secret;
use url::{Host, Url};
use uuid::Uuid;

use crate::accounts::{Identity, Kind};
use crate::http::auth::Auth;
use crate::http::{ApiError, AppState, Json, Path};
use crate::news::{self, News};
use crate::{crypto, notifications};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/webhooks", get(list).post(create))
        .route("/webhooks/{id}", delete(remove))
        .route("/silicon-webhook", put(silicon).delete(silicon_remove))
}

#[derive(sqlx::FromRow, Serialize)]
struct Webhook {
    id: Uuid,
    url: String,
    created_by: String,
    created_at: DateTime<Utc>,
}

async fn list(State(state): State<AppState>, auth: Auth) -> Result<Json<Vec<Webhook>>, ApiError> {
    auth.actor()?;
    let sql =
        "SELECT id, url, created_by, created_at FROM webhooks WHERE org = $1 AND actor IS NULL ORDER BY created_at";
    Ok(Json(sqlx::query_as(sql).bind(auth.org()).fetch_all(&state.store.pg).await?))
}

#[derive(Deserialize)]
struct Body {
    url: String,
}

async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Json(body): Json<Body>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let me = auth.actor()?;
    let url = validate_url(&body.url, state.cfg.allow_private_webhooks).await?.url;
    let (id, secret) = (Uuid::new_v4(), webhook_secret());
    sqlx::query("INSERT INTO webhooks (id, org, url, secret_enc, created_by) VALUES ($1, $2, $3, $4, $5)")
        .bind(id)
        .bind(&me.org)
        .bind(&url)
        .bind(crypto::seal(&state.cfg.key, &secret))
        .bind(&me.id)
        .execute(&state.store.pg)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({"id": id, "url": url, "secret": secret}))))
}

/// Deleting a webhook also strikes `webhook:{id}` from every notification's recipients in the account,
/// in the same transaction, so no list goes on naming a target that no longer exists.
async fn remove(State(state): State<AppState>, auth: Auth, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    auth.actor()?;
    let mut tx = state.store.pg.begin().await?;
    let sql = "DELETE FROM webhooks WHERE org = $1 AND id = $2 AND actor IS NULL";
    let deleted = sqlx::query(sql).bind(auth.org()).bind(id).execute(&mut *tx).await?.rows_affected();
    if deleted == 0 {
        return Err(ApiError::not_found("webhook"));
    }
    let pruned = notifications::forget_recipient(&mut tx, auth.org(), &format!("webhook:{id}")).await?;
    tx.commit().await?;
    if pruned > 0 {
        news::tell(&state, vec![News::Notifications]).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Only a silicon has a delivery webhook.
fn silicon_only(me: &Identity) -> Result<(), ApiError> {
    match me.kind {
        Kind::Silicon => Ok(()),
        Kind::Carbon => {
            Err(ApiError::new(StatusCode::FORBIDDEN, "silicons_only", "only a silicon has a delivery webhook"))
        }
    }
}

/// The calling silicon's delivery webhook; every PUT replaces the URL and mints a new secret.
async fn silicon(State(state): State<AppState>, auth: Auth, Json(body): Json<Body>) -> Result<Json<Value>, ApiError> {
    let me = auth.actor()?;
    silicon_only(me)?;
    let url = validate_url(&body.url, state.cfg.allow_private_webhooks).await?.url;
    let secret = webhook_secret();
    sqlx::query(
        "INSERT INTO webhooks (id, org, url, secret_enc, actor, created_by) VALUES ($1, $2, $3, $4, $5, $5) \
         ON CONFLICT (org, actor) WHERE actor IS NOT NULL DO UPDATE SET url = EXCLUDED.url, secret_enc = EXCLUDED.secret_enc, \
         created_at = now()",
    )
    .bind(Uuid::new_v4())
    .bind(&me.org)
    .bind(&url)
    .bind(crypto::seal(&state.cfg.key, &secret))
    .bind(&me.id)
    .execute(&state.store.pg)
    .await?;
    Ok(Json(json!({"url": url, "secret": secret})))
}

/// The calling silicon drops its delivery webhook; its subscriptions stay, and deliver again the
/// moment it sets a new one. Idempotent: nothing to drop is still a 204.
async fn silicon_remove(State(state): State<AppState>, auth: Auth) -> Result<StatusCode, ApiError> {
    let me = auth.actor()?;
    silicon_only(me)?;
    sqlx::query("DELETE FROM webhooks WHERE org = $1 AND actor = $2")
        .bind(&me.org)
        .bind(&me.id)
        .execute(&state.store.pg)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A URL that passed `validate_url`, with the addresses its host resolved to while it did.
pub struct Vetted {
    pub url: String,
    host: String,
    addrs: Vec<SocketAddr>,
}

impl Vetted {
    /// The client for one attempt: no redirects, 10 s, and pinned to the addresses that were
    /// vetted, so a second DNS answer cannot send the request somewhere the first one hid.
    /// Nothing is pinned when the check was skipped or the host is already an address.
    pub fn client(&self) -> Client {
        let builder = Client::builder().redirect(Policy::none()).timeout(Duration::from_secs(10));
        let builder = if self.addrs.is_empty() { builder } else { builder.resolve_to_addrs(&self.host, &self.addrs) };
        builder.build().expect("a plain reqwest client builds")
    }
}

/// A URL we may call: https, no userinfo, and a host that resolves to nothing loopback, private,
/// link-local, ULA or otherwise local. `SS_ALLOW_PRIVATE_WEBHOOKS` relaxes exactly the address
/// rule, for local development: a private address is then allowed, and plain http is allowed to
/// a private address only — an `http://` URL to a public host is refused as https-only whatever
/// the flag says. Checked on write and again on every send, and `Vetted::client` is what makes
/// the send land on what was checked.
pub async fn validate_url(url: &str, allow_private: bool) -> Result<Vetted, ApiError> {
    let bad = |m: String| ApiError::bad_request("invalid_url", m);
    let parsed = Url::parse(url).map_err(|e| bad(e.to_string()))?;
    let https_only = || bad(format!("{}: webhooks are https only", parsed.scheme()));
    match parsed.scheme() {
        "https" => {}
        "http" if allow_private => {}
        _ => return Err(https_only()),
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(bad("credentials in the URL are not allowed".into()));
    }
    let host = parsed.host().ok_or_else(|| bad("no host".into()))?;
    let mut addrs = Vec::new();
    let ips: Vec<IpAddr> = match host {
        Host::Ipv4(ip) => vec![IpAddr::V4(ip)],
        Host::Ipv6(ip) => vec![IpAddr::V6(ip)],
        Host::Domain(name) => {
            let port = parsed.port_or_known_default().unwrap_or(443);
            addrs = tokio::net::lookup_host((name, port))
                .await
                .map_err(|_| bad(format!("{name} does not resolve")))?
                .collect();
            addrs.iter().map(SocketAddr::ip).collect()
        }
    };
    let private = ips.iter().find(|ip| is_private(**ip));
    match (parsed.scheme(), private, allow_private) {
        (_, Some(ip), false) => {
            return Err(bad(format!("{} resolves to {ip}, a private address", parsed.host_str().unwrap_or_default())));
        }
        ("http", None, _) => return Err(https_only()),
        _ => {}
    }
    Ok(Vetted { url: parsed.to_string(), host: parsed.host_str().unwrap_or_default().to_owned(), addrs })
}

/// Loopback, RFC 1918, CGNAT, link-local (with the cloud metadata address), ULA, site-local,
/// "this network" (0/8), benchmarking (198.18/15), IETF protocol (192.0.0/24), multicast, broadcast
/// and reserved. An IPv4 address carried inside IPv6 (mapped, translated, compatible, NAT64, 6to4)
/// is judged as the IPv4 address it reaches. Local-use NAT64 (64:ff9b:1::/48) is refused whole:
/// where its IPv4 sits depends on a prefix length only the network's operator knows.
fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            a == 0
                || a >= 224
                || v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (18..20).contains(&b))
                || (a, b, c) == (192, 0, 0)
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let carried = match s {
                [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] | [0, 0, 0, 0, 0xffff, 0, hi, lo] | [0x2002, hi, lo, ..] => {
                    Some(Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo)))
                }
                _ => v6.to_ipv4(),
            };
            v6.is_loopback()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6.is_multicast()
                || s[0] & 0xffc0 == 0xfec0
                || s[..3] == [0x64, 0xff9b, 1]
                || carried.is_some_and(|v4| is_private(IpAddr::V4(v4)))
        }
    }
}

/// `v1=<hex hmac_sha256(secret, "{ts}.{body}")>`, the signature on every outgoing webhook.
pub fn sign(secret: &str, ts: i64, body: &[u8]) -> String {
    let mut message = ts.to_string().into_bytes();
    message.push(b'.');
    message.extend_from_slice(body);
    format!("v1={}", crypto::hmac_sha256_hex(secret.as_bytes(), &message))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn accepted(host: &str) -> bool {
        validate_url(&format!("https://{host}/hook"), false).await.is_ok()
    }

    #[tokio::test]
    async fn internal_addresses_are_refused_in_every_spelling() {
        let mut reached = Vec::new();
        for host in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "169.254.169.254",
            "0.0.0.0",
            "0.1.2.3",
            "192.0.0.170",
            "198.18.0.1",
            "198.19.255.255",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "localhost",
            "[::]",
            "[::1]",
            "[fd00:ec2::254]",
            "[fe80::1]",
            "[fec0::1]",
            "[ff02::1]",
            "[::ffff:10.0.0.1]",
            "[::7f00:1]",
            "[::ffff:0:a9fe:a9fe]",
            "[64:ff9b::a9fe:a9fe]",
            "[64:ff9b:1::a9fe:a9fe]",
            "[64:ff9b:1:0:a:0:100:0]",
            "[64:ff9b:1::5db8:d822]",
            "[2002:a9fe:a9fe::1]",
        ] {
            if accepted(host).await {
                reached.push(host);
            }
        }
        assert!(reached.is_empty(), "a webhook could reach {reached:?}");
    }

    #[tokio::test]
    async fn public_addresses_are_accepted() {
        for host in [
            "93.184.216.34",
            "100.128.0.1",
            "172.32.0.1",
            "192.0.1.1",
            "198.20.0.1",
            "223.255.255.1",
            "[2606:4700:4700::1111]",
            "[::ffff:93.184.216.34]",
            "[64:ff9b::5db8:d822]",
            "[2002:5db8:d822::1]",
        ] {
            assert!(accepted(host).await, "{host} is public");
        }
    }

    #[tokio::test]
    async fn development_allows_internal_addresses_and_nothing_else() {
        assert!(validate_url("https://[64:ff9b::a9fe:a9fe]/hook", true).await.is_ok());
        assert!(validate_url("http://127.0.0.1:4747/hook", true).await.is_ok());
        assert!(validate_url("http://93.184.216.34/hook", true).await.is_err());
    }
}
