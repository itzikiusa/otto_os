//! Server-sent events: splitting an upstream byte stream into event blocks and
//! reading one block. The socket that relays them stays in `otto-server`
//! (`routes/api_stream.rs`).

use serde_json::{json, Value};

/// Splits an SSE byte stream into complete event blocks. Bytes are buffered
/// RAW and only a whole block (ending in a blank line) is decoded, so a
/// multi-byte UTF-8 character split across two network chunks (emoji / CJK in
/// LLM token streams) arrives intact instead of as two U+FFFD.
#[derive(Default)]
pub struct SseFramer {
    buf: Vec<u8>,
    /// `buf[..scanned]` is already CRLF-folded and holds no `\n\n` start
    /// (except possibly at its last byte) — each push folds and scans only the
    /// new bytes (perf F10: it re-folded and rescanned the whole pending
    /// buffer per chunk, O(pending²) for a large event).
    scanned: usize,
}

impl SseFramer {
    /// Bytes held for the event still in progress.
    pub fn pending(&self) -> usize {
        self.buf.len()
    }

    /// Append a chunk; return every block it completed (CRLF folded to LF).
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        // CRLF → LF over the new bytes only: everything before is already
        // folded, except a trailing lone CR, which may meet its LF now.
        let fold_from = if self.buf.last() == Some(&b'\r') && bytes.first() == Some(&b'\n') {
            self.buf.pop();
            self.buf.len()
        } else {
            self.buf.len()
        };
        self.buf.reserve(bytes.len());
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                continue;
            }
            self.buf.push(b);
        }
        // A `\n\n` can start one byte before the unscanned / refolded region.
        let mut from = self.scanned.min(fold_from).saturating_sub(1);
        let mut start = 0;
        let mut blocks = Vec::new();
        while let Some(rel) = self.buf[from..].windows(2).position(|w| w == b"\n\n") {
            let end = from + rel + 2;
            blocks.push(String::from_utf8_lossy(&self.buf[start..end]).into_owned());
            start = end;
            from = end;
        }
        self.buf.drain(..start);
        self.scanned = self.buf.len();
        blocks
    }
}

/// One event block as the `{type:"event", …}` frame the UI reads; `None` for a
/// block that holds only comments.
pub fn parse_sse_event(block: &str) -> Option<Value> {
    let mut event = String::new();
    let mut data: Vec<String> = Vec::new();
    let mut id = String::new();
    for line in block.lines() {
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => event = value.to_string(),
            "data" => data.push(value.to_string()),
            "id" => id = value.to_string(),
            _ => {}
        }
    }
    if data.is_empty() && event.is_empty() && id.is_empty() {
        return None;
    }
    Some(json!({
        "type": "event",
        "event": if event.is_empty() { "message".to_string() } else { event },
        "data": data.join("\n"),
        "id": id,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_named_event_with_multiline_data() {
        let block = "event: update\nid: 42\ndata: line1\ndata: line2\n\n";
        let ev = parse_sse_event(block).expect("event");
        assert_eq!(ev["event"], "update");
        assert_eq!(ev["id"], "42");
        assert_eq!(ev["data"], "line1\nline2");
    }

    #[test]
    fn defaults_event_name_to_message_and_skips_comments() {
        let block = ": keep-alive comment\ndata: hello\n\n";
        let ev = parse_sse_event(block).expect("event");
        assert_eq!(ev["event"], "message");
        assert_eq!(ev["data"], "hello");
    }

    #[test]
    fn framer_keeps_utf8_split_across_chunks() {
        let text = "data: héllo 🌍\n\n".as_bytes();
        // Cut inside the 4-byte emoji and inside the 2-byte é.
        let cut_a = text.iter().position(|b| *b == 0xC3).unwrap() + 1;
        let cut_b = text.len() - 4;
        let mut framer = SseFramer::default();
        assert!(framer.push(&text[..cut_a]).is_empty());
        assert!(framer.push(&text[cut_a..cut_b]).is_empty());
        let blocks = framer.push(&text[cut_b..]);
        assert_eq!(blocks.len(), 1);
        let ev = parse_sse_event(&blocks[0]).expect("event");
        assert_eq!(ev["data"], "héllo 🌍");
        assert_eq!(framer.pending(), 0);
    }

    #[test]
    fn framer_folds_crlf_even_when_split() {
        let mut framer = SseFramer::default();
        assert!(framer.push(b"data: a\r").is_empty());
        assert!(framer.push(b"\n\r").is_empty());
        let blocks = framer.push(b"\ndata: b\r\n\r\n");
        assert_eq!(
            blocks,
            vec!["data: a\n\n".to_string(), "data: b\n\n".to_string()]
        );
    }

    /// perf F10: any chunking (down to one byte at a time) frames exactly
    /// like one big push, and a large pending event is scanned linearly.
    #[test]
    fn framer_is_chunking_invariant() {
        let stream = b"data: a\r\n\r\nevent: x\ndata: \xF0\x9F\x8C\x8D\n\n:c\r\n\r\ndata: tail";
        let mut whole = SseFramer::default();
        let expected = whole.push(stream);
        for size in [1usize, 2, 3, 5, 7] {
            let mut f = SseFramer::default();
            let mut got = Vec::new();
            for chunk in stream.chunks(size) {
                got.extend(f.push(chunk));
            }
            assert_eq!(got, expected, "chunk size {size}");
            assert_eq!(f.pending(), whole.pending());
        }
        let mut big = SseFramer::default();
        let line = vec![b'x'; 1024];
        for _ in 0..1024 {
            assert!(big.push(&line).is_empty());
        }
        assert_eq!(big.push(b"\n\n").len(), 1);
        assert_eq!(big.pending(), 0);
    }

    #[test]
    fn empty_block_yields_nothing() {
        assert!(parse_sse_event(":\n\n").is_none());
    }
}
