//! The numbers a station lives by: how many records each table holds, how many arrived lately and
//! how late they were. ClickHouse keeps them per table and minute in the `activity` projection,
//! so none of this reads a record; windows shorter than an hour count rows, found by time. One
//! read per account and window answers everyone who asks within a second.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use serde::{Deserialize, Serialize};

use crate::http::auth::Auth;
use crate::http::{ApiError, AppState, Json, Query};
use crate::store::clickhouse::u64_of;
use crate::store::now_ms;

const KEEP: Duration = Duration::from_secs(1);
const MINUTE: i64 = 60_000;

/// Every window with its step and how many steps it has.
const WINDOWS: [(&str, i64, i64); 8] = [
    ("1m", 1_000, 60),
    ("5m", 5_000, 60),
    ("15m", 15_000, 60),
    ("1h", MINUTE, 60),
    ("5h", 5 * MINUTE, 60),
    ("1d", 30 * MINUTE, 48),
    ("7d", 180 * MINUTE, 56),
    ("30d", 720 * MINUTE, 60),
];

/// `counts[i]` covers `[from_ms + i * step_ms, + step_ms)`; the last step is still filling.
#[derive(Clone, Serialize)]
pub struct Activity {
    pub step_ms: i64,
    pub from_ms: i64,
    /// Busiest first; a table with nothing in the window is absent.
    pub tables: Vec<Table>,
}

#[derive(Clone, Serialize)]
pub struct Table {
    pub id: String,
    /// The sum of `counts`.
    pub records: u64,
    /// Over the last sixty seconds: this minute so far and that much less of the one before.
    pub per_s: f64,
    /// Event to registration, averaged over both minutes; null when idle.
    pub lag_ms: Option<f64>,
    pub counts: Vec<u64>,
}

/// Records and the highest cursor per table of an account.
pub type Totals = Arc<HashMap<String, (u64, u64)>>;

#[derive(Deserialize)]
pub struct Window {
    pub window: Option<String>,
}

/// `GET /tables/activity?window=5m`, over the caller's visible tables.
pub async fn activity(
    State(state): State<AppState>,
    auth: Auth,
    Query(q): Query<Window>,
) -> Result<Json<Activity>, ApiError> {
    auth.allow("tables")?;
    let mut activity = recent(&state, auth.org(), q.window.as_deref().unwrap_or("5m")).await?;
    if let Some(visible) = auth.visible_tables(&state).await? {
        activity.tables.retain(|t| visible.contains(&t.id));
    }
    Ok(Json(activity))
}

/// Every table of `org` that received records in `window`.
pub async fn recent(state: &AppState, org: &str, window: &str) -> Result<Activity, ApiError> {
    let known = WINDOWS.iter().find(|(name, ..)| *name == window);
    let (_, step, steps) =
        *known.ok_or_else(|| ApiError::bad_request("invalid_window", "window is one of 1m 5m 15m 1h 5h 1d 7d 30d"))?;
    let (ch, owner) = (state.store.ch.clone(), org.to_owned());
    let load = || async move {
        let now = now_ms();
        let (minute, left) = (now / MINUTE, 1.0 - (now % MINUTE) as f64 / MINUTE as f64);
        let from_ms = (now / step + 1 - steps) * step;
        let unit = step.min(MINUTE);
        let since = match unit {
            MINUTE => per_minute(from_ms / MINUTE),
            _ => format!(
                "SELECT table_id, intDiv(registered_ts_ms, {unit}) AS unit, count() AS n FROM records \
                 WHERE org_id = {{org:String}} AND registered_ts_ms >= {from_ms} GROUP BY table_id, unit"
            ),
        };
        let steps_sql = format!(
            "SELECT table_id, intDiv(unit * {unit} - {from_ms}, {step}) AS step, sum(n) AS n FROM ({since}) \
             GROUP BY table_id, step FORMAT JSONEachRow"
        );
        let last_sql = format!(
            "SELECT table_id, sum(n * if(unit < {minute}, {left:?}, 1.0)) AS last, sum(late) / sum(n) AS lag FROM ({}) \
             GROUP BY table_id FORMAT JSONEachRow",
            per_minute(minute - 1)
        );
        let params = [("org", owner.as_str())];
        let (filled, last) = tokio::try_join!(ch.query_admin(&steps_sql, &params), ch.query_admin(&last_sql, &params))?;
        let mut tables: HashMap<&str, Table> = HashMap::new();
        for row in &filled {
            let (Some(id), Some(i), Some(n)) = (row["table_id"].as_str(), u64_of(&row["step"]), u64_of(&row["n"]))
            else {
                continue;
            };
            let table = tables.entry(id).or_insert_with(|| Table {
                id: id.to_owned(),
                records: 0,
                per_s: 0.0,
                lag_ms: None,
                counts: vec![0; steps as usize],
            });
            if let Some(count) = table.counts.get_mut(i as usize) {
                *count = n;
                table.records += n;
            }
        }
        for row in &last {
            if let Some(table) = row["table_id"].as_str().and_then(|id| tables.get_mut(id)) {
                table.per_s = row["last"].as_f64().unwrap_or(0.0) / 60.0;
                table.lag_ms = row["lag"].as_f64();
            }
        }
        let mut tables: Vec<Table> = tables.into_values().collect();
        tables.sort_by(|a, b| b.records.cmp(&a.records).then_with(|| a.id.cmp(&b.id)));
        Ok((Activity { step_ms: step, from_ms, tables }, Instant::now() + KEEP))
    };
    state.activity.get(&format!("{org} {window}"), load).await
}

/// Counts and lateness per table and minute, from minute `since` on. The shape is the
/// projection's, so ClickHouse answers from it; as the admin, because it does not under a row
/// policy, which is why the account is a parameter here and nowhere built from a user's words.
fn per_minute(since: i64) -> String {
    format!(
        "SELECT table_id, intDiv(registered_ts_ms, 60000) AS unit, count() AS n, \
         sum(registered_ts_ms - event_ts_ms) AS late FROM records \
         WHERE org_id = {{org:String}} AND intDiv(registered_ts_ms, 60000) >= {since} GROUP BY org_id, table_id, unit"
    )
}

/// Records and the watermark of every table of `org` that has any.
pub async fn totals(state: &AppState, org: &str) -> Result<Totals, ApiError> {
    let (ch, owner) = (state.store.ch.clone(), org.to_owned());
    let load = || async move {
        let sql = "SELECT table_id, count() AS n, max(cursor) AS m FROM records WHERE org_id = {org:String} \
                   GROUP BY org_id, table_id FORMAT JSONEachRow";
        let rows = ch.query_admin(sql, &[("org", &owner)]).await?;
        let total =
            |r: &serde_json::Value| Some((r["table_id"].as_str()?.to_owned(), (u64_of(&r["n"])?, u64_of(&r["m"])?)));
        Ok((Arc::new(rows.iter().filter_map(total).collect()), Instant::now() + KEEP))
    };
    state.totals.get(org, load).await
}
