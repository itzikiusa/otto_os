//! Abstract interpreter and statement-level sink driver for Zig.

use std::collections::{HashMap, HashSet};

use super::super::super::eval::{
    cwe_to_mask, AbstractValue, MethodAnalysis, SinkObservation, CWE_MASK_PATH, CWE_MASK_REDIRECT,
    CWE_MASK_SSRF, CWE_MASK_XSS,
};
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
    normalized: HashSet<String>,
    no_parent_steps: HashSet<String>,
    fn_name: String,
    fn_header: String,
    prng_vars: HashMap<String, u64>,
    pending_html_format_sinks: Vec<SinkObservation>,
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
    seed_pub_params: bool,
    called_fns: HashSet<String>,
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
            seed_pub_params: false,
            called_fns: HashSet::new(),
        }
    }

    pub(super) fn for_single_file(stmts: &[Stmt]) -> Self {
        let mut an = Self::new();
        an.seed_pub_params = true;
        // Collect function names called anywhere in this file so internal helpers aren't blindly seeded.
        let mut defined: HashSet<String> = HashSet::new();
        for s in stmts {
            if is_fn_header(s.text.trim()) {
                let name = extract_zig_fn_name(s.text.trim());
                if !name.is_empty() {
                    defined.insert(name);
                }
            }
        }
        let mut current_fn = String::new();
        for s in stmts {
            if is_fn_header(s.text.trim()) {
                current_fn = extract_zig_fn_name(s.text.trim());
                continue;
            }
            for site in call_sites(&s.text) {
                let m = site.callee.rsplit('.').next().unwrap_or(&site.callee);
                if defined.contains(m) && m != current_fn {
                    an.called_fns.insert(m.to_owned());
                }
            }
        }
        an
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
            let mut inherited: HashMap<String, AbstractValue> = {
                let root = &self.ctxs[0];
                root.env
                    .iter()
                    .filter(|(k, _)| !root.mutable.contains(*k))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            };
            let fn_name = extract_zig_fn_name(header);
            // Standalone exported `pub fn` APIs taking `[]const u8` / C-string parameters (without
            // an explicit Request/Context param and not called internally in the same file) receive
            // external caller input; safe parameterized SQL, fixed non-shell argv, and path guards
            // still stay 0 FP.
            if self.seed_pub_params
                && header.starts_with("pub ")
                && !self.called_fns.contains(&fn_name)
                && !zig_header_has_request_param(header)
            {
                for pname in extract_zig_pub_string_params(header) {
                    inherited.entry(pname).or_insert(AbstractValue::Tainted);
                }
            }
            self.ctxs.push(Ctx {
                env: inherited,
                fn_name,
                fn_header: header.to_owned(),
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
            if !dead {
                self.apply_zig_positive_guard(header);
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
            let mut ctx = self.ctxs.pop().expect("checked length");
            // Flush deferred unescaped HTML format sinks only if no downstream response sink already
            // reported CWE-79 in this function and the response was not set to JSON/plain text.
            if !ctx.pending_html_format_sinks.is_empty()
                && !ctx.resp_non_html
                && !ctx
                    .analysis
                    .detected_sinks
                    .iter()
                    .any(|s| s.cwe == "CWE-79")
            {
                for obs in ctx.pending_html_format_sinks.drain(..) {
                    push_unique(
                        &mut ctx.analysis,
                        obs.line,
                        obs.cwe,
                        obs.rule_id,
                        obs.message,
                    );
                }
            }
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
        self.apply_zig_early_return_guard(text);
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
                    let is_norm = is_zig_path_normalizer(rhs);
                    let ctx = self.ctx();
                    if is_var {
                        ctx.mutable.insert(name.clone());
                    }
                    if is_norm {
                        ctx.normalized.insert(name.clone());
                    } else {
                        ctx.normalized.remove(&name);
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
            } else {
                self.check_zig_html_format_sink(&site, stmt);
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
        // Weak non-cryptographic PRNG (`DefaultPrng`/`Xoshiro256`/`Pcg`/`Sfc64`/`Xoroshiro128`)
        // used in a security/secret context (tokens, keys, nonces, passwords, sessions, OTPs).
        const WEAK_PRNGS: &[&str] = &["DefaultPrng", "Xoshiro256", "Pcg", "Sfc64", "Xoroshiro128"];
        if WEAK_PRNGS.iter().any(|p| masked.contains(p)) {
            let line = line_of(stmt, 0);
            if let Some((lhs, _, _)) = split_assign(text) {
                let var = extract_zig_decl_name(lhs);
                if !var.is_empty() {
                    self.ctx().prng_vars.insert(var.to_owned(), line);
                }
            }
            let fn_secret = is_zig_secret_ident(&self.ctx_ref().fn_name)
                || is_zig_secret_ident(&self.ctx_ref().fn_header);
            let lhs_secret = split_assign(text).is_some_and(|(lhs, _, _)| is_zig_secret_ident(lhs));
            if fn_secret || lhs_secret {
                push_unique(
                    &mut self.ctx().analysis,
                    line,
                    "CWE-338",
                    "otto.verifier.zig.weak-random",
                    "Non-cryptographic PRNG (DefaultPrng/Xoshiro/Pcg) used for security secret; use std.crypto.random.",
                );
                matched = true;
            }
        } else if let Some((lhs, rhs, _)) = split_assign(text) {
            // `const token = prng.random().int(u64);` where `prng` was initialized with a weak PRNG.
            if is_zig_secret_ident(lhs) {
                let prng_line = self.ctx_ref().prng_vars.iter().find_map(|(var, &ln)| {
                    (rhs.contains(&format!("{var}.random("))
                        || rhs.contains(&format!("{var}.next(")))
                    .then_some(ln)
                });
                if let Some(line) = prng_line {
                    push_unique(
                        &mut self.ctx().analysis,
                        line,
                        "CWE-338",
                        "otto.verifier.zig.weak-random",
                        "Non-cryptographic PRNG (DefaultPrng/Xoshiro/Pcg) used for security secret; use std.crypto.random.",
                    );
                    matched = true;
                }
            }
        }
        matched
    }

    /// Detects unescaped tainted values interpolated into HTML markup via `std.fmt.allocPrint` /
    /// `bufPrint` (deferred until function close so downstream `req.respond` sinks aren't duplicated).
    fn check_zig_html_format_sink(&mut self, site: &CallSite, stmt: &Stmt) {
        let method = site.callee.rsplit('.').next().unwrap_or(&site.callee);
        if !matches!(
            method,
            "allocPrint" | "allocPrintZ" | "bufPrint" | "bufPrintZ"
        ) {
            return;
        }
        if site.args.len() < 3 {
            return;
        }
        let fmt_raw = site.args[1].trim();
        let Some(fmt) = crate::verifier::frameworks::literal_text(fmt_raw) else {
            return;
        };
        let lower = fmt.to_ascii_lowercase();
        let has_html_tag = [
            "<html", "<body", "<h1", "<h2", "<h3", "<div", "<span", "<p>", "<p ", "<script", "<a ",
            "<img ", "<form", "<table", "<tr", "<td", "<li", "<ul",
        ]
        .iter()
        .any(|tag| lower.contains(tag));
        if !has_html_tag || !fmt.contains("{s}") {
            return;
        }
        let tuple_val = self.eval(&site.args[2]);
        if tuple_val.is_tainted_for(CWE_MASK_XSS) {
            let line = line_of(stmt, site.offset);
            self.ctx().pending_html_format_sinks.push(SinkObservation {
                line,
                cwe: "CWE-79",
                rule_id: "otto.verifier.zig.xss",
                message: "Unsanitized user input interpolated into HTML markup via std.fmt.allocPrint/bufPrint.",
            });
        }
    }

    /// Refines path/URL variables on early-return guards like:
    /// `if (std.mem.indexOf(u8, name, "..") != null) return error.InvalidPath;`
    /// `if (!std.mem.startsWith(u8, resolved, "/var/data/")) return error.Forbidden;`
    /// `if (!std.mem.eql(u8, host, "api.example.com")) return error.Forbidden;`
    fn apply_zig_early_return_guard(&mut self, text: &str) {
        let trimmed = text.trim();
        let Some(rest) = trimmed.strip_prefix("if") else {
            return;
        };
        let rest = rest.trim_start();
        if !rest.starts_with('(') {
            return;
        }
        let masked = mask_literals(rest);
        let Some(close) = matching_close(&masked, 0) else {
            return;
        };
        let body = rest[close + 1..].trim();
        if !body.starts_with("return") {
            return;
        }
        let cond = rest[1..close].trim();
        // `if (std.mem.indexOf(u8, x, "..") != null) return ...;`
        if cond.contains("indexOf(") && cond.contains("\"..\"") && cond.contains("!= null") {
            if let Some(var) = zig_mem_second_arg(cond, "indexOf(") {
                self.ctx().no_parent_steps.insert(var);
            }
        }
        if (cond.contains("indexOfScalar(") || cond.contains("indexOf("))
            && (cond.contains("'/'") || cond.contains("\"/\""))
            && cond.contains("!= null")
        {
            if let Some(var) = zig_mem_second_arg(cond, "indexOfScalar(")
                .or_else(|| zig_mem_second_arg(cond, "indexOf("))
            {
                if self.ctx_ref().no_parent_steps.contains(&var) {
                    let cur = self.lookup(&var);
                    self.ctx()
                        .env
                        .insert(var, cur.with_sanitized(CWE_MASK_PATH));
                }
            }
        }
        // `if (!std.mem.startsWith(u8, resolved, "/var/data/")) return ...;`
        if let Some(inner) = cond.strip_prefix('!').map(str::trim) {
            self.apply_zig_starts_with_or_allowlist(inner);
        }
    }

    fn apply_zig_positive_guard(&mut self, header: &str) {
        let trimmed = header.trim();
        let Some(rest) = trimmed.strip_prefix("if") else {
            return;
        };
        let rest = rest.trim_start();
        if !rest.starts_with('(') {
            return;
        }
        let masked = mask_literals(rest);
        let Some(close) = matching_close(&masked, 0) else {
            return;
        };
        let cond = rest[1..close].trim();
        if !cond.starts_with('!') {
            self.apply_zig_starts_with_or_allowlist(cond);
        }
    }

    fn apply_zig_starts_with_or_allowlist(&mut self, cond: &str) {
        if let Some(pos) = cond.find("startsWith(") {
            let rest = &cond[pos + "startsWith(".len()..];
            let args = split_args(rest.trim_end_matches(')'));
            if args.len() >= 3 {
                let target = args[1].trim();
                let base = args[2].trim();
                let target_ok = target.chars().all(is_ident_char)
                    && (self.ctx_ref().normalized.contains(target)
                        || self.ctx_ref().no_parent_steps.contains(target));
                let base_ok = is_nontrivial_zig_base(base, &self.ctx_ref().env);
                if target_ok && base_ok {
                    let cur = self.lookup(target);
                    self.ctx()
                        .env
                        .insert(target.to_owned(), cur.with_sanitized(CWE_MASK_PATH));
                }
            }
        } else if let Some(pos) = cond.find("eql(") {
            let rest = &cond[pos + "eql(".len()..];
            let args = split_args(rest.trim_end_matches(')'));
            if args.len() >= 3 {
                let (a, b) = (args[1].trim(), args[2].trim());
                let (var, lit) = if b.starts_with('"') {
                    (a, b)
                } else if a.starts_with('"') {
                    (b, a)
                } else {
                    return;
                };
                if var.chars().all(is_ident_char) && lit.len() > 2 {
                    let cur = self.lookup(var);
                    self.ctx().env.insert(
                        var.to_owned(),
                        cur.with_sanitized(CWE_MASK_REDIRECT | CWE_MASK_SSRF | CWE_MASK_PATH),
                    );
                }
            }
        }
    }
}

fn extract_zig_fn_name(header: &str) -> String {
    let Some(pos) = header.find("fn ") else {
        return String::new();
    };
    header[pos + 3..]
        .trim_start()
        .chars()
        .take_while(|c| is_ident_char(*c))
        .collect()
}

fn extract_zig_decl_name(lhs: &str) -> &str {
    let trimmed = lhs
        .trim()
        .trim_start_matches("pub ")
        .trim_start_matches("const ")
        .trim_start_matches("var ")
        .trim();
    trimmed.split(':').next().unwrap_or(trimmed).trim()
}

fn zig_header_has_request_param(header: &str) -> bool {
    let Some(open) = header.find('(') else {
        return false;
    };
    let masked = mask_literals(header);
    let Some(close) = matching_close(&masked, open) else {
        return false;
    };
    let params = &header[open + 1..close];
    params.contains("Request") || params.contains("Context")
}

/// Extracts `const` byte-slice / C-string parameters (`[]const u8`, `[:0]const u8`, `[*:0]const u8`,
/// `[*c]const u8`) from a standalone `pub fn` header.
fn extract_zig_pub_string_params(header: &str) -> Vec<String> {
    let Some(open) = header.find('(') else {
        return Vec::new();
    };
    let masked = mask_literals(header);
    let Some(close) = matching_close(&masked, open) else {
        return Vec::new();
    };
    split_args(&header[open + 1..close])
        .into_iter()
        .filter_map(|arg| {
            let (name, ty) = arg.split_once(':')?;
            let name = name.trim();
            let ty = ty.trim().trim_start_matches('?').trim();
            let is_str = matches!(
                ty,
                "[]const u8" | "[:0]const u8" | "[*:0]const u8" | "[*c]const u8"
            );
            (is_str && !name.is_empty() && name.chars().all(is_ident_char)).then(|| name.to_owned())
        })
        .collect()
}

fn is_zig_path_normalizer(rhs: &str) -> bool {
    rhs.contains("std.fs.path.resolve(")
        || rhs.contains(".realpathAlloc(")
        || rhs.contains("std.fs.realpathAlloc(")
        || rhs.contains("std.fs.realpath(")
        || rhs.contains(".realpath(")
}

fn zig_mem_second_arg(cond: &str, needle: &str) -> Option<String> {
    let pos = cond.find(needle)?;
    let rest = &cond[pos + needle.len()..];
    let args = split_args(rest.split(')').next().unwrap_or(rest));
    let target = args.get(1)?.trim();
    target.chars().all(is_ident_char).then(|| target.to_owned())
}

fn is_nontrivial_zig_base(base: &str, env: &HashMap<String, AbstractValue>) -> bool {
    if let Some(lit) = crate::verifier::frameworks::literal_text(base) {
        return lit.len() > 1 && lit != "/" && !lit.contains("..");
    }
    base.chars().all(is_ident_char) && env.get(base).is_some_and(AbstractValue::is_always_safe)
}

pub(super) fn is_zig_secret_ident(text: &str) -> bool {
    let l = text.to_ascii_lowercase();
    let about = ["count", "len", "size", "index", "test", "mock", "dummy"]
        .iter()
        .any(|w| l.contains(w));
    !about
        && [
            "token", "secret", "password", "passwd", "nonce", "salt", "otp", "api_key", "apikey",
            "session", "csrf", "key", "auth",
        ]
        .iter()
        .any(|w| l.contains(w))
}

/// Fast cross-file and same-file inter-procedural taint propagation for Zig (`handler -> helper -> sink`).
pub(crate) fn analyze_zig_cross_file(
    files: &[(String, String)],
) -> HashMap<String, Vec<SinkObservation>> {
    use super::scanner::{split_statements, StmtKind};
    use std::collections::VecDeque;

    struct ZigFnDef {
        file_idx: usize,
        params: Vec<Option<String>>,
        stmt_start: usize,
        stmt_end: usize,
    }

    let mut all_stmts: Vec<Vec<Stmt>> = Vec::with_capacity(files.len());
    let mut fn_defs: Vec<ZigFnDef> = Vec::new();
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();

    for (file_idx, (_rel, src)) in files.iter().enumerate() {
        let (stmts, _) = split_statements(src);
        let mut depth: i32 = 0;
        let mut active: Option<(String, Vec<Option<String>>, usize, i32)> = None;
        for (i, st) in stmts.iter().enumerate() {
            match st.kind {
                StmtKind::Open => {
                    if active.is_none() && is_fn_header(st.text.trim()) {
                        let name = extract_zig_fn_name(st.text.trim());
                        let params = extract_zig_fn_params(st.text.trim());
                        if !name.is_empty() {
                            active = Some((name, params, i, depth));
                        }
                    }
                    depth += 1;
                }
                StmtKind::Close => {
                    depth = (depth - 1).max(0);
                    if let Some((name, params, start, target_depth)) = active.as_ref() {
                        if depth == *target_depth {
                            let idx = fn_defs.len();
                            by_name.entry(name.clone()).or_default().push(idx);
                            fn_defs.push(ZigFnDef {
                                file_idx,
                                params: params.clone(),
                                stmt_start: *start,
                                stmt_end: i,
                            });
                            active = None;
                        }
                    }
                }
                StmtKind::Simple => {}
            }
        }
        all_stmts.push(stmts);
    }

    let run_fn_with_seed = |def: &ZigFnDef,
                            seeded: &HashMap<String, AbstractValue>|
     -> (Vec<SinkObservation>, Vec<(String, Vec<usize>)>) {
        let stmts = &all_stmts[def.file_idx];
        let mut an = Analyzer::new();
        let mut calls: Vec<(String, Vec<usize>)> = Vec::new();
        for (pos, st) in stmts[def.stmt_start..=def.stmt_end].iter().enumerate() {
            match st.kind {
                StmtKind::Open => {
                    an.open_block(st);
                    if pos == 0 {
                        for (k, v) in seeded {
                            an.ctx().env.insert(k.clone(), v.clone());
                        }
                    }
                }
                StmtKind::Close => an.close_block(st),
                StmtKind::Simple => {
                    for site in call_sites(&st.text) {
                        let tainted: Vec<usize> = site
                            .args
                            .iter()
                            .enumerate()
                            .filter_map(|(i, a)| an.eval(a).is_unprotected().then_some(i))
                            .collect();
                        if !tainted.is_empty() {
                            let method = site
                                .callee
                                .rsplit('.')
                                .next()
                                .unwrap_or(&site.callee)
                                .to_owned();
                            calls.push((method, tainted));
                        }
                    }
                    an.simple(st);
                }
            }
        }
        let mut sinks = Vec::new();
        for (_, a) in an.results {
            sinks.extend(a.detected_sinks);
        }
        for ctx in an.ctxs {
            sinks.extend(ctx.analysis.detected_sinks);
        }
        (sinks, calls)
    };

    let mut queue: VecDeque<(usize, u32, u8)> = VecDeque::new();
    let mut visited: HashSet<(usize, u32)> = HashSet::new();
    let mut out: HashMap<String, Vec<SinkObservation>> = HashMap::new();

    for def in &fn_defs {
        let stmts = &all_stmts[def.file_idx];
        let body_has_source = stmts[def.stmt_start..=def.stmt_end].iter().any(|s| {
            let masked = mask_literals(&s.text);
            contains_source(&s.text, &masked)
        });
        if !body_has_source {
            continue;
        }
        let (_sinks, calls) = run_fn_with_seed(def, &HashMap::new());
        for (callee, tainted) in calls {
            if let Some(cands) = by_name.get(&callee) {
                if cands.len() > 4 {
                    continue;
                }
                let mask = tainted.iter().fold(0u32, |m, &i| m | (1u32 << i.min(31)));
                for &idx in cands {
                    if mask != 0 && visited.insert((idx, mask)) {
                        queue.push_back((idx, mask, 1));
                    }
                }
            }
        }
    }

    let mut steps = 0usize;
    while let Some((fn_idx, mask, hop)) = queue.pop_front() {
        if steps >= 256 {
            break;
        }
        steps += 1;
        let def = &fn_defs[fn_idx];
        let mut seeded = HashMap::new();
        for (i, p) in def.params.iter().enumerate() {
            if mask & (1u32 << i.min(31)) != 0 {
                if let Some(name) = p {
                    seeded.insert(name.clone(), AbstractValue::Tainted);
                }
            }
        }
        if seeded.is_empty() {
            continue;
        }
        let (baseline_sinks, _) = run_fn_with_seed(def, &HashMap::new());
        let base_set: HashSet<(u64, &'static str)> = baseline_sinks
            .into_iter()
            .map(|s| (s.line, s.cwe))
            .collect();
        let (sinks, calls) = run_fn_with_seed(def, &seeded);
        let rel = &files[def.file_idx].0;
        for sink in sinks {
            if !base_set.contains(&(sink.line, sink.cwe)) {
                let entry = out.entry(rel.clone()).or_default();
                if !entry
                    .iter()
                    .any(|s| s.line == sink.line && s.cwe == sink.cwe)
                {
                    entry.push(sink);
                }
            }
        }
        if hop < 4 {
            for (callee, tainted) in calls {
                if let Some(cands) = by_name.get(&callee) {
                    if cands.len() > 4 {
                        continue;
                    }
                    let next_mask = tainted.iter().fold(0u32, |m, &i| m | (1u32 << i.min(31)));
                    for &idx in cands {
                        if next_mask != 0 && visited.insert((idx, next_mask)) {
                            queue.push_back((idx, next_mask, hop + 1));
                        }
                    }
                }
            }
        }
    }

    out
}

fn extract_zig_fn_params(header: &str) -> Vec<Option<String>> {
    let Some(open) = header.find('(') else {
        return Vec::new();
    };
    let masked = mask_literals(header);
    let Some(close) = matching_close(&masked, open) else {
        return Vec::new();
    };
    split_args(&header[open + 1..close])
        .into_iter()
        .map(|arg| {
            let (name, ty) = arg.split_once(':')?;
            let name = name.trim();
            let ty = ty.trim();
            if name.is_empty()
                || !name.chars().all(is_ident_char)
                || is_allocator_name(name)
                || matches!(
                    ty,
                    "usize"
                        | "isize"
                        | "u8"
                        | "u16"
                        | "u32"
                        | "u64"
                        | "i8"
                        | "i16"
                        | "i32"
                        | "i64"
                        | "f32"
                        | "f64"
                        | "bool"
                )
            {
                return None;
            }
            Some(name.to_owned())
        })
        .collect()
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
