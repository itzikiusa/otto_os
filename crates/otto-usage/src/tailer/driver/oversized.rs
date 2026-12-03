//! Stream-parse of a Claude transcript line longer than the read window.
//!
//! A line past `MAX_LINE_BYTES` (a huge tool result inside `message.content`)
//! used to be skipped outright, losing the response's FINAL token counts. Only
//! `type`/`timestamp`/`requestId`/`message.{id,model,stop_reason,usage}` matter,
//! so the line is deserialized straight from the file with every other field
//! (the bulky `content`) skipped without being built — memory stays bounded.
//! The kept fields are re-emitted as a compact line and handed to
//! [`parse_claude_line`], so the semantics are exactly the in-window parser's.

use std::io::Read;

use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::{parse_claude_line, ClaudeLine};

#[derive(Deserialize)]
struct Wire {
    #[serde(rename = "type", default)]
    kind: Option<Value>,
    #[serde(default)]
    timestamp: Option<Value>,
    #[serde(rename = "requestId", default)]
    request_id: Option<Value>,
    #[serde(default)]
    message: Option<Msg>,
}

#[derive(Deserialize)]
struct Msg {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    model: Option<Value>,
    #[serde(default)]
    stop_reason: Option<Value>,
    #[serde(default)]
    usage: Option<Value>,
}

/// Parse one oversized transcript line from `r` (the line's bytes only).
pub(super) fn parse_claude_oversized(r: &mut dyn Read) -> Option<ClaudeLine> {
    let wire: Wire = serde_json::from_reader(r).ok()?;
    if wire.kind.as_ref().and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let msg = wire.message?;
    let mut m = Map::new();
    for (k, v) in [
        ("id", msg.id),
        ("model", msg.model),
        ("stop_reason", msg.stop_reason),
        ("usage", msg.usage),
    ] {
        if let Some(v) = v {
            m.insert(k.to_string(), v);
        }
    }
    let mut top = Map::new();
    top.insert("type".into(), json!("assistant"));
    if let Some(t) = wire.timestamp {
        top.insert("timestamp".into(), t);
    }
    if let Some(t) = wire.request_id {
        top.insert("requestId".into(), t);
    }
    top.insert("message".into(), Value::Object(m));
    parse_claude_line(&Value::Object(top).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_final_usage_and_identity_of_a_huge_line() {
        let big = "x".repeat(300_000);
        let line = format!(
            r#"{{"type":"assistant","timestamp":"2026-10-18T00:00:00Z","requestId":"r1","message":{{"id":"m1","model":"claude-x","content":[{{"type":"tool_result","text":"{big}"}}],"stop_reason":"end_turn","usage":{{"input_tokens":7,"output_tokens":9,"cache_read_input_tokens":3,"cache_creation_input_tokens":2}}}}}}
"#
        );
        let got = parse_claude_oversized(&mut line.as_bytes()).unwrap();
        assert_eq!(got, parse_claude_line(&line).unwrap());
        assert_eq!(got.usage.output, 9);
        assert!(got.complete);
        assert_eq!(got.dedup_key.as_deref(), Some("m1:r1"));
    }

    #[test]
    fn non_assistant_or_usage_less_lines_yield_none() {
        assert!(
            parse_claude_oversized(&mut &br#"{"type":"user","message":{"usage":{}}}"#[..])
                .is_none()
        );
        assert!(
            parse_claude_oversized(&mut &br#"{"type":"assistant","message":{"id":"m"}}"#[..])
                .is_none()
        );
        assert!(parse_claude_oversized(&mut &b"not json"[..]).is_none());
    }
}
