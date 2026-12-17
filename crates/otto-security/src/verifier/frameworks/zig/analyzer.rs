//! Abstract interpreter and statement-level sink driver for Zig.

use std::collections::{HashMap, HashSet};

use super::super::super::eval::{cwe_to_mask, AbstractValue, MethodAnalysis, SinkObservation};
use super::data_sinks::match_data_sink;
use super::scanner::{
    call_sites, collect_idents, field_value, has_non_straight_line_syntax, header_captures,
    header_if_const, is_allocator_name, is_fn_header, is_ident_char, is_loop_header, is_type_like,
    line_of, mask_literals, matching_close, split_args, split_assign, stmt_lines, strip_prefixes,
    CallSite, Stmt, ZIG_KEYWORDS,
};
use super::sources::{contains_source, zig_sanitizer_mask, PURE_STD, REQ_RECVS};
use super::system_sinks::match_system_sink;
use super::web_sinks::match_web_sink;

pub(super) type SpanAnalysis = ((u64, u64), MethodAnalysis);

#[derive(Default)]
pub(super) struct Ctx {
    pub(super) analysis: MethodAnalysis,
    env: HashMap<String, AbstractValue>,
    mutable: HashSet<String>,
    resp_non_html: bool,
    pub(super) start: u64,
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
pub(super) struct ZigSink {
    pub(super) cwe: &'static str,
    pub(super) rule_id: &'static str,
    pub(super) message: &'static str,
    pub(super) values: Vec<AbstractValue>,
    pub(super) unconditional: bool,
    pub(super) detect: bool,
}

/// Which arguments of a call a sink inspects.
pub(super) enum Sel<'a> {
    Index(usize),
    FirstN(usize),
    Range(usize, usize),
    All,
    Field(&'a str),
    SqlArg,
    TupleFirst(usize),
    Unconditional,
}

pub(super) type Mk<'m> =
    dyn Fn(&'static str, &'static str, &'static str, Sel<'_>, bool) -> Option<ZigSink> + 'm;

pub(super) fn is_resp_recv(recv: &str) -> bool {
    let base = recv.trim_end_matches(".writer()");
    let last = base.rsplit('.').next().unwrap_or(base).to_ascii_lowercase();
    matches!(last.as_str(), "res" | "resp" | "response" | "rsp")
}

pub(super) fn is_req_recv(recv: &str) -> bool {
    REQ_RECVS.contains(&recv)
}

pub(super) fn is_db_recv(recv: &str) -> bool {
    let last = recv.rsplit('.').next().unwrap_or(recv).to_ascii_lowercase();
    if [
        "http", "api", "graphql", "gql", "redis", "mongo", "s3", "grpc", "dns", "lmdb",
    ]
    .iter()
    .any(|n| last.contains(n))
    {
        return false;
    }
    [
        "conn", "pool", "db", "stmt", "sqlite", "mysql", "database", "session",
    ]
    .iter()
    .any(|n| last.contains(n))
        || matches!(last.as_str(), "tx" | "txn" | "pg")
}

pub(super) fn is_http_client_recv(recv: &str) -> bool {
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

pub(super) fn is_c_recv(recv: &str) -> bool {
    matches!(recv, "c" | "std.c" | "libc" | "cstd")
}

pub(super) struct Analyzer {
    pub(super) ctxs: Vec<Ctx>,
    frames: Vec<Frame>,
    pub(super) results: Vec<SpanAnalysis>,
}

impl Analyzer {
    pub(super) fn new() -> Self {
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

    fn eval_identifiers(&self, masked: &str) -> AbstractValue {
        let bytes = masked.as_bytes();
        let mut acc = AbstractValue::Clean;
        let mut i = 0;
        let mut prev_sig: u8 = b' ';
        while i < bytes.len() {
            let c = bytes[i] as char;
            if c == '"' || c == '\'' {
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

    fn eval_sanitizer(&self, t: &str) -> Option<AbstractValue> {
        let open = t.find('(')?;
        let callee = t[..open].trim();
        let mask = zig_sanitizer_mask(callee)?;
        let masked = mask_literals(t);
        let close = matching_close(&masked, open)?;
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

    pub(super) fn open_block(&mut self, stmt: &Stmt) {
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

    pub(super) fn close_block(&mut self, stmt: &Stmt) {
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

    pub(super) fn simple(&mut self, stmt: &Stmt) {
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

    fn check_and_havoc_aliases(&mut self, masked: &str) {
        let bytes = masked.as_bytes();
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

    fn select(&self, site: &CallSite, sel: Sel<'_>) -> Vec<AbstractValue> {
        let ev = |a: &String| self.eval(a);
        match sel {
            Sel::Index(i) => vec![site.args.get(i).map(ev).unwrap_or(AbstractValue::Unknown)],
            Sel::FirstN(n) => site.args.iter().take(n).map(ev).collect(),
            Sel::Range(s, e) => site
                .args
                .iter()
                .skip(s)
                .take(e.saturating_sub(s))
                .map(ev)
                .collect(),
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
        if let Some(s) = match_web_sink(site, recv, method, html, &mk) {
            return Some(s);
        }
        if let Some(s) = match_system_sink(site, callee, recv, method, &mk) {
            return Some(s);
        }
        match_data_sink(site, recv, method, &mk)
    }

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
        if field_value(text, "skip_verification").is_some_and(|v| v.trim() == "true") {
            let line = line_of(stmt, text.find("skip_verification").unwrap_or(0));
            push_unique(
                &mut self.ctx().analysis,
                line,
                "CWE-295",
                "otto.verifier.zig.tls-skip-verify",
                "std.crypto.tls.Client skip_verification = true disables TLS certificate validation.",
            );
            matched = true;
        }
        let fixed: [(&str, &str, &str, &str); 7] = [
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
                "hash.Md4",
                "CWE-328",
                "otto.verifier.zig.weak-hash",
                "Weak cryptographic hash (MD4) used in Zig.",
            ),
            (
                "hash.Ripemd160",
                "CWE-328",
                "otto.verifier.zig.weak-hash",
                "Weak cryptographic hash (RIPEMD-160) used in Zig.",
            ),
            (
                "HmacMd5",
                "CWE-328",
                "otto.verifier.zig.weak-hash",
                "Weak cryptographic HMAC (HMAC-MD5) used in Zig.",
            ),
            (
                "HmacSha1",
                "CWE-328",
                "otto.verifier.zig.weak-hash",
                "Weak cryptographic HMAC (HMAC-SHA1) used in Zig.",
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
