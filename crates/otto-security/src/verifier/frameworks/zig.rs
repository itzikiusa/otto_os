//! Zig framework & stdlib static verifier (pure, deterministic, zero AI, zero I/O, zero regex).
//!
//! `tree-sitter-zig` is not a dependency, so this module ships a small brace/paren-aware
//! statement scanner plus a flow-insensitive-but-sound abstract interpreter over Zig statements:
//! - Strings, char literals, `\\` multiline strings and `//` comments are lexed (never matched).
//! - Blocks vs struct literals are separated by `zig fmt` spacing (`Foo{`/`.{`/`[_]u8{` are
//!   literals; `) {`, `else {`, `|x| {`, `blk: {` open blocks).
//! - Constant `if (false)` / `if (comptime false)` / `while (false)` blocks (and the `else` of an
//!   `if (true)` chain) are pruned; nothing inside them is reachable or reported.
//! - Per-`fn`/`test` method spans plus one file-level span for top-level declarations.
//! - Taint values reuse [`AbstractValue`]: literals are `Clean`, request accessors `Tainted`,
//!   CWE-typed sanitizers `Sanitized(mask)`, everything unmodeled `Unknown` (never refutes).
//!   Assignments inside nested blocks join with the previous value, and mutable `var`s read
//!   inside loops collapse to `Unknown` (loop-carried flows are never treated as constant).
//!
//! Frameworks & libraries modeled (most used -> niche):
//! 1. `std.http.Server` (request `head.target`/headers sources, `request.respond` HTML, Location)
//! 2. `std.http.Client` (`client.fetch`/`open`/`request` SSRF CWE-918)
//! 3. `std.process.Child` / `std.ChildProcess` (`init` argv, `run`/`exec` `.argv` CWE-78)
//! 4. `std.fs` / `std.fs.Dir` (`openFile`/`readFile`/`readFileAlloc`/`createFile`/`deleteFile`/
//!    `writeFile(.sub_path)`/`*Absolute` CWE-22; `std.fs.path.basename` CWE-22 sanitizer)
//! 5. `std.crypto.hash` (`Md5`/`Sha1` CWE-328) and `@setRuntimeSafety(false)` (CWE-120)
//! 6. `std.c` / `@cImport` C interop (`system`/`popen`/`exec*` CWE-78, `strcpy`/`strcat`/`gets`/
//!    `sprintf` CWE-120, CGI `getenv("QUERY_STRING")` source only)
//! 7. Zap (`r.getParamStr`/`getParamSlice`/`getHeader`/`getCookieStr`/`r.path`/`r.query`/
//!    `r.body`, `r.sendBody` XSS, `r.redirectTo` CWE-601, `r.sendFile` CWE-22)
//! 8. http.zig (`req.query()`/`param`/`header`/`body`/`json`/`formData`, `res.body =` XSS,
//!    `res.writer().print`, `res.header("Location", u)` CWE-601; `res.json` is safe)
//! 9. Jetzig (`request.params()`/`queryParams()`/`path`/`body`, `request.redirect` CWE-601)
//! 10. Zzz (`ctx.request.uri`/`body`/`headers`, `ctx.params`/`ctx.queries`, `ctx.response.setBody`,
//!     `ctx.respond(.{ .mime = .HTML, .body = x })`)
//! 11. Tokamak (`ctx.req.*` sources)
//! 12. Apple Pie (`request.path()`/`body()`/`headers()`, `response.writer().writeAll`)
//! 13. Zinc (`ctx.getQuery`/`getParam`/`getHeader`, `ctx.html` XSS, `ctx.redirect` CWE-601)
//! 14. Ox (`req.*` request accessors shared with the generic request model)
//! 15. pg.zig (`pool.exec`/`query`/`row`/`queryOpts` SQL arg only; `$1` params are safe)
//! 16. zqlite (`conn.exec`/`row`/`rows`/`execNoArgs` SQL arg only)
//! 17. zig-sqlite (`db.exec`/`prepare`/`execDynamic`/`one` (arg 1)/`oneAlloc` (arg 2))
//! 18. myzql (`conn.query`/`client.query` allocator-aware SQL arg) and jetquery repo raw SQL
//! 19. okredis (`client.send(T, .{ cmd, ... })` command name CWE-943; key/value args are safe)
//! 20. curl-zig / fetch wrappers (`easy.setUrl`, `easy.fetch` SSRF)
//! 21. mustache-zig (`renderText`/`allocRenderText` template text CWE-94; data is escaped)
//!
//! SQL built by `std.fmt.allocPrint`/`bufPrint`/`comptimePrint` from tainted data is `Tainted`;
//! a constant SQL literal with bound parameter tuples is `Clean` and is recorded as such so
//! Stage-2 can refute a Stage-1 SQLi finding on that exact line.

use std::collections::{HashMap, HashSet};

use super::super::eval::{
    cwe_to_mask, AbstractValue, MethodAnalysis, SinkObservation, CWE_MASK_ALL_INJECTION,
    CWE_MASK_CRLF, CWE_MASK_XSS,
};
use super::contains_any;

type SpanAnalysis = ((u64, u64), MethodAnalysis);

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

/// Request receivers whose accessor members return attacker-controlled data.
const REQ_RECVS: &[&str] = &[
    "req",
    "request",
    "r",
    "ctx.request",
    "ctx.req",
    "context.request",
    "self.request",
];

/// Request accessor members (std.http, Zap, http.zig, Jetzig, Zzz, Tokamak, Apple Pie, Ox).
const REQ_MEMBERS: &[&str] = &[
    "query",
    "queryParams",
    "param",
    "params",
    "header",
    "headers",
    "body",
    "json",
    "jsonValue",
    "jsonObject",
    "formData",
    "multiFormData",
    "url",
    "uri",
    "path",
    "target",
    "head",
    "getParamStr",
    "getParamSlice",
    "getParam",
    "getHeader",
    "getCookieStr",
    "getCookie",
    "cookies",
    "iterateHeaders",
    "readerExpectContinue",
    "getQuery",
];

/// Zinc / Zzz context accessors (`ctx.getQuery("q")`, `ctx.params.get("id")`).
const CTX_MEMBERS: &[&str] = &[
    "getQuery",
    "getQueryString",
    "getParam",
    "getHeader",
    "queries",
    "params",
    "queryString",
];

const CGI_VARS: &[&str] = &[
    "\"QUERY_STRING\"",
    "\"PATH_INFO\"",
    "\"REQUEST_URI\"",
    "\"HTTP_COOKIE\"",
    "\"HTTP_REFERER\"",
    "\"HTTP_USER_AGENT\"",
    "\"HTTP_HOST\"",
    "\"CONTENT_TYPE\"",
];

/// `std.*` namespaces whose functions are pure propagators of their arguments.
const PURE_STD: &[&str] = &[
    "std.fmt.",
    "std.mem.",
    "std.ascii.",
    "std.unicode.",
    "std.fs.path.",
    "std.json.",
    "std.Uri.",
    "std.crypto.",
    "std.math.",
    "std.meta.",
    "std.debug.",
    "std.log.",
    "std.heap.",
    "std.ArrayList",
    "std.StringHashMap",
    "std.AutoHashMap",
    "std.http.Method",
    "std.http.Status",
];

const ZIG_KEYWORDS: &[&str] = &[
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

/// Fast prefilter tokens.
const SINK_TOKENS: &[&str] = &[
    "@setRuntimeSafety",
    "hash.Md5",
    "hash.Sha1",
    "system(",
    "popen(",
    "exec",
    "strcpy(",
    "strcat(",
    "gets(",
    "sprintf(",
    "Child",
    "openFile",
    "readFile",
    "createFile",
    "deleteFile",
    "deleteTree",
    "deleteDir",
    "openDir",
    "makeDir",
    "makePath",
    "writeFile",
    "Absolute(",
    "sendBody",
    "sendFile",
    "redirect",
    "setBody",
    "respond(",
    ".body",
    ".html(",
    "writer()",
    ".header(",
    "fetch(",
    ".open(",
    ".request(",
    "setUrl(",
    ".query(",
    ".row(",
    ".rows(",
    "prepare",
    ".one(",
    "oneAlloc(",
    ".send(",
    "sendAlloc(",
    "executeSql",
    "execRaw",
    "rawSql",
    ".raw(",
    "RenderText",
    "parseText(",
];

// ---------------------------------------------------------------------------------------------
// Statement scanner
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StmtKind {
    Simple,
    Open,
    Close,
}

#[derive(Debug, Clone)]
struct Stmt {
    /// Statement text with comments removed and newlines preserved.
    text: String,
    start: u64,
    kind: StmtKind,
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
fn split_statements(source: &str) -> (Vec<Stmt>, bool) {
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

// ---------------------------------------------------------------------------------------------
// Lexical helpers
// ---------------------------------------------------------------------------------------------

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Copy of `s` with string/char literal contents blanked (quotes kept), so token searches never
/// match inside literals while byte offsets stay aligned.
fn mask_literals(s: &str) -> String {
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
fn find_token(hay: &str, needle: &str) -> Vec<usize> {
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
fn split_args(s: &str) -> Vec<String> {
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
fn matching_close(masked: &str, open: usize) -> Option<usize> {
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
struct CallSite {
    callee: String,
    args: Vec<String>,
    offset: usize,
}

/// Every call (`a.b.c(...)`, `std.fs.cwd().openFile(...)`) in `text`, innermost included.
fn call_sites(text: &str) -> Vec<CallSite> {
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
                // Walk back over a balanced `(...)`/`[...]` group (`cwd().openFile`).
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
fn field_value<'a>(text: &'a str, field: &str) -> Option<&'a str> {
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

fn is_allocator_name(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.contains("alloc") || matches!(l.as_str(), "gpa" | "arena" | "ally")
}

fn is_type_like(name: &str) -> bool {
    (name.starts_with('u') || name.starts_with('i'))
        && name.len() > 1
        && name[1..].bytes().all(|b| b.is_ascii_digit())
}

fn strip_prefixes(mut t: &str) -> &str {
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

// ---------------------------------------------------------------------------------------------
// Abstract interpreter
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct Ctx {
    analysis: MethodAnalysis,
    env: HashMap<String, AbstractValue>,
    mutable: HashSet<String>,
    resp_non_html: bool,
    start: u64,
    block_depth: u32,
    loop_depth: u32,
}

struct Frame {
    dead: bool,
    owns_ctx: bool,
    is_loop: bool,
    if_const: Option<bool>,
    chain_true: bool,
    last_child_if: Option<bool>,
}

/// One modeled Zig sink matched at a call site.
struct ZigSink {
    cwe: &'static str,
    rule_id: &'static str,
    message: &'static str,
    values: Vec<AbstractValue>,
    unconditional: bool,
    detect: bool,
}

struct Analyzer {
    ctxs: Vec<Ctx>,
    frames: Vec<Frame>,
    results: Vec<SpanAnalysis>,
}

impl Analyzer {
    fn ctx(&mut self) -> &mut Ctx {
        self.ctxs.last_mut().expect("root ctx always present")
    }

    fn ctx_ref(&self) -> &Ctx {
        self.ctxs.last().expect("root ctx always present")
    }

    fn lookup(&self, name: &str) -> AbstractValue {
        let ctx = self.ctx_ref();
        match ctx.env.get(name) {
            Some(v) if ctx.loop_depth > 0 && ctx.mutable.contains(name) && !v.is_any_tainted() => {
                AbstractValue::Unknown
            }
            Some(v) => v.clone(),
            None => AbstractValue::Unknown,
        }
    }

    /// Evaluates a Zig expression to an abstract value.
    fn eval(&self, expr: &str) -> AbstractValue {
        let t = strip_prefixes(expr);
        if t.is_empty() {
            return AbstractValue::Unknown;
        }
        if let Some(v) = self.eval_sanitizer(t) {
            return v;
        }
        let masked = mask_literals(t);
        if contains_source(t, &masked) {
            return AbstractValue::Tainted;
        }
        self.eval_identifiers(&masked)
    }

    /// Joins the values of every base identifier in a literal-masked expression.
    fn eval_identifiers(&self, masked: &str) -> AbstractValue {
        let bytes = masked.as_bytes();
        let mut acc = AbstractValue::Clean;
        let mut i = 0;
        let mut prev_sig: u8 = b' ';
        while i < bytes.len() {
            let c = bytes[i] as char;
            if c == '"' || c == '\'' {
                // Skip a masked literal (contents are blanks).
                let q = bytes[i];
                i += 1;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                prev_sig = q;
                i += 1;
                continue;
            }
            if c.is_ascii_digit() {
                while i < bytes.len() && (is_ident_char(bytes[i] as char) || bytes[i] == b'.') {
                    if bytes[i] == b'.' && bytes.get(i + 1) == Some(&b'.') {
                        break;
                    }
                    i += 1;
                }
                prev_sig = b'0';
                continue;
            }
            if c.is_ascii_alphabetic() || c == '_' || c == '@' {
                let s = i;
                i += 1;
                while i < bytes.len() && is_ident_char(bytes[i] as char) {
                    i += 1;
                }
                let ident = &masked[s..i];
                if prev_sig != b'.' {
                    let v = self.ident_value(ident, &masked[s..]);
                    acc = acc.join(&v);
                    if acc == AbstractValue::Tainted {
                        return acc;
                    }
                }
                prev_sig = b'a';
                continue;
            }
            if !c.is_whitespace() {
                prev_sig = bytes[i];
            }
            i += 1;
        }
        acc
    }

    fn ident_value(&self, ident: &str, from_here: &str) -> AbstractValue {
        if ident == "_" || ident.starts_with('@') || ZIG_KEYWORDS.contains(&ident) {
            return AbstractValue::Clean;
        }
        if ident == "undefined" {
            return AbstractValue::Unknown;
        }
        if ident == "std" {
            let path: String = from_here
                .chars()
                .take_while(|c| is_ident_char(*c) || *c == '.')
                .collect();
            return if PURE_STD
                .iter()
                .any(|p| path.starts_with(p) || path == p.trim_end_matches('.'))
                || path == "std"
            {
                AbstractValue::Clean
            } else {
                AbstractValue::Unknown
            };
        }
        let is_chained_or_called = from_here[ident.len()..]
            .trim_start()
            .starts_with(['.', '(']);
        if !self.ctx_ref().env.contains_key(ident) {
            if !is_chained_or_called && (is_allocator_name(ident) || is_type_like(ident)) {
                return AbstractValue::Clean;
            }
            return AbstractValue::Unknown;
        }
        self.lookup(ident)
    }

    /// Top-level sanitizer call wrapping the whole expression.
    fn eval_sanitizer(&self, t: &str) -> Option<AbstractValue> {
        let open = t.find('(')?;
        let callee = t[..open].trim();
        let mask = zig_sanitizer_mask(callee)?;
        let masked = mask_literals(t);
        let close = matching_close(&masked, open)?;
        // Optional `catch <fallback>` / `orelse <fallback>` tail after the sanitizer call.
        let tail = t[close + 1..].trim();
        let fallback = if tail.is_empty() {
            AbstractValue::Clean
        } else {
            let rest = tail
                .strip_prefix("catch")
                .or_else(|| tail.strip_prefix("orelse"))?
                .trim_start();
            let rest = match rest.strip_prefix('|') {
                Some(r) => r.split_once('|').map(|(_, after)| after.trim_start())?,
                None => rest,
            };
            if rest.starts_with("return") || rest.starts_with("unreachable") {
                AbstractValue::Clean
            } else {
                self.eval(rest)
            }
        };
        let inner = split_args(&t[open + 1..close])
            .iter()
            .fold(AbstractValue::Clean, |acc, a| acc.join(&self.eval(a)));
        let sanitized = inner.with_sanitized(mask);
        Some(sanitized.join(&fallback))
    }
}

fn zig_sanitizer_mask(callee: &str) -> Option<u16> {
    let last = callee.rsplit('.').next().unwrap_or(callee);
    match callee {
        "std.fmt.parseInt"
        | "std.fmt.parseUnsigned"
        | "std.fmt.parseFloat"
        | "std.fmt.parseIntSizeSuffix"
        | "std.fmt.charToDigit" => Some(CWE_MASK_ALL_INJECTION),
        // URL-component/path encoders leave `javascript:` / HTML contexts unsafe -> CRLF only.
        "std.Uri.escapeString"
        | "std.Uri.escapeQuery"
        | "std.Uri.escapePath"
        | "std.Uri.Component.percentEncode" => Some(CWE_MASK_CRLF),
        _ if matches!(
            last,
            "escapeHtml" | "htmlEscape" | "escapeHTML" | "escapeHtmlAlloc"
        ) && callee.rsplit_once('.').is_some_and(|(prefix, _)| {
            matches!(
                prefix,
                "html"
                    | "std.html"
                    | "jetzig"
                    | "jetzig.html"
                    | "zzz"
                    | "zap"
                    | "httpz"
                    | "mustache"
            )
        }) =>
        {
            Some(CWE_MASK_XSS)
        }
        _ => None,
    }
}

/// True when `masked` contains a payload capture `|ident|` / `|*a, b|`.
fn has_payload_capture(masked: &str) -> bool {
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
fn has_non_straight_line_syntax(masked: &str) -> bool {
    masked.contains("=>")
        || has_payload_capture(masked)
        || NON_STRAIGHT_LINE_KEYWORDS
            .iter()
            .any(|kw| !find_token(masked, kw).is_empty())
}

/// Collects every non-keyword identifier token in a literal-masked slice.
fn collect_idents(masked: &str) -> Vec<&str> {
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

/// True when the expression reads attacker-controlled request data.
fn contains_source(raw: &str, masked: &str) -> bool {
    for recv in REQ_RECVS {
        for at in find_token(masked, recv) {
            let rest = &masked[at + recv.len()..];
            let Some(member_rest) = rest.strip_prefix('.') else {
                continue;
            };
            let member: String = member_rest
                .chars()
                .take_while(|c| is_ident_char(*c))
                .collect();
            if REQ_MEMBERS.contains(&member.as_str()) {
                return true;
            }
        }
    }
    for at in find_token(masked, "ctx") {
        let rest = &masked[at + 3..];
        if let Some(member_rest) = rest.strip_prefix('.') {
            let member: String = member_rest
                .chars()
                .take_while(|c| is_ident_char(*c))
                .collect();
            if CTX_MEMBERS.contains(&member.as_str()) {
                return true;
            }
        }
    }
    for at in masked.match_indices("getenv(").map(|(i, _)| i) {
        if CGI_VARS
            .iter()
            .any(|v| raw[at + 7..].trim_start().starts_with(v))
        {
            return true;
        }
    }
    masked.contains("c.gets(") || masked.contains("FCGI_gets(")
}

/// 1-based source line of byte `offset` inside a statement (offsets in leading whitespace map
/// to the statement's first line).
fn line_of(stmt: &Stmt, offset: usize) -> u64 {
    let lead = stmt.text.len() - stmt.text.trim_start().len();
    let offset = offset.min(stmt.text.len());
    if offset <= lead {
        return stmt.start;
    }
    stmt.start + stmt.text[lead..offset].matches('\n').count() as u64
}

fn stmt_lines(stmt: &Stmt) -> (u64, u64) {
    let body = stmt.text.trim();
    let end = stmt.start + body.matches('\n').count() as u64;
    (stmt.start, end)
}

fn header_if_const(header: &str) -> Option<bool> {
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

fn is_fn_header(h: &str) -> bool {
    let masked = mask_literals(h);
    let t = masked.trim_start();
    t.starts_with("test ")
        || t.starts_with("test\"")
        || (!find_token(&masked, "fn").is_empty() && masked.contains('('))
}

fn is_loop_header(h: &str) -> bool {
    let t = h.trim();
    let t = match t.split_once(": ") {
        Some((label, rest)) if label.chars().all(is_ident_char) => rest,
        _ => t,
    };
    let t = t.strip_prefix("inline ").unwrap_or(t);
    t.starts_with("while") || t.starts_with("for")
}

/// `<kw> (EXPR) |a, b|` capture header -> (EXPR, [a, b]).
fn header_captures(h: &str) -> Option<(String, Vec<String>)> {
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

impl Analyzer {
    fn new() -> Self {
        Analyzer {
            ctxs: vec![Ctx {
                start: 1,
                ..Ctx::default()
            }],
            frames: vec![Frame {
                dead: false,
                owns_ctx: false,
                is_loop: false,
                if_const: None,
                chain_true: false,
                last_child_if: None,
            }],
            results: Vec::new(),
        }
    }

    fn mark_reachable(&mut self, stmt: &Stmt) {
        let (s, e) = stmt_lines(stmt);
        let ctx = self.ctx();
        for l in s..=e {
            ctx.analysis.reachable_lines.insert(l);
        }
    }

    fn mark_pruned(&mut self, stmt: &Stmt) {
        let (s, e) = stmt_lines(stmt);
        self.ctx().analysis.pruned_ranges.push((s, e));
    }

    fn open_block(&mut self, stmt: &Stmt) {
        let header = stmt.text.trim();
        let parent = self.frames.last_mut().expect("root frame");
        let parent_dead = parent.dead;
        let prev_if = parent.last_child_if.take();
        let is_else = header == "else"
            || header.starts_with("else|")
            || (header.starts_with("else ") && !header.contains("=>"));
        let mut chain_true = false;
        let mut dead = parent_dead;
        let if_const = if is_else {
            if prev_if == Some(true) {
                dead = true;
                chain_true = true;
            }
            header_if_const(header.trim_start_matches("else").trim())
        } else {
            header_if_const(header)
        };
        if if_const == Some(false) {
            dead = true;
        }
        let owns_ctx = !dead && is_fn_header(header);
        let is_loop = is_loop_header(header.trim_start_matches("else").trim());
        if dead {
            if parent_dead {
                self.mark_pruned(stmt);
            } else {
                self.mark_reachable(stmt);
            }
        } else {
            self.mark_reachable(stmt);
            self.process_statement(stmt);
            if let Some((expr, names)) = header_captures(header) {
                let v = self.eval(&expr);
                for n in names {
                    self.ctx().env.insert(n, v.clone());
                }
            }
        }
        if owns_ctx {
            let inherited: HashMap<String, AbstractValue> = {
                let root = &self.ctxs[0];
                root.env
                    .iter()
                    .filter(|(k, _)| !root.mutable.contains(*k))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            };
            self.ctxs.push(Ctx {
                env: inherited,
                start: stmt.start,
                ..Ctx::default()
            });
        } else {
            let ctx = self.ctx();
            // Any nested block (if/else/while/for/switch/labeled/bare) is non-straight-line -> incomplete.
            ctx.analysis.incomplete = true;
            ctx.block_depth += 1;
            if is_loop {
                ctx.loop_depth += 1;
            }
        }
        self.frames.push(Frame {
            dead,
            owns_ctx,
            is_loop,
            if_const,
            chain_true,
            last_child_if: None,
        });
    }

    fn close_block(&mut self, stmt: &Stmt) {
        if self.frames.len() <= 1 {
            return;
        }
        let frame = self.frames.pop().expect("checked length");
        if frame.owns_ctx && self.ctxs.len() > 1 {
            let ctx = self.ctxs.pop().expect("checked length");
            self.results.push(((ctx.start, stmt.start), ctx.analysis));
        } else if !frame.owns_ctx {
            let ctx = self.ctx();
            ctx.block_depth = ctx.block_depth.saturating_sub(1);
            if frame.is_loop {
                ctx.loop_depth = ctx.loop_depth.saturating_sub(1);
            }
        }
        if let Some(parent) = self.frames.last_mut() {
            parent.last_child_if = if frame.chain_true || frame.if_const == Some(true) {
                Some(true)
            } else {
                frame.if_const
            };
        }
    }

    fn simple(&mut self, stmt: &Stmt) {
        let text = stmt.text.trim();
        if let Some(f) = self.frames.last_mut() {
            f.last_child_if = None;
        }
        if self.frames.last().is_some_and(|f| f.dead) {
            self.mark_pruned(stmt);
            return;
        }
        if header_if_const(text) == Some(false) {
            self.ctx().analysis.incomplete = true;
            self.mark_reachable_first_line(stmt);
            self.mark_pruned(stmt);
            return;
        }
        self.mark_reachable(stmt);
        let masked = mask_literals(text);
        if has_non_straight_line_syntax(&masked) {
            self.ctx().analysis.incomplete = true;
        }
        self.check_and_havoc_aliases(&masked);
        let recognized_sink = self.process_statement(stmt);
        let is_simple = self.apply_assignment(text, recognized_sink);
        if !is_simple {
            self.ctx().analysis.incomplete = true;
        }
    }

    fn havoc_var(&mut self, name: &str) {
        if let Some(old) = self.ctx_ref().env.get(name).cloned() {
            let widened = old.join(&AbstractValue::Unknown);
            self.ctx().env.insert(name.to_string(), widened);
        }
    }

    fn havoc_all_idents_in(&mut self, masked: &str) {
        for ident in collect_idents(masked) {
            self.havoc_var(ident);
        }
    }

    /// Marks `incomplete = true` and havocs the target on any pointer (`&var`), writer/reader
    /// alias (`.writer()` / `.reader()`), or slice/index expression (`buf[..]`).
    fn check_and_havoc_aliases(&mut self, masked: &str) {
        let bytes = masked.as_bytes();
        // 1. `&var` pointer aliases (excluding `&.{ ... }` and `&[_]...` slice literals).
        for (i, &b) in bytes.iter().enumerate() {
            if b != b'&' {
                continue;
            }
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len()
                && (bytes[j].is_ascii_alphabetic() || bytes[j] == b'_')
                && bytes[j] != b'.'
            {
                let start = j;
                while j < bytes.len() && is_ident_char(bytes[j] as char) {
                    j += 1;
                }
                let ident = &masked[start..j];
                if ident != "_" && !ZIG_KEYWORDS.contains(&ident) {
                    self.ctx().analysis.incomplete = true;
                    self.havoc_var(ident);
                }
            }
        }
        // 2. `.writer()` / `.reader()` aliases.
        for suffix in [".writer()", ".reader()"] {
            for (pos, _) in masked.match_indices(suffix) {
                self.ctx().analysis.incomplete = true;
                let prefix = masked[..pos].trim_end();
                let mut start = prefix.len();
                while start > 0 {
                    let c = prefix.as_bytes()[start - 1] as char;
                    if is_ident_char(c) || c == '.' {
                        start -= 1;
                    } else {
                        break;
                    }
                }
                for ident in collect_idents(&prefix[start..]) {
                    self.havoc_var(ident);
                }
            }
        }
        // 3. Slice/index expressions `ident[...]` (type annotations like `: [256]u8` have no ident before `[`).
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'[' && i > 0 && is_ident_char(bytes[i - 1] as char) {
                let mut start = i;
                while start > 0 && is_ident_char(bytes[start - 1] as char) {
                    start -= 1;
                }
                let ident = &masked[start..i];
                if ident != "_" && !ZIG_KEYWORDS.contains(&ident) {
                    self.ctx().analysis.incomplete = true;
                    self.havoc_var(ident);
                }
            }
        }
    }

    fn mark_reachable_first_line(&mut self, stmt: &Stmt) {
        let start = stmt.start;
        let (_, end) = stmt_lines(stmt);
        if end > start {
            self.ctx().analysis.reachable_lines.insert(start);
        }
    }

    /// Updates the environment for declarations, assignments and in-place mutations.
    /// Returns `true` ONLY when `text` is a simple straight-line `const`/`var` declaration,
    /// a simple bare-identifier assignment, or a recognized sink call.
    fn apply_assignment(&mut self, text: &str, recognized_sink: bool) -> bool {
        let decl = ["pub const ", "pub var ", "const ", "var "]
            .iter()
            .find_map(|p| text.strip_prefix(p).map(|r| (p.ends_with("var "), r)));
        let simple_shape = if let Some((is_var, rest)) = decl {
            if let Some((lhs, rhs, _)) = split_assign(rest) {
                let name = lhs.split(':').next().unwrap_or(lhs).trim().to_string();
                if name.chars().all(is_ident_char) && !name.is_empty() && name != "_" {
                    let v = self.eval(rhs);
                    let ctx = self.ctx();
                    if is_var {
                        ctx.mutable.insert(name.clone());
                    }
                    ctx.env.insert(name, v);
                    true
                } else {
                    let masked_lhs = mask_literals(lhs);
                    self.havoc_all_idents_in(&masked_lhs);
                    false
                }
            } else {
                false
            }
        } else if let Some((lhs, rhs, compound)) = split_assign(text) {
            let lhs_trim = lhs.trim();
            if lhs_trim.chars().all(is_ident_char) && !lhs_trim.is_empty() {
                if lhs_trim == "_" {
                    recognized_sink
                } else {
                    let mut v = self.eval(rhs);
                    if compound {
                        v = v.join(&self.lookup(lhs_trim));
                    }
                    self.assign(lhs_trim, v);
                    true
                }
            } else {
                // Non-bare-identifier LHS (e.g. `if (c) cmd = x`, `.a => cmd = x`, `a.b = x`,
                // `arr[0] = x`): havoc EVERY identifier on the LHS and mark incomplete!
                let masked_lhs = mask_literals(lhs);
                self.havoc_all_idents_in(&masked_lhs);
                false
            }
        } else {
            recognized_sink
        };
        self.apply_mutations(text);
        simple_shape
    }

    fn assign(&mut self, name: &str, v: AbstractValue) {
        let nested = self.ctx_ref().block_depth > 0;
        let old = self
            .ctx_ref()
            .env
            .get(name)
            .cloned()
            .unwrap_or(AbstractValue::Unknown);
        let new = if nested { old.join(&v) } else { v };
        self.ctx().env.insert(name.to_string(), new);
    }

    /// `&buf` out-parameters and `list.append(x)` / `list.writer().print(..)` mutations.
    fn apply_mutations(&mut self, text: &str) {
        for site in call_sites(text) {
            let vals: Vec<AbstractValue> = site.args.iter().map(|a| self.eval(a)).collect();
            let joined = vals.iter().fold(AbstractValue::Clean, |acc, v| acc.join(v));
            let is_pure_std = PURE_STD.iter().any(|p| site.callee.starts_with(p));
            for a in &site.args {
                if let Some(name) = a.trim().strip_prefix('&') {
                    let name = name.trim();
                    if name.chars().all(is_ident_char) && !name.is_empty() {
                        let old = self.lookup(name);
                        let next = if is_pure_std {
                            old.join(&joined)
                        } else {
                            old.join(&joined).join(&AbstractValue::Unknown)
                        };
                        self.ctx().env.insert(name.to_string(), next);
                    }
                }
            }
            let base: String = site
                .callee
                .chars()
                .take_while(|c| is_ident_char(*c))
                .collect();
            let method = site.callee.rsplit('.').next().unwrap_or("");
            let mutator = matches!(
                method,
                "append"
                    | "appendSlice"
                    | "appendAssumeCapacity"
                    | "insert"
                    | "insertSlice"
                    | "writeAll"
                    | "print"
                    | "writeByte"
                    | "put"
                    | "putNoClobber"
            );
            if mutator && self.ctx_ref().env.contains_key(&base) && site.callee.contains('.') {
                let old = self.lookup(&base);
                self.ctx().env.insert(base, old.join(&joined));
            }
        }
    }
}

/// Splits `lhs = rhs` / `lhs += rhs` at the first top-level assignment operator; the flag is
/// true for compound assignments (`+=`, `|=`, ...), whose result also depends on `lhs`.
fn split_assign(text: &str) -> Option<(&str, &str, bool)> {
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

// ---------------------------------------------------------------------------------------------
// Sinks
// ---------------------------------------------------------------------------------------------

fn is_resp_recv(recv: &str) -> bool {
    let base = recv.trim_end_matches(".writer()");
    let last = base.rsplit('.').next().unwrap_or(base).to_ascii_lowercase();
    matches!(last.as_str(), "res" | "resp" | "response" | "rsp")
}

fn is_req_recv(recv: &str) -> bool {
    REQ_RECVS.contains(&recv)
}

fn is_db_recv(recv: &str) -> bool {
    let last = recv.rsplit('.').next().unwrap_or(recv).to_ascii_lowercase();
    if [
        "http", "api", "graphql", "gql", "redis", "mongo", "s3", "grpc", "dns",
    ]
    .iter()
    .any(|n| last.contains(n))
    {
        return false;
    }
    ["conn", "pool", "db", "stmt", "sqlite", "mysql", "database"]
        .iter()
        .any(|n| last.contains(n))
        || matches!(last.as_str(), "tx" | "txn" | "pg")
}

fn is_http_client_recv(recv: &str) -> bool {
    let l = recv.to_ascii_lowercase();
    if [
        "redis", "mongo", "pg", "sql", "db", "sqlite", "mysql", "cache", "grpc", "s3", "kafka",
    ]
    .iter()
    .any(|n| l.contains(n))
    {
        return false;
    }
    l.contains("client") || l.contains("easy") || l.contains("http")
}

fn is_c_recv(recv: &str) -> bool {
    matches!(recv, "c" | "std.c" | "libc" | "cstd")
}

/// Which arguments of a call a sink inspects.
enum Sel<'a> {
    Index(usize),
    FirstN(usize),
    All,
    Field(&'a str),
    SqlArg,
    TupleFirst(usize),
    Unconditional,
}

impl Analyzer {
    fn select(&self, site: &CallSite, sel: Sel<'_>) -> Vec<AbstractValue> {
        let ev = |a: &String| self.eval(a);
        match sel {
            Sel::Index(i) => vec![site.args.get(i).map(ev).unwrap_or(AbstractValue::Unknown)],
            Sel::FirstN(n) => site.args.iter().take(n).map(ev).collect(),
            Sel::All => site.args.iter().map(ev).collect(),
            Sel::Field(f) => {
                let joined = site.args.join(", ");
                vec![field_value(&joined, f)
                    .map(|v| self.eval(v))
                    .unwrap_or(AbstractValue::Unknown)]
            }
            Sel::SqlArg => {
                let idx = usize::from(
                    site.args
                        .first()
                        .is_some_and(|a| is_allocator_name(a.trim())),
                );
                vec![site.args.get(idx).map(ev).unwrap_or(AbstractValue::Unknown)]
            }
            Sel::TupleFirst(i) => {
                let first = site
                    .args
                    .get(i)
                    .and_then(|t| t.trim().strip_prefix(".{"))
                    .map(|t| split_args(t.trim_end_matches('}')))
                    .and_then(|v| v.first().cloned());
                vec![first
                    .map(|f| self.eval(&f))
                    .unwrap_or(AbstractValue::Unknown)]
            }
            Sel::Unconditional => Vec::new(),
        }
    }

    /// Matches a call site against the Zig framework sink catalog.
    fn match_sink(&self, site: &CallSite, stmt_text: &str) -> Option<ZigSink> {
        let callee = site.callee.as_str();
        let (recv, method) = match callee.rsplit_once('.') {
            Some((r, m)) => (r, m),
            None => ("", callee),
        };
        let html = stmt_text.contains("text/html")
            || stmt_text.contains(".HTML")
            || stmt_text.contains(".html");
        let mk = |cwe, rule_id, message, sel: Sel<'_>, detect: bool| {
            let unconditional = matches!(sel, Sel::Unconditional);
            Some(ZigSink {
                cwe,
                rule_id,
                message,
                values: self.select(site, sel),
                unconditional,
                detect,
            })
        };
        if let Some(s) = self.match_web_sink(site, recv, method, html, &mk) {
            return Some(s);
        }
        if let Some(s) = self.match_system_sink(site, callee, recv, method, &mk) {
            return Some(s);
        }
        self.match_data_sink(site, recv, method, &mk)
    }
}

type Mk<'m> =
    dyn Fn(&'static str, &'static str, &'static str, Sel<'_>, bool) -> Option<ZigSink> + 'm;

impl Analyzer {
    /// std.http, Zap, http.zig, Jetzig, Zzz, Zinc, Apple Pie response / redirect / fetch sinks.
    fn match_web_sink(
        &self,
        site: &CallSite,
        recv: &str,
        method: &str,
        html: bool,
        mk: &Mk<'_>,
    ) -> Option<ZigSink> {
        const XSS: &str = "otto.verifier.zig.xss";
        const REDIR: &str = "otto.verifier.zig.open-redirect";
        const SSRF: &str = "otto.verifier.zig.ssrf";
        let client = is_http_client_recv(recv);
        match method {
            "sendBody" => mk(
                "CWE-79",
                XSS,
                "Tainted value sent as a raw Zap response body.",
                Sel::Index(0),
                true,
            ),
            "sendFile" => mk(
                "CWE-22",
                "otto.verifier.zig.path-traversal",
                "Tainted path reaches Zap sendFile.",
                Sel::Index(0),
                true,
            ),
            "redirectTo" => mk(
                "CWE-601",
                REDIR,
                "Tainted URL reaches Zap redirectTo.",
                Sel::Index(0),
                true,
            ),
            "redirect" if is_req_recv(recv) => mk(
                "CWE-601",
                REDIR,
                "Tainted URL reaches Jetzig request.redirect.",
                Sel::Index(0),
                true,
            ),
            "redirect" if recv == "ctx" || is_resp_recv(recv) => mk(
                "CWE-601",
                REDIR,
                "Tainted URL reaches Zinc/Ox redirect.",
                Sel::All,
                true,
            ),
            "setBody" if is_resp_recv(recv) => mk(
                "CWE-79",
                XSS,
                "Tainted body set on a Zzz response.",
                Sel::Index(0),
                true,
            ),
            "respond" if is_req_recv(recv) => mk(
                "CWE-79",
                XSS,
                "Tainted content served via std.http.Server respond as HTML.",
                Sel::Index(0),
                html,
            ),
            "respond" if recv == "ctx" => mk(
                "CWE-79",
                XSS,
                "Tainted body served via Zzz ctx.respond as HTML.",
                Sel::Field("body"),
                html,
            ),
            "html" if recv == "ctx" || is_resp_recv(recv) => mk(
                "CWE-79",
                XSS,
                "Tainted HTML rendered via Zinc/Tokamak/Ox html().",
                Sel::All,
                true,
            ),
            "writeAll" | "print" if recv.ends_with(".writer()") && is_resp_recv(recv) => mk(
                "CWE-79",
                XSS,
                "Tainted value written to an HTTP response writer.",
                Sel::All,
                true,
            ),
            "header"
                if is_resp_recv(recv)
                    && site
                        .args
                        .first()
                        .is_some_and(|a| a.to_ascii_lowercase().contains("location")) =>
            {
                mk(
                    "CWE-601",
                    REDIR,
                    "Tainted Location header set on an http.zig response.",
                    Sel::Index(1),
                    true,
                )
            }
            "fetch" if client => {
                let joined = site.args.join(", ");
                let sel = if field_value(&joined, "location").is_some() {
                    Sel::Field("location")
                } else if field_value(&joined, "url").is_some() {
                    Sel::Field("url")
                } else {
                    Sel::Index(0)
                };
                mk(
                    "CWE-918",
                    SSRF,
                    "Tainted URL reaches std.http.Client.fetch.",
                    sel,
                    true,
                )
            }
            "open" | "request" if client => {
                let idx = usize::from(site.args.len() >= 2);
                mk(
                    "CWE-918",
                    SSRF,
                    "Tainted URI reaches std.http.Client.open/request.",
                    Sel::Index(idx),
                    true,
                )
            }
            "setUrl" => mk(
                "CWE-918",
                SSRF,
                "Tainted URL reaches curl easy.setUrl.",
                Sel::Index(0),
                true,
            ),
            _ => None,
        }
    }

    /// std.process.Child, C interop, std.fs.
    fn match_system_sink(
        &self,
        site: &CallSite,
        callee: &str,
        recv: &str,
        method: &str,
        mk: &Mk<'_>,
    ) -> Option<ZigSink> {
        const CMD: &str = "otto.verifier.zig.command-injection";
        const BOF: &str = "otto.verifier.zig.buffer-overflow";
        const PATH: &str = "otto.verifier.zig.path-traversal";
        let child = recv.ends_with("Child") || recv.ends_with("ChildProcess");
        match method {
            "init" if child => mk(
                "CWE-78",
                CMD,
                "Tainted argv reaches std.process.Child.init.",
                Sel::Index(0),
                true,
            ),
            "run" | "exec" | "execWait" if child => mk(
                "CWE-78",
                CMD,
                "Tainted argv reaches std.process.Child.run.",
                Sel::Field("argv"),
                true,
            ),
            "system" | "popen" if is_c_recv(recv) => mk(
                "CWE-78",
                CMD,
                "Dynamic argument reaches C system()/popen() shell execution.",
                Sel::Index(0),
                true,
            ),
            "execve" | "execvpe" | "execvp" | "execvpeZ" | "execveZ" | "execl" | "execlp"
                if is_c_recv(recv) || recv.ends_with("posix") || recv.ends_with("os") =>
            {
                mk(
                    "CWE-78",
                    CMD,
                    "Tainted program/argv reaches exec*.",
                    Sel::All,
                    true,
                )
            }
            "strcpy" | "strcat" if is_c_recv(recv) => mk(
                "CWE-120",
                BOF,
                "Tainted source copied without bounds via C strcpy/strcat.",
                Sel::Index(1),
                true,
            ),
            "gets" if is_c_recv(recv) => mk(
                "CWE-120",
                BOF,
                "C gets() performs an unbounded read.",
                Sel::Unconditional,
                true,
            ),
            "sprintf" if is_c_recv(recv) => mk(
                "CWE-120",
                BOF,
                "Tainted value formatted without bounds via C sprintf.",
                Sel::All,
                true,
            ),
            "readFileAlloc" | "readFileAllocOptions" => mk(
                "CWE-22",
                PATH,
                "Tainted path reaches std.fs.Dir.readFileAlloc.",
                Sel::Index(1),
                true,
            ),
            "writeFile" | "writeFile2" => {
                let sel = if site
                    .args
                    .first()
                    .is_some_and(|a| a.trim_start().starts_with(".{"))
                {
                    Sel::Field("sub_path")
                } else {
                    Sel::Index(0)
                };
                mk(
                    "CWE-22",
                    PATH,
                    "Tainted path reaches std.fs.Dir.writeFile.",
                    sel,
                    true,
                )
            }
            "rename" | "symLink"
                if callee.contains("fs") || recv.to_ascii_lowercase().contains("dir") =>
            {
                mk(
                    "CWE-22",
                    PATH,
                    "Tainted path reaches std.fs rename/symLink.",
                    Sel::FirstN(2),
                    true,
                )
            }
            "openFile" | "readFile" | "createFile" | "deleteFile" | "deleteTree" | "deleteDir"
            | "openDir" | "makeDir" | "makePath" | "readLink" | "statFile" | "openIterableDir"
            | "openFileAbsolute" | "createFileAbsolute" | "deleteFileAbsolute"
            | "openDirAbsolute" | "deleteTreeAbsolute" | "accessAbsolute" | "copyFileAbsolute" => {
                mk(
                    "CWE-22",
                    PATH,
                    "Tainted path reaches a std.fs filesystem API.",
                    Sel::Index(0),
                    true,
                )
            }
            _ => None,
        }
    }

    /// pg.zig, zqlite, zig-sqlite, myzql, jetquery, okredis, mustache-zig.
    fn match_data_sink(
        &self,
        site: &CallSite,
        recv: &str,
        method: &str,
        mk: &Mk<'_>,
    ) -> Option<ZigSink> {
        const SQL: &str = "otto.verifier.zig.sql-injection";
        let lower = recv.to_ascii_lowercase();
        match method {
            "one" if is_db_recv(recv) => mk("CWE-89", SQL, "Tainted SQL reaches zig-sqlite db.one.", Sel::Index(1), true),
            "oneAlloc" if is_db_recv(recv) => mk("CWE-89", SQL, "Tainted SQL reaches zig-sqlite db.oneAlloc.", Sel::Index(2), true),
            "executeSql" | "execRaw" | "rawSql" => mk(
                "CWE-89",
                SQL,
                "Tainted raw SQL reaches JetQuery/database raw SQL execution.",
                Sel::SqlArg,
                true,
            ),
            "raw" if lower.contains("jetquery") || lower.contains("repo") || is_db_recv(recv) => {
                mk(
                    "CWE-89",
                    SQL,
                    "Tainted raw SQL reaches JetQuery raw SQL builder.",
                    Sel::SqlArg,
                    true,
                )
            }
            "exec" | "query" | "row" | "rows" | "execOpts" | "queryOpts" | "rowOpts" | "execNoArgs"
            | "prepare" | "execDynamic" | "prepareDynamic" | "execAlloc"
                if is_db_recv(recv)
                    || (method == "query"
                        && lower.contains("client")
                        && !lower.contains("http")
                        && !lower.contains("graphql")
                        && !lower.contains("redis")) =>
            {
                mk(
                    "CWE-89",
                    SQL,
                    "Tainted SQL text reaches a Zig database driver (bound parameter tuples are safe).",
                    Sel::SqlArg,
                    true,
                )
            }
            "send" | "sendAlloc" if lower.contains("redis") || lower.contains("client") => {
                let tuple_idx = if method == "sendAlloc" && site.args.len() >= 3 {
                    2
                } else {
                    1
                };
                if site
                    .args
                    .get(tuple_idx)
                    .is_some_and(|a| a.trim_start().starts_with(".{"))
                {
                    mk(
                        "CWE-943",
                        "otto.verifier.zig.redis-command-injection",
                        "Tainted Redis command name reaches okredis send (key/value args are safe).",
                        Sel::TupleFirst(tuple_idx),
                        true,
                    )
                } else {
                    None
                }
            }
            "renderText" | "allocRenderText" | "allocRenderTextWithOptions" | "parseText"
                if lower.contains("mustache") =>
            {
                mk(
                    "CWE-94",
                    "otto.verifier.zig.template-injection",
                    "Tainted template text reaches mustache-zig (render data is escaped).",
                    Sel::SqlArg,
                    true,
                )
            }
            _ => None,
        }
    }
}

impl Analyzer {
    fn record(&mut self, line: u64, sink: ZigSink) {
        let mask = cwe_to_mask(sink.cwe);
        let fire = sink.unconditional
            || (sink.detect && sink.values.iter().any(|v| v.is_tainted_for(mask)));
        let analysis = &mut self.ctx().analysis;
        if mask != 0 && !sink.unconditional {
            analysis
                .line_sink_args
                .entry((line, mask))
                .or_default()
                .extend(sink.values);
        }
        if fire {
            push_unique(analysis, line, sink.cwe, sink.rule_id, sink.message);
        }
    }

    /// Scans one reachable statement (or block header) for every modeled sink.
    fn process_statement(&mut self, stmt: &Stmt) -> bool {
        let text = stmt.text.as_str();
        let mut matched = false;
        for site in call_sites(text) {
            if let Some(sink) = self.match_sink(&site, text) {
                let line = line_of(stmt, site.offset);
                self.record(line, sink);
                matched = true;
            }
        }
        if self.statement_level_sinks(stmt) {
            matched = true;
        }
        matched
    }

    /// Assignment sinks (`res.body = x`), std.http Location headers, weak hashes, runtime safety.
    fn statement_level_sinks(&mut self, stmt: &Stmt) -> bool {
        let text = stmt.text.as_str();
        let masked = mask_literals(text);
        let mut matched = false;
        if let Some((lhs, rhs, _)) = split_assign(text) {
            let lhs = lhs.trim();
            if let Some(base) = lhs.strip_suffix(".content_type") {
                if is_resp_recv(base) {
                    let r = rhs.trim();
                    if r.contains(".HTML") || r.contains("text/html") {
                        self.ctx().resp_non_html = false;
                    } else if r.contains(".JSON")
                        || r.contains(".TEXT")
                        || r.contains(".BINARY")
                        || r.contains(".PLAIN")
                        || r.contains("application/json")
                        || r.contains("text/plain")
                    {
                        self.ctx().resp_non_html = true;
                    }
                }
            } else if let Some(base) = lhs.strip_suffix(".body") {
                if is_resp_recv(base) {
                    let v = self.eval(rhs);
                    let line = line_of(stmt, 0);
                    let detect = !self.ctx_ref().resp_non_html;
                    self.record(
                        line,
                        ZigSink {
                            cwe: "CWE-79",
                            rule_id: "otto.verifier.zig.xss",
                            message: "Tainted value assigned to an http.zig response body.",
                            values: vec![v],
                            unconditional: false,
                            detect,
                        },
                    );
                    matched = true;
                }
            }
        }
        let lower = text.to_ascii_lowercase();
        if let Some(at) = lower.find("\"location\"") {
            if let Some(val) = field_value(&text[at..], "value") {
                let v = self.eval(val);
                let line = line_of(stmt, at);
                self.record(
                    line,
                    ZigSink {
                        cwe: "CWE-601",
                        rule_id: "otto.verifier.zig.open-redirect",
                        message: "Tainted Location header value in a std.http response.",
                        values: vec![v],
                        unconditional: false,
                        detect: true,
                    },
                );
                matched = true;
            }
        }
        let fixed: [(&str, &str, &str, &str); 3] = [
            (
                "hash.Md5",
                "CWE-328",
                "otto.verifier.zig.weak-hash",
                "Weak cryptographic hash (MD5) used in Zig.",
            ),
            (
                "hash.Sha1",
                "CWE-328",
                "otto.verifier.zig.weak-hash",
                "Weak cryptographic hash (SHA-1) used in Zig.",
            ),
            (
                "@setRuntimeSafety(false)",
                "CWE-120",
                "otto.verifier.zig.runtime-safety-disabled",
                "Zig @setRuntimeSafety(false) disables bounds and overflow checks.",
            ),
        ];
        for (needle, cwe, rule, msg) in fixed {
            for (at, _) in masked.match_indices(needle) {
                let line = line_of(stmt, at);
                push_unique(&mut self.ctx().analysis, line, cwe, rule, msg);
                matched = true;
            }
        }
        matched
    }
}

fn push_unique(
    analysis: &mut MethodAnalysis,
    line: u64,
    cwe: &'static str,
    rule_id: &'static str,
    message: &'static str,
) {
    if !analysis
        .detected_sinks
        .iter()
        .any(|s| s.line == line && s.cwe == cwe)
    {
        analysis.detected_sinks.push(SinkObservation {
            line,
            cwe,
            rule_id,
            message,
        });
    }
}

// ---------------------------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------------------------

/// Analyzes a Zig source file: one span per `fn`/`test` body plus one file-level span
/// `(1, total_lines)` for top-level declarations (the smallest enclosing span wins).
pub(crate) fn analyze_zig_framework_source(source: &str) -> Vec<((u64, u64), MethodAnalysis)> {
    let total_lines = source.lines().count().max(1) as u64;
    let (stmts, balanced) = split_statements(source);
    let mut an = Analyzer::new();
    for stmt in &stmts {
        match stmt.kind {
            StmtKind::Open => an.open_block(stmt),
            StmtKind::Close => an.close_block(stmt),
            StmtKind::Simple => an.simple(stmt),
        }
    }
    // Unterminated functions (unbalanced source) still report, but as incomplete.
    while an.ctxs.len() > 1 {
        let ctx = an.ctxs.pop().expect("checked length");
        let mut analysis = ctx.analysis;
        analysis.incomplete = true;
        an.results.push(((ctx.start, total_lines), analysis));
    }
    let root = an.ctxs.pop().expect("root ctx");
    let mut results = an.results;
    let mut file_analysis = root.analysis;
    if !balanced {
        file_analysis.incomplete = true;
        for (_, a) in results.iter_mut() {
            a.incomplete = true;
        }
    }
    results.push(((1, total_lines), file_analysis));
    results
}

/// Cheap prefilter: false means the Zig source provably contains no modeled sink token.
pub(crate) fn might_contain_zig_sink(src: &str) -> bool {
    contains_any(src, SINK_TOKENS)
}

#[cfg(test)]
mod tests {
    use super::super::super::eval::{
        CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XSS,
    };
    use super::*;

    fn detected(src: &str) -> Vec<(u64, &'static str)> {
        let mut out: Vec<(u64, &'static str)> = analyze_zig_framework_source(src)
            .into_iter()
            .flat_map(|(_, a)| a.detected_sinks.into_iter().map(|s| (s.line, s.cwe)))
            .collect();
        out.sort();
        out
    }

    fn cwes(src: &str) -> Vec<&'static str> {
        detected(src).into_iter().map(|(_, c)| c).collect()
    }

    fn line_args(src: &str, line: u64, mask: u16) -> Vec<AbstractValue> {
        analyze_zig_framework_source(src)
            .into_iter()
            .filter(|((s, e), _)| line >= *s && line <= *e)
            .min_by_key(|((s, e), _)| e.saturating_sub(*s))
            .and_then(|(_, a)| a.line_sink_args.get(&(line, mask)).cloned())
            .unwrap_or_default()
    }

    // 1. std.http.Server & 2. std.http.Client
    #[test]
    fn std_http_server_and_client() {
        let xss = r#"
fn handle(req: *std.http.Server.Request, alloc: std.mem.Allocator) !void {
    const target = req.head.target;
    const html = try std.fmt.allocPrint(alloc, "<h1>{s}</h1>", .{target});
    try req.respond(html, .{ .extra_headers = &.{ .{ .name = "content-type", .value = "text/html" } } });
}
"#;
        assert_eq!(detected(xss), vec![(5, "CWE-79")]);

        // Plain-text / JSON response must NOT fire XSS.
        let json_safe = r#"
fn handle(req: *std.http.Server.Request) !void {
    const target = req.head.target;
    try req.respond(target, .{ .extra_headers = &.{ .{ .name = "content-type", .value = "application/json" } } });
}
"#;
        assert!(detected(json_safe).is_empty());

        // std.http Location header open redirect.
        let redir = r#"
fn handle(req: *std.http.Server.Request) !void {
    const next = req.head.target;
    try req.respond("", .{ .extra_headers = &.{ .{ .name = "location", .value = next } } });
}
"#;
        assert_eq!(detected(redir), vec![(4, "CWE-601")]);

        // std.http.Client.fetch SSRF (tainted URL fires; constant URL + tainted payload is safe).
        let ssrf = r#"
fn proxy(req: *std.http.Server.Request, client: *std.http.Client) !void {
    const url = req.head.target;
    _ = try client.fetch(.{ .location = .{ .url = url } });
}
"#;
        assert_eq!(detected(ssrf), vec![(4, "CWE-918")]);

        let safe_post = r#"
fn forward(req: *std.http.Server.Request, client: *std.http.Client) !void {
    const body = req.body;
    _ = try client.fetch(.{ .location = .{ .url = "https://api.internal/hook" }, .payload = body });
}
"#;
        assert!(detected(safe_post).is_empty());

        let open_ssrf = r#"
fn fetch_uri(req: *std.http.Server.Request, client: *std.http.Client) !void {
    const uri = try std.Uri.parse(req.head.target);
    _ = try client.open(.GET, uri, .{});
}
"#;
        assert_eq!(detected(open_ssrf), vec![(4, "CWE-918")]);
    }

    // 3. std.process.Child
    #[test]
    fn std_process_child() {
        let bad = r#"
fn exec_cmd(req: *http.Request, alloc: std.mem.Allocator) !void {
    const cmd = req.param("cmd") orelse "";
    var child = std.process.Child.init(&[_][]const u8{ "sh", "-c", cmd }, alloc);
    _ = try child.spawn();
    _ = try std.process.Child.run(.{ .allocator = alloc, .argv = &.{ "sh", "-c", cmd } });
}
"#;
        assert_eq!(detected(bad), vec![(4, "CWE-78"), (6, "CWE-78")]);

        let safe = r#"
fn version(alloc: std.mem.Allocator) !void {
    var child = std.process.Child.init(&[_][]const u8{ "git", "--version" }, alloc);
    _ = try child.spawn();
}
"#;
        assert!(detected(safe).is_empty());
        assert_eq!(
            line_args(safe, 3, CWE_MASK_CMDI),
            vec![AbstractValue::Clean]
        );
    }

    // 4. std.fs.Dir & path sanitizer
    #[test]
    fn std_fs_dir_and_basename_sanitizer() {
        let bad = r#"
fn files(req: *http.Request, dir: std.fs.Dir, alloc: std.mem.Allocator) !void {
    const p = req.param("file") orelse "";
    _ = try dir.openFile(p, .{});
    _ = try dir.readFileAlloc(alloc, p, 4096);
    _ = try dir.createFile(p, .{});
    try dir.deleteFile(p);
    try dir.writeFile(.{ .sub_path = p, .data = "ok" });
}
"#;
        assert_eq!(
            detected(bad),
            vec![
                (4, "CWE-22"),
                (5, "CWE-22"),
                (6, "CWE-22"),
                (7, "CWE-22"),
                (8, "CWE-22"),
            ]
        );

        // Constant sub_path with tainted data is NOT path traversal; std.fs.path.basename("..")
        // returns ".." so it is NOT a CWE-22 sanitizer!
        let safe_and_typed = r#"
fn safe_files(req: *http.Request, dir: std.fs.Dir) !void {
    const raw = req.param("file") orelse "";
    try dir.writeFile(.{ .sub_path = "report.txt", .data = raw });
    const base = std.fs.path.basename(raw);
    _ = try dir.openFile(base, .{});
    _ = std.c.system(base);
}
"#;
        assert_eq!(detected(safe_and_typed), vec![(6, "CWE-22"), (7, "CWE-78")]);
        assert!(line_args(safe_and_typed, 4, CWE_MASK_PATH)
            .iter()
            .all(|v| v.is_provably_safe_for(CWE_MASK_PATH)));
        assert_eq!(
            line_args(safe_and_typed, 6, CWE_MASK_PATH),
            vec![AbstractValue::Tainted]
        );
    }

    // 5. std.crypto.hash & @setRuntimeSafety(false) + dead-branch pruning
    #[test]
    fn crypto_runtime_safety_and_dead_branches() {
        let src = r#"
fn hash_and_dead(req: *http.Request) void {
    const x = req.param("x") orelse "";
    var h1 = std.crypto.hash.Md5.init(.{});
    var h2 = std.crypto.hash.Sha1.init(.{});
    @setRuntimeSafety(false);
    if (false) {
        var dead_h = std.crypto.hash.Md5.init(.{});
        _ = std.c.system(x);
        @setRuntimeSafety(false);
    }
    if (comptime false) {
        _ = std.c.popen(x, "r");
    }
    if (true) {
        _ = std.c.system("echo ok");
    } else {
        _ = std.c.system(x);
    }
    _ = h1;
    _ = h2;
}
"#;
        assert_eq!(
            detected(src),
            vec![(4, "CWE-328"), (5, "CWE-328"), (6, "CWE-120")]
        );
        // Constant `std.c.system("echo ok")` on line 16 records Clean for refutation.
        assert_eq!(
            line_args(src, 16, CWE_MASK_CMDI),
            vec![AbstractValue::Clean]
        );
        // Dead branch lines are recorded in pruned_ranges.
        let spans = analyze_zig_framework_source(src);
        let fn_analysis = spans.iter().find(|((s, _), _)| *s == 2).unwrap();
        assert!(!fn_analysis.1.pruned_ranges.is_empty());
        assert!(!fn_analysis.1.reachable_lines.contains(&9));
        assert!(!fn_analysis.1.reachable_lines.contains(&18));
    }

    // 6. C interop (`std.c` / `@cImport`)
    #[test]
    fn c_interop_and_cgi() {
        let bad = r#"
fn legacy(dst: [*c]u8) void {
    const q = std.c.getenv("QUERY_STRING");
    _ = std.c.system(q);
    _ = std.c.popen(q, "r");
    _ = std.c.strcpy(dst, q);
    _ = c.gets(dst);
}
"#;
        assert_eq!(
            detected(bad),
            vec![(4, "CWE-78"), (5, "CWE-78"), (6, "CWE-120"), (7, "CWE-120"),]
        );

        // Generic env var (`HOME`) is NEVER attacker-tainted.
        let safe_env = r#"
fn home() void {
    const h = std.c.getenv("HOME");
    _ = std.c.system(h);
}
"#;
        assert!(detected(safe_env).is_empty());
    }

    // 7-14. Web frameworks: Zap, http.zig, Jetzig, Zzz, Tokamak, Apple Pie, Zinc, Ox
    #[test]
    fn zig_web_frameworks() {
        let zap = r#"
fn on_request(r: zap.Request) void {
    const name = r.getParamStr("name") orelse "";
    const next = r.getHeader("x-next") orelse "/";
    r.sendBody(name) catch {};
    r.redirectTo(next, null) catch {};
    r.sendFile(name) catch {};
}
"#;
        assert_eq!(
            detected(zap),
            vec![(5, "CWE-79"), (6, "CWE-601"), (7, "CWE-22")]
        );

        let httpz = r#"
fn handler(req: *httpz.Request, res: *httpz.Response) !void {
    const q = try req.query();
    const id = req.param("id") orelse "";
    res.body = id;
    res.header("Location", q);
    try res.json(.{ .id = id }, .{});
}
fn json_handler(req: *httpz.Request, res: *httpz.Response) !void {
    const raw = req.header("x-id") orelse "";
    res.content_type = .JSON;
    res.body = raw;
}
"#;
        assert_eq!(detected(httpz), vec![(5, "CWE-79"), (6, "CWE-601")]);

        let jetzig = r#"
pub fn index(request: *jetzig.Request) !jetzig.View {
    const params = try request.params();
    return request.redirect(params, .found);
}
"#;
        assert_eq!(detected(jetzig), vec![(4, "CWE-601")]);

        let zzz = r#"
fn zzz_handler(ctx: *const zzz.Context) !void {
    const uri = ctx.request.uri;
    ctx.response.setBody(uri);
    try ctx.respond(.{ .mime = .HTML, .body = uri });
    try ctx.respond(.{ .mime = .JSON, .body = uri });
}
"#;
        assert_eq!(detected(zzz), vec![(4, "CWE-79"), (5, "CWE-79")]);

        let zinc_tokamak_applepie_ox = r#"
fn zinc_h(ctx: *zinc.Context) !void {
    const q = ctx.getQuery("q") orelse "";
    try ctx.html(q, .{});
    try ctx.redirect(q, .{});
}
fn tokamak_h(ctx: *tk.Context) !void {
    const p = ctx.req.param("p") orelse "";
    try ctx.res.html(p);
}
fn apple_pie_h(request: ap.Request, response: *ap.Response) !void {
    const p = request.path();
    try response.writer().writeAll(p);
}
fn ox_h(req: *ox.Request, res: *ox.Response) !void {
    const next = req.header("next") orelse "/";
    try res.redirect(next);
}
"#;
        assert_eq!(
            detected(zinc_tokamak_applepie_ox),
            vec![
                (4, "CWE-79"),
                (5, "CWE-601"),
                (9, "CWE-79"),
                (13, "CWE-79"),
                (17, "CWE-601"),
            ]
        );
    }

    // 15-18. Databases: pg.zig, zqlite, zig-sqlite, myzql, jetquery (SQLi vs parameterized safe)
    #[test]
    fn zig_databases_and_parameterized_exemptions() {
        let bad = r#"
fn db_vulns(req: *httpz.Request, pool: *pg.Pool, conn: zqlite.Conn, db: *sqlite.Db, client: *myzql.Conn, repo: *jetquery.Repo, alloc: std.mem.Allocator) !void {
    const id = req.param("id") orelse "";
    const sql = try std.fmt.allocPrint(alloc, "SELECT * FROM users WHERE id = {s}", .{id});
    _ = try pool.exec(sql, .{});
    _ = try pool.query(sql, .{});
    _ = try conn.exec(sql, .{});
    _ = try db.exec(sql, .{}, .{});
    _ = try db.one(User, sql, .{}, .{});
    _ = try db.oneAlloc(User, alloc, sql, .{}, .{});
    _ = try client.query(alloc, sql);
    _ = try jetquery.raw(sql);
    var buf: [256]u8 = undefined;
    _ = try std.fmt.bufPrint(&buf, "DELETE FROM users WHERE id = {s}", .{id});
    _ = try conn.exec(&buf, .{});
}
"#;
        assert_eq!(
            detected(bad),
            vec![
                (5, "CWE-89"),
                (6, "CWE-89"),
                (7, "CWE-89"),
                (8, "CWE-89"),
                (9, "CWE-89"),
                (10, "CWE-89"),
                (11, "CWE-89"),
                (12, "CWE-89"),
                (15, "CWE-89"),
            ]
        );

        // Parameterized queries with tainted bound args MUST NEVER fire, and record Clean!
        let safe = r#"
fn db_safe(req: *httpz.Request, pool: *pg.Pool, conn: zqlite.Conn, db: *sqlite.Db, alloc: std.mem.Allocator) !void {
    const id = req.param("id") orelse "";
    _ = try pool.exec("SELECT * FROM users WHERE id = $1", .{id});
    _ = try pool.query("SELECT * FROM users WHERE id = $1", .{id});
    _ = try conn.exec("SELECT * FROM users WHERE id = ?", .{id});
    _ = try db.one(User, "SELECT * FROM users WHERE id = ?", .{}, .{id});
    const parsed = std.fmt.parseInt(i64, id, 10) catch 0;
    const num_sql = try std.fmt.allocPrint(alloc, "SELECT * FROM users WHERE id = {d}", .{parsed});
    _ = try pool.exec(num_sql, .{});
}
"#;
        assert!(detected(safe).is_empty());
        assert_eq!(
            line_args(safe, 4, CWE_MASK_SQLI),
            vec![AbstractValue::Clean]
        );
        assert!(line_args(safe, 10, CWE_MASK_SQLI)
            .iter()
            .all(|v| v.is_provably_safe_for(CWE_MASK_SQLI)));
    }

    // 19-21. okredis, curl-zig, mustache-zig, CWE-typed sanitizer isolation
    #[test]
    fn okredis_curl_mustache_and_sanitizer_isolation() {
        let src = r#"
fn extras(req: *httpz.Request, redis: *okredis.Client, easy: *curl.Easy, alloc: std.mem.Allocator, writer: anytype) !void {
    const raw = req.param("x") orelse "";
    _ = try redis.send(void, .{ raw, "k" });
    _ = try redis.send(void, .{ "GET", raw });
    _ = try redis.sendAlloc(void, alloc, .{ raw, "k" });
    try easy.setUrl(raw);
    _ = try mustache.renderText(raw, .{ .a = 1 }, writer);
    _ = try mustache.renderText("<b>{{x}}</b>", .{ .x = raw }, writer);
    _ = try mustache.allocRenderText(alloc, raw, .{ .a = 1 });
    const escaped = try html.escapeHtml(alloc, raw);
    _ = try mustache.allocRenderText(alloc, escaped, .{});
    const local_fake = try escapeHtml(alloc, raw);
    _ = try mustache.allocRenderText(alloc, local_fake, .{});
}
"#;
        assert_eq!(
            detected(src),
            vec![
                (4, "CWE-943"),
                (6, "CWE-943"),
                (7, "CWE-918"),
                (8, "CWE-94"),
                (10, "CWE-94"),
                (12, "CWE-94"), // HTML escaper does NOT sanitize CWE-94 template injection!
                (14, "CWE-94"),
            ]
        );
        // Line 5 (`GET` with tainted key) and line 9 (constant template with tainted data) are safe.
        assert_eq!(line_args(src, 9, CWE_MASK_CODE), vec![AbstractValue::Clean]);
        assert_eq!(
            line_args(src, 12, CWE_MASK_CODE),
            vec![AbstractValue::Sanitized(CWE_MASK_XSS)]
        );
        // Bare `escapeHtml(alloc, raw)` without a known library module prefix must NOT sanitize XSS!
        assert_eq!(
            line_args(src, 14, CWE_MASK_CODE),
            vec![AbstractValue::Tainted]
        );

        // Non-HTTP client must NOT fire SSRF.
        let non_http = r#"
fn non_http(req: *httpz.Request, redis_client: *okredis.Client) !void {
    const k = req.param("k") orelse "";
    _ = try redis_client.fetch(k);
}
"#;
        assert!(cwes(non_http).is_empty());
    }

    #[test]
    fn prefilter_and_redirect_mask() {
        assert!(might_contain_zig_sink("try dir.openFile(p, .{});"));
        assert!(might_contain_zig_sink(
            "var h = std.crypto.hash.Md5.init(.{});"
        ));
        assert!(might_contain_zig_sink("r.redirectTo(u, null);"));
        assert!(!might_contain_zig_sink(
            "pub fn add(a: i32, b: i32) i32 { return a + b; }"
        ));
        let r = r#"
fn f(r: zap.Request) !void {
    try r.redirectTo("/home", null);
}
"#;
        assert!(detected(r).is_empty());
        assert_eq!(
            line_args(r, 3, CWE_MASK_REDIRECT),
            vec![AbstractValue::Clean]
        );
    }

    #[test]
    fn unmodeled_calls_and_out_params_stay_unknown() {
        // Uppercase struct/namespace calls and allocator-named receivers must NEVER fold to Clean.
        let src = r#"
fn external_sources() !void {
    const x = try ExternalReader.next();
    _ = std.c.system(x);
    const y = try client_alloc.readMsg();
    _ = std.c.system(y);
    var buf = "ls";
    try fillFromSocket(&buf);
    _ = std.c.system(&buf);
}
"#;
        assert!(detected(src).is_empty());
        assert_eq!(
            line_args(src, 4, CWE_MASK_CMDI),
            vec![AbstractValue::Unknown]
        );
        assert_eq!(
            line_args(src, 6, CWE_MASK_CMDI),
            vec![AbstractValue::Unknown]
        );
        assert_eq!(
            line_args(src, 9, CWE_MASK_CMDI),
            vec![AbstractValue::Unknown]
        );
    }

    #[test]
    fn default_deny_incomplete_and_havoc_repros() {
        let fn_analysis = |src: &str, start_line: u64| {
            analyze_zig_framework_source(src)
                .into_iter()
                .find(|((s, _), _)| *s == start_line)
                .map(|(_, a)| a)
                .expect("expected function analysis")
        };

        // Repro 1: single-line `if (...) |c| cmd = c;` payload capture + non-bare LHS.
        let r1 = r#"
fn repro_capture(r: zap.Request, a: std.mem.Allocator) void {
    var cmd: [*:0]const u8 = "uptime";
    if (r.getParamStr(a, "c", false) catch null) |c| cmd = c;
    _ = std.c.system(cmd);
}
"#;
        let a1 = fn_analysis(r1, 2);
        assert!(a1.incomplete);
        assert_eq!(
            a1.line_sink_args.get(&(5, CWE_MASK_CMDI)),
            Some(&vec![AbstractValue::Unknown])
        );

        // Repro 2: writer alias `const w = list.writer(); w.print(...)`.
        let r2 = r#"
fn repro_writer(r: zap.Request, alloc: std.mem.Allocator) void {
    var list = std.ArrayList(u8).init(alloc);
    const w = list.writer();
    w.print("ls {s}", .{r.query}) catch {};
    _ = std.c.system(list.items);
}
"#;
        let a2 = fn_analysis(r2, 2);
        assert!(a2.incomplete);
        assert_eq!(
            a2.line_sink_args.get(&(6, CWE_MASK_CMDI)),
            Some(&vec![AbstractValue::Unknown])
        );

        // Repro 3: brace-less `if (c) cmd = x;`.
        let r3 = r#"
fn repro_braceless_if(req: *std.http.Server.Request) void {
    var cmd: [*:0]const u8 = "ls";
    if (req.head.target.len > 1) cmd = req.head.target;
    _ = std.c.system(cmd);
}
"#;
        let a3 = fn_analysis(r3, 2);
        assert!(a3.incomplete);
        assert_eq!(
            a3.line_sink_args.get(&(5, CWE_MASK_CMDI)),
            Some(&vec![AbstractValue::Unknown])
        );

        // Repro 4: switch prong `.a => cmd = x,`.
        let r4 = r#"
fn repro_switch_prong(k: u8, x: [*:0]const u8) void {
    var cmd: [*:0]const u8 = "ls";
    switch (k) {
        .a => cmd = x,
        else => {},
    }
    _ = std.c.system(cmd);
}
"#;
        let a4 = fn_analysis(r4, 2);
        assert!(a4.incomplete);
        assert_eq!(
            a4.line_sink_args.get(&(8, CWE_MASK_CMDI)),
            Some(&vec![AbstractValue::Unknown])
        );

        // Pure straight-line function stays complete (`incomplete == false`) and records Clean.
        let straight = r#"
fn straight_line_safe() void {
    const cmd = "echo ok";
    _ = std.c.system(cmd);
}
"#;
        let a_ok = fn_analysis(straight, 2);
        assert!(!a_ok.incomplete);
        assert_eq!(
            a_ok.line_sink_args.get(&(4, CWE_MASK_CMDI)),
            Some(&vec![AbstractValue::Clean])
        );
    }
}
