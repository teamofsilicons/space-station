//! What a record's metadata becomes. A sender describes itself — browser, page, host, process —
//! once per batch, and every record points at the description that was true when it happened; here
//! the two are put together, with what only the server can tell. Ids and times are columns of
//! their own and are not repeated. Whatever is wrong with a description costs the description,
//! never the record.

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use uuid::Uuid;

/// Descriptions in one batch, and the size of one: they are stored with every record.
const CONTEXTS: usize = 64;
const CONTEXT_MAX: usize = 16 * 1024;
/// A clock this far off is worth telling.
const SKEW_MS: i64 = 1_000;

/// One record's metadata as it arrives; `extra` is whatever else the sender put there.
#[derive(Deserialize)]
pub struct Meta {
    pub record_id: Uuid,
    pub event_ts_ms: i64,
    #[serde(default)]
    context: Option<usize>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

/// The descriptions of a batch, each also as the text most of its records will store unchanged.
pub struct Contexts {
    all: Vec<(Map<String, Value>, String)>,
    /// For a record that points at none.
    none: (Map<String, Value>, String),
}

impl Contexts {
    /// `skew_ms` is how far ahead of this server the sender's clock runs.
    pub fn new(sent: &[&RawValue], skew_ms: Option<i64>) -> Contexts {
        let ready = |mut context: Map<String, Value>| {
            if let Some(skew) = skew_ms.filter(|ms| ms.abs() >= SKEW_MS) {
                // A collector has already said how far off the browser's clock is.
                context.entry("clock_skew_ms").or_insert(skew.into());
            }
            let text = Value::Object(context.clone()).to_string();
            (context, text)
        };
        let parse = |raw: &&RawValue| match serde_json::from_str(raw.get()) {
            Ok(context) if raw.get().len() <= CONTEXT_MAX => ready(columns_apart(context)),
            _ => ready(Map::from_iter([("context_dropped".into(), true.into())])),
        };
        Contexts { all: sent.iter().take(CONTEXTS).map(parse).collect(), none: ready(Map::new()) }
    }

    /// The JSON to store: the description, with the record's own fields over it.
    pub fn metadata(&self, meta: Meta) -> String {
        let (context, text) = meta.context.and_then(|i| self.all.get(i)).unwrap_or(&self.none);
        let extra = columns_apart(meta.extra);
        if extra.is_empty() {
            return text.clone();
        }
        let mut whole = context.clone();
        whole.extend(extra);
        let whole = Value::Object(whole).to_string();
        if whole.len() <= 2 * CONTEXT_MAX { whole } else { text.clone() }
    }
}

fn columns_apart(mut fields: Map<String, Value>) -> Map<String, Value> {
    for column in ["record_id", "table_id", "event_ts_ms"] {
        fields.remove(column);
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stored(contexts: &[Value], skew: Option<i64>, mut meta: Value) -> Value {
        let contexts: Vec<Box<RawValue>> =
            contexts.iter().map(|c| RawValue::from_string(c.to_string()).unwrap()).collect();
        let contexts: Vec<&RawValue> = contexts.iter().map(|c| c.as_ref()).collect();
        meta["record_id"] = json!(Uuid::nil());
        meta["table_id"] = json!("orders");
        meta["event_ts_ms"] = json!(1);
        let meta = serde_json::from_value(meta).unwrap();
        serde_json::from_str(&Contexts::new(&contexts, skew).metadata(meta)).unwrap()
    }

    #[test]
    fn a_record_carries_its_description_its_own_fields_and_the_clock() {
        let two = [json!({"source": "web", "os": {"name": "macOS"}}), json!({"source": "rust"})];
        assert_eq!(stored(&two, Some(3), json!({"context": 1})), json!({"source": "rust"}));
        assert_eq!(
            stored(&two, Some(-90_000), json!({"context": 0, "source": "mine"})),
            json!({"source": "mine", "os": {"name": "macOS"}, "clock_skew_ms": -90_000})
        );
        let visitor = json!({"clock_skew_ms": 5_000});
        assert_eq!(stored(std::slice::from_ref(&visitor), Some(2_000), json!({"context": 0})), visitor);
        assert_eq!(stored(&[], None, json!({})), json!({}), "an old daemon's ids are columns already");
    }

    #[test]
    fn a_bad_description_never_costs_the_record() {
        let big = json!({"x": "y".repeat(CONTEXT_MAX)});
        assert_eq!(stored(&[big, json!(7)], None, json!({"context": 0})), json!({"context_dropped": true}));
        assert_eq!(stored(&[json!(7)], None, json!({"context": 0})), json!({"context_dropped": true}));
        assert_eq!(stored(&[], None, json!({"context": 9})), json!({}));
        assert_eq!(stored(&[json!({"a": 1})], None, json!({"context": 0, "b": "z".repeat(1 << 16)})), json!({"a": 1}));
    }
}
