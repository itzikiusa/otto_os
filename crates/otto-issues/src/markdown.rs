//! The Markdown parser shared by the Jira (ADF, [`crate::md_adf`]) and
//! Confluence (storage XHTML, [`crate::md_storage`]) emitters.
//!
//! A small GFM-flavoured parser (no external crate): [`parse_blocks`] builds
//! the block tree — ATX + setext headings, paragraphs (every line break is a
//! hard break), bullet / ordered / nested lists, `- [ ]` task items,
//! blockquotes, `> [!NOTE]`-style callouts, fenced code with a language,
//! rules and GFM tables (ragged rows padded to the widest row, alignment
//! ignored, `\|` a literal pipe) — and [`inlines`] the spans: `**strong**` /
//! `__strong__`, `*em*` / `_em_`, `~~strike~~`, `` `code` `` (sharing marks
//! only with a link), links, autolinks, bare URLs, `<br>`. Images become
//! links (neither target has an upload path). Pathological input is bounded:
//! closer lookups are memoised and nesting stops at [`DEPTH_MAX`].

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Block {
    Heading(u8, String),
    /// Raw lines; each line break is a `hardBreak`.
    Para(Vec<String>),
    Code(String, String),
    Rule,
    Quote(Vec<Block>),
    /// Callout kind (`NOTE`, `WARNING`, … — see `callout`) + body.
    Panel(&'static str, Vec<Block>),
    List(List),
    /// Rows of raw cell text; row 0 is the header. Already rectangular.
    Table(Vec<Vec<String>>),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct List {
    pub(crate) ordered: bool,
    pub(crate) start: u64,
    pub(crate) items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Item {
    /// `Some(done)` for a `- [ ]` / `- [x]` task item.
    pub(crate) task: Option<bool>,
    pub(crate) blocks: Vec<Block>,
}

/// CRLF → LF, leading tabs → 4 spaces, control characters dropped.
/// Single-pass line splitter avoiding two full-document `.replace()` allocations.
pub(crate) fn normalize(md: &str) -> Vec<String> {
    let bytes = md.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let push_line = |out: &mut Vec<String>, l: &str| {
        let lb = l.as_bytes();
        let lead = lb
            .iter()
            .position(|&b| b != b' ' && b != b'\t')
            .unwrap_or(lb.len());
        let (head, rest) = l.split_at(lead);
        let head_has_tab = head.as_bytes().contains(&b'\t');
        let rest_has_ctrl = rest.chars().any(|c| c.is_control() && c != '\t');
        if !head_has_tab && !rest_has_ctrl {
            out.push(l.to_string());
            return;
        }
        let extra = if head_has_tab {
            head.as_bytes().iter().filter(|&&b| b == b'\t').count() * 3
        } else {
            0
        };
        let mut s = String::with_capacity(l.len() + extra);
        if head_has_tab {
            for b in head.as_bytes() {
                if *b == b'\t' {
                    s.push_str("    ");
                } else {
                    s.push(' ');
                }
            }
        } else {
            s.push_str(head);
        }
        if rest_has_ctrl {
            s.extend(rest.chars().filter(|c| !c.is_control() || *c == '\t'));
        } else {
            s.push_str(rest);
        }
        out.push(s);
    };
    while i < bytes.len() {
        if bytes[i] == b'\r' || bytes[i] == b'\n' {
            push_line(&mut out, &md[start..i]);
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
    push_line(&mut out, &md[start..]);
    out
}

fn indent(line: &str) -> usize {
    let bytes = line.as_bytes();
    let mut n = 0;
    while n < bytes.len() && bytes[n] == b' ' {
        n += 1;
    }
    n
}

fn is_blank(line: &str) -> bool {
    let rest = &line[indent(line)..];
    if rest.is_empty() {
        true
    } else if rest.as_bytes()[0].is_ascii_graphic() {
        false
    } else {
        rest.trim().is_empty()
    }
}

/// `(fence char run, info string)` for an opening code fence.
fn fence_open(line: &str) -> Option<(String, String)> {
    if indent(line) > 3 {
        return None;
    }
    let t = line.trim_start();
    let ch = t.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run = t.chars().take_while(|c| *c == ch).count();
    if run < 3 {
        return None;
    }
    let info = t[run..].trim();
    if ch == '`' && info.contains('`') {
        return None;
    }
    let lang = info.split_whitespace().next().unwrap_or("").to_string();
    Some((t[..run].to_string(), lang))
}

fn heading(line: &str) -> Option<(u8, String)> {
    if indent(line) > 3 {
        return None;
    }
    let t = line.trim();
    let level = t.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &t[level..];
    if !rest.is_empty() && !rest.starts_with(' ') {
        return None;
    }
    // Drop an optional closing `###` sequence.
    let rest = rest.trim();
    let trimmed = rest.trim_end_matches('#');
    let text = if trimmed.is_empty() || trimmed.ends_with(' ') {
        trimmed.trim_end()
    } else {
        rest
    };
    Some((level as u8, text.to_string()))
}

fn is_rule(line: &str) -> bool {
    if indent(line) > 3 {
        return false;
    }
    let t: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    t.len() >= 3 && ['-', '*', '_'].iter().any(|ch| t.chars().all(|c| c == *ch))
}

struct Marker {
    ordered: bool,
    start: u64,
    /// Column where the item's content starts.
    content_col: usize,
}

fn list_marker(line: &str) -> Option<Marker> {
    let ind = indent(line);
    let rest = &line[ind..];
    let (ordered, start, mlen) = if rest.starts_with(['-', '*', '+']) {
        (false, 1, 1)
    } else {
        let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 || digits > 9 {
            return None;
        }
        let delim = rest[digits..].chars().next()?;
        if delim != '.' && delim != ')' {
            return None;
        }
        (true, rest[..digits].parse().unwrap_or(1), digits + 1)
    };
    let after = &rest[mlen..];
    if !after.is_empty() && !after.starts_with(' ') {
        return None;
    }
    let spaces = after.len() - after.trim_start_matches(' ').len();
    let pad = if after.trim().is_empty() || spaces > 4 {
        1
    } else {
        spaces
    };
    Some(Marker {
        ordered,
        start,
        content_col: ind + mlen + pad,
    })
}

/// Split a table row into raw cells; `\|` is a literal pipe (GFM), every
/// other escape is left for the inline parser.
fn split_cells(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = if let Some(stripped) = t.strip_suffix('|') {
        let trailing_slashes = stripped.bytes().rev().take_while(|&b| b == b'\\').count();
        if trailing_slashes.is_multiple_of(2) {
            stripped
        } else {
            t
        }
    } else {
        t
    };
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'\\') {
            cur.push('\\');
            cur.push('\\');
            chars.next();
        } else if c == '\\' && chars.peek() == Some(&'|') {
            cur.push('|');
            chars.next();
        } else if c == '|' {
            cells.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

fn is_table_delim(line: &str) -> bool {
    if !line.contains('|') || !line.contains('-') {
        return false;
    }
    split_cells(line).iter().all(|c| {
        let c = c.trim();
        let inner = c.strip_prefix(':').unwrap_or(c);
        let inner = inner.strip_suffix(':').unwrap_or(inner);
        !inner.is_empty() && inner.chars().all(|ch| ch == '-')
    })
}

fn table_start(lines: &[String], i: usize) -> bool {
    lines[i].contains('|') && lines.get(i + 1).is_some_and(|l| is_table_delim(l))
}

fn starts_block(lines: &[String], i: usize) -> bool {
    let l = &lines[i];
    fence_open(l).is_some()
        || heading(l).is_some()
        || is_rule(l)
        || (indent(l) <= 3 && l.trim_start().starts_with('>'))
        || list_marker(l).is_some()
        || table_start(lines, i)
}

/// A GitHub alert marker (`[!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]`,
/// `[!CAUTION]`, plus `INFO` / `SUCCESS` / `DANGER` / `ERROR`) → its canonical
/// upper-case kind and the rest of the line. Each emitter maps the kind to its
/// own panel (ADF `panelType`, Confluence macro name).
fn callout(first: &str) -> Option<(&'static str, String)> {
    let t = first.trim();
    let rest = t.strip_prefix("[!")?;
    let (kind_raw, after) = rest.split_once(']')?;
    let kind = if kind_raw.eq_ignore_ascii_case("NOTE") {
        "NOTE"
    } else if kind_raw.eq_ignore_ascii_case("INFO") {
        "INFO"
    } else if kind_raw.eq_ignore_ascii_case("IMPORTANT") {
        "IMPORTANT"
    } else if kind_raw.eq_ignore_ascii_case("TIP") {
        "TIP"
    } else if kind_raw.eq_ignore_ascii_case("SUCCESS") {
        "SUCCESS"
    } else if kind_raw.eq_ignore_ascii_case("WARNING") {
        "WARNING"
    } else if kind_raw.eq_ignore_ascii_case("CAUTION") {
        "CAUTION"
    } else if kind_raw.eq_ignore_ascii_case("DANGER") {
        "DANGER"
    } else if kind_raw.eq_ignore_ascii_case("ERROR") {
        "ERROR"
    } else {
        return None;
    };
    Some((kind, after.trim().to_string()))
}

/// Container / span nesting followed before the rest is kept as plain text —
/// a `>>>>…` or `*a *b …` thousands deep must not overflow the stack.
const DEPTH_MAX: usize = 32;

pub(crate) fn parse_blocks(lines: &[String], depth: usize) -> Vec<Block> {
    if depth > DEPTH_MAX {
        let text: Vec<String> = lines
            .iter()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        return if text.is_empty() {
            Vec::new()
        } else {
            vec![Block::Para(text)]
        };
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = &lines[i];
        if is_blank(line) {
            i += 1;
            continue;
        }
        if let Some((fence, lang)) = fence_open(line) {
            let strip = indent(line);
            let ch = fence.chars().next().unwrap_or('`');
            let mut body = Vec::new();
            i += 1;
            while i < lines.len() {
                let t = lines[i].trim_start();
                let run = t.chars().take_while(|c| *c == ch).count();
                if run >= fence.len() && t[run..].trim().is_empty() {
                    i += 1;
                    break;
                }
                let l = &lines[i];
                let cut = indent(l).min(strip);
                body.push(l[cut..].to_string());
                i += 1;
            }
            out.push(Block::Code(lang, body.join("\n")));
            continue;
        }
        if let Some((level, text)) = heading(line) {
            out.push(Block::Heading(level, text));
            i += 1;
            continue;
        }
        if is_rule(line) {
            out.push(Block::Rule);
            i += 1;
            continue;
        }
        if table_start(lines, i) {
            let mut rows = vec![split_cells(line)];
            i += 2;
            while i < lines.len() && !is_blank(&lines[i]) && lines[i].contains('|') {
                rows.push(split_cells(&lines[i]));
                i += 1;
            }
            let width = rows.iter().map(Vec::len).max().unwrap_or(1);
            for r in &mut rows {
                r.resize(width, String::new());
            }
            out.push(Block::Table(rows));
            continue;
        }
        if indent(line) <= 3 && line.trim_start().starts_with('>') {
            let mut inner = Vec::new();
            while i < lines.len() && lines[i].trim_start().starts_with('>') {
                let t = lines[i].trim_start()[1..].to_string();
                inner.push(t.strip_prefix(' ').map(str::to_string).unwrap_or(t));
                i += 1;
            }
            match inner.first().and_then(|f| callout(f)) {
                Some((panel, rest)) => {
                    let mut body = vec![rest];
                    body.extend_from_slice(&inner[1..]);
                    out.push(Block::Panel(panel, parse_blocks(&body, depth + 1)));
                }
                None => out.push(Block::Quote(parse_blocks(&inner, depth + 1))),
            }
            continue;
        }
        if list_marker(line).is_some() {
            let (list, next) = parse_list(lines, i, depth);
            out.push(Block::List(list));
            i = next;
            continue;
        }
        // Paragraph (or a setext heading).
        let mut para = vec![line.trim().to_string()];
        i += 1;
        while i < lines.len() && !is_blank(&lines[i]) {
            let t = lines[i].trim();
            if !t.is_empty() && t.chars().all(|c| c == '=') {
                out.push(Block::Heading(1, para.join(" ")));
                para.clear();
                i += 1;
                break;
            }
            if t.len() >= 2 && t.chars().all(|c| c == '-') {
                out.push(Block::Heading(2, para.join(" ")));
                para.clear();
                i += 1;
                break;
            }
            if starts_block(lines, i) {
                break;
            }
            para.push(t.to_string());
            i += 1;
        }
        if !para.is_empty() {
            out.push(Block::Para(para));
        }
    }
    out
}

/// Parse a list starting at `lines[start]`; returns it and the next line index.
fn parse_list(lines: &[String], start: usize, depth: usize) -> (List, usize) {
    let Some(first) = lines.get(start).and_then(|l| list_marker(l)) else {
        return (
            List {
                ordered: false,
                start: 1,
                items: Vec::new(),
            },
            start,
        );
    };
    let base = indent(&lines[start]);
    let mut list = List {
        ordered: first.ordered,
        start: first.start,
        items: Vec::new(),
    };
    let mut i = start;
    while let Some(m) = lines.get(i).and_then(|l| list_marker(l)) {
        let ind = indent(&lines[i]);
        if m.ordered != list.ordered || ind > base + 1 || ind + 1 < base {
            break;
        }
        let head = lines[i].get(m.content_col..).unwrap_or("").to_string();
        let mut body = vec![head];
        let mut j = i + 1;
        while j < lines.len() {
            let l = &lines[j];
            if is_blank(l) {
                let next = (j..lines.len()).find(|&k| !is_blank(&lines[k]));
                match next {
                    Some(k) if indent(&lines[k]) > base => {
                        body.extend((j..k).map(|_| String::new()));
                        j = k;
                        continue;
                    }
                    _ => break,
                }
            }
            let ind_j = indent(l);
            if ind_j > base {
                let cut = ind_j.min(m.content_col);
                let tail = l.get(cut..).unwrap_or_else(|| l.trim_start());
                body.push(tail.to_string());
            } else if !starts_block(lines, j) && body.last().is_some_and(|b| !b.trim().is_empty()) {
                // Lazy paragraph continuation.
                body.push(l.trim().to_string());
            } else {
                break;
            }
            j += 1;
        }
        let task = task_marker(&body[0]);
        if let Some((_, rest)) = &task {
            body[0] = rest.clone();
        }
        list.items.push(Item {
            task: task.map(|(done, _)| done),
            blocks: parse_blocks(&body, depth + 1),
        });
        // Blank lines between sibling items keep the list going.
        let mut k = j;
        while k < lines.len() && is_blank(&lines[k]) {
            k += 1;
        }
        if k < lines.len() && indent(&lines[k]) <= base + 1 && list_marker(&lines[k]).is_some() {
            i = k;
            continue;
        }
        i = j;
        break;
    }
    (list, i.max(start + 1))
}

fn task_marker(head: &str) -> Option<(bool, String)> {
    let t = head.trim_start();
    for (p, done) in [("[ ]", false), ("[x]", true), ("[X]", true)] {
        if let Some(rest) = t.strip_prefix(p) {
            if rest.is_empty() || rest.starts_with(' ') {
                return Some((done, rest.trim_start().to_string()));
            }
        }
    }
    None
}

// ───────────────────────────── inline parsing ────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Mark {
    Strong,
    Em,
    Strike,
    Code,
    Link(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Inl {
    Text(String, Vec<Mark>),
    Break,
}

pub(crate) fn with(marks: &[Mark], add: &[Mark]) -> Vec<Mark> {
    let mut m = marks.to_vec();
    for a in add {
        // One link per span: an inner link replaces an outer one.
        if matches!(a, Mark::Link(_)) {
            m.retain(|x| !matches!(x, Mark::Link(_)));
        }
        if !m.contains(a) {
            m.push(a.clone());
        }
    }
    m.sort();
    m
}

fn has_link(marks: &[Mark]) -> bool {
    marks.iter().any(|m| matches!(m, Mark::Link(_)))
}

/// Inline Markdown → spans.
pub(crate) fn inlines(s: &str) -> Vec<Inl> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    parse_inline(&chars, &[], &mut out, 0);
    out
}

/// End of the backtick code span opening at `i` (index of its closing run),
/// with the run length, or None when it never closes.
fn code_span(c: &[char], i: usize) -> Option<(usize, usize)> {
    let run = c[i..].iter().take_while(|&&x| x == '`').count();
    let mut j = i + run;
    while j < c.len() {
        if c[j] == '`' {
            let r = c[j..].iter().take_while(|&&x| x == '`').count();
            if r == run {
                return Some((j, run));
            }
            j += r;
        } else {
            j += 1;
        }
    }
    None
}

/// Index of the `close` char matching the `open` at `i`, skipping escapes and
/// code spans and honouring nesting, plus whether any `close` was seen.
fn matching_scan(c: &[char], i: usize, open: char, close: char) -> (Option<usize>, bool) {
    let mut depth = 0usize;
    let mut saw_close = false;
    let mut j = i;
    while j < c.len() {
        match c[j] {
            '\\' => j += 1,
            '`' => {
                if let Some((end, run)) = code_span(c, j) {
                    j = end + run - 1;
                }
            }
            x if x == open => depth += 1,
            x if x == close => {
                saw_close = true;
                depth -= 1;
                if depth == 0 {
                    return (Some(j), true);
                }
            }
            _ => {}
        }
        j += 1;
    }
    (None, saw_close)
}

/// Start of the delimiter run that closes a `size`-long `ch` opener whose
/// content starts at `from`. A closing run longer than `size` closes with its
/// first `size` chars (the rest close an outer span, as in
/// `**bold *and it***`); a nested opener's whole span is skipped so its
/// closer is not mistaken for ours.
///
/// `memo` caches each `(from, size, ch)` answer and nesting stops at
/// [`NEST_MAX`]: without them a run of unmatched openers (`*a *b *c …`)
/// re-scanned every suffix and took exponential time.
fn closer(
    c: &[char],
    from: usize,
    ch: char,
    size: usize,
    memo: &mut Memo,
    depth: usize,
) -> Option<usize> {
    if (1..=size).any(|s| memo.flat_dead.get(&(ch, s)).is_some_and(|&d| from >= d)) {
        return None;
    }
    if let Some(hit) = memo.entries.get(&(from, size, ch)) {
        return *hit;
    }
    let found = closer_scan(c, from, ch, size, memo, depth);
    if depth >= NEST_MAX && found.is_none() {
        memo.flat_dead
            .entry((ch, size))
            .and_modify(|d| *d = (*d).min(from))
            .or_insert(from);
    }
    memo.entries.insert((from, size, ch), found);
    found
}

/// Closer lookups already answered, keyed by `(from, size, delimiter)`, plus
/// the earliest `from` where a flat scan proved no closer exists in `c[from..]`.
#[derive(Default)]
struct Memo {
    entries: std::collections::HashMap<(usize, usize, char), Option<usize>>,
    flat_dead: std::collections::HashMap<(char, usize), usize>,
    no_bracket_close_from: Option<usize>,
}

/// How deep nested emphasis spans are followed while looking for a closer.
const NEST_MAX: usize = 8;

fn closer_scan(
    c: &[char],
    from: usize,
    ch: char,
    size: usize,
    memo: &mut Memo,
    depth: usize,
) -> Option<usize> {
    let mut j = from;
    while j < c.len() {
        match c[j] {
            '\\' => j += 2,
            '`' => match code_span(c, j) {
                Some((end, run)) => j = end + run,
                None => j += 1,
            },
            x if x == ch => {
                let r = c[j..].iter().take_while(|&&y| y == ch).count();
                let next = c.get(j + r);
                let closes = j > from
                    && !c[j - 1].is_whitespace()
                    && (ch != '_' || next.is_none_or(|n| !n.is_alphanumeric()));
                if closes && r >= size {
                    return Some(j);
                }
                if depth < NEST_MAX && next.is_some_and(|n| !n.is_whitespace()) {
                    if let Some(e) = closer(c, j + r, ch, r, memo, depth + 1) {
                        j = e + r;
                        continue;
                    }
                }
                j += r;
            }
            _ => j += 1,
        }
    }
    None
}

/// Explicit URL scheme allowlist for Markdown / Confluence / Jira links:
/// allows `http:`, `https:`, `mailto:`, `tel:`, or relative / `#fragment`
/// references without a scheme. Blocks `javascript:`, `data:`, `vbscript:`,
/// control characters (which browsers strip inside schemes), and other
/// non-allowlisted schemes.
pub(crate) fn is_safe_link_href(href: &str) -> bool {
    if href.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return false;
    }
    let s = href.trim();
    if s.is_empty() {
        return false;
    }
    if s.starts_with('#') || s.starts_with('/') || s.starts_with('?') {
        return true;
    }
    let Some(colon) = s.find(':') else {
        return true;
    };
    // A `/` or `?` or `#` before `:` means there is no scheme (relative URL).
    if s[..colon].contains(['/', '?', '#']) {
        return true;
    }
    let scheme = &s[..colon];
    scheme.eq_ignore_ascii_case("http")
        || scheme.eq_ignore_ascii_case("https")
        || scheme.eq_ignore_ascii_case("mailto")
        || scheme.eq_ignore_ascii_case("tel")
}

/// `[text](dest "title")` starting at `i` (the `[`): (text, dest, end index).
fn link_at(c: &[char], i: usize, memo: &mut Memo) -> Option<(Vec<char>, String, usize)> {
    if memo.no_bracket_close_from.is_some_and(|d| i >= d) {
        return None;
    }
    let (close, saw_close) = matching_scan(c, i, '[', ']');
    let Some(close) = close else {
        if !saw_close {
            memo.no_bracket_close_from = Some(memo.no_bracket_close_from.map_or(i, |d| d.min(i)));
        }
        return None;
    };
    if c.get(close + 1) != Some(&'(') {
        return None;
    }
    let (end, _) = matching_scan(c, close + 1, '(', ')');
    let end = end?;
    let raw: String = c[close + 2..end].iter().collect();
    let raw = raw.trim();
    let dest = match raw.find([' ', '\t']) {
        Some(p) => &raw[..p],
        None => raw,
    };
    let dest = dest.trim_start_matches('<').trim_end_matches('>');
    Some((c[i + 1..close].to_vec(), dest.to_string(), end))
}

fn bare_url_len(c: &[char], i: usize) -> Option<usize> {
    const HTTP: [char; 7] = ['h', 't', 't', 'p', ':', '/', '/'];
    const HTTPS: [char; 8] = ['h', 't', 't', 'p', 's', ':', '/', '/'];
    let tail = &c[i..];
    if !(tail.starts_with(&HTTP) || tail.starts_with(&HTTPS)) {
        return None;
    }
    if i > 0 && (c[i - 1].is_alphanumeric() || c[i - 1] == '/') {
        return None;
    }
    let mut n = c[i..]
        .iter()
        .take_while(|x| !x.is_whitespace() && **x != '<')
        .count();
    // Trailing punctuation belongs to the sentence; a `)` only when unbalanced.
    while n > 0 {
        let last = c[i + n - 1];
        let url = &c[i..i + n];
        let unbalanced = last == ')'
            && url.iter().filter(|&&x| x == ')').count()
                > url.iter().filter(|&&x| x == '(').count();
        if ".,;:!?\"'".contains(last) || unbalanced {
            n -= 1;
        } else {
            break;
        }
    }
    (n > "https://".len() - 1).then_some(n)
}

fn parse_inline(c: &[char], marks: &[Mark], out: &mut Vec<Inl>, depth: usize) {
    if depth > DEPTH_MAX {
        out.push(Inl::Text(c.iter().collect(), marks.to_vec()));
        return;
    }
    let mut memo = Memo::default();
    let mut buf = String::new();
    let flush = |buf: &mut String, out: &mut Vec<Inl>| {
        if !buf.is_empty() {
            out.push(Inl::Text(std::mem::take(buf), marks.to_vec()));
        }
    };
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        // Escapes.
        if ch == '\\' && c.get(i + 1).is_some_and(|n| n.is_ascii_punctuation()) {
            buf.push(c[i + 1]);
            i += 2;
            continue;
        }
        // Code span: only a link may share its marks (ADF rule).
        if ch == '`' {
            if let Some((end, run)) = code_span(c, i) {
                let raw = &c[i + run..end];
                let strip_pad = raw.len() > 2
                    && matches!(raw.first(), Some(' ' | '\n'))
                    && matches!(raw.last(), Some(' ' | '\n'))
                    && raw.iter().any(|&x| x != ' ' && x != '\n');
                let span = if strip_pad {
                    &raw[1..raw.len() - 1]
                } else {
                    raw
                };
                let mut code = String::with_capacity(span.len());
                for &ch in span {
                    code.push(if ch == '\n' { ' ' } else { ch });
                }
                flush(&mut buf, out);
                let mut m: Vec<Mark> = marks
                    .iter()
                    .filter(|x| matches!(x, Mark::Link(_)))
                    .cloned()
                    .collect();
                m.insert(0, Mark::Code);
                out.push(Inl::Text(code, m));
                i = end + run;
                continue;
            }
            let run = c[i..].iter().take_while(|&&x| x == '`').count();
            buf.extend(&c[i..i + run]);
            i += run;
            continue;
        }
        // `<br>` and `<https://autolink>`.
        if ch == '<' {
            if let Some(end) = c[i..].iter().position(|&x| x == '>') {
                let tag: String = c[i + 1..i + end].iter().collect();
                if tag
                    .trim()
                    .trim_end_matches('/')
                    .trim()
                    .eq_ignore_ascii_case("br")
                {
                    flush(&mut buf, out);
                    out.push(Inl::Break);
                    i += end + 1;
                    continue;
                }
                let tag_bytes = tag.as_bytes();
                let is_url = [b"http://" as &[u8], b"https://", b"mailto:", b"tel:"]
                    .iter()
                    .any(|p| {
                        tag_bytes
                            .get(..p.len())
                            .is_some_and(|head| head.eq_ignore_ascii_case(p))
                    });
                if is_url && !tag.contains(char::is_whitespace) && is_safe_link_href(&tag) {
                    flush(&mut buf, out);
                    out.push(Inl::Text(tag.clone(), with(marks, &[Mark::Link(tag)])));
                    i += end + 1;
                    continue;
                }
            }
        }
        // Links and images (an image has no upload path: it becomes a link).
        if ch == '[' || (ch == '!' && c.get(i + 1) == Some(&'[')) {
            let at = if ch == '!' { i + 1 } else { i };
            if let Some((text, dest, end)) = link_at(c, at, &mut memo) {
                flush(&mut buf, out);
                let safe = is_safe_link_href(&dest);
                let text = if text.is_empty() {
                    if safe {
                        dest.chars().collect()
                    } else {
                        Vec::new()
                    }
                } else {
                    text
                };
                if !safe {
                    parse_inline(&text, marks, out, depth + 1);
                } else {
                    parse_inline(&text, &with(marks, &[Mark::Link(dest)]), out, depth + 1);
                }
                i = end + 1;
                continue;
            }
        }
        // Emphasis / strong / strike.
        if ch == '*' || ch == '_' || ch == '~' {
            let run = c[i..].iter().take_while(|&&x| x == ch).count();
            let opens = c.get(i + run).is_some_and(|n| !n.is_whitespace())
                && (ch != '_' || i == 0 || !c[i - 1].is_alphanumeric());
            let sizes: &[usize] = match (ch, run) {
                ('~', 2) => &[2],
                ('~', _) => &[],
                (_, 1) => &[1],
                (_, 2) => &[2, 1],
                _ => &[3, 2, 1],
            };
            if opens {
                let found = sizes
                    .iter()
                    .find_map(|&s| closer(c, i + run, ch, s, &mut memo, 0).map(|end| (s, end)));
                if let Some((s, end)) = found {
                    // Opener chars beyond the matched size stay literal.
                    buf.extend(&c[i..i + run - s]);
                    flush(&mut buf, out);
                    let add: &[Mark] = match (ch, s) {
                        ('~', _) => &[Mark::Strike],
                        (_, 1) => &[Mark::Em],
                        (_, 2) => &[Mark::Strong],
                        _ => &[Mark::Strong, Mark::Em],
                    };
                    parse_inline(&c[i + run..end], &with(marks, add), out, depth + 1);
                    i = end + s;
                    continue;
                }
            }
            buf.extend(&c[i..i + run]);
            i += run;
            continue;
        }
        if !has_link(marks) {
            if let Some(n) = bare_url_len(c, i) {
                flush(&mut buf, out);
                let url: String = c[i..i + n].iter().collect();
                out.push(Inl::Text(url.clone(), with(marks, &[Mark::Link(url)])));
                i += n;
                continue;
            }
        }
        buf.push(ch);
        i += 1;
    }
    flush(&mut buf, out);
}

/// A paragraph's lines → spans joined by `hardBreak`s (a trailing `\` or two
/// trailing spaces is just a marker for the same break).
pub(crate) fn para_spans(lines: &[String]) -> Vec<Inl> {
    let mut spans = Vec::new();
    for (n, l) in lines.iter().enumerate() {
        if n > 0 {
            spans.push(Inl::Break);
        }
        let l = l.trim_end();
        let l = l.strip_suffix('\\').unwrap_or(l);
        spans.extend(inlines(l.trim_start()));
    }
    spans
}

#[cfg(test)]
mod link_scheme_tests {
    use super::*;

    #[test]
    fn link_href_allowlist_blocks_dangerous_schemes_and_allows_safe_ones() {
        for safe in [
            "https://example.com/a?b=1#c",
            "HTTP://EXAMPLE.COM/path",
            "mailto:alice@example.com",
            "tel:+15551234567",
            "#section-1",
            "/docs/guide",
            "/docs/colon:page",
            "./local.md",
            "../parent/file.md",
            "relative/path:colon",
            "?query=a:b",
        ] {
            assert!(is_safe_link_href(safe), "expected safe: {safe}");
        }

        for blocked in [
            "",
            "   ",
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "  javascript:alert(1)",
            "java\tscript:alert(1)",
            "java\nscript:alert(1)",
            "javascript://%0aalert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "file:///etc/passwd",
        ] {
            assert!(!is_safe_link_href(blocked), "expected blocked: {blocked}");
        }
    }

    #[test]
    fn markdown_parser_strips_disallowed_link_schemes() {
        for md in [
            "[click](javascript:alert(1))",
            "[click](DATA:text/html;base64,PHNjcmlwdD4=)",
            "[click](vbscript:msgbox(1))",
            "![img](javascript:alert(1))",
        ] {
            let spans = inlines(md);
            assert!(
                spans
                    .iter()
                    .all(|s| !matches!(s, Inl::Text(_, m) if m.iter().any(|mk| matches!(mk, Mark::Link(_))))),
                "unexpected link mark for {md}: {spans:?}"
            );
        }

        let safe =
            inlines("[ok](https://example.com) [mail](mailto:a@b.c) [call](tel:123) [frag](#top)");
        let links: Vec<&str> = safe
            .iter()
            .filter_map(|s| match s {
                Inl::Text(_, m) => m.iter().find_map(|mk| match mk {
                    Mark::Link(h) => Some(h.as_str()),
                    _ => None,
                }),
                _ => None,
            })
            .collect();
        assert_eq!(
            links,
            vec!["https://example.com", "mailto:a@b.c", "tel:123", "#top"]
        );
    }

    #[test]
    fn code_span_of_only_spaces_preserves_length_per_commonmark() {
        let spans = inlines("`   ` and ` a `");
        assert_eq!(
            spans,
            vec![
                Inl::Text("   ".into(), vec![Mark::Code]),
                Inl::Text(" and ".into(), vec![]),
                Inl::Text("a".into(), vec![Mark::Code]),
            ]
        );
    }

    #[test]
    fn split_cells_handles_escaped_backslashes_before_pipes() {
        assert_eq!(split_cells(r"| a | b\\|"), vec!["a", r"b\\"]);
        assert_eq!(split_cells(r"| a | b\\| c |"), vec!["a", r"b\\", "c"]);
        assert_eq!(split_cells(r"| a | b\|c |"), vec!["a", "b|c"]);
        assert_eq!(split_cells(r"| a | b\\\|c |"), vec!["a", r"b\\|c"]);
    }

    #[test]
    fn perf_guard_single_pass_normalize_parity() {
        let src = "line1\r\n\tindented\rline3\x07clean\n\t\ttab2\tok";
        assert_eq!(
            normalize(src),
            vec!["line1", "    indented", "line3clean", "        tab2\tok"]
        );
        let big = "Plain markdown paragraph line with no CR or tabs.\n".repeat(4_000);
        let start = std::time::Instant::now();
        let lines = normalize(&big);
        assert_eq!(lines.len(), 4_001);
        assert!(
            start.elapsed() < std::time::Duration::from_millis(150),
            "single-pass normalize took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn parse_list_handles_out_of_bounds_and_multibyte_continuations_safely() {
        let lines = vec!["plain text".to_string()];
        let (empty, next) = parse_list(&lines, 99, 0);
        assert!(empty.items.is_empty());
        assert_eq!(next, 99);
        let (not_list, next2) = parse_list(&lines, 0, 0);
        assert!(not_list.items.is_empty());
        assert_eq!(next2, 0);

        let md = "- item\n  🚀 multibyte continuation\n- second";
        let blocks = parse_blocks(&normalize(md), 0);
        assert_eq!(blocks.len(), 1);
    }
}
