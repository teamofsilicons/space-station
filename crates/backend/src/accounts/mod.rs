//! Silicon Accounts identities. UUIDs own data; public carbon/silicon handles are display names.
pub mod client;
pub mod session;
pub mod webhook;

use chrono::{DateTime, Utc};
pub use client::Client;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use std::time::Duration;
use uuid::Uuid;
pub const CACHE_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub kind: Kind,
    pub id: String,
    pub uuid: Uuid,
    /// Physical namespace retained for existing records. Never caller-selected.
    #[serde(skip)]
    pub org: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Carbon,
    Silicon,
}
impl Kind {
    /// The kind of a personal (`c:ada`, `si:scout`) or work (`c:ada.acme`) id, `None` when it is neither.
    pub fn of(actor: &str) -> Option<Kind> {
        let (kind, handle) = if let Some(handle) = actor.strip_prefix("c:") {
            (Kind::Carbon, handle)
        } else {
            (Kind::Silicon, actor.strip_prefix("si:")?)
        };
        let word = |s: &str| {
            (3..=30).contains(&s.len())
                && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
        };
        let (handle, org) = handle.split_once('.').map_or((handle, None), |(handle, org)| (handle, Some(org)));
        (word(handle) && org.is_none_or(word)).then_some(kind)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Carbon => "carbon",
            Kind::Silicon => "silicon",
        }
    }
}

/// Records the id Accounts gave `uuid` as of `at`; an older answer never undoes a newer one. True
/// when it changed. Recipients and delivery webhooks name the owning account by id, so they move in
/// the same transaction: otherwise a rename would silently end its notifications.
pub async fn rename(tx: &mut PgConnection, uuid: Uuid, id: &str, at: DateTime<Utc>) -> sqlx::Result<bool> {
    let owner = "SELECT namespace, actor FROM account_owners WHERE uuid=$1 AND updated_at<$2 FOR UPDATE";
    let owner: Option<(String, String)> = sqlx::query_as(owner).bind(uuid).bind(at).fetch_optional(&mut *tx).await?;
    let Some((org, old)) = owner else { return Ok(false) };
    sqlx::query("UPDATE account_owners SET actor=$2, updated_at=$3 WHERE uuid=$1")
        .bind(uuid)
        .bind(id)
        .bind(at)
        .execute(&mut *tx)
        .await?;
    if old == id {
        return Ok(false);
    }
    for sql in [
        "UPDATE notifications SET recipients = (recipients - ('@' || $2) - ('@' || $3)) || to_jsonb('@' || $3) \
         WHERE org=$1 AND recipients ? ('@' || $2)",
        // Only a leftover from before ids moved together can hold the new id, and each id has one row.
        "DELETE FROM webhooks WHERE org=$1 AND actor=$3 AND EXISTS (SELECT 1 FROM webhooks WHERE org=$1 AND actor=$2)",
        "UPDATE webhooks SET actor=$3 WHERE org=$1 AND actor=$2",
    ] {
        sqlx::query(sql).bind(&org).bind(&old).bind(id).execute(&mut *tx).await?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_follow_the_accounts_grammar() {
        let (long, longer) = ("a".repeat(30), "a".repeat(31));
        for id in ["c:ada", "c:a_1", "c:ada.acme", &format!("c:{long}.{long}")] {
            assert_eq!(Kind::of(id), Some(Kind::Carbon), "{id}");
        }
        for id in ["si:tos", "si:scout-2.team_1"] {
            assert_eq!(Kind::of(id), Some(Kind::Silicon), "{id}");
        }
        let bad =
            ["", "ada", "x:ada", "c:", "c:ab", "c:Ada", "c:ada.", "c:.acme", "c:ada.ab", "c:ada.acme.x", "si:a b"];
        for id in bad.into_iter().map(str::to_owned).chain([format!("si:{longer}"), format!("c:ada.{longer}")]) {
            assert_eq!(Kind::of(&id), None, "{id}");
        }
    }
}
