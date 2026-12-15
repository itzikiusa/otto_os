//! Unified, deterministic Stage-2 AST verifier for all Otto IDE brace languages:
//! Go, JavaScript, TypeScript/TSX (incl. React & Angular), Svelte, Rust, C#, C, C++, and Zig.
//!
//! Shares the core abstract-value lattice (`AbstractValue`, `Env`, `MethodAnalysis`)
//! with `eval.rs` and `python.rs`. Performs:
//! - Constant folding (`int`/`bool`/`str` arithmetic, comparisons, concatenation, template literals).
//! - Dead-branch pruning on constant `if`/`else` and ternary (`?:`) expressions (`pruned_ranges`).
//! - Validation-guard refinement (canonicalized/normalized `startsWith`/`HasPrefix`/`starts_with`).
//! - Per-language CWE-typed sanitizers (`filepath.Base`, `html.EscapeString`, `DOMPurify.sanitize`,
//!   `path.basename`, `HtmlEncoder.Encode`, `Path.GetFileName`, `Path::file_name()`).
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
    eval_binary, is_nontrivial_base_prefix, parse_java_int, parse_java_string, AbstractValue, Env,
    MethodAnalysis, SinkObservation, CWE_MASK_CODE, CWE_MASK_PATH, CWE_MASK_XSS,
};
use super::FileMethodAnalyses;

const MAX_UNKNOWN_BRANCH_DEPTH: u8 = 4;
const MAX_POLY_EVAL_DEPTH: u16 = 160;
const MAX_POLY_GUARD_DEPTH: u8 = 64;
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
        use super::frameworks;
        match self {
            Self::Go => frameworks::go::might_contain_go_sink(src),
            Self::JavaScript | Self::TypeScript | Self::Tsx => {
                frameworks::js_ts::might_contain_jsts_sink(src)
            }
            Self::Svelte => {
                src.contains("{@html") || frameworks::js_ts::might_contain_jsts_sink(src)
            }
            Self::Rust => frameworks::rust::might_contain_rust_sink(src),
            Self::CSharp => frameworks::csharp::might_contain_cs_sink(src),
            Self::C | Self::Cpp => frameworks::c_cpp::might_contain_c_sink(src),
            Self::Zig => frameworks::zig::might_contain_zig_sink(src),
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
        return Some(super::frameworks::zig::analyze_zig_framework_source(source));
    }
    if lang == PolyLang::Svelte {
        return Some(analyze_svelte_source(source, only_lines, prefilter_fns));
    }

    let tree = parse_poly(lang, source)?;
    // Build a sorted list of 1-based line numbers containing any sink token in ONE linear pass
    // over the file (O(N)), preventing quadratic rescans on deeply nested arrow functions.
    let sink_lines: Option<Vec<u64>> = if prefilter_fns && only_lines.is_none() {
        let mut lines = Vec::new();
        for (idx, line) in source.lines().enumerate() {
            if lang.might_contain_sink(line) {
                lines.push(idx as u64 + 1);
            }
        }
        Some(lines)
    } else {
        None
    };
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
                None => match &sink_lines {
                    Some(sl) => {
                        let i = sl.partition_point(|&l| l < start);
                        sl.get(i).is_some_and(|&l| l <= end)
                    }
                    None => true,
                },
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
    let mut script_imported_vars: HashSet<String> = HashSet::new();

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
        // Collect static `import foo from '...'` bindings so `{@html icon}` for imported SVG/raw
        // assets is not treated as attacker-tainted input.
        for raw in script_src.lines() {
            let t = raw.trim();
            if let Some(rest) = t.strip_prefix("import ") {
                if let Some((lhs, _)) = rest.split_once(" from ") {
                    for part in lhs.trim().trim_matches(['{', '}']).split(',') {
                        let ident = part.trim().rsplit(" as ").next().unwrap_or("").trim();
                        if is_plain_ident(ident) {
                            script_imported_vars.insert(ident.to_owned());
                        }
                    }
                }
            }
        }
        if let Some(tree) = parse_poly(PolyLang::TypeScript, script_src) {
            // Collect immutable top-level `const` bindings ONLY: mutable `let`/`var` bindings
            // can be written inside functions, async handlers, reactive `$:` statements, or
            // template `bind:`/`on:` directives, so NEVER treat `let`/`var` as Clean.
            let mut const_names: HashSet<String> = HashSet::new();
            let mut root_c = tree.root_node().walk();
            for ch in tree.root_node().named_children(&mut root_c) {
                if ch.kind() == "lexical_declaration" {
                    let decl_txt = ch
                        .utf8_text(script_src.as_bytes())
                        .unwrap_or("")
                        .trim_start();
                    if decl_txt.starts_with("const ") {
                        let mut dc = ch.walk();
                        for d in ch.named_children(&mut dc) {
                            if d.kind() == "variable_declarator" {
                                if let Some(n) = d.child_by_field_name("name") {
                                    if n.kind() == "identifier" {
                                        if let Ok(id) = n.utf8_text(script_src.as_bytes()) {
                                            const_names.insert(id.to_owned());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let mut ev = PolyEvaluator::new(PolyLang::TypeScript, script_src, line_offset);
            let mut env = Env::default();
            let _ = ev.exec_stmt(tree.root_node(), &mut env);
            if !ev.analysis.incomplete {
                for (k, v) in &env.vars {
                    if const_names.contains(k) && v.is_provably_safe_for(CWE_MASK_XSS) {
                        if matches!(v, AbstractValue::Sanitized(_) | AbstractValue::SafeFor(_)) {
                            script_sanitized_vars.insert(k.clone());
                        } else {
                            script_clean_vars.insert(k.clone());
                        }
                    } else if v.is_tainted_for(CWE_MASK_XSS) {
                        script_tainted_vars.insert(k.clone());
                    }
                }
            }
            let start = line_offset + 1;
            let end = source[..body_end].bytes().filter(|&b| b == b'\n').count() as u64 + 1;
            results.push(((start, end), ev.analysis));
        }
        search_from = body_end + "</script>".len();
    }

    // Template scan for EVERY `{@html <expr>}` XSS sink on each line.
    let mut tmpl_analysis = MethodAnalysis::default();
    let total_lines = source.lines().count().max(1) as u64;
    for (idx, raw_line) in source.lines().enumerate() {
        let line_no = idx as u64 + 1;
        tmpl_analysis.reachable_lines.insert(line_no);
        let mut cursor = 0usize;
        while let Some(rel) = raw_line[cursor..].find("{@html ") {
            let pos = cursor + rel;
            let rest = &raw_line[pos + "{@html ".len()..];
            let Some(close_idx) = rest.find('}') else {
                break;
            };
            let expr = rest[..close_idx].trim();
            cursor = pos + "{@html ".len() + close_idx + 1;

            let is_safe =
                svelte_html_expr_is_safe(expr, &script_sanitized_vars, &script_clean_vars);
            let is_imported = is_plain_ident(expr) && script_imported_vars.contains(expr);
            let val = if is_safe {
                AbstractValue::Sanitized(CWE_MASK_XSS)
            } else if is_imported {
                AbstractValue::Unknown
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
            if !is_safe
                && !is_imported
                && only_lines.is_none()
                && (!prefilter_fns || !expr.is_empty())
            {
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

/// Parses a Svelte `{@html <expr>}` expression with tree-sitter TypeScript and returns true
/// ONLY when the root AST expression is:
/// - a single string literal (never `'<b>' + x + '</b>'`), OR
/// - a single call expression to `DOMPurify.sanitize(...)` / `sanitizeHtml(...)` /
///   `escapeHtml(...)` (never `escapeHtml(a) + raw(b)`), OR
/// - a single identifier referring to an immutable `const` proven safe in `<script>`.
fn svelte_html_expr_is_safe(
    expr: &str,
    script_sanitized_vars: &HashSet<String>,
    script_clean_vars: &HashSet<String>,
) -> bool {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Some(tree) = parse_poly(PolyLang::TypeScript, trimmed) else {
        return false;
    };
    let root = tree.root_node();
    if root.has_error() || root.named_child_count() != 1 {
        return false;
    }
    let Some(stmt) = root.named_child(0) else {
        return false;
    };
    let mut node = if stmt.kind() == "expression_statement" {
        let Some(e) = stmt.named_child(0) else {
            return false;
        };
        e
    } else {
        stmt
    };
    for _ in 0..MAX_POLY_GUARD_DEPTH {
        if node.kind() == "parenthesized_expression" {
            let Some(inner) = node.named_child(0) else {
                return false;
            };
            node = inner;
        } else {
            break;
        }
    }
    match node.kind() {
        "string" => true,
        "identifier" => {
            let id = node.utf8_text(trimmed.as_bytes()).unwrap_or("");
            script_sanitized_vars.contains(id) || script_clean_vars.contains(id)
        }
        "call_expression" => {
            let fn_txt = node
                .child_by_field_name("function")
                .and_then(|n| n.utf8_text(trimmed.as_bytes()).ok())
                .unwrap_or("")
                .trim();
            matches!(fn_txt, "DOMPurify.sanitize" | "sanitizeHtml" | "escapeHtml")
        }
        _ => false,
    }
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
    eval_depth: u16,
    in_loop_depth: u8,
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
            eval_depth: 0,
            in_loop_depth: 0,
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
                    if matches!(
                        self.lang,
                        PolyLang::JavaScript
                            | PolyLang::TypeScript
                            | PolyLang::Tsx
                            | PolyLang::Svelte
                    ) {
                        for binding in
                            super::frameworks::js_ts::jsts_source_destructured_bindings(txt)
                        {
                            env.vars.insert(binding, AbstractValue::Tainted);
                        }
                    }
                    let name = cur
                        .child_by_field_name("name")
                        .or_else(|| cur.child_by_field_name("pattern"))
                        .or_else(|| cur.named_child(0))
                        .map(|n| self.text(n))
                        .unwrap_or("");
                    if !name.is_empty()
                        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        let is_framework_source = match self.lang {
                            PolyLang::Rust => {
                                let param_ty = cur
                                    .child_by_field_name("type")
                                    .map(|n| self.text(n))
                                    .unwrap_or(txt);
                                super::frameworks::rust::is_rust_source_param(param_ty)
                            }
                            PolyLang::CSharp => super::frameworks::csharp::is_cs_source_param(txt),
                            PolyLang::JavaScript
                            | PolyLang::TypeScript
                            | PolyLang::Tsx
                            | PolyLang::Svelte => {
                                super::frameworks::js_ts::is_jsts_source_param(txt)
                            }
                            _ => false,
                        };
                        let val = if is_framework_source {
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
        if self.in_loop_depth > 0 {
            return;
        }
        let start = node.start_position().row as u64 + 1 + self.line_offset;
        let end = node.end_position().row as u64 + 1 + self.line_offset;
        self.analysis.pruned_ranges.push((start, end));
    }

    fn record_sink_args(&mut self, line: u64, mask: u16, args: &[AbstractValue]) {
        self.analysis
            .line_sink_args
            .entry((line, mask))
            .or_default()
            .extend(args.iter().cloned());
    }

    fn exec_stmt(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        if self.eval_depth >= MAX_POLY_EVAL_DEPTH || self.expired() {
            self.analysis.incomplete = true;
            return FlowAction::Continue;
        }
        self.eval_depth += 1;
        let res = self.exec_stmt_inner(node, env);
        self.eval_depth -= 1;
        res
    }

    fn exec_stmt_inner(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        match node.kind() {
            "program" | "source_file" | "compilation_unit" | "translation_unit" | "block"
            | "statement_block" | "statement_list" | "compound_statement" | "else_clause" => {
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
            "break_statement" | "continue_statement" => {
                self.mark_line(node);
                FlowAction::Break
            }
            "if_statement" | "if_expression" => self.exec_if(node, env),
            "export_statement" => {
                self.mark_line(node);
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if !is_function_node(ch.kind()) {
                        let _ = self.exec_stmt(ch, env);
                    }
                }
                FlowAction::Continue
            }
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
                    if matches!(
                        expr.kind(),
                        "for_expression" | "while_expression" | "loop_expression"
                    ) {
                        return self.exec_loop(expr, env);
                    }
                    let _ = self.eval_expr(expr, env);
                }
                FlowAction::Continue
            }
            "inc_statement" | "dec_statement" => {
                self.mark_line(node);
                self.havoc_poly_assigned_vars(node, env);
                FlowAction::Continue
            }
            "try_statement" => {
                self.analysis.reachable_lines.insert(self.line_of(node));
                let before_try = env.clone();
                if let Some(body) = node.child_by_field_name("body") {
                    let _ = self.exec_stmt(body, env);
                }
                let mut catch_base = before_try.join(env);
                if let Some(body) = node.child_by_field_name("body") {
                    self.havoc_poly_assigned_vars(body, &mut catch_base);
                }
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if ch.kind().contains("catch") {
                        let mut sub = catch_base.clone();
                        if let Some(cb) = ch.child_by_field_name("body").or_else(|| {
                            let mut cc = ch.walk();
                            let found = ch.named_children(&mut cc).find(|n| {
                                matches!(
                                    n.kind(),
                                    "block" | "statement_block" | "compound_statement"
                                )
                            });
                            found
                        }) {
                            let _ = self.exec_stmt(cb, &mut sub);
                        }
                        *env = env.join(&sub);
                    } else if ch.kind().contains("finally") {
                        if let Some(fb) = ch.child_by_field_name("body").or_else(|| {
                            let mut fc = ch.walk();
                            let found = ch.named_children(&mut fc).find(|n| {
                                matches!(
                                    n.kind(),
                                    "block" | "statement_block" | "compound_statement"
                                )
                            });
                            found
                        }) {
                            let _ = self.exec_stmt(fb, env);
                        }
                    }
                }
                FlowAction::Continue
            }
            "for_statement" | "for_in_statement" | "for_range_loop" | "for_expression"
            | "while_statement" | "while_expression" | "do_statement" | "loop_expression"
            | "foreach_statement" => self.exec_loop(node, env),
            "comment" | "line_comment" | "block_comment" | "empty_statement"
            | "import_statement" | "import_declaration" | "package_clause" | "use_declaration"
            | "using_directive" | "preproc_include" => FlowAction::Continue,
            _ => {
                // Opt-in soundness: any unmodeled statement (`switch`, `match`, `defer`, `go`,
                // etc.) disables refutation for this function. Evaluate children on cloned envs
                // (never strong-updating across arms!) and havoc all assigned vars.
                self.analysis.incomplete = true;
                self.mark_line(node);
                let base = env.clone();
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if !is_function_node(ch.kind()) {
                        let mut child_env = base.clone();
                        let _ = self.eval_expr(ch, &mut child_env);
                    }
                }
                self.havoc_poly_assigned_vars(node, env);
                FlowAction::Continue
            }
        }
    }

    fn exec_loop(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        self.analysis.reachable_lines.insert(self.line_of(node));
        let pre_loop = env.clone();
        // Sound loop abstraction: havoc all variables written/incremented/addressed inside the
        // loop BEFORE executing the body, and suppress dead-branch pruning while inside a loop.
        self.havoc_poly_assigned_vars(node, env);
        let body_opt = node.child_by_field_name("body").or_else(|| {
            let mut c = node.walk();
            let found = node.named_children(&mut c).find(|ch| {
                matches!(
                    ch.kind(),
                    "block" | "statement_block" | "compound_statement"
                )
            });
            found
        });
        if let Some(body) = body_opt {
            self.in_loop_depth = self.in_loop_depth.saturating_add(1);
            let mut loop_env = env.clone();
            let _ = self.exec_stmt(body, &mut loop_env);
            self.in_loop_depth = self.in_loop_depth.saturating_sub(1);
            *env = pre_loop.join(env).join(&loop_env);
        }
        FlowAction::Continue
    }

    fn havoc_poly_assigned_vars(&mut self, node: Node<'a>, env: &mut Env) {
        let mut stack = vec![node];
        let mut visited = 0usize;
        while let Some(cur) = stack.pop() {
            visited += 1;
            if visited > 4_096 {
                self.analysis.incomplete = true;
                return;
            }
            match cur.kind() {
                "assignment_expression"
                | "augmented_assignment_expression"
                | "assignment_statement"
                | "short_var_declaration" => {
                    if let Some(left) = cur.child_by_field_name("left") {
                        if left.kind() == "identifier" {
                            let name = self.text(left);
                            let next = env.get_var(name).join(&AbstractValue::Unknown);
                            env.vars.insert(name.to_owned(), next);
                            env.normalized_vars.remove(name);
                        } else {
                            let mut lc = left.walk();
                            for ch in left.named_children(&mut lc) {
                                if ch.kind() == "identifier" {
                                    let name = self.text(ch);
                                    let next = env.get_var(name).join(&AbstractValue::Unknown);
                                    env.vars.insert(name.to_owned(), next);
                                    env.normalized_vars.remove(name);
                                }
                            }
                        }
                    }
                }
                "update_expression"
                | "inc_statement"
                | "dec_statement"
                | "postfix_unary_expression"
                | "prefix_unary_expression" => {
                    if let Some(id) = cur.named_child(0) {
                        if id.kind() == "identifier" {
                            let name = self.text(id);
                            let next = env.get_var(name).join(&AbstractValue::Unknown);
                            env.vars.insert(name.to_owned(), next);
                            env.normalized_vars.remove(name);
                        }
                    }
                }
                "pointer_expression" | "reference_expression" | "unary_expression"
                    if self.text(cur).trim_start().starts_with('&') =>
                {
                    if let Some(id) = cur
                        .child_by_field_name("argument")
                        .or_else(|| cur.child_by_field_name("operand"))
                        .or_else(|| cur.named_child(0))
                    {
                        if id.kind() == "identifier" {
                            let name = self.text(id);
                            let next = env.get_var(name).join(&AbstractValue::Unknown);
                            env.vars.insert(name.to_owned(), next);
                            env.normalized_vars.remove(name);
                        }
                    }
                }
                "argument" => {
                    let txt = self.text(cur).trim_start();
                    if txt.starts_with("out ") || txt.starts_with("ref ") {
                        let mut ac = cur.walk();
                        for ch in cur.named_children(&mut ac) {
                            if ch.kind() == "identifier" {
                                let name = self.text(ch);
                                let next = env.get_var(name).join(&AbstractValue::Unknown);
                                env.vars.insert(name.to_owned(), next);
                                env.normalized_vars.remove(name);
                            }
                        }
                    }
                }
                _ => {}
            }
            let mut c = cur.walk();
            for ch in cur.named_children(&mut c) {
                stack.push(ch);
            }
        }
    }

    fn exec_if(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        self.analysis.reachable_lines.insert(self.line_of(node));
        // Go `if _, err := db.Exec(...); err != nil { ... }` has a lexically scoped `initializer`.
        // If it shadows an outer variable, mark incomplete and restore outer bindings on exit.
        let mut init_outer: Option<Env> = None;
        if let Some(init) = node.child_by_field_name("initializer") {
            let outer = env.clone();
            let _ = self.exec_stmt(init, env);
            if init.kind() == "short_var_declaration" {
                init_outer = Some(outer);
            }
        }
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

        let act = match cond_bool {
            Some(true) => {
                if let Some(a) = alt {
                    self.mark_pruned(a);
                }
                if let Some(c) = cons {
                    self.exec_stmt(c, env)
                } else {
                    FlowAction::Continue
                }
            }
            Some(false) => {
                if let Some(c) = cons {
                    self.mark_pruned(c);
                }
                if let Some(a) = alt {
                    self.exec_stmt(a, env)
                } else {
                    FlowAction::Continue
                }
            }
            None => {
                if self.branch_depth >= MAX_UNKNOWN_BRANCH_DEPTH {
                    self.analysis.incomplete = true;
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
                    FlowAction::Continue
                } else {
                    self.branch_depth += 1;
                    let mut env_then = env.clone();
                    let mut env_else = env.clone();
                    if let Some(cn) = cond_node {
                        self.apply_guard_refinements(cn, true, &mut env_then, 0);
                        self.apply_guard_refinements(cn, false, &mut env_else, 0);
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
        };
        if let Some(outer) = init_outer {
            // Re-join any outer variable that may have been lexically shadowed by Go `if x := ...;`.
            for (k, v) in outer.vars {
                let merged = env.get_var(&k).join(&v);
                env.vars.insert(k, merged);
            }
        }
        act
    }

    /// Returns true ONLY when the AST node itself IS a filesystem path normalization call
    /// (never `str.normalize("NFC")` Unicode normalization or `x || path.resolve(d)`).
    fn is_path_normalizer_node(&self, mut node: Node<'a>) -> bool {
        for _ in 0..MAX_POLY_GUARD_DEPTH {
            match node.kind() {
                "parenthesized_expression" | "try_expression" | "await_expression" => {
                    if let Some(inner) = node.named_child(0) {
                        node = inner;
                    } else {
                        return false;
                    }
                }
                _ => break,
            }
        }
        if !matches!(node.kind(), "call_expression" | "invocation_expression") {
            return false;
        }
        let Some(fn_node) = node
            .child_by_field_name("function")
            .or_else(|| node.named_child(0))
        else {
            return false;
        };
        let ft = self.text(fn_node).trim();
        let mname = ft.rsplit(['.', ':', '>']).next().unwrap_or(ft).trim();
        matches!(
            ft,
            "filepath.Clean"
                | "path.Clean"
                | "path.normalize"
                | "path.resolve"
                | "Path.GetFullPath"
                | "fs.realpathSync"
                | "realpathSync"
                | "realpath"
                | "std::fs::canonicalize"
                | "fs::canonicalize"
        ) || (self.lang == PolyLang::Rust && ft.ends_with(".canonicalize"))
            || (matches!(
                self.lang,
                PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
            ) && super::frameworks::js_ts::is_jsts_path_normalizer(ft))
            || (self.lang == PolyLang::CSharp
                && super::frameworks::csharp::is_cs_path_normalizer(ft, mname))
            || (matches!(self.lang, PolyLang::C | PolyLang::Cpp)
                && super::frameworks::c_cpp::is_c_path_normalizer(ft, mname))
    }

    fn bind_var(
        &self,
        env: &mut Env,
        name: String,
        val: AbstractValue,
        rhs_node: Option<Node<'a>>,
    ) {
        let is_norm = rhs_node.is_some_and(|n| {
            self.is_path_normalizer_node(n)
                || (n.kind() == "identifier" && env.normalized_vars.contains(self.text(n)))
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
        // JS/TS/C#/C/C++ variable declarators: uninitialized declarations (`let f;`, `string p;`)
        // MUST start as Unknown, NEVER Clean!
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
                    .unwrap_or(AbstractValue::Unknown);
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
        let op = node
            .child_by_field_name("operator")
            .map(|n| self.text(n))
            .unwrap_or("=");
        let is_compound = op != "=" && op != ":=";
        let mut lc = left.walk();
        let lnodes: Vec<Node<'a>> = left.named_children(&mut lc).collect();
        let mut rc = right.walk();
        let rnodes: Vec<Node<'a>> = right.named_children(&mut rc).collect();
        if rnodes.len() == 1 && !lnodes.is_empty() {
            let v = self.eval_expr(rnodes[0], env);
            for (idx, lnode) in lnodes.iter().enumerate() {
                let name = self.text(*lnode).to_owned();
                if name == "_" {
                    continue;
                }
                if idx == 0 {
                    if is_compound {
                        let next = env.get_var(&name).join(&v);
                        self.bind_var(env, name, next, None);
                    } else {
                        self.bind_var(env, name, v.clone(), Some(rnodes[0]));
                    }
                } else {
                    // Multi-return (`u, cmd := parse(r)`): never leave secondary targets with
                    // stale constants from earlier assignments!
                    self.bind_var(env, name, AbstractValue::Unknown, None);
                }
            }
        } else {
            for (l, r) in lnodes.iter().zip(rnodes.iter()) {
                let v = self.eval_expr(*r, env);
                let name = self.text(*l).to_owned();
                if name != "_" {
                    if is_compound {
                        let next = env.get_var(&name).join(&v);
                        self.bind_var(env, name, next, None);
                    } else {
                        self.bind_var(env, name, v, Some(*r));
                    }
                }
            }
        }
    }

    fn eval_expr(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        if self.eval_depth >= MAX_POLY_EVAL_DEPTH || self.expired() {
            self.analysis.incomplete = true;
            return AbstractValue::Unknown;
        }
        self.eval_depth += 1;
        let res = self.eval_expr_inner(node, env);
        self.eval_depth -= 1;
        res
    }

    fn eval_expr_inner(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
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
                if self.is_member_source(txt) || base.is_any_tainted() {
                    return AbstractValue::Tainted;
                }
                // Indexing into an unmodeled container (`d["q"]`) is Unknown, NEVER Clean!
                AbstractValue::Unknown
            }
            "unary_expression" | "prefix_unary_expression" => {
                let txt = self.text(node).trim_start();
                let operand = node
                    .child_by_field_name("operand")
                    .or_else(|| node.child_by_field_name("argument"))
                    .or_else(|| node.named_child(0));
                if txt.starts_with("++") || txt.starts_with("--") {
                    if let Some(op_n) = operand {
                        if op_n.kind() == "identifier" {
                            let name = self.text(op_n);
                            let next = env.get_var(name).join(&AbstractValue::Unknown);
                            env.vars.insert(name.to_owned(), next);
                            env.normalized_vars.remove(name);
                        }
                    }
                    return AbstractValue::Unknown;
                }
                if txt.starts_with('&') {
                    // Taking the address of a variable (`&mode`, `&debug`) allows callee mutation:
                    // havoc the identifier and mark the function incomplete for refutation.
                    if let Some(op_n) = operand {
                        if op_n.kind() == "identifier" {
                            let name = self.text(op_n);
                            let next = env.get_var(name).join(&AbstractValue::Unknown);
                            env.vars.insert(name.to_owned(), next);
                            env.normalized_vars.remove(name);
                        }
                    }
                    self.analysis.incomplete = true;
                    return AbstractValue::Unknown;
                }
                let inner = operand
                    .map(|n| self.eval_expr(n, env))
                    .unwrap_or(AbstractValue::Unknown);
                if txt.starts_with('!') {
                    match inner {
                        AbstractValue::ConstBool(b) => AbstractValue::ConstBool(!b),
                        _ => AbstractValue::Unknown,
                    }
                } else if txt.starts_with('-') {
                    match inner {
                        AbstractValue::ConstInt(n) => n
                            .checked_neg()
                            .map(AbstractValue::ConstInt)
                            .unwrap_or(AbstractValue::Clean),
                        _ => inner,
                    }
                } else {
                    inner
                }
            }
            "update_expression" | "postfix_unary_expression" => {
                if let Some(id) = node
                    .child_by_field_name("argument")
                    .or_else(|| node.named_child(0))
                {
                    if id.kind() == "identifier" {
                        let name = self.text(id);
                        let next = env.get_var(name).join(&AbstractValue::Unknown);
                        env.vars.insert(name.to_owned(), next);
                        env.normalized_vars.remove(name);
                    }
                }
                AbstractValue::Unknown
            }
            "pointer_expression" | "reference_expression" => {
                let txt = self.text(node).trim_start();
                let operand = node
                    .child_by_field_name("argument")
                    .or_else(|| node.child_by_field_name("value"))
                    .or_else(|| node.named_child(0));
                if txt.starts_with('&') {
                    if let Some(op_n) = operand {
                        if op_n.kind() == "identifier" {
                            let name = self.text(op_n);
                            let next = env.get_var(name).join(&AbstractValue::Unknown);
                            env.vars.insert(name.to_owned(), next);
                            env.normalized_vars.remove(name);
                        }
                    }
                    self.analysis.incomplete = true;
                    return AbstractValue::Unknown;
                }
                operand
                    .map(|n| self.eval_expr(n, env))
                    .unwrap_or(AbstractValue::Unknown)
            }
            "array" | "array_expression" | "slice_expression" => {
                let mut acc: Option<AbstractValue> = None;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    let v = self.eval_expr(ch, env);
                    acc = Some(match acc {
                        Some(prev) => prev.join(&v),
                        None => v,
                    });
                }
                acc.unwrap_or(AbstractValue::Unknown)
            }
            "await_expression"
            | "try_expression"
            | "cast_expression"
            | "as_expression"
            | "type_conversion_expression" => node
                .named_child(0)
                .map(|c| self.eval_expr(c, env))
                .unwrap_or(AbstractValue::Unknown),
            "for_expression" | "while_expression" | "loop_expression" => {
                let _ = self.exec_loop(node, env);
                AbstractValue::Unknown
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
                    // Assignment sinks (`innerHTML`, `outerHTML`, `srcdoc`, Koa `ctx.body`,
                    // `window.location`) via declarative JS/TS catalog.
                    if matches!(
                        self.lang,
                        PolyLang::JavaScript
                            | PolyLang::TypeScript
                            | PolyLang::Tsx
                            | PolyLang::Svelte
                    ) {
                        if let Some(hit) =
                            super::frameworks::js_ts::match_jsts_assignment_sink(ltxt, self.text(r))
                        {
                            self.record_poly_framework_hit(
                                line,
                                hit,
                                None,
                                std::slice::from_ref(&rhs),
                                true,
                            );
                        }
                    }
                    if l.kind() == "identifier" {
                        let name = ltxt.to_owned();
                        let op = node
                            .child_by_field_name("operator")
                            .map(|n| self.text(n))
                            .unwrap_or("=");
                        let is_compound =
                            node.kind() == "augmented_assignment_expression" || op != "=";
                        if is_compound {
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
            "jsx_attribute" => {
                if matches!(
                    self.lang,
                    PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx
                ) {
                    let attr_name = node.named_child(0).map(|n| self.text(n)).unwrap_or("");
                    if let Some(hit) =
                        super::frameworks::js_ts::match_jsts_html_attr_sink(attr_name)
                    {
                        if let Some(val_n) = node.named_child(1) {
                            let inner = if val_n.kind() == "jsx_expression" {
                                val_n.named_child(0).unwrap_or(val_n)
                            } else {
                                val_n
                            };
                            let v = if inner.kind() == "object" {
                                let mut acc: Option<AbstractValue> = None;
                                let mut oc = inner.walk();
                                for pair in inner.named_children(&mut oc) {
                                    if pair.kind() == "pair" {
                                        if let Some(pv) = pair.child_by_field_name("value") {
                                            let ev = self.eval_expr(pv, env);
                                            acc = Some(match acc {
                                                Some(prev) => prev.join(&ev),
                                                None => ev,
                                            });
                                        }
                                    }
                                }
                                acc.unwrap_or(AbstractValue::Unknown)
                            } else {
                                self.eval_expr(inner, env)
                            };
                            self.record_poly_framework_hit(
                                self.line_of(node),
                                hit,
                                None,
                                std::slice::from_ref(&v),
                                true,
                            );
                        }
                    }
                }
                AbstractValue::Unknown
            }
            "jsx_element"
            | "jsx_self_closing_element"
            | "jsx_opening_element"
            | "jsx_expression" => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if !is_function_node(ch.kind()) {
                        let _ = self.eval_expr(ch, env);
                    }
                }
                AbstractValue::Unknown
            }
            "object_creation_expression" | "new_expression" => self.eval_new(node, env),
            "this" | "self" => AbstractValue::Unknown,
            _ if is_function_node(node.kind()) => {
                // Closure / arrow function / func literal: may run asynchronously, zero times,
                // or multiple times. Never strong-update the caller's env; havoc anything it
                // writes and disable refutation for this function.
                self.analysis.incomplete = true;
                self.havoc_poly_assigned_vars(node, env);
                AbstractValue::Unknown
            }
            _ => {
                // Opt-in soundness: any unmodeled expression disables refutation for this
                // function. Evaluate non-function children on cloned envs so strong updates
                // inside an unmodeled expression can never clobber the caller's state.
                self.analysis.incomplete = true;
                let base = env.clone();
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if !is_function_node(ch.kind()) {
                        let mut child_env = base.clone();
                        let _ = self.eval_expr(ch, &mut child_env);
                    }
                }
                self.havoc_poly_assigned_vars(node, env);
                AbstractValue::Unknown
            }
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
                super::frameworks::js_ts::is_jsts_source_member(txt)
            }
            PolyLang::Go => super::frameworks::go::is_go_source_member(txt),
            PolyLang::CSharp => super::frameworks::csharp::is_cs_source_member(txt),
            PolyLang::C | PolyLang::Cpp | PolyLang::Rust | PolyLang::Zig => false,
        }
    }

    fn raw_arg_texts(&self, arg_list: Option<Node<'a>>) -> Vec<&'a str> {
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
            out.push(self.text(expr));
        }
        out
    }

    fn eval_new(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let line = self.line_of(node);
        let ty = node
            .child_by_field_name("type")
            .or_else(|| node.child_by_field_name("constructor"))
            .map(|n| self.text(n))
            .unwrap_or("");
        let arg_node = node.child_by_field_name("arguments");
        let args = self.eval_arg_list(arg_node, env);
        let raw_args = self.raw_arg_texts(arg_node);

        if self.lang == PolyLang::CSharp {
            let short_ty = ty.rsplit('.').next().unwrap_or(ty).trim();
            if let Some(hit) = super::frameworks::csharp::match_cs_sink(
                ty,
                short_ty,
                Some(short_ty),
                &args,
                &raw_args,
            ) {
                self.record_poly_framework_hit(line, hit, None, &args, true);
            }
        }
        if matches!(
            self.lang,
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
        ) {
            if ty == "Function" {
                self.record_sink_args(line, CWE_MASK_CODE, &args);
                if args.iter().any(|v| v.is_tainted_for(CWE_MASK_CODE)) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-94",
                        rule_id: "otto.verifier.js.code-injection",
                        message: "Tainted input reaches dynamic Function() constructor.",
                    });
                }
            } else {
                let short_ty = ty.rsplit('.').next().unwrap_or(ty).trim();
                if let Some(hit) =
                    super::frameworks::js_ts::match_jsts_sink(ty, short_ty, &args, self.text(node))
                {
                    self.record_poly_framework_hit(line, hit, None, &args, true);
                }
            }
        }
        if matches!(self.lang, PolyLang::C | PolyLang::Cpp) {
            let short_ty = ty.rsplit(['.', ':']).next().unwrap_or(ty).trim();
            if let Some(hit) =
                super::frameworks::c_cpp::match_c_sink(ty, short_ty, &args, &raw_args)
            {
                self.record_poly_framework_hit(line, hit, None, &args, true);
            }
        }
        if args.iter().any(AbstractValue::is_any_tainted) {
            AbstractValue::Tainted
        } else {
            // Unknown/mutable constructors (`new Dictionary<>()`, `new Map()`, `new Foo()`)
            // start as Unknown, never Clean.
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
            if ch.kind() == "argument" {
                let raw = self.text(ch).trim_start();
                if raw.starts_with("out ") || raw.starts_with("ref ") {
                    // C# `out` / `ref` parameter (e.g. `TryParse(..., out mode)` or `out int mode`):
                    // havoc any identifier inside and mark the function incomplete.
                    self.analysis.incomplete = true;
                    let mut ac = ch.walk();
                    for sub in ch.named_children(&mut ac) {
                        if sub.kind() == "identifier" {
                            let name = self.text(sub);
                            let next = env.get_var(name).join(&AbstractValue::Unknown);
                            env.vars.insert(name.to_owned(), next);
                            env.normalized_vars.remove(name);
                        } else if sub.kind() == "declaration_expression" {
                            if let Some(id) = sub.child_by_field_name("name") {
                                let name = self.text(id);
                                env.vars.insert(name.to_owned(), AbstractValue::Unknown);
                                env.normalized_vars.remove(name);
                            }
                        }
                    }
                    out.push(AbstractValue::Unknown);
                    continue;
                }
                let expr = ch.named_child(0).unwrap_or(ch);
                out.push(self.eval_expr(expr, env));
            } else {
                out.push(self.eval_expr(ch, env));
            }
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

        let raw_arg_node = node.child_by_field_name("arguments").or_else(|| {
            if node.kind() == "macro_invocation" {
                let mut mc = node.walk();
                let found = node
                    .named_children(&mut mc)
                    .find(|ch| ch.kind() == "token_tree");
                found
            } else {
                None
            }
        });
        let args = self.eval_arg_list(raw_arg_node, env);
        let raw_args = self.raw_arg_texts(raw_arg_node);
        let raw_call_txt = self.text(node);
        let is_macro = node.kind() == "macro_invocation";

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
            .unwrap_or(AbstractValue::Unknown);

        // 1. Check language-specific sinks via the Carbon-audited 20+-framework catalogs.
        self.check_poly_sink(
            line,
            func_txt,
            mname,
            &recv_val,
            &args,
            &raw_args,
            raw_call_txt,
            is_macro,
        );

        // 2. CWE-typed sanitizers per language (preserving `Unknown -> Unknown` so sanitizing
        //    an unknown value never triggers another CWE, and respecting multi-arg C sanitizers).
        if let Some(mask) = self.sanitizer_mask(func_txt, mname) {
            let idx = if matches!(self.lang, PolyLang::C | PolyLang::Cpp) {
                super::frameworks::c_cpp::c_sanitizer_input_index(func_txt, mname)
            } else {
                0
            };
            let input = args.get(idx).or_else(|| args.first()).unwrap_or(&recv_val);
            return input.with_sanitized(mask);
        }

        // 3. Language-specific external input sources.
        if self.is_source_call(func_txt, mname, &raw_args) {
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
        // Rust `format!(...)` macro: inspect the token_tree and treat `{ident}` captures or
        // empty arg lists conservatively as Unknown (never silently Clean!).
        if node.kind() == "macro_invocation" && func_txt == "format" {
            let tt_txt = raw_arg_node.map(|n| self.text(n)).unwrap_or("");
            if args.iter().any(AbstractValue::is_any_tainted) {
                return AbstractValue::Tainted;
            }
            if args.is_empty() || tt_txt.contains('{') {
                return AbstractValue::Unknown;
            }
            return args.iter().fold(AbstractValue::Clean, |acc, v| acc.join(v));
        }
        if matches!(
            func_txt,
            "fmt.Sprintf" | "String.Format" | "filepath.Join" | "path.join" | "Path.Combine"
        ) && !args.is_empty()
        {
            return args.iter().fold(AbstractValue::Clean, |acc, v| acc.join(v));
        }

        // 5. Conservative fallback for unknown calls: never preserve `Sanitized` masks through
        //    unknown functions (e.g. `he.decode(escapeHtml(x))`).
        if matches!(recv_val, AbstractValue::Tainted)
            || args.iter().any(|a| matches!(a, AbstractValue::Tainted))
        {
            AbstractValue::Tainted
        } else {
            AbstractValue::Unknown
        }
    }

    fn sanitizer_mask(&self, func_txt: &str, mname: &str) -> Option<u16> {
        use super::frameworks;
        match self.lang {
            PolyLang::Go => frameworks::go::go_sanitizer_mask(func_txt, mname),
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                frameworks::js_ts::jsts_sanitizer_mask(func_txt, mname)
            }
            PolyLang::CSharp => frameworks::csharp::cs_sanitizer_mask(func_txt, mname),
            PolyLang::Rust => frameworks::rust::rust_sanitizer_mask(func_txt, mname),
            PolyLang::C | PolyLang::Cpp => frameworks::c_cpp::c_sanitizer_mask(func_txt, mname),
            PolyLang::Zig => None,
        }
    }

    fn is_source_call(&self, func_txt: &str, mname: &str, raw_args: &[&str]) -> bool {
        use super::frameworks;
        match self.lang {
            PolyLang::Go => frameworks::go::is_go_source_call(func_txt, mname),
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                frameworks::js_ts::is_jsts_source_call(func_txt, mname)
            }
            PolyLang::Rust => frameworks::rust::is_rust_source_call(func_txt, mname),
            PolyLang::CSharp => frameworks::csharp::is_cs_source_call(func_txt, mname),
            PolyLang::C | PolyLang::Cpp => {
                frameworks::c_cpp::is_c_source_call(func_txt, mname, raw_args)
            }
            PolyLang::Zig => false,
        }
    }

    fn record_poly_framework_hit(
        &mut self,
        line: u64,
        hit: super::frameworks::FrameworkSinkHit,
        recv: Option<&AbstractValue>,
        args: &[AbstractValue],
        allow_augment: bool,
    ) {
        if hit.scope == super::frameworks::SinkArgScope::Unconditional {
            if allow_augment {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: hit.cwe,
                    rule_id: hit.rule_id,
                    message: hit.message,
                });
            }
            return;
        }
        let relevant = hit.relevant_args(recv, args);
        if relevant.is_empty() {
            return;
        }
        if hit.mask != 0 {
            self.record_sink_args(line, hit.mask, &relevant);
        }
        if !allow_augment {
            return;
        }
        let is_tainted = if hit.mask != 0 {
            relevant.iter().any(|v| v.is_tainted_for(hit.mask))
        } else {
            relevant.iter().any(AbstractValue::is_any_tainted)
        };
        if is_tainted {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: hit.cwe,
                rule_id: hit.rule_id,
                message: hit.message,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_poly_sink(
        &mut self,
        line: u64,
        func_txt: &str,
        mname: &str,
        recv: &AbstractValue,
        args: &[AbstractValue],
        raw_args: &[&str],
        raw_call_txt: &str,
        is_macro: bool,
    ) {
        use super::frameworks;
        let hit = match self.lang {
            PolyLang::Go => {
                frameworks::go::match_go_sink(func_txt, mname, raw_args).or_else(|| {
                    let imports_text_tpl = frameworks::go::go_imports_text_template(self.source);
                    frameworks::go::match_go_text_template_exec(mname, raw_args, imports_text_tpl)
                })
            }
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                frameworks::js_ts::match_jsts_sink(func_txt, mname, args, raw_call_txt)
            }
            PolyLang::Rust => {
                frameworks::rust::match_rust_sink(func_txt, mname, raw_args, is_macro)
            }
            PolyLang::CSharp => {
                frameworks::csharp::match_cs_sink(func_txt, mname, None, args, raw_args)
            }
            PolyLang::C | PolyLang::Cpp => {
                frameworks::c_cpp::match_c_sink(func_txt, mname, args, raw_args)
            }
            PolyLang::Zig => None,
        };
        if let Some(hit) = hit {
            // For Rust `.arg`/`.args`, always record `line_sink_args` for refutation safety
            // (so `Command::new("git").args(["clone", url])` never gets refuted by the constant
            // `"git"` binary), while scoping augmented CWE-78 detections to `Command::new` or
            // shell invocations (`sh`/`bash`/`cmd`/`powershell`).
            let allow_augment = !(self.lang == PolyLang::Rust
                && hit.cwe == "CWE-78"
                && matches!(mname, "arg" | "args")
                && !is_rust_shell_chain(func_txt));
            self.record_poly_framework_hit(line, hit, Some(recv), args, allow_augment);
        }
    }

    fn apply_guard_refinements(
        &mut self,
        cond: Node<'a>,
        holds: bool,
        env: &mut Env,
        guard_depth: u8,
    ) {
        if guard_depth >= MAX_POLY_GUARD_DEPTH {
            return;
        }
        // Iterative AST unwrap over parens and `!` unary negation (NEVER `txt.starts_with('!')`,
        // which mis-parsed `!p.startsWith(ROOT) || force`, and NEVER unbounded recursion!).
        let mut cur = cond;
        let mut holds = holds;
        for _ in 0..MAX_POLY_GUARD_DEPTH {
            match cur.kind() {
                "parenthesized_expression" => {
                    if let Some(inner) = cur.named_child(0) {
                        cur = inner;
                    } else {
                        return;
                    }
                }
                "unary_expression" | "prefix_unary_expression"
                    if self.text(cur).trim_start().starts_with('!') =>
                {
                    if let Some(inner) = cur
                        .child_by_field_name("operand")
                        .or_else(|| cur.child_by_field_name("argument"))
                        .or_else(|| cur.named_child(0))
                    {
                        cur = inner;
                        holds = !holds;
                    } else {
                        return;
                    }
                }
                _ => break,
            }
        }
        if cur.kind() == "binary_expression" {
            let op = cur
                .child_by_field_name("operator")
                .map(|n| self.text(n))
                .unwrap_or("");
            if (holds && op == "&&") || (!holds && op == "||") {
                if let Some(l) = cur.child_by_field_name("left") {
                    self.apply_guard_refinements(l, holds, env, guard_depth + 1);
                }
                if let Some(r) = cur.child_by_field_name("right") {
                    self.apply_guard_refinements(r, holds, env, guard_depth + 1);
                }
            }
            return;
        }
        if !holds || !matches!(cur.kind(), "call_expression" | "invocation_expression") {
            return;
        }
        let txt = self.text(cur).trim();
        // Generic canonical/normalized path containment guard across Go/JS/TS/Rust/C#:
        // ONLY accept `startsWith`/`StartsWith`/`starts_with`/`HasPrefix` when:
        // 1) the checked target itself (receiver or `strings.HasPrefix` first arg) is normalized, AND
        // 2) the base/prefix argument is a non-trivial base directory (never `"/"`, `""`, `"\\"`).
        let is_has_prefix = txt.contains("strings.HasPrefix(");
        let is_starts_with = txt.contains(".startsWith(")
            || txt.contains(".StartsWith(")
            || txt.contains(".starts_with(");
        if !is_has_prefix && !is_starts_with {
            return;
        }
        let prefix_arg_idx = u32::from(is_has_prefix);
        let prefix_ok = cur
            .child_by_field_name("arguments")
            .and_then(|al| al.named_child(prefix_arg_idx))
            .is_some_and(|arg| {
                let expr = if arg.kind() == "argument" {
                    arg.named_child(0).unwrap_or(arg)
                } else {
                    arg
                };
                let arg_val = self.eval_expr(expr, env);
                is_nontrivial_base_prefix(&arg_val, self.text(expr))
            });
        if !prefix_ok {
            return;
        }
        if let Some(target_expr) = extract_prefix_guard_target(txt) {
            if let Some((var, target_is_normalized)) = resolve_normalized_target(target_expr, env) {
                if target_is_normalized {
                    let cur = env.get_var(&var);
                    env.vars.insert(var, cur.with_sanitized(CWE_MASK_PATH));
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

fn is_rust_shell_chain(func_txt: &str) -> bool {
    func_txt.contains("\"sh\"")
        || func_txt.contains("\"bash\"")
        || func_txt.contains("\"dash\"")
        || func_txt.contains("\"zsh\"")
        || func_txt.contains("\"cmd\"")
        || func_txt.contains("\"cmd.exe\"")
        || func_txt.contains("\"powershell\"")
        || func_txt.contains("\"pwsh\"")
        || func_txt.contains("\"-c\"")
        || func_txt.contains("\"/C\"")
        || func_txt.contains("\"/c\"")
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
    // Method chain on a Rust Path variable: `p.canonicalize()`.
    if t.ends_with(".canonicalize()") {
        let head = t.split(['.', '(']).next()?.trim();
        if is_plain_ident(head) {
            return Some((head.to_owned(), true));
        }
    }
    None
}
