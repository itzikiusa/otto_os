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

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use tree_sitter::{Node, Parser, Tree};

use super::eval::{
    eval_binary, is_nontrivial_base_prefix, parse_java_int, simple_type_name, AbstractValue, Env,
    MethodAnalysis, SinkObservation, CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CODE,
    CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XXE,
};
use super::polyglot_detectors::{
    analyze_svelte_source, extract_method_name, extract_prefix_guard_target,
    has_fixed_host_url_prefix, has_proto_pollution_guard, has_svelte_imports,
    is_nontrivial_rust_path_base_expr, is_plain_ident, is_rust_dynamic_unquoted_format,
    is_rust_shell_chain, is_rust_sql_format_injection, parse_poly_string,
    resolve_normalized_target, src_hints_svelte, unwrap_url_arg_ident,
};
use super::FileMethodAnalyses;

mod c_flow;
mod c_free;
mod c_stmts;
mod calls;
mod cs_address;
mod cs_calls;
mod cs_flow;
mod cs_log;
mod cs_services;
mod cs_settings;
mod guards;
mod stmts;
mod sys_project;

pub(crate) use cs_flow::holds_own_copy;
pub(super) use sys_project::sys_cross_file_sinks;

const MAX_UNKNOWN_BRANCH_DEPTH: u8 = 4;
const MAX_POLY_EVAL_DEPTH: u16 = 160;
pub(super) const MAX_POLY_GUARD_DEPTH: u8 = 64;
const MAX_POLY_STEPS: u32 = 6_000;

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
                    || super::js_tls::mentions(src)
                    || super::js_ciphers::mentions(src)
                    || (src_hints_svelte(src) && frameworks::svelte::might_contain_svelte_sink(src))
            }
            Self::Svelte => {
                src.contains("{@html")
                    || frameworks::svelte::might_contain_svelte_sink(src)
                    || frameworks::js_ts::might_contain_jsts_sink(src)
            }
            Self::Rust => frameworks::rust::might_contain_rust_sink(src),
            Self::CSharp => frameworks::csharp::might_contain_cs_sink(src) || cs_log::mentions(src),
            Self::C | Self::Cpp => {
                frameworks::c_cpp::might_contain_c_sink(src)
                    || c_free::mentions(src)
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

pub(crate) fn parse_poly(lang: PolyLang, source: &str) -> Option<Tree> {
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

/// Evaluates a file without the project around it.
#[cfg(test)]
pub(crate) fn analyze_poly_source(
    lang: PolyLang,
    source: &str,
    only_lines: Option<&HashSet<u64>>,
    prefilter_fns: bool,
) -> Option<FileMethodAnalyses> {
    let home = (lang == PolyLang::Go).then(|| super::go_calls::GoHome::alone(source));
    analyze_poly_in(lang, source, only_lines, prefilter_fns, home)
}

/// Evaluates a file. `go` says where a Go file stands in its project.
pub(super) fn analyze_poly_in(
    lang: PolyLang,
    source: &str,
    only_lines: Option<&HashSet<u64>>,
    prefilter_fns: bool,
    go: Option<super::go_calls::GoHome>,
) -> Option<FileMethodAnalyses> {
    if lang == PolyLang::Zig {
        return Some(super::frameworks::zig::analyze_zig_framework_source(source));
    }
    if lang == PolyLang::Svelte {
        return Some(analyze_svelte_source(source, only_lines, prefilter_fns));
    }

    let tree = parse_poly(lang, source)?;
    let mut file_ctx = collect_file_context(lang, source, tree.root_node());
    file_ctx.go = go;
    let c_functions = if c_flow::is_c(lang) {
        c_flow::collect_c_functions(tree.root_node(), source)
    } else {
        HashMap::new()
    };
    if c_flow::is_c(lang) {
        file_ctx.c = c_flow::collect_c_file(
            tree.root_node(),
            source,
            &c_functions,
            &mut file_ctx.constants,
        );
    }
    // Build a sorted list of 1-based line numbers containing any sink token in ONE linear pass
    // over the file (O(N)), preventing quadratic rescans on deeply nested arrow functions.
    let sink_lines: Option<Vec<u64>> = if prefilter_fns && only_lines.is_none() {
        Some(super::frameworks::poly_sink_lines(lang, source))
    } else {
        None
    };
    let cs_methods = if lang == PolyLang::CSharp {
        cs_calls::collect_cs_methods(tree.root_node(), source)
    } else {
        HashMap::new()
    };
    if lang == PolyLang::CSharp {
        let lines = sink_lines.as_deref().unwrap_or_default();
        file_ctx.cs = cs_calls::collect_cs_file(tree.root_node(), source, &cs_methods, lines);
    }
    let linked = sink_lines
        .as_deref()
        .filter(|lines| !lines.is_empty())
        .map(|lines| super::flows::linked_functions(tree.root_node(), source, lines))
        .unwrap_or_default();
    let scope = Scope {
        only_lines,
        sink_lines: sink_lines.as_deref(),
        linked: &linked,
        c_functions: &c_functions,
        cs_methods: &cs_methods,
    };
    let mut results = Vec::new();
    for _ in 0..super::flows::MAX_ROUNDS {
        results = analyze_poly_tree(lang, source, &tree, &file_ctx, &scope);
        if !file_ctx.flows.take_changed() {
            break;
        }
    }
    if matches!(
        lang,
        PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx
    ) && only_lines.is_none()
    {
        results.extend(super::js_tls::check(tree.root_node(), source));
        results.extend(super::js_ciphers::check(tree.root_node(), source));
    }
    Some(results)
}

/// Which functions of a file to evaluate.
struct Scope<'s, 't> {
    only_lines: Option<&'s HashSet<u64>>,
    /// Lines that hold a sink word. `None` evaluates every function.
    sink_lines: Option<&'s [u64]>,
    /// First lines of functions that call, or are called by, one with a sink.
    linked: &'s HashSet<u64>,
    c_functions: &'s c_flow::CFunctions<'t>,
    cs_methods: &'s cs_calls::CsMethods<'t>,
}

/// Evaluates every function of the file that may matter, and the top level of a script.
fn analyze_poly_tree(
    lang: PolyLang,
    source: &str,
    tree: &Tree,
    file_ctx: &FileContext,
    scope: &Scope<'_, '_>,
) -> FileMethodAnalyses {
    let prefilter_fns = scope.sink_lines.is_some();
    let (c_functions, cs_methods) = (scope.c_functions, scope.cs_methods);
    let givers = c_free::givers(c_functions, source);
    let mut results = Vec::new();
    let mut stack = vec![tree.root_node()];
    let mut found_fn = false;

    while let Some(node) = stack.pop() {
        if lang == PolyLang::Rust
            && super::rust_flow::is_rust_cfg_test_item(node, source.as_bytes())
        {
            continue;
        }
        if is_function_node(node.kind()) {
            found_fn = true;
            let start = node.start_position().row as u64 + 1;
            let end = node.end_position().row as u64 + 1;
            let should_analyze = match scope.only_lines {
                Some(lines) => lines.iter().any(|&l| l >= start && l <= end),
                None => match scope.sink_lines {
                    Some(sl) => {
                        let i = sl.partition_point(|&l| l < start);
                        sl.get(i).is_some_and(|&l| l <= end)
                            || scope.linked.contains(&start)
                            || (!sl.is_empty() && file_ctx.c.starts_flows(node, source))
                            || file_ctx.cs.calls_reaching(node, source)
                    }
                    None => true,
                },
            };
            if should_analyze {
                let mut ev = PolyEvaluator::new(lang, source, 0, file_ctx);
                ev.c = c_flow::CState::with_functions(c_functions);
                ev.cs = cs_flow::CsState::with_methods(cs_methods);
                let analysis = ev.analyze_fn(node);
                results.push(((start, end), analysis));
            }
            if c_flow::is_c(lang)
                && (should_analyze || scope.only_lines.is_none())
                && node.kind() == "function_definition"
                && node.utf8_text(source.as_bytes()).is_ok_and(|text| {
                    c_free::mentions(text) || givers.iter().any(|name| text.contains(name))
                })
            {
                let found = c_free::check(node, source, c_functions);
                match results.last_mut() {
                    Some((_, analysis)) if should_analyze => analysis.detected_sinks.extend(found),
                    _ if found.is_empty() => {}
                    _ => results.push((
                        (start, end),
                        MethodAnalysis {
                            detected_sinks: found,
                            incomplete: true,
                            ..MethodAnalysis::default()
                        },
                    )),
                }
            }
        }
        let mut cursor = node.walk();
        for ch in node.named_children(&mut cursor) {
            stack.push(ch);
        }
    }

    if !cs_methods.is_empty() {
        cs_calls::apply_helper_runs(&mut results, cs_methods, tree.root_node(), source);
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
        let should_top = match scope.only_lines {
            Some(lines) => !found_fn || lines.iter().any(|&l| l >= start && l <= end),
            None if prefilter_fns => lang.might_contain_sink(source),
            None => true,
        };
        if should_top {
            let ev = PolyEvaluator::new(lang, source, 0, file_ctx);
            let analysis = ev.analyze_block(root_node);
            results.push(((start, end), analysis));
        }
    }

    results
}

/// Per-file metadata collected in a single linear AST pass before analyzing any function.
#[derive(Default)]
pub(super) struct FileContext {
    /// Function / method names defined anywhere in this file (never credited as sanitizers).
    pub(super) defined_fns: HashSet<String>,
    /// Imported / required JS/TS module specifiers (lowercased).
    pub(super) imports: HashSet<String>,
    /// Cached once per file: true iff JS/TS imports reference Svelte / SvelteKit packages.
    pub(super) has_svelte_imports: bool,
    /// Cached once per Go file: true iff the file imports `"text/template"`.
    pub(super) go_imports_text_template: bool,
    /// Go struct field names that every struct in the file declares as a number, bool or time,
    /// which cannot carry an injection payload.
    pub(super) go_scalar_fields: HashSet<String>,
    /// Top-level `const` names bound to a string literal.
    pub(super) constants: HashMap<String, String>,
    /// Variables bound to one compiled regular expression.
    pub(super) patterns: HashMap<String, String>,
    /// Functions that return one check of their argument, and what passing it proves.
    pub(super) checks: HashMap<String, u32>,
    c: c_flow::CFile,
    /// Functions that only return their escaped argument, and what the result is safe for.
    pub(super) escapers: HashMap<String, u32>,
    pub(super) flows: super::flows::Flows,
    /// JS/TS variables bound to a known package or one of its functions.
    pub(super) js_modules: HashMap<String, String>,
    /// JS/TS names imported from a package or file that is not a file system library.
    pub(super) js_foreign_names: HashSet<String>,
    /// Go import aliases and the package names they stand for.
    pub(super) go_aliases: HashMap<String, String>,
    /// Go variables of the package that hold a library function: `var symlink = os.Symlink`.
    pub(super) go_functions: HashMap<String, String>,
    /// Rust `use ...::{Path as AxPath}` / `type Alias = ...` type aliases for extractor resolution.
    pub(super) rust_type_aliases: HashMap<String, String>,
    /// Where a Go file stands in its project.
    pub(super) go: Option<super::go_calls::GoHome>,
    cs: cs_calls::CsFile,
}

/// `const API = "https://…"` at the top of a Go, JS/TS or Rust file.
fn collect_constants(lang: PolyLang, source: &str, root: Node<'_>) -> HashMap<String, String> {
    let bytes = source.as_bytes();
    let text = |n: Node<'_>| n.utf8_text(bytes).unwrap_or("").to_owned();
    let mut found = HashMap::new();
    let mut stack: Vec<Node<'_>> = root.named_children(&mut root.walk()).collect();
    while let Some(node) = stack.pop() {
        match node.kind() {
            "export_statement" | "const_declaration" => {
                stack.extend(node.named_children(&mut node.walk()));
            }
            "lexical_declaration" if text(node).starts_with("const") => {
                stack.extend(node.named_children(&mut node.walk()));
            }
            "variable_declarator" | "const_spec" | "const_item" => {
                let (Some(name), Some(value)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("value"),
                ) else {
                    continue;
                };
                let value = match value.kind() {
                    "expression_list" if value.named_child_count() == 1 => {
                        value.named_child(0).unwrap_or(value)
                    }
                    _ => value,
                };
                let literal = match lang {
                    PolyLang::Rust => value.kind() == "string_literal",
                    _ => matches!(
                        value.kind(),
                        "string" | "interpreted_string_literal" | "raw_string_literal"
                    ),
                };
                if literal {
                    if let Some(s) = parse_poly_string(&text(value)) {
                        found.insert(text(name), s);
                    }
                }
            }
            _ => {}
        }
    }
    found
}

/// `func encode(s string) ([]byte, error) { return json.Marshal(s) }`: its name, and what the
/// result is safe for. The mask is 0 for any other function, so a second one with this name counts.
fn go_escaper(node: Node<'_>, source: &str) -> Option<(String, u32)> {
    let text = |n: Node<'_>| source.get(n.byte_range()).unwrap_or("").trim();
    let name = text(node.child_by_field_name("name")?).to_owned();
    let mask = || {
        let param = node.child_by_field_name("parameters")?.named_child(0)?;
        let body = text(node.child_by_field_name("body")?);
        let call = body.strip_prefix('{')?.strip_suffix('}')?.trim();
        let (callee, arg) = call.strip_prefix("return ")?.split_once('(')?;
        (arg.strip_suffix(')')? == text(param.child_by_field_name("name")?))
            .then(|| super::frameworks::go::go_sanitizer_mask(callee, ""))?
    };
    let mask = mask().unwrap_or(0);
    Some((name, mask))
}

/// Resolves a Rust parameter type's leading identifier through file-level `use ... as Alias`
/// and `type Alias = ...` mappings (e.g. `AxPath<String>` -> `axum::extract::Path<String>`).
pub(super) fn resolve_rust_param_type<'b>(
    aliases: &HashMap<String, String>,
    param_ty: &'b str,
) -> std::borrow::Cow<'b, str> {
    if aliases.is_empty() {
        return std::borrow::Cow::Borrowed(param_ty);
    }
    let trimmed = param_ty.trim();
    let stripped = trimmed
        .trim_start_matches('&')
        .trim_start()
        .strip_prefix("mut ")
        .map(str::trim_start)
        .unwrap_or_else(|| trimmed.trim_start_matches('&').trim_start());
    let (head, rest) = match stripped.find('<') {
        Some(idx) => (&stripped[..idx], &stripped[idx..]),
        None => (stripped, ""),
    };
    let head = head.trim();
    if let Some(target) = aliases.get(head) {
        std::borrow::Cow::Owned(format!("{target}{rest}"))
    } else {
        std::borrow::Cow::Borrowed(param_ty)
    }
}

/// The text of a SQL statement.
fn is_sql_text(value: &AbstractValue) -> bool {
    let AbstractValue::ConstStr(text) = value else {
        return false;
    };
    let first = text.split_whitespace().next().unwrap_or("");
    ["select", "insert", "update", "delete", "with", "replace"]
        .iter()
        .any(|verb| first.eq_ignore_ascii_case(verb))
}

pub(super) fn collect_file_context(lang: PolyLang, source: &str, root: Node<'_>) -> FileContext {
    let mut ctx = FileContext {
        go_imports_text_template: lang == PolyLang::Go
            && super::frameworks::go::go_imports_text_template(source),
        constants: collect_constants(lang, source, root),
        js_modules: match lang {
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                super::js_flow::module_aliases(source, root)
            }
            _ => HashMap::new(),
        },
        patterns: super::url_safety::compiled_patterns(source),
        ..FileContext::default()
    };
    let is_jsts = matches!(
        lang,
        PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
    );
    let bytes = source.as_bytes();
    let mut stack = vec![root];
    let mut visited = 0usize;
    let mut go_text_fields: HashSet<&str> = HashSet::new();
    while let Some(node) = stack.pop() {
        visited += 1;
        if visited > 16_384 {
            break;
        }
        if (is_jsts && matches!(node.kind(), "variable_declarator" | "function_declaration"))
            || (lang == PolyLang::Go && node.kind() == "function_declaration")
        {
            if let Some((name, mask)) =
                super::url_safety::check_function(node, source, &ctx.patterns)
            {
                // Two functions with one name: only what both prove.
                *ctx.checks.entry(name).or_insert(mask) &= mask;
            }
        }
        if is_jsts && matches!(node.kind(), "variable_declarator" | "function_declaration") {
            if let Some(name) = super::js_flow::html_escaper(node, source, &ctx.patterns) {
                ctx.escapers.insert(name, super::eval::CWE_MASK_XSS);
            }
        }
        if lang == PolyLang::Go && node.kind() == "function_declaration" {
            if let Some((name, mask)) = go_escaper(node, source) {
                *ctx.escapers.entry(name).or_insert(mask) &= mask;
            }
        }
        if is_function_node(node.kind()) {
            if let Some(name) = super::flows::flow_key(lang, node, source) {
                *ctx.flows.definitions.entry(name).or_insert(0) += 1;
            }
        }
        match node.kind() {
            "use_as_clause" if lang == PolyLang::Rust => {
                let target = node
                    .child_by_field_name("path")
                    .and_then(|n| n.utf8_text(bytes).ok())
                    .map(str::trim)
                    .unwrap_or("");
                let alias = node
                    .child_by_field_name("alias")
                    .and_then(|n| n.utf8_text(bytes).ok())
                    .map(str::trim)
                    .unwrap_or("");
                if is_plain_ident(alias) && !target.is_empty() {
                    let mut prefix_parts = Vec::new();
                    let mut cur = node.parent();
                    while let Some(p) = cur {
                        if p.kind() == "scoped_use_list" {
                            if let Some(pp) = p
                                .child_by_field_name("path")
                                .and_then(|n| n.utf8_text(bytes).ok())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                prefix_parts.push(pp);
                            }
                        }
                        cur = p.parent();
                    }
                    prefix_parts.reverse();
                    let full = if prefix_parts.is_empty() {
                        target.to_owned()
                    } else {
                        format!("{}::{target}", prefix_parts.join("::"))
                    };
                    ctx.rust_type_aliases.insert(alias.to_owned(), full);
                }
            }
            "type_item" if lang == PolyLang::Rust => {
                let alias = node
                    .child_by_field_name("name")
                    .and_then(|n| n.utf8_text(bytes).ok())
                    .map(str::trim)
                    .unwrap_or("");
                let target = node
                    .child_by_field_name("type")
                    .and_then(|n| n.utf8_text(bytes).ok())
                    .map(str::trim)
                    .unwrap_or("");
                let target_head = target.split('<').next().unwrap_or("").trim();
                if is_plain_ident(alias) && !target_head.is_empty() {
                    ctx.rust_type_aliases
                        .insert(alias.to_owned(), target_head.to_owned());
                }
            }
            "import_spec" if lang == PolyLang::Go => {
                let part = |field| {
                    let node: Node<'_> = node.child_by_field_name(field)?;
                    node.utf8_text(bytes).ok()
                };
                if let (Some(alias), Some(path)) = (part("name"), part("path")) {
                    let is_version = |s: &str| {
                        s.strip_prefix('v')
                            .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
                    };
                    let package = path
                        .trim_matches(['"', '`'])
                        .rsplit('/')
                        .find(|s| !is_version(s))
                        .map(|s| s.split('.').next().unwrap_or(s));
                    if let Some(package) = package.filter(|p| *p != alias) {
                        ctx.go_aliases.insert(alias.to_owned(), package.to_owned());
                    }
                }
            }
            "var_spec" if lang == PolyLang::Go => {
                ctx.go_functions
                    .extend(super::go_safety::library_function(node, source));
            }
            "field_declaration" if lang == PolyLang::Go => {
                let ty = node
                    .child_by_field_name("type")
                    .and_then(|n| n.utf8_text(bytes).ok())
                    .unwrap_or("");
                let scalar = super::frameworks::go::is_go_scalar_type(ty);
                let mut nc = node.walk();
                for name in node.children_by_field_name("name", &mut nc) {
                    let Ok(name) = name.utf8_text(bytes) else {
                        continue;
                    };
                    if scalar {
                        ctx.go_scalar_fields.insert(name.to_owned());
                    } else {
                        go_text_fields.insert(name);
                    }
                }
            }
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
                            if !super::js_flow::touches_files(&spec) {
                                super::js_flow::imported_names(
                                    source,
                                    node,
                                    &mut ctx.js_foreign_names,
                                );
                            }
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
    if visited > 16_384 {
        // Unread declarations may give the same field a text type.
        ctx.go_scalar_fields.clear();
    }
    ctx.go_scalar_fields
        .retain(|name| !go_text_fields.contains(name.as_str()));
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

pub(super) fn is_function_node(kind: &str) -> bool {
    matches!(
        kind,
        "function_declaration"
            | "method_declaration"
            | "function_definition"
            | "function_item"
            | "arrow_function"
            | "function_expression"
            | "method_definition"
            | "func_literal"
            | "closure_expression"
            | "lambda_expression"
            | "anonymous_method_expression"
            | "local_function_statement"
            | "generator_function"
            | "generator_function_declaration"
    )
}

/// One arm of a `switch` / `match` / `select`.
fn is_switch_arm(kind: &str) -> bool {
    matches!(
        kind,
        "switch_case"
            | "switch_default"
            | "switch_section"
            | "expression_case"
            | "type_case"
            | "default_case"
            | "communication_case"
            | "case_statement"
            | "match_arm"
    )
}

fn is_statement_node(kind: &str) -> bool {
    kind.ends_with("_statement")
        || kind.ends_with("_declaration")
        || matches!(
            kind,
            "block" | "statement_block" | "statement_list" | "declaration"
        )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FlowAction {
    Continue,
    Break,
    Return,
}

pub(super) struct PolyEvaluator<'a> {
    pub(super) lang: PolyLang,
    pub(super) source: &'a str,
    line_offset: u64,
    pub(super) file_ctx: &'a FileContext,
    branch_depth: u8,
    eval_depth: u16,
    in_loop_depth: u8,
    steps: u32,
    pub(super) budget_exhausted: bool,
    pub(super) analysis: MethodAnalysis,
    /// Tracks C# local `XmlDocument` variables configured with an active `XmlResolver` (XXE).
    unsafe_xml_docs: HashSet<String>,
    /// Tracks local/field/parameter simple type names (e.g. C# `BinaryFormatter`, `RestClient`).
    pub(super) var_types: HashMap<String, String>,
    /// Tracks unconditional non-root Rust base path variables (e.g. `PathBuf::from("/var/data").canonicalize().unwrap()`).
    safe_path_bases: HashSet<String>,
    /// Tracks unconditional fixed-host URL variables (augmentation-only SSRF exemption; never refutes Stage-1).
    fixed_host_url_vars: HashSet<String>,
    /// Enclosing function source text (used for guard/verification context checks).
    pub(super) fn_text: &'a str,
    /// Enclosing function name (used to detect recursive JS/TS deep-merge helpers).
    pub(super) fn_name: &'a str,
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
    c: c_flow::CState<'a>,
    cs: cs_flow::CsState<'a>,
    /// The call being checked makes Go send a `text/plain` response.
    plain_first_write: bool,
    /// Name and type of a Go method's receiver.
    pub(super) receiver: Option<(String, String)>,
    /// The function being evaluated, while what it returns does not depend on its caller.
    pub(super) flow_name: Option<String>,
    /// The JavaScript function being evaluated for a call that passes input to it.
    pub(super) answering: Option<String>,
    pub(super) closure_depth: u8,
    /// Every parameter counts as input, to learn whether the function returns one.
    pub(super) probing: bool,
    /// The code being read is the handler of an MCP tool.
    pub(super) tool_input: bool,
    /// When `Some`, records calls whose arguments carry unprotected taint for cross-file propagation.
    taint_calls: Option<Vec<sys_project::TaintCall>>,
    /// AST-verified cross-file Rust summaries for the active crate (when run via `sys_project`).
    pub(super) rust_crate_summaries: Option<std::sync::Arc<sys_project::RustCrateSummaries>>,
    /// Root-relative path of the file being evaluated (used to resolve `super::` Rust calls).
    pub(super) caller_rel: &'a str,
}

impl<'a> PolyEvaluator<'a> {
    pub(super) fn new(
        lang: PolyLang,
        source: &'a str,
        line_offset: u64,
        file_ctx: &'a FileContext,
    ) -> Self {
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
            c: c_flow::CState::default(),
            cs: cs_flow::CsState::default(),
            plain_first_write: false,
            receiver: None,
            flow_name: None,
            answering: None,
            closure_depth: 0,
            tool_input: false,
            probing: false,
            taint_calls: None,
            rust_crate_summaries: None,
            caller_rel: "",
        }
    }

    pub(super) fn analyze_fn(self, fn_node: Node<'a>) -> MethodAnalysis {
        self.analyze_fn_with_env(fn_node, Env::default())
    }

    /// Evaluates `fn_node` with externally propagated tainted parameters, recording any
    /// further tainted calls made inside the body for multi-hop cross-file propagation.
    fn analyze_fn_with_seeded_params(
        mut self,
        fn_node: Node<'a>,
        seeded_params: HashMap<String, AbstractValue>,
    ) -> (MethodAnalysis, Vec<sys_project::TaintCall>) {
        self.taint_calls = Some(Vec::new());
        self.fn_text = self.text(fn_node);
        self.fn_name = fn_node
            .child_by_field_name("name")
            .map(|n| self.text(n))
            .unwrap_or("");
        let mut env = Env::default();
        self.seed_params(fn_node, &mut env);
        self.seed_flows(fn_node, &mut env);
        if self.lang == PolyLang::Rust {
            self.seed_warp_handler(fn_node, &mut env);
            self.seed_rust_route_handler(fn_node, &mut env);
        }
        self.seed_constants(fn_node, &mut env);
        if self.lang == PolyLang::CSharp {
            self.seed_cs_fields(fn_node, &mut env);
        }
        if self.is_c() {
            self.seed_c_function(fn_node, &mut env);
        }
        for (k, v) in seeded_params {
            env.vars.insert(k, v);
        }
        if let Some(body) = fn_node.child_by_field_name("body") {
            self.exec_fn_body(body, &mut env);
        }
        self.flush_pending_rust_sql_sinks();
        let calls = self.taint_calls.take().unwrap_or_default();
        (self.analysis, calls)
    }

    pub(super) fn analyze_fn_with_env(mut self, fn_node: Node<'a>, mut env: Env) -> MethodAnalysis {
        self.fn_text = self.text(fn_node);
        self.fn_name = fn_node
            .child_by_field_name("name")
            .map(|n| self.text(n))
            .unwrap_or("");
        self.seed_params(fn_node, &mut env);
        self.seed_flows(fn_node, &mut env);
        if self.is_js() {
            self.seed_js_message(fn_node, &mut env);
            self.seed_js_callback(fn_node, &mut env);
            self.seed_angular_inputs(fn_node, &mut env);
        }
        if self.lang == PolyLang::Rust {
            self.seed_warp_handler(fn_node, &mut env);
            self.seed_rust_route_handler(fn_node, &mut env);
            self.check_rust_weak_random(fn_node);
        }
        self.seed_constants(fn_node, &mut env);
        if self.lang == PolyLang::CSharp {
            self.seed_cs_fields(fn_node, &mut env);
            self.check_cs_randoms(fn_node);
            self.check_cs_settings(fn_node);
        }
        if self.is_c() {
            self.seed_c_function(fn_node, &mut env);
            self.check_c_weak_random(fn_node);
        }
        if let Some(body) = fn_node.child_by_field_name("body") {
            self.exec_fn_body(body, &mut env);
            if self.lang == PolyLang::Go {
                self.check_go_redirect_guard(fn_node, &env);
                self.check_go_cookies(fn_node);
                self.check_go_template_text(fn_node);
                self.check_go_secrets(fn_node);
            }
            if self.is_js() {
                self.check_js_redirect_rule(fn_node);
            }
            self.check_folder_escapes(fn_node);
            if self.budget_exhausted {
                self.analysis.out_of_budget = true;
                self.scan_standalone_sinks_fallback(body, true);
            }
        }
        self.flush_pending_rust_sql_sinks();
        self.analysis
    }

    /// Makes the file's string constants known, except where a parameter hides one.
    fn seed_constants(&self, fn_node: Node<'a>, env: &mut Env) {
        if self.file_ctx.constants.is_empty() {
            return;
        }
        let mut params = HashSet::new();
        for field in ["parameters", "parameter", "declarator", "receiver"] {
            if let Some(n) = fn_node.child_by_field_name(field) {
                self.collect_pattern_ident_names(n, &mut params);
            }
        }
        for (name, value) in &self.file_ctx.constants {
            if self.fn_text.contains(name.as_str())
                && !params.contains(name)
                && !env.vars.contains_key(name)
            {
                env.vars
                    .insert(name.clone(), AbstractValue::ConstStr(value.clone()));
            }
        }
    }

    /// Runs a function body, which is a block or (arrows, lambdas, closures, C# `=>` members) a
    /// single expression.
    fn exec_fn_body(&mut self, body: Node<'a>, env: &mut Env) {
        let expr = if body.kind() == "arrow_expression_clause" {
            body.named_child(0).unwrap_or(body)
        } else {
            body
        };
        if is_statement_node(expr.kind()) {
            let _ = self.exec_stmt(expr, env);
        } else {
            self.mark_line(expr);
            let value = self.eval_expr(expr, env);
            self.note_return(&value);
        }
    }

    /// Checks a closure / callback body with the values it captures at this point. It may run
    /// later, never, or many times, so nothing it does strong-updates the caller, and the
    /// enclosing function can no longer refute findings.
    fn exec_closure(&mut self, node: Node<'a>, env: &mut Env) {
        self.analysis.incomplete = true;
        self.havoc_poly_assigned_vars(node, env);
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let mut inner = env.clone();
        let var_types = self.var_types.clone();
        let safe_path_bases = self.safe_path_bases.clone();
        let fixed_host_url_vars = self.fixed_host_url_vars.clone();
        let tool_input = self.tool_input;
        let mut params = HashSet::new();
        for field in ["parameters", "parameter", "declarator"] {
            if let Some(n) = node.child_by_field_name(field) {
                self.collect_pattern_ident_names(n, &mut params);
            }
        }
        for name in params {
            inner.normalized_vars.remove(&name);
            inner.validated_url_vars.remove(&name);
            inner.plain_responses.remove(&name);
            self.safe_path_bases.remove(&name);
            self.fixed_host_url_vars.remove(&name);
            self.var_types.remove(&name);
            inner.vars.insert(name, AbstractValue::Unknown);
        }
        self.seed_params(node, &mut inner);
        if self.is_js() {
            self.seed_js_message(node, &mut inner);
            self.seed_js_callback(node, &mut inner);
            self.seed_js_items(node, env, &mut inner);
        }
        if self.lang == PolyLang::Rust {
            self.seed_warp_handler(node, &mut inner);
        }
        self.in_loop_depth = self.in_loop_depth.saturating_add(1);
        self.closure_depth = self.closure_depth.saturating_add(1);
        self.exec_fn_body(body, &mut inner);
        self.closure_depth = self.closure_depth.saturating_sub(1);
        self.in_loop_depth = self.in_loop_depth.saturating_sub(1);
        self.var_types = var_types;
        self.safe_path_bases = safe_path_bases;
        self.fixed_host_url_vars = fixed_host_url_vars;
        self.tool_input = tool_input;
    }

    /// Evaluates the children of an unmodeled node on cloned envs, so strong updates in one
    /// child never reach its siblings or the caller. The statements of one `switch` arm do run
    /// in sequence.
    fn eval_unmodeled_children(&mut self, node: Node<'a>, env: &mut Env) {
        // `[]byte` in `make([]byte, n)` or `var b []byte` runs nothing.
        if self.lang == PolyLang::Go && node.kind().ends_with("_type") {
            return;
        }
        self.analysis.incomplete = true;
        let base = env.clone();
        let in_sequence = is_switch_arm(node.kind());
        let mut child_env = base.clone();
        let mut act = FlowAction::Continue;
        let mut arms = Vec::new();
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            if !in_sequence {
                child_env = base.clone();
            }
            if is_statement_node(ch.kind()) {
                act = self.exec_stmt(ch, &mut child_env);
            } else {
                let _ = self.eval_expr(ch, &mut child_env);
            }
            if is_switch_arm(ch.kind()) || matches!(ch.kind(), "switch_body" | "match_block") {
                arms.push(child_env.clone());
            }
        }
        if in_sequence && act != FlowAction::Return {
            arms.push(child_env);
        }
        self.havoc_poly_assigned_vars(node, env);
        // Input that one arm assigned is there after the `switch`.
        for (name, value) in arms.into_iter().flat_map(|arm| arm.vars) {
            if value.is_any_tainted() && base.vars.get(&name) != Some(&value) {
                let joined = env.get_var(&name).join(&value);
                env.vars.insert(name, joined);
            }
        }
    }

    fn analyze_block(mut self, node: Node<'a>) -> MethodAnalysis {
        self.fn_text = self.text(node);
        let mut env = Env::default();
        let _ = self.exec_stmt(node, &mut env);
        if self.budget_exhausted {
            self.analysis.out_of_budget = true;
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

    pub(super) fn is_js(&self) -> bool {
        matches!(
            self.lang,
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
        )
    }

    pub(super) fn in_loop(&self) -> bool {
        self.in_loop_depth > self.closure_depth
    }

    pub(super) fn uses_svelte_catalog(&self) -> bool {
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
                    // In Rust, bare identifiers starting with an uppercase letter (e.g. `None`,
                    // `MyEnumVariant`, `MY_CONST`) are unit enum variants/constants, never local
                    // variable bindings — binding `None` would poison every later `None` literal!
                    let is_variant_or_const = s.chars().next().is_some_and(char::is_uppercase);
                    if is_plain_ident(s) && s != "_" && !is_variant_or_const {
                        out.push(s.to_owned());
                    }
                }
                "tuple_struct_pattern" => {
                    let ty_id = cur.child_by_field_name("type").map(|n| n.id());
                    let mut c = cur.walk();
                    let children: Vec<Node<'a>> = cur
                        .named_children(&mut c)
                        .filter(|ch| Some(ch.id()) != ty_id)
                        .collect();
                    for ch in children.into_iter().rev() {
                        stack.push(ch);
                    }
                }
                "struct_pattern" => {
                    let ty_id = cur.child_by_field_name("type").map(|n| n.id());
                    let mut c = cur.walk();
                    let children: Vec<Node<'a>> = cur
                        .named_children(&mut c)
                        .filter(|ch| Some(ch.id()) != ty_id)
                        .collect();
                    for ch in children.into_iter().rev() {
                        stack.push(ch);
                    }
                }
                "match_pattern" => {
                    // Never descend into a match arm's `if <guard>` condition — identifiers read
                    // by the guard (e.g. `None if resolved_path.is_file()`) are NOT pattern bindings!
                    let cond_id = cur.child_by_field_name("condition").map(|n| n.id());
                    let mut c = cur.walk();
                    let children: Vec<Node<'a>> = cur
                        .named_children(&mut c)
                        .filter(|ch| Some(ch.id()) != cond_id)
                        .collect();
                    for ch in children.into_iter().rev() {
                        stack.push(ch);
                    }
                }
                "call_expression" | "field_expression" | "scoped_identifier"
                | "binary_expression" | "unary_expression" | "macro_invocation" => {}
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
                    let children: Vec<Node<'a>> = cur.named_children(&mut c).collect();
                    for ch in children.into_iter().rev() {
                        stack.push(ch);
                    }
                }
            }
        }
    }

    /// Seeds Angular `@Input()` and signal `input()`/`input.required()` class fields as
    /// `this.<field> = Tainted` inside class methods so `bypassSecurityTrustHtml(this.<field>)`
    /// and similar DOM sinks catch attacker-controlled component inputs.
    fn seed_angular_inputs(&self, fn_node: Node<'a>, env: &mut Env) {
        if fn_node.kind() != "method_definition" {
            return;
        }
        let Some(class_body) = fn_node.parent().filter(|p| p.kind() == "class_body") else {
            return;
        };
        let has_angular = self
            .file_ctx
            .imports
            .iter()
            .any(|i| i.starts_with("@angular/"))
            || self.source.contains("@angular/");
        let mut c = class_body.walk();
        for ch in class_body.named_children(&mut c) {
            if !matches!(ch.kind(), "public_field_definition" | "field_definition") {
                continue;
            }
            let has_input_decorator = {
                let mut dc = ch.walk();
                let found = ch
                    .named_children(&mut dc)
                    .any(|n| n.kind() == "decorator" && self.text(n).contains("Input"));
                found
            };
            let has_signal_input = has_angular
                && ch.child_by_field_name("value").is_some_and(|v| {
                    let vt = self.text(v).trim();
                    vt.starts_with("input(")
                        || vt.starts_with("input<")
                        || vt.starts_with("input.required(")
                        || vt.starts_with("input.required<")
                });
            if !has_input_decorator && !has_signal_input {
                continue;
            }
            if let Some(name_n) = ch.child_by_field_name("name") {
                let name = self.text(name_n).trim();
                if is_plain_ident(name) {
                    env.vars
                        .insert(format!("this.{name}"), AbstractValue::Tainted);
                }
            }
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
        let is_action = self.lang == PolyLang::CSharp && self.cs_is_action(fn_node);
        let mut stack = vec![pnode];
        while let Some(cur) = stack.pop() {
            match cur.kind() {
                "parameter_declaration"
                | "parameter"
                | "required_parameter"
                | "optional_parameter"
                | "formal_parameter" => {
                    let txt = self.text(cur);
                    if self.lang == PolyLang::Go {
                        let ty = cur
                            .child_by_field_name("type")
                            .map(|n| self.text(n))
                            .unwrap_or("");
                        let mut nc = cur.walk();
                        for name in cur.children_by_field_name("name", &mut nc) {
                            self.var_types
                                .insert(self.text(name).to_owned(), ty.to_owned());
                        }
                    }
                    if self.is_js() && !super::js_url::takes_request_options(txt) {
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
                            let resolved =
                                resolve_rust_param_type(&self.file_ctx.rust_type_aliases, param_ty);
                            super::frameworks::rust::is_rust_source_param(&resolved)
                        }
                        PolyLang::CSharp => {
                            super::frameworks::csharp::is_cs_source_param(txt)
                                || (is_action && super::frameworks::csharp::is_cs_action_param(txt))
                        }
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
                            let param_ty = cur
                                .child_by_field_name("type")
                                .map(|n| self.text(n))
                                .unwrap_or("");
                            let mut rust_bindings = Vec::new();
                            self.collect_rust_pattern_bindings(pn, &mut rust_bindings);
                            for (idx, b) in rust_bindings.into_iter().enumerate() {
                                let bval = if is_framework_source
                                    && Self::rust_extractor_elem_is_scalar(param_ty, idx)
                                {
                                    AbstractValue::Clean
                                } else {
                                    val.clone()
                                };
                                env.vars.insert(b, bval);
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

    pub(super) fn text(&self, node: Node<'a>) -> &'a str {
        node.utf8_text(self.source.as_bytes()).unwrap_or("")
    }

    pub(super) fn line_of(&self, node: Node<'a>) -> u64 {
        node.start_position().row as u64 + 1 + self.line_offset
    }

    fn expired(&mut self) -> bool {
        self.steps = self.steps.saturating_add(1);
        if self.steps > MAX_POLY_STEPS {
            self.analysis.incomplete = true;
            self.budget_exhausted = true;
            self.analysis.cut = true;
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

    fn record_sink_args(&mut self, line: u64, mask: u32, args: &[AbstractValue]) {
        self.analysis
            .line_sink_args
            .entry((line, mask))
            .or_default()
            .extend(args.iter().cloned());
        // A guess keeps quiet, but it proves nothing.
        let guessed = |value: &AbstractValue| {
            super::eval::is_guess(value)
                || (self.is_js() && super::js_url::is_unproven_address(value))
        };
        if mask & super::eval::GUESSED != 0 && args.iter().any(guessed) {
            self.analysis
                .line_sink_args
                .entry((line, mask))
                .or_default()
                .push(AbstractValue::Tainted);
        }
        if self.lang == PolyLang::CSharp {
            self.note_cs_sink(line, mask, args);
        }
    }

    /// `ok, _ := regexp.MatchString("^[a-z]+$", x)`, for a later `if ok`.
    fn note_pattern_result(&mut self, name: &str, call: Node<'a>, env: &mut Env) {
        let func = call
            .child_by_field_name("function")
            .map_or("", |n| self.text(n).trim());
        let Some(al) = call.child_by_field_name("arguments") else {
            return;
        };
        if let ("regexp.MatchString", Some(pattern), Some(value)) =
            (func, al.named_child(0), al.named_child(1))
        {
            if let AbstractValue::ConstStr(pattern) = self.eval_expr(pattern, env) {
                let value = self.text(value).trim().to_owned();
                if value != name {
                    env.pattern_results
                        .insert(name.to_owned(), (value, pattern.to_string()));
                }
            }
        }
    }

    pub(super) fn eval_expr(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        if self.eval_depth >= MAX_POLY_EVAL_DEPTH || self.expired() {
            self.analysis.incomplete = true;
            self.budget_exhausted = true;
            self.analysis.cut = true;
            return AbstractValue::Unknown;
        }
        self.eval_depth += 1;
        let res = self.eval_expr_inner(node, env);
        self.eval_depth -= 1;
        res
    }

    fn eval_expr_inner(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        if self.lang == PolyLang::CSharp
            && matches!(
                node.kind(),
                "member_access_expression" | "element_access_expression"
            )
        {
            if let Some(value) = self.cs_input(node) {
                return cs_flow::checked(env, self.text(node), value);
            }
        }
        // `x!`
        if self.lang == PolyLang::CSharp
            && node.kind() == "postfix_unary_expression"
            && self.text(node).ends_with('!')
        {
            if let Some(inner) = node.named_child(0) {
                return self.eval_expr(inner, env);
            }
        }
        match node.kind() {
            // C++ `if (x)`, without `if (T *p = x)` or `if (init; x)`.
            "condition_clause"
                if node.named_child_count() == 1
                    && node
                        .named_child(0)
                        .is_some_and(|n| n.kind() != "declaration") =>
            {
                node.named_child(0)
                    .map(|c| self.eval_expr(c, env))
                    .unwrap_or(AbstractValue::Unknown)
            }
            // `...parts`
            "spread_element" => node
                .named_child(0)
                .map_or(AbstractValue::Unknown, |n| self.eval_expr(n, env)),
            "parenthesized_expression" => node
                .named_child(0)
                .map(|c| self.eval_expr(c, env))
                .unwrap_or(AbstractValue::Unknown),
            "argument" if self.lang == PolyLang::CSharp => {
                let raw = self.text(node).trim_start();
                if raw.starts_with("out ") || raw.starts_with("ref ") {
                    self.analysis.incomplete = true;
                    AbstractValue::Unknown
                } else {
                    let last = node.named_child_count().saturating_sub(1) as u32;
                    let named = node.child_by_field_name("name").is_some();
                    node.named_child(if named { last } else { 0 })
                        .map(|c| self.eval_expr(c, env))
                        .unwrap_or(AbstractValue::Unknown)
                }
            }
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
                let value = self.eval_template_string(node, env);
                if self.is_js() && super::js_flow::starts_with_page_url(self.text(node)) {
                    return super::url_safety::path_of_this_page();
                }
                if self.is_js() && super::js_flow::is_own_address(self.text(node)) {
                    return value.with_sanitized(super::eval::CWE_MASK_REDIRECT);
                }
                value
            }
            "identifier" => {
                let name = self.text(node);
                if name == "true" {
                    return AbstractValue::ConstBool(true);
                }
                if name == "false" {
                    return AbstractValue::ConstBool(false);
                }
                if self.is_c() {
                    if let Some(value) = self.c_identifier(name, env) {
                        return value;
                    }
                }
                env.get_var(name)
            }
            "member_expression"
            | "selector_expression"
            | "member_access_expression"
            | "field_expression" => self.eval_member_access(node, env),
            "subscript_expression" if self.is_c() => self.c_subscript(node, env),
            "char_literal" if self.lang == PolyLang::Rust => self.eval_rust_char_literal(node),
            "unit_expression" if self.lang == PolyLang::Rust => AbstractValue::Clean,
            "concatenated_string" | "sizeof_expression" | "char_literal" if self.is_c() => {
                self.analysis.incomplete = true;
                AbstractValue::Clean
            }
            "subscript_expression" | "index_expression" | "element_access_expression" => {
                self.eval_subscript_expr(node, env)
            }
            "unary_expression" | "prefix_unary_expression" => self.eval_unary(node, env),
            "update_expression" | "postfix_unary_expression" => {
                if let Some(id) = node
                    .child_by_field_name("argument")
                    .or_else(|| node.named_child(0))
                {
                    if id.kind() == "identifier" {
                        let name = self.text(id);
                        let next = env.get_var(name).join(&AbstractValue::Unknown);
                        env.vars.insert(name.to_owned(), next.clone());
                        env.normalized_vars.remove(name);
                        // `*argv++`
                        if self.is_c() && next.is_any_tainted() {
                            return next;
                        }
                    }
                }
                AbstractValue::Unknown
            }
            "pointer_expression" | "reference_expression" => self.eval_pointer(node, env),
            "object"
                if matches!(
                    self.lang,
                    PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
                ) =>
            {
                let mut found = AbstractValue::Unknown;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    let v = if ch.kind() == "pair" {
                        let value = ch
                            .child_by_field_name("value")
                            .map(|vn| self.eval_expr(vn, env))
                            .unwrap_or(AbstractValue::Unknown);
                        self.check_js_query_option(ch, &value);
                        value
                    } else if ch.kind() == "shorthand_property_identifier" {
                        env.get_var(self.text(ch))
                    } else {
                        self.eval_expr(ch, env)
                    };
                    if super::eval::is_guess(&v) {
                        found = found.join(&v);
                    } else if v.is_any_tainted() {
                        found = AbstractValue::Tainted;
                    }
                }
                found
            }
            "slice_expression" if self.lang == PolyLang::Go => node
                .child_by_field_name("operand")
                .map_or(AbstractValue::Unknown, |n| self.eval_expr(n, env)),
            "array" | "array_expression" | "slice_expression" => {
                // Mutable arrays/slices can be modified later (`a[1] = user`, `arr.push(t)`):
                // preserve taint for augmentation, but NEVER fold to Clean/Const!
                let mut found = AbstractValue::Unknown;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    let v = self.eval_expr(ch, env);
                    if self.is_js() && super::eval::is_guess(&v) {
                        found = found.join(&v);
                    } else if v.is_any_tainted() {
                        found = AbstractValue::Tainted;
                    }
                }
                found
            }
            "try_expression" if self.lang == PolyLang::Rust => {
                let val = node
                    .child_by_field_name("expression")
                    .or_else(|| node.child_by_field_name("operand"))
                    .or_else(|| node.child_by_field_name("value"))
                    .or_else(|| node.named_child(0))
                    .map(|c| self.eval_expr(c, env))
                    .unwrap_or(AbstractValue::Unknown);
                self.note_rust_try_guards(node, env);
                val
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
            "unsafe_block" if self.lang == PolyLang::Rust => {
                self.analysis.incomplete = true;
                let inner = node.named_child(0).unwrap_or(node);
                self.eval_rust_block_expr(inner, env)
            }
            "block" if self.lang == PolyLang::Rust => self.eval_rust_block_expr(node, env),
            "async_block" if self.lang == PolyLang::Rust => {
                let inner = node.named_child(0).unwrap_or(node);
                self.eval_rust_block_expr(inner, env)
            }
            "if_expression" if self.lang == PolyLang::Rust => self.eval_rust_if_expr(node, env),
            "match_expression" if self.lang == PolyLang::Rust => {
                self.eval_rust_match_expr(node, env)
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
                        let test = node.child_by_field_name("condition");
                        if let Some(test) = test.filter(|_| self.lang == PolyLang::CSharp) {
                            self.apply_guard_refinements(test, true, &mut env_a, 0);
                            self.apply_guard_refinements(test, false, &mut env_b, 0);
                        }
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
            // `x.(string)`, `args...`
            "type_assertion_expression" | "variadic_argument" if self.lang == PolyLang::Go => {
                let operand = node
                    .child_by_field_name("operand")
                    .or_else(|| node.named_child(0));
                operand.map_or(AbstractValue::Unknown, |n| self.eval_expr(n, env))
            }
            "composite_literal" if self.lang == PolyLang::Go => {
                match node.child_by_field_name("body") {
                    Some(body) => self.eval_composite(body, env),
                    None => AbstractValue::Unknown,
                }
            }
            "jsx_attribute" => self.eval_jsx_attribute(node, env),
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
                self.exec_closure(node, env);
                AbstractValue::Unknown
            }
            _ => {
                // Opt-in soundness: any unmodeled expression disables refutation for this
                // function. Evaluate non-function children on cloned envs so strong updates
                // inside an unmodeled expression can never clobber the caller's state.
                self.eval_unmodeled_children(node, env);
                AbstractValue::Unknown
            }
        }
    }

    /// `!x`, `-x`, `++x` and Go's `&x`.
    fn eval_unary(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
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
            // `&User{…}` is a new value that nothing else points to.
            if let Some(new) = operand.filter(|n| n.kind() == "composite_literal") {
                return self.eval_expr(new, env);
            }
            // Taking the address of a variable (`&mode`, `&debug`) allows callee mutation:
            // havoc the identifier and mark the function incomplete for refutation.
            if let Some(op_n) = operand {
                if op_n.kind() == "identifier" {
                    let name = self.text(op_n);
                    self.havoc_ident(name, env);
                }
            }
            let written_once = self.lang == PolyLang::Go
                && node
                    .parent()
                    .filter(|p| p.kind() == "argument_list")
                    .and_then(|p| p.parent()?.child_by_field_name("function"))
                    .is_some_and(|f| {
                        super::go_safety::only_writes_pointers(extract_method_name(self.text(f)))
                    });
            if !written_once {
                self.analysis.incomplete = true;
            }
            return AbstractValue::Unknown;
        }
        let inner = operand
            .map(|n| self.eval_expr(n, env))
            .unwrap_or(AbstractValue::Unknown);
        if txt.starts_with('!') {
            match inner {
                AbstractValue::ConstBool(b) => AbstractValue::ConstBool(!b),
                AbstractValue::ConstInt(n) if self.is_c() => AbstractValue::ConstBool(n == 0),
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

    /// `*p` and `&x` in Rust, C and C++.
    fn eval_pointer(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        if let Some(target) = self.c_behind(node) {
            return env.get_var(&target);
        }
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
            return if op_val.is_any_tainted() && self.is_c() {
                op_val
            } else if op_val.is_any_tainted() {
                AbstractValue::Tainted
            } else {
                AbstractValue::Unknown
            };
        }
        operand
            .map(|n| self.eval_expr(n, env))
            .unwrap_or(AbstractValue::Unknown)
    }

    /// The entries of a Go composite literal as (key, value); the key is `None` without one.
    fn composite_entries(&self, body: Node<'a>) -> Vec<(Option<Node<'a>>, Node<'a>)> {
        let inner = |n: Node<'a>| match n.kind() {
            "literal_element" => n.named_child(0).unwrap_or(n),
            _ => n,
        };
        let mut c = body.walk();
        body.named_children(&mut c)
            .filter(|n| n.kind() != "comment")
            .map(|n| match (n.kind(), n.named_child(0), n.named_child(1)) {
                ("keyed_element", Some(key), Some(value)) => (Some(inner(key)), inner(value)),
                _ => (None, inner(n)),
            })
            .collect()
    }

    /// `User{name}`, `[]string{a, b}`: holds input when any entry does.
    fn eval_composite(&mut self, body: Node<'a>, env: &mut Env) -> AbstractValue {
        let mut items = Vec::new();
        for (key, value) in self.composite_entries(body) {
            // An identifier key is a field name.
            let key = key.filter(|k| k.kind() != "identifier");
            for part in key.into_iter().chain([value]) {
                let v = if part.kind() == "literal_value" {
                    // `[]T{{a, b}}`: the inner type is left out.
                    self.eval_composite(part, env)
                } else {
                    self.eval_expr(part, env)
                };
                items.push(v);
            }
        }
        super::go_safety::appended(&AbstractValue::Unknown, &items)
    }

    fn eval_rust_char_literal(&self, node: Node<'a>) -> AbstractValue {
        let raw = self.text(node).trim();
        let inner = raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\''));
        match inner {
            Some("\\\\") => AbstractValue::ConstStr("\\".into()),
            Some("\\0") => AbstractValue::ConstStr("\0".into()),
            Some("\\'") => AbstractValue::ConstStr("'".into()),
            Some(ch) if ch.chars().count() == 1 => AbstractValue::ConstStr(ch.to_owned()),
            _ => AbstractValue::Clean,
        }
    }

    fn eval_subscript_expr(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let base = node
            .named_child(0)
            .map(|n| self.eval_expr(n, env))
            .unwrap_or(AbstractValue::Unknown);
        // Evaluate index expression(s) so side effects like `buf[n++]` havoc `n`.
        let mut ic = node.walk();
        for ch in node.named_children(&mut ic).skip(1) {
            let _ = self.eval_expr(ch, env);
        }
        if self.lang == PolyLang::Rust
            && node
                .named_child(1)
                .is_some_and(|i| i.kind() == "range_expression")
            && matches!(
                base,
                AbstractValue::Sanitized(m)
                    if m & CWE_MASK_ALL_INJECTION == CWE_MASK_ALL_INJECTION
            )
        {
            return base;
        }
        if self.lang == PolyLang::Go && super::go_safety::is_identity_claim(&base) {
            return base;
        }
        // Reading one entry of `mux.Vars(r)` adds no `..` to it.
        let marker = super::url_safety::NO_PARENT_STEP;
        if matches!(base, AbstractValue::Sanitized(m) if m & marker != 0) {
            return AbstractValue::Tainted.with_sanitized(marker);
        }
        let txt = self.text(node);
        let input = self.is_member_source(txt) || base.is_any_tainted();
        let part = self.js_matched_part(node, env);
        if let Some(part) = part.filter(|_| input) {
            return part;
        }
        if input {
            return AbstractValue::Tainted;
        }
        if self.lang == PolyLang::Go {
            if let Some(entry) = env.vars.get(txt).filter(|v| v.is_any_tainted()) {
                return entry.clone();
            }
        }
        // Indexing into an unmodeled container (`d["q"]`) is Unknown, NEVER Clean!
        AbstractValue::Unknown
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
        let lv = self.js_closed_host(l, lv);
        if op == "+" && self.is_js() && super::js_flow::is_own_address(self.text(node)) {
            let rv = self.eval_expr(r, env);
            return eval_binary(op, &lv, &rv).with_sanitized(super::eval::CWE_MASK_REDIRECT);
        }
        // Short-circuit operators (`&&`, `||`, `??`): evaluate RHS on a cloned env refined by the
        // LHS guard (`A && B` only evaluates `B` when `A` holds; `A || B` only when `A` is false)
        // and JOIN so conditional assignments never strong-update the caller's env.
        if matches!(op, "&&" | "||" | "??") {
            let mut rhs_env = env.clone();
            if op == "&&" {
                self.apply_guard_refinements(l, true, &mut rhs_env, 0);
            } else if op == "||" {
                self.apply_guard_refinements(l, false, &mut rhs_env, 0);
            }
            let rv = self.eval_expr(r, &mut rhs_env);
            *env = env.join(&rhs_env);
            let folded = eval_binary(op, &lv, &rv);
            // In JS/TS these return one of their operands (`req.query.a || 'x'`), not a boolean.
            let returns_operand = matches!(
                self.lang,
                PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
            );
            return match folded {
                AbstractValue::Unknown if returns_operand && op == "&&" => rv,
                AbstractValue::Unknown if returns_operand => lv.join(&rv),
                _ => folded,
            };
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
            self.c_extract(l, r, env);
            self.analysis.incomplete = true;
            return AbstractValue::Unknown;
        }
        // `a + ("?x=" + t)` is `(a + "?x=") + t`: joining text is associative.
        if op == "+" && self.lang != PolyLang::C && r.kind() == "parenthesized_expression" {
            let inner = r.named_child(0).filter(|n| {
                n.kind() == "binary_expression"
                    && n.child_by_field_name("operator").map(|o| self.text(o)) == Some("+")
            });
            if let Some((a, b)) = inner.and_then(|n| {
                Some((
                    n.child_by_field_name("left")?,
                    n.child_by_field_name("right")?,
                ))
            }) {
                let (a, b) = (self.eval_expr(a, env), self.eval_expr(b, env));
                if matches!(a, AbstractValue::ConstStr(_)) {
                    return eval_binary("+", &eval_binary("+", &lv, &a), &b);
                }
                return eval_binary("+", &lv, &eval_binary("+", &a, &b));
            }
        }
        let rv = self.eval_expr(r, env);
        // C++ stream insertion sinks (e.g. SOCI `sql.once << query` vs parameterized `sql.prepare << "LITERAL"`,
        // and `std::ostringstream ss; ss << "SELECT ... " << user;` string building).
        if self.lang == PolyLang::Cpp && op == "<<" {
            if self.text(l).trim_start_matches("std::").starts_with("cout") {
                self.note_c_html(&rv, self.line_of(node));
            }
            let ltxt = self.text(l).trim();
            let rtxt = self.text(r).trim();
            // Propagate taint into stringstream buffers (`oss << "SELECT ... " << user`).
            if rv.is_any_tainted() || lv.is_any_tainted() {
                let mut root_l = l;
                while root_l.kind() == "binary_expression"
                    && root_l
                        .child_by_field_name("operator")
                        .is_some_and(|o| self.text(o) == "<<")
                {
                    if let Some(ll) = root_l.child_by_field_name("left") {
                        root_l = ll;
                    } else {
                        break;
                    }
                }
                if root_l.kind() == "identifier" {
                    let sname = self.text(root_l);
                    let is_sstream = self
                        .var_types
                        .get(sname)
                        .is_some_and(|t| t.contains("stringstream"))
                        || matches!(
                            sname,
                            "ss" | "oss" | "stream" | "buf" | "query_ss" | "sql_ss"
                        );
                    if is_sstream {
                        let cur = env.get_var(sname);
                        let piece = if rv.is_any_tainted() { &rv } else { &lv };
                        let next = c_flow::after_concat(&cur, piece, eval_binary("+", &cur, piece));
                        env.vars.insert(sname.to_owned(), next);
                    }
                }
            }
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
        // `"https://a/" + n` moves a pointer in C, it does not join strings.
        if self.lang == PolyLang::C && norm_op == "+" {
            return lv.join(&rv);
        }
        if self.lang == PolyLang::Cpp && matches!(norm_op, "+" | "/") {
            return c_flow::after_concat(&lv, &rv, eval_binary(norm_op, &lv, &rv));
        }
        if self.is_c() && norm_op == "|" {
            if let Some(flags) = c_flow::option_flags(&lv, &rv) {
                return flags;
            }
        }
        if self.lang == PolyLang::CSharp && norm_op == "+" {
            return self.cs_concat(l, &lv, rv, env);
        }
        if norm_op == "+" && self.go_file_in_folder(l, &lv, &rv) {
            let file = eval_binary(norm_op, &lv, &rv);
            return file.with_sanitized(CWE_MASK_PATH | super::url_safety::ONE_SEGMENT);
        }
        let joined = eval_binary(norm_op, &lv, &rv);
        if self.is_js() && norm_op == "+" {
            return super::js_url::after_built_address(&lv, &rv, self.text(r), joined);
        }
        joined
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
            let hit = hit.or_else(|| {
                let (element, property) = ltxt.rsplit_once('.')?;
                let tag = self.js_created_tag(element, l)?;
                super::frameworks::js_ts::element_url_sink(tag, property)
            });
            let own_page = super::js_url::stays_on_this_page(self.text(r), env);
            if let Some(hit) = hit.filter(|h| !(own_page && h.cwe == "CWE-601")) {
                if hit.cwe == "CWE-1321" {
                    // A write below `__proto__` or `constructor.prototype` is prototype pollution
                    // even when RHS is a literal like `true` or `'admin'`.
                    let one = super::frameworks::js_ts::sets_one_prototype(ltxt);
                    if !one || rhs.is_unprotected() {
                        self.analysis.detected_sinks.push(SinkObservation {
                            line,
                            cwe: hit.cwe,
                            rule_id: hit.rule_id,
                            message: hit.message,
                        });
                    }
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
                        let op = node.child_by_field_name("operator");
                        // Arithmetic writes a number, which changes no object it reaches.
                        let counts = op.is_some_and(|op| {
                            matches!(self.text(op), "-=" | "*=" | "/=" | "%=" | "**=")
                        });
                        let from_path = self.is_js() && self.is_part_of_a_path(outer_base);
                        if (k1_tainted || from_path) && !counts {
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
        if self.lang == PolyLang::Cpp
            && (ltxt.ends_with(".body()") || ltxt.ends_with("->body()"))
            && rhs.is_tainted_for(super::eval::CWE_MASK_XSS)
            && !self.fn_text.contains("application/json")
            && !self.fn_text.contains("text/plain")
        {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-79",
                rule_id: "otto.verifier.cpp.xss",
                message: "Tainted value assigned directly to Boost.Beast HTTP response body.",
            });
        }
        if self.lang == PolyLang::CSharp {
            let adds = node
                .child_by_field_name("operator")
                .is_some_and(|op| self.text(op) == "+=");
            let value = if adds {
                cs_flow::joined(&AbstractValue::Clean, &rhs)
            } else {
                rhs.clone()
            };
            self.check_cs_assignment(l, r, &value);
            env.field_checks.remove(ltxt);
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
                let next = if op == "+=" && self.lang == PolyLang::CSharp {
                    cs_flow::joined(&cur, &rhs)
                } else if op == "+=" && !rhs.is_always_safe() {
                    let joined = c_flow::after_concat(&cur, &rhs, eval_binary("+", &cur, &rhs));
                    if self.is_js() {
                        super::js_url::after_built_address(&cur, &rhs, self.text(r), joined)
                    } else {
                        joined
                    }
                } else {
                    cur.join(&rhs)
                };
                env.note_url_alias(&name, "");
                env.normalized_vars.remove(&name);
                self.safe_path_bases.remove(&name);
                if op != "+=" {
                    self.fixed_host_url_vars.remove(&name);
                }
                env.vars.insert(name, next.clone());
                return next;
            }
            self.bind_var(env, name.clone(), rhs.clone(), Some(r));
            if self.is_c() {
                self.note_c_binding(&name, Some(r), env);
            }
        } else if self.is_c()
            && l.kind() == "pointer_expression"
            && self.c_store_other(l, &rhs, env)
        {
            self.analysis.incomplete = true;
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
            let whole = self.is_c() && self.c_store_other(l, &rhs, env);
            let kept = self.c_keeps_text(l, env) || self.js_keeps_address(l, &rhs, env);
            if !whole && !kept {
                self.havoc_root_ident(l, env);
            }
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
            self.check_js_url_attribute(node, attr_name, env);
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
        if self.lang == PolyLang::CSharp {
            return self.cs_interpolated(node, env);
        }
        let mut combined = AbstractValue::ConstStr(String::new());
        let mut closed = false;
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            if matches!(ch.kind(), "template_substitution" | "interpolation") {
                if let Some(expr) = ch.named_child(0) {
                    let v = self.eval_expr(expr, env);
                    if closed && v.is_any_tainted() {
                        combined = super::js_url::with_closed_host(combined);
                    }
                    let joined = eval_binary("+", &combined, &v);
                    combined = if self.is_js() {
                        super::js_url::after_built_address(&combined, &v, "", joined)
                    } else {
                        joined
                    };
                }
            } else {
                closed |= self.is_js() && super::js_url::closes_host(&combined, self.text(ch));
                let literal = AbstractValue::ConstStr(self.text(ch).to_owned());
                let joined = eval_binary("+", &combined, &literal);
                combined = if self.is_js() {
                    super::js_url::after_built_address(&combined, &literal, self.text(ch), joined)
                } else {
                    joined
                };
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
        if self.is_js() {
            if let Some(part) = self.js_url_member(node, txt, prop, env) {
                return part;
            }
            if super::js_flow::is_upload_location(txt)
                || super::js_flow::is_stored_upload(node, self.source)
            {
                return AbstractValue::Unknown;
            }
        }
        if self.is_member_source(txt) && !self.is_archive_field(txt) {
            let own_path = self.is_js()
                && matches!(
                    txt.strip_prefix("window.")
                        .or(txt.strip_prefix("document."))
                        .unwrap_or(txt),
                    "location.pathname"
                );
            return if own_path {
                super::url_safety::path_of_this_page()
            } else if self.lang == PolyLang::CSharp {
                self.cs_request_value(txt, env.checked_field(txt))
            } else {
                env.checked_field(txt)
            };
        }
        if self.is_js() {
            // `event.data`
            if let Some(field) = env.vars.get(txt).filter(|v| v.is_any_tainted()) {
                return field.clone();
            }
        }
        if self.lang == PolyLang::Go {
            if let Some(field) = env.vars.get(txt).filter(|v| v.is_any_tainted()) {
                return field.clone();
            }
            if matches!(prop, "Name" | "Linkname") {
                match super::go_safety::archive_entry(self.fn_text, txt) {
                    Some(true) if !self.makes_unchecked_link(node, txt) => {
                        return AbstractValue::Unknown;
                    }
                    Some(_) => {
                        // Nobody proved who made the archive, so the name only counts as a path.
                        // That is no proof for other uses.
                        self.analysis.incomplete = true;
                        let name = env.checked_field(txt);
                        return name.with_sanitized(super::go_safety::ARCHIVE_NAME);
                    }
                    None => {}
                }
            }
        }
        if let Some(obj) = node.named_child(0) {
            // Evaluate call objects too: `db.Raw(q).Error` still runs `q`.
            let v = self.eval_expr(obj, env);
            if v.is_any_tainted() {
                if self.lang == PolyLang::Go {
                    // `mime/multipart` keeps only the last part of an uploaded file's name.
                    if prop == "Filename"
                        && super::go_safety::is_uploaded_file(self.fn_text, self.text(obj), 0)
                    {
                        return v.with_sanitized(super::url_safety::ONE_SEGMENT);
                    }
                    if prop == "Size"
                        && super::go_safety::is_uploaded_file(self.fn_text, self.text(obj), 0)
                    {
                        return AbstractValue::SafeFor(CWE_MASK_ALL_INJECTION);
                    }
                    if matches!(prop, "Error" | "RowsAffected") {
                        return AbstractValue::Unknown;
                    }
                    if self.file_ctx.go_scalar_fields.contains(prop) {
                        return AbstractValue::SafeFor(CWE_MASK_ALL_INJECTION);
                    }
                }
                if self.lang == PolyLang::CSharp {
                    let v = cs_flow::file_part(self.text(obj), prop, v);
                    return cs_flow::checked(env, txt, v);
                }
                if let Some(&mask) = env.field_checks.get(txt) {
                    return v.with_sanitized(mask);
                }
                return v;
            }
        }
        AbstractValue::Unknown
    }

    /// Renames a Go receiver whose declared parameter type is a request or web-framework context
    /// to the name the source catalog knows, so `webCtx *gin.Context` works like `c`.
    fn go_conventional_root<'t>(&self, chain: &'t str) -> Cow<'t, str> {
        let root = super::frameworks::go::root_ident(chain);
        let known = self
            .var_types
            .get(root)
            .and_then(|ty| super::frameworks::go::conventional_receiver(ty));
        match (known, chain.strip_prefix(root)) {
            (Some(name), Some(rest)) if name != root => Cow::Owned(format!("{name}{rest}")),
            _ => Cow::Borrowed(chain),
        }
    }

    /// `c.BodyParser(&in)`, `json.NewDecoder(r.Body).Decode(&in)` and similar write request data
    /// into their pointer arguments.
    fn taint_go_out_params(
        &mut self,
        func_txt: &str,
        mname: &str,
        recv: &AbstractValue,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &mut Env,
    ) {
        use super::frameworks::go;
        let Some(al) = arg_list else {
            return;
        };
        let callee = self.go_conventional_root(func_txt);
        let mut c = al.walk();
        let nodes: Vec<Node<'a>> = al.named_children(&mut c).collect();
        let reads_input = recv.is_any_tainted()
            || args.iter().any(AbstractValue::is_any_tainted)
            || nodes.iter().any(|n| {
                n.kind() == "identifier"
                    && go::is_go_request_ident(&self.go_conventional_root(self.text(*n)))
            });
        if !(go::is_go_binder(&callee, mname) || (reads_input && go::is_go_decoder(mname))) {
            return;
        }
        for n in nodes {
            let target = if n.kind() == "unary_expression" && self.text(n).starts_with('&') {
                n.child_by_field_name("operand")
            } else {
                // `in := new(Login); c.BodyParser(in)`. Never the request or its context.
                Some(n).filter(|n| {
                    let name = self.text(*n);
                    n.kind() == "identifier"
                        && !go::is_go_request_ident(&self.go_conventional_root(name))
                        && !self.var_types.contains_key(name)
                        && go::is_go_binder(&callee, mname)
                })
            };
            if let Some(id) = target.filter(|t| t.kind() == "identifier") {
                env.vars
                    .insert(self.text(id).to_owned(), AbstractValue::Tainted);
            }
        }
    }

    pub(super) fn is_member_source(&self, txt: &str) -> bool {
        match self.lang {
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                ((self.uses_svelte_catalog()
                    && super::frameworks::svelte::is_svelte_source_member(txt))
                    || super::frameworks::js_ts::is_jsts_source_member(txt)
                    || self.is_js_foreign_name(txt))
                    && !self.is_own_message(txt)
            }
            PolyLang::Go => {
                super::frameworks::go::is_go_source_member(&self.go_conventional_root(txt))
            }
            PolyLang::CSharp => {
                super::frameworks::csharp::is_cs_source_member(txt)
                    && !self.cs_is_own_request_path(txt)
            }
            PolyLang::Cpp => {
                let compact: String = txt.chars().filter(|c| !c.is_whitespace()).collect();
                compact.ends_with(".matches")
                    || compact.contains(".matches[")
                        && (compact.starts_with("req.")
                            || compact.starts_with("request.")
                            || compact.starts_with("req->"))
            }
            PolyLang::C | PolyLang::Rust | PolyLang::Zig => false,
        }
    }

    pub(super) fn raw_arg_texts(&self, arg_list: Option<Node<'a>>) -> Vec<&'a str> {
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
}

#[cfg(test)]
#[path = "polyglot/c_flow_tests.rs"]
mod c_flow_tests;
#[cfg(test)]
#[path = "polyglot/cs_flow_tests.rs"]
mod cs_flow_tests;

#[cfg(test)]
mod cs_calls_tests;

#[cfg(test)]
mod cs_log_tests;
#[cfg(test)]
mod cs_services_tests;

#[cfg(test)]
mod cs_address_tests;
#[cfg(test)]
mod cs_settings_tests;

#[cfg(test)]
mod c_free_tests;

#[cfg(test)]
mod c_stmts_tests;

#[cfg(test)]
#[path = "polyglot/sys_project_tests.rs"]
mod sys_project_tests;

#[cfg(test)]
mod tests;
