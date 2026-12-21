//! Markdown note parser: YAML frontmatter, wikilinks + markdown links (with
//! Obsidian tolerance: aliases, `#heading` / `#^block` anchors, embeds),
//! inline `#tags`, headings, word count. Pure functions — no I/O.
//!
//! Code exclusion: links/tags inside fenced code blocks (``` / ~~~) and inline
//! code spans are NOT extracted, matching Obsidian and the OKF link rules.

use crate::types::{
    Heading, OkfSourceClaim, OkfVerification, OttoUri, OttoUriKind, OutgoingLink, ParsedParagraph,
};

/// Everything the scanner needs from one note's content.
#[derive(Debug, Default)]
pub struct ParsedNote {
    pub title: Option<String>,
    pub okf_type: Option<String>,
    pub description: Option<String>,
    /// Full frontmatter as JSON (unknown keys preserved). `Value::Null` when
    /// there is no frontmatter block.
    pub frontmatter: serde_json::Value,
    pub has_frontmatter: bool,
    /// YAML parse failure of an existing `---` block (fail-soft).
    pub parse_error: bool,
    pub tags: Vec<String>,
    pub aliases: Vec<String>,
    pub headings: Vec<Heading>,
    pub links: Vec<OutgoingLink>,
    pub sources: Vec<OkfSourceClaim>,
    pub verified: Vec<OkfVerification>,
    pub word_count: usize,
}

/// Split a document into `(frontmatter_yaml, body)`. The frontmatter block is
/// a `---` line at byte 0 closed by a `---`/`...` line.
pub fn split_frontmatter(content: &str) -> (Option<&str>, &str) {
    let rest = content
        .strip_prefix("---")
        .map(|r| r.strip_prefix('\r').unwrap_or(r));
    let Some(rest) = rest.and_then(|r| r.strip_prefix('\n')) else {
        return (None, content);
    };
    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        let t = line.trim_end();
        if t == "---" || t == "..." {
            let yaml = &rest[..offset];
            let body = &rest[offset + line.len()..];
            return (Some(yaml), body);
        }
        offset += line.len();
    }
    (None, content)
}

fn yaml_to_json(v: serde_yaml::Value) -> serde_json::Value {
    serde_json::to_value(&v).unwrap_or(serde_json::Value::Null)
}

/// A frontmatter value that may be a scalar or a list → Vec<String>, in
/// first-seen order without repeats: `tags: [api, "#api"]` used to yield
/// `["api","api"]`, double-counting the tag and crashing the structured view
/// (which keys chips by tag). Inline `#tags` dedupe the same way.
fn str_list(v: Option<&serde_json::Value>) -> Vec<String> {
    let cap = match v {
        Some(serde_json::Value::Array(a)) => a.len(),
        _ => 0,
    };
    let mut out: Vec<String> = Vec::with_capacity(cap);
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::with_capacity(cap);
    let mut push_unique = |raw: &str| {
        let t = raw.trim().trim_start_matches('#');
        if !t.is_empty() && !seen.contains(t) {
            let owned = t.to_string();
            seen.insert(owned.clone());
            out.push(owned);
        }
    };
    match v {
        Some(serde_json::Value::String(s)) => {
            for part in s.split(',') {
                push_unique(part);
            }
        }
        Some(serde_json::Value::Array(a)) => {
            for x in a {
                match x {
                    serde_json::Value::String(s) => push_unique(s),
                    serde_json::Value::Number(n) => {
                        let s = n.to_string();
                        push_unique(&s);
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    out
}

fn str_field(v: Option<&serde_json::Value>) -> Option<String> {
    match v {
        Some(serde_json::Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(serde_json::Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

/// Parse one note. `content` is the full file.
pub fn parse_note(content: &str) -> ParsedNote {
    let mut out = ParsedNote::default();
    let (yaml, body) = split_frontmatter(content);
    if let Some(y) = yaml {
        out.has_frontmatter = true;
        match serde_yaml::from_str::<serde_yaml::Value>(y) {
            Ok(v) if v.is_mapping() => {
                let fm = yaml_to_json(v);
                out.title = str_field(fm.get("title"));
                out.okf_type = str_field(fm.get("type"));
                out.description = str_field(fm.get("description"));
                out.tags = str_list(fm.get("tags"));
                out.aliases = str_list(fm.get("aliases").or_else(|| fm.get("alias")));
                out.sources = parse_okf_sources(&fm);
                out.verified = parse_okf_verifications(&fm);
                out.frontmatter = fm;
            }
            Ok(_) => {
                // A non-mapping frontmatter (scalar/list) is malformed for our
                // purposes (and E1 under OKF).
                out.parse_error = true;
                out.frontmatter = serde_json::Value::Null;
            }
            Err(_) => {
                out.parse_error = true;
                out.frontmatter = serde_json::Value::Null;
            }
        }
    } else {
        out.frontmatter = serde_json::Value::Null;
    }

    scan_body(body, &mut out);
    out.word_count = body.split_whitespace().count();
    out
}

/// An open fenced code block: its fence character and run length.
#[derive(Clone, Copy)]
struct Fence {
    ch: u8,
    len: usize,
}

/// A fence opener (``` or ~~~, 3+ long, any info string) on a trimmed line.
fn fence_open(trimmed: &str) -> Option<Fence> {
    let ch = *trimmed.as_bytes().first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|b| *b == ch).count();
    (len >= 3).then_some(Fence { ch, len })
}

/// CommonMark closer: the SAME character, at least as long as the opener,
/// and nothing after it. A ``` line inside a ```` fence is content.
fn fence_closes(trimmed: &str, fence: Fence) -> bool {
    let run = trimmed.bytes().take_while(|b| *b == fence.ch).count();
    run >= fence.len && trimmed[run..].trim().is_empty()
}

/// For a backtick run of length `run` starting at `i`, the byte index just past
/// its matching closing run (same length), or `None` when unmatched.
fn code_span_end_with_run(b: &[u8], i: usize, run: usize) -> Option<usize> {
    let mut j = i + run;
    while j < b.len() {
        if b[j] == b'`' {
            let close = backtick_run(b, j);
            if close == run {
                return Some(j + close);
            }
            j += close;
        } else {
            j += 1;
        }
    }
    None
}

fn backtick_run(b: &[u8], i: usize) -> usize {
    b[i..].iter().take_while(|c| **c == b'`').count()
}

/// Cursor-cached state preventing O(n^2) rescans on lines containing many
/// unmatched `` ` ``, `[[`, or `[` delimiters.
#[derive(Default)]
struct LineScanGuard {
    failed_bt_mask: u64,
    no_more_wiki_close: bool,
    no_more_close_bracket: bool,
    no_more_close_paren: bool,
    /// Cached byte index of the next `]` strictly after the last probed `[`.
    next_close_bracket: Option<usize>,
}

impl LineScanGuard {
    #[inline]
    fn code_span_end(&mut self, b: &[u8], i: usize) -> Option<usize> {
        let run = backtick_run(b, i);
        let bit = (run <= 64).then(|| 1u64 << (run - 1));
        if bit.is_some_and(|m| self.failed_bt_mask & m != 0) {
            return None;
        }
        let end = code_span_end_with_run(b, i, run);
        if end.is_none() {
            if let Some(m) = bit {
                self.failed_bt_mask |= m;
            }
        }
        end
    }

    #[inline]
    fn find_wiki_close(&mut self, line: &str, from: usize) -> Option<usize> {
        if self.no_more_wiki_close {
            return None;
        }
        match line[from..].find("]]") {
            Some(rel) => Some(rel),
            None => {
                self.no_more_wiki_close = true;
                None
            }
        }
    }

    #[inline]
    fn find_md_link(&mut self, line: &str, i: usize) -> Option<(Option<OutgoingLink>, usize)> {
        if self.no_more_close_bracket || self.no_more_close_paren {
            return None;
        }
        let b = line.as_bytes();
        let close = match self.next_close_bracket {
            Some(c) if c > i => c,
            _ => match b[i + 1..].iter().position(|&x| x == b']') {
                Some(rel) => {
                    let c = i + 1 + rel;
                    self.next_close_bracket = Some(c);
                    c
                }
                None => {
                    self.no_more_close_bracket = true;
                    return None;
                }
            },
        };
        if b.get(close + 1) != Some(&b'(') {
            return None;
        }
        let rest = &line[close + 2..];
        let Some(end) = rest.find(')') else {
            self.no_more_close_paren = true;
            return None;
        };
        md_link_from_parts(&line[i + 1..close], &rest[..end], close + 2 + end + 1 - i)
    }
}

/// Scan the body for headings, links and inline tags, honoring fenced code
/// blocks and inline code spans.
fn scan_body(body: &str, out: &mut ParsedNote) {
    let mut seen_tags: std::collections::HashSet<String> = out.tags.iter().cloned().collect();
    let mut in_fence: Option<Fence> = None;
    for (line_no, line) in body.lines().enumerate() {
        let trimmed = line.trim_start();
        if let Some(fence) = in_fence {
            if fence_closes(trimmed, fence) {
                in_fence = None;
            }
            continue;
        }
        if let Some(fence) = fence_open(trimmed) {
            in_fence = Some(fence);
            continue;
        }
        // Heading?
        if let Some(h) = parse_heading(line, line_no as u32) {
            out.headings.push(h);
            // Headings still may contain links in the wild; OKF forbids them but
            // Obsidian resolves them — we index them (permissive consumption).
        }
        scan_line(line, line_no as u32, out, &mut seen_tags);
    }
}

fn parse_heading(line: &str, line_no: u32) -> Option<Heading> {
    let s = line.trim_start();
    let hashes = s.bytes().take_while(|b| *b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &s[hashes..];
    let text = rest.strip_prefix(' ').or_else(|| rest.strip_prefix('\t'))?;
    Some(Heading {
        level: hashes as u8,
        text: text.trim().to_string(),
        line: line_no,
    })
}

/// One line: extract wikilinks, markdown links and `#tags`, skipping inline
/// code spans.
fn scan_line(
    line: &str,
    _line_no: u32,
    out: &mut ParsedNote,
    seen_tags: &mut std::collections::HashSet<String>,
) {
    let b = line.as_bytes();
    let len = b.len();
    let mut i = 0usize;
    let mut guard = LineScanGuard::default();
    while i < len {
        // Skip runs of non-trigger bytes in one tight loop (all 4 triggers are
        // ASCII < 0x80, so UTF-8 multi-byte bytes are skipped safely on whole
        // boundaries without per-character decoding).
        while i < len && !matches!(b[i], b'`' | b'%' | b'[' | b'#') {
            i += 1;
        }
        if i >= len {
            break;
        }
        let c = b[i];
        if c == b'`' {
            // Skip a whole code span; an unmatched run is literal backticks.
            i = guard
                .code_span_end(b, i)
                .unwrap_or_else(|| i + backtick_run(b, i));
            continue;
        }
        // %%comment%% — skip to the closing marker (Obsidian comments).
        if c == b'%' && b.get(i + 1) == Some(&b'%') {
            if let Some(end) = line[i + 2..].find("%%") {
                i += 2 + end + 2;
                continue;
            }
            break; // unterminated comment — rest of line is commented
        }
        // Embed / wikilink.
        if c == b'[' && b.get(i + 1) == Some(&b'[') {
            let embed = i > 0 && b[i - 1] == b'!';
            if let Some(end) = guard.find_wiki_close(line, i + 2) {
                let inner = &line[i + 2..i + 2 + end];
                if let Some(link) = wikilink(inner, embed) {
                    out.links.push(link);
                }
                i += 2 + end + 2;
                continue;
            }
        }
        // Markdown link [text](target)
        if c == b'[' {
            if let Some((link, consumed)) = guard.find_md_link(line, i) {
                if let Some(l) = link {
                    out.links.push(l);
                }
                i += consumed;
                continue;
            }
        }
        // Inline tag #tag (not a heading — headings start the line and are
        // followed by whitespace; those never reach here with i at a '#'
        // preceded by start-of-line + '#').
        if c == b'#' {
            let at_ok = i == 0 || matches!(b[i - 1], b' ' | b'\t' | b'(' | b',' | b'[');
            if at_ok {
                let rest = &line[i + 1..];
                let mut tag_len = 0usize;
                let mut has_alpha = false;
                for ch in rest.chars() {
                    if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/') {
                        if ch.is_alphabetic() {
                            has_alpha = true;
                        }
                        tag_len += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                // A pure-numeric token is not a tag (Obsidian rule: needs a letter).
                if tag_len > 0 && has_alpha {
                    let tag_slice = &rest[..tag_len];
                    if !seen_tags.contains(tag_slice) {
                        let tag = tag_slice.to_string();
                        seen_tags.insert(tag.clone());
                        out.tags.push(tag);
                    }
                    i += 1 + tag_len;
                    continue;
                }
            }
        }
        // Trigger byte (`%`, `[`, `#`) is ASCII (1 byte).
        i += 1;
    }
}

/// Parse the inside of a `[[...]]`: `target`, `target|alias`,
/// `target#heading`, `target#^block`.
fn wikilink(inner: &str, embed: bool) -> Option<OutgoingLink> {
    if inner.trim().is_empty() {
        return None;
    }
    let (target_part, alias) = match inner.split_once('|') {
        Some((t, a)) => (t, Some(a.trim().to_string())),
        None => (inner, None),
    };
    let (target, anchor) = match target_part.split_once('#') {
        Some((t, a)) => (t, Some(a.trim().to_string())),
        None => (target_part, None),
    };
    let target = target.trim();
    // `[[#heading]]` — self link to a heading: no cross-note edge.
    if target.is_empty() {
        return None;
    }
    Some(OutgoingLink {
        raw_target: target.to_string(),
        dst_path: None,
        kind: if embed { "embed" } else { "wiki" }.to_string(),
        anchor: anchor.filter(|a| !a.is_empty()),
        alias: alias.filter(|a| !a.is_empty()),
    })
}

/// Build the parsed markdown link from pre-split `[text](target_raw)` slices.
fn md_link_from_parts(
    text: &str,
    target_raw: &str,
    consumed: usize,
) -> Option<(Option<OutgoingLink>, usize)> {
    let target_raw = target_raw.trim();

    // Strip optional angle brackets and a title suffix (`path "title"`).
    let mut t = target_raw
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim();
    if let Some(sp) = t.find(" \"") {
        t = t[..sp].trim();
    }

    // `otto://` cross-module / cross-vault links are first-class Vault edges
    // rather than ignored external URLs.
    if is_otto_uri_prefix(t) {
        let (target_part, anchor) = match t.split_once('#') {
            Some((p, a)) => (p, Some(a.trim().to_string()).filter(|a| !a.is_empty())),
            None => (t, None),
        };
        let decoded = percent_decode(target_part);
        if decoded.trim().is_empty() {
            return Some((None, consumed));
        }
        return Some((
            Some(OutgoingLink {
                raw_target: decoded,
                dst_path: None,
                kind: "md".to_string(),
                anchor,
                alias: Some(text.to_string()).filter(|a| !a.is_empty()),
            }),
            consumed,
        ));
    }

    // External / non-file targets are ignored (not vault edges), zero-alloc.
    let tb = t.as_bytes();
    if t.is_empty()
        || (tb.len() >= 7 && tb[..7].eq_ignore_ascii_case(b"http://"))
        || (tb.len() >= 8 && tb[..8].eq_ignore_ascii_case(b"https://"))
        || (tb.len() >= 7 && tb[..7].eq_ignore_ascii_case(b"mailto:"))
        || (tb.len() >= 4 && tb[..4].eq_ignore_ascii_case(b"tel:"))
        || t.contains("://")
    {
        return Some((None, consumed));
    }
    // Anchor-only link (same file).
    if t.starts_with('#') {
        return Some((None, consumed));
    }
    let (path_part, anchor) = match t.split_once('#') {
        Some((p, a)) => (p, Some(a.to_string())),
        None => (t, None),
    };
    let decoded = percent_decode(path_part);
    if decoded.trim().is_empty() {
        return Some((None, consumed));
    }
    Some((
        Some(OutgoingLink {
            raw_target: decoded,
            dst_path: None,
            kind: "md".to_string(),
            anchor: anchor.filter(|a| !a.is_empty()),
            alias: Some(text.to_string()).filter(|a| !a.is_empty()),
        }),
        consumed,
    ))
}

/// Minimal %XX decoder (enough for `%20` and UTF-8 escapes in note links).
pub fn percent_decode(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex_val(b[i + 1]), hex_val(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Rewrite link targets in a note, preserving everything else byte-for-byte.
/// `f(kind, raw_target) -> Option<new_raw>` — `None` keeps the link unchanged.
/// Walks with the same fence/inline-code/comment rules as the extractor, so a
/// "link" inside code is never rewritten. `kind` is `wiki`/`embed`/`md`.
pub fn rewrite_links(content: &str, mut f: impl FnMut(&str, &str) -> Option<String>) -> String {
    let (yaml, body) = split_frontmatter(content);
    let mut out = String::with_capacity(content.len() + 64);
    if yaml.is_some() {
        // `body` is a suffix of `content`, so this prefix is the frontmatter
        // block EXACTLY as written: a CRLF opener, a `...` closer or a closer
        // with no trailing newline survive (rebuilding it as "---\n" + yaml +
        // "---\n" rewrote every linking note's fences on a rename).
        out.push_str(&content[..content.len() - body.len()]);
    }
    let mut in_fence: Option<Fence> = None;
    for line in body.split_inclusive('\n') {
        let (text, nl) = match line.strip_suffix('\n') {
            Some(t) => (t, "\n"),
            None => (line, ""),
        };
        let trimmed = text.trim_start();
        let mut skip_line = false;
        if let Some(fence) = in_fence {
            if fence_closes(trimmed, fence) {
                in_fence = None;
            }
            skip_line = true;
        } else if let Some(fence) = fence_open(trimmed) {
            in_fence = Some(fence);
            skip_line = true;
        }
        if skip_line {
            out.push_str(text);
            out.push_str(nl);
            continue;
        }
        rewrite_line_into(text, &mut f, &mut out);
        out.push_str(nl);
    }
    out
}

fn rewrite_line_into(
    line: &str,
    f: &mut impl FnMut(&str, &str) -> Option<String>,
    out: &mut String,
) {
    let b = line.as_bytes();
    let len = b.len();
    let mut i = 0usize;
    let mut copy_from = 0usize;
    let mut guard = LineScanGuard::default();
    while i < len {
        while i < len && !matches!(b[i], b'`' | b'%' | b'[') {
            i += 1;
        }
        if i >= len {
            break;
        }
        let c = b[i];
        if c == b'`' {
            // Keep the whole code span verbatim as part of the copied run.
            i = guard
                .code_span_end(b, i)
                .unwrap_or_else(|| i + backtick_run(b, i));
            continue;
        }
        if c == b'%' && b.get(i + 1) == Some(&b'%') {
            if let Some(end) = line[i + 2..].find("%%") {
                i += 2 + end + 2;
                continue;
            }
            break; // unterminated comment — copy rest of line verbatim
        }
        if c == b'[' && b.get(i + 1) == Some(&b'[') {
            let embed = i > 0 && b[i - 1] == b'!';
            if let Some(end) = guard.find_wiki_close(line, i + 2) {
                let inner = &line[i + 2..i + 2 + end];
                out.push_str(&line[copy_from..i]);
                out.push_str("[[");
                out.push_str(&rewrite_wikilink_inner(inner, embed, f));
                out.push_str("]]");
                i += 2 + end + 2;
                copy_from = i;
                continue;
            }
        }
        if c == b'[' {
            if let Some((maybe, consumed)) = guard.find_md_link(line, i) {
                let chunk = &line[i..i + consumed];
                if let Some(link) = maybe {
                    if let Some(new_raw) = f("md", &link.raw_target) {
                        // Splice ONLY the path bytes: text, `<…>`, anchor and
                        // a `"title"` stay exactly as written.
                        if let Some(rel_close) = chunk[1..].find(']') {
                            let close = rel_close + 1;
                            let dest_start = close + 2;
                            if let Some(dest) = chunk.get(dest_start..chunk.len().saturating_sub(1))
                            {
                                let (start, end, angle) = md_path_span(dest);
                                let enc = if angle {
                                    new_raw
                                } else {
                                    percent_encode_spaces(&new_raw)
                                };
                                out.push_str(&line[copy_from..i]);
                                out.push_str(&chunk[..dest_start + start]);
                                out.push_str(&enc);
                                out.push_str(&chunk[dest_start + end..]);
                                i += consumed;
                                copy_from = i;
                                continue;
                            }
                        }
                    }
                }
                i += consumed;
                continue;
            }
        }
        // Trigger byte (`%` or `[`) is ASCII (1 byte).
        i += 1;
    }
    out.push_str(&line[copy_from..]);
}

/// Byte span of the path inside a markdown link destination `dest` (the text
/// between `(` and `)`), mirroring `md_link`'s parse: optional `<…>`, then the
/// path up to a `#anchor` or a ` "title"`. Returns `(start, end, angle)`.
fn md_path_span(dest: &str) -> (usize, usize, bool) {
    let lead = dest.len() - dest.trim_start().len();
    let angle = dest[lead..].starts_with('<');
    let start = lead + usize::from(angle);
    let inner = &dest[start..];
    let mut end = inner.trim_end().len();
    if angle {
        if let Some(p) = inner.find('>') {
            end = end.min(p);
        }
    }
    if let Some(p) = inner.find(" \"") {
        end = end.min(p);
    }
    if let Some(p) = inner[..end].find('#') {
        end = p;
    }
    let path_len = inner[..end].trim_end().len();
    (start, start + path_len, angle)
}

fn rewrite_wikilink_inner(
    inner: &str,
    embed: bool,
    f: &mut impl FnMut(&str, &str) -> Option<String>,
) -> String {
    let kind = if embed { "embed" } else { "wiki" };
    let (target_part, alias) = match inner.split_once('|') {
        Some((t, a)) => (t, Some(a)),
        None => (inner, None),
    };
    let (target, anchor) = match target_part.split_once('#') {
        Some((t, a)) => (t, Some(a)),
        None => (target_part, None),
    };
    let t = target.trim();
    let new = if t.is_empty() { None } else { f(kind, t) };
    let target_out = new.unwrap_or_else(|| target.to_string());
    let mut s = target_out;
    if let Some(a) = anchor {
        s.push('#');
        s.push_str(a);
    }
    if let Some(a) = alias {
        s.push('|');
        s.push_str(a);
    }
    s
}

/// Encode spaces for markdown link targets (the one escape that matters for
/// portability; other bytes are left as typed).
pub fn percent_encode_spaces(s: &str) -> String {
    s.replace(' ', "%20")
}

/// Case-insensitive check for the `otto://` scheme prefix.
#[inline]
pub fn is_otto_uri_prefix(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 7 && b[..7].eq_ignore_ascii_case(b"otto://")
}

fn valid_id_token(s: &str, max_len: usize) -> bool {
    !s.is_empty()
        && s.len() <= max_len
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn valid_design_selector(sel: &str) -> bool {
    match sel {
        "approved" | "latest" => true,
        _ => sel
            .strip_prefix('v')
            .and_then(|n| n.parse::<i64>().ok())
            .is_some_and(|n| n >= 1),
    }
}

/// Parse an `otto://(vault|memory|design|story|canvas)/...` URI.
///
/// Forms supported:
/// - `otto://vault/<vault_id>/<path>[#anchor]`
/// - `otto://vault/<path>[#anchor]` (same-vault relative target)
/// - `otto://memory/<id>[#fragment]`
/// - `otto://design/<id>[@approved|@latest|@v<N>][#<node>]`
/// - `otto://story/<id>[#<fragment>]`
/// - `otto://canvas/<id>[#<fragment>]`
pub fn parse_otto_uri(raw: &str) -> Option<OttoUri> {
    let trimmed = raw.trim();
    if !is_otto_uri_prefix(trimmed) {
        return None;
    }
    let after_scheme = &trimmed[7..];
    let (kind_str, rest) = after_scheme.split_once('/')?;
    let kind = match kind_str.to_ascii_lowercase().as_str() {
        "vault" => OttoUriKind::Vault,
        "memory" => OttoUriKind::Memory,
        "design" => OttoUriKind::Design,
        "story" => OttoUriKind::Story,
        "canvas" => OttoUriKind::Canvas,
        _ => return None,
    };

    let (body, fragment) = match rest.split_once('#') {
        Some((b, f)) => {
            let f = f.trim().trim_end_matches(['.', ':']);
            if f.is_empty() || f.len() > 256 || f.contains("..") {
                return None;
            }
            (b, Some(f.to_string()))
        }
        None => (rest, None),
    };

    match kind {
        OttoUriKind::Vault => {
            let decoded = percent_decode(body);
            let clean = decoded.trim().trim_start_matches('/');
            if clean.is_empty()
                || clean.contains('\\')
                || clean
                    .split('/')
                    .any(|seg| seg.is_empty() || seg == "." || seg == "..")
            {
                return None;
            }
            let (vault_id, path) = match clean.split_once('/') {
                Some((first, tail))
                    if !tail.is_empty()
                        && first.chars().all(|c| c.is_ascii_digit())
                        && first.parse::<i64>().is_ok_and(|n| n > 0) =>
                {
                    (first.parse::<i64>().ok(), tail.to_string())
                }
                _ => (None, clean.to_string()),
            };
            let id = match vault_id {
                Some(vid) => format!("{vid}/{path}"),
                None => path.clone(),
            };
            Some(OttoUri {
                kind,
                id,
                vault_id,
                path: Some(path),
                selector: None,
                fragment,
                raw: trimmed.to_string(),
            })
        }
        OttoUriKind::Design => {
            let (id_part, selector) = match body.split_once('@') {
                Some((id_p, sel)) => {
                    if !valid_design_selector(sel) {
                        return None;
                    }
                    (id_p, Some(sel.to_string()))
                }
                None => (body, None),
            };
            if !valid_id_token(id_part, 128) {
                return None;
            }
            Some(OttoUri {
                kind,
                id: id_part.to_string(),
                vault_id: None,
                path: None,
                selector,
                fragment,
                raw: trimmed.to_string(),
            })
        }
        OttoUriKind::Memory | OttoUriKind::Story | OttoUriKind::Canvas => {
            if !valid_id_token(body, 128) {
                return None;
            }
            Some(OttoUri {
                kind,
                id: body.to_string(),
                vault_id: None,
                path: None,
                selector: None,
                fragment,
                raw: trimmed.to_string(),
            })
        }
    }
}

/// Extract structured OKF `sources[]` claims from parsed frontmatter JSON.
pub fn parse_okf_sources(fm: &serde_json::Value) -> Vec<OkfSourceClaim> {
    let Some(arr) = fm.get("sources").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        match entry {
            serde_json::Value::String(s) if !s.trim().is_empty() => {
                out.push(OkfSourceClaim {
                    resource: s.trim().to_string(),
                    ..Default::default()
                });
            }
            serde_json::Value::Object(_) => {
                let Some(resource) =
                    str_field(entry.get("resource")).or_else(|| str_field(entry.get("path")))
                else {
                    continue;
                };
                out.push(OkfSourceClaim {
                    resource,
                    title: str_field(entry.get("title")),
                    id: str_field(entry.get("id")),
                    author: str_field(entry.get("author")),
                    last_modified: str_field(entry.get("last_modified")),
                    section: str_field(
                        entry
                            .get("section")
                            .or_else(|| entry.get("heading"))
                            .or_else(|| entry.get("anchor")),
                    ),
                    claim: str_field(entry.get("claim")),
                    revision: str_field(
                        entry
                            .get("revision")
                            .or_else(|| entry.get("commit"))
                            .or_else(|| entry.get("sha")),
                    ),
                });
            }
            _ => {}
        }
    }
    out
}

/// Extract structured OKF `verified` / `verified[]` declarations from frontmatter JSON.
pub fn parse_okf_verifications(fm: &serde_json::Value) -> Vec<OkfVerification> {
    let Some(verified) = fm.get("verified") else {
        return Vec::new();
    };
    let items: Vec<&serde_json::Value> = match verified {
        serde_json::Value::Array(arr) => arr.iter().collect(),
        serde_json::Value::Object(_) => vec![verified],
        _ => return Vec::new(),
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(by) = str_field(item.get("by")) else {
            continue;
        };
        let Some(at) = str_field(item.get("at")) else {
            continue;
        };
        if chrono::DateTime::parse_from_rfc3339(&at).is_err() {
            continue;
        }
        out.push(OkfVerification {
            by,
            at,
            scope: str_field(
                item.get("scope")
                    .or_else(|| item.get("section"))
                    .or_else(|| item.get("heading")),
            ),
        });
    }
    out
}

/// Extract inline source references from a paragraph block:
/// - `<!-- source: path/to/file.rs -->` / `%%source: path/to/file.rs%%`
/// - backtick code spans that look like repo file paths (`src/api/orders.rs`)
/// - markdown links targeting code paths or `otto://` URIs
fn extract_paragraph_source_refs(text: &str) -> Vec<String> {
    let mut refs = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push_ref = |raw: &str| {
        let cleaned = raw
            .trim()
            .trim_matches(|c| matches!(c, '`' | '"' | '\'' | '<' | '>' | ',' | ';'));
        if !cleaned.is_empty() && seen.insert(cleaned.to_string()) {
            refs.push(cleaned.to_string());
        }
    };

    // 1. Explicit HTML / Obsidian source annotations: `<!-- source: ... -->` or `%%source: ...%%`
    for line in text.lines() {
        let mut cursor = line;
        while let Some(idx) = cursor.find("source:") {
            let tail = cursor[idx + 7..].trim_start();
            let end = tail
                .find("-->")
                .or_else(|| tail.find("%%"))
                .unwrap_or(tail.len());
            for item in tail[..end].split([',', ';']) {
                let candidate = item.trim();
                if !candidate.is_empty() {
                    push_ref(candidate);
                }
            }
            cursor = &tail[end..];
        }
    }

    // 2. Backtick tokens that look like repo file paths (`a/b.ext` or `crates/...`)
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run = backtick_run(bytes, i);
            if run == 1 {
                if let Some(end) = code_span_end_with_run(bytes, i, 1) {
                    let span = text[i + 1..end - 1].trim();
                    if looks_like_source_path(span) {
                        push_ref(span);
                    }
                    i = end;
                    continue;
                }
            }
            i += run;
            continue;
        }
        i += 1;
    }

    // 3. Markdown links `[label](target)` where target looks like a source path or otto://
    let mut rest = text;
    while let Some(open) = rest.find("](") {
        let after = &rest[open + 2..];
        if let Some(close) = after.find(')') {
            let target = after[..close].trim();
            if is_otto_uri_prefix(target) || looks_like_source_path(target) {
                push_ref(target);
            }
            rest = &after[close + 1..];
        } else {
            break;
        }
    }

    refs
}

fn looks_like_source_path(s: &str) -> bool {
    if s.is_empty() || s.len() > 240 || s.contains(char::is_whitespace) {
        return false;
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        return false;
    }
    let clean = s
        .split('#')
        .next()
        .unwrap_or(s)
        .split(':')
        .next()
        .unwrap_or(s);
    let Some((dir_part, base)) = clean.rsplit_once('/') else {
        return false;
    };
    if dir_part.is_empty() || base.is_empty() || !base.contains('.') {
        return false;
    }
    let ext = base.rsplit('.').next().unwrap_or("");
    !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Split a note body into heading-attributed paragraphs and example blocks,
/// preserving 1-based line numbers relative to the body.
pub fn extract_note_paragraphs(content: &str) -> Vec<ParsedParagraph> {
    let (_yaml, body) = split_frontmatter(content);
    let mut paragraphs = Vec::new();
    let mut current_heading: Option<String> = None;
    let mut buf: Vec<String> = Vec::new();
    let mut start_line: u32 = 0;
    let mut end_line: u32 = 0;
    let mut has_fence = false;
    let mut in_fence: Option<Fence> = None;

    let flush = |paragraphs: &mut Vec<ParsedParagraph>,
                 buf: &mut Vec<String>,
                 heading: &Option<String>,
                 start_line: u32,
                 end_line: u32,
                 has_fence: &mut bool| {
        if buf.is_empty() {
            return;
        }
        let text = buf.join("\n").trim().to_string();
        buf.clear();
        let fence_flag = *has_fence;
        *has_fence = false;
        if text.is_empty() {
            return;
        }
        let heading_is_example = heading
            .as_deref()
            .is_some_and(|h| h.to_ascii_lowercase().contains("example"));
        let source_refs = extract_paragraph_source_refs(&text);
        let idx = paragraphs.len();
        paragraphs.push(ParsedParagraph {
            heading: heading.clone(),
            paragraph_index: idx,
            start_line,
            end_line,
            text,
            source_refs,
            is_example: fence_flag || heading_is_example,
        });
    };

    for (i, line) in body.lines().enumerate() {
        let line_no = i as u32 + 1;
        let trimmed = line.trim_start();
        if let Some(fence) = in_fence {
            buf.push(line.to_string());
            end_line = line_no;
            if fence_closes(trimmed, fence) {
                in_fence = None;
            }
            continue;
        }
        if let Some(fence) = fence_open(trimmed) {
            if buf.is_empty() {
                start_line = line_no;
            }
            buf.push(line.to_string());
            end_line = line_no;
            has_fence = true;
            in_fence = Some(fence);
            continue;
        }
        if let Some(h) = parse_heading(line, i as u32) {
            flush(
                &mut paragraphs,
                &mut buf,
                &current_heading,
                start_line,
                end_line,
                &mut has_fence,
            );
            current_heading = Some(h.text);
            continue;
        }
        if line.trim().is_empty() {
            flush(
                &mut paragraphs,
                &mut buf,
                &current_heading,
                start_line,
                end_line,
                &mut has_fence,
            );
            continue;
        }
        if buf.is_empty() {
            start_line = line_no;
        }
        buf.push(line.to_string());
        end_line = line_no;
    }
    flush(
        &mut paragraphs,
        &mut buf,
        &current_heading,
        start_line,
        end_line,
        &mut has_fence,
    );
    paragraphs
}

/// Display title for a note: frontmatter `title`, else the first H1 heading,
/// else — for reserved `index.md`/`log.md`, which OKF forbids frontmatter on —
/// the parent directory name (`log` keeps a " log" suffix so a bundle's index
/// and log nodes stay distinguishable), else the filename stem.
pub fn derive_title(parsed: &ParsedNote, rel: &str) -> String {
    if let Some(t) = &parsed.title {
        return t.clone();
    }
    if let Some(h1) = parsed
        .headings
        .iter()
        .find(|h| h.level == 1 && !h.text.trim().is_empty())
    {
        return h1.text.trim().to_string();
    }
    let base = rel.rsplit('/').next().unwrap_or(rel);
    let stem = if base.len() >= 3 && base[base.len() - 3..].eq_ignore_ascii_case(".md") {
        &base[..base.len() - 3]
    } else {
        base
    };
    if stem.eq_ignore_ascii_case("index") || stem.eq_ignore_ascii_case("log") {
        if let Some(parent) = rel.rsplit('/').nth(1).filter(|p| !p.is_empty()) {
            return if stem.eq_ignore_ascii_case("log") {
                format!("{parent} log")
            } else {
                parent.to_string()
            };
        }
    }
    stem.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_splits_and_parses() {
        let n = parse_note("---\ntype: Service\ntitle: Auth API\ndescription: Issues JWTs.\ntags: [auth, security]\naliases: [Auth]\ncustom_key: kept\n---\n\nBody here.\n");
        assert!(n.has_frontmatter);
        assert!(!n.parse_error);
        assert_eq!(n.okf_type.as_deref(), Some("Service"));
        assert_eq!(n.title.as_deref(), Some("Auth API"));
        assert_eq!(n.description.as_deref(), Some("Issues JWTs."));
        assert_eq!(n.tags, vec!["auth", "security"]);
        assert_eq!(n.aliases, vec!["Auth"]);
        assert_eq!(
            n.frontmatter.get("custom_key").and_then(|v| v.as_str()),
            Some("kept")
        );
        assert_eq!(n.word_count, 2);
    }

    #[test]
    fn frontmatter_tags_and_aliases_dedupe_in_order() {
        let n = parse_note("---\ntags: [api, \"#api\", auth, api]\naliases: \"a, b, a\"\n---\nx\n");
        assert_eq!(n.tags, vec!["api", "auth"]);
        assert_eq!(n.aliases, vec!["a", "b"]);
    }

    #[test]
    fn frontmatter_multiline_scalar_and_block_tags() {
        let n = parse_note("---\ntype: BigQuery Table\ndescription: This table contains information\n  wrapped onto a second line.\ntags:\n- one\n- two\n---\nx\n");
        assert!(!n.parse_error);
        assert_eq!(n.tags, vec!["one", "two"]);
        assert!(n.description.unwrap().contains("second line"));
    }

    #[test]
    fn broken_yaml_is_fail_soft() {
        let n = parse_note("---\n: : : nope [\n---\nbody\n");
        assert!(n.has_frontmatter);
        assert!(n.parse_error);
    }

    #[test]
    fn no_frontmatter() {
        let n = parse_note("# Just a heading\n\ntext\n");
        assert!(!n.has_frontmatter);
        assert!(!n.parse_error);
        assert_eq!(n.headings.len(), 1);
    }

    #[test]
    fn wikilink_forms() {
        let n = parse_note("See [[Notes/Target]] and [[Other|the alias]] and [[Third#Heading]] and [[Fourth#^blk42]] plus ![[img.png]].\n");
        let l = &n.links;
        assert_eq!(l.len(), 5);
        assert_eq!(l[0].raw_target, "Notes/Target");
        assert_eq!(l[1].alias.as_deref(), Some("the alias"));
        assert_eq!(l[2].anchor.as_deref(), Some("Heading"));
        assert_eq!(l[3].anchor.as_deref(), Some("^blk42"));
        assert_eq!(l[4].kind, "embed");
    }

    #[test]
    fn markdown_links_local_and_external() {
        let n = parse_note("[customers](/tables/customers.md) then [users](users.md) then [ext](https://example.com) and [enc](my%20note.md) and [anchored](other.md#sec).\n");
        let l = &n.links;
        assert_eq!(l.len(), 4, "external link must be skipped: {l:?}");
        assert_eq!(l[0].raw_target, "/tables/customers.md");
        assert_eq!(l[0].kind, "md");
        assert_eq!(l[0].alias.as_deref(), Some("customers"));
        assert_eq!(l[1].raw_target, "users.md");
        assert_eq!(l[2].raw_target, "my note.md");
        assert_eq!(l[3].anchor.as_deref(), Some("sec"));
    }

    #[test]
    fn code_is_excluded() {
        let n = parse_note("```\n[[NotALink]] #nottag\n```\nInline `[[also not]]` but [[Real]] and #real.\n~~~\n[[fence2]]\n~~~\n");
        assert_eq!(n.links.len(), 1);
        assert_eq!(n.links[0].raw_target, "Real");
        assert_eq!(n.tags, vec!["real"]);
    }

    #[test]
    fn comments_are_excluded() {
        let n = parse_note("%%[[hidden]]%% visible [[Shown]] %% trailing [[gone]]\n");
        assert_eq!(n.links.len(), 1);
        assert_eq!(n.links[0].raw_target, "Shown");
    }

    #[test]
    fn tags_inline_nested_and_not_headings() {
        let n = parse_note(
            "# Heading not tag\nwork on #project/alpha and (#beta) but not#inline nor #123\n",
        );
        assert_eq!(n.tags, vec!["project/alpha", "beta"]);
    }

    #[test]
    fn headings_collected() {
        let n = parse_note("# One\ntext\n## Two\n```\n# not a heading\n```\n### Three\n");
        assert_eq!(
            n.headings
                .iter()
                .map(|h| (h.level, h.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "One"), (2, "Two"), (3, "Three")]
        );
    }

    #[test]
    fn rewrite_preserves_everything_else() {
        let src = "---\ntitle: T\n---\nA [[Old Note|alias]] and [[Old Note#H]] and [txt](old%20note.md#s) here.\n```\n[[Old Note]] untouched\n```\nInline `[[Old Note]]` untouched, ![[Old Note]] embed.\n";
        let out = rewrite_links(src, |kind, raw| {
            if raw.eq_ignore_ascii_case("old note") || raw.eq_ignore_ascii_case("old note.md") {
                Some(if kind == "md" {
                    "new note.md".into()
                } else {
                    "New Note".into()
                })
            } else {
                None
            }
        });
        assert!(out.contains("[[New Note|alias]]"), "{out}");
        assert!(out.contains("[[New Note#H]]"), "{out}");
        assert!(out.contains("[txt](new%20note.md#s)"), "{out}");
        assert!(out.contains("```\n[[Old Note]] untouched\n```"), "{out}");
        assert!(out.contains("`[[Old Note]]` untouched"), "{out}");
        assert!(out.contains("![[New Note]] embed"), "{out}");
        assert!(out.starts_with("---\ntitle: T\n---\n"), "{out}");
    }

    #[test]
    fn rewrite_keeps_titles_angle_brackets_and_long_fences() {
        let src = "[t](old.md \"Title\") and [a](<old.md>) and [h](old.md#sec \"T\")\n````\n```\n[[old]] and [x](old.md)\n```\n````\nafter `` a ` [[old]] `` and ``[[old]]`` then [[old]]\n";
        let out = rewrite_links(src, |kind, raw| {
            let hit = raw == "old" || raw == "old.md";
            hit.then(|| {
                if kind == "md" {
                    "new dir/new.md".into()
                } else {
                    "new".into()
                }
            })
        });
        assert!(
            out.starts_with(
                "[t](new%20dir/new.md \"Title\") and [a](<new dir/new.md>) and [h](new%20dir/new.md#sec \"T\")\n"
            ),
            "{out}"
        );
        // A ``` line inside a ```` fence does not close it.
        assert!(
            out.contains("````\n```\n[[old]] and [x](old.md)\n```\n````\n"),
            "{out}"
        );
        // Multi-backtick code spans (with a lone ` inside) are untouched.
        assert!(
            out.ends_with("after `` a ` [[old]] `` and ``[[old]]`` then [[new]]\n"),
            "{out}"
        );
    }

    #[test]
    fn extractor_matches_rewriter_code_rules() {
        let n = parse_note(
            "````\n```\n[[InFence]]\n```\n````\n`` a ` [[InSpan]] `` [[Real]] and a lone ` [[AlsoReal]]\n",
        );
        let targets: Vec<_> = n.links.iter().map(|l| l.raw_target.as_str()).collect();
        assert_eq!(targets, vec!["Real", "AlsoReal"]);
    }

    #[test]
    fn rewrite_noop_is_bytes_identical() {
        for src in [
            "---\na: 1\n---\nBody [[Keep]] and [x](keep.md) and #tag.\n\nmore\n",
            // CRLF fences + body, a `...` closer, trailing blanks on a fence.
            "---\r\na: 1\r\n---\r\nBody [[Keep]]\r\nmore\r\n",
            "---\na: 1\n...\nBody [[Keep]]\n",
            "---\na: 1\n---  \nBody [[Keep]]\n",
        ] {
            assert_eq!(rewrite_links(src, |_, _| None), src, "{src:?}");
        }
    }

    #[test]
    fn rewrite_keeps_the_frontmatter_fences_verbatim() {
        let src = "---\r\ntitle: A\r\n...\r\nSee [[Old]].\r\n";
        let out = rewrite_links(src, |_, t| (t == "Old").then(|| "New".to_string()));
        assert_eq!(out, "---\r\ntitle: A\r\n...\r\nSee [[New]].\r\n");
    }

    #[test]
    fn unicode_safe() {
        let n = parse_note("עברית [[קישור|כינוי]] וגם #תג-עברי טקסט\n");
        assert_eq!(n.links[0].raw_target, "קישור");
        assert_eq!(n.tags, vec!["תג-עברי"]);
    }

    #[test]
    fn derive_title_frontmatter_wins() {
        let n = parse_note("---\ntitle: Auth API\n---\n# Ignored H1\n");
        assert_eq!(derive_title(&n, "services/auth.md"), "Auth API");
    }

    #[test]
    fn derive_title_h1_fallback_for_reserved_index() {
        let n = parse_note("# koala-smartsoft-go\n\nGroove reverse-integration host.\n");
        assert_eq!(
            derive_title(&n, "koala-smartsoft-go/index.md"),
            "koala-smartsoft-go"
        );
        let nested = parse_note("# Endpoints\n\n* [x](x.md)\n");
        assert_eq!(
            derive_title(&nested, "koala-smartsoft-go/endpoints/index.md"),
            "Endpoints"
        );
    }

    #[test]
    fn derive_title_parent_dir_for_reserved_without_h1() {
        let log = parse_note("## 2026-07-20\n\n* entry\n");
        assert_eq!(
            derive_title(&log, "koala-smartsoft-go/log.md"),
            "koala-smartsoft-go log"
        );
        let idx = parse_note("just text, no headings\n");
        assert_eq!(
            derive_title(&idx, "koala-smartsoft-go/index.md"),
            "koala-smartsoft-go"
        );
    }

    #[test]
    fn derive_title_stem_last_resort() {
        let root = parse_note("no headings\n");
        assert_eq!(derive_title(&root, "index.md"), "index");
        let concept = parse_note("no frontmatter, no h1\n");
        assert_eq!(derive_title(&concept, "services/auth.md"), "auth");
    }

    #[test]
    fn perf_guard_unmatched_delimiters_stay_linear_on_parse_and_rewrite() {
        // Pathological line with 12,000 unmatched `[[`, `[`, and backticks —
        // old O(n^2) scanner rescanned the tail on every opener (~70M ops);
        // LineScanGuard makes both parse_note and rewrite_links strictly O(n).
        let mut line = String::with_capacity(64 * 1024);
        for _ in 0..4_000 {
            line.push_str("[[a [b `c ");
        }
        line.push_str("] tail");
        let t0 = std::time::Instant::now();
        let parsed = parse_note(&line);
        let rewritten = rewrite_links(&line, |_, _| Some("x.md".into()));
        let elapsed = t0.elapsed();
        assert!(parsed.links.is_empty());
        assert_eq!(rewritten, line);
        assert!(
            elapsed < std::time::Duration::from_millis(500),
            "parse_note + rewrite_links took {elapsed:?} (expected O(n) << 500ms)"
        );
    }

    #[test]
    fn derive_title_handles_mixed_case_md_and_reserved_names() {
        let note = parse_note("body only\n");
        assert_eq!(derive_title(&note, "services/INDEX.Md"), "services");
        assert_eq!(derive_title(&note, "services/LOG.mD"), "services log");
        assert_eq!(derive_title(&note, "services/Auth.Md"), "Auth");
    }

    #[test]
    fn okf_sources_and_verified_claims_parse_from_frontmatter() {
        let raw = r#"---
type: Service
title: Orders API
sources:
  - resource: crates/otto-server/src/routes/orders.rs
    section: Response Schema
    claim: Returns total_cents and currency fields
    revision: abc1234
  - crates/otto-server/src/routes/health.rs
verified:
  - by: human:alice
    at: 2026-04-01T10:00:00Z
    scope: Verified Examples
---
## Response Schema
<!-- source: crates/otto-server/src/routes/orders.rs -->
The `GET /api/orders` endpoint returns `total_cents`.

## Verified Examples
```json
{"status": "ok"}
```
"#;
        let parsed = parse_note(raw);
        assert_eq!(parsed.sources.len(), 2);
        assert_eq!(
            parsed.sources[0].resource,
            "crates/otto-server/src/routes/orders.rs"
        );
        assert_eq!(
            parsed.sources[0].section.as_deref(),
            Some("Response Schema")
        );
        assert_eq!(parsed.sources[0].revision.as_deref(), Some("abc1234"));
        assert_eq!(
            parsed.sources[1].resource,
            "crates/otto-server/src/routes/health.rs"
        );
        assert_eq!(parsed.verified.len(), 1);
        assert_eq!(parsed.verified[0].by, "human:alice");
        assert_eq!(
            parsed.verified[0].scope.as_deref(),
            Some("Verified Examples")
        );

        let paras = extract_note_paragraphs(raw);
        assert_eq!(paras.len(), 2);
        assert_eq!(paras[0].heading.as_deref(), Some("Response Schema"));
        assert!(!paras[0].is_example);
        assert!(paras[0]
            .source_refs
            .contains(&"crates/otto-server/src/routes/orders.rs".to_string()));
        assert_eq!(paras[1].heading.as_deref(), Some("Verified Examples"));
        assert!(paras[1].is_example);
    }

    #[test]
    fn otto_uri_parser_and_markdown_link_extraction() {
        let v = parse_otto_uri("otto://vault/7/decisions/adr-012.md#Summary").unwrap();
        assert_eq!(v.kind, OttoUriKind::Vault);
        assert_eq!(v.vault_id, Some(7));
        assert_eq!(v.path.as_deref(), Some("decisions/adr-012.md"));
        assert_eq!(v.fragment.as_deref(), Some("Summary"));

        let v_rel = parse_otto_uri("otto://vault/decisions/adr-012.md").unwrap();
        assert_eq!(v_rel.vault_id, None);
        assert_eq!(v_rel.path.as_deref(), Some("decisions/adr-012.md"));

        let m = parse_otto_uri("otto://memory/mem-42").unwrap();
        assert_eq!(m.kind, OttoUriKind::Memory);
        assert_eq!(m.id, "mem-42");

        let d = parse_otto_uri("otto://design/art_9@approved#hero").unwrap();
        assert_eq!(d.kind, OttoUriKind::Design);
        assert_eq!(d.id, "art_9");
        assert_eq!(d.selector.as_deref(), Some("approved"));
        assert_eq!(d.fragment.as_deref(), Some("hero"));

        for bad in [
            "otto://vault/7/../escape.md",
            "otto://design/art_9@draft",
            "otto://design/art_9@v0",
            "otto://memory/",
            "otto://unknown/123",
            "https://example.com",
        ] {
            assert!(parse_otto_uri(bad).is_none(), "should reject {bad}");
        }

        let note = parse_note(
            "See [ADR](otto://design/art_9@approved#hero) and [Note](otto://vault/7/decisions/adr.md) and [Mem](otto://memory/mem-1) and [Ext](https://example.com).\n",
        );
        assert_eq!(note.links.len(), 3, "otto:// links kept, https skipped");
        assert_eq!(note.links[0].raw_target, "otto://design/art_9@approved");
        assert_eq!(note.links[0].anchor.as_deref(), Some("hero"));
        assert_eq!(note.links[1].raw_target, "otto://vault/7/decisions/adr.md");
        assert_eq!(note.links[2].raw_target, "otto://memory/mem-1");
    }
}
