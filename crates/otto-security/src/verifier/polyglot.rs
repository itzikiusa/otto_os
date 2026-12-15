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
    eval_binary, is_nontrivial_base_prefix, is_weak_hash_algorithm, parse_java_int,
    parse_java_string, AbstractValue, Env, MethodAnalysis, SinkObservation, CWE_MASK_ALL_INJECTION,
    CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_CRLF, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI,
    CWE_MASK_XSS,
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
                        if matches!(v, AbstractValue::Sanitized(_)) {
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
                    let name = cur
                        .child_by_field_name("name")
                        .or_else(|| cur.child_by_field_name("pattern"))
                        .or_else(|| cur.named_child(0))
                        .map(|n| self.text(n))
                        .unwrap_or("");
                    if !name.is_empty()
                        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        // Mark web extractor parameters (Rust Axum `Query<...>` / `Path<...>` /
                        // `Form<...>`) as tainted; keep CLI `argv` as Unknown so ordinary CLI
                        // programs do not trigger High findings.
                        let is_web_extractor = txt.contains("Query<")
                            || txt.contains("Path<")
                            || txt.contains("Form<");
                        let val = if is_web_extractor {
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
                txt.starts_with("req.query")
                    || txt.starts_with("req.body")
                    || txt.starts_with("req.params")
                    || txt.starts_with("req.headers")
                    || txt.starts_with("req.cookies")
                    || txt.starts_with("request.query")
                    || txt.starts_with("request.body")
                    || txt.starts_with("window.location")
                    || txt.starts_with("document.location")
            }
            PolyLang::Go => {
                txt.contains(".URL.Query") || txt.contains(".FormValue") || txt.contains(".Header")
            }
            PolyLang::CSharp => {
                txt.contains("Request.Query")
                    || txt.contains("Request.Form")
                    || txt.contains("Request.Headers")
                    || txt.contains("Request.Cookies")
            }
            PolyLang::C | PolyLang::Cpp | PolyLang::Rust | PolyLang::Zig => false,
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

        // 1. Check language-specific sinks.
        self.check_poly_sink(line, func_txt, mname, &recv_val, &args, raw_arg_node);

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
        match self.lang {
            PolyLang::Go => match func_txt {
                "html.EscapeString" => Some(CWE_MASK_XSS),
                "url.QueryEscape" | "url.PathEscape" => Some(CWE_MASK_CRLF | CWE_MASK_XSS),
                "filepath.Base" | "path.Base" => Some(CWE_MASK_PATH),
                _ => None,
            },
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                if func_txt.contains("DOMPurify.sanitize")
                    || matches!(mname, "escapeHtml" | "sanitizeHtml" | "xss")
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
                // Only `Path::file_name` / `PathBuf::file_name` is a path sanitizer — never
                // web multipart `Field::file_name()` which returns an attacker-supplied filename!
                if mname == "file_name"
                    && (func_txt.contains("Path::")
                        || func_txt.contains("path.")
                        || func_txt.contains("PathBuf"))
                {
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
                matches!(mname, "FormValue" | "PostFormValue" | "Cookie")
                    || (func_txt.contains(".Query()") && mname == "Get")
                    || (func_txt.contains(".Header") && mname == "Get")
                    || (func_txt.contains("c.Query") || func_txt.contains("c.Param"))
            }
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                matches!(mname, "getHeader" | "header" | "param")
                    && (func_txt.starts_with("req.") || func_txt.starts_with("request."))
            }
            PolyLang::Rust => false,
            PolyLang::CSharp => func_txt.contains("Request.") && mname == "ReadFormAsync",
            PolyLang::C | PolyLang::Cpp => mname == "gets",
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
        raw_arg_node: Option<Node<'a>>,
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
                } else if func_txt == "template.HTML"
                    || (func_txt == "fmt.Fprintf"
                        && raw_arg_node
                            .and_then(|al| al.named_child(0))
                            .is_some_and(|w| {
                                let wt = self.text(w).trim();
                                matches!(wt, "w" | "rw" | "resp" | "res" | "writer")
                                    || wt.ends_with(".Writer")
                                    || wt.ends_with("ResponseWriter")
                            }))
                {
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
                // Only match child_process `exec`/`execSync` — never `RegExp.exec` (`/^\d+$/.exec(...)`)!
                let is_child_process_exec = matches!(
                    func_txt,
                    "exec"
                        | "execSync"
                        | "child_process.exec"
                        | "child_process.execSync"
                        | "cp.exec"
                        | "cp.execSync"
                        | "childProcess.exec"
                        | "childProcess.execSync"
                );
                if is_child_process_exec {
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
                if func_txt.ends_with("Command::new") || matches!(mname, "arg" | "args") {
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
                    env.vars
                        .insert(var.clone(), AbstractValue::Sanitized(CWE_MASK_PATH));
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
    // Method chain on a Rust Path variable: `p.canonicalize()`.
    if t.ends_with(".canonicalize()") {
        let head = t.split(['.', '(']).next()?.trim();
        if is_plain_ident(head) {
            return Some((head.to_owned(), true));
        }
    }
    None
}
