//! Standalone AST detectors, Svelte template verifier, and format/path/URL
//! helpers extracted from `verifier::polyglot`.
//!
//! Keeps `polyglot.rs` focused on the core abstract-interpretation evaluator
//! while preserving identical detection and refutation semantics.

use std::collections::HashSet;

use tree_sitter::Node;

use super::eval::{
    parse_java_int, parse_java_string, AbstractValue, Env, MethodAnalysis, SinkObservation,
    CWE_MASK_CMDI, CWE_MASK_SQLI, CWE_MASK_XSS,
};
use super::polyglot::{
    collect_file_context, is_function_node, parse_poly, FileContext, PolyEvaluator, PolyLang,
    MAX_POLY_GUARD_DEPTH,
};
use super::FileMethodAnalyses;

/// Node cap for the linear standalone-detector fallback pass when abstract
/// interpretation exhausts `MAX_POLY_STEPS` or `MAX_POLY_EVAL_DEPTH`.
const MAX_STANDALONE_SCAN_NODES: usize = 60_000;

/// Deterministic Svelte verifier: analyzes `<script>` blocks using the TypeScript AST
/// engine and checks template `{@html expr}` sinks against sanitizers (`DOMPurify.sanitize`,
/// `sanitizeHtml`, constant literals).
pub(super) fn analyze_svelte_source(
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
            // Collect immutable top-level `const` bindings AND single-assigned Svelte reactive
            // `$: name = expr;` bindings (when `name` is not reassigned elsewhere in `<script>`
            // and not bound via `bind:` in the template). Mutable `let`/`var` bindings are NEVER
            // treated as Clean.
            let mut const_names: HashSet<String> = HashSet::new();
            let mut reactive_candidates: Vec<String> = Vec::new();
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
                } else if ch.kind() == "labeled_statement" {
                    let is_dollar = ch
                        .child_by_field_name("label")
                        .or_else(|| ch.named_child(0))
                        .and_then(|n| n.utf8_text(script_src.as_bytes()).ok())
                        .is_some_and(|l| l.trim() == "$");
                    if is_dollar {
                        let body = ch.child_by_field_name("body").or_else(|| ch.named_child(1));
                        let expr = body.and_then(|b| {
                            if b.kind() == "expression_statement" {
                                b.named_child(0)
                            } else {
                                Some(b)
                            }
                        });
                        if let Some(assign) = expr.filter(|e| e.kind() == "assignment_expression") {
                            if let Some(lhs) = assign.child_by_field_name("left") {
                                if lhs.kind() == "identifier" {
                                    if let Ok(id) = lhs.utf8_text(script_src.as_bytes()) {
                                        let id = id.trim();
                                        if is_plain_ident(id) {
                                            reactive_candidates.push(id.to_owned());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            for cand in reactive_candidates {
                // Only promote `$: cand = ...` when assigned exactly once in `<script>` and
                // never mutated via template `bind:` directives.
                let assigns_in_script = count_js_ident_writes(script_src, &cand);
                let bound_in_template = source.contains(&format!("bind:{cand}"))
                    || source.contains(&format!("={{{cand}}}"));
                if assigns_in_script == 1 && !bound_in_template {
                    const_names.insert(cand);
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

pub(super) fn src_hints_svelte(src: &str) -> bool {
    src.contains("@sveltejs/")
        || src.contains("$app/")
        || src.contains("$env/")
        || src.contains("from 'svelte")
        || src.contains("from \"svelte")
        || src.contains("sveltekit-")
}

pub(super) fn has_svelte_imports(imports: &HashSet<String>) -> bool {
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

impl<'a> PolyEvaluator<'a> {
    /// Evaluates a pure syntactic literal without mutating state or consuming
    /// abstract-interpretation step budget (used by the standalone fallback pass).
    pub(super) fn eval_literal_only(&self, node: Node<'a>, depth: u8) -> AbstractValue {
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

    pub(super) fn literal_arg_list(&self, arg_list: Option<Node<'a>>) -> Vec<AbstractValue> {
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
    pub(super) fn scan_standalone_sinks_fallback(&mut self, root: Node<'a>, skip_nested_fns: bool) {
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
                        if hit.cwe == "CWE-1321" && !frameworks::js_ts::sets_one_prototype(lhs) {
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
                        && !super::js_flow::reads_only_token_facts(self.fn_text, raw_call_txt)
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

    /// Returns true when a C# `object_creation_expression` constructs an `XmlDocument` with a
    /// non-null `XmlResolver` initializer (e.g. `new XmlDocument { XmlResolver = new XmlUrlResolver() }`).
    pub(super) fn is_unsafe_cs_xml_doc_ctor(&self, node: Node<'a>) -> bool {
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

    /// Detects JS/TS prototype pollution (CWE-1321) inside `for (const k in src)` or
    /// `for (const k of Object.keys(src))` loops performing dynamic property writes `target[k] = ...`
    /// without a `__proto__` / `constructor` / `prototype` key guard.
    pub(super) fn check_jsts_for_in_proto_pollution(&mut self, loop_node: Node<'a>, env: &mut Env) {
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
        // Writing back to the object the keys came from adds no key.
        let iterated = ["Object.keys(", "Object.entries("]
            .iter()
            .find_map(|call| right_txt.strip_prefix(call)?.strip_suffix(')'))
            .or(Some(right_txt));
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
                        if loop_vars.contains(idx_txt)
                            && self.merges_into_child(body, lhs, loop_txt)
                            && lhs.child_by_field_name("object").map(|o| self.text(o)) != iterated
                            && !self.is_behind_key_check(cur, loop_node, idx_txt, env)
                        {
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

impl<'a> PolyEvaluator<'a> {
    /// `write` in this loop runs only for keys that can't be `__proto__`.
    fn is_behind_key_check(
        &mut self,
        write: Node<'a>,
        loop_node: Node<'a>,
        key: &str,
        env: &mut Env,
    ) -> bool {
        let mut node = write;
        while node != loop_node {
            let Some(parent) = node.parent() else {
                return false;
            };
            // `if (/^pf_/.test(key)) out[key] = …`
            let inside = parent.kind() == "if_statement"
                && parent.child_by_field_name("consequence") == Some(node);
            let condition = parent.child_by_field_name("condition");
            if inside && condition.is_some_and(|test| self.checks_key(test, key, env)) {
                return true;
            }
            // `if (!FIELDS.includes(key)) continue;`
            let mut before = node.prev_named_sibling();
            while let Some(earlier) = before.filter(|_| parent.kind() == "statement_block") {
                if self.skips_other_keys(earlier, key, env) {
                    return true;
                }
                before = earlier.prev_named_sibling();
            }
            node = parent;
        }
        false
    }

    /// `if (!FIELDS.includes(key)) continue;`
    fn skips_other_keys(&mut self, statement: Node<'a>, key: &str, env: &mut Env) -> bool {
        if statement.kind() != "if_statement" {
            return false;
        }
        let leaves = statement
            .child_by_field_name("consequence")
            .map_or("", |body| {
                self.text(body).trim_start_matches(['{', ' ', '\n', '\t'])
            })
            .starts_with("continue");
        let negated = statement
            .child_by_field_name("condition")
            .and_then(|condition| condition.named_child(0))
            .filter(|test| test.kind() == "unary_expression" && self.text(*test).starts_with('!'))
            .and_then(|test| test.child_by_field_name("argument"));
        leaves && negated.is_some_and(|test| self.checks_key(test, key, env))
    }

    /// The condition holds only for keys that can't be `__proto__`: `/\d$/.test(key)`,
    /// `FIELDS.includes(key)`.
    fn checks_key(&mut self, condition: Node<'a>, key: &str, env: &mut Env) -> bool {
        let part = |name: &str| condition.child_by_field_name(name);
        match condition.kind() {
            "parenthesized_expression" => condition
                .named_child(0)
                .is_some_and(|inner| self.checks_key(inner, key, env)),
            "binary_expression" => {
                let (Some(left), Some(right)) = (part("left"), part("right")) else {
                    return false;
                };
                match part("operator").map_or("", |op| self.text(op)) {
                    "&&" => self.checks_key(left, key, env) || self.checks_key(right, key, env),
                    "||" => self.checks_key(left, key, env) && self.checks_key(right, key, env),
                    _ => false,
                }
            }
            "call_expression" => {
                let callee = part("function");
                let object = callee.and_then(|callee| callee.child_by_field_name("object"));
                let method = callee.and_then(|callee| callee.child_by_field_name("property"));
                let first = part("arguments").and_then(|args| args.named_child(0));
                let (Some(object), Some(method), Some(first)) = (object, method, first) else {
                    return false;
                };
                if self.text(first) != key {
                    return false;
                }
                match self.text(method) {
                    "test" => {
                        let text = self.text(object);
                        super::url_safety::regex_literal(text)
                            .or_else(|| self.file_ctx.patterns.get(text).map(String::as_str))
                            .is_some_and(super::js_url::excludes_prototype_keys)
                    }
                    "includes" | "has" => self.is_server_list(object, env),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// `merge(target[key], source[key])` next to the write `target[key] = …` (`lhs`). For the key
    /// `__proto__` the merge then writes into the prototype that all objects share. The write
    /// alone changes one object only.
    fn merges_into_child(&self, body: Node<'a>, lhs: Node<'a>, loop_txt: &str) -> bool {
        let mut nodes = vec![body];
        let mut at = 0;
        while at < nodes.len() && nodes.len() < 2048 {
            let node = nodes[at];
            nodes.extend(node.named_children(&mut node.walk()));
            at += 1;
        }
        // `target[key]`, and `old` after `const old = target[key]`.
        let mut names = vec![self.text(lhs)];
        for node in nodes.iter().filter(|n| n.kind() == "variable_declarator") {
            let value = node.child_by_field_name("value").map(|v| self.text(v));
            if value == Some(self.text(lhs)) {
                names.extend(node.child_by_field_name("name").map(|n| self.text(n)));
            }
        }
        let is_child = |arg: &Node<'a>| {
            let arg = self.text(*arg);
            names.iter().any(|name| {
                arg.strip_prefix(name)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
            })
        };
        nodes.iter().any(|call| {
            let callee = call.child_by_field_name("function");
            let Some((callee, args)) = callee.zip(call.child_by_field_name("arguments")) else {
                return false;
            };
            let callee = self.text(callee).rsplit('.').next().unwrap_or("");
            let args: Vec<Node<'a>> = args.named_children(&mut args.walk()).collect();
            if !self.fn_name.is_empty() && callee == self.fn_name {
                // This function returns a copy, so the prototype is only read.
                return args.iter().any(is_child) && !self.is_new_object(lhs, loop_txt);
            }
            // `Object.assign(target[key], { seen: true })` writes no key that somebody chose.
            let fixed = |arg: &Node<'a>| {
                let pair = |part: Node<'a>| {
                    let key = part.child_by_field_name("key");
                    part.kind() == "shorthand_property_identifier"
                        || key.is_some_and(|k| k.kind() != "computed_property_name")
                };
                arg.kind() == "object" && arg.named_children(&mut arg.walk()).all(pair)
            };
            if callee == "assign" && args.len() > 1 && args[1..].iter().all(fixed) {
                return false;
            }
            let callee = callee.to_ascii_lowercase();
            ["merge", "extend", "assign"]
                .iter()
                .any(|verb| callee.contains(verb))
                && args.first().is_some_and(is_child)
        })
    }

    /// `obj[first][second] = v` after `const [first, second] = path.split('.')`.
    pub(super) fn is_part_of_a_path(&self, outer: Node<'a>) -> bool {
        let Some(key) = outer.child_by_field_name("index").map(|n| self.text(n)) else {
            return false;
        };
        is_plain_ident(key)
            && self.fn_text.lines().any(|line| {
                let line = line.trim_start();
                let parts = line.strip_prefix("const [").or(line.strip_prefix("let ["));
                let Some((names, value)) = parts.and_then(|parts| parts.split_once("] = ")) else {
                    return false;
                };
                names.split(',').next() == Some(key)
                    && (value.contains(".split('.')") || value.contains(".split(\".\")"))
                    && !value.contains(".map(Number")
            })
            && !self.is_known_js_key(outer, key)
    }

    /// The key is looked up in a list, or a function around this one keeps the prototype out.
    fn is_known_js_key(&self, at: Node<'a>, key: &str) -> bool {
        if self.fn_text.contains(&format!(".includes({key})"))
            || self.fn_text.contains(&format!(".has({key})"))
        {
            return true;
        }
        let mut outer = None;
        let mut next = at.parent();
        while let Some(node) = next {
            if super::polyglot::is_function_node(node.kind()) {
                outer = Some(node);
            }
            next = node.parent();
        }
        outer.is_some_and(|function| has_proto_pollution_guard(self.text(function)))
    }

    /// `lhs` writes into this function's own `{}` or `{ ...first }`.
    fn is_new_object(&self, lhs: Node<'a>, loop_txt: &str) -> bool {
        let Some(base) = lhs.child_by_field_name("object") else {
            return false;
        };
        let name = self.text(base);
        if base.kind() != "identifier" {
            return false;
        }
        let whole = |text: &str, at: usize| {
            !text[..at].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.'))
        };
        let Some(loop_at) = self.fn_text.find(loop_txt) else {
            return false;
        };
        // The nearest `const out = {}`, `const out: Type = {}` or `const out = { ...first }`.
        let declared = ["const", "let", "var"]
            .iter()
            .flat_map(|word| {
                let start = format!("{word} {name}");
                self.fn_text[..loop_at]
                    .match_indices(&start)
                    .map(|(at, _)| at + start.len())
                    .collect::<Vec<_>>()
            })
            .filter(|at| self.fn_text[*at..].starts_with([' ', ':', '=']))
            .max();
        let Some((ty, value)) = declared.and_then(|at| self.fn_text[at..].split_once('=')) else {
            return false;
        };
        let ty = ty.trim();
        let is_new = (ty.is_empty() || (ty.starts_with(':') && !ty.contains([';', '\n'])))
            && value.trim_start().starts_with('{');
        let replaced = value
            .match_indices(name)
            .filter(|(at, _)| whole(value, *at))
            .any(|(at, _)| {
                let rest = value[at + name.len()..].trim_start();
                rest.starts_with('=') && !rest.starts_with("==") && !rest.starts_with("=>")
            });
        is_new && !replaced
    }
}

/// Returns true when `text` contains a prototype-pollution key guard (`__proto__` blocklist,
/// `Object.create(null)`, `new Map`, or explicit `ALLOWED_KEYS` / `allowedKeys` check).
pub(super) fn has_proto_pollution_guard(text: &str) -> bool {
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
pub(super) fn extract_rust_format_literal(tt_txt: &str) -> Option<(String, &str)> {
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
pub(super) fn parse_rust_format_placeholders(fmt: &str) -> (bool, Vec<String>) {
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
pub(super) fn is_rust_dynamic_unquoted_format(tt_txt: &str, env: &Env) -> bool {
    let Some((fmt, rest)) = extract_rust_format_literal(tt_txt) else {
        return false;
    };
    if super::rust_flow::is_posix_single_quoted_format(&fmt, tt_txt) {
        return false;
    }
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
pub(super) fn is_sql_dml_format_string(fmt: &str) -> bool {
    let upper = fmt.trim_start().to_ascii_uppercase();
    (upper.starts_with("SELECT ") && upper.contains(" FROM "))
        || upper.starts_with("DELETE FROM ")
        || (upper.starts_with("UPDATE ") && upper.contains(" SET "))
        || upper.starts_with("INSERT INTO ")
}

/// Returns true when a Rust `format!("SELECT/DELETE/UPDATE/INSERT ...", ...)` macro interpolates
/// at least one non-literal / non-SQLi-safe argument.
pub(super) fn is_rust_sql_format_injection(
    tt_txt: &str,
    args: &[AbstractValue],
    env: &Env,
) -> bool {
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

pub(super) fn parse_poly_string(raw: &str) -> Option<String> {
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
pub(super) fn extract_prefix_guard_target(txt: &str) -> Option<&str> {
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

pub(super) fn is_plain_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Counts identifier write assignments (`ident = ...`, excluding `==`/`===`/`=>`) in JS/TS code.
fn count_js_ident_writes(src: &str, ident: &str) -> usize {
    src.match_indices(ident)
        .filter(|(at, _)| {
            let before_ok = !src[..*at]
                .ends_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '.'));
            let after = src[*at + ident.len()..].trim_start();
            let is_write = after
                .strip_prefix('=')
                .is_some_and(|rest| !rest.starts_with(['=', '>']))
                || after.starts_with("+=")
                || after.starts_with("-=")
                || after.starts_with("++")
                || after.starts_with("--");
            before_ok && is_write
        })
        .count()
}

/// Extracts the bare method/function identifier from a callee expression, stripping trailing
/// balanced generic/template type arguments (`conn.Query<User>` -> `"Query"`,
/// `db.Select<Dictionary<string, int>>` -> `"Select"`, `sqlx::query_as::<_, User>` -> `"query_as"`).
pub(super) fn extract_method_name(func_txt: &str) -> &str {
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

pub(super) fn is_rust_shell_chain(func_txt: &str) -> bool {
    func_txt.contains("\"sh\"")
        || func_txt.contains("/sh\"")
        || func_txt.contains("\"bash\"")
        || func_txt.contains("/bash\"")
        || func_txt.contains("\"dash\"")
        || func_txt.contains("/dash\"")
        || func_txt.contains("\"zsh\"")
        || func_txt.contains("/zsh\"")
        || func_txt.contains("\"cmd\"")
        || func_txt.contains("\"cmd.exe\"")
        || func_txt.contains("cmd.exe\"")
        || func_txt.contains("\"powershell\"")
        || func_txt.contains("powershell.exe\"")
        || func_txt.contains("\"pwsh\"")
        || func_txt.contains("/pwsh\"")
        || func_txt.contains("\"-c\"")
        || func_txt.contains("\"/C\"")
        || func_txt.contains("\"/c\"")
}

/// Resolves the variable name from a prefix guard's target expression and reports whether
/// that target itself is canonicalized/normalized (either previously tracked in
/// `env.normalized_vars` or directly wrapped in an inline normalization call).
pub(super) fn resolve_normalized_target(target: &str, env: &Env) -> Option<(String, bool)> {
    let t = target.trim();
    if is_plain_ident(t) {
        return Some((t.to_owned(), env.normalized_vars.contains(t)));
    }
    // C++ `canonical.string()` / `canonical.native()` / `canonical.c_str()` on a normalized path.
    for suffix in [".string()", ".native()", ".c_str()", ".u8string()"] {
        if let Some(base) = t.strip_suffix(suffix) {
            let b = base.trim();
            if is_plain_ident(b) {
                return Some((b.to_owned(), env.normalized_vars.contains(b)));
            }
        }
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
/// (e.g. `PathBuf::from("/var/data").canonicalize().unwrap()` or `fs::canonicalize("/var/data")`),
/// rejecting `"/"`, `"."`, `".."`.
pub(super) fn is_nontrivial_rust_path_base_expr(raw: &str) -> bool {
    let t = raw.trim().trim_end_matches('?').trim();
    let Some(rest) = t
        .strip_prefix("PathBuf::from(")
        .or_else(|| t.strip_prefix("std::path::PathBuf::from("))
        .or_else(|| t.strip_prefix("Path::new("))
        .or_else(|| t.strip_prefix("std::path::Path::new("))
        .or_else(|| t.strip_prefix("fs::canonicalize("))
        .or_else(|| t.strip_prefix("std::fs::canonicalize("))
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
            && !tail.starts_with(".unwrap(")
            && !tail.starts_with(".expect(")
            && !tail.starts_with(".ok(")
            && !tail.starts_with(".ok_or(")
            && !tail.starts_with(".ok_or_else(")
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
pub(super) fn has_fixed_host_url_prefix(prefix: &str) -> bool {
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
pub(super) fn unwrap_url_arg_ident(raw: &str) -> &str {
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
