//! Unified, deterministic Stage-2 AST verifier for all Otto IDE brace languages:
//! Go, JavaScript, TypeScript/TSX (incl. React & Angular), Svelte, Rust, C#, C, C++, and Zig.
//!
//! Shares the core abstract-value lattice (`AbstractValue`, `Env`, `MethodAnalysis`)
//! with `eval.rs` and `python.rs`. Performs:
//! - Constant folding (`int`/`bool`/`str` arithmetic, comparisons, concatenation, template literals).
//! - Dead-branch pruning on constant `if`/`else` and ternary (`?:`) expressions (`pruned_ranges`).
//! - Validation-guard refinement (canonicalized/normalized `startsWith`/`HasPrefix`/`starts_with`).
//! - Per-language CWE-typed sanitizers (`html.EscapeString`, `DOMPurify.sanitize`,
//!   `HtmlEncoder.Encode`, `Path::file_name()`), rejecting same-file local definitions and
//!   requiring library imports for bare JS/TS sanitizer names.
//! - Per-language standard external sources and sinks (including Svelte `{@html ...}`, Angular
//!   `bypassSecurityTrust*`, Go `exec.Command`/`db.Query`/`os.Open`/`md5`/`sha1`, Rust
//!   `Command::new`/`std::fs`, C# `SqlCommand`/`Process.Start`/`File.*`, C/C++ `system`/`popen`/
//!   `gets`/`strcpy`/`sprintf`, and Zig `@setRuntimeSafety(false)`/`std.c.system`/`Md5`/`Sha1`).
//!
//! **Fail-safe invariant:** Unmodeled constructs or step-budget exhaustion collapse to
//! `AbstractValue::Unknown`, which **never** refutes a Stage-1 finding.

use std::collections::{HashMap, HashSet};

use tree_sitter::{Node, Parser, Tree};

use super::eval::{
    eval_binary, is_nontrivial_base_prefix, parse_java_int, parse_java_string, simple_type_name,
    AbstractValue, Env, MethodAnalysis, SinkObservation, CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI,
    CWE_MASK_CODE, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XSS, CWE_MASK_XXE,
};
use super::FileMethodAnalyses;

const MAX_UNKNOWN_BRANCH_DEPTH: u8 = 4;
const MAX_POLY_EVAL_DEPTH: u16 = 160;
const MAX_POLY_GUARD_DEPTH: u8 = 64;
const MAX_POLY_STEPS: u32 = 1_500;
/// Node cap for the linear standalone-detector fallback pass when abstract
/// interpretation exhausts `MAX_POLY_STEPS` or `MAX_POLY_EVAL_DEPTH`.
const MAX_STANDALONE_SCAN_NODES: usize = 60_000;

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
                    || (src_hints_svelte(src) && frameworks::svelte::might_contain_svelte_sink(src))
            }
            Self::Svelte => {
                src.contains("{@html")
                    || frameworks::svelte::might_contain_svelte_sink(src)
                    || frameworks::js_ts::might_contain_jsts_sink(src)
            }
            Self::Rust => frameworks::rust::might_contain_rust_sink(src),
            Self::CSharp => frameworks::csharp::might_contain_cs_sink(src),
            Self::C | Self::Cpp => {
                frameworks::c_cpp::might_contain_c_sink(src)
                    || (self == Self::Cpp
                        && src.contains("<<")
                        && (src.contains(".once")
                            || src.contains(".prepare")
                            || src.contains("soci")))
            }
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
    let file_ctx = collect_file_context(lang, source, tree.root_node());
    // Build a sorted list of 1-based line numbers containing any sink token in ONE linear pass
    // over the file (O(N)), preventing quadratic rescans on deeply nested arrow functions.
    let sink_lines: Option<Vec<u64>> = if prefilter_fns && only_lines.is_none() {
        Some(super::frameworks::poly_sink_lines(lang, source))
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
                let ev = PolyEvaluator::new(lang, source, 0, &file_ctx);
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
            let ev = PolyEvaluator::new(lang, source, 0, &file_ctx);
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
    let mut script_file_ctx = FileContext::default();
    let mut script_line_ranges: Vec<(u64, u64)> = Vec::new();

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
            let block_ctx = collect_file_context(PolyLang::Svelte, script_src, tree.root_node());
            script_file_ctx
                .defined_fns
                .extend(block_ctx.defined_fns.iter().cloned());
            script_file_ctx
                .imports
                .extend(block_ctx.imports.iter().cloned());
            script_file_ctx.has_svelte_imports = true;

            let mut ev = PolyEvaluator::new(PolyLang::Svelte, script_src, line_offset, &block_ctx);
            let mut env = Env::default();
            let _ = ev.exec_stmt(tree.root_node(), &mut env);

            // Seed `<script>` functions with immutable top-level `const` bindings (never mutable
            // `let`/`var`, except propagating `Tainted` for recall) so handlers inside `<script>`
            // see top-level sources/sanitized constants.
            let mut fn_seed_env = Env::default();
            for (k, v) in &env.vars {
                if const_names.contains(k) && v.is_provably_safe_for(CWE_MASK_XSS) {
                    if matches!(v, AbstractValue::Sanitized(_) | AbstractValue::SafeFor(_)) {
                        script_sanitized_vars.insert(k.clone());
                    } else {
                        script_clean_vars.insert(k.clone());
                    }
                    fn_seed_env.vars.insert(k.clone(), v.clone());
                } else if v.is_tainted_for(CWE_MASK_XSS) {
                    script_tainted_vars.insert(k.clone());
                    fn_seed_env.vars.insert(k.clone(), v.clone());
                }
            }

            // Walk functions declared inside `<script>` (event handlers, actions, helpers) so
            // sinks and refutations inside `<script>` functions are analyzed just like JS/TS.
            let mut fn_stack = vec![tree.root_node()];
            while let Some(node) = fn_stack.pop() {
                if is_function_node(node.kind()) {
                    let fn_start = node.start_position().row as u64 + 1 + line_offset;
                    let fn_end = node.end_position().row as u64 + 1 + line_offset;
                    let should_analyze = match only_lines {
                        Some(lines) => lines.iter().any(|&l| l >= fn_start && l <= fn_end),
                        None => true,
                    };
                    if should_analyze {
                        let fn_ev = PolyEvaluator::new(
                            PolyLang::Svelte,
                            script_src,
                            line_offset,
                            &block_ctx,
                        );
                        let fn_analysis = fn_ev.analyze_fn_with_env(node, fn_seed_env.clone());
                        results.push(((fn_start, fn_end), fn_analysis));
                    }
                }
                let mut fc = node.walk();
                for ch in node.named_children(&mut fc) {
                    fn_stack.push(ch);
                }
            }
            let start = line_offset + 1;
            let end = source[..body_end].bytes().filter(|&b| b == b'\n').count() as u64 + 1;
            script_line_ranges.push((start, end));
            results.push(((start, end), ev.analysis));
        }
        search_from = body_end + "</script>".len();
    }

    // Template scan for EVERY `{@html <expr>}` XSS sink and dangerous template attributes
    // (`srcdoc={...}`, `href={...}`, `formaction={...}`, `<svelte:element this={...}>`).
    let mut tmpl_analysis = MethodAnalysis::default();
    let total_lines = source.lines().count().max(1) as u64;
    for (idx, raw_line) in source.lines().enumerate() {
        let line_no = idx as u64 + 1;
        if script_line_ranges
            .iter()
            .any(|&(s, e)| line_no >= s && line_no <= e)
        {
            continue;
        }
        tmpl_analysis.reachable_lines.insert(line_no);
        let has_other_dynamic = svelte_line_has_other_dynamic_expr(raw_line);
        let mut cursor = 0usize;
        while let Some((pos, expr_start)) = find_svelte_html_directive(&raw_line[cursor..]) {
            let abs_expr_start = cursor + expr_start;
            let rest = &raw_line[abs_expr_start..];
            let Some(close_idx) = find_matching_svelte_brace(rest) else {
                break;
            };
            let expr = rest[..close_idx].trim();
            cursor = abs_expr_start + close_idx + 1;
            let _ = pos;

            let is_safe = svelte_html_expr_is_safe(
                expr,
                &script_sanitized_vars,
                &script_clean_vars,
                &script_file_ctx,
            );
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
            let entry = tmpl_analysis
                .line_sink_args
                .entry((line_no, CWE_MASK_XSS))
                .or_default();
            entry.push(val);
            // If another dynamic Svelte expression (`href={url}`, `on:click={...}`, etc.) sits on
            // the same line, never let a safe `{@html ...}` refute that other CWE-79 finding!
            if has_other_dynamic {
                entry.push(AbstractValue::Unknown);
            }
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
        scan_svelte_template_attr_sinks(
            raw_line,
            line_no,
            &script_tainted_vars,
            &script_sanitized_vars,
            &script_clean_vars,
            &script_file_ctx,
            only_lines.is_none(),
            &mut tmpl_analysis,
        );
    }
    results.push(((1, total_lines), tmpl_analysis));
    results
}

/// Finds the byte offset of the `}` closing a Svelte `{@html ...}` directive, skipping nested
/// `{ ... }` object literals, quoted strings, and template-string `${ ... }` interpolations.
fn find_matching_svelte_brace(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut tpl_expr_depths: Vec<usize> = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if q == b'`' && b == b'$' && bytes.get(i + 1) == Some(&b'{') {
                tpl_expr_depths.push(depth);
                depth += 1;
                quote = None;
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' | b'`' => quote = Some(b),
            b'{' => depth += 1,
            b'}' => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
                if tpl_expr_depths.last() == Some(&depth) {
                    tpl_expr_depths.pop();
                    quote = Some(b'`');
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Returns true when a Svelte template line contains any `{...}` expression outside `{@html ...}`
/// directives (e.g. `<a href={url}>{@html DOMPurify.sanitize(x)}</a>`), so per-line refutation
/// for a safe `{@html ...}` never drops a separate CWE-79 finding on that line.
fn svelte_line_has_other_dynamic_expr(raw_line: &str) -> bool {
    let mut cursor = 0usize;
    while cursor < raw_line.len() {
        if let Some(rel) = raw_line[cursor..].find("{@html ") {
            if raw_line[cursor..cursor + rel].contains('{') {
                return true;
            }
            let after = cursor + rel + "{@html ".len();
            let Some(close) = find_matching_svelte_brace(&raw_line[after..]) else {
                return true;
            };
            cursor = after + close + 1;
        } else {
            return raw_line[cursor..].contains('{');
        }
    }
    false
}

/// Parses a Svelte `{@html <expr>}` expression with tree-sitter TypeScript and returns true
/// ONLY when the root AST expression is:
/// - a single string literal (never `'<b>' + x + '</b>'`), OR
/// - a single call expression to a verified XSS sanitizer (e.g. `DOMPurify.sanitize(...)` or
///   an imported `sanitizeHtml`/`escapeHtml` NOT locally defined in `<script>`), OR
/// - a single identifier referring to an immutable `const` proven safe in `<script>`.
fn svelte_html_expr_is_safe(
    expr: &str,
    script_sanitized_vars: &HashSet<String>,
    script_clean_vars: &HashSet<String>,
    script_file_ctx: &FileContext,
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
            let mname = extract_method_name(fn_txt);
            let is_bare = !fn_txt.contains(['.', ':', '>']);
            if is_bare && script_file_ctx.defined_fns.contains(mname) {
                return false;
            }
            super::frameworks::svelte::svelte_sanitizer_mask(
                fn_txt,
                mname,
                &script_file_ctx.imports,
            )
            .or_else(|| {
                super::frameworks::js_ts::jsts_sanitizer_mask(
                    fn_txt,
                    mname,
                    &script_file_ctx.imports,
                )
            })
            .is_some_and(|mask| (mask & CWE_MASK_XSS) == CWE_MASK_XSS)
        }
        _ => false,
    }
}

/// Finds `{@html` followed by ASCII whitespace (space/tab) and returns `(start, expr_start)`.
fn find_svelte_html_directive(slice: &str) -> Option<(usize, usize)> {
    let mut offset = 0usize;
    while let Some(rel) = slice[offset..].find("{@html") {
        let start = offset + rel;
        let after = start + "{@html".len();
        if let Some(next_b) = slice.as_bytes().get(after) {
            if next_b.is_ascii_whitespace() {
                return Some((start, after + 1));
            }
        }
        offset = after;
    }
    None
}

/// Scans Svelte template attribute bindings (`attr={expr}`) via `match_svelte_template_attr_sink`.
/// Emits augmented CWE-79 findings ONLY when `expr` is provably tainted in `<script>` (never on
/// unknown props/identifiers), while recording safe values for refutation.
#[allow(clippy::too_many_arguments)]
fn scan_svelte_template_attr_sinks(
    raw_line: &str,
    line_no: u64,
    script_tainted_vars: &HashSet<String>,
    script_sanitized_vars: &HashSet<String>,
    script_clean_vars: &HashSet<String>,
    script_file_ctx: &FileContext,
    allow_augment: bool,
    tmpl_analysis: &mut MethodAnalysis,
) {
    let bytes = raw_line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel_eq) = raw_line[i..].find("={") else {
            break;
        };
        let eq_pos = i + rel_eq;
        let mut attr_start = eq_pos;
        while attr_start > 0 {
            let b = bytes[attr_start - 1];
            if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':') {
                attr_start -= 1;
            } else {
                break;
            }
        }
        let attr_name = &raw_line[attr_start..eq_pos];
        let expr_start = eq_pos + 2;
        let Some(close_idx) = find_matching_svelte_brace(&raw_line[expr_start..]) else {
            break;
        };
        let expr = raw_line[expr_start..expr_start + close_idx].trim();
        i = expr_start + close_idx + 1;

        if attr_name.is_empty() || expr.is_empty() {
            continue;
        }
        if let Some(hit) = super::frameworks::svelte::match_svelte_template_attr_sink(attr_name) {
            // Only treat `this={...}` as a dynamic element sink on `<svelte:element`.
            if attr_name.eq_ignore_ascii_case("this") && !raw_line.contains("<svelte:element") {
                continue;
            }
            let lower_attr = attr_name.to_ascii_lowercase();
            let is_html_fragment_attr =
                matches!(lower_attr.as_str(), "srcdoc" | "innerhtml" | "outerhtml");
            // HTML sanitizers (`DOMPurify.sanitize`, `escapeHtml`) only neutralize HTML-fragment
            // attributes (`srcdoc`/`innerHTML`/`outerHTML`) — NEVER URI (`href`/`action`/`src`)
            // or dynamic tag (`<svelte:element this={...}>`) attributes!
            let is_safe = if is_html_fragment_attr {
                svelte_html_expr_is_safe(
                    expr,
                    script_sanitized_vars,
                    script_clean_vars,
                    script_file_ctx,
                )
            } else {
                svelte_expr_is_literal_or_clean(expr, script_clean_vars)
            };
            let is_tainted = !is_safe
                && (script_tainted_vars.contains(expr)
                    || svelte_expr_references_tainted_var(expr, script_tainted_vars));
            let val = if is_safe {
                AbstractValue::Sanitized(hit.mask)
            } else if is_tainted {
                AbstractValue::Tainted
            } else {
                AbstractValue::Unknown
            };
            tmpl_analysis
                .line_sink_args
                .entry((line_no, hit.mask))
                .or_default()
                .push(val);
            if allow_augment && is_tainted {
                tmpl_analysis.detected_sinks.push(SinkObservation {
                    line: line_no,
                    cwe: hit.cwe,
                    rule_id: hit.rule_id,
                    message: hit.message,
                });
            }
        } else if attr_name.eq_ignore_ascii_case("source") && raw_line.contains("<SvelteMarkdown") {
            if let Some(hit) = super::frameworks::svelte::match_svelte_template_sink(raw_line) {
                let is_safe = svelte_html_expr_is_safe(
                    expr,
                    script_sanitized_vars,
                    script_clean_vars,
                    script_file_ctx,
                );
                let is_tainted = !is_safe
                    && (script_tainted_vars.contains(expr)
                        || svelte_expr_references_tainted_var(expr, script_tainted_vars));
                let val = if is_safe {
                    AbstractValue::Sanitized(hit.mask)
                } else if is_tainted {
                    AbstractValue::Tainted
                } else {
                    AbstractValue::Unknown
                };
                tmpl_analysis
                    .line_sink_args
                    .entry((line_no, hit.mask))
                    .or_default()
                    .push(val);
                if allow_augment && is_tainted {
                    tmpl_analysis.detected_sinks.push(SinkObservation {
                        line: line_no,
                        cwe: hit.cwe,
                        rule_id: hit.rule_id,
                        message: hit.message,
                    });
                }
            }
        }
    }
}

/// Returns true when a Svelte template expression references any tainted script identifier
/// (e.g. `DOMPurify.sanitize(u)` on a URI attribute `href={...}`), ignoring quoted string
/// literals and member property names after `.`.
fn svelte_expr_references_tainted_var(expr: &str, script_tainted_vars: &HashSet<String>) -> bool {
    if script_tainted_vars.is_empty() {
        return false;
    }
    let bytes = expr.as_bytes();
    let mut i = 0usize;
    let mut in_quote: Option<u8> = None;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        if matches!(b, b'"' | b'\'' | b'`') {
            in_quote = Some(b);
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'$'))
            {
                i += 1;
            }
            let preceded_by_dot = start > 0 && bytes[start - 1] == b'.';
            if !preceded_by_dot && script_tainted_vars.contains(&expr[start..i]) {
                return true;
            }
            continue;
        }
        i += 1;
    }
    false
}

/// Returns true ONLY when a Svelte template expression is a single string literal or an
/// immutable `const` proven constant-clean in `<script>` (never an HTML sanitizer for URI/tag attrs).
fn svelte_expr_is_literal_or_clean(expr: &str, script_clean_vars: &HashSet<String>) -> bool {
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
            script_clean_vars.contains(node.utf8_text(trimmed.as_bytes()).unwrap_or(""))
        }
        _ => false,
    }
}

fn src_hints_svelte(src: &str) -> bool {
    src.contains("@sveltejs/")
        || src.contains("$app/")
        || src.contains("$env/")
        || src.contains("from 'svelte")
        || src.contains("from \"svelte")
        || src.contains("sveltekit-")
}

fn has_svelte_imports(imports: &HashSet<String>) -> bool {
    imports.iter().any(|spec| {
        spec == "svelte"
            || spec.starts_with("svelte/")
            || spec.starts_with("@sveltejs/")
            || spec.starts_with("$app/")
            || spec.starts_with("$env/")
            || spec.starts_with("sveltekit-")
            || spec.starts_with("svelte-")
            || spec.ends_with("-sveltekit")
            || spec.ends_with("/sveltekit")
            || spec.ends_with("/svelte")
            || matches!(
                spec.as_str(),
                "@roxi/routify" | "tinro" | "formsnap" | "felte"
            )
    })
}

/// Per-file metadata collected in a single linear AST pass before analyzing any function.
#[derive(Default)]
struct FileContext {
    /// Function / method names defined anywhere in this file (never credited as sanitizers).
    defined_fns: HashSet<String>,
    /// Imported / required JS/TS module specifiers (lowercased).
    imports: HashSet<String>,
    /// Cached once per file: true iff JS/TS imports reference Svelte / SvelteKit packages.
    has_svelte_imports: bool,
    /// Cached once per Go file: true iff the file imports `"text/template"`.
    go_imports_text_template: bool,
}

fn collect_file_context(lang: PolyLang, source: &str, root: Node<'_>) -> FileContext {
    let mut ctx = FileContext {
        go_imports_text_template: lang == PolyLang::Go
            && super::frameworks::go::go_imports_text_template(source),
        ..FileContext::default()
    };
    let is_jsts = matches!(
        lang,
        PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
    );
    let bytes = source.as_bytes();
    let mut stack = vec![root];
    let mut visited = 0usize;
    while let Some(node) = stack.pop() {
        visited += 1;
        if visited > 16_384 {
            break;
        }
        match node.kind() {
            "function_declaration"
            | "method_declaration"
            | "function_item"
            | "method_definition"
            | "local_function_statement"
            | "generator_function_declaration" => {
                if let Some(name) = node
                    .child_by_field_name("name")
                    .and_then(|n| n.utf8_text(bytes).ok())
                    .map(str::trim)
                {
                    if is_plain_ident(name) {
                        ctx.defined_fns.insert(name.to_owned());
                    }
                }
            }
            "function_definition" => {
                if let Some(decl) = node.child_by_field_name("declarator") {
                    if let Some(name) = extract_c_declarator_ident(decl, bytes) {
                        ctx.defined_fns.insert(name);
                    }
                }
            }
            "variable_declarator" if is_jsts => {
                if let (Some(name_n), Some(val_n)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("value"),
                ) {
                    if name_n.kind() == "identifier"
                        && matches!(
                            val_n.kind(),
                            "arrow_function" | "function_expression" | "generator_function"
                        )
                    {
                        if let Ok(name) = name_n.utf8_text(bytes) {
                            ctx.defined_fns.insert(name.trim().to_owned());
                        }
                    }
                }
            }
            "import_statement" if is_jsts => {
                if let Some(src_n) = node.child_by_field_name("source") {
                    if let Ok(raw) = src_n.utf8_text(bytes) {
                        if let Some(spec) = parse_poly_string(raw) {
                            ctx.imports.insert(spec.to_ascii_lowercase());
                        }
                    }
                }
            }
            "call_expression" if is_jsts => {
                let fn_txt = node
                    .child_by_field_name("function")
                    .and_then(|n| n.utf8_text(bytes).ok())
                    .unwrap_or("")
                    .trim();
                if matches!(fn_txt, "require" | "import") {
                    if let Some(arg0) = node
                        .child_by_field_name("arguments")
                        .and_then(|al| al.named_child(0))
                    {
                        if let Ok(raw) = arg0.utf8_text(bytes) {
                            if let Some(spec) = parse_poly_string(raw) {
                                ctx.imports.insert(spec.to_ascii_lowercase());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            stack.push(ch);
        }
    }
    ctx.has_svelte_imports = lang == PolyLang::Svelte || has_svelte_imports(&ctx.imports);
    ctx
}

fn extract_c_declarator_ident(mut node: Node<'_>, bytes: &[u8]) -> Option<String> {
    for _ in 0..16 {
        match node.kind() {
            "identifier" | "field_identifier" => {
                let s = node.utf8_text(bytes).ok()?.trim();
                return is_plain_ident(s).then(|| s.to_owned());
            }
            "qualified_identifier" => {
                let s = node.utf8_text(bytes).ok()?.trim();
                let leaf = s.rsplit("::").next().unwrap_or(s).trim();
                return is_plain_ident(leaf).then(|| leaf.to_owned());
            }
            _ => {
                node = node
                    .child_by_field_name("declarator")
                    .or_else(|| node.named_child(0))?;
            }
        }
    }
    None
}

fn is_closure_or_fn_literal(kind: &str) -> bool {
    is_function_node(kind)
        || matches!(
            kind,
            "func_literal"
                | "closure_expression"
                | "lambda_expression"
                | "anonymous_method_expression"
                | "local_function_statement"
                | "generator_function"
                | "generator_function_declaration"
        )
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
    file_ctx: &'a FileContext,
    branch_depth: u8,
    eval_depth: u16,
    in_loop_depth: u8,
    steps: u32,
    budget_exhausted: bool,
    analysis: MethodAnalysis,
    /// Tracks C# local `XmlDocument` variables configured with an active `XmlResolver` (XXE).
    unsafe_xml_docs: HashSet<String>,
    /// Tracks local/field/parameter simple type names (e.g. C# `BinaryFormatter`, `RestClient`).
    var_types: HashMap<String, String>,
    /// Tracks unconditional non-root Rust base path variables (e.g. `PathBuf::from("/var/data").canonicalize().unwrap()`).
    safe_path_bases: HashSet<String>,
    /// Tracks unconditional fixed-host URL variables (augmentation-only SSRF exemption; never refutes Stage-1).
    fixed_host_url_vars: HashSet<String>,
    /// Enclosing function source text (used for guard/verification context checks).
    fn_text: &'a str,
    /// Enclosing function name (used to detect recursive JS/TS deep-merge helpers).
    fn_name: &'a str,
    /// Maps `parsed` -> `rawUrl` for `const parsed = new URL(rawUrl)` so host allowlist checks
    /// on `parsed.hostname` also validate `rawUrl`.
    url_source_of: HashMap<String, String>,
    /// Rust variables initialized from `Command::new("sh"|"bash"|"cmd"|...)`.
    rust_shell_cmds: HashSet<String>,
    /// Rust shell command variables that have received `-c` / `/C`.
    rust_shell_c_cmds: HashSet<String>,
    /// Rust variables holding a dynamic non-literal, non-CMDI-sanitized `format!(...)` string.
    rust_dynamic_format_vars: HashSet<String>,
    /// Rust `format!("SELECT/DELETE/UPDATE/INSERT ...", ...)` SQLi sinks deferred until function
    /// exit so they do not duplicate a downstream DB-API CWE-89 sink in the same function.
    pending_rust_sql_format_sinks: Vec<SinkObservation>,
}

impl<'a> PolyEvaluator<'a> {
    fn new(lang: PolyLang, source: &'a str, line_offset: u64, file_ctx: &'a FileContext) -> Self {
        Self {
            lang,
            source,
            line_offset,
            file_ctx,
            branch_depth: 0,
            eval_depth: 0,
            in_loop_depth: 0,
            steps: 0,
            budget_exhausted: false,
            analysis: MethodAnalysis::default(),
            unsafe_xml_docs: HashSet::new(),
            var_types: HashMap::new(),
            safe_path_bases: HashSet::new(),
            fixed_host_url_vars: HashSet::new(),
            fn_text: "",
            fn_name: "",
            url_source_of: HashMap::new(),
            rust_shell_cmds: HashSet::new(),
            rust_shell_c_cmds: HashSet::new(),
            rust_dynamic_format_vars: HashSet::new(),
            pending_rust_sql_format_sinks: Vec::new(),
        }
    }

    fn analyze_fn(self, fn_node: Node<'a>) -> MethodAnalysis {
        self.analyze_fn_with_env(fn_node, Env::default())
    }

    fn analyze_fn_with_env(mut self, fn_node: Node<'a>, mut env: Env) -> MethodAnalysis {
        self.fn_text = self.text(fn_node);
        self.fn_name = fn_node
            .child_by_field_name("name")
            .map(|n| self.text(n))
            .unwrap_or("");
        self.seed_params(fn_node, &mut env);
        if let Some(body) = fn_node.child_by_field_name("body") {
            let _ = self.exec_stmt(body, &mut env);
            if self.budget_exhausted {
                self.scan_standalone_sinks_fallback(body, true);
            }
        }
        self.flush_pending_rust_sql_sinks();
        self.analysis
    }

    fn analyze_block(mut self, node: Node<'a>) -> MethodAnalysis {
        self.fn_text = self.text(node);
        let mut env = Env::default();
        let _ = self.exec_stmt(node, &mut env);
        if self.budget_exhausted {
            self.scan_standalone_sinks_fallback(node, false);
        }
        self.flush_pending_rust_sql_sinks();
        self.analysis
    }

    fn flush_pending_rust_sql_sinks(&mut self) {
        if self.pending_rust_sql_format_sinks.is_empty() {
            return;
        }
        let has_existing_sqli = self
            .analysis
            .detected_sinks
            .iter()
            .any(|s| s.cwe == "CWE-89");
        if !has_existing_sqli {
            self.analysis
                .detected_sinks
                .append(&mut self.pending_rust_sql_format_sinks);
        } else {
            self.pending_rust_sql_format_sinks.clear();
        }
    }

    /// Evaluates a pure syntactic literal without mutating state or consuming
    /// abstract-interpretation step budget (used by the standalone fallback pass).
    fn eval_literal_only(&self, node: Node<'a>, depth: u8) -> AbstractValue {
        if depth > 4 {
            return AbstractValue::Unknown;
        }
        match node.kind() {
            "parenthesized_expression" => node
                .named_child(0)
                .map(|c| self.eval_literal_only(c, depth + 1))
                .unwrap_or(AbstractValue::Unknown),
            "number" | "int_literal" | "integer_literal" | "number_literal" => {
                parse_java_int(self.text(node))
                    .map(AbstractValue::ConstInt)
                    .unwrap_or(AbstractValue::Clean)
            }
            "float_literal" | "null" | "nil" | "undefined" | "null_literal" => AbstractValue::Clean,
            "true" | "boolean_literal" => AbstractValue::ConstBool(self.text(node) == "true"),
            "false" => AbstractValue::ConstBool(false),
            "string"
            | "string_literal"
            | "interpreted_string_literal"
            | "raw_string_literal"
            | "verbatim_string_literal" => parse_poly_string(self.text(node))
                .map(AbstractValue::ConstStr)
                .unwrap_or(AbstractValue::Clean),
            "identifier" => match self.text(node) {
                "true" => AbstractValue::ConstBool(true),
                "false" => AbstractValue::ConstBool(false),
                _ => AbstractValue::Unknown,
            },
            _ => AbstractValue::Unknown,
        }
    }

    fn literal_arg_list(&self, arg_list: Option<Node<'a>>) -> Vec<AbstractValue> {
        let Some(al) = arg_list else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut c = al.walk();
        for ch in al.named_children(&mut c) {
            if matches!(ch.kind(), "argument" | "spread_element") {
                let inner = ch
                    .child_by_field_name("expression")
                    .or_else(|| ch.named_child(0))
                    .unwrap_or(ch);
                out.push(self.eval_literal_only(inner, 0));
            } else {
                out.push(self.eval_literal_only(ch, 0));
            }
        }
        out
    }

    /// Linear, O(N) fallback scan over `root` executed ONLY when abstract interpretation
    /// hits `MAX_POLY_STEPS` or `MAX_POLY_EVAL_DEPTH`.
    ///
    /// Guarantees that standalone, taint-independent AST security detectors (ReDoS,
    /// JWT `alg: 'none'`, hardcoded JWT secret, unverified `jwt.decode`, Rust
    /// `danger_accept_invalid_certs`, weak hashes, direct `__proto__` pollution, etc.)
    /// are NEVER suppressed in giant functions.
    fn scan_standalone_sinks_fallback(&mut self, root: Node<'a>, skip_nested_fns: bool) {
        use super::frameworks::{self, SinkArgScope};

        let mut seen: HashSet<(u64, &'static str)> = self
            .analysis
            .detected_sinks
            .iter()
            .map(|s| (s.line, s.rule_id))
            .collect();
        let mut emit = |sinks: &mut Vec<SinkObservation>, obs: SinkObservation| {
            if seen.insert((obs.line, obs.rule_id)) {
                sinks.push(obs);
            }
        };

        let mut new_sinks: Vec<SinkObservation> = Vec::new();
        let mut stack: Vec<Node<'a>> = vec![root];
        let mut visited = 0usize;

        while let Some(node) = stack.pop() {
            visited += 1;
            if visited > MAX_STANDALONE_SCAN_NODES {
                break;
            }
            if skip_nested_fns && node.id() != root.id() && is_function_node(node.kind()) {
                continue;
            }

            let line = self.line_of(node);
            match node.kind() {
                "regex"
                    if matches!(
                        self.lang,
                        PolyLang::JavaScript
                            | PolyLang::TypeScript
                            | PolyLang::Tsx
                            | PolyLang::Svelte
                    ) =>
                {
                    let raw = self.text(node);
                    let pat = node
                        .child_by_field_name("pattern")
                        .map(|n| self.text(n))
                        .unwrap_or_else(|| {
                            raw.strip_prefix('/')
                                .and_then(|rest| rest.rsplit_once('/').map(|(p, _)| p))
                                .unwrap_or(raw)
                        });
                    if frameworks::js_ts::has_nested_quantifier_redos(pat) {
                        emit(
                            &mut new_sinks,
                            SinkObservation {
                                line,
                                cwe: "CWE-1333",
                                rule_id: "otto.verifier.js.redos",
                                message: "Regular expression literal contains nested quantifiers vulnerable to ReDoS.",
                            },
                        );
                    }
                }
                "assignment_expression"
                    if matches!(
                        self.lang,
                        PolyLang::JavaScript
                            | PolyLang::TypeScript
                            | PolyLang::Tsx
                            | PolyLang::Svelte
                    ) =>
                {
                    let lhs = node
                        .child_by_field_name("left")
                        .map(|n| self.text(n))
                        .unwrap_or("");
                    let rhs = node
                        .child_by_field_name("right")
                        .map(|n| self.text(n))
                        .unwrap_or("");
                    if let Some(hit) = frameworks::js_ts::match_jsts_assignment_sink(lhs, rhs) {
                        if hit.cwe == "CWE-1321" {
                            emit(
                                &mut new_sinks,
                                SinkObservation {
                                    line,
                                    cwe: hit.cwe,
                                    rule_id: hit.rule_id,
                                    message: hit.message,
                                },
                            );
                        }
                    }
                }
                "new_expression" | "object_creation_expression" => {
                    let ty = node
                        .child_by_field_name("type")
                        .or_else(|| node.child_by_field_name("constructor"))
                        .map(|n| self.text(n))
                        .unwrap_or("");
                    let arg_node = node.child_by_field_name("arguments");
                    let args = self.literal_arg_list(arg_node);
                    let raw_args = self.raw_arg_texts(arg_node);
                    let hit = match self.lang {
                        PolyLang::JavaScript
                        | PolyLang::TypeScript
                        | PolyLang::Tsx
                        | PolyLang::Svelte => {
                            let short_ty = ty.rsplit('.').next().unwrap_or(ty).trim();
                            frameworks::js_ts::match_jsts_sink(ty, short_ty, &args, self.text(node))
                        }
                        PolyLang::CSharp => {
                            let short_ty = ty.rsplit('.').next().unwrap_or(ty).trim();
                            frameworks::csharp::match_cs_sink(
                                ty,
                                short_ty,
                                Some(short_ty),
                                &args,
                                &raw_args,
                            )
                        }
                        PolyLang::C | PolyLang::Cpp => {
                            let short_ty = ty.rsplit(['.', ':']).next().unwrap_or(ty).trim();
                            frameworks::c_cpp::match_c_sink(ty, short_ty, &args, &raw_args)
                        }
                        _ => None,
                    };
                    if let Some(hit) = hit {
                        if hit.scope == SinkArgScope::Unconditional {
                            emit(
                                &mut new_sinks,
                                SinkObservation {
                                    line,
                                    cwe: hit.cwe,
                                    rule_id: hit.rule_id,
                                    message: hit.message,
                                },
                            );
                        }
                    }
                }
                "call_expression" | "invocation_expression" | "macro_invocation" => {
                    let func_node = node
                        .child_by_field_name("function")
                        .or_else(|| node.child_by_field_name("macro"))
                        .or_else(|| node.named_child(0));
                    let func_txt = func_node.map(|n| self.text(n)).unwrap_or("");
                    let mname = extract_method_name(func_txt);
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
                    let args = self.literal_arg_list(raw_arg_node);
                    let raw_args = self.raw_arg_texts(raw_arg_node);
                    let raw_call_txt = self.text(node);
                    let is_macro = node.kind() == "macro_invocation";

                    // JS/TS unverified `jwt.decode(...)` without `jwt.verify(...)` in enclosing function.
                    if matches!(
                        self.lang,
                        PolyLang::JavaScript
                            | PolyLang::TypeScript
                            | PolyLang::Tsx
                            | PolyLang::Svelte
                    ) && mname == "decode"
                        && (func_txt == "jwt.decode"
                            || func_txt == "jsonwebtoken.decode"
                            || func_txt.ends_with(".jwt.decode"))
                        && !self.fn_text.contains(".verify(")
                        && !self.fn_text.contains("jwtVerify(")
                    {
                        emit(
                            &mut new_sinks,
                            SinkObservation {
                                line,
                                cwe: "CWE-347",
                                rule_id: "otto.verifier.js.jwt-unverified-decode",
                                message: "JWT decoded with jwt.decode() without cryptographic signature verification; use jwt.verify().",
                            },
                        );
                    } else {
                        let hit = match self.lang {
                            PolyLang::Go => {
                                frameworks::go::match_go_sink(func_txt, mname, &raw_args)
                            }
                            PolyLang::JavaScript
                            | PolyLang::TypeScript
                            | PolyLang::Tsx
                            | PolyLang::Svelte => {
                                if self.uses_svelte_catalog() {
                                    if frameworks::svelte::is_svelte_safe_call(func_txt, mname) {
                                        None
                                    } else {
                                        frameworks::svelte::match_svelte_sink(
                                            func_txt,
                                            mname,
                                            &args,
                                            raw_call_txt,
                                        )
                                        .or_else(|| {
                                            frameworks::js_ts::match_jsts_sink(
                                                func_txt,
                                                mname,
                                                &args,
                                                raw_call_txt,
                                            )
                                        })
                                    }
                                } else {
                                    frameworks::js_ts::match_jsts_sink(
                                        func_txt,
                                        mname,
                                        &args,
                                        raw_call_txt,
                                    )
                                }
                            }
                            PolyLang::Rust => frameworks::rust::match_rust_sink(
                                func_txt, mname, &raw_args, is_macro,
                            ),
                            PolyLang::CSharp => {
                                let recv_ident = func_txt.split('.').next().unwrap_or("").trim();
                                let recv_type = self.var_types.get(recv_ident).map(String::as_str);
                                frameworks::csharp::match_cs_sink(
                                    func_txt, mname, recv_type, &args, &raw_args,
                                )
                            }
                            PolyLang::C | PolyLang::Cpp => {
                                frameworks::c_cpp::match_c_sink(func_txt, mname, &args, &raw_args)
                            }
                            PolyLang::Zig => None,
                        };
                        if let Some(hit) = hit {
                            if self.lang == PolyLang::Rust
                                && hit.rule_id == "otto.verifier.rust.unsafe-transmute"
                            {
                                let has_size_guard = self.fn_text.contains("size_of")
                                    || self.fn_text.contains("align_of");
                                let arg_is_literal =
                                    args.first().is_some_and(AbstractValue::is_always_safe);
                                if !has_size_guard && !arg_is_literal {
                                    emit(
                                        &mut new_sinks,
                                        SinkObservation {
                                            line,
                                            cwe: hit.cwe,
                                            rule_id: hit.rule_id,
                                            message: hit.message,
                                        },
                                    );
                                }
                            } else if self.lang == PolyLang::Rust
                                && hit.cwe == "CWE-295"
                                && matches!(
                                    mname,
                                    "danger_accept_invalid_certs"
                                        | "danger_accept_invalid_hostnames"
                                )
                                && matches!(args.first(), Some(AbstractValue::ConstBool(false)))
                            {
                                // Safe `danger_accept_invalid_certs(false)`.
                            } else if hit.scope == SinkArgScope::Unconditional {
                                emit(
                                    &mut new_sinks,
                                    SinkObservation {
                                        line,
                                        cwe: hit.cwe,
                                        rule_id: hit.rule_id,
                                        message: hit.message,
                                    },
                                );
                            }
                        }
                    }
                }
                _ => {}
            }

            let mut c = node.walk();
            for ch in node.named_children(&mut c) {
                stack.push(ch);
            }
        }

        self.analysis.detected_sinks.extend(new_sinks);
    }

    fn uses_svelte_catalog(&self) -> bool {
        self.lang == PolyLang::Svelte
            || (matches!(
                self.lang,
                PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx
            ) && self.file_ctx.has_svelte_imports)
    }

    /// Collects bound variable identifiers from Rust extractor patterns (`Query(q)`, `Path((a, b))`,
    /// `Json(User { name, .. })`, `mut q`), skipping outer tuple-struct/struct type names.
    fn collect_rust_pattern_bindings(&self, node: Node<'a>, out: &mut Vec<String>) {
        let mut stack = vec![node];
        let mut visited = 0usize;
        while let Some(cur) = stack.pop() {
            visited += 1;
            if visited > 256 {
                break;
            }
            match cur.kind() {
                "identifier" | "shorthand_field_identifier" => {
                    let s = self.text(cur).trim();
                    if is_plain_ident(s) && s != "_" {
                        out.push(s.to_owned());
                    }
                }
                "tuple_struct_pattern" => {
                    let ty_id = cur.child_by_field_name("type").map(|n| n.id());
                    let mut c = cur.walk();
                    for ch in cur.named_children(&mut c) {
                        if Some(ch.id()) != ty_id {
                            stack.push(ch);
                        }
                    }
                }
                "struct_pattern" => {
                    let ty_id = cur.child_by_field_name("type").map(|n| n.id());
                    let mut c = cur.walk();
                    for ch in cur.named_children(&mut c) {
                        if Some(ch.id()) != ty_id {
                            stack.push(ch);
                        }
                    }
                }
                "field_pattern" => {
                    if let Some(p) = cur.child_by_field_name("pattern") {
                        stack.push(p);
                    } else if let Some(n) = cur.child_by_field_name("name") {
                        if n.kind() == "shorthand_field_identifier" {
                            stack.push(n);
                        }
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

    /// Returns true when a C# `object_creation_expression` constructs an `XmlDocument` with a
    /// non-null `XmlResolver` initializer (e.g. `new XmlDocument { XmlResolver = new XmlUrlResolver() }`).
    fn is_unsafe_cs_xml_doc_ctor(&self, node: Node<'a>) -> bool {
        if node.kind() != "object_creation_expression" {
            return false;
        }
        let ty = node
            .child_by_field_name("type")
            .map(|n| self.text(n))
            .unwrap_or("");
        if !ty
            .rsplit('.')
            .next()
            .is_some_and(|s| s.trim() == "XmlDocument")
        {
            return false;
        }
        let mut c = node.walk();
        let init_node = node.child_by_field_name("initializer").or_else(|| {
            node.named_children(&mut c)
                .find(|ch| ch.kind() == "initializer_expression")
        });
        let Some(init) = init_node else {
            return false;
        };
        let mut ic = init.walk();
        for ch in init.named_children(&mut ic) {
            if ch.kind() == "assignment_expression" {
                let lhs = ch
                    .child_by_field_name("left")
                    .map(|n| self.text(n).trim())
                    .unwrap_or("");
                let rhs = ch
                    .child_by_field_name("right")
                    .map(|n| self.text(n).trim())
                    .unwrap_or("");
                if lhs == "XmlResolver" && !rhs.is_empty() && rhs != "null" {
                    return true;
                }
            }
        }
        false
    }

    /// Propagates taint from source/format arguments into the destination buffer identifier `dst`
    /// (arg 0) for C/C++ buffer formatters and string copiers (`snprintf`, `sprintf`, `strcpy`,
    /// `strncpy`, `strcat`, `strncat`, `memcpy`, `memmove`).
    fn propagate_c_out_buffer_taint(
        &mut self,
        func_txt: &str,
        mname: &str,
        raw_arg_node: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &mut Env,
    ) {
        let bare = func_txt
            .trim()
            .strip_prefix("std::")
            .unwrap_or(func_txt.trim());
        let (src_start, appends) = match (bare, mname) {
            ("snprintf" | "vsnprintf" | "_snprintf", _) => (2usize, false),
            (
                "sprintf" | "vsprintf" | "strcpy" | "strncpy" | "strlcpy" | "memcpy" | "memmove",
                _,
            ) => (1usize, false),
            ("strcat" | "strncat" | "strlcat", _) => (1usize, true),
            _ => return,
        };
        let Some(al) = raw_arg_node else {
            return;
        };
        let Some(dst_node) = al.named_child(0) else {
            return;
        };
        if dst_node.kind() != "identifier" {
            return;
        }
        let dst_name = self.text(dst_node);
        let src_tainted = args
            .get(src_start..)
            .is_some_and(|slice| slice.iter().any(AbstractValue::is_any_tainted));
        let next = if src_tainted {
            AbstractValue::Tainted
        } else if appends {
            env.get_var(dst_name).join(&AbstractValue::Unknown)
        } else {
            AbstractValue::Unknown
        };
        env.vars.insert(dst_name.to_owned(), next);
        env.normalized_vars.remove(dst_name);
        self.safe_path_bases.remove(dst_name);
        if !appends {
            self.fixed_host_url_vars.remove(dst_name);
        }
    }

    fn seed_cs_enclosing_fields(&mut self, fn_node: Node<'a>) {
        if self.lang != PolyLang::CSharp {
            return;
        }
        let Some(decl_list) = fn_node.parent() else {
            return;
        };
        if decl_list.kind() != "declaration_list" {
            return;
        }
        let mut cursor = decl_list.walk();
        for ch in decl_list.named_children(&mut cursor) {
            if ch.kind() != "field_declaration" {
                continue;
            }
            let mut fc = ch.walk();
            for sub in ch.named_children(&mut fc) {
                if sub.kind() != "variable_declaration" {
                    continue;
                }
                let raw_ty = sub
                    .child_by_field_name("type")
                    .map(|n| self.text(n))
                    .unwrap_or("");
                let short_ty = simple_type_name(raw_ty);
                if short_ty.is_empty() || short_ty == "var" {
                    continue;
                }
                let mut vc = sub.walk();
                for decl in sub.named_children(&mut vc) {
                    if decl.kind() == "variable_declarator" {
                        if let Some(name_n) = decl
                            .child_by_field_name("name")
                            .or_else(|| decl.named_child(0))
                        {
                            let name = self.text(name_n).trim();
                            if is_plain_ident(name) {
                                self.var_types.insert(name.to_owned(), short_ty.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    fn seed_params(&mut self, fn_node: Node<'a>, env: &mut Env) {
        self.seed_cs_enclosing_fields(fn_node);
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
                        if self.uses_svelte_catalog() {
                            for binding in
                                super::frameworks::svelte::svelte_source_destructured_bindings(txt)
                            {
                                env.vars.insert(binding, AbstractValue::Tainted);
                            }
                        }
                    }
                    let pat_node = cur
                        .child_by_field_name("name")
                        .or_else(|| cur.child_by_field_name("pattern"))
                        .or_else(|| cur.named_child(0));
                    let name = pat_node.map(|n| self.text(n)).unwrap_or("");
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
                            (self.uses_svelte_catalog()
                                && super::frameworks::svelte::is_svelte_source_param(txt))
                                || super::frameworks::js_ts::is_jsts_source_param(txt)
                        }
                        _ => false,
                    };
                    let val = if is_framework_source {
                        AbstractValue::Tainted
                    } else {
                        AbstractValue::Unknown
                    };
                    if !name.is_empty()
                        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        env.vars.insert(name.to_owned(), val);
                        if self.lang == PolyLang::CSharp {
                            if let Some(ty_n) = cur.child_by_field_name("type") {
                                let short_ty = simple_type_name(self.text(ty_n));
                                if !short_ty.is_empty() && short_ty != "var" {
                                    self.var_types.insert(name.to_owned(), short_ty);
                                }
                            }
                        }
                    } else if self.lang == PolyLang::Rust {
                        if let Some(pn) = pat_node {
                            let mut rust_bindings = Vec::new();
                            self.collect_rust_pattern_bindings(pn, &mut rust_bindings);
                            for b in rust_bindings {
                                env.vars.insert(b, val.clone());
                            }
                        }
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
            self.budget_exhausted = true;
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
            self.budget_exhausted = true;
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
                self.exec_block_stmt(node, env)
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
                    if is_closure_or_fn_literal(ch.kind()) {
                        self.analysis.incomplete = true;
                        self.havoc_poly_assigned_vars(ch, env);
                    } else {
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
            "using_statement" => {
                self.mark_line(node);
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    match ch.kind() {
                        "variable_declaration" | "local_declaration_statement" => {
                            self.exec_var_decl(ch, env);
                        }
                        "block" | "statement_block" => {
                            return self.exec_stmt(ch, env);
                        }
                        _ => {
                            let _ = self.eval_expr(ch, env);
                        }
                    }
                }
                FlowAction::Continue
            }
            "expression_statement" | "assignment_statement" => {
                self.mark_line(node);
                if node.kind() == "assignment_statement" {
                    self.exec_go_assignment(node, env);
                } else if let Some(expr) = node.named_child(0) {
                    if expr.kind() == "return_expression" {
                        let mut rc = expr.walk();
                        for ch in expr.named_children(&mut rc) {
                            let _ = self.eval_expr(ch, env);
                        }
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
            "call_expression"
            | "macro_invocation"
            | "try_expression"
            | "await_expression"
            | "field_expression"
            | "binary_expression"
            | "unary_expression"
            | "reference_expression"
            | "parenthesized_expression"
            | "identifier"
            | "string_literal"
            | "raw_string_literal"
            | "integer_literal"
            | "float_literal"
            | "boolean_literal"
            | "struct_expression"
            | "tuple_expression"
            | "array_expression"
            | "type_cast_expression"
                if self.lang == PolyLang::Rust =>
            {
                // Rust implicit tail-return expression at the end of a block (no trailing `;`).
                self.mark_line(node);
                let _ = self.eval_expr(node, env);
                FlowAction::Continue
            }
            _ => {
                // Opt-in soundness: any unmodeled statement (`switch`, `match`, `defer`, `go`,
                // etc.) disables refutation for this function. Evaluate children on cloned envs
                // (never strong-updating across arms!) and havoc all assigned vars.
                self.analysis.incomplete = true;
                self.mark_line(node);
                let base = env.clone();
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if !is_closure_or_fn_literal(ch.kind()) {
                        let mut child_env = base.clone();
                        let _ = self.eval_expr(ch, &mut child_env);
                    }
                }
                self.havoc_poly_assigned_vars(node, env);
                FlowAction::Continue
            }
        }
    }

    /// Executes a block / statement list while preserving lexical block scoping (so Go bare
    /// `{ cmd := "ls"; _ = cmd }` and JS/Rust/C/C++/C# inner `let`/`const`/local declarations
    /// never overwrite outer variables) and marking nested local functions incomplete.
    fn exec_block_stmt(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        let is_nested_block = match node.kind() {
            "block" | "statement_block" | "compound_statement" => node
                .parent()
                .is_some_and(|p| !is_closure_or_fn_literal(p.kind())),
            // In tree-sitter-go, `block` wraps its statements in a `statement_list` child.
            "statement_list" => node.parent().is_some_and(|p| {
                p.kind() == "block"
                    && p.parent()
                        .is_some_and(|gp| !is_closure_or_fn_literal(gp.kind()))
            }),
            _ => false,
        };
        let saved_outer = is_nested_block.then(|| (env.vars.clone(), env.normalized_vars.clone()));
        let mut block_declared: HashSet<String> = HashSet::new();

        let mut act = FlowAction::Continue;
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            if is_closure_or_fn_literal(ch.kind()) {
                // Nested hoisted `function pick() { cmd = req.query.c; }` or local function may
                // mutate outer variables when invoked: havoc assigned vars and mark incomplete.
                self.analysis.incomplete = true;
                self.havoc_poly_assigned_vars(ch, env);
                continue;
            }
            if is_nested_block
                && matches!(
                    ch.kind(),
                    "short_var_declaration"
                        | "var_declaration"
                        | "lexical_declaration"
                        | "let_declaration"
                        | "local_declaration_statement"
                        | "declaration"
                )
            {
                self.collect_declared_names(ch, &mut block_declared);
            }
            act = self.exec_stmt(ch, env);
            if act != FlowAction::Continue {
                break;
            }
        }

        if let Some((outer_vars, outer_norm)) = saved_outer {
            for name in block_declared {
                if let Some(old_val) = outer_vars.get(&name) {
                    env.vars.insert(name.clone(), old_val.clone());
                    if outer_norm.contains(&name) {
                        env.normalized_vars.insert(name);
                    } else {
                        env.normalized_vars.remove(&name);
                    }
                } else {
                    env.vars.remove(&name);
                    env.normalized_vars.remove(&name);
                }
            }
        }
        act
    }

    fn collect_declared_names(&self, decl: Node<'a>, out: &mut HashSet<String>) {
        match decl.kind() {
            "short_var_declaration" => {
                if let Some(left) = decl.child_by_field_name("left") {
                    self.collect_pattern_ident_names(left, out);
                }
            }
            "let_declaration" => {
                if let Some(pat) = decl.child_by_field_name("pattern") {
                    self.collect_pattern_ident_names(pat, out);
                }
            }
            _ => {
                let mut stack = vec![decl];
                let mut visited = 0usize;
                while let Some(cur) = stack.pop() {
                    visited += 1;
                    if visited > 256 {
                        break;
                    }
                    if matches!(
                        cur.kind(),
                        "variable_declarator" | "init_declarator" | "var_spec"
                    ) {
                        if let Some(n) = cur
                            .child_by_field_name("name")
                            .or_else(|| cur.child_by_field_name("declarator"))
                            .or_else(|| cur.named_child(0))
                        {
                            self.collect_pattern_ident_names(n, out);
                        }
                        continue;
                    }
                    let mut c = cur.walk();
                    for ch in cur.named_children(&mut c) {
                        stack.push(ch);
                    }
                }
            }
        }
    }

    /// Collects identifier names bound by a pattern / LHS node (skipping object-pattern property
    /// keys in `{ a: cmd }` so only `cmd` is collected, while capturing shorthand `{ cmd }`).
    fn collect_pattern_ident_names(&self, node: Node<'a>, out: &mut HashSet<String>) {
        let mut stack = vec![node];
        let mut visited = 0usize;
        while let Some(cur) = stack.pop() {
            visited += 1;
            if visited > 512 {
                break;
            }
            match cur.kind() {
                "identifier"
                | "shorthand_property_identifier_pattern"
                | "shorthand_property_identifier" => {
                    let s = self.text(cur).trim();
                    if is_plain_ident(s) && s != "_" {
                        out.insert(s.to_owned());
                    }
                }
                "pair_pattern" => {
                    if let Some(v) = cur.child_by_field_name("value") {
                        stack.push(v);
                    }
                }
                "assignment_pattern" => {
                    if let Some(l) = cur.child_by_field_name("left") {
                        stack.push(l);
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

    fn havoc_ident(&mut self, name: &str, env: &mut Env) {
        if !is_plain_ident(name) || name == "_" {
            return;
        }
        let next = env.get_var(name).join(&AbstractValue::Unknown);
        env.vars.insert(name.to_owned(), next);
        env.normalized_vars.remove(name);
        self.safe_path_bases.remove(name);
        self.fixed_host_url_vars.remove(name);
    }

    fn havoc_pattern_identifiers(&mut self, node: Node<'a>, env: &mut Env) {
        let mut names = HashSet::new();
        self.collect_pattern_ident_names(node, &mut names);
        for name in names {
            self.havoc_ident(&name, env);
        }
    }

    /// Havocs the root identifier of an lvalue (`a[1]` -> `a`, `obj.x` -> `obj`, `cmd` -> `cmd`).
    fn havoc_root_ident(&mut self, mut node: Node<'a>, env: &mut Env) {
        for _ in 0..16 {
            if node.kind() == "identifier" {
                self.havoc_ident(self.text(node).trim(), env);
                return;
            }
            let Some(inner) = node.named_child(0) else {
                return;
            };
            node = inner;
        }
    }

    /// Evaluates index/receiver side effects on a non-identifier LHS (e.g. `buf[n++] = c`).
    fn eval_lhs_side_effects(&mut self, l: Node<'a>, env: &mut Env) {
        match l.kind() {
            "subscript_expression" | "index_expression" | "element_access_expression" => {
                if let Some(base) = l.named_child(0) {
                    self.eval_lhs_side_effects(base, env);
                }
                let mut ic = l.walk();
                for idx in l.named_children(&mut ic).skip(1) {
                    let _ = self.eval_expr(idx, env);
                }
            }
            "member_expression"
            | "selector_expression"
            | "member_access_expression"
            | "field_expression" => {
                if let Some(base) = l.named_child(0) {
                    if base.kind() != "identifier" {
                        self.eval_lhs_side_effects(base, env);
                    }
                }
            }
            _ => {}
        }
    }

    fn exec_loop(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        self.analysis.reachable_lines.insert(self.line_of(node));
        if matches!(
            self.lang,
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
        ) && node.kind() == "for_in_statement"
        {
            self.check_jsts_for_in_proto_pollution(node, env);
        }
        let pre_loop = env.clone();
        // Havoc loop target bindings (`for (f of ...)`, Go `range`, Rust `for f in`, C# `foreach`,
        // C++ `for (auto f : ...)`) and evaluate the iterable before running the body.
        self.havoc_loop_targets(node, env);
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

    fn havoc_loop_targets(&mut self, node: Node<'a>, env: &mut Env) {
        for field in ["left", "pattern", "declarator"] {
            if let Some(target) = node.child_by_field_name(field) {
                self.havoc_pattern_identifiers(target, env);
                if target.kind() != "identifier" {
                    self.analysis.incomplete = true;
                }
            }
        }
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            if ch.kind() == "range_clause" {
                if let Some(left) = ch.child_by_field_name("left") {
                    self.havoc_pattern_identifiers(left, env);
                }
                if let Some(right) = ch.child_by_field_name("right") {
                    let _ = self.eval_expr(right, env);
                }
            }
        }
        for field in ["right", "value"] {
            if let Some(iter) = node.child_by_field_name(field) {
                let _ = self.eval_expr(iter, env);
            }
        }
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
                        self.havoc_pattern_identifiers(left, env);
                    }
                }
                "for_in_statement" | "for_expression" | "foreach_statement" | "for_range_loop"
                | "range_clause" => {
                    for field in ["left", "pattern", "declarator"] {
                        if let Some(target) = cur.child_by_field_name(field) {
                            self.havoc_pattern_identifiers(target, env);
                        }
                    }
                }
                "binary_expression" if self.lang == PolyLang::Cpp => {
                    if cur
                        .child_by_field_name("operator")
                        .is_some_and(|op| self.text(op) == ">>")
                    {
                        if let Some(right) = cur.child_by_field_name("right") {
                            self.havoc_root_ident(right, env);
                        }
                    }
                }
                "call_expression" if self.lang == PolyLang::Cpp => {
                    if let Some(al) = cur.child_by_field_name("arguments") {
                        let mut ac = al.walk();
                        for ch in al.named_children(&mut ac) {
                            if matches!(
                                ch.kind(),
                                "identifier" | "field_expression" | "subscript_expression"
                            ) {
                                self.havoc_root_ident(ch, env);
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
                "call_expression" if self.lang == PolyLang::Rust => {
                    let Some(fn_n) = node.child_by_field_name("function") else {
                        break;
                    };
                    if fn_n.kind() == "field_expression" {
                        let field = fn_n
                            .child_by_field_name("field")
                            .map(|f| self.text(f))
                            .unwrap_or("");
                        if matches!(
                            field,
                            "unwrap" | "expect" | "unwrap_or_default" | "as_path" | "to_path_buf"
                        ) {
                            if let Some(recv) = fn_n.child_by_field_name("value") {
                                node = recv;
                                continue;
                            }
                        }
                    }
                    break;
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
        let mname = extract_method_name(ft);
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
        &mut self,
        env: &mut Env,
        name: String,
        val: AbstractValue,
        rhs_node: Option<Node<'a>>,
    ) {
        let unconditional = self.branch_depth == 0 && self.in_loop_depth == 0;
        let is_norm = rhs_node.is_some_and(|n| {
            self.is_path_normalizer_node(n)
                || (n.kind() == "identifier" && env.normalized_vars.contains(self.text(n)))
        });
        if is_norm {
            env.normalized_vars.insert(name.clone());
        } else {
            env.normalized_vars.remove(&name);
        }
        if self.lang == PolyLang::Rust
            && unconditional
            && !val.is_any_tainted()
            && rhs_node.is_some_and(|n| is_nontrivial_rust_path_base_expr(self.text(n)))
        {
            self.safe_path_bases.insert(name.clone());
        } else {
            self.safe_path_bases.remove(&name);
        }
        if unconditional && rhs_node.is_some_and(|n| self.is_fixed_host_poly_url_node(n)) {
            self.fixed_host_url_vars.insert(name.clone());
        } else {
            self.fixed_host_url_vars.remove(&name);
        }
        env.validated_url_vars.remove(&name);
        if matches!(
            self.lang,
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
        ) {
            if let Some(rn) = rhs_node {
                if let Some(src_var) = self.extract_new_url_source_ident(rn) {
                    self.url_source_of.insert(name.clone(), src_var);
                } else {
                    self.url_source_of.remove(&name);
                }
            } else {
                self.url_source_of.remove(&name);
            }
        }
        if self.lang == PolyLang::Rust {
            if let Some(rn) = rhs_node {
                let rtxt = self.text(rn).trim();
                if rtxt.contains("Command::new(") && is_rust_shell_chain(rtxt) {
                    self.rust_shell_cmds.insert(name.clone());
                    if rtxt.contains("\"-c\"") || rtxt.contains("\"/C\"") || rtxt.contains("\"/c\"")
                    {
                        self.rust_shell_c_cmds.insert(name.clone());
                    }
                } else {
                    self.rust_shell_cmds.remove(&name);
                    self.rust_shell_c_cmds.remove(&name);
                }
                if rn.kind() == "macro_invocation"
                    && rn
                        .child_by_field_name("macro")
                        .is_some_and(|m| matches!(self.text(m), "format" | "std::format"))
                {
                    let tt = rn
                        .named_children(&mut rn.walk())
                        .find(|ch| ch.kind() == "token_tree")
                        .map(|n| self.text(n))
                        .unwrap_or("");
                    if is_rust_dynamic_unquoted_format(tt, env) {
                        self.rust_dynamic_format_vars.insert(name.clone());
                    } else {
                        self.rust_dynamic_format_vars.remove(&name);
                    }
                } else {
                    self.rust_dynamic_format_vars.remove(&name);
                }
            } else {
                self.rust_shell_cmds.remove(&name);
                self.rust_shell_c_cmds.remove(&name);
                self.rust_dynamic_format_vars.remove(&name);
            }
        }
        env.vars.insert(name, val);
    }

    fn exec_var_decl(&mut self, node: Node<'a>, env: &mut Env) {
        // Go short var declaration: `x, err := expr`
        if node.kind() == "short_var_declaration" {
            self.exec_go_assignment(node, env);
            return;
        }
        // Rust `let x = expr;` / `let (a, b) = expr;`
        if node.kind() == "let_declaration" {
            let pat_n = node.child_by_field_name("pattern");
            let val_n = node.child_by_field_name("value");
            let val = val_n
                .map(|n| self.eval_expr(n, env))
                .unwrap_or(AbstractValue::Unknown);
            if let Some(pat) = pat_n {
                let raw_name = self.text(pat).trim().trim_start_matches("mut ").trim();
                if is_plain_ident(raw_name) {
                    self.bind_var(env, raw_name.to_owned(), val, val_n);
                } else {
                    self.havoc_pattern_identifiers(pat, env);
                    self.analysis.incomplete = true;
                }
            }
            return;
        }
        // JS/TS/C#/C/C++ variable declarators: uninitialized declarations (`let f;`, `string p;`)
        // MUST start as Unknown, NEVER Clean! Destructuring declarators (`const { cmd } = ...`)
        // havoc every bound identifier and mark incomplete instead of storing `"{ cmd }"`.
        let mut stack = vec![node];
        while let Some(cur) = stack.pop() {
            if matches!(
                cur.kind(),
                "variable_declarator" | "init_declarator" | "var_spec"
            ) {
                let name_n = cur
                    .child_by_field_name("name")
                    .or_else(|| cur.child_by_field_name("declarator"))
                    .or_else(|| cur.named_child(0));
                let mut val_n = cur
                    .child_by_field_name("value")
                    .or_else(|| cur.named_child(1));
                if let Some(vn) = val_n {
                    if vn.kind() == "equals_value_clause" {
                        val_n = vn.named_child(0);
                    }
                }
                let val = if let Some(vn) = val_n {
                    if self.lang == PolyLang::Cpp && vn.kind() == "argument_list" {
                        // C++ direct constructor initialization: `std::string raw(std::getenv("QUERY_STRING"));`
                        let init_args = self.eval_arg_list(Some(vn), env);
                        if init_args.iter().any(AbstractValue::is_any_tainted) {
                            AbstractValue::Tainted
                        } else {
                            AbstractValue::Unknown
                        }
                    } else {
                        self.eval_expr(vn, env)
                    }
                } else {
                    AbstractValue::Unknown
                };
                if let Some(nn) = name_n {
                    let trimmed = self.text(nn).trim().trim_start_matches('*').trim();
                    if is_plain_ident(trimmed) {
                        if self.lang == PolyLang::CSharp {
                            if val_n.is_some_and(|vn| self.is_unsafe_cs_xml_doc_ctor(vn)) {
                                self.unsafe_xml_docs.insert(trimmed.to_owned());
                            } else {
                                self.unsafe_xml_docs.remove(trimmed);
                            }
                            let inferred_ty = val_n
                                .filter(|vn| vn.kind() == "object_creation_expression")
                                .and_then(|vn| vn.child_by_field_name("type"))
                                .map(|tn| simple_type_name(self.text(tn)))
                                .filter(|t| !t.is_empty())
                                .or_else(|| {
                                    cur.parent()
                                        .filter(|p| p.kind() == "variable_declaration")
                                        .and_then(|p| p.child_by_field_name("type"))
                                        .map(|tn| simple_type_name(self.text(tn)))
                                        .filter(|t| !t.is_empty() && t != "var")
                                });
                            if let Some(ty) = inferred_ty {
                                self.var_types.insert(trimmed.to_owned(), ty);
                            } else {
                                self.var_types.remove(trimmed);
                            }
                        }
                        self.bind_var(env, trimmed.to_owned(), val, val_n);
                    } else {
                        let mut bound = HashSet::new();
                        self.collect_pattern_ident_names(nn, &mut bound);
                        for b in bound {
                            let next = if val.is_any_tainted() {
                                AbstractValue::Tainted
                            } else {
                                env.get_var(&b).join(&AbstractValue::Unknown)
                            };
                            self.bind_var(env, b, next, None);
                        }
                        self.analysis.incomplete = true;
                    }
                }
                continue;
            }
            let mut c = cur.walk();
            for ch in cur.named_children(&mut c) {
                stack.push(ch);
            }
        }
    }

    fn assign_go_target(
        &mut self,
        lnode: Node<'a>,
        val: AbstractValue,
        rhs_node: Option<Node<'a>>,
        is_compound: bool,
        env: &mut Env,
    ) {
        if lnode.kind() == "identifier" {
            let name = self.text(lnode).to_owned();
            if name == "_" {
                return;
            }
            if is_compound {
                let next = env.get_var(&name).join(&val);
                self.bind_var(env, name, next, None);
            } else {
                self.bind_var(env, name, val, rhs_node);
            }
        } else {
            self.eval_lhs_side_effects(lnode, env);
            self.havoc_root_ident(lnode, env);
            if !matches!(
                lnode.kind(),
                "index_expression" | "selector_expression" | "subscript_expression"
            ) {
                self.havoc_pattern_identifiers(lnode, env);
                self.analysis.incomplete = true;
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
                if idx == 0 {
                    self.assign_go_target(*lnode, v.clone(), Some(rnodes[0]), is_compound, env);
                } else {
                    // Multi-return (`u, cmd := parse(r)`): never leave secondary targets with
                    // stale constants from earlier assignments!
                    self.assign_go_target(*lnode, AbstractValue::Unknown, None, false, env);
                }
            }
        } else {
            for (l, r) in lnodes.iter().zip(rnodes.iter()) {
                let v = self.eval_expr(*r, env);
                self.assign_go_target(*l, v, Some(*r), is_compound, env);
            }
        }
    }

    fn eval_expr(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        if self.eval_depth >= MAX_POLY_EVAL_DEPTH || self.expired() {
            self.analysis.incomplete = true;
            self.budget_exhausted = true;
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
            "regex"
                if matches!(
                    self.lang,
                    PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
                ) =>
            {
                let raw = self.text(node);
                let pat = node
                    .child_by_field_name("pattern")
                    .map(|n| self.text(n))
                    .unwrap_or_else(|| {
                        raw.strip_prefix('/')
                            .and_then(|rest| rest.rsplit_once('/').map(|(p, _)| p))
                            .unwrap_or(raw)
                    });
                if super::frameworks::js_ts::has_nested_quantifier_redos(pat) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line: self.line_of(node),
                        cwe: "CWE-1333",
                        rule_id: "otto.verifier.js.redos",
                        message: "Regular expression literal contains nested quantifiers vulnerable to ReDoS.",
                    });
                }
                AbstractValue::Clean
            }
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
                // Evaluate index expression(s) so side effects like `buf[n++]` havoc `n`.
                let mut ic = node.walk();
                for ch in node.named_children(&mut ic).skip(1) {
                    let _ = self.eval_expr(ch, env);
                }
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
                            self.havoc_ident(name, env);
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
                            self.havoc_ident(name, env);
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
                    // Rust immutable borrow (`&sql`, `&q.cmd`, `&q.url`) passes value/taint
                    // through without mutating the borrowed binding. Mutable borrows (`&mut x`,
                    // `& mut x`), raw borrows (`&raw mut x`, `&raw const x`), and C/C++
                    // address-of (`&var`) havoc the identifier, mark incomplete, and still
                    // preserve any already-present taint.
                    let has_mut_child = {
                        let mut c = node.walk();
                        let found = node
                            .children(&mut c)
                            .any(|ch| ch.kind() == "mutable_specifier");
                        found
                    };
                    let after_amp = txt.strip_prefix('&').unwrap_or("").trim_start();
                    let is_rust_immutable_borrow = self.lang == PolyLang::Rust
                        && !has_mut_child
                        && !after_amp.starts_with("mut")
                        && !after_amp.starts_with("raw");
                    if is_rust_immutable_borrow {
                        return operand
                            .map(|n| self.eval_expr(n, env))
                            .unwrap_or(AbstractValue::Unknown);
                    }
                    let op_val = operand
                        .map(|n| self.eval_expr(n, env))
                        .unwrap_or(AbstractValue::Unknown);
                    if let Some(op_n) = operand {
                        if op_n.kind() == "identifier" {
                            let name = self.text(op_n);
                            self.havoc_ident(name, env);
                        }
                    }
                    self.analysis.incomplete = true;
                    return if op_val.is_any_tainted() {
                        AbstractValue::Tainted
                    } else {
                        AbstractValue::Unknown
                    };
                }
                operand
                    .map(|n| self.eval_expr(n, env))
                    .unwrap_or(AbstractValue::Unknown)
            }
            "object"
                if matches!(
                    self.lang,
                    PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
                ) =>
            {
                let mut any_tainted = false;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    let v = if ch.kind() == "pair" {
                        ch.child_by_field_name("value")
                            .map(|vn| self.eval_expr(vn, env))
                            .unwrap_or(AbstractValue::Unknown)
                    } else if ch.kind() == "shorthand_property_identifier" {
                        env.get_var(self.text(ch))
                    } else {
                        self.eval_expr(ch, env)
                    };
                    if v.is_any_tainted() {
                        any_tainted = true;
                    }
                }
                if any_tainted {
                    AbstractValue::Tainted
                } else {
                    AbstractValue::Unknown
                }
            }
            "array" | "array_expression" | "slice_expression" => {
                // Mutable arrays/slices can be modified later (`a[1] = user`, `arr.push(t)`):
                // preserve taint for augmentation, but NEVER fold to Clean/Const!
                let mut any_tainted = false;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if self.eval_expr(ch, env).is_any_tainted() {
                        any_tainted = true;
                    }
                }
                if any_tainted {
                    AbstractValue::Tainted
                } else {
                    AbstractValue::Unknown
                }
            }
            "await_expression"
            | "try_expression"
            | "cast_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression"
            | "type_conversion_expression"
            | "type_cast_expression" => node
                .child_by_field_name("expression")
                .or_else(|| node.child_by_field_name("operand"))
                .or_else(|| node.child_by_field_name("value"))
                .or_else(|| node.named_child(0))
                .map(|c| self.eval_expr(c, env))
                .unwrap_or(AbstractValue::Unknown),
            "type_assertion" => node
                .child_by_field_name("expression")
                .or_else(|| node.named_child(1))
                .or_else(|| node.named_child(0))
                .map(|c| self.eval_expr(c, env))
                .unwrap_or(AbstractValue::Unknown),
            "compound_literal_expression" | "initializer_list" => {
                // C/C++ brace-initialized temporaries & aggregates (`cpr::Url{target}`, `std::string{raw}`).
                let mut any_tainted = false;
                let mut single_const: Option<AbstractValue> = None;
                let mut value_count = 0usize;
                let mut c = node.walk();
                let ty_id = node.child_by_field_name("type").map(|n| n.id());
                for ch in node.named_children(&mut c) {
                    if Some(ch.id()) == ty_id {
                        continue;
                    }
                    let v = self.eval_expr(ch, env);
                    value_count += 1;
                    if v.is_any_tainted() {
                        any_tainted = true;
                    }
                    if value_count == 1 && matches!(v, AbstractValue::ConstStr(_)) {
                        single_const = Some(v);
                    } else {
                        single_const = None;
                    }
                }
                if any_tainted {
                    AbstractValue::Tainted
                } else if let Some(cs) = single_const {
                    cs
                } else {
                    AbstractValue::Unknown
                }
            }
            "comma_expression" => {
                if let Some(l) = node.child_by_field_name("left") {
                    let _ = self.eval_expr(l, env);
                }
                node.child_by_field_name("right")
                    .map(|r| self.eval_expr(r, env))
                    .unwrap_or(AbstractValue::Unknown)
            }
            "for_expression" | "while_expression" | "loop_expression" => {
                let _ = self.exec_loop(node, env);
                AbstractValue::Unknown
            }
            "binary_expression" => self.eval_binary_expr(node, env),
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
                        let mut env_a = env.clone();
                        let mut env_b = env.clone();
                        let a = cons
                            .map(|n| self.eval_expr(n, &mut env_a))
                            .unwrap_or(AbstractValue::Unknown);
                        let b = alt
                            .map(|n| self.eval_expr(n, &mut env_b))
                            .unwrap_or(AbstractValue::Unknown);
                        *env = env_a.join(&env_b);
                        a.join(&b)
                    }
                }
            }
            "assignment_expression" | "augmented_assignment_expression" => {
                self.eval_assignment_expr(node, env)
            }
            "call_expression" | "invocation_expression" | "macro_invocation" => {
                self.eval_call(node, env)
            }
            "jsx_attribute" => self.eval_jsx_attribute(node, env),
            "jsx_element"
            | "jsx_self_closing_element"
            | "jsx_opening_element"
            | "jsx_expression" => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if !is_closure_or_fn_literal(ch.kind()) {
                        let _ = self.eval_expr(ch, env);
                    }
                }
                AbstractValue::Unknown
            }
            "object_creation_expression" | "new_expression" => self.eval_new(node, env),
            "this" | "self" => AbstractValue::Unknown,
            _ if is_closure_or_fn_literal(node.kind()) => {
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
                    if !is_closure_or_fn_literal(ch.kind()) {
                        let mut child_env = base.clone();
                        let _ = self.eval_expr(ch, &mut child_env);
                    }
                }
                self.havoc_poly_assigned_vars(node, env);
                AbstractValue::Unknown
            }
        }
    }

    fn eval_binary_expr(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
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
        // Short-circuit operators (`&&`, `||`, `??`): evaluate RHS on a cloned env and JOIN so
        // conditional assignments (`c && (cmd = "ls")`) never strong-update the caller's env.
        if matches!(op, "&&" | "||" | "??") {
            let mut rhs_env = env.clone();
            let rv = self.eval_expr(r, &mut rhs_env);
            *env = env.join(&rhs_env);
            return eval_binary(op, &lv, &rv);
        }
        // C++ stream extraction (`cin >> cmd`, `ss >> a >> b`): havoc RHS lvalue and mark incomplete.
        if self.lang == PolyLang::Cpp
            && op == ">>"
            && matches!(
                r.kind(),
                "identifier" | "field_expression" | "subscript_expression" | "pointer_expression"
            )
        {
            let _ = self.eval_expr(r, env);
            self.havoc_root_ident(r, env);
            self.analysis.incomplete = true;
            return AbstractValue::Unknown;
        }
        let rv = self.eval_expr(r, env);
        // C++ stream insertion sinks (e.g. SOCI `sql.once << query` vs parameterized `sql.prepare << "LITERAL"`).
        if self.lang == PolyLang::Cpp && op == "<<" {
            let ltxt = self.text(l).trim();
            let rtxt = self.text(r).trim();
            let synth = format!("{ltxt}.operator<<");
            if let Some(hit) = super::frameworks::c_cpp::match_c_sink(
                &synth,
                "operator<<",
                std::slice::from_ref(&rv),
                &[rtxt],
            ) {
                self.record_poly_framework_hit(
                    self.line_of(node),
                    hit,
                    None,
                    std::slice::from_ref(&rv),
                    true,
                );
            }
        }
        let norm_op = match op {
            "===" => "==",
            "!==" => "!=",
            _ => op,
        };
        eval_binary(norm_op, &lv, &rv)
    }

    fn eval_assignment_expr(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let left = node.child_by_field_name("left");
        let right = node.child_by_field_name("right");
        let (Some(l), Some(r)) = (left, right) else {
            return AbstractValue::Unknown;
        };
        let rhs = self.eval_expr(r, env);
        let ltxt = self.text(l);
        let line = self.line_of(node);
        // Assignment sinks (`innerHTML`, `outerHTML`, `srcdoc`, Koa `ctx.body`, `window.location`)
        // via declarative JS/TS catalog.
        if matches!(
            self.lang,
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
        ) {
            let hit = if self.uses_svelte_catalog() {
                super::frameworks::svelte::match_svelte_assignment_sink(ltxt, self.text(r)).or_else(
                    || super::frameworks::js_ts::match_jsts_assignment_sink(ltxt, self.text(r)),
                )
            } else {
                super::frameworks::js_ts::match_jsts_assignment_sink(ltxt, self.text(r))
            };
            if let Some(hit) = hit {
                if hit.cwe == "CWE-1321" {
                    // Direct `__proto__` or `constructor.prototype` write is prototype pollution
                    // even when RHS is a literal like `true` or `'admin'`.
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: hit.cwe,
                        rule_id: hit.rule_id,
                        message: hit.message,
                    });
                } else {
                    self.record_poly_framework_hit(
                        line,
                        hit,
                        None,
                        std::slice::from_ref(&rhs),
                        true,
                    );
                }
            } else if l.kind() == "subscript_expression" && !has_proto_pollution_guard(self.fn_text)
            {
                // Detect nested dynamic subscript write `target[k1][k2] = val` where `k1` is tainted.
                if let Some(outer_base) =
                    l.child_by_field_name("object").or_else(|| l.named_child(0))
                {
                    if outer_base.kind() == "subscript_expression" {
                        let k1_tainted = outer_base
                            .child_by_field_name("index")
                            .or_else(|| outer_base.named_child(1))
                            .is_some_and(|idx_n| self.eval_expr(idx_n, env).is_any_tainted());
                        if k1_tainted {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-1321",
                                rule_id: "otto.verifier.js.prototype-pollution",
                                message: "Nested dynamic property write with tainted key without __proto__/constructor/prototype guard risks Prototype Pollution.",
                            });
                        }
                    }
                }
            }
        }
        if self.lang == PolyLang::CSharp {
            if let Some(root) = ltxt.strip_suffix(".XmlResolver") {
                let root = root.trim();
                if is_plain_ident(root) {
                    if self.text(r).trim() == "null" {
                        self.unsafe_xml_docs.remove(root);
                    } else {
                        self.unsafe_xml_docs.insert(root.to_owned());
                    }
                }
            }
        }
        if l.kind() == "identifier" {
            let name = ltxt.to_owned();
            let op = node
                .child_by_field_name("operator")
                .map(|n| self.text(n))
                .unwrap_or("=");
            let is_compound = node.kind() == "augmented_assignment_expression" || op != "=";
            if is_compound {
                let cur = env.get_var(&name);
                let next = cur.join(&rhs);
                env.normalized_vars.remove(&name);
                self.safe_path_bases.remove(&name);
                if op != "+=" {
                    self.fixed_host_url_vars.remove(&name);
                }
                env.vars.insert(name, next.clone());
                return next;
            }
            self.bind_var(env, name, rhs.clone(), Some(r));
        } else if matches!(
            l.kind(),
            "member_expression"
                | "selector_expression"
                | "member_access_expression"
                | "field_expression"
                | "subscript_expression"
                | "index_expression"
                | "element_access_expression"
        ) {
            // Evaluate index/receiver side effects (`buf[n++] = c`) and havoc the mutated base
            // container (`a[1] = user`) without falsely marking simple `el.innerHTML = clean`
            // incomplete.
            self.eval_lhs_side_effects(l, env);
            self.havoc_root_ident(l, env);
        } else {
            // Destructuring / pointer / unmodeled LHS (`({cmd} = req.query)`, `[a, b] = arr`,
            // `*p = x`): havoc every identifier inside and mark incomplete.
            self.havoc_pattern_identifiers(l, env);
            self.analysis.incomplete = true;
        }
        rhs
    }

    fn eval_jsx_attribute(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        if matches!(
            self.lang,
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx
        ) {
            let attr_name = node.named_child(0).map(|n| self.text(n)).unwrap_or("");
            if let Some(hit) = super::frameworks::js_ts::match_jsts_html_attr_sink(attr_name) {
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
        // Numeric `.length` / `.byteLength` property access returns `Unknown` (never `Tainted` so
        // `"LIMIT " + req.body.items.length` does not FP as SQLi, and never `Clean` so custom
        // `{ length: tainted }` objects can never refute a Stage-1 finding).
        let prop = node
            .child_by_field_name("property")
            .or_else(|| node.child_by_field_name("field"))
            .or_else(|| node.child_by_field_name("name"))
            .map(|n| self.text(n))
            .unwrap_or_else(|| txt.rsplit('.').next().unwrap_or(""));
        if matches!(prop, "length" | "byteLength") {
            return AbstractValue::Unknown;
        }
        if self.is_member_source(txt) {
            return AbstractValue::Tainted;
        }
        if let Some(obj) = node.named_child(0) {
            let v = if obj.kind() == "identifier" {
                env.get_var(self.text(obj))
            } else if matches!(
                obj.kind(),
                "parenthesized_expression"
                    | "as_expression"
                    | "satisfies_expression"
                    | "non_null_expression"
                    | "type_assertion"
                    | "cast_expression"
                    | "member_expression"
                    | "selector_expression"
                    | "member_access_expression"
                    | "field_expression"
                    | "subscript_expression"
                    | "index_expression"
                    | "element_access_expression"
            ) {
                self.eval_expr(obj, env)
            } else {
                AbstractValue::Unknown
            };
            if v.is_any_tainted() {
                return v;
            }
        }
        AbstractValue::Unknown
    }

    fn is_member_source(&self, txt: &str) -> bool {
        match self.lang {
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                (self.uses_svelte_catalog()
                    && super::frameworks::svelte::is_svelte_source_member(txt))
                    || super::frameworks::js_ts::is_jsts_source_member(txt)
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
        let mut args = self.eval_arg_list(arg_node, env);
        let raw_args = self.raw_arg_texts(arg_node);
        // C# object / collection initializers (`new ProcessStartInfo("/bin/sh") { Arguments = x }`):
        // mark incomplete so the constructor arg alone can never refute a finding, and evaluate
        // every initializer value into `args` so `SinkArgScope::All` sees tainted properties too.
        let init_node = node.child_by_field_name("initializer").or_else(|| {
            let mut c = node.walk();
            let found = node
                .named_children(&mut c)
                .find(|ch| ch.kind() == "initializer_expression");
            found
        });
        if let Some(init) = init_node {
            self.analysis.incomplete = true;
            let mut ic = init.walk();
            for ch in init.named_children(&mut ic) {
                let v = if ch.kind() == "assignment_expression" {
                    ch.child_by_field_name("right")
                        .map(|r| self.eval_expr(r, env))
                        .unwrap_or(AbstractValue::Unknown)
                } else {
                    self.eval_expr(ch, env)
                };
                args.push(v);
            }
        }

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
        let mname = extract_method_name(func_txt);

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

        let recv_node = func_node.and_then(|f| {
            if matches!(
                f.kind(),
                "member_expression"
                    | "selector_expression"
                    | "member_access_expression"
                    | "field_expression"
            ) {
                f.named_child(0)
            } else {
                None
            }
        });
        let recv_val = if let Some(o) = recv_node {
            self.eval_expr(o, env)
        } else if let Some(f) = func_node {
            if !matches!(
                f.kind(),
                "identifier"
                    | "scoped_identifier"
                    | "qualified_identifier"
                    | "generic_name"
                    | "template_function"
                    | "type_identifier"
            ) {
                // Evaluate IIFE / function-literal / chained callees (`(function(){...})()`,
                // Go `func(){...}()`) so side effects and closures mark incomplete and havoc vars.
                self.eval_expr(f, env)
            } else {
                AbstractValue::Unknown
            }
        } else {
            AbstractValue::Unknown
        };

        // Mutating container/path/string methods (`arr.push(t)`, `base.push(t)`, `url.replace(...)`):
        // widen receiver identifier and invalidate stale path-base / fixed-host assumptions.
        if let Some(o) = recv_node {
            if o.kind() == "identifier"
                && matches!(
                    mname,
                    "push"
                        | "pop"
                        | "clear"
                        | "assign"
                        | "replace"
                        | "replace_range"
                        | "insert"
                        | "insert_str"
                        | "truncate"
                        | "unshift"
                        | "splice"
                        | "fill"
                        | "copyWithin"
                        | "append"
                        | "extend"
                        | "push_back"
                        | "emplace_back"
                        | "Add"
                        | "AddRange"
                        | "Insert"
                        | "Append"
                )
            {
                let rname = self.text(o);
                let mut next = env.get_var(rname).join(&AbstractValue::Unknown);
                if args.iter().any(AbstractValue::is_any_tainted) {
                    next = AbstractValue::Tainted;
                }
                env.vars.insert(rname.to_owned(), next);
                env.normalized_vars.remove(rname);
                self.safe_path_bases.remove(rname);
                self.fixed_host_url_vars.remove(rname);
            }
        }

        // C / C++ out-parameter buffer formatters & string copiers (`snprintf`, `sprintf`,
        // `strcpy`, `strncpy`, `strcat`, `strncat`, `memcpy`): propagate taint from source/format
        // arguments into the destination buffer identifier `dst` (arg 0).
        if matches!(self.lang, PolyLang::C | PolyLang::Cpp) {
            self.propagate_c_out_buffer_taint(func_txt, mname, raw_arg_node, &args, env);
        }

        // Track multi-statement Rust `cmd.arg("-c")` / `cmd.arg("/C")` on a shell Command variable.
        if self.lang == PolyLang::Rust && matches!(mname, "arg" | "args") {
            if let Some(o) = recv_node {
                let rident = self.text(o).trim().trim_start_matches('&').trim();
                if self.rust_shell_cmds.contains(rident)
                    && raw_args.iter().any(|a| {
                        a.contains("\"-c\"") || a.contains("\"/C\"") || a.contains("\"/c\"")
                    })
                {
                    self.rust_shell_c_cmds.insert(rident.to_owned());
                }
            }
        }

        // 1. Check language-specific sinks via the Carbon-audited 20+-framework catalogs.
        let matched_sink = self.check_poly_sink(
            line,
            func_txt,
            mname,
            &recv_val,
            &args,
            &raw_args,
            raw_call_txt,
            is_macro,
            env,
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
        //    Match ONLY explicit language built-in/stdlib qualifiers (never arbitrary receivers like
        //    `myParser.parseInt(x)` or `this.parseInt(x)`), and never credit a same-file definition.
        let trimmed_func = func_txt.trim();
        let is_bare_call = !trimmed_func.contains(['.', ':', '>']);
        let is_local_recv = trimmed_func.starts_with("this.")
            || trimmed_func.starts_with("self.")
            || trimmed_func.starts_with("this->");
        let shadowed_locally =
            (is_bare_call || is_local_recv) && self.file_ctx.defined_fns.contains(mname);
        if !shadowed_locally
            && matches!(
                trimmed_func,
                // JS/TS built-ins
                "parseInt"
                    | "parseFloat"
                    | "Number"
                    | "Number.parseInt"
                    | "Number.parseFloat"
                    | "window.parseInt"
                    | "window.parseFloat"
                    | "globalThis.parseInt"
                    | "globalThis.parseFloat"
                    // Go stdlib `strconv`
                    | "strconv.Atoi"
                    | "strconv.ParseInt"
                    | "strconv.ParseUint"
                    | "strconv.ParseFloat"
                    | "strconv.ParseBool"
                    // C / C++ stdlib numeric parsers
                    | "atoi"
                    | "atol"
                    | "atoll"
                    | "strtol"
                    | "strtoul"
                    | "strtod"
                    | "std::atoi"
                    | "std::atol"
                    | "std::atoll"
                    | "std::strtol"
                    | "std::strtoul"
                    | "std::strtod"
                    | "std::stoi"
                    | "std::stol"
                    | "std::stod"
                    // C# primitive parsers
                    | "int.Parse"
                    | "long.Parse"
                    | "double.Parse"
                    | "float.Parse"
                    | "decimal.Parse"
                    | "bool.Parse"
                    | "Guid.Parse"
                    | "Int32.Parse"
                    | "Int64.Parse"
            )
        {
            return AbstractValue::Clean;
        }
        // Go built-in type conversions (`string(x)`, `[]byte(x)`, `[]rune(x)`) preserve inner
        // taint/safety, and `len(...)`/`cap(...)` return injection-safe integers.
        if self.lang == PolyLang::Go && !shadowed_locally {
            if matches!(trimmed_func, "string" | "[]byte" | "[]rune") && args.len() == 1 {
                return args[0].clone();
            }
            if matches!(trimmed_func, "len" | "cap") {
                return AbstractValue::SafeFor(CWE_MASK_ALL_INJECTION);
            }
        }
        // JS/TS `String(x)` and regex-escaping sanitizers (`escapeRegExp`, `escapeStringRegexp`, `RegExp.escape`).
        if matches!(
            self.lang,
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
        ) && !shadowed_locally
        {
            if trimmed_func == "String" && args.len() == 1 {
                return args[0].clone();
            }
            if matches!(
                mname,
                "escapeRegExp" | "escapeStringRegexp" | "escapeRegex" | "escape"
            ) && (mname != "escape" || trimmed_func == "RegExp.escape")
            {
                return AbstractValue::Clean;
            }
        }
        if self.lang == PolyLang::Rust
            && !shadowed_locally
            && matches!(
                trimmed_func,
                "PathBuf::from" | "Path::new" | "std::path::PathBuf::from" | "std::path::Path::new"
            )
            && args.len() == 1
        {
            return args[0].clone();
        }
        // Rust `format!(...)` macro: detect dynamic SQL DML string interpolation (CWE-89) and
        // treat `{ident}` captures or empty arg lists conservatively as Unknown (never silently Clean!).
        if node.kind() == "macro_invocation" && matches!(func_txt, "format" | "std::format") {
            let tt_txt = raw_arg_node.map(|n| self.text(n)).unwrap_or("");
            if self.lang == PolyLang::Rust && is_rust_sql_format_injection(tt_txt, &args, env) {
                self.pending_rust_sql_format_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-89",
                    rule_id: "otto.verifier.rust.sql-injection",
                    message: "Dynamic SQL query built with format!() interpolating non-literal arguments.",
                });
            }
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

        // C++ non-const reference out-parameters (`getline(cin, cmd)`, `read_into(path)`):
        // unknown calls taking lvalue arguments may mutate them in place, so havoc & mark incomplete.
        if self.lang == PolyLang::Cpp && !matched_sink {
            if let Some(al) = raw_arg_node {
                let mut ac = al.walk();
                let mut had_lvalue = false;
                for ch in al.named_children(&mut ac) {
                    if matches!(
                        ch.kind(),
                        "identifier" | "field_expression" | "subscript_expression"
                    ) {
                        self.havoc_root_ident(ch, env);
                        had_lvalue = true;
                    }
                }
                if had_lvalue {
                    self.analysis.incomplete = true;
                }
            }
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
        // B4: Never treat a same-file-defined function as a sanitizer.
        let trimmed = func_txt.trim();
        let is_bare = !trimmed.contains(['.', ':', '>']);
        let is_local_recv = trimmed.starts_with("this.")
            || trimmed.starts_with("self.")
            || trimmed.starts_with("Self::");
        if (is_bare || is_local_recv) && self.file_ctx.defined_fns.contains(mname) {
            return None;
        }
        match self.lang {
            PolyLang::Go => frameworks::go::go_sanitizer_mask(func_txt, mname),
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                if self.uses_svelte_catalog() {
                    frameworks::svelte::svelte_sanitizer_mask(
                        func_txt,
                        mname,
                        &self.file_ctx.imports,
                    )
                    .or_else(|| {
                        frameworks::js_ts::jsts_sanitizer_mask(
                            func_txt,
                            mname,
                            &self.file_ctx.imports,
                        )
                    })
                } else {
                    frameworks::js_ts::jsts_sanitizer_mask(func_txt, mname, &self.file_ctx.imports)
                }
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
                (self.uses_svelte_catalog()
                    && frameworks::svelte::is_svelte_source_call(func_txt, mname))
                    || frameworks::js_ts::is_jsts_source_call(func_txt, mname)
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
        env: &Env,
    ) -> bool {
        use super::frameworks;
        // JS/TS unverified `jwt.decode(...)` without `jwt.verify(...)` in enclosing function.
        if matches!(
            self.lang,
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
        ) && mname == "decode"
            && (func_txt == "jwt.decode"
                || func_txt == "jsonwebtoken.decode"
                || func_txt.ends_with(".jwt.decode"))
            && !self.fn_text.contains(".verify(")
            && !self.fn_text.contains("jwtVerify(")
        {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-347",
                rule_id: "otto.verifier.js.jwt-unverified-decode",
                message: "JWT decoded with jwt.decode() without cryptographic signature verification; use jwt.verify().",
            });
            return true;
        }
        let hit = match self.lang {
            PolyLang::Go => {
                frameworks::go::match_go_sink(func_txt, mname, raw_args).or_else(|| {
                    frameworks::go::match_go_text_template_exec(
                        mname,
                        raw_args,
                        self.file_ctx.go_imports_text_template,
                    )
                })
            }
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                if self.uses_svelte_catalog() {
                    if frameworks::svelte::is_svelte_safe_call(func_txt, mname) {
                        return false;
                    }
                    frameworks::svelte::match_svelte_sink(func_txt, mname, args, raw_call_txt)
                        .or_else(|| {
                            frameworks::js_ts::match_jsts_sink(func_txt, mname, args, raw_call_txt)
                        })
                } else {
                    frameworks::js_ts::match_jsts_sink(func_txt, mname, args, raw_call_txt)
                }
            }
            PolyLang::Rust => {
                frameworks::rust::match_rust_sink(func_txt, mname, raw_args, is_macro)
            }
            PolyLang::CSharp => {
                if matches!(mname, "LoadXml" | "Load") {
                    let root = func_txt.split('.').next().unwrap_or("").trim();
                    if is_plain_ident(root) && self.unsafe_xml_docs.contains(root) {
                        let relevant: Vec<AbstractValue> = args.iter().take(1).cloned().collect();
                        if !relevant.is_empty() {
                            self.record_sink_args(line, CWE_MASK_XXE, &relevant);
                            if relevant.iter().any(|v| v.is_tainted_for(CWE_MASK_XXE)) {
                                self.analysis.detected_sinks.push(SinkObservation {
                                    line,
                                    cwe: "CWE-611",
                                    rule_id: "otto.verifier.csharp.xxe-xml-resolver",
                                    message: "Untrusted XML loaded by XmlDocument with active XmlResolver.",
                                });
                            }
                        }
                        return true;
                    }
                }
                let recv_ident = func_txt.split('.').next().unwrap_or("").trim();
                let recv_type = self.var_types.get(recv_ident).map(String::as_str);
                frameworks::csharp::match_cs_sink(func_txt, mname, recv_type, args, raw_args)
            }
            PolyLang::C | PolyLang::Cpp => {
                frameworks::c_cpp::match_c_sink(func_txt, mname, args, raw_args)
            }
            PolyLang::Zig => None,
        };
        if let Some(hit) = hit {
            // Rust `std::mem::transmute` on untrusted/unvalidated input without a `size_of` guard.
            if self.lang == PolyLang::Rust && hit.rule_id == "otto.verifier.rust.unsafe-transmute" {
                let has_size_guard =
                    self.fn_text.contains("size_of") || self.fn_text.contains("align_of");
                let arg_is_literal = args.first().is_some_and(AbstractValue::is_always_safe);
                if !has_size_guard && !arg_is_literal {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: hit.cwe,
                        rule_id: hit.rule_id,
                        message: hit.message,
                    });
                }
                return true;
            }
            // Rust constant-folded `danger_accept_invalid_certs(false)` is safe (TN).
            if self.lang == PolyLang::Rust
                && hit.cwe == "CWE-295"
                && matches!(
                    mname,
                    "danger_accept_invalid_certs" | "danger_accept_invalid_hostnames"
                )
                && matches!(args.first(), Some(AbstractValue::ConstBool(false)))
            {
                return true;
            }
            // Rust shell invocation `Command::new("sh"|"bash"|"cmd")` + `-c`/`/C` with dynamic
            // `format!(...)` (even when input is a plain `&str` parameter rather than Axum `Query`).
            let rust_recv_ident = func_txt
                .split('.')
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches('&')
                .trim();
            let rust_is_shell_c = self.lang == PolyLang::Rust
                && hit.cwe == "CWE-78"
                && matches!(mname, "arg" | "args")
                && (is_rust_shell_chain(func_txt)
                    || self.rust_shell_c_cmds.contains(rust_recv_ident));
            if rust_is_shell_c {
                let has_dynamic_format_arg = raw_args.iter().zip(args.iter()).any(|(raw, val)| {
                    if val.is_provably_safe_for(CWE_MASK_CMDI) {
                        return false;
                    }
                    let stripped = raw.trim().trim_start_matches('&').trim();
                    if is_plain_ident(stripped) && self.rust_dynamic_format_vars.contains(stripped)
                    {
                        return true;
                    }
                    if let Some(pos) = raw.find("format!(") {
                        let inner = &raw[pos + "format!".len()..];
                        return is_rust_dynamic_unquoted_format(inner, env);
                    }
                    false
                });
                if has_dynamic_format_arg {
                    self.record_sink_args(line, hit.mask, args);
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: hit.cwe,
                        rule_id: hit.rule_id,
                        message: hit.message,
                    });
                    return true;
                }
            }
            // For Rust `.arg`/`.args`, always record `line_sink_args` for refutation safety
            // (a constant git executable does not make a variable clone URL safe),
            // while scoping augmented CWE-78 detections to `Command::new` or
            // shell invocations (`sh`/`bash`/`cmd`/`powershell`).
            let is_fixed_host_var_ssrf = hit.cwe == "CWE-918"
                && raw_args.first().is_some_and(|raw| {
                    let inner = unwrap_url_arg_ident(raw);
                    is_plain_ident(inner)
                        && (self.fixed_host_url_vars.contains(inner)
                            || env.validated_url_vars.contains(inner))
                });
            let allow_augment = !(self.lang == PolyLang::Rust
                && hit.cwe == "CWE-78"
                && matches!(mname, "arg" | "args")
                && !rust_is_shell_c)
                && !is_fixed_host_var_ssrf;
            self.record_poly_framework_hit(line, hit, Some(recv), args, allow_augment);
            return true;
        }
        false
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
                // JS/TS same-origin relative redirect guard:
                // `url.startsWith('/') && !url.startsWith('//')`
                if holds
                    && op == "&&"
                    && matches!(
                        self.lang,
                        PolyLang::JavaScript
                            | PolyLang::TypeScript
                            | PolyLang::Tsx
                            | PolyLang::Svelte
                    )
                {
                    let ctxt = self.text(cur).replace(' ', "");
                    if (ctxt.contains(".startsWith('/')") || ctxt.contains(".startsWith(\"/\")"))
                        && (ctxt.contains("!.startsWith")
                            || ctxt.contains(".startsWith('//')")
                            || ctxt.contains(".startsWith(\"//\")"))
                    {
                        if let Some(var) = ctxt
                            .split(".startsWith(")
                            .next()
                            .map(|s| s.trim_start_matches(['(', '!']))
                            .filter(|s| is_plain_ident(s))
                        {
                            let v = env.get_var(var);
                            env.vars
                                .insert(var.to_owned(), v.with_sanitized(CWE_MASK_REDIRECT));
                        }
                    }
                }
            } else if holds
                && matches!(op, "==" | "===")
                && matches!(
                    self.lang,
                    PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
                )
            {
                // Host equality guard: `parsed.hostname === 'api.example.com'`
                if let (Some(l), Some(r)) = (
                    cur.child_by_field_name("left"),
                    cur.child_by_field_name("right"),
                ) {
                    let lt = self.text(l).trim();
                    let rt = self.text(r).trim();
                    if r.kind() == "string" {
                        self.mark_validated_url_target(lt, env);
                    } else if l.kind() == "string" {
                        self.mark_validated_url_target(rt, env);
                    }
                }
            }
            return;
        }
        if !holds || !matches!(cur.kind(), "call_expression" | "invocation_expression") {
            return;
        }
        let txt = self.text(cur).trim();
        // JS/TS allowlist guards: `ALLOWED.includes(x)`, `allowedSet.has(x)`,
        // `ALLOWED_HOSTS.includes(parsed.hostname)`, `ALLOWED_HOSTS.has(new URL(u).hostname)`.
        if matches!(
            self.lang,
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
        ) && (txt.contains(".includes(") || txt.contains(".has("))
        {
            if let Some(arg_txt) = cur
                .child_by_field_name("arguments")
                .and_then(|al| al.named_child(0))
                .map(|n| self.text(n).trim())
            {
                self.mark_validated_url_target(arg_txt, env);
            }
        }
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
                let raw = self.text(expr).trim();
                let rust_safe_base =
                    self.lang == PolyLang::Rust && is_starts_with && !arg_val.is_any_tainted() && {
                        let base_ident = raw.trim_start_matches('&').trim();
                        is_plain_ident(base_ident) && self.safe_path_bases.contains(base_ident)
                    };
                is_nontrivial_base_prefix(&arg_val, raw) || rust_safe_base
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
    /// AST-sound fixed-host URL check: unwraps `parenthesized_expression`, descends `left` ONLY
    /// through `+` `binary_expression`s, and accepts ONLY a string literal or JS/TS `template_string`
    /// whose constant prefix before any `${` starts with `http(s)://host/`. Never accepts
    /// `.replace(...)`, ternary, comma, `||`, or `??`.
    fn is_fixed_host_poly_url_node(&self, mut node: Node<'a>) -> bool {
        for _ in 0..MAX_POLY_GUARD_DEPTH {
            match node.kind() {
                "parenthesized_expression" => {
                    let Some(inner) = node.named_child(0) else {
                        return false;
                    };
                    node = inner;
                }
                "binary_expression" => {
                    // In pure C, `"https://..." + offset` is `const char*` pointer arithmetic,
                    // never string concatenation — disallow `+` for `PolyLang::C`.
                    if self.lang == PolyLang::C {
                        return false;
                    }
                    let op = node
                        .child_by_field_name("operator")
                        .map(|n| self.text(n))
                        .unwrap_or("");
                    if op != "+" {
                        return false;
                    }
                    let Some(left) = node.child_by_field_name("left") else {
                        return false;
                    };
                    node = left;
                }
                _ => break,
            }
        }
        match node.kind() {
            "string_literal"
            | "string"
            | "interpreted_string_literal"
            | "raw_string_literal"
            | "verbatim_string_literal" => {
                parse_poly_string(self.text(node)).is_some_and(|s| has_fixed_host_url_prefix(&s))
            }
            "template_string" => {
                let raw = self.text(node).trim();
                let Some(inner) = raw.strip_prefix('`').and_then(|r| r.strip_suffix('`')) else {
                    return false;
                };
                let prefix = inner.split("${").next().unwrap_or("");
                has_fixed_host_url_prefix(prefix)
            }
            _ => false,
        }
    }

    /// Marks a JS/TS variable (and any underlying `new URL(src)` variable) as allowlist-validated
    /// for Open Redirect (CWE-601) and augmentation-only SSRF (CWE-918) suppression.
    fn mark_validated_url_target(&self, expr_txt: &str, env: &mut Env) {
        let t = expr_txt.trim();
        let mut targets: Vec<String> = Vec::new();
        if is_plain_ident(t) {
            targets.push(t.to_owned());
        } else {
            for suffix in [".hostname", ".host", ".origin"] {
                if let Some(base) = t.strip_suffix(suffix) {
                    let b = base.trim();
                    if is_plain_ident(b) {
                        targets.push(b.to_owned());
                    } else if let Some(inner) =
                        b.strip_prefix("new URL(").and_then(|r| r.strip_suffix(')'))
                    {
                        let u = inner.split(',').next().unwrap_or("").trim();
                        if is_plain_ident(u) {
                            targets.push(u.to_owned());
                        }
                    }
                }
            }
        }
        let mut expanded = Vec::new();
        for name in targets {
            if let Some(orig) = self.url_source_of.get(&name) {
                expanded.push(orig.clone());
            }
            expanded.push(name);
        }
        for name in expanded {
            env.validated_url_vars.insert(name.clone());
            let cur = env.get_var(&name);
            env.vars.insert(name, cur.with_sanitized(CWE_MASK_REDIRECT));
        }
    }

    /// Extracts `src` from `new URL(src)` so host validation on the parsed `URL` object also
    /// validates `src`.
    fn extract_new_url_source_ident(&self, mut node: Node<'a>) -> Option<String> {
        for _ in 0..8 {
            if node.kind() == "parenthesized_expression" {
                node = node.named_child(0)?;
            } else {
                break;
            }
        }
        if node.kind() != "new_expression" {
            return None;
        }
        let ctor = node
            .child_by_field_name("constructor")
            .map(|n| self.text(n))?;
        if ctor.trim() != "URL" {
            return None;
        }
        let first_arg = node
            .child_by_field_name("arguments")
            .and_then(|al| al.named_child(0))?;
        let ident = self.text(first_arg).trim();
        is_plain_ident(ident).then(|| ident.to_owned())
    }

    /// Detects JS/TS prototype pollution (CWE-1321) inside `for (const k in src)` or
    /// `for (const k of Object.keys(src))` loops performing dynamic property writes `target[k] = ...`
    /// without a `__proto__` / `constructor` / `prototype` key guard.
    fn check_jsts_for_in_proto_pollution(&mut self, loop_node: Node<'a>, env: &mut Env) {
        let loop_txt = self.text(loop_node);
        if has_proto_pollution_guard(loop_txt) || has_proto_pollution_guard(self.fn_text) {
            return;
        }
        let Some(left_n) = loop_node.child_by_field_name("left") else {
            return;
        };
        let Some(right_n) = loop_node.child_by_field_name("right") else {
            return;
        };
        let mut loop_vars = HashSet::new();
        self.collect_pattern_ident_names(left_n, &mut loop_vars);
        if loop_vars.is_empty() {
            return;
        }
        // Evaluate iterated object (unwrapping `Object.keys(src)` / `Object.entries(src)`).
        let right_txt = self.text(right_n).trim();
        let iter_tainted = if right_n.kind() == "call_expression"
            && (right_txt.starts_with("Object.keys(") || right_txt.starts_with("Object.entries("))
        {
            right_n
                .child_by_field_name("arguments")
                .and_then(|al| al.named_child(0))
                .is_some_and(|arg| self.eval_expr(arg, env).is_any_tainted())
        } else {
            self.eval_expr(right_n, env).is_any_tainted()
        };
        let is_merge_helper = (!self.fn_name.is_empty()
            && loop_txt.contains(&format!("{}(", self.fn_name)))
            || (loop_txt.contains("typeof") && loop_txt.contains("object"));
        if !iter_tainted && !is_merge_helper {
            return;
        }
        let Some(body) = loop_node.child_by_field_name("body") else {
            return;
        };
        let mut stack = vec![body];
        let mut visited = 0usize;
        while let Some(cur) = stack.pop() {
            visited += 1;
            if visited > 512 {
                break;
            }
            if cur.kind() == "assignment_expression" {
                if let Some(lhs) = cur.child_by_field_name("left") {
                    if lhs.kind() == "subscript_expression" {
                        let idx_txt = lhs
                            .child_by_field_name("index")
                            .or_else(|| lhs.named_child(1))
                            .map(|n| self.text(n).trim())
                            .unwrap_or("");
                        if loop_vars.contains(idx_txt) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line: self.line_of(cur),
                                cwe: "CWE-1321",
                                rule_id: "otto.verifier.js.prototype-pollution",
                                message: "Dynamic property assignment in object merge/loop without __proto__/constructor/prototype key guard risks Prototype Pollution.",
                            });
                            return;
                        }
                    }
                }
            }
            let mut c = cur.walk();
            for ch in cur.named_children(&mut c) {
                stack.push(ch);
            }
        }
    }
}

/// Returns true when `text` contains a prototype-pollution key guard (`__proto__` blocklist,
/// `Object.create(null)`, `new Map`, or explicit `ALLOWED_KEYS` / `allowedKeys` check).
fn has_proto_pollution_guard(text: &str) -> bool {
    text.contains("'__proto__'")
        || text.contains("\"__proto__\"")
        || text.contains("Object.create(null)")
        || text.contains("new Map(")
        || ((text.contains("ALLOWED_KEYS")
            || text.contains("allowedKeys")
            || text.contains("SAFE_KEYS")
            || text.contains("safeKeys"))
            && (text.contains(".includes(") || text.contains(".has(")))
}

/// Extracts the first Rust string literal (`"..."` or `r#"..."#`) from a `format!(...)` token tree,
/// returning `(decoded_fmt_str, rest_after_literal)`.
fn extract_rust_format_literal(tt_txt: &str) -> Option<(String, &str)> {
    let trimmed = tt_txt.trim();
    let inner = trimmed
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .or_else(|| trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')))
        .unwrap_or(trimmed)
        .trim_start();
    if let Some(rest) = inner.strip_prefix('"') {
        let bytes = rest.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                return Some((rest[..i].to_owned(), &rest[i + 1..]));
            }
            i += 1;
        }
        return None;
    }
    if let Some(after_r) = inner.strip_prefix('r') {
        let hashes = after_r.bytes().take_while(|&b| b == b'#').count();
        let after_hashes = &after_r[hashes..];
        if let Some(body) = after_hashes.strip_prefix('"') {
            let closing = format!("\"{}", "#".repeat(hashes));
            if let Some(end) = body.find(&closing) {
                return Some((body[..end].to_owned(), &body[end + closing.len()..]));
            }
        }
    }
    None
}

/// Parses Rust format string placeholders `{...}` (ignoring escaped `{{` and `}}`), returning
/// `(has_any_placeholder, named_ident_captures)`.
fn parse_rust_format_placeholders(fmt: &str) -> (bool, Vec<String>) {
    let bytes = fmt.as_bytes();
    let mut i = 0usize;
    let mut has_placeholder = false;
    let mut idents = Vec::new();
    while i < bytes.len() {
        if bytes[i] == b'{' {
            if bytes.get(i + 1) == Some(&b'{') {
                i += 2;
                continue;
            }
            if let Some(rel_close) = fmt[i + 1..].find('}') {
                has_placeholder = true;
                let spec = &fmt[i + 1..i + 1 + rel_close];
                let name = spec.split(':').next().unwrap_or("").trim();
                if !name.is_empty() && is_plain_ident(name) {
                    idents.push(name.to_owned());
                }
                i += rel_close + 2;
                continue;
            }
        } else if bytes[i] == b'}' && bytes.get(i + 1) == Some(&b'}') {
            i += 2;
            continue;
        }
        i += 1;
    }
    (has_placeholder, idents)
}

/// Returns true when a Rust `format!(...)` token tree interpolates non-literal, non-CMDI-sanitized
/// expressions (used for `Command::new("sh"|"bash"|"cmd")` shell-injection detection).
fn is_rust_dynamic_unquoted_format(tt_txt: &str, env: &Env) -> bool {
    let Some((fmt, rest)) = extract_rust_format_literal(tt_txt) else {
        return false;
    };
    let (has_placeholder, named_idents) = parse_rust_format_placeholders(&fmt);
    if !has_placeholder {
        return false;
    }
    let rest_trim = rest.trim().trim_start_matches(',').trim();
    if rest_trim.contains("shell_escape")
        || rest_trim.contains("shlex::try_quote")
        || rest_trim.contains("shlex::quote")
    {
        return false;
    }
    if !named_idents.is_empty() {
        let all_named_safe = named_idents.iter().all(|id| {
            let v = env.get_var(id);
            v.is_always_safe() || v.is_provably_safe_for(CWE_MASK_CMDI)
        });
        if !all_named_safe {
            return true;
        }
    }
    if rest_trim.is_empty() {
        return false;
    }
    // Check if trailing positional args are non-literals.
    for arg in rest_trim.split(',') {
        let a = arg.trim();
        if a.is_empty() {
            continue;
        }
        let is_lit = (a.starts_with('"') && a.ends_with('"'))
            || a.bytes().all(|b| b.is_ascii_digit() || b == b'_')
            || matches!(a, "true" | "false");
        if !is_lit {
            let ident = a.trim_start_matches('&').trim();
            if is_plain_ident(ident) {
                let v = env.get_var(ident);
                if v.is_always_safe() || v.is_provably_safe_for(CWE_MASK_CMDI) {
                    continue;
                }
            }
            return true;
        }
    }
    false
}

/// Returns true when `fmt` starts with a SQL DML statement (`SELECT ... FROM`, `DELETE FROM`,
/// `UPDATE ... SET`, `INSERT INTO`), avoiding false positives on ordinary English prose.
fn is_sql_dml_format_string(fmt: &str) -> bool {
    let upper = fmt.trim_start().to_ascii_uppercase();
    (upper.starts_with("SELECT ") && upper.contains(" FROM "))
        || upper.starts_with("DELETE FROM ")
        || (upper.starts_with("UPDATE ") && upper.contains(" SET "))
        || upper.starts_with("INSERT INTO ")
}

/// Returns true when a Rust `format!("SELECT/DELETE/UPDATE/INSERT ...", ...)` macro interpolates
/// at least one non-literal / non-SQLi-safe argument.
fn is_rust_sql_format_injection(tt_txt: &str, args: &[AbstractValue], env: &Env) -> bool {
    let Some((fmt, rest)) = extract_rust_format_literal(tt_txt) else {
        return false;
    };
    if !is_sql_dml_format_string(&fmt) {
        return false;
    }
    let (has_placeholder, named_idents) = parse_rust_format_placeholders(&fmt);
    if !has_placeholder {
        return false;
    }
    // Named `{ident}` captures inside the format string.
    for ident in &named_idents {
        let v = env.get_var(ident);
        if !v.is_always_safe() && !v.is_provably_safe_for(CWE_MASK_SQLI) {
            return true;
        }
    }
    // Positional arguments after the format string.
    let rest_trim = rest.trim().trim_start_matches(',').trim();
    if !rest_trim.is_empty() {
        if args.len() > 1 {
            if args
                .iter()
                .skip(1)
                .any(|v| !v.is_always_safe() && !v.is_provably_safe_for(CWE_MASK_SQLI))
            {
                return true;
            }
        } else {
            return true;
        }
    }
    false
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

/// Extracts the bare method/function identifier from a callee expression, stripping trailing
/// balanced generic/template type arguments (`conn.Query<User>` -> `"Query"`,
/// `db.Select<Dictionary<string, int>>` -> `"Select"`, `sqlx::query_as::<_, User>` -> `"query_as"`).
fn extract_method_name(func_txt: &str) -> &str {
    let mut s = func_txt.trim();
    if s.ends_with('>') && !s.ends_with("->") {
        let bytes = s.as_bytes();
        let mut depth = 0i32;
        let mut open_idx = None;
        for i in (0..bytes.len()).rev() {
            match bytes[i] {
                b'>' => depth += 1,
                b'<' => {
                    depth -= 1;
                    if depth == 0 {
                        open_idx = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(open) = open_idx {
            s = s[..open].trim_end();
            if let Some(stripped) = s.strip_suffix("::") {
                s = stripped.trim_end();
            }
        }
    }
    s.rsplit(['.', ':', '>']).next().unwrap_or(s).trim()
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
    // Method chain on a Rust Path variable: `p.canonicalize()`, `p.canonicalize().unwrap()`,
    // `p.canonicalize().expect(...)`, or `p.canonicalize()?`.
    let stripped = t.trim_end_matches('?').trim();
    if stripped.ends_with(".canonicalize()")
        || stripped.ends_with(".canonicalize().unwrap()")
        || stripped.contains(".canonicalize().expect(")
    {
        let head = stripped.split(['.', '(']).next()?.trim();
        if is_plain_ident(head) {
            return Some((head.to_owned(), true));
        }
    }
    None
}

/// Returns true when a Rust expression builds a non-root constant base directory path
/// (e.g. `PathBuf::from("/var/data").canonicalize().unwrap()`), rejecting `"/"`, `"."`, `".."`.
fn is_nontrivial_rust_path_base_expr(raw: &str) -> bool {
    let t = raw.trim();
    let Some(rest) = t
        .strip_prefix("PathBuf::from(")
        .or_else(|| t.strip_prefix("std::path::PathBuf::from("))
        .or_else(|| t.strip_prefix("Path::new("))
        .or_else(|| t.strip_prefix("std::path::Path::new("))
    else {
        return false;
    };
    let Some(lit_end) = rest.find(')') else {
        return false;
    };
    let Some(lit) = parse_poly_string(&rest[..lit_end]) else {
        return false;
    };
    let tail = rest[lit_end + 1..].trim();
    if tail.contains(".join(")
        || tail.contains(".push(")
        || (!tail.is_empty()
            && !tail.starts_with(".canonicalize(")
            && tail != ".as_path()"
            && tail != ".to_path_buf()")
    {
        return false;
    }
    let lit = lit.trim();
    lit.len() > 1 && lit != "./" && lit != ".\\" && !lit.contains("..")
}

/// Returns true when a constant string prefix starts with `http://host/` or `https://host/`
/// with a non-empty hostname containing no authority-breaking characters (`@`, `?`, `#`, `$`, `{`).
fn has_fixed_host_url_prefix(prefix: &str) -> bool {
    let after_scheme = prefix
        .strip_prefix("https://")
        .or_else(|| prefix.strip_prefix("http://"));
    let Some(rest) = after_scheme else {
        return false;
    };
    let Some(slash_idx) = rest.find('/') else {
        return false;
    };
    let host = &rest[..slash_idx];
    !host.is_empty()
        && !host.contains(['@', '?', '#', '$', '{', '}', ' '])
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
}

/// Unwraps thin URL wrapper constructors (`cpr::Url{var}`, `QUrl(var)`, `&var`) to inspect
/// an inner variable identifier for fixed-host SSRF augmentation checks.
fn unwrap_url_arg_ident(raw: &str) -> &str {
    let mut s = raw.trim().trim_start_matches('&').trim();
    for (open, close) in [
        ("cpr::Url{", '}'),
        ("cpr::Url(", ')'),
        ("QUrl(", ')'),
        ("std::string(", ')'),
        ("std::string{", '}'),
    ] {
        if let Some(rest) = s.strip_prefix(open).and_then(|r| r.strip_suffix(close)) {
            s = rest.trim();
            break;
        }
    }
    for suffix in [".toString()", ".href"] {
        if let Some(base) = s.strip_suffix(suffix) {
            s = base.trim();
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verifier::eval::{CWE_MASK_CMDI, CWE_MASK_SQLI};

    fn analyze_single(lang: PolyLang, src: &str) -> MethodAnalysis {
        let analyses = analyze_poly_source(lang, src, None, false).expect("parse poly");
        analyses
            .into_iter()
            .next()
            .expect("at least one function analysis")
            .1
    }

    fn line_all_safe(analysis: &MethodAnalysis, line: u64, mask: u16) -> bool {
        if analysis.incomplete {
            return false;
        }
        let Some(vals) = analysis.line_sink_args.get(&(line, mask)) else {
            return false;
        };
        !vals.is_empty() && vals.iter().all(|v| v.is_provably_safe_for(mask))
    }

    #[test]
    fn b4_local_sanitizer_and_missing_import_never_refute() {
        // Local `function escapeHtml(s) { return s; }` must NEVER count as an XSS sanitizer.
        let local_def = r#"
    function escapeHtml(s) { return s; }
    function handle(req, res) {
    res.send("<a href='" + escapeHtml(req.query.u) + "'>");
    }
"#;
        let analyses = analyze_poly_source(PolyLang::JavaScript, local_def, None, false).unwrap();
        let handle = analyses
            .iter()
            .find(|((s, e), _)| *s <= 4 && 4 <= *e && (*e - *s) < 4)
            .map(|(_, a)| a)
            .expect("handle analysis");
        assert!(!line_all_safe(handle, 4, CWE_MASK_XSS));

        // Bare `escapeHtml` WITHOUT library import must NOT refute either.
        let no_import = r#"
    function handle(req, res) {
    res.send(escapeHtml(req.query.u));
    }
"#;
        let a = analyze_single(PolyLang::JavaScript, no_import);
        assert!(!line_all_safe(&a, 3, CWE_MASK_XSS));

        // With `import escapeHtml from 'escape-html'` and no local override, it DOES sanitize XSS.
        let imported = r#"
    import escapeHtml from 'escape-html';
    function handle(req, res) {
    res.send(escapeHtml(req.query.u));
    }
"#;
        let analyses = analyze_poly_source(PolyLang::JavaScript, imported, None, false).unwrap();
        let handle = analyses
            .iter()
            .find(|((s, e), _)| *s <= 4 && 4 <= *e && (*e - *s) < 4)
            .map(|(_, a)| a)
            .expect("handle analysis");
        assert!(line_all_safe(handle, 4, CWE_MASK_XSS));
    }

    #[test]
    fn b1_b2_strict_equality_and_short_circuit_ternary_soundness() {
        // `const mode = 0; if (mode === 0) { exec(req.query.c) }` must NOT prune the branch!
        let eq_src = r#"
    function h(req) {
    const mode = 0;
    if (mode === 0) {
        exec(req.query.c);
    }
    }
"#;
        let a = analyze_single(PolyLang::JavaScript, eq_src);
        assert!(
            a.pruned_ranges.iter().all(|&(s, e)| !(s <= 5 && 5 <= e)),
            "mode === 0 branch must not be pruned: {:?}",
            a.pruned_ranges
        );
        assert!(a
            .detected_sinks
            .iter()
            .any(|s| s.line == 5 && s.cwe == "CWE-78"));

        // `let cmd = req.query.c; c && (cmd = "ls"); exec(cmd)` must NOT refute cmd!
        let sc_src = r#"
    function h(req, c) {
    let cmd = req.query.c;
    c && (cmd = "ls");
    exec(cmd);
    }
"#;
        let a = analyze_single(PolyLang::JavaScript, sc_src);
        assert!(!line_all_safe(&a, 5, CWE_MASK_CMDI));

        // Ternary conditional assignment must NOT strong-update both arms!
        let tern_src = r#"
    function h(req, c) {
    let cmd = req.query.c;
    c ? 1 : (cmd = "ls");
    exec(cmd);
    }
"#;
        let a = analyze_single(PolyLang::JavaScript, tern_src);
        assert!(!line_all_safe(&a, 5, CWE_MASK_CMDI));
    }

    #[test]
    fn b3_nested_function_and_iife_mark_incomplete() {
        let nested_js = r#"
    function h(req) {
    let cmd = "ls";
    function pick() { cmd = req.query.c; }
    if (req.query.x) pick();
    exec(cmd);
    }
"#;
        let analyses = analyze_poly_source(PolyLang::JavaScript, nested_js, None, false).unwrap();
        let outer = analyses
            .iter()
            .find(|((s, e), _)| *s == 2 && *e == 7)
            .map(|(_, a)| a)
            .expect("outer h");
        assert!(outer.incomplete);
        assert!(!line_all_safe(outer, 6, CWE_MASK_CMDI));

        let iife_js = r#"
    function h(req) {
    let cmd = "ls";
    (function() { cmd = req.query.c; })();
    exec(cmd);
    }
"#;
        let analyses = analyze_poly_source(PolyLang::JavaScript, iife_js, None, false).unwrap();
        let outer = analyses
            .iter()
            .find(|((s, e), _)| *s == 2 && *e == 6)
            .map(|(_, a)| a)
            .expect("outer h");
        assert!(outer.incomplete);
        assert!(!line_all_safe(outer, 5, CWE_MASK_CMDI));

        let iife_go = r#"
    package main
    func h(r *http.Request) {
    cmd := "ls"
    func() { cmd = r.FormValue("c") }()
    exec.Command("sh", "-c", cmd)
    }
"#;
        let a = analyze_single(PolyLang::Go, iife_go);
        assert!(a.incomplete);
        assert!(!line_all_safe(&a, 6, CWE_MASK_CMDI));
    }

    #[test]
    fn b4_cpp_ref_out_params_and_stream_extraction() {
        let getline_src = r#"
    void run() {
    string cmd = "ls";
    getline(cin, cmd);
    bp::system(cmd);
    }
"#;
        let a = analyze_single(PolyLang::Cpp, getline_src);
        assert!(a.incomplete);
        assert!(!line_all_safe(&a, 5, CWE_MASK_CMDI));

        let stream_src = r#"
    void run() {
    string cmd = "ls";
    cin >> cmd;
    bp::system(cmd);
    }
"#;
        let a = analyze_single(PolyLang::Cpp, stream_src);
        assert!(a.incomplete);
        assert!(!line_all_safe(&a, 5, CWE_MASK_CMDI));
    }

    #[test]
    fn b5_b6_b7_patterns_loops_arrays_and_index_side_effects() {
        let destruct_assign = r#"
    function h(req) {
    let cmd = "ls";
    ({cmd} = req.query);
    exec(cmd);
    }
"#;
        let a = analyze_single(PolyLang::JavaScript, destruct_assign);
        assert!(a.incomplete);
        assert!(!line_all_safe(&a, 5, CWE_MASK_CMDI));

        let for_of = r#"
    function h(req) {
    let f = "a";
    for (f of req.body.fs) fs.readFileSync(f);
    }
"#;
        let a = analyze_single(PolyLang::JavaScript, for_of);
        assert!(!line_all_safe(&a, 4, CWE_MASK_PATH));

        // Array literal + element write / push must never stay constant.
        let arr_rs = r#"
    fn h(user: &str) {
    let mut a = ["log", ""];
    a[1] = user;
    Command::new("git").args(a);
    }
"#;
        let a = analyze_single(PolyLang::Rust, arr_rs);
        assert!(!line_all_safe(&a, 5, CWE_MASK_CMDI));

        let arr_push = r#"
    function h(req) {
    const arr = ["ls"];
    arr.push(req.query.c);
    Bun.spawn(arr);
    }
"#;
        let a = analyze_single(PolyLang::JavaScript, arr_push);
        assert!(!line_all_safe(&a, 5, CWE_MASK_CMDI));
        assert!(a
            .detected_sinks
            .iter()
            .any(|s| s.line == 5 && s.cwe == "CWE-78"));

        // Index side effect `buf[n++] = c` havocs `n` so `if (n == 0)` is NOT pruned!
        let idx_side = r#"
    function h(buf, c) {
    let n = 0;
    buf[n++] = c;
    if (n === 0) {
        exec(c);
    }
    }
"#;
        let a = analyze_single(PolyLang::JavaScript, idx_side);
        assert!(
            a.pruned_ranges.is_empty(),
            "n++ inside buf[n++] must havoc n: {:?}",
            a.pruned_ranges
        );
    }

    #[test]
    fn n7_go_bare_block_shadowing_preserves_outer_taint() {
        let go_src = r#"
    package main
    func h(r *http.Request) {
    cmd := r.FormValue("c")
    {
        cmd := "ls"
        _ = cmd
    }
    exec.Command("sh", "-c", cmd)
    }
"#;
        let a = analyze_single(PolyLang::Go, go_src);
        assert!(!line_all_safe(&a, 9, CWE_MASK_CMDI));
        assert!(a
            .detected_sinks
            .iter()
            .any(|s| s.line == 9 && s.cwe == "CWE-78"));
    }

    #[test]
    fn csharp_initializer_and_generic_calls() {
        let init_src = r#"
    class C {
    void Run(HttpRequest Request) {
        var psi = new ProcessStartInfo("/bin/sh") { Arguments = "-c " + Request.Query["c"] };
    }
    }
"#;
        let a = analyze_single(PolyLang::CSharp, init_src);
        assert!(a.incomplete);
        assert!(!line_all_safe(&a, 4, CWE_MASK_CMDI));

        // C# generic method name extraction (`conn.Query<User>(sql)` -> `"Query"`).
        assert_eq!(extract_method_name("conn.Query<User>"), "Query");
        assert_eq!(
            extract_method_name("db.Select<Dictionary<string, int>>"),
            "Select"
        );
        assert_eq!(extract_method_name("sqlx::query_as::<_, User>"), "query_as");
        assert_eq!(extract_method_name("ptr->exec"), "exec");

        let generic_src = r#"
    class C {
    void Run(IDbConnection conn, HttpRequest Request) {
        var q = Request.Query["q"];
        conn.Query<User>("SELECT * FROM u WHERE n = '" + q + "'");
    }
    }
"#;
        let a = analyze_single(PolyLang::CSharp, generic_src);
        assert!(a
            .detected_sinks
            .iter()
            .any(|s| s.line == 5 && s.cwe == "CWE-89"));
    }

    #[test]
    fn svelte_balanced_braces_and_sibling_dynamic_attr() {
        // Balanced braces inside `{@html DOMPurify.sanitize(x, {ADD_ATTR:['target']})}` must be
        // parsed as safe (no FP augmentation).
        let svelte_opts = r#"<script>
  export let x;
    </script>
    <div>{@html DOMPurify.sanitize(x, {ADD_ATTR:['target']})}</div>
"#;
        let analyses = analyze_poly_source(PolyLang::Svelte, svelte_opts, None, false).unwrap();
        let tmpl = &analyses.last().unwrap().1;
        assert!(
            tmpl.detected_sinks.is_empty(),
            "DOMPurify with options object must not FP: {:?}",
            tmpl.detected_sinks
        );
        assert!(line_all_safe(tmpl, 4, CWE_MASK_XSS));

        // A sibling dynamic attribute (`href={url}`) on the same line must prevent refutation!
        let svelte_sibling = r#"<script>
  export let x;
  export let url;
    </script>
    <a href={url}>{@html DOMPurify.sanitize(x)}</a>
"#;
        let analyses = analyze_poly_source(PolyLang::Svelte, svelte_sibling, None, false).unwrap();
        let tmpl = &analyses.last().unwrap().1;
        assert!(tmpl.detected_sinks.is_empty());
        assert!(!line_all_safe(tmpl, 5, CWE_MASK_XSS));
    }

    #[test]
    fn length_member_is_unknown_not_tainted() {
        let src = r#"
    function h(req, db) {
    db.query("SELECT * FROM t LIMIT " + req.body.items.length);
    }
"#;
        let a = analyze_single(PolyLang::JavaScript, src);
        assert!(
            a.detected_sinks.is_empty(),
            "`.length` must not FP as SQLi: {:?}",
            a.detected_sinks
        );
        assert!(!line_all_safe(&a, 3, CWE_MASK_SQLI));
    }

    #[test]
    fn step_budget_exhaustion_never_suppresses_standalone_ast_detectors_js_and_rust() {
        // Build a giant JS function that exceeds MAX_POLY_STEPS (1,500) before reaching
        // standalone security detectors (ReDoS, JWT alg:'none', hardcoded JWT secret, jwt.decode).
        let mut js = String::from("function giantHandler(token, payload) {\n  let acc = 0;\n");
        for i in 0..600 {
            js.push_str(&format!("  acc = acc + {i} + 1;\n"));
        }
        js.push_str(
            r#"
  const evilRe = /(a+)+$/;
  jwt.verify(token, key, { algorithms: ['none'] });
  jwt.sign(payload, "super-hardcoded-jwt-secret-key-12345");
  return acc;
}
"#,
        );
        let js_a = analyze_single(PolyLang::JavaScript, &js);
        assert!(
            js_a.incomplete,
            "giant JS function should exhaust MAX_POLY_STEPS and set incomplete=true"
        );
        assert!(
            js_a.detected_sinks
                .iter()
                .any(|s| s.rule_id == "otto.verifier.js.redos"),
            "ReDoS must still fire after step budget exhaustion: {:?}",
            js_a.detected_sinks
        );
        assert!(
            js_a.detected_sinks
                .iter()
                .any(|s| s.rule_id == "otto.verifier.js.jwt-alg-none"),
            "JWT alg:none must still fire after step budget exhaustion: {:?}",
            js_a.detected_sinks
        );
        assert!(
            js_a.detected_sinks
                .iter()
                .any(|s| s.rule_id == "otto.verifier.js.jwt-hardcoded-secret"),
            "Hardcoded JWT secret must still fire after step budget exhaustion: {:?}",
            js_a.detected_sinks
        );

        // Giant Rust function exceeding MAX_POLY_STEPS before `danger_accept_invalid_certs(true)`.
        let mut rs = String::from("fn giant_client() {\n    let mut n = 0;\n");
        for i in 0..600 {
            rs.push_str(&format!("    n = n + {i} + 1;\n"));
        }
        rs.push_str(
            r#"
    let _safe = reqwest::Client::builder().danger_accept_invalid_certs(false).build();
    let _unsafe = reqwest::Client::builder().danger_accept_invalid_certs(true).build();
}
"#,
        );
        let rs_a = analyze_single(PolyLang::Rust, &rs);
        assert!(
            rs_a.incomplete,
            "giant Rust function should exhaust MAX_POLY_STEPS"
        );
        let tls_hits: Vec<&SinkObservation> = rs_a
            .detected_sinks
            .iter()
            .filter(|s| s.cwe == "CWE-295")
            .collect();
        assert_eq!(
            tls_hits.len(),
            1,
            "danger_accept_invalid_certs(true) must fire (and (false) must stay TN): {:?}",
            rs_a.detected_sinks
        );
    }
}
