//! Account-owned visibility and legacy access-list serialization. Historical lists remain
//! readable, while notification delivery matches only an explicit Carbon or Silicon handle.

use std::time::Instant;

use serde_json::Value;

use crate::accounts::{CACHE_TTL, Identity, Kind};
use crate::cache;
use crate::http::{ApiError, AppState};

#[derive(Debug, PartialEq, Eq)]
pub enum Entry<'a> {
    Actor(&'a str),
    Webhook(&'a str),
    Tag(&'a str),
}

impl<'a> Entry<'a> {
    pub fn parse(s: &'a str) -> Entry<'a> {
        if let Some(actor) = s.strip_prefix('@') {
            Entry::Actor(actor)
        } else if let Some(id) = s.strip_prefix("webhook:") {
            Entry::Webhook(id)
        } else {
            Entry::Tag(s)
        }
    }
}

/// Does the recipient list name this account?
pub fn matches(identity: &Identity, list: &[String]) -> bool {
    list.iter().any(|entry| match Entry::parse(entry) {
        Entry::Actor(actor) => actor == identity.id,
        Entry::Tag(_) => false,
        Entry::Webhook(_) => false,
    })
}

/// `list` with `@actor` appended when absent: the actor writing an access list stays on it, so
/// no table, window or notification is ever left with a list nobody matches.
pub fn with_actor(mut list: Vec<String>, actor: &str) -> Vec<String> {
    let me = format!("@{actor}");
    if !list.contains(&me) {
        list.push(me);
    }
    list
}

/// An access list as a client sent it: short, non-empty entries, never `webhook:`.
pub fn validate(list: &[String]) -> Result<(), ApiError> {
    let bad = |e: &&String| {
        e.len() > 100
            || match Entry::parse(e) {
                Entry::Actor(actor) => Kind::of(actor).is_none(),
                Entry::Webhook(_) | Entry::Tag("") => true,
                Entry::Tag(_) => false,
            }
    };
    match list.iter().find(bad) {
        Some(entry) => Err(ApiError::bad_request("invalid_access", format!("{entry:?} is not a valid access entry"))),
        None => Ok(()),
    }
}

/// The strings of a stored jsonb list.
pub fn list(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// Account → its table ids, sorted.
pub type Cache = cache::Cache<Vec<String>>;

/// The account's tables this identity may read, sorted; one Postgres read per account per minute.
pub async fn visible_tables(state: &AppState, identity: &Identity) -> Result<Vec<String>, ApiError> {
    let (pg, org) = (state.store.pg.clone(), identity.org.clone());
    let load = || async move {
        let until = Instant::now() + CACHE_TTL;
        let sql = "SELECT id FROM tables WHERE org = $1 ORDER BY id";
        Ok((sqlx::query_scalar(sql).bind(&org).fetch_all(&pg).await?, until))
    };
    state.visible.get(&identity.org, load).await
}

/// A table was created or its access changed: the account's cached visibility is stale.
pub fn forget(state: &AppState, org: &str) {
    state.visible.forget(org);
}
