//! A small reverse index for Slack edits. The mirror is the only writer of
//! channel_sources. The reader updates channel_outdated separately so even a
//! delayed annotation cannot replace a newer receipt.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;

const MAX_SOURCES: usize = 32;

#[derive(Serialize, Deserialize)]
pub(crate) struct Source {
    pub source_id: Option<String>,
    pub response_ms: u64,
    pub relay_ms: u64,
    pub retries: u32,
    pub at: chrono::DateTime<chrono::Utc>,
}

fn sources(meta: &Value) -> VecDeque<Source> {
    serde_json::from_value(meta["channel_sources"].clone()).unwrap_or_default()
}

pub(crate) fn remember(meta: &Value, receipt: Source) -> Value {
    let mut recent = sources(meta);
    recent.push_front(receipt);
    recent.truncate(MAX_SOURCES);
    json!(recent)
}

/// Only the same conversation can supply a source timestamp. An edit may
/// generate another reply to the same message. Preserve both dependencies.
pub(crate) fn mark(meta: &Value, source_id: &str, deleted: bool) -> Option<Value> {
    let times: Vec<_> = sources(meta)
        .into_iter()
        .take(MAX_SOURCES)
        .filter(|entry| entry.source_id.as_deref() == Some(source_id))
        .map(|entry| entry.at)
        .collect();
    if times.is_empty() {
        return None;
    }
    Some(json!({"channel_outdated":{
        "source_id": source_id, "deleted": deleted, "reply_times": times,
        "at": chrono::Utc::now(),
    }}))
}

pub(crate) fn detach(reason: &str) -> Value {
    json!({"channel_detached":true, "channel_detached_at":chrono::Utc::now(), "channel_detached_reason":reason})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str, seconds: i64) -> Source {
        Source {
            source_id: Some(id.into()),
            at: chrono::DateTime::from_timestamp(seconds, 0).unwrap(),
            response_ms: seconds as u64 + 100,
            relay_ms: seconds as u64 * 2,
            retries: 1,
        }
    }

    #[test]
    fn earlier_source_changes_affect_only_its_own_replies_even_after_another_turn() {
        let mut meta = json!({});
        for (i, source) in ["a", "b", "a", "c"].into_iter().enumerate() {
            meta["channel_sources"] = remember(&meta, sample(source, i as i64));
        }
        assert_eq!(meta["channel_sources"][0]["response_ms"], 103);
        assert_eq!(meta["channel_sources"][2]["relay_ms"], 2);
        assert_eq!(
            mark(&meta, "a", false).unwrap()["channel_outdated"]["reply_times"],
            json!(["1970-01-01T00:00:02Z", "1970-01-01T00:00:00Z"])
        );
        assert_eq!(
            mark(&meta, "b", true).unwrap()["channel_outdated"]["reply_times"],
            json!(["1970-01-01T00:00:01Z"])
        );
        assert!(mark(&meta, "x", false).is_none());
        for i in 0..MAX_SOURCES {
            meta["channel_sources"] = remember(&meta, sample(&i.to_string(), i as i64));
        }
        assert!(mark(&meta, "a", true).is_none());
        assert_eq!(sources(&meta).len(), MAX_SOURCES);
    }
}
