//! The ingest protocol between a daemon and the backend: one JSON text frame per batch, one
//! JSON text frame per ack.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// `→ {"batch_id", "sent_ts_ms", "resend", "contexts": [...], "records": [...]}` — the oldest
/// unacked records regardless of key. All but the first and the last may be missing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Batch {
    pub batch_id: Uuid,
    /// The sender's clock as this attempt leaves, from which the server tells how far off it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_ts_ms: Option<i64>,
    /// Some record here may have reached the server longer ago than it remembers ids for, or
    /// nobody knows: look in storage before accepting. It costs a query.
    #[serde(default)]
    pub resend: bool,
    /// What the records say about where they happened, each once however many records share it.
    /// At most `CONTEXTS_MAX` objects of at most `CONTEXT_MAX` bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contexts: Vec<Value>,
    pub records: Vec<Entry>,
}

/// One record on the wire. `key` is the table key it was recorded under; the server resolves
/// it and ignores `metadata.table_id`.
///
/// Stored as `metadata` is the context that `metadata.context` is the index of, with whatever else
/// the sender put into `metadata` over it. `record_id`, `table_id` and `event_ts_ms` are columns.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub key: String,
    pub metadata: Metadata,
    pub record: Value,
}

/// The identifiers and timestamp needed to route and deduplicate a record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Metadata {
    pub record_id: Uuid,
    pub table_id: String,
    pub event_ts_ms: i64,
}

/// `← {"batch_id", "status": "ok"}` or `{"batch_id", "status": "rejected", "rejected": [...]}`.
/// Records not listed in `rejected` were accepted. A frame over `BATCH_MAX` gets
/// `status: rejected, code: batch_too_large` and the socket is closed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ack {
    pub batch_id: Uuid,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejected: Vec<Rejection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<Code>,
}

impl Ack {
    pub fn ok(batch_id: Uuid) -> Self {
        Self { batch_id, status: Status::Ok, rejected: Vec::new(), code: None }
    }
    pub fn rejected(batch_id: Uuid, rejected: Vec<Rejection>) -> Self {
        Self { batch_id, status: Status::Rejected, rejected, code: None }
    }
    pub fn batch_too_large(batch_id: Uuid) -> Self {
        Self { batch_id, status: Status::Rejected, rejected: Vec::new(), code: Some(Code::BatchTooLarge) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rejection {
    pub record_id: Uuid,
    pub code: Code,
    pub reason: String,
}

/// Branch on this, never on `reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    /// The key resolves to nothing; every record under it.
    Unauthorized,
    /// Seen within the last five minutes. The daemon treats this as accepted.
    Duplicate,
    /// The record object is over `RECORD_WIRE_MAX` bytes.
    SizeExceeded,
    /// Not a JSON object, or otherwise unparseable.
    Invalid,
    /// The whole frame was over `BATCH_MAX`.
    BatchTooLarge,
}
