//! Brace/paren-aware statement scanner and lexical helpers for the Zig static verifier.

/// Control-flow, error-handling, comptime, and async keywords that always mark a Zig function
/// `incomplete = true` so Stage-2 never refutes findings in non-straight-line code.
const NON_STRAIGHT_LINE_KEYWORDS: &[&str] = &[
    "if",
    "else",
    "while",
    "for",
    "switch",
    "defer",
    "errdefer",
    "catch",
    "orelse",
    "try",
    "comptime",
    "inline",
    "async",
    "suspend",
    "resume",
    "nosuspend",
];

pub(super) const ZIG_KEYWORDS: &[&str] = &[
    "try",
    "catch",
    "orelse",
    "and",
    "or",
    "if",
    "else",
    "while",
    "for",
    "switch",
    "return",
    "break",
    "continue",
    "true",
    "false",
    "null",
    "const",
    "var",
    "comptime",
    "inline",
    "error",
    "unreachable",
    "defer",
    "errdefer",
    "fn",
    "pub",
    "struct",
    "enum",
    "union",
    "opaque",
    "anytype",
    "type",
    "void",
    "bool",
    "noreturn",
    "anyerror",
    "anyopaque",
    "usize",
    "isize",
    "callconv",
    "align",
    "allowzero",
    "volatile",
    "noalias",
    "nosuspend",
    "async",
    "await",
    "suspend",
    "resume",
    "export",
    "extern",
    "packed",
    "threadlocal",
    "linksection",
    "test",
    "comptime_int",
    "comptime_float",
    "c_int",
    "c_uint",
    "c_long",
    "c_char",
    "f16",
    "f32",
    "f64",
    "f80",
    "f128",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StmtKind {
    Simple,
    Open,
    Close,
}

#[derive(Debug, Clone)]
pub(super) struct Stmt {
    /// Statement text with comments removed and newlines preserved.
    pub(super) text: String,
    pub(super) start: u64,
    pub(super) kind: StmtKind,
}

struct Scanner {
    out: Vec<Stmt>,
    buf: String,
    start: u64,
    line: u64,
    depth: i32,
}

impl Scanner {
    fn note_start(&mut self, ch: char) {
        if self.buf.trim().is_empty() && !ch.is_whitespace() {
            self.start = self.line;
        }
    }

    fn emit(&mut self, kind: StmtKind) {
        let text = std::mem::take(&mut self.buf);
        if kind == StmtKind::Simple && text.trim().is_empty() {
            return;
        }
        let start = if text.trim().is_empty() {
            self.line
        } else {
            self.start
        };
        self.out.push(Stmt { text, start, kind });
    }
}

/// True when a `{` directly following `prev` (no whitespace skipping) opens a struct/array
/// literal rather than a block (`zig fmt` writes `Foo{`, `.{`, `[_]u8{` but `) {`, `else {`).
fn brace_is_literal(prev: Option<char>) -> bool {
    matches!(prev, Some(c) if c == '.' || c == ']' || c == '_' || c.is_ascii_alphanumeric())
}

/// Splits Zig source into simple statements and block open/close markers. Returns `false` as
/// the second element when brackets are unbalanced (analysis is then marked incomplete).
pub(super) fn split_statements(source: &str) -> (Vec<Stmt>, bool) {
    let mut sc = Scanner {
        out: Vec::new(),
        buf: String::new(),
        start: 1,
        line: 1,
        depth: 0,
    };
    let chars: Vec<char> = source.chars().collect();
    let mut i = 0;
    let mut balanced = true;
    while i < chars.len() {
        let ch = chars[i];
        let next = chars.get(i + 1).copied();
        match ch {
            '\n' => {
                sc.line += 1;
                sc.buf.push('\n');
            }
            '/' if next == Some('/') => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '\\' if next == Some('\\') => {
                sc.note_start(ch);
                sc.buf.push_str("\"ML\"");
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '"' | '\'' => {
                sc.note_start(ch);
                sc.buf.push(ch);
                i += 1;
                while i < chars.len() && chars[i] != ch && chars[i] != '\n' {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        sc.buf.push(chars[i]);
                        i += 1;
                    }
                    sc.buf.push(chars[i]);
                    i += 1;
                }
                if i < chars.len() && chars[i] == ch {
                    sc.buf.push(ch);
                } else {
                    continue;
                }
            }
            '(' | '[' => {
                sc.note_start(ch);
                sc.depth += 1;
                sc.buf.push(ch);
            }
            ')' | ']' => {
                sc.depth -= 1;
                sc.buf.push(ch);
            }
            '{' => {
                sc.note_start(ch);
                let prev = if i > 0 { Some(chars[i - 1]) } else { None };
                if sc.depth > 0 || brace_is_literal(prev) {
                    sc.depth += 1;
                    sc.buf.push(ch);
                } else {
                    sc.emit(StmtKind::Open);
                }
            }
            '}' => {
                if sc.depth > 0 {
                    sc.depth -= 1;
                    sc.buf.push(ch);
                } else {
                    sc.emit(StmtKind::Simple);
                    sc.emit(StmtKind::Close);
                }
            }
            ';' | ',' if sc.depth == 0 => sc.emit(StmtKind::Simple),
            _ => {
                sc.note_start(ch);
                sc.buf.push(ch);
            }
        }
        if sc.depth < 0 {
            balanced = false;
            sc.depth = 0;
        }
        i += 1;
    }
    if sc.depth != 0 {
        balanced = false;
    }
    sc.emit(StmtKind::Simple);
    let opens = sc.out.iter().filter(|s| s.kind == StmtKind::Open).count();
    let closes = sc.out.iter().filter(|s| s.kind == StmtKind::Close).count();
    (sc.out, balanced && opens == closes)
}

pub(super) fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Copy of `s` with string/char literal contents blanked (quotes kept), so token searches never
/// match inside literals while byte offsets stay aligned.
pub(super) fn mask_literals(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in s.chars() {
        match quote {
            Some(q) => {
                if escaped {
                    escaped = false;
                    out.push(if ch.is_ascii() { ' ' } else { ch });
                } else if ch == '\\' {
                    escaped = true;
                    out.push(' ');
                } else if ch == q {
                    quote = None;
                    out.push(ch);
                } else {
                    out.push(if ch.is_ascii() { ' ' } else { ch });
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                }
                out.push(ch);
            }
        }
    }
    out
}

/// Byte offsets of `needle` in `hay` with identifier boundaries on both sides (and no `.`
/// immediately before, so `x.req.body` never matches receiver `req`).
pub(super) fn find_token(hay: &str, needle: &str) -> Vec<usize> {
    let mut hits = Vec::new();
    let bytes = hay.as_bytes();
    let mut from = 0;
    while let Some(pos) = hay[from..].find(needle) {
        let at = from + pos;
        let before_ok = at == 0 || {
            let b = bytes[at - 1] as char;
            !is_ident_char(b) && b != '.' && b != '@'
        };
        let end = at + needle.len();
        let after_ok = end >= bytes.len() || !is_ident_char(bytes[end] as char);
        if before_ok && after_ok {
            hits.push(at);
        }
        from = at + needle.len().max(1);
    }
    hits
}

/// Splits a comma-separated argument list at top level (outside brackets/literals).
pub(super) fn split_args(s: &str) -> Vec<String> {
    let masked = mask_literals(s);
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut last = 0;
    for (i, b) in masked.bytes().enumerate() {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b',' if depth == 0 => {
                out.push(s[last..i].trim().to_string());
                last = i + 1;
            }
            _ => {}
        }
    }
    let tail = s[last..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

/// Index of the bracket matching the opener at `open` in `masked`.
pub(super) fn matching_close(masked: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (i, b) in masked.bytes().enumerate().skip(open) {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// A call site found in a statement: callee chain text, raw argument texts, byte offset.
pub(super) struct CallSite {
    pub(super) callee: String,
    pub(super) args: Vec<String>,
    pub(super) offset: usize,
}

/// Every call (`a.b.c(...)`, `std.fs.cwd().openFile(...)`) in `text`, innermost included.
pub(super) fn call_sites(text: &str) -> Vec<CallSite> {
    let masked = mask_literals(text);
    let bytes = masked.as_bytes();
    let mut out = Vec::new();
    for (i, &b) in bytes.iter().enumerate() {
        if b != b'(' || i == 0 || !is_ident_char(bytes[i - 1] as char) {
            continue;
        }
        let mut s = i;
        while s > 0 {
            let c = bytes[s - 1] as char;
            if is_ident_char(c) || c == '.' || c == '@' {
                s -= 1;
            } else if c == ')' || c == ']' {
                let mut depth = 0i32;
                let mut j = s;
                while j > 0 {
                    let cj = bytes[j - 1];
                    if cj == b')' || cj == b']' {
                        depth += 1;
                    } else if cj == b'(' || cj == b'[' {
                        depth -= 1;
                        if depth == 0 {
                            j -= 1;
                            break;
                        }
                    }
                    j -= 1;
                }
                if j == 0 || !is_ident_char(bytes[j - 1] as char) {
                    break;
                }
                s = j;
            } else {
                break;
            }
        }
        let Some(close) = matching_close(&masked, i) else {
            continue;
        };
        let callee = text[s..i].trim_start_matches('.').to_string();
        if callee.is_empty() {
            continue;
        }
        out.push(CallSite {
            callee,
            args: split_args(&text[i + 1..close]),
            offset: s,
        });
    }
    out
}

/// Value text of a `.field = value` initializer anywhere in `text` (until a top-level `,`/`}`).
pub(super) fn field_value<'a>(text: &'a str, field: &str) -> Option<&'a str> {
    let masked = mask_literals(text);
    let pat = format!(".{field}");
    for at in masked.match_indices(&pat).map(|(i, _)| i) {
        let rest = &masked[at + pat.len()..];
        let trimmed = rest.trim_start();
        if !trimmed.starts_with('=') || trimmed.starts_with("==") {
            continue;
        }
        let val_start = at + pat.len() + (rest.len() - trimmed.len()) + 1;
        let mut depth = 0i32;
        let mut end = masked.len();
        for (i, b) in masked.bytes().enumerate().skip(val_start) {
            match b {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' if depth == 0 => {
                    end = i;
                    break;
                }
                b')' | b']' | b'}' => depth -= 1,
                b',' if depth == 0 => {
                    end = i;
                    break;
                }
                _ => {}
            }
        }
        return Some(text[val_start..end].trim());
    }
    None
}

pub(super) fn is_allocator_name(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.contains("alloc") || matches!(l.as_str(), "gpa" | "arena" | "ally")
}

pub(super) fn is_type_like(name: &str) -> bool {
    (name.starts_with('u') || name.starts_with('i'))
        && name.len() > 1
        && name[1..].bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn strip_prefixes(mut t: &str) -> &str {
    loop {
        let before = t;
        t = t.trim();
        for p in ["try ", "comptime ", "&", "await "] {
            if let Some(r) = t.strip_prefix(p) {
                t = r;
            }
        }
        if t == before {
            return t;
        }
    }
}

/// True when `masked` contains a payload capture `|ident|` / `|*a, b|`.
pub(super) fn has_payload_capture(masked: &str) -> bool {
    let bytes = masked.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'|' {
            if let Some(rel_end) = masked[i + 1..].find('|') {
                let inner = &masked[i + 1..i + 1 + rel_end];
                if !inner.is_empty()
                    && inner
                        .chars()
                        .all(|c| is_ident_char(c) || matches!(c, '*' | ',' | ' ' | '\t'))
                    && inner.chars().any(|c| c.is_ascii_alphabetic() || c == '_')
                {
                    return true;
                }
                i += rel_end + 2;
                continue;
            }
            break;
        }
        i += 1;
    }
    false
}

/// True when `masked` contains any control-flow, error-handling, comptime, async, switch-prong,
/// or payload-capture syntax.
pub(super) fn has_non_straight_line_syntax(masked: &str) -> bool {
    masked.contains("=>")
        || has_payload_capture(masked)
        || NON_STRAIGHT_LINE_KEYWORDS
            .iter()
            .any(|kw| !find_token(masked, kw).is_empty())
}

/// Collects every non-keyword identifier token in a literal-masked slice.
pub(super) fn collect_idents(masked: &str) -> Vec<&str> {
    let bytes = masked.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_char(bytes[i] as char) {
                i += 1;
            }
            let ident = &masked[start..i];
            if ident != "_" && !ZIG_KEYWORDS.contains(&ident) {
                out.push(ident);
            }
        } else {
            i += 1;
        }
    }
    out
}

/// 1-based source line of byte `offset` inside a statement (offsets in leading whitespace map
/// to the statement's first line).
pub(super) fn line_of(stmt: &Stmt, offset: usize) -> u64 {
    let lead = stmt.text.len() - stmt.text.trim_start().len();
    let offset = offset.min(stmt.text.len());
    if offset <= lead {
        return stmt.start;
    }
    stmt.start + stmt.text[lead..offset].matches('\n').count() as u64
}

pub(super) fn stmt_lines(stmt: &Stmt) -> (u64, u64) {
    let body = stmt.text.trim();
    let end = stmt.start + body.matches('\n').count() as u64;
    (stmt.start, end)
}

pub(super) fn header_if_const(header: &str) -> Option<bool> {
    let h: String = header.split_whitespace().collect::<Vec<_>>().join(" ");
    let h = h.strip_prefix("comptime ").unwrap_or(&h);
    for (pat, val) in [
        ("if (false)", false),
        ("if (comptime false)", false),
        ("while (false)", false),
        ("if (true)", true),
        ("if (comptime true)", true),
    ] {
        if h == pat || h.starts_with(&format!("{pat} ")) {
            return Some(val);
        }
    }
    None
}

pub(super) fn is_fn_header(h: &str) -> bool {
    let masked = mask_literals(h);
    let t = masked.trim_start();
    t.starts_with("test ")
        || t.starts_with("test\"")
        || (!find_token(&masked, "fn").is_empty() && masked.contains('('))
}

pub(super) fn is_loop_header(h: &str) -> bool {
    let t = h.trim();
    let t = match t.split_once(": ") {
        Some((label, rest)) if label.chars().all(is_ident_char) => rest,
        _ => t,
    };
    let t = t.strip_prefix("inline ").unwrap_or(t);
    t.starts_with("while") || t.starts_with("for")
}

/// `<kw> (EXPR) |a, b|` capture header -> (EXPR, [a, b]).
pub(super) fn header_captures(h: &str) -> Option<(String, Vec<String>)> {
    let masked = mask_literals(h);
    let open = masked.find('(')?;
    let close = matching_close(&masked, open)?;
    let rest = masked[close + 1..].trim_start();
    let inner = rest.strip_prefix('|')?;
    let end = inner.find('|')?;
    let names = inner[..end]
        .split(',')
        .map(|n| n.trim().trim_start_matches('*').to_string())
        .filter(|n| !n.is_empty())
        .collect();
    Some((h[open + 1..close].to_string(), names))
}

/// Splits `lhs = rhs` / `lhs += rhs` at the first top-level assignment operator; the flag is
/// true for compound assignments (`+=`, `|=`, ...), whose result also depends on `lhs`.
pub(super) fn split_assign(text: &str) -> Option<(&str, &str, bool)> {
    let masked = mask_literals(text);
    let bytes = masked.as_bytes();
    let mut depth = 0i32;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 => {
                let next = bytes.get(i + 1).copied();
                let prev = if i > 0 { bytes[i - 1] } else { b' ' };
                if next == Some(b'=')
                    || next == Some(b'>')
                    || matches!(prev, b'=' | b'!' | b'<' | b'>')
                {
                    continue;
                }
                let lhs_end = if matches!(prev, b'+' | b'-' | b'*' | b'/' | b'|' | b'&' | b'%') {
                    let mut e = i - 1;
                    while e > 0 && matches!(bytes[e - 1], b'+' | b'*' | b'%') {
                        e -= 1;
                    }
                    e
                } else {
                    i
                };
                return Some((&text[..lhs_end], &text[i + 1..], lhs_end != i));
            }
            _ => {}
        }
    }
    None
}
