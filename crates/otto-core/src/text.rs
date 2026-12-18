//! Shared text helpers: char-safe clipping and ANSI stripping.
//!
//! The daemon used to carry ~17 private `truncate`/`clip` copies that disagreed
//! on bytes-vs-chars and on the ellipsis, plus three `strip_ansi` variants. The
//! semantics here are explicit in the name:
//!
//! - [`clip_chars`] — at most `max` CHARS of `s`, plus `…` when cut.
//! - [`clip_chars_with`] — same, with a caller-chosen marker.
//! - [`prefix_chars`] — the first `max` chars, borrowed, no marker.
//! - [`clip_bytes_on_char_boundary`] — the longest prefix of at most `max`
//!   BYTES that ends on a char boundary (never panics on multi-byte text).
//! - [`strip_ansi`] — remove CSI / OSC / two-char escape sequences only;
//!   every other character (newlines, `\r`, tabs) is preserved so callers
//!   choose their own whitespace policy.
//! - [`clip_bytes`] — at most `max` BYTES (char-boundary safe), plus `…`
//!   when cut.
//! - [`trim_incomplete_utf8_tail`] — drop a code point cut at the end of a
//!   capped read.
//! - [`extract_json`] / [`find_json_object`] — the one tolerant
//!   JSON-from-LLM-reply extractor (```json fence, else the first balanced
//!   `{…}` that parses). Four divergent copies (product, swarm recruiter,
//!   workflow engine, goal loop) used to disagree on fences, retries and
//!   string escapes.

/// Ellipsis appended by [`clip_chars`].
pub const ELLIPSIS: &str = "…";

/// The first `max` chars of `s` (borrowed; no marker). Single pass.
pub fn prefix_chars(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((byte_idx, _)) => &s[..byte_idx],
        None => s,
    }
}

/// `s` unchanged when it has at most `max` chars, else its first `max` chars
/// followed by `marker`.
pub fn clip_chars_with(s: &str, max: usize, marker: &str) -> String {
    let head = prefix_chars(s, max);
    if head.len() == s.len() {
        return s.to_string();
    }
    let mut out = String::with_capacity(head.len() + marker.len());
    out.push_str(head);
    out.push_str(marker);
    out
}

/// `s` unchanged when it has at most `max` chars, else its first `max` chars
/// followed by [`ELLIPSIS`]. (The result can therefore be `max + 1` chars.)
pub fn clip_chars(s: &str, max: usize) -> String {
    clip_chars_with(s, max, ELLIPSIS)
}

/// The longest prefix of `s` that is at most `max` bytes AND ends on a char
/// boundary — for byte-budgeted payloads (logs, JSON caps) holding UTF-8.
pub fn clip_bytes_on_char_boundary(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// `bytes` without an incomplete UTF-8 sequence cut at its end (a read capped
/// mid code point), so decoding a truncated read never adds `U+FFFD`. Any
/// other invalid byte is left for the caller's decoder.
pub fn trim_incomplete_utf8_tail(bytes: &[u8]) -> &[u8] {
    if bytes.is_empty() {
        return bytes;
    }
    let mut i = bytes.len() - 1;
    let min_i = bytes.len().saturating_sub(4);
    while i > min_i && (bytes[i] & 0xC0) == 0x80 {
        i -= 1;
    }
    if (bytes[i] & 0xC0) == 0x80 {
        return bytes;
    }
    match std::str::from_utf8(&bytes[i..]) {
        Ok(_) => bytes,
        Err(e) if e.error_len().is_none() => &bytes[..i + e.valid_up_to()],
        Err(_) => bytes,
    }
}

/// `s` unchanged when it is at most `max` BYTES, else its longest
/// char-boundary prefix of at most `max` bytes followed by [`ELLIPSIS`].
pub fn clip_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    format!("{}{ELLIPSIS}", clip_bytes_on_char_boundary(s, max))
}

/// Balanced top-level `{…}` spans of `text`, in order. String literals and
/// their escapes are respected, so a `}` (or `{`) inside a JSON string does
/// not end (or open) a span. A candidate that never closes (a lone `{` in
/// prose, such as "the `if x {` guard") does not end the search: the scan
/// restarts just after its `{`, so a complete object later in the text is
/// still found. An unclosed trailing `{` with nothing balanced after it
/// yields nothing.
fn balanced_object_spans(text: &str) -> impl Iterator<Item = &str> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    std::iter::from_fn(move || loop {
        let mut depth = 0usize;
        let mut start = None;
        let mut in_str = false;
        let mut escaped = false;
        while i < bytes.len() {
            let b = bytes[i];
            i += 1;
            if in_str {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_str = false;
                }
                continue;
            }
            match b {
                // Quotes only matter inside a candidate: prose apostrophes
                // and stray `"` before the first `{` must not swallow it.
                b'"' if start.is_some() => in_str = true,
                b'{' => {
                    if depth == 0 {
                        start = Some(i - 1);
                    }
                    depth += 1;
                }
                b'}' if depth > 0 => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        // `{`/`}` are ASCII, so both ends are char boundaries.
                        return start.map(|s| &text[s..i]);
                    }
                }
                _ => {}
            }
        }
        // End of input inside an open candidate: retry from just after its
        // `{` (depth/string state reset), else there is nothing left.
        i = start? + 1;
    })
}

/// The first balanced top-level `{…}` substring of `text` (string-aware), or
/// `None`. Does not check that it parses — see [`extract_json`] for that.
pub fn find_json_object(text: &str) -> Option<&str> {
    balanced_object_spans(text).next()
}

/// Tolerantly extract a JSON value from an agent / LLM reply.
///
/// 1. The first ```` ```json ```` fenced block, when its body parses (any JSON
///    value, so a fenced array works). Wins over a bare `{` earlier in prose.
/// 2. Otherwise the first balanced `{…}` span that parses as JSON — a span
///    that does not parse (`{placeholder}` in prose) is skipped, not fatal.
/// 3. `None` for prose-only input.
pub fn extract_json(text: &str) -> Option<serde_json::Value> {
    extract_json_where(text, |_| true)
}

/// [`extract_json`], but a candidate (the fence body, then each balanced
/// span in order) counts only when `accept` returns true for its value — so a
/// `{}` in a preamble ("from the `fn x() {}` change: {…}") does not shadow
/// the object the caller actually wants.
pub fn extract_json_where(
    text: &str,
    mut accept: impl FnMut(&serde_json::Value) -> bool,
) -> Option<serde_json::Value> {
    if let Some(fence) = text.find("```json") {
        let body = &text[fence + "```json".len()..];
        if let Some(end) = body.find("```") {
            if let Ok(v) = serde_json::from_str(body[..end].trim()) {
                if accept(&v) {
                    return Some(v);
                }
            }
        }
    }
    balanced_object_spans(text)
        .filter_map(|span| serde_json::from_str(span).ok())
        .find(|v| accept(v))
}

/// Remove ANSI/VT escape sequences: CSI (`ESC [` … final byte `0x40..=0x7E`),
/// OSC (`ESC ]` … BEL or ST `ESC \`) and any other two-char `ESC x`. All other
/// characters — including `\n`, `\r`, `\t` and other C0 controls — pass
/// through untouched.
pub fn strip_ansi(s: &str) -> String {
    let bytes = s.as_bytes();
    if !bytes.contains(&0x1b) {
        return s.to_owned();
    }
    let mut out = String::with_capacity(bytes.len());
    let mut copy_from = 0usize;
    let mut i = 0usize;
    while let Some(rel) = bytes[i..].iter().position(|&b| b == 0x1b) {
        let esc = i + rel;
        out.push_str(&s[copy_from..esc]);
        i = esc + 1;
        match bytes.get(i) {
            Some(b'[') => {
                i += 1;
                while i < bytes.len() {
                    let b = bytes[i];
                    i += 1;
                    // CSI final bytes are ASCII 0x40..=0x7E, which never collide
                    // with UTF-8 multi-byte sequences (>= 0x80).
                    if (0x40..=0x7e).contains(&b) {
                        break;
                    }
                }
            }
            Some(b']') => {
                i += 1;
                while i < bytes.len() {
                    let b = bytes[i];
                    i += 1;
                    if b == 0x07 {
                        break;
                    }
                    if b == 0x1b {
                        if bytes.get(i) == Some(&b'\\') {
                            i += 1;
                        }
                        break;
                    }
                }
            }
            // Lone/other escape: drop the ESC and its one UTF-8 follower char.
            Some(_) => {
                let ch_len = s[i..].chars().next().map_or(1, char::len_utf8);
                i += ch_len;
            }
            None => {}
        }
        copy_from = i;
    }
    out.push_str(&s[copy_from..]);
    out
}

/// [`strip_ansi`] over raw PTY bytes (invalid UTF-8 → U+FFFD).
pub fn strip_ansi_bytes(raw: &[u8]) -> String {
    if !raw.contains(&0x1b) {
        return String::from_utf8_lossy(raw).into_owned();
    }
    strip_ansi(&String::from_utf8_lossy(raw))
}

/// SHA-256 (lowercase hex) of `content`.
pub fn content_sha256(content: &str) -> String {
    bytes_sha256(content.as_bytes())
}

/// SHA-256 (lowercase hex) of a SKILL.md normalised for comparison: CRLF /
/// CR line endings as LF, trailing whitespace off every line, the edges
/// trimmed (the Skills Lab drift check's `normalizeBody`). Two copies that
/// differ only in those read as the same skill.
pub fn skill_body_hash(body: &str) -> String {
    use sha2::{Digest, Sha256};
    let trimmed = body.trim();
    let mut h = Sha256::new();
    let bytes = trimmed.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut first_line = true;
    while i < bytes.len() {
        if bytes[i] == b'\r' || bytes[i] == b'\n' {
            if !first_line {
                h.update(b"\n");
            }
            first_line = false;
            h.update(trimmed[start..i].trim_end().as_bytes());
            if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
            start = i;
        } else {
            i += 1;
        }
    }
    if !trimmed.is_empty() {
        if !first_line {
            h.update(b"\n");
        }
        h.update(trimmed[start..].trim_end().as_bytes());
    }
    hex::encode(h.finalize())
}

/// SHA-256 (lowercase hex) of raw bytes.
pub fn bytes_sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

/// The first issue key (Jira, Linear) in `text`. Hand-rolled scanner (no
/// regex dependency): the first
/// `[A-Z][A-Z0-9]{1,9}-[0-9]{1,7}` token in `text` with a non-alphanumeric
/// character (or a string edge) on both sides.
pub fn issue_key(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let n = bytes.len();
    for i in 0..n {
        if !bytes[i].is_ascii_uppercase() {
            continue;
        }
        // UTF-8 continuation/leading bytes have high bit set, so `is_ascii_alphanumeric()`
        // is false for any non-ASCII char — exact parity with `char::is_ascii_alphanumeric`.
        if i > 0 && bytes[i - 1].is_ascii_alphanumeric() {
            continue;
        }
        let mut j = i + 1;
        let max_j = (i + 1 + 9).min(n);
        while j < max_j && (bytes[j].is_ascii_uppercase() || bytes[j].is_ascii_digit()) {
            j += 1;
        }
        if j <= i + 1 {
            continue;
        }
        if j >= n || bytes[j] != b'-' {
            continue;
        }
        let mut d = j + 1;
        let max_d = (j + 1 + 7).min(n);
        while d < max_d && bytes[d].is_ascii_digit() {
            d += 1;
        }
        if d == j + 1 {
            continue;
        }
        if d < n && bytes[d].is_ascii_alphanumeric() {
            continue;
        }
        return Some(text[i..d].to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_body_hash_ignores_line_endings_and_trailing_space_only() {
        let a = skill_body_hash("---\nname: x\n---\n# X\nbody\n");
        assert_eq!(
            a,
            skill_body_hash("\r\n---\r\nname: x  \r\n---\r\n# X\r\nbody\t\r\n\r\n")
        );
        assert_ne!(a, skill_body_hash("---\nname: x\n---\n# X\nbody changed\n"));
        assert_ne!(a, skill_body_hash("---\nname: x\n---\n#  X\nbody\n"));
    }

    #[test]
    fn trim_incomplete_utf8_tail_drops_only_a_cut_code_point() {
        let e = "aé".as_bytes();
        assert_eq!(trim_incomplete_utf8_tail(&e[..2]), b"a");
        assert_eq!(trim_incomplete_utf8_tail(e), e);
        assert_eq!(trim_incomplete_utf8_tail(b""), b"");
        assert_eq!(trim_incomplete_utf8_tail(b"a\xff"), b"a\xff");
    }

    #[test]
    fn clip_bytes_cuts_on_a_char_boundary_and_marks_the_cut() {
        assert_eq!(clip_bytes("hello", 5), "hello");
        assert_eq!(clip_bytes("hello", 3), "hel…");
        // "é" is 2 bytes: a cut inside it backs off to the boundary.
        assert_eq!(clip_bytes("héllo", 2), "h…");
        assert_eq!(clip_bytes("", 0), "");
    }

    #[test]
    fn extract_json_prefers_a_fence_over_an_earlier_bare_brace() {
        let t = "Use {x} here.\n```json\n{\"a\": 1}\n```";
        assert_eq!(extract_json(t).unwrap()["a"], 1);
        // A fenced ARRAY is returned as-is.
        assert_eq!(extract_json("```json\n[1, 2]\n```").unwrap()[1], 2);
    }

    #[test]
    fn extract_json_skips_spans_that_do_not_parse() {
        let t = "Fill in {placeholder} then: {\"ok\": true} trailing }";
        assert_eq!(extract_json(t).unwrap()["ok"], true);
        // The span finder alone returns the first balanced span, parse or not.
        assert_eq!(find_json_object(t), Some("{placeholder}"));
    }

    #[test]
    fn extract_json_respects_braces_and_escapes_inside_strings() {
        let t = r#"note: {"msg": "a } brace and \" quote {", "n": {"b": 2}} done"#;
        let v = extract_json(t).unwrap();
        assert_eq!(v["msg"], "a } brace and \" quote {");
        assert_eq!(v["n"]["b"], 2);
    }

    #[test]
    fn extract_json_ignores_quotes_in_prose_before_the_object() {
        let t = "The agent said \"done and here's the result: {\"a\": 1}";
        assert_eq!(extract_json(t).unwrap()["a"], 1);
    }

    #[test]
    fn extract_json_none_for_prose_or_unclosed_objects() {
        assert!(extract_json("").is_none());
        assert!(extract_json("no json here").is_none());
        assert!(extract_json("{\"a\": 1").is_none());
        assert!(find_json_object("{ never closed").is_none());
        // A fence whose body does not parse falls back to the balanced scan.
        assert_eq!(
            extract_json("```json\n{bad}\n``` {\"a\":3}").unwrap()["a"],
            3
        );
    }

    #[test]
    fn extract_json_skips_an_unbalanced_brace_in_prose() {
        // backend-correctness-3-03: a lone `{` before the object used to keep
        // the scan one level deep to the end of input, so nothing was found.
        let reply = "Changed the `if x {` guard. {\"approved\":true,\"findings\":[]}";
        let v = extract_json(reply).unwrap();
        assert_eq!(v["approved"], true);
        let draft = extract_json_where(
            "drafted from the `fn x() {}` change: {\"title\":\"t\"}",
            |v| v.get("title").is_some(),
        );
        assert_eq!(draft.unwrap()["title"], "t");
        assert_eq!(find_json_object("a { b { \"c\": 1 }"), Some("{ \"c\": 1 }"));
        // A balanced `{}` preamble is a span of its own; a caller that wants
        // a particular object passes a filter to `extract_json_where`.
        let pre = "drafted from the `fn x() {}` change: {\"title\":\"t\"}";
        assert_eq!(balanced_object_spans(pre).count(), 2);
    }

    #[test]
    fn clip_chars_counts_chars_not_bytes() {
        assert_eq!(clip_chars("héllo", 5), "héllo");
        assert_eq!(clip_chars("héllo", 2), "hé…");
        assert_eq!(clip_chars("日本語テキスト", 3), "日本語…");
        assert_eq!(clip_chars("", 0), "");
        assert_eq!(clip_chars("ab", 0), "…");
    }

    #[test]
    fn clip_chars_with_uses_the_marker_only_when_cut() {
        assert_eq!(
            clip_chars_with("abcdef", 3, "\n…[truncated]"),
            "abc\n…[truncated]"
        );
        assert_eq!(clip_chars_with("abc", 3, "!"), "abc");
    }

    #[test]
    fn prefix_chars_borrows_without_a_marker() {
        assert_eq!(prefix_chars("🦀🦀🦀", 2), "🦀🦀");
        assert_eq!(prefix_chars("ab", 5), "ab");
    }

    #[test]
    fn clip_bytes_never_splits_a_char() {
        // "é" is 2 bytes; a 2-byte budget after "a" must back off to "a".
        assert_eq!(clip_bytes_on_char_boundary("aé", 2), "a");
        assert_eq!(clip_bytes_on_char_boundary("aé", 3), "aé");
        assert_eq!(clip_bytes_on_char_boundary("🦀x", 3), "");
        assert_eq!(clip_bytes_on_char_boundary("abc", 10), "abc");
    }

    #[test]
    fn strip_ansi_removes_csi_osc_and_two_char_escapes_only() {
        assert_eq!(strip_ansi("\x1b[31mred\x1b[0m"), "red");
        assert_eq!(strip_ansi("\x1b[?25lhide"), "hide");
        assert_eq!(strip_ansi("\x1b]0;title\x07body"), "body");
        assert_eq!(strip_ansi("\x1b]8;;http://x\x1b\\link"), "link");
        assert_eq!(strip_ansi("a\x1b=b"), "ab");
        assert_eq!(strip_ansi("l1\r\nl2\tx"), "l1\r\nl2\tx");
        assert_eq!(strip_ansi("trailing\x1b"), "trailing");
        assert_eq!(strip_ansi_bytes(b"ok\xff\x1b[1m!"), "ok\u{fffd}!");
        assert_eq!(strip_ansi("a\x1béb"), "ab");
    }

    #[test]
    fn perf_guard_strip_ansi_fast_path_and_slice_copy() {
        let plain = "INFO 2026-12-17 request completed in 12ms status=200\n".repeat(200);
        assert_eq!(strip_ansi(&plain), plain);
        assert_eq!(strip_ansi_bytes(plain.as_bytes()), plain);

        let colored = "\x1b[32mPASS\x1b[0m \x1b]0;build\x07unit::test_case 14ms\n".repeat(500);
        let stripped = strip_ansi(&colored);
        assert_eq!(stripped, "PASS unit::test_case 14ms\n".repeat(500));
    }

    #[test]
    fn perf_guard_streaming_skill_body_hash_and_byte_issue_key() {
        let crlf = "  \r\n  # Skill  \r\nbody line 1  \rbody line 2\t\r\n  \r\n";
        let lf = "# Skill\nbody line 1\nbody line 2";
        assert_eq!(skill_body_hash(crlf), skill_body_hash(lf));
        assert_eq!(skill_body_hash("   \r\n\t "), skill_body_hash(""));
        assert_eq!(issue_key("café PROJ-1234 fix"), Some("PROJ-1234".into()));
        assert_eq!(issue_key("fooPROJ-1234 bar"), None);
        assert_eq!(issue_key("PROJ-1234x"), None);
        assert_eq!(issue_key("🎉AB-99!"), Some("AB-99".into()));
    }
}
