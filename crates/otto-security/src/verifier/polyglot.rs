//! Unified, deterministic Stage-2 AST verifier for all Otto IDE brace languages:
//! Go, JavaScript, TypeScript/TSX (incl. React & Angular), Svelte, Rust, C#, C, C++, and Zig.
//!
//! Shares the core abstract-value lattice (`AbstractValue`, `Env`, `MethodAnalysis`)
//! with `eval.rs` and `python.rs`. Performs:
//! - Constant folding (`int`/`bool`/`str` arithmetic, comparisons, concatenation, template literals).
//! - Dead-branch pruning on constant `if`/`else` and ternary (`?:`) expressions (`pruned_ranges`).
//! - Validation-guard refinement (canonicalized/normalized `startsWith`/`HasPrefix`/`starts_with`).
//! - Per-language CWE-typed sanitizers (`filepath.Base`, `html.EscapeString`, `DOMPurify.sanitize`,
//!   `encodeURIComponent`, `path.basename`, `HtmlEncoder.Encode`, `Path.GetFileName`, `file_name()`).
//! - Per-language standard external sources and sinks (including Svelte `{@html ...}`, Angular
//!   `bypassSecurityTrust*`, Go `exec.Command`/`db.Query`/`os.Open`/`md5`/`sha1`, Rust
//!   `Command::new`/`std::fs`, C# `SqlCommand`/`Process.Start`/`File.*`, C/C++ `system`/`popen`/
//!   `gets`/`strcpy`/`sprintf`, and Zig `@setRuntimeSafety(false)`/`std.c.system`/`Md5`/`Sha1`).
//!
//! **Fail-safe invariant:** Unmodeled constructs or step-budget exhaustion collapse to
//! `AbstractValue::Unknown`, which **never** refutes a Stage-1 finding.

use std::collections::HashSet;

use tree_sitter::{Node, Parser, Tree};

use super::eval::{
    eval_binary, is_weak_hash_algorithm, parse_java_int, parse_java_string, AbstractValue, Env,
    MethodAnalysis, SinkObservation, CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CODE,
    CWE_MASK_CRLF, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XSS,
};
use super::FileMethodAnalyses;

const MAX_UNKNOWN_BRANCH_DEPTH: u8 = 4;
const MAX_POLY_STEPS: u32 = 1_500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PolyLang {
    Go,
    JavaScript,
    TypeScript,
    Tsx,
    Svelte,
    Rust,
    CSharp,
    C,
    Cpp,
    Zig,
}

impl PolyLang {
    pub(crate) fn from_path(path: &str) -> Option<Self> {
        let ext = path.rsplit('.').next()?.to_ascii_lowercase();
        match ext.as_str() {
            "go" => Some(Self::Go),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "svelte" => Some(Self::Svelte),
            "rs" => Some(Self::Rust),
            "cs" | "csx" => Some(Self::CSharp),
            "c" | "h" => Some(Self::C),
            "cc" | "cpp" | "cxx" | "hpp" | "hxx" | "hh" => Some(Self::Cpp),
            "zig" => Some(Self::Zig),
            _ => None,
        }
    }

    pub(crate) fn might_contain_sink(self, src: &str) -> bool {
        match self {
            Self::Go => {
                src.contains("exec.Command")
                    || src.contains("Query(")
                    || src.contains("Exec(")
                    || src.contains("os.Open")
                    || src.contains("os.ReadFile")
                    || src.contains("ioutil.ReadFile")
                    || src.contains("http.Redirect")
                    || src.contains("md5.")
                    || src.contains("sha1.")
                    || src.contains("template.HTML(")
                    || src.contains("fmt.Fprintf")
            }
            Self::JavaScript | Self::TypeScript | Self::Tsx => {
                src.contains("exec(")
                    || src.contains("execSync(")
                    || src.contains("eval(")
                    || src.contains("innerHTML")
                    || src.contains("dangerouslySetInnerHTML")
                    || src.contains("bypassSecurityTrust")
                    || src.contains("readFile")
                    || src.contains("writeFile")
                    || src.contains(".query(")
                    || src.contains(".send(")
                    || src.contains(".redirect(")
                    || src.contains("createHash(")
            }
            Self::Svelte => {
                src.contains("{@html")
                    || src.contains("innerHTML")
                    || src.contains("eval(")
                    || src.contains("document.write")
            }
            Self::Rust => {
                src.contains("Command::new")
                    || src.contains("fs::read")
                    || src.contains("File::open")
                    || src.contains("sqlx::query")
                    || src.contains("Md5::")
                    || src.contains("Sha1::")
                    || src.contains("md5::compute")
            }
            Self::CSharp => {
                src.contains("SqlCommand")
                    || src.contains("Process.Start")
                    || src.contains("File.ReadAllText")
                    || src.contains("File.Open")
                    || src.contains("Response.Write")
                    || src.contains("Response.Redirect")
                    || src.contains("MD5.Create")
                    || src.contains("SHA1.Create")
            }
            Self::C | Self::Cpp => {
                src.contains("system(")
                    || src.contains("popen(")
                    || src.contains("gets(")
                    || src.contains("strcpy(")
                    || src.contains("strcat(")
                    || src.contains("sprintf(")
                    || src.contains("fopen(")
                    || src.contains("MD5(")
                    || src.contains("SHA1(")
            }
            Self::Zig => {
                src.contains("@setRuntimeSafety(false)")
                    || src.contains("std.c.system")
                    || src.contains("std.c.popen")
                    || src.contains("Md5")
                    || src.contains("Sha1")
            }
        }
    }
}

std::thread_local! {
    static GO_PARSER: std::cell::RefCell<Parser> = init_parser(tree_sitter_go::LANGUAGE.into());
    static JS_PARSER: std::cell::RefCell<Parser> = init_parser(tree_sitter_javascript::LANGUAGE.into());
    static TS_PARSER: std::cell::RefCell<Parser> = init_parser(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into());
    static TSX_PARSER: std::cell::RefCell<Parser> = init_parser(tree_sitter_typescript::LANGUAGE_TSX.into());
    static RS_PARSER: std::cell::RefCell<Parser> = init_parser(tree_sitter_rust::LANGUAGE.into());
    static CS_PARSER: std::cell::RefCell<Parser> = init_parser(tree_sitter_c_sharp::LANGUAGE.into());
    static C_PARSER: std::cell::RefCell<Parser> = init_parser(tree_sitter_c::LANGUAGE.into());
    static CPP_PARSER: std::cell::RefCell<Parser> = init_parser(tree_sitter_cpp::LANGUAGE.into());
}

fn init_parser(lang: tree_sitter::Language) -> std::cell::RefCell<Parser> {
    let mut p = Parser::new();
    let _ = p.set_language(&lang);
    std::cell::RefCell::new(p)
}

fn parse_poly(lang: PolyLang, source: &str) -> Option<Tree> {
    match lang {
        PolyLang::Go => GO_PARSER.with(|c| c.borrow_mut().parse(source, None)),
        PolyLang::JavaScript => JS_PARSER.with(|c| c.borrow_mut().parse(source, None)),
        PolyLang::TypeScript | PolyLang::Svelte => {
            TS_PARSER.with(|c| c.borrow_mut().parse(source, None))
        }
        PolyLang::Tsx => TSX_PARSER.with(|c| c.borrow_mut().parse(source, None)),
        PolyLang::Rust => RS_PARSER.with(|c| c.borrow_mut().parse(source, None)),
        PolyLang::CSharp => CS_PARSER.with(|c| c.borrow_mut().parse(source, None)),
        PolyLang::C => C_PARSER.with(|c| c.borrow_mut().parse(source, None)),
        PolyLang::Cpp => CPP_PARSER.with(|c| c.borrow_mut().parse(source, None)),
        PolyLang::Zig => None,
    }
}

pub(crate) fn analyze_poly_source(
    lang: PolyLang,
    source: &str,
    only_lines: Option<&HashSet<u64>>,
    prefilter_fns: bool,
) -> Option<FileMethodAnalyses> {
    if lang == PolyLang::Zig {
        return Some(analyze_zig_source(source));
    }
    if lang == PolyLang::Svelte {
        return Some(analyze_svelte_source(source, only_lines, prefilter_fns));
    }

    let tree = parse_poly(lang, source)?;
    let mut results = Vec::new();
    let mut stack = vec![tree.root_node()];
    let mut found_fn = false;

    while let Some(node) = stack.pop() {
        if is_function_node(node.kind()) {
            found_fn = true;
            let start = node.start_position().row as u64 + 1;
            let end = node.end_position().row as u64 + 1;
            let should_analyze = match only_lines {
                Some(lines) => lines.iter().any(|&l| l >= start && l <= end),
                None if prefilter_fns => node
                    .utf8_text(source.as_bytes())
                    .is_ok_and(|s| lang.might_contain_sink(s)),
                None => true,
            };
            if should_analyze {
                let ev = PolyEvaluator::new(lang, source, 0);
                let analysis = ev.analyze_fn(node);
                results.push(((start, end), analysis));
            }
        }
        let mut cursor = node.walk();
        for ch in node.named_children(&mut cursor) {
            stack.push(ch);
        }
    }

    // Handle top-level JS/TS scripts (Express routes at module scope).
    if !found_fn
        || matches!(
            lang,
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx
        )
    {
        let root_node = tree.root_node();
        let start = root_node.start_position().row as u64 + 1;
        let end = root_node.end_position().row as u64 + 1;
        let should_top = match only_lines {
            Some(lines) => !found_fn || lines.iter().any(|&l| l >= start && l <= end),
            None if prefilter_fns => !found_fn && lang.might_contain_sink(source),
            None => !found_fn,
        };
        if should_top {
            let ev = PolyEvaluator::new(lang, source, 0);
            let analysis = ev.analyze_block(root_node);
            results.push(((start, end), analysis));
        }
    }

    Some(results)
}

/// Deterministic Svelte verifier: analyzes `<script>` blocks using the TypeScript AST
/// engine and checks template `{@html expr}` sinks against sanitizers (`DOMPurify.sanitize`,
/// `sanitizeHtml`, constant literals).
fn analyze_svelte_source(
    source: &str,
    only_lines: Option<&HashSet<u64>>,
    prefilter_fns: bool,
) -> FileMethodAnalyses {
    let mut results = Vec::new();
    let mut script_sanitized_vars: HashSet<String> = HashSet::new();
    let mut script_tainted_vars: HashSet<String> = HashSet::new();
    let mut script_clean_vars: HashSet<String> = HashSet::new();

    // Extract `<script ...>...</script>` sections and evaluate them with the TS verifier.
    let mut search_from = 0usize;
    while let Some(rel_open) = source[search_from..].find("<script") {
        let open_pos = search_from + rel_open;
        let Some(tag_end_rel) = source[open_pos..].find('>') else {
            break;
        };
        let body_start = open_pos + tag_end_rel + 1;
        let Some(close_rel) = source[body_start..].find("</script>") else {
            break;
        };
        let body_end = body_start + close_rel;
        let line_offset = source[..body_start].bytes().filter(|&b| b == b'\n').count() as u64;
        let script_src = &source[body_start..body_end];
        if let Some(tree) = parse_poly(PolyLang::TypeScript, script_src) {
            let mut ev = PolyEvaluator::new(PolyLang::TypeScript, script_src, line_offset);
            let mut env = Env::default();
            let _ = ev.exec_stmt(tree.root_node(), &mut env);
            for (k, v) in &env.vars {
                if v.is_provably_safe_for(CWE_MASK_XSS) {
                    if matches!(v, AbstractValue::Sanitized(_)) {
                        script_sanitized_vars.insert(k.clone());
                    } else {
                        script_clean_vars.insert(k.clone());
                    }
                } else if v.is_tainted_for(CWE_MASK_XSS) {
                    script_tainted_vars.insert(k.clone());
                }
            }
            let start = line_offset + 1;
            let end = source[..body_end].bytes().filter(|&b| b == b'\n').count() as u64 + 1;
            results.push(((start, end), ev.analysis));
        }
        search_from = body_end + "</script>".len();
    }

    // Template scan for `{@html <expr>}` XSS sinks.
    let mut tmpl_analysis = MethodAnalysis::default();
    let total_lines = source.lines().count().max(1) as u64;
    for (idx, raw_line) in source.lines().enumerate() {
        let line_no = idx as u64 + 1;
        tmpl_analysis.reachable_lines.insert(line_no);
        if let Some(pos) = raw_line.find("{@html ") {
            let rest = &raw_line[pos + "{@html ".len()..];
            let expr = rest.split('}').next().unwrap_or("").trim();
            let is_safe = (expr.starts_with('"') && expr.ends_with('"'))
                || (expr.starts_with('\'') && expr.ends_with('\''))
                || expr.contains("DOMPurify.sanitize")
                || expr.contains("sanitizeHtml")
                || expr.contains("escapeHtml")
                || script_sanitized_vars.contains(expr)
                || script_clean_vars.contains(expr);
            let val = if is_safe {
                AbstractValue::Sanitized(CWE_MASK_XSS)
            } else if script_tainted_vars.contains(expr) || !expr.is_empty() {
                AbstractValue::Tainted
            } else {
                AbstractValue::Unknown
            };
            tmpl_analysis
                .line_sink_args
                .entry((line_no, CWE_MASK_XSS))
                .or_default()
                .push(val.clone());
            if !is_safe && only_lines.is_none() && (!prefilter_fns || !expr.is_empty()) {
                tmpl_analysis.detected_sinks.push(SinkObservation {
                    line: line_no,
                    cwe: "CWE-79",
                    rule_id: "otto.verifier.svelte.unsanitized-html",
                    message: "Unsanitized expression rendered via Svelte {@html ...} directive.",
                });
            }
        }
    }
    results.push(((1, total_lines), tmpl_analysis));
    results
}

/// Deterministic Zig static verifier covering unsafe runtime-safety overrides,
/// C shell execution (`std.c.system`/`popen`), and broken crypto hashes (`Md5`/`Sha1`),
/// with simple constant `if (false)` dead-block awareness.
fn analyze_zig_source(source: &str) -> FileMethodAnalyses {
    let mut analysis = MethodAnalysis::default();
    let total_lines = source.lines().count().max(1) as u64;
    let mut dead_brace_depth: i32 = 0;

    for (idx, line) in source.lines().enumerate() {
        let line_no = idx as u64 + 1;
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        if dead_brace_depth > 0 {
            analysis.pruned_ranges.push((line_no, line_no));
            for ch in trimmed.chars() {
                if ch == '{' {
                    dead_brace_depth += 1;
                } else if ch == '}' {
                    dead_brace_depth -= 1;
                    if dead_brace_depth <= 0 {
                        dead_brace_depth = 0;
                        break;
                    }
                }
            }
            continue;
        }
        if trimmed.starts_with("if (false)") && trimmed.contains('{') {
            dead_brace_depth = 1;
            continue;
        }
        analysis.reachable_lines.insert(line_no);
        if trimmed.contains("@setRuntimeSafety(false)") {
            analysis.detected_sinks.push(SinkObservation {
                line: line_no,
                cwe: "CWE-703",
                rule_id: "otto.verifier.zig.runtime-safety-disabled",
                message: "Zig @setRuntimeSafety(false) disables bounds and overflow checks.",
            });
        }
        if trimmed.contains("std.c.system(") || trimmed.contains("std.c.popen(") {
            let is_const_only = trimmed
                .split_once('(')
                .and_then(|(_, r)| r.rsplit_once(')'))
                .is_some_and(|(arg, _)| {
                    let a = arg.trim();
                    a.starts_with('"') && a.ends_with('"') && !a.contains('{')
                });
            let arg_val = if is_const_only {
                AbstractValue::Clean
            } else {
                AbstractValue::Tainted
            };
            analysis
                .line_sink_args
                .entry((line_no, CWE_MASK_CMDI))
                .or_default()
                .push(arg_val.clone());
            if arg_val.is_tainted_for(CWE_MASK_CMDI) {
                analysis.detected_sinks.push(SinkObservation {
                    line: line_no,
                    cwe: "CWE-78",
                    rule_id: "otto.verifier.zig.c-shell-exec",
                    message: "Dynamic argument reaches std.c.system()/popen() shell execution.",
                });
            }
        }
        if trimmed.contains("std.crypto.hash.Md5") || trimmed.contains("std.crypto.hash.Sha1") {
            analysis.detected_sinks.push(SinkObservation {
                line: line_no,
                cwe: "CWE-328",
                rule_id: "otto.verifier.zig.weak-hash",
                message: "Weak cryptographic hash (MD5/SHA-1) used in Zig.",
            });
        }
    }
    vec![((1, total_lines), analysis)]
}

fn is_function_node(kind: &str) -> bool {
    matches!(
        kind,
        "function_declaration"
            | "method_declaration"
            | "function_definition"
            | "function_item"
            | "arrow_function"
            | "function_expression"
            | "method_definition"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlowAction {
    Continue,
    Break,
    Return,
}

struct PolyEvaluator<'a> {
    lang: PolyLang,
    source: &'a str,
    line_offset: u64,
    branch_depth: u8,
    steps: u32,
    analysis: MethodAnalysis,
}

impl<'a> PolyEvaluator<'a> {
    fn new(lang: PolyLang, source: &'a str, line_offset: u64) -> Self {
        Self {
            lang,
            source,
            line_offset,
            branch_depth: 0,
            steps: 0,
            analysis: MethodAnalysis::default(),
        }
    }

    fn analyze_fn(mut self, fn_node: Node<'a>) -> MethodAnalysis {
        let mut env = Env::default();
        self.seed_params(fn_node, &mut env);
        if let Some(body) = fn_node.child_by_field_name("body") {
            let _ = self.exec_stmt(body, &mut env);
        }
        self.analysis
    }

    fn analyze_block(mut self, node: Node<'a>) -> MethodAnalysis {
        let mut env = Env::default();
        let _ = self.exec_stmt(node, &mut env);
        self.analysis
    }

    fn seed_params(&self, fn_node: Node<'a>, env: &mut Env) {
        let params = fn_node
            .child_by_field_name("parameters")
            .or_else(|| fn_node.child_by_field_name("declarator"));
        let Some(pnode) = params else {
            return;
        };
        let mut stack = vec![pnode];
        while let Some(cur) = stack.pop() {
            match cur.kind() {
                "parameter_declaration"
                | "parameter"
                | "required_parameter"
                | "optional_parameter"
                | "formal_parameter" => {
                    let txt = self.text(cur);
                    let name = cur
                        .child_by_field_name("name")
                        .or_else(|| cur.child_by_field_name("pattern"))
                        .or_else(|| cur.named_child(0))
                        .map(|n| self.text(n))
                        .unwrap_or("");
                    if !name.is_empty()
                        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        let is_tainted_param =
                            matches!(name, "argv" | "req" | "request" | "ctx" | "c")
                                || txt.contains("http.Request")
                                || txt.contains("HttpRequest")
                                || txt.contains("HttpContext")
                                || txt.contains("Query<")
                                || txt.contains("Path<");
                        let val = if is_tainted_param && name == "argv" {
                            AbstractValue::Tainted
                        } else {
                            AbstractValue::Unknown
                        };
                        env.vars.insert(name.to_owned(), val);
                    }
                }
                _ => {
                    let mut c = cur.walk();
                    for ch in cur.named_children(&mut c) {
                        stack.push(ch);
                    }
                }
            }
        }
    }

    fn text(&self, node: Node<'a>) -> &'a str {
        node.utf8_text(self.source.as_bytes()).unwrap_or("")
    }

    fn line_of(&self, node: Node<'a>) -> u64 {
        node.start_position().row as u64 + 1 + self.line_offset
    }

    fn expired(&mut self) -> bool {
        self.steps = self.steps.saturating_add(1);
        if self.steps > MAX_POLY_STEPS {
            self.analysis.incomplete = true;
            true
        } else {
            false
        }
    }

    fn mark_line(&mut self, node: Node<'a>) {
        let start = node.start_position().row as u64 + 1 + self.line_offset;
        let end = node.end_position().row as u64 + 1 + self.line_offset;
        if end.saturating_sub(start) <= 6 {
            for l in start..=end {
                self.analysis.reachable_lines.insert(l);
            }
        } else {
            self.analysis.reachable_lines.insert(start);
        }
    }

    fn mark_pruned(&mut self, node: Node<'a>) {
        let start = node.start_position().row as u64 + 1 + self.line_offset;
        let end = node.end_position().row as u64 + 1 + self.line_offset;
        self.analysis.pruned_ranges.push((start, end));
    }

    fn record_call_args(&mut self, line: u64, args: &[AbstractValue]) {
        self.analysis
            .line_call_args
            .entry(line)
            .or_default()
            .extend(args.iter().cloned());
    }

    fn record_sink_args(&mut self, line: u64, mask: u16, args: &[AbstractValue]) {
        self.analysis
            .line_sink_args
            .entry((line, mask))
            .or_default()
            .extend(args.iter().cloned());
    }

    fn exec_stmt(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        if self.expired() {
            return FlowAction::Continue;
        }
        match node.kind() {
            "program" | "source_file" | "compilation_unit" | "translation_unit" | "block"
            | "statement_block" | "statement_list" | "compound_statement" => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if is_function_node(ch.kind()) {
                        continue;
                    }
                    let act = self.exec_stmt(ch, env);
                    if act != FlowAction::Continue {
                        return act;
                    }
                }
                FlowAction::Continue
            }
            "return_statement" | "return_expression" | "throw_statement" => {
                self.mark_line(node);
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    let _ = self.eval_expr(ch, env);
                }
                FlowAction::Return
            }
            "break_statement" => {
                self.mark_line(node);
                FlowAction::Break
            }
            "if_statement" | "if_expression" => self.exec_if(node, env),
            "lexical_declaration"
            | "variable_declaration"
            | "short_var_declaration"
            | "var_declaration"
            | "let_declaration"
            | "local_declaration_statement"
            | "declaration" => {
                self.mark_line(node);
                self.exec_var_decl(node, env);
                FlowAction::Continue
            }
            "expression_statement" | "assignment_statement" => {
                self.mark_line(node);
                if node.kind() == "assignment_statement" {
                    self.exec_go_assignment(node, env);
                } else if let Some(expr) = node.named_child(0) {
                    if expr.kind() == "return_expression" {
                        let _ = self.eval_expr(expr, env);
                        return FlowAction::Return;
                    }
                    if expr.kind() == "if_expression" {
                        return self.exec_if(expr, env);
                    }
                    let _ = self.eval_expr(expr, env);
                }
                FlowAction::Continue
            }
            "try_statement" => {
                self.analysis.reachable_lines.insert(self.line_of(node));
                if let Some(body) = node.child_by_field_name("body") {
                    let _ = self.exec_stmt(body, env);
                }
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if ch.kind().contains("catch") || ch.kind().contains("finally") {
                        let mut sub = env.clone();
                        let _ = self.exec_stmt(ch, &mut sub);
                        if ch.kind().contains("finally") {
                            *env = sub;
                        }
                    }
                }
                FlowAction::Continue
            }
            "for_statement" | "for_in_statement" | "for_expression" | "while_statement"
            | "while_expression" | "foreach_statement" => {
                self.analysis.reachable_lines.insert(self.line_of(node));
                if let Some(body) = node.child_by_field_name("body") {
                    let mut loop_env = env.clone();
                    let _ = self.exec_stmt(body, &mut loop_env);
                    *env = env.join(&loop_env);
                }
                FlowAction::Continue
            }
            _ => {
                self.mark_line(node);
                let _ = self.eval_expr(node, env);
                FlowAction::Continue
            }
        }
    }

    fn exec_if(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        self.analysis.reachable_lines.insert(self.line_of(node));
        let cond_node = node.child_by_field_name("condition");
        let cond_val = cond_node
            .map(|c| self.eval_expr(c, env))
            .unwrap_or(AbstractValue::Unknown);
        let cons = node.child_by_field_name("consequence");
        let alt = node.child_by_field_name("alternative");

        let cond_bool = match cond_val {
            AbstractValue::ConstBool(b) => Some(b),
            AbstractValue::ConstInt(n) => Some(n != 0),
            _ => None,
        };

        match cond_bool {
            Some(true) => {
                if let Some(a) = alt {
                    self.mark_pruned(a);
                }
                if let Some(c) = cons {
                    return self.exec_stmt(c, env);
                }
                FlowAction::Continue
            }
            Some(false) => {
                if let Some(c) = cons {
                    self.mark_pruned(c);
                }
                if let Some(a) = alt {
                    return self.exec_stmt(a, env);
                }
                FlowAction::Continue
            }
            None => {
                if self.branch_depth >= MAX_UNKNOWN_BRANCH_DEPTH {
                    let pre = env.clone();
                    if let Some(c) = cons {
                        let _ = self.exec_stmt(c, env);
                    }
                    let after_then = env.clone();
                    *env = pre;
                    if let Some(a) = alt {
                        let _ = self.exec_stmt(a, env);
                    }
                    *env = env.join(&after_then);
                    return FlowAction::Continue;
                }
                self.branch_depth += 1;
                let mut env_then = env.clone();
                let mut env_else = env.clone();
                if let Some(cn) = cond_node {
                    self.apply_guard_refinements(cn, true, &mut env_then);
                    self.apply_guard_refinements(cn, false, &mut env_else);
                }
                let act_then = cons
                    .map(|c| self.exec_stmt(c, &mut env_then))
                    .unwrap_or(FlowAction::Continue);
                let act_else = alt
                    .map(|a| self.exec_stmt(a, &mut env_else))
                    .unwrap_or(FlowAction::Continue);
                self.branch_depth -= 1;
                match (act_then, act_else) {
                    (FlowAction::Return, FlowAction::Return) => {
                        *env = env_then.join(&env_else);
                        FlowAction::Return
                    }
                    (FlowAction::Return, _) => {
                        *env = env_else;
                        act_else
                    }
                    (_, FlowAction::Return) => {
                        *env = env_then;
                        act_then
                    }
                    _ => {
                        *env = env_then.join(&env_else);
                        FlowAction::Continue
                    }
                }
            }
        }
    }

    fn is_path_normalizer_expr(rhs_text: &str) -> bool {
        rhs_text.contains(".normalize(")
            || rhs_text.contains(".resolve(")
            || rhs_text.contains("filepath.Clean(")
            || rhs_text.contains("path.Clean(")
            || rhs_text.contains(".canonicalize(")
            || rhs_text.contains("GetFullPath(")
            || rhs_text.contains("realpath(")
    }

    fn bind_var(
        &self,
        env: &mut Env,
        name: String,
        val: AbstractValue,
        rhs_node: Option<Node<'a>>,
    ) {
        let is_norm = rhs_node.is_some_and(|n| {
            let txt = self.text(n);
            Self::is_path_normalizer_expr(txt)
                || (n.kind() == "identifier" && env.normalized_vars.contains(txt))
        });
        if is_norm {
            env.normalized_vars.insert(name.clone());
        } else {
            env.normalized_vars.remove(&name);
        }
        env.vars.insert(name, val);
    }

    fn exec_var_decl(&mut self, node: Node<'a>, env: &mut Env) {
        // Go short var declaration: `x, err := expr`
        if node.kind() == "short_var_declaration" {
            self.exec_go_assignment(node, env);
            return;
        }
        // Rust `let x = expr;`
        if node.kind() == "let_declaration" {
            let name = node
                .child_by_field_name("pattern")
                .map(|n| self.text(n).trim_start_matches("mut ").to_owned())
                .unwrap_or_default();
            let val_n = node.child_by_field_name("value");
            let val = val_n
                .map(|n| self.eval_expr(n, env))
                .unwrap_or(AbstractValue::Unknown);
            if !name.is_empty() {
                self.bind_var(env, name, val, val_n);
            }
            return;
        }
        // JS/TS/C#/C/C++ variable declarators
        let mut stack = vec![node];
        while let Some(cur) = stack.pop() {
            if matches!(
                cur.kind(),
                "variable_declarator" | "init_declarator" | "var_spec"
            ) {
                let name = cur
                    .child_by_field_name("name")
                    .or_else(|| cur.child_by_field_name("declarator"))
                    .or_else(|| cur.named_child(0))
                    .map(|n| self.text(n).trim_start_matches('*').to_owned())
                    .unwrap_or_default();
                let val_n = cur
                    .child_by_field_name("value")
                    .or_else(|| cur.named_child(1));
                let val = val_n
                    .map(|n| self.eval_expr(n, env))
                    .unwrap_or(AbstractValue::Clean);
                if !name.is_empty() {
                    self.bind_var(env, name, val, val_n);
                }
                continue;
            }
            let mut c = cur.walk();
            for ch in cur.named_children(&mut c) {
                stack.push(ch);
            }
        }
    }

    fn exec_go_assignment(&mut self, node: Node<'a>, env: &mut Env) {
        let Some(left) = node.child_by_field_name("left") else {
            return;
        };
        let Some(right) = node.child_by_field_name("right") else {
            return;
        };
        let mut lc = left.walk();
        let lnodes: Vec<Node<'a>> = left.named_children(&mut lc).collect();
        let mut rc = right.walk();
        let rnodes: Vec<Node<'a>> = right.named_children(&mut rc).collect();
        if rnodes.len() == 1 && !lnodes.is_empty() {
            let v = self.eval_expr(rnodes[0], env);
            if let Some(first_l) = lnodes.first() {
                let name = self.text(*first_l).to_owned();
                if name != "_" {
                    self.bind_var(env, name, v, Some(rnodes[0]));
                }
            }
        } else {
            for (l, r) in lnodes.iter().zip(rnodes.iter()) {
                let v = self.eval_expr(*r, env);
                let name = self.text(*l).to_owned();
                if name != "_" {
                    self.bind_var(env, name, v, Some(*r));
                }
            }
        }
    }

    fn eval_expr(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        if self.expired() {
            return AbstractValue::Unknown;
        }
        match node.kind() {
            "parenthesized_expression" => node
                .named_child(0)
                .map(|c| self.eval_expr(c, env))
                .unwrap_or(AbstractValue::Unknown),
            "number" | "int_literal" | "integer_literal" | "number_literal" => {
                parse_java_int(self.text(node))
                    .map(AbstractValue::ConstInt)
                    .unwrap_or(AbstractValue::Clean)
            }
            "float_literal" | "null" | "nil" | "undefined" | "null_literal" => AbstractValue::Clean,
            "true" | "boolean_literal" => {
                let t = self.text(node);
                AbstractValue::ConstBool(t == "true")
            }
            "false" => AbstractValue::ConstBool(false),
            "string"
            | "string_literal"
            | "interpreted_string_literal"
            | "raw_string_literal"
            | "verbatim_string_literal" => parse_poly_string(self.text(node))
                .map(AbstractValue::ConstStr)
                .unwrap_or(AbstractValue::Clean),
            "template_string" | "interpolated_string_expression" => {
                self.eval_template_string(node, env)
            }
            "identifier" => {
                let name = self.text(node);
                if name == "true" {
                    return AbstractValue::ConstBool(true);
                }
                if name == "false" {
                    return AbstractValue::ConstBool(false);
                }
                env.get_var(name)
            }
            "member_expression"
            | "selector_expression"
            | "member_access_expression"
            | "field_expression" => self.eval_member_access(node, env),
            "subscript_expression" | "index_expression" | "element_access_expression" => {
                let base = node
                    .named_child(0)
                    .map(|n| self.eval_expr(n, env))
                    .unwrap_or(AbstractValue::Unknown);
                let txt = self.text(node);
                if self.is_member_source(txt) {
                    return AbstractValue::Tainted;
                }
                base
            }
            "unary_expression" | "prefix_unary_expression" => {
                let txt = self.text(node).trim_start();
                let inner = node
                    .child_by_field_name("operand")
                    .or_else(|| node.child_by_field_name("argument"))
                    .or_else(|| node.named_child(0))
                    .map(|n| self.eval_expr(n, env))
                    .unwrap_or(AbstractValue::Unknown);
                if txt.starts_with('!') {
                    match inner {
                        AbstractValue::ConstBool(b) => AbstractValue::ConstBool(!b),
                        _ => AbstractValue::Unknown,
                    }
                } else if txt.starts_with('-') {
                    match inner {
                        AbstractValue::ConstInt(n) => AbstractValue::ConstInt(n.wrapping_neg()),
                        _ => inner,
                    }
                } else {
                    inner
                }
            }
            "binary_expression" => {
                let Some(l) = node.child_by_field_name("left") else {
                    return AbstractValue::Unknown;
                };
                let Some(r) = node.child_by_field_name("right") else {
                    return AbstractValue::Unknown;
                };
                let op = node
                    .child_by_field_name("operator")
                    .map(|n| self.text(n))
                    .unwrap_or("+");
                let lv = self.eval_expr(l, env);
                let rv = self.eval_expr(r, env);
                eval_binary(op, &lv, &rv)
            }
            "ternary_expression" | "conditional_expression" => {
                let cond = node
                    .child_by_field_name("condition")
                    .map(|c| self.eval_expr(c, env))
                    .unwrap_or(AbstractValue::Unknown);
                let cons = node.child_by_field_name("consequence");
                let alt = node.child_by_field_name("alternative");
                match cond {
                    AbstractValue::ConstBool(true) => cons
                        .map(|n| self.eval_expr(n, env))
                        .unwrap_or(AbstractValue::Unknown),
                    AbstractValue::ConstBool(false) => alt
                        .map(|n| self.eval_expr(n, env))
                        .unwrap_or(AbstractValue::Unknown),
                    _ => {
                        let a = cons
                            .map(|n| self.eval_expr(n, env))
                            .unwrap_or(AbstractValue::Unknown);
                        let b = alt
                            .map(|n| self.eval_expr(n, env))
                            .unwrap_or(AbstractValue::Unknown);
                        a.join(&b)
                    }
                }
            }
            "assignment_expression" | "augmented_assignment_expression" => {
                let left = node.child_by_field_name("left");
                let right = node.child_by_field_name("right");
                if let (Some(l), Some(r)) = (left, right) {
                    let rhs = self.eval_expr(r, env);
                    let ltxt = self.text(l);
                    let line = self.line_of(node);
                    // DOM XSS sink: `el.innerHTML = tainted` / `el.outerHTML = tainted`
                    if ltxt.ends_with(".innerHTML") || ltxt.ends_with(".outerHTML") {
                        self.record_sink_args(line, CWE_MASK_XSS, std::slice::from_ref(&rhs));
                        if rhs.is_tainted_for(CWE_MASK_XSS) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-79",
                                rule_id: "otto.verifier.js.dom-xss-innerhtml",
                                message: "Tainted data assigned directly to innerHTML/outerHTML.",
                            });
                        }
                    }
                    if l.kind() == "identifier" {
                        let name = ltxt.to_owned();
                        if node.kind() == "augmented_assignment_expression" {
                            let cur = env.get_var(&name);
                            let next = cur.join(&rhs);
                            env.normalized_vars.remove(&name);
                            env.vars.insert(name, next.clone());
                            return next;
                        }
                        self.bind_var(env, name, rhs.clone(), Some(r));
                    }
                    return rhs;
                }
                AbstractValue::Unknown
            }
            "call_expression" | "invocation_expression" | "macro_invocation" => {
                self.eval_call(node, env)
            }
            "object_creation_expression" | "new_expression" => self.eval_new(node, env),
            _ => AbstractValue::Unknown,
        }
    }

    fn eval_template_string(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let mut combined = AbstractValue::ConstStr(String::new());
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            if matches!(ch.kind(), "template_substitution" | "interpolation") {
                if let Some(expr) = ch.named_child(0) {
                    let v = self.eval_expr(expr, env);
                    combined = eval_binary("+", &combined, &v);
                }
            } else {
                combined = eval_binary(
                    "+",
                    &combined,
                    &AbstractValue::ConstStr(self.text(ch).to_owned()),
                );
            }
        }
        combined
    }

    fn eval_member_access(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let txt = self.text(node);
        if self.is_member_source(txt) {
            return AbstractValue::Tainted;
        }
        if let Some(obj) = node.named_child(0) {
            if obj.kind() == "identifier" {
                let v = env.get_var(self.text(obj));
                if v.is_any_tainted() {
                    return v;
                }
            }
        }
        AbstractValue::Unknown
    }

    fn is_member_source(&self, txt: &str) -> bool {
        match self.lang {
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                txt.starts_with("req.query")
                    || txt.starts_with("req.body")
                    || txt.starts_with("req.params")
                    || txt.starts_with("req.headers")
                    || txt.starts_with("req.cookies")
                    || txt.starts_with("request.query")
                    || txt.starts_with("request.body")
                    || txt.starts_with("window.location")
                    || txt.starts_with("document.location")
                    || txt.starts_with("process.env")
            }
            PolyLang::Go => {
                txt.contains(".URL.Query")
                    || txt.contains(".FormValue")
                    || txt.contains(".Header")
                    || txt.starts_with("os.Args")
            }
            PolyLang::CSharp => {
                txt.contains("Request.Query")
                    || txt.contains("Request.Form")
                    || txt.contains("Request.Headers")
                    || txt.contains("Request.Cookies")
            }
            PolyLang::C | PolyLang::Cpp => txt.starts_with("argv["),
            PolyLang::Rust => txt.contains("env::args"),
            PolyLang::Zig => false,
        }
    }

    fn eval_new(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let line = self.line_of(node);
        let ty = node
            .child_by_field_name("type")
            .or_else(|| node.child_by_field_name("constructor"))
            .map(|n| self.text(n))
            .unwrap_or("");
        let args = self.eval_arg_list(node.child_by_field_name("arguments"), env);
        self.record_call_args(line, &args);

        if self.lang == PolyLang::CSharp && ty.ends_with("SqlCommand") {
            if let Some(sql) = args.first() {
                self.record_sink_args(line, CWE_MASK_SQLI, std::slice::from_ref(sql));
                if sql.is_tainted_for(CWE_MASK_SQLI) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-89",
                        rule_id: "otto.verifier.csharp.sql-injection",
                        message: "Tainted SQL command passed to SqlCommand constructor.",
                    });
                }
            }
        }
        if matches!(
            self.lang,
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx
        ) && ty == "Function"
        {
            self.record_sink_args(line, CWE_MASK_CODE, &args);
            if args.iter().any(|v| v.is_tainted_for(CWE_MASK_CODE)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-94",
                    rule_id: "otto.verifier.js.code-injection",
                    message: "Tainted input reaches dynamic Function() constructor.",
                });
            }
        }
        if args.iter().any(AbstractValue::is_any_tainted) {
            AbstractValue::Tainted
        } else if args.iter().all(AbstractValue::is_always_safe) {
            AbstractValue::Clean
        } else {
            AbstractValue::Unknown
        }
    }

    fn eval_arg_list(&mut self, arg_list: Option<Node<'a>>, env: &mut Env) -> Vec<AbstractValue> {
        let Some(al) = arg_list else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut c = al.walk();
        for ch in al.named_children(&mut c) {
            let expr = if ch.kind() == "argument" {
                ch.named_child(0).unwrap_or(ch)
            } else {
                ch
            };
            out.push(self.eval_expr(expr, env));
        }
        out
    }

    fn eval_call(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let line = self.line_of(node);
        let func_node = node
            .child_by_field_name("function")
            .or_else(|| node.child_by_field_name("macro"))
            .or_else(|| node.named_child(0));
        let func_txt = func_node.map(|n| self.text(n)).unwrap_or("");
        let mname = func_txt
            .rsplit(['.', ':', '>'])
            .next()
            .unwrap_or(func_txt)
            .trim();

        let args = self.eval_arg_list(
            node.child_by_field_name("arguments")
                .or_else(|| node.child_by_field_name("token_tree")),
            env,
        );
        self.record_call_args(line, &args);

        let recv_val = func_node
            .and_then(|f| {
                if matches!(
                    f.kind(),
                    "member_expression"
                        | "selector_expression"
                        | "member_access_expression"
                        | "field_expression"
                ) {
                    f.named_child(0).map(|o| self.eval_expr(o, env))
                } else {
                    None
                }
            })
            .unwrap_or(AbstractValue::Clean);

        // 1. Check language-specific sinks.
        self.check_poly_sink(line, func_txt, mname, &recv_val, &args);

        // 2. CWE-typed sanitizers per language.
        if let Some(mask) = self.sanitizer_mask(func_txt, mname) {
            let input = args.first().unwrap_or(&recv_val);
            if input.is_always_safe() {
                return AbstractValue::Clean;
            }
            return AbstractValue::Sanitized(mask);
        }

        // 3. Language-specific external input sources.
        if self.is_source_call(func_txt, mname) {
            return AbstractValue::Tainted;
        }

        // 4. Pure primitive numeric/boolean/GUID conversions (`parseInt`, `strconv.Atoi`, `int.Parse`).
        //    Never match bare `Parse` (which would falsely clean `url.Parse`, `JSON.Parse`, etc.).
        if matches!(
            mname,
            "parseInt"
                | "parseFloat"
                | "Number"
                | "Atoi"
                | "ParseInt"
                | "ParseFloat"
                | "ParseBool"
                | "atoi"
                | "strtol"
        ) || matches!(
            func_txt,
            "int.Parse"
                | "long.Parse"
                | "double.Parse"
                | "float.Parse"
                | "decimal.Parse"
                | "bool.Parse"
                | "Guid.Parse"
                | "Int32.Parse"
                | "Int64.Parse"
        ) {
            return AbstractValue::Clean;
        }
        if matches!(
            func_txt,
            "fmt.Sprintf"
                | "format"
                | "String.Format"
                | "filepath.Join"
                | "path.join"
                | "Path.Combine"
        ) {
            return args.iter().fold(AbstractValue::Clean, |acc, v| acc.join(v));
        }

        // 5. Conservative taint propagation.
        if recv_val.is_any_tainted() || args.iter().any(AbstractValue::is_any_tainted) {
            let mut acc = if recv_val.is_any_tainted() {
                recv_val
            } else {
                AbstractValue::Clean
            };
            for a in &args {
                if a.is_any_tainted() {
                    acc = acc.join(a);
                }
            }
            acc
        } else {
            AbstractValue::Unknown
        }
    }

    fn sanitizer_mask(&self, func_txt: &str, mname: &str) -> Option<u16> {
        match self.lang {
            PolyLang::Go => match func_txt {
                "html.EscapeString" => Some(CWE_MASK_XSS),
                "url.QueryEscape" | "url.PathEscape" => Some(CWE_MASK_CRLF | CWE_MASK_XSS),
                "filepath.Base" | "path.Base" => Some(CWE_MASK_PATH),
                _ => None,
            },
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                if func_txt.contains("DOMPurify.sanitize")
                    || matches!(
                        mname,
                        "escapeHtml" | "sanitizeHtml" | "encodeURIComponent" | "xss"
                    )
                {
                    return Some(CWE_MASK_XSS);
                }
                if func_txt.ends_with(".basename") || mname == "basename" {
                    return Some(CWE_MASK_PATH);
                }
                None
            }
            PolyLang::CSharp => match mname {
                "HtmlEncode" | "Encode"
                    if func_txt.contains("Html") || func_txt.contains("WebUtility") =>
                {
                    Some(CWE_MASK_XSS)
                }
                "GetFileName" if func_txt.contains("Path") => Some(CWE_MASK_PATH),
                _ => None,
            },
            PolyLang::Rust => {
                if mname == "file_name" {
                    Some(CWE_MASK_PATH)
                } else {
                    None
                }
            }
            PolyLang::C | PolyLang::Cpp | PolyLang::Zig => None,
        }
    }

    fn is_source_call(&self, func_txt: &str, mname: &str) -> bool {
        match self.lang {
            PolyLang::Go => {
                matches!(mname, "FormValue" | "PostFormValue" | "Getenv" | "Cookie")
                    || (func_txt.contains(".Query()") && mname == "Get")
                    || (func_txt.contains(".Header") && mname == "Get")
                    || (func_txt.contains("c.Query") || func_txt.contains("c.Param"))
            }
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                matches!(mname, "getHeader" | "header" | "param")
                    && (func_txt.starts_with("req.") || func_txt.starts_with("request."))
            }
            PolyLang::Rust => matches!(func_txt, "std::env::var" | "env::var"),
            PolyLang::CSharp => {
                func_txt.contains("Environment.GetEnvironmentVariable")
                    || (func_txt.contains("Request.") && mname == "ReadFormAsync")
            }
            PolyLang::C | PolyLang::Cpp => matches!(mname, "getenv" | "gets"),
            PolyLang::Zig => false,
        }
    }

    fn check_poly_sink(
        &mut self,
        line: u64,
        func_txt: &str,
        mname: &str,
        _recv: &AbstractValue,
        args: &[AbstractValue],
    ) {
        match self.lang {
            PolyLang::Go => {
                if func_txt == "exec.Command" || func_txt == "exec.CommandContext" {
                    self.record_sink_args(line, CWE_MASK_CMDI, args);
                    if args.iter().any(|v| v.is_tainted_for(CWE_MASK_CMDI)) {
                        self.analysis.detected_sinks.push(SinkObservation {
                            line,
                            cwe: "CWE-78",
                            rule_id: "otto.verifier.go.command-injection",
                            message: "Tainted argument reaches os/exec.Command.",
                        });
                    }
                } else if matches!(
                    mname,
                    "Query" | "QueryRow" | "Exec" | "QueryContext" | "ExecContext"
                ) {
                    let sql_idx = if mname.ends_with("Context") { 1 } else { 0 };
                    if let Some(sql) = args.get(sql_idx) {
                        self.record_sink_args(line, CWE_MASK_SQLI, std::slice::from_ref(sql));
                        if sql.is_tainted_for(CWE_MASK_SQLI) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-89",
                                rule_id: "otto.verifier.go.sql-injection",
                                message: "Tainted SQL query reaches database/sql execution.",
                            });
                        }
                    }
                } else if matches!(
                    func_txt,
                    "os.Open" | "os.ReadFile" | "os.Create" | "ioutil.ReadFile"
                ) {
                    if let Some(p) = args.first() {
                        self.record_sink_args(line, CWE_MASK_PATH, std::slice::from_ref(p));
                        if p.is_tainted_for(CWE_MASK_PATH) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-22",
                                rule_id: "otto.verifier.go.path-traversal",
                                message: "Tainted path reaches Go filesystem API.",
                            });
                        }
                    }
                } else if func_txt == "http.Redirect" {
                    if let Some(url) = args.get(2) {
                        self.record_sink_args(line, CWE_MASK_REDIRECT, std::slice::from_ref(url));
                        if url.is_tainted_for(CWE_MASK_REDIRECT) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-601",
                                rule_id: "otto.verifier.go.open-redirect",
                                message: "Tainted URL reaches http.Redirect.",
                            });
                        }
                    }
                } else if func_txt == "template.HTML" || func_txt == "fmt.Fprintf" {
                    let relevant: Vec<AbstractValue> = args
                        .iter()
                        .skip(usize::from(func_txt == "fmt.Fprintf"))
                        .cloned()
                        .collect();
                    self.record_sink_args(line, CWE_MASK_XSS, &relevant);
                    if relevant.iter().any(|v| v.is_tainted_for(CWE_MASK_XSS)) {
                        self.analysis.detected_sinks.push(SinkObservation {
                            line,
                            cwe: "CWE-79",
                            rule_id: "otto.verifier.go.xss",
                            message: "Tainted data written unescaped to HTTP/HTML output.",
                        });
                    }
                } else if matches!(func_txt, "md5.New" | "md5.Sum" | "sha1.New" | "sha1.Sum") {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-328",
                        rule_id: "otto.verifier.go.weak-hash",
                        message: "Weak cryptographic hash (MD5/SHA-1) used in Go.",
                    });
                }
            }
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                if matches!(mname, "exec" | "execSync") {
                    if let Some(cmd) = args.first() {
                        self.record_sink_args(line, CWE_MASK_CMDI, std::slice::from_ref(cmd));
                        if cmd.is_tainted_for(CWE_MASK_CMDI) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-78",
                                rule_id: "otto.verifier.js.command-injection",
                                message: "Tainted input reaches child_process shell execution.",
                            });
                        }
                    }
                } else if func_txt == "eval" {
                    if let Some(code) = args.first() {
                        self.record_sink_args(line, CWE_MASK_CODE, std::slice::from_ref(code));
                        if code.is_tainted_for(CWE_MASK_CODE) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-94",
                                rule_id: "otto.verifier.js.code-injection",
                                message: "Tainted input reaches dynamic eval().",
                            });
                        }
                    }
                } else if matches!(
                    mname,
                    "readFile"
                        | "readFileSync"
                        | "writeFile"
                        | "writeFileSync"
                        | "createReadStream"
                ) {
                    if let Some(p) = args.first() {
                        self.record_sink_args(line, CWE_MASK_PATH, std::slice::from_ref(p));
                        if p.is_tainted_for(CWE_MASK_PATH) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-22",
                                rule_id: "otto.verifier.js.path-traversal",
                                message: "Tainted path reaches Node.js filesystem API.",
                            });
                        }
                    }
                } else if mname == "query" {
                    if let Some(sql) = args.first() {
                        self.record_sink_args(line, CWE_MASK_SQLI, std::slice::from_ref(sql));
                        if sql.is_tainted_for(CWE_MASK_SQLI) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-89",
                                rule_id: "otto.verifier.js.sql-injection",
                                message: "Tainted SQL reaches database query.",
                            });
                        }
                    }
                } else if mname.starts_with("bypassSecurityTrust")
                    || (matches!(mname, "send" | "write")
                        && (func_txt.starts_with("res.") || func_txt.starts_with("document.")))
                {
                    if let Some(html) = args.first() {
                        self.record_sink_args(line, CWE_MASK_XSS, std::slice::from_ref(html));
                        if html.is_tainted_for(CWE_MASK_XSS) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-79",
                                rule_id: "otto.verifier.js.xss",
                                message:
                                    "Tainted data reaches unsanitized HTML/Angular trust sink.",
                            });
                        }
                    }
                } else if mname == "redirect" && func_txt.starts_with("res.") {
                    if let Some(url) = args.last() {
                        self.record_sink_args(line, CWE_MASK_REDIRECT, std::slice::from_ref(url));
                        if url.is_tainted_for(CWE_MASK_REDIRECT) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-601",
                                rule_id: "otto.verifier.js.open-redirect",
                                message: "Tainted URL reaches HTTP redirect.",
                            });
                        }
                    }
                } else if mname == "createHash" {
                    if let Some(AbstractValue::ConstStr(alg)) = args.first() {
                        if is_weak_hash_algorithm(alg) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-328",
                                rule_id: "otto.verifier.js.weak-hash",
                                message: "Weak cryptographic hash (MD5/SHA-1) passed to crypto.createHash.",
                            });
                        }
                    }
                }
            }
            PolyLang::Rust => {
                if func_txt.ends_with("Command::new") || mname == "arg" {
                    if let Some(a) = args.first() {
                        self.record_sink_args(line, CWE_MASK_CMDI, std::slice::from_ref(a));
                        if a.is_tainted_for(CWE_MASK_CMDI) && func_txt.ends_with("Command::new") {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-78",
                                rule_id: "otto.verifier.rust.command-injection",
                                message: "Tainted binary reaches std::process::Command::new.",
                            });
                        }
                    }
                } else if matches!(
                    func_txt,
                    "std::fs::read"
                        | "std::fs::read_to_string"
                        | "fs::read"
                        | "fs::read_to_string"
                        | "File::open"
                ) {
                    if let Some(p) = args.first() {
                        self.record_sink_args(line, CWE_MASK_PATH, std::slice::from_ref(p));
                        if p.is_tainted_for(CWE_MASK_PATH) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-22",
                                rule_id: "otto.verifier.rust.path-traversal",
                                message: "Tainted path reaches Rust filesystem API.",
                            });
                        }
                    }
                } else if func_txt.contains("md5::compute")
                    || func_txt.contains("Md5::new")
                    || func_txt.contains("Sha1::new")
                {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-328",
                        rule_id: "otto.verifier.rust.weak-hash",
                        message: "Weak cryptographic hash (MD5/SHA-1) used in Rust.",
                    });
                }
            }
            PolyLang::CSharp => {
                if func_txt.ends_with("Process.Start") {
                    self.record_sink_args(line, CWE_MASK_CMDI, args);
                    if args.iter().any(|v| v.is_tainted_for(CWE_MASK_CMDI)) {
                        self.analysis.detected_sinks.push(SinkObservation {
                            line,
                            cwe: "CWE-78",
                            rule_id: "otto.verifier.csharp.command-injection",
                            message: "Tainted argument reaches Process.Start.",
                        });
                    }
                } else if matches!(
                    func_txt,
                    "File.ReadAllText" | "File.Open" | "File.OpenRead" | "File.WriteAllText"
                ) {
                    if let Some(p) = args.first() {
                        self.record_sink_args(line, CWE_MASK_PATH, std::slice::from_ref(p));
                        if p.is_tainted_for(CWE_MASK_PATH) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-22",
                                rule_id: "otto.verifier.csharp.path-traversal",
                                message: "Tainted path reaches System.IO.File API.",
                            });
                        }
                    }
                } else if func_txt.ends_with("Response.Write") {
                    if let Some(html) = args.first() {
                        self.record_sink_args(line, CWE_MASK_XSS, std::slice::from_ref(html));
                        if html.is_tainted_for(CWE_MASK_XSS) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-79",
                                rule_id: "otto.verifier.csharp.xss",
                                message: "Tainted input written directly to HTTP Response.",
                            });
                        }
                    }
                } else if func_txt.ends_with("Response.Redirect") {
                    if let Some(url) = args.first() {
                        self.record_sink_args(line, CWE_MASK_REDIRECT, std::slice::from_ref(url));
                        if url.is_tainted_for(CWE_MASK_REDIRECT) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-601",
                                rule_id: "otto.verifier.csharp.open-redirect",
                                message: "Tainted URL reaches Response.Redirect.",
                            });
                        }
                    }
                } else if func_txt.contains("MD5.Create") || func_txt.contains("SHA1.Create") {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-328",
                        rule_id: "otto.verifier.csharp.weak-hash",
                        message: "Weak cryptographic hash (MD5/SHA-1) used in C#.",
                    });
                }
            }
            PolyLang::C | PolyLang::Cpp => {
                if matches!(mname, "system" | "popen") {
                    if let Some(cmd) = args.first() {
                        self.record_sink_args(line, CWE_MASK_CMDI, std::slice::from_ref(cmd));
                        if cmd.is_tainted_for(CWE_MASK_CMDI) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-78",
                                rule_id: "otto.verifier.c.command-injection",
                                message: "Tainted command reaches C/C++ system()/popen().",
                            });
                        }
                    }
                } else if mname == "gets" {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-120",
                        rule_id: "otto.verifier.c.unbounded-gets",
                        message: "gets() performs unbounded buffer read (classic buffer overflow).",
                    });
                } else if matches!(mname, "strcpy" | "strcat" | "sprintf") {
                    let src_idx = if mname == "sprintf" { 2 } else { 1 };
                    let relevant: Vec<AbstractValue> =
                        args.iter().skip(src_idx.min(args.len())).cloned().collect();
                    self.record_sink_args(line, CWE_MASK_ALL_INJECTION, &relevant);
                    if relevant
                        .iter()
                        .any(|v| v.is_tainted_for(CWE_MASK_ALL_INJECTION))
                    {
                        self.analysis.detected_sinks.push(SinkObservation {
                            line,
                            cwe: "CWE-120",
                            rule_id: "otto.verifier.c.unbounded-copy",
                            message: "Tainted data reaches unbounded C string copy/format API.",
                        });
                    }
                } else if mname == "fopen" {
                    if let Some(p) = args.first() {
                        self.record_sink_args(line, CWE_MASK_PATH, std::slice::from_ref(p));
                        if p.is_tainted_for(CWE_MASK_PATH) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-22",
                                rule_id: "otto.verifier.c.path-traversal",
                                message: "Tainted path reaches fopen().",
                            });
                        }
                    }
                } else if matches!(mname, "MD5" | "SHA1" | "MD5_Init" | "SHA1_Init") {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-328",
                        rule_id: "otto.verifier.c.weak-hash",
                        message: "Weak cryptographic hash (MD5/SHA-1) used in C/C++.",
                    });
                }
            }
            PolyLang::Zig => {}
        }
    }

    fn apply_guard_refinements(&mut self, cond: Node<'a>, holds: bool, env: &mut Env) {
        let mut cur = cond;
        while cur.kind() == "parenthesized_expression" {
            if let Some(inner) = cur.named_child(0) {
                cur = inner;
            } else {
                break;
            }
        }
        let txt = self.text(cur).trim();
        if txt.starts_with('!') {
            if let Some(inner) = cur.named_child(0) {
                self.apply_guard_refinements(inner, !holds, env);
            }
            return;
        }
        // Generic canonical/normalized path containment guard across Go/JS/TS/Rust/C#:
        // ONLY accept `startsWith`/`StartsWith`/`starts_with`/`HasPrefix` when the checked
        // target itself (the receiver or `strings.HasPrefix` first argument — NEVER the base/prefix
        // argument) was explicitly canonicalized/normalized.
        if holds
            && (txt.contains(".startsWith(")
                || txt.contains(".StartsWith(")
                || txt.contains(".starts_with(")
                || txt.contains("strings.HasPrefix("))
        {
            if let Some(target_expr) = extract_prefix_guard_target(txt) {
                if let Some((var, target_is_normalized)) =
                    resolve_normalized_target(target_expr, env)
                {
                    if target_is_normalized {
                        env.vars
                            .insert(var.clone(), AbstractValue::Sanitized(CWE_MASK_PATH));
                        self.analysis.path_guarded_vars.insert(var);
                    }
                }
            }
        }
    }
}

fn parse_poly_string(raw: &str) -> Option<String> {
    if let Some(s) = parse_java_string(raw) {
        return Some(s);
    }
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('\'') && t.ends_with('\'')) || (t.starts_with('`') && t.ends_with('`')))
    {
        return Some(t[1..t.len() - 1].to_owned());
    }
    None
}

/// Extracts ONLY the expression being checked in a prefix guard (the first argument of
/// `strings.HasPrefix(target, base)` or the receiver before `.startsWith(` / `.StartsWith(` /
/// `.starts_with(`), completely excluding the base/prefix argument.
fn extract_prefix_guard_target(txt: &str) -> Option<&str> {
    if let Some(idx) = txt.find("strings.HasPrefix(") {
        let after = &txt[idx + "strings.HasPrefix(".len()..];
        let mut depth = 0usize;
        for (i, ch) in after.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                ',' if depth == 0 => {
                    let arg = after[..i].trim();
                    return (!arg.is_empty()).then_some(arg);
                }
                _ => {}
            }
        }
        return None;
    }
    for sep in [".startsWith(", ".StartsWith(", ".starts_with("] {
        if let Some(idx) = txt.find(sep) {
            let recv = txt[..idx].trim();
            return (!recv.is_empty()).then_some(recv);
        }
    }
    None
}

fn is_plain_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Resolves the variable name from a prefix guard's target expression and reports whether
/// that target itself is canonicalized/normalized (either previously tracked in
/// `env.normalized_vars` or directly wrapped in an inline normalization call).
fn resolve_normalized_target(target: &str, env: &Env) -> Option<(String, bool)> {
    let t = target.trim();
    if is_plain_ident(t) {
        return Some((t.to_owned(), env.normalized_vars.contains(t)));
    }
    // Single-argument wrapper: `filepath.Clean(p)`, `path.Clean(p)`, `path.normalize(p)`,
    // `path.resolve(p)`, `Path.GetFullPath(p)`, `fs.realpathSync(p)`.
    for prefix in [
        "filepath.Clean(",
        "path.Clean(",
        "path.normalize(",
        "path.resolve(",
        "Path.GetFullPath(",
        "realpath(",
        "realpathSync(",
    ] {
        if let Some(idx) = t.find(prefix) {
            let inner = t[idx + prefix.len()..].strip_suffix(')')?.trim();
            if is_plain_ident(inner) {
                return Some((inner.to_owned(), true));
            }
            return None;
        }
    }
    // Method chain on a variable: `p.canonicalize()`, `p.normalize()`.
    if PolyEvaluator::is_path_normalizer_expr(t) {
        let head = t.split(['.', '(']).next()?.trim();
        if is_plain_ident(head) {
            return Some((head.to_owned(), true));
        }
    }
    None
}
