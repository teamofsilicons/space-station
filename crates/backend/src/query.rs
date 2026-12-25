//! `POST /query`: the mirage in one request. Plan the SQL against the caller's visible
//! tables, bound every table to `(from, to]` with `to` defaulting to the watermark now, render,
//! run as `ss_query`, and echo the effective bounds as `watermarks`. The rendered SQL says exactly
//! which rows it covers, so everyone who asks it within `KEEP` shares one run.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::value::RawValue;

use crate::http::auth::Auth;
use crate::http::{ApiError, AppState, Json};
use crate::sql::{self, Bounds};

/// How long an answer is shared. New rows move the watermark and with it the SQL, so all this can
/// make stale is `now()`.
const KEEP: Duration = Duration::from_secs(2);
/// A bigger answer goes to those already waiting for it and is then dropped, to save memory.
const KEEP_MAX: usize = 1 << 20;

#[derive(Deserialize)]
struct Body {
    sql: String,
    #[serde(default)]
    restrict: BTreeMap<String, Restrict>,
}

#[derive(Deserialize, Default, Clone, Copy)]
pub struct Restrict {
    pub from: Option<u64>,
    pub to: Option<u64>,
}

/// `{rows, watermarks}`, the rows exactly as ClickHouse wrote them.
#[derive(Serialize)]
pub struct Answer {
    #[serde(serialize_with = "raw")]
    pub rows: Arc<RawValue>,
    pub watermarks: BTreeMap<String, u64>,
}

fn raw<S: Serializer>(rows: &Arc<RawValue>, s: S) -> Result<S::Ok, S::Error> {
    rows.as_ref().serialize(s)
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/query", post(query))
}

async fn query(State(state): State<AppState>, auth: Auth, Json(body): Json<Body>) -> Result<Response, ApiError> {
    auth.allow("tables")?;
    let visible = auth.visible_tables(&state).await?;
    let answer = run(&state, auth.org(), visible.as_deref(), &body.sql, &body.restrict).await?;
    Ok(Json(answer).into_response())
}

/// `sql` over `visible` tables; `None` means every table in the account (API keys, the
/// notification engine).
pub async fn run(
    state: &AppState,
    org: &str,
    visible: Option<&[String]>,
    sql: &str,
    restrict: &BTreeMap<String, Restrict>,
) -> Result<Answer, ApiError> {
    let all: Vec<String>;
    let visible = match visible {
        Some(visible) => visible,
        None => {
            all =
                sqlx::query_scalar("SELECT id FROM tables WHERE org = $1").bind(org).fetch_all(&state.store.pg).await?;
            &all
        }
    };
    let plan = sql::plan(sql, &|table| visible.iter().any(|v| v == table))?;
    let (mut bounds, mut watermarks) = (BTreeMap::new(), BTreeMap::new());
    for table in plan.tables() {
        let restrict = restrict.get(table).copied().unwrap_or_default();
        let to = match restrict.to {
            Some(to) => to,
            None => state.store.watermarks.get(org, table).await?,
        };
        bounds.insert(table.clone(), Bounds { from: restrict.from, to: Some(to) });
        watermarks.insert(table.clone(), to);
    }
    let sql = plan.render(org, &bounds);
    let key = format!("{org} {sql}");
    let (ch, owner) = (state.store.ch.clone(), org.to_owned());
    let load = || async move { Ok((array(ch.query_org(&owner, &sql).await?)?, Instant::now() + KEEP)) };
    let rows = state.answers.get(&key, load).await?;
    if rows.get().len() > KEEP_MAX {
        state.answers.forget(&key);
    }
    Ok(Answer { rows, watermarks })
}

/// One JSON array out of one object per line. A string's own line breaks are escaped, so every
/// real one ends a row; `from_string` refuses a body an exception cut short.
fn array(lines: String) -> Result<Arc<RawValue>, ApiError> {
    let rows = format!("[{}]", lines.trim_end().replace('\n', ","));
    let rows = RawValue::from_string(rows).map_err(|e| ApiError::internal("query_failed", e))?;
    Ok(Arc::from(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_become_one_array_or_an_error() {
        assert_eq!(array(String::new()).unwrap().get(), "[]");
        assert_eq!(array("{\"a\":\"x\\ny\"}\n{\"a\":2}\n".into()).unwrap().get(), "[{\"a\":\"x\\ny\"},{\"a\":2}]");
        assert!(array("{\"a\":1}\nCode: 241. DB::Exception".into()).is_err());
    }
}
