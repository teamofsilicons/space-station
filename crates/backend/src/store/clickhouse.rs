//! ClickHouse over HTTP. The admin user from `CLICKHOUSE_URL` bootstraps, inserts and reads
//! watermarks; the `ss_query` user, fenced by its settings profile and the `org_only` row policy,
//! runs everything a user wrote with `SQL_org` as the only setting, a few queries at a time so
//! inserts always have room. Errors say whether a retry can help (`Transport`, `Busy`) or not
//! (`Http`).

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use serde_json::Value;
use tokio::sync::Semaphore;
use url::Url;
use uuid::Uuid;

#[derive(Clone)]
pub struct Clickhouse {
    http: reqwest::Client,
    admin: Access,
    query: Access,
    gate: Arc<Gate>,
}

#[derive(Clone)]
struct Access {
    url: Url,
    user: String,
    password: String,
}

#[derive(Debug, Clone)]
pub enum ChError {
    /// Could not reach ClickHouse, or it did not answer in time: a retry may succeed.
    Transport(String),
    /// ClickHouse answered and refused; `message` is its exception text.
    Http { status: u16, message: String },
    /// Every slot for user queries stayed taken.
    Busy,
}

impl fmt::Display for ChError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(e) => write!(f, "clickhouse unreachable: {e}"),
            Self::Http { status, message } => write!(f, "clickhouse {status}: {message}"),
            Self::Busy => f.write_str("too many queries are running; try again in a moment"),
        }
    }
}

impl std::error::Error for ChError {}

/// How many user queries run at once, in all and for one account, and how long one waits its turn.
const QUERIES: usize = 4;
const QUERIES_PER_ORG: usize = 2;
const TURN: Duration = Duration::from_secs(8);

struct Gate {
    all: Semaphore,
    orgs: Mutex<HashMap<String, Arc<Semaphore>>>,
}

impl Gate {
    /// The account's own slot first, so one busy account queues behind itself, not before others.
    async fn pass<T>(&self, org: &str, run: impl Future<Output = Result<T, ChError>>) -> Result<T, ChError> {
        let mine = {
            let mut orgs = crate::lock(&self.orgs);
            if orgs.len() > 1_000 {
                orgs.retain(|_, slots| Arc::strong_count(slots) > 1);
            }
            orgs.entry(org.to_owned()).or_insert_with(|| Arc::new(Semaphore::new(QUERIES_PER_ORG))).clone()
        };
        let turn = async { (mine.acquire().await, self.all.acquire().await) };
        let _turn = tokio::time::timeout(TURN, turn).await.map_err(|_| ChError::Busy)?;
        run.await
    }
}

/// The bootstrap, statement by statement, exactly as docs/ARCHITECTURE.md "Storage" has it. The
/// two `ALTER`s of `ss_query` make an existing user and profile converge on the ones here.
const BOOTSTRAP: [&str; 7] = [
    "CREATE TABLE IF NOT EXISTS records (org_id LowCardinality(String), table_id LowCardinality(String), \
     cursor UInt64, record_id UUID, event_ts_ms Int64, registered_ts_ms Int64, metadata JSON, record JSON) \
     ENGINE = MergeTree ORDER BY (org_id, table_id, event_ts_ms) SETTINGS non_replicated_deduplication_window = 10000",
    "CREATE SETTINGS PROFILE IF NOT EXISTS ss_query SETTINGS {profile}",
    "ALTER SETTINGS PROFILE ss_query SETTINGS {profile}",
    "CREATE USER IF NOT EXISTS ss_query IDENTIFIED WITH sha256_password BY '{password}' SETTINGS PROFILE 'ss_query'",
    "ALTER USER ss_query IDENTIFIED WITH sha256_password BY '{password}' SETTINGS PROFILE 'ss_query'",
    "GRANT SELECT ON space_station.records TO ss_query",
    "CREATE ROW POLICY IF NOT EXISTS org_only ON space_station.records FOR SELECT \
     USING org_id = getSetting('SQL_org') TO ss_query",
];

/// Big aggregations and sorts spill to disk early and one query never takes the memory that
/// inserts and merges need: the whole server has 1.4 GB.
const PROFILE: &str = "readonly = 1 CONST, allow_ddl = 0 CONST, max_execution_time = 10 CONST, \
     max_result_rows = 100000 CONST, max_result_bytes = 16000000 CONST, result_overflow_mode = 'throw' CONST, \
     max_memory_usage = 500000000 CONST, max_memory_usage_for_user = 800000000 CONST, \
     max_bytes_before_external_group_by = 150000000 CONST, max_bytes_before_external_sort = 150000000 CONST, \
     output_format_json_quote_64bit_integers = 1 CONST, SQL_org = '' CHANGEABLE_IN_READONLY";

/// How the table is stored: every statement is idempotent, changes no result, and applies to new
/// parts at once and to old ones as they merge. Cursors and times barely change row to row;
/// `by_cursor` and `by_time` skip everything outside a delta or a recent window; `activity`
/// answers "how much, how recent, how late" per table and minute without reading a record.
///
/// Every JSON path of every app is a column with files and buffers of its own, which is what makes
/// queries fast and what a merge of a few parts runs out of memory on. So parts keep all columns in
/// one file until they are big, merges take one column after the other and few parts at once, and
/// past 256 paths the rarest share a column: an app that uses ids as keys costs only itself.
///
/// A copy of the server that was frozen sends its insert again whenever it wakes up: ten thousand
/// flushes are hours.
const LAYOUT: [&str; 4] = [
    "ALTER TABLE records MODIFY SETTING non_replicated_deduplication_window = 10000, lightweight_mutation_projection_mode = 'rebuild', \
     min_bytes_for_wide_part = 134217728, max_parts_to_merge_at_once = 10, \
     vertical_merge_algorithm_min_columns_to_activate = 1, vertical_merge_algorithm_min_rows_to_activate = 1, \
     merge_max_dynamic_subcolumns_in_wide_part = 256, merge_max_dynamic_subcolumns_in_compact_part = 256",
    "ALTER TABLE records MODIFY COLUMN cursor UInt64 CODEC(Delta, ZSTD), \
     MODIFY COLUMN record_id UUID CODEC(NONE), MODIFY COLUMN event_ts_ms Int64 CODEC(Delta, ZSTD), \
     MODIFY COLUMN registered_ts_ms Int64 CODEC(Delta, ZSTD), \
     MODIFY COLUMN metadata JSON CODEC(ZSTD), MODIFY COLUMN record JSON CODEC(ZSTD)",
    "ALTER TABLE records ADD INDEX IF NOT EXISTS by_cursor cursor TYPE minmax GRANULARITY 1, \
     ADD INDEX IF NOT EXISTS by_time registered_ts_ms TYPE minmax GRANULARITY 1",
    "ALTER TABLE records ADD PROJECTION IF NOT EXISTS activity (SELECT org_id, table_id, \
     intDiv(registered_ts_ms, 60000), count(), max(cursor), sum(registered_ts_ms - event_ts_ms) \
     GROUP BY org_id, table_id, intDiv(registered_ts_ms, 60000))",
];

impl Clickhouse {
    /// `admin` is `http(s)://user:password@host:port/database`; `ss_query` lives on the same host.
    pub fn new(admin: &Url, query_password: &str) -> Result<Clickhouse, ChError> {
        let database = admin.path().trim_start_matches('/').to_owned();
        let mut url = admin.clone();
        url.set_path("/");
        url.set_query(None);
        // An answer starts only when it is whole, so a limit met half way is an error status with
        // ClickHouse's words, not a good one with a broken body. It keeps 1 MB in memory and what is
        // more in a file; neither is a setting, so `ss_query` may ask for them.
        let whole = [("wait_end_of_query", "1"), ("buffer_size", "1048576")];
        url.query_pairs_mut().append_pair("database", &database).extend_pairs(whole);
        let bad = |_| ChError::Transport("the ClickHouse URL cannot carry credentials".into());
        url.set_username("").map_err(bad)?;
        url.set_password(None).map_err(bad)?;
        let password = admin.password().unwrap_or_default().to_owned();
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(transport)?;
        Ok(Clickhouse {
            http,
            admin: Access { url: url.clone(), user: admin.username().to_owned(), password },
            query: Access { url, user: "ss_query".into(), password: query_password.to_owned() },
            gate: Arc::new(Gate { all: Semaphore::new(QUERIES), orgs: Mutex::default() }),
        })
    }

    /// What the server cannot do without, then the layout, which it can: a layout change that
    /// fails is logged and tried again by the next `migrate`.
    pub async fn bootstrap(&self, query_password: &str) -> Result<(), ChError> {
        let password = query_password.replace('\\', "\\\\").replace('\'', "\\'");
        for statement in BOOTSTRAP {
            let statement = statement.replace("{profile}", PROFILE).replace("{password}", &password);
            self.post(&self.admin, &[], statement).await?;
        }
        for statement in LAYOUT {
            if let Err(e) = self.post(&self.admin, &[], statement).await {
                tracing::warn!("the records layout is not up to date: {e}");
            }
        }
        Ok(())
    }

    /// One `INSERT … FORMAT JSONEachRow` of `rows`; ClickHouse drops a block whose `token` it
    /// already has, which is what makes a retried flush safe.
    pub async fn insert(&self, rows: Bytes, token: &str) -> Result<(), ChError> {
        let params = [
            ("query", "INSERT INTO records FORMAT JSONEachRow"),
            ("insert_deduplication_token", token),
            // An object that says a key twice keeps the first: the alternative is refusing the row.
            ("type_json_skip_duplicated_paths", "1"),
            // Two cores: splitting the parsing costs a fifth more CPU than it saves.
            ("input_format_parallel_parsing", "0"),
        ];
        self.post(&self.admin, &params, rows).await.map(drop)
    }

    /// Which of these records it already holds. Naming each one's time too lets the sort key go
    /// straight to them, however old they are.
    pub async fn stored(&self, org: &str, table: &str, rows: &[(i64, Uuid)]) -> Result<Vec<Uuid>, ChError> {
        let rows: Vec<String> = rows.iter().map(|(at, id)| format!("({at},'{id}')")).collect();
        let sql = format!(
            "SELECT record_id FROM records WHERE org_id = {{org:String}} AND table_id = {{table:String}} \
             AND (event_ts_ms, record_id) IN ({}) FORMAT JSONEachRow",
            rows.join(",")
        );
        let found = self.query_admin(&sql, &[("org", org), ("table", table)]).await?;
        Ok(found.iter().filter_map(|r| r["record_id"].as_str()?.parse().ok()).collect())
    }

    /// An admin query with `{name:Type}` placeholders bound from `params`; `sql` names its FORMAT.
    pub async fn query_admin(&self, sql: &str, params: &[(&str, &str)]) -> Result<Vec<Value>, ChError> {
        let params: Vec<(String, &str)> = params.iter().map(|(k, v)| (format!("param_{k}"), *v)).collect();
        let params: Vec<(&str, &str)> = params.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        rows(&self.post(&self.admin, &params, sql.to_owned()).await?)
    }

    /// A rendered user query as `ss_query` with `SQL_org=org` and nothing else; the answer as
    /// ClickHouse wrote it, one JSON object per line.
    pub async fn query_org(&self, org: &str, sql: &str) -> Result<String, ChError> {
        self.gate.pass(org, self.post(&self.query, &[("SQL_org", org)], sql.to_owned())).await
    }

    async fn post(
        &self,
        access: &Access,
        params: &[(&str, &str)],
        body: impl Into<reqwest::Body>,
    ) -> Result<String, ChError> {
        let mut url = access.url.clone();
        url.query_pairs_mut().extend_pairs(params);
        let request = self.http.post(url).basic_auth(&access.user, Some(&access.password)).body(body);
        let res = request.send().await.map_err(transport)?;
        let status = res.status();
        let text = res.text().await.map_err(transport)?;
        if status.is_success() {
            Ok(text)
        } else {
            Err(ChError::Http { status: status.as_u16(), message: message(&text) })
        }
    }
}

fn transport(e: reqwest::Error) -> ChError {
    ChError::Transport(e.without_url().to_string())
}

/// JSONEachRow, one object per line.
pub fn rows(text: &str) -> Result<Vec<Value>, ChError> {
    let parse = |line| serde_json::from_str(line).map_err(|e| ChError::Http { status: 502, message: e.to_string() });
    text.lines().filter(|l| !l.trim().is_empty()).map(parse).collect()
}

/// The exception text, out of its `{"exception": …}` wrapper and without the version suffix.
fn message(text: &str) -> String {
    let text = serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v["exception"].as_str().map(str::to_owned))
        .unwrap_or_else(|| text.trim().to_owned());
    match text.find(" (version ") {
        Some(end) => text[..end].to_owned(),
        None => text,
    }
}

/// A 64-bit number the way ClickHouse's JSON formats send it: quoted or not.
pub fn u64_of(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}
