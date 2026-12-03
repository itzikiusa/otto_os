//! Reading a transcript file into records. A transcript is JSONL and
//! append-only, so `records[i]` is stable across live growth — that index IS
//! the paging cursor (design §3). Only COMPLETE lines (terminated by `\n`) are
//! parsed: a trailing partial line belongs to a write still in flight and is
//! left for the next read, otherwise it would show up as a transient
//! "unknown record" and shift every later index by one.

use std::io::Read;
use std::path::Path;

use serde_json::Value;

/// Placeholder `type` for a complete line that is not valid JSON. It keeps the
/// index stable and folds into an `unknown` notice (so nothing is silently
/// dropped) without aborting the whole file.
pub const UNPARSEABLE_TYPE: &str = "__unparseable__";

/// Parse `bytes` (a whole file or a tail chunk of complete lines) into records.
pub fn parse_records(bytes: &[u8]) -> Vec<Value> {
    let mut out = Vec::new();
    for_each_record(bytes, |v| out.push(v));
    out
}

#[inline]
pub(crate) fn trim_ascii_whitespace(mut bytes: &[u8]) -> &[u8] {
    while let Some(&b) = bytes.first() {
        if b.is_ascii_whitespace() {
            bytes = &bytes[1..];
        } else {
            break;
        }
    }
    while let Some(&b) = bytes.last() {
        if b.is_ascii_whitespace() {
            bytes = &bytes[..bytes.len() - 1];
        } else {
            break;
        }
    }
    bytes
}

/// Iterate every complete (`\n`-terminated), non-blank line slice in `bytes`
/// using SIMD `memchr` without copying or UTF-8-converting the whole chunk.
pub(crate) fn for_each_line_bytes(bytes: &[u8], mut f: impl FnMut(&[u8])) -> usize {
    let mut start = 0usize;
    let mut n = 0usize;
    for nl in memchr::memchr_iter(b'\n', bytes) {
        let mut line = &bytes[start..nl];
        if line.last() == Some(&b'\r') {
            line = &line[..line.len() - 1];
        }
        start = nl + 1;
        let trimmed = trim_ascii_whitespace(line);
        if trimmed.is_empty() {
            continue;
        }
        if !trimmed[0].is_ascii() && std::str::from_utf8(trimmed).is_ok_and(|s| s.trim().is_empty())
        {
            continue;
        }
        f(trimmed);
        n += 1;
    }
    n
}

/// Lightweight top-level JSON header fields peeked from the opening flat
/// key/value pairs of a JSONL line without building a `serde_json::Value` DOM.
#[derive(Debug, Default)]
pub(crate) struct FastHeader<'a> {
    pub kind: Option<&'a str>,
    pub timestamp: Option<&'a str>,
}

/// Peek leading top-level `"type"` and `"timestamp"` string fields from a
/// trimmed JSONL object line. Stops at the first nested `{`/`[` value or any
/// escape/syntax ambiguity so callers safely fall back to full parsing.
pub(crate) fn fast_header(trimmed: &[u8]) -> Option<FastHeader<'_>> {
    if trimmed.len() < 2 || trimmed[0] != b'{' || trimmed[trimmed.len() - 1] != b'}' {
        return None;
    }
    let mut hdr = FastHeader::default();
    let mut i = 1usize;
    let end = trimmed.len() - 1;
    let mut fields = 0usize;
    while i < end && fields < 12 {
        while i < end && trimmed[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= end {
            break;
        }
        if trimmed[i] == b',' {
            i += 1;
            continue;
        }
        if trimmed[i] != b'"' {
            break;
        }
        i += 1;
        let k_start = i;
        while i < end && trimmed[i] != b'"' {
            if trimmed[i] == b'\\' {
                return None;
            }
            i += 1;
        }
        if i >= end {
            return None;
        }
        let key = &trimmed[k_start..i];
        i += 1; // closing '"'
        while i < end && trimmed[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= end || trimmed[i] != b':' {
            return None;
        }
        i += 1;
        while i < end && trimmed[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= end {
            return None;
        }
        fields += 1;
        match trimmed[i] {
            b'"' => {
                i += 1;
                let v_start = i;
                let scan_limit = (v_start + 512).min(end);
                let mut escaped = false;
                while i < scan_limit && trimmed[i] != b'"' {
                    if trimmed[i] == b'\\' {
                        escaped = true;
                        i += 2;
                        continue;
                    }
                    i += 1;
                }
                if i >= scan_limit || trimmed[i] != b'"' {
                    break;
                }
                let val = &trimmed[v_start..i];
                i += 1;
                if !escaped {
                    if key == b"type" {
                        hdr.kind = std::str::from_utf8(val).ok();
                    } else if key == b"timestamp" {
                        hdr.timestamp = std::str::from_utf8(val).ok();
                    }
                }
            }
            b'{' | b'[' => break,
            _ => {
                while i < end && trimmed[i] != b',' && !trimmed[i].is_ascii_whitespace() {
                    i += 1;
                }
            }
        }
        if hdr.kind.is_some() && hdr.timestamp.is_some() {
            break;
        }
    }
    hdr.kind.map(|_| hdr)
}

/// [`parse_records`] one record at a time: `f` gets each complete record in
/// order and owns it, so a whole-file fold never holds the file as a `Vec` of
/// `Value`s (a 65 MB transcript is several times that in `Value`s, and
/// dropping them cost more than folding). Returns the number of records.
pub fn for_each_record(bytes: &[u8], mut f: impl FnMut(Value)) -> usize {
    for_each_line_bytes(bytes, |line| f(parse_line_bytes(line)))
}

/// Parse one trimmed byte line; UTF-8 lossy conversion happens only if the line
/// is not valid UTF-8. Malformed JSON → the [`UNPARSEABLE_TYPE`] placeholder.
pub fn parse_line_bytes(line: &[u8]) -> Value {
    let trimmed = trim_ascii_whitespace(line);
    match std::str::from_utf8(trimmed) {
        Ok(s) => serde_json::from_str::<Value>(s)
            .unwrap_or_else(|_| serde_json::json!({ "type": UNPARSEABLE_TYPE })),
        Err(_) => {
            let lossy = String::from_utf8_lossy(trimmed);
            serde_json::from_str::<Value>(lossy.trim())
                .unwrap_or_else(|_| serde_json::json!({ "type": UNPARSEABLE_TYPE }))
        }
    }
}

/// Parse one line; malformed JSON → the [`UNPARSEABLE_TYPE`] placeholder.
pub fn parse_line(line: &str) -> Value {
    serde_json::from_str::<Value>(line.trim())
        .unwrap_or_else(|_| serde_json::json!({ "type": UNPARSEABLE_TYPE }))
}

/// Read every complete record in `path`.
pub fn read_records(path: &Path) -> std::io::Result<Vec<Value>> {
    let mut f = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    Ok(parse_records(&buf))
}

/// Read only the first `head` bytes and the last `tail` bytes of `path` (the
/// history index's cheap peek). Returns `(head_records, tail_records)`; when
/// the file is smaller than `head + tail` the tail is empty and the head holds
/// everything. Tail parsing starts after the first newline in the chunk so a
/// half-line at the seam is skipped.
pub fn read_head_tail(
    path: &Path,
    head: u64,
    tail: u64,
) -> std::io::Result<(Vec<Value>, Vec<Value>)> {
    use std::io::{Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    if len <= head + tail {
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        return Ok((parse_records(&buf), Vec::new()));
    }
    let mut hb = vec![0u8; head as usize];
    f.read_exact(&mut hb)?;
    f.seek(SeekFrom::Start(len - tail))?;
    let mut tb = Vec::new();
    f.read_to_end(&mut tb)?;
    let tail_records = match tb.iter().position(|b| *b == b'\n') {
        Some(nl) => parse_records(&tb[nl + 1..]),
        None => Vec::new(),
    };
    Ok((parse_records(&hb), tail_records))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_trailing_line_is_left_out() {
        let recs = parse_records(b"{\"type\":\"a\"}\n{\"type\":\"b\"}\n{\"type\":\"c\"");
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[1]["type"], "b");
        assert!(parse_records(b"{\"type\":\"a\"}").is_empty());
    }

    #[test]
    fn streaming_matches_the_collected_parse() {
        let bytes = b"{\"type\":\"a\"}\r\n\n  \nnot json\n{\"type\":\"c\"}\n{\"type\":\"partial";
        let mut seen = Vec::new();
        let n = for_each_record(bytes, |v| seen.push(v));
        assert_eq!(n, 3);
        assert_eq!(seen, parse_records(bytes));
        assert_eq!(seen[1]["type"], UNPARSEABLE_TYPE);
    }

    #[test]
    fn bad_json_keeps_its_index() {
        let recs = parse_records(b"{\"type\":\"a\"}\nnot json\n{\"type\":\"c\"}\n");
        assert_eq!(recs.len(), 3);
        assert_eq!(recs[1]["type"], UNPARSEABLE_TYPE);
    }

    #[test]
    fn head_tail_reads_both_ends() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.jsonl");
        let mut s = String::new();
        for i in 0..200 {
            s.push_str(&format!(
                "{{\"type\":\"r\",\"i\":{i},\"pad\":\"{}\"}}\n",
                "x".repeat(50)
            ));
        }
        std::fs::write(&p, &s).unwrap();
        let (head, tail) = read_head_tail(&p, 300, 300).unwrap();
        assert!(!head.is_empty() && head.len() < 10);
        assert_eq!(head[0]["i"], 0);
        assert!(!tail.is_empty());
        assert_eq!(tail.last().unwrap()["i"], 199);
        // Small file: everything in the head.
        std::fs::write(&p, "{\"type\":\"r\",\"i\":1}\n").unwrap();
        let (head, tail) = read_head_tail(&p, 300, 300).unwrap();
        assert_eq!(head.len(), 1);
        assert!(tail.is_empty());
    }
}
