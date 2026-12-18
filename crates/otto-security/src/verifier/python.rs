//! Generic, deterministic Python AST abstract interpreter built on `tree-sitter-python`.
//!
//! Shares the core abstract-value lattice (`AbstractValue`, `Env`, `MethodAnalysis`)
//! with the Java verifier (`eval.rs`). Supports:
//! - Constant folding (`int`/`bool`/`str` arithmetic, comparisons, `in`/`not in`,
//!   string indexing & slicing, f-strings, `%` / `.format()` interpolation).
//! - Dead-branch pruning for constant `if`/`elif`/`else` and ternary (`a if c else b`).
//! - Flow-sensitive bounded `list` (`append`, `pop`, `clear`, `x[i]`)
//!   and `dict` (`x[k] = v`, `x.get(k, d)`, `x.pop(k)`, `x.clear()`) tracking (unmodeled mutations
//!   widen to `Opaque(Unknown)`).
//! - Generic validation guards (`if not normalized_x.startswith(b): return` when `normalized_x`
//!   comes from `realpath`/`normpath`/`.resolve()`).
//! - CWE-typed standard Python/Flask/Django sanitizers (`html.escape`, `markupsafe.escape`,
//!   `shlex.quote`, `urllib.parse.quote`, `os.path.basename`, `secure_filename`).
//! - Standard Python/Flask/Django external taint sources and sinks.
//!
//! **Fail-safe invariant:** Unmodeled constructs or step-budget exhaustion collapse to
//! `AbstractValue::Unknown`, which **never** refutes a Stage-1 finding.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use tree_sitter::{Node, Parser, Tree};

use super::eval::{
    eval_binary, is_nontrivial_base_prefix, is_weak_hash_algorithm, AbstractValue, Env, ListState,
    MapState, MethodAnalysis, SinkObservation, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_DESER,
    CWE_MASK_PATH, CWE_MASK_TRUST, CWE_MASK_XPATHI, CWE_MASK_XSS, CWE_MASK_XXE,
};
use super::FileMethodAnalyses;

const MAX_LIST_SLOTS: usize = 64;
const MAX_UNKNOWN_BRANCH_DEPTH: u8 = 4;
const MAX_PY_EVAL_DEPTH: u16 = 160;
const MAX_PY_GUARD_DEPTH: u8 = 64;
const MAX_PY_STEPS: u32 = 1_500;
const MAX_PY_STANDALONE_SCAN_NODES: usize = 60_000;

std::thread_local! {
    static PY_PARSER: std::cell::RefCell<Parser> = {
        let mut p = Parser::new();
        let _ = p.set_language(&tree_sitter_python::LANGUAGE.into());
        std::cell::RefCell::new(p)
    };
}

pub(crate) fn parse_python(source: &str) -> Option<Tree> {
    PY_PARSER.with(|cell| cell.borrow_mut().parse(source, None))
}

pub(crate) fn might_contain_py_sink(src: &str) -> bool {
    if super::frameworks::python::might_contain_py_framework_sink(src) {
        return true;
    }
    src.contains("open(")
        || src.contains("subprocess")
        || src.contains("os.system")
        || src.contains("os.popen")
        || src.contains("eval(")
        || src.contains("exec(")
        || src.contains("pickle.")
        || src.contains("yaml.load")
        || src.contains(".execute(")
        || src.contains("XPath(")
        || src.contains(".xpath(")
        || src.contains("redirect(")
        || src.contains("render_template_string")
        || src.contains("make_response")
        || src.contains("search_s(")
        || src.contains("hashlib")
        || src.contains("set_cookie(")
        || src.contains("verify=")
        || src.contains("_create_unverified_context")
        || src.contains("CERT_NONE")
        || src.contains("ssl=False")
        || src.contains("cPickle")
        || src.contains("dill.")
        || src.contains("XMLParser(")
        || src.contains("etree.parse")
        || src.contains("etree.fromstring")
        || src.contains("session[")
        || src.contains("request.")
}

struct PyModuleInfo {
    imports: HashSet<String>,
    import_bindings: HashMap<String, String>,
    defined_fns: HashSet<String>,
}

fn record_import_node(
    node: Node<'_>,
    source: &str,
    imports: &mut HashSet<String>,
    bindings: &mut HashMap<String, String>,
) {
    let raw = node.utf8_text(source.as_bytes()).unwrap_or("");
    if !raw.is_empty() {
        imports.insert(raw.to_owned());
    }
    match node.kind() {
        "import_statement" => {
            let mut c = node.walk();
            for ch in node.named_children(&mut c) {
                match ch.kind() {
                    "dotted_name" => {
                        let name = ch.utf8_text(source.as_bytes()).unwrap_or("").trim();
                        if !name.is_empty() {
                            let root = name.split('.').next().unwrap_or(name);
                            bindings.insert(root.to_owned(), root.to_owned());
                            bindings.insert(name.to_owned(), name.to_owned());
                        }
                    }
                    "aliased_import" => {
                        let orig = ch
                            .child_by_field_name("name")
                            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                            .unwrap_or("")
                            .trim();
                        let alias = ch
                            .child_by_field_name("alias")
                            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                            .unwrap_or("")
                            .trim();
                        if !orig.is_empty() && !alias.is_empty() {
                            bindings.insert(alias.to_owned(), orig.to_owned());
                        }
                    }
                    _ => {}
                }
            }
        }
        "import_from_statement" => {
            let mod_node = node.child_by_field_name("module_name");
            let mod_name = mod_node
                .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                .unwrap_or("")
                .trim();
            let mod_id = mod_node.map(|n| n.id());
            let mut c = node.walk();
            for ch in node.named_children(&mut c) {
                if mod_id == Some(ch.id()) {
                    continue;
                }
                match ch.kind() {
                    "dotted_name" => {
                        let sym = ch.utf8_text(source.as_bytes()).unwrap_or("").trim();
                        if !sym.is_empty() {
                            bindings.insert(sym.to_owned(), format!("{mod_name}.{sym}"));
                        }
                    }
                    "aliased_import" => {
                        let orig = ch
                            .child_by_field_name("name")
                            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                            .unwrap_or("")
                            .trim();
                        let alias = ch
                            .child_by_field_name("alias")
                            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                            .unwrap_or("")
                            .trim();
                        if !orig.is_empty() && !alias.is_empty() {
                            bindings.insert(alias.to_owned(), format!("{mod_name}.{orig}"));
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn collect_py_module_info(root: Node<'_>, source: &str) -> PyModuleInfo {
    let mut info = PyModuleInfo {
        imports: HashSet::new(),
        import_bindings: HashMap::new(),
        defined_fns: HashSet::new(),
    };
    // 1. Collect module-level imports (including inside top-level `if`/`try`/`with` guards,
    //    without descending into function/class bodies).
    let mut imp_stack = vec![root];
    let mut imp_visited = 0usize;
    while let Some(node) = imp_stack.pop() {
        imp_visited += 1;
        if imp_visited > 8_192 {
            break;
        }
        match node.kind() {
            "import_statement" | "import_from_statement" => {
                record_import_node(node, source, &mut info.imports, &mut info.import_bindings);
            }
            "function_definition" | "class_definition" => {}
            _ => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    imp_stack.push(ch);
                }
            }
        }
    }
    // 2. Collect every function name defined in this file so same-file helpers are never
    //    mistaken for library sanitizers.
    let mut fn_stack = vec![root];
    let mut fn_visited = 0usize;
    while let Some(node) = fn_stack.pop() {
        fn_visited += 1;
        if fn_visited > 16_384 {
            break;
        }
        if node.kind() == "function_definition" {
            if let Some(name) = node
                .child_by_field_name("name")
                .and_then(|n| n.utf8_text(source.as_bytes()).ok())
            {
                if !name.is_empty() {
                    info.defined_fns.insert(name.to_owned());
                }
            }
        }
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            fn_stack.push(ch);
        }
    }
    info
}

pub(crate) fn analyze_python_source(
    source: &str,
    _root: &Path,
    only_lines: Option<&HashSet<u64>>,
    prefilter_fns: bool,
) -> Option<FileMethodAnalyses> {
    // Run the pre-filter ONCE per file (never per nested `def`) to avoid quadratic scanning.
    if only_lines.is_none() && prefilter_fns && !might_contain_py_sink(source) {
        return Some(Vec::new());
    }
    let tree = parse_python(source)?;
    let module_info = collect_py_module_info(tree.root_node(), source);
    let mut results = Vec::new();
    let mut stack = vec![tree.root_node()];
    let mut found_fn = false;

    while let Some(node) = stack.pop() {
        if node.kind() == "function_definition" {
            found_fn = true;
            let start = node.start_position().row as u64 + 1;
            let end = node.end_position().row as u64 + 1;
            let should_analyze = match only_lines {
                Some(lines) => lines.iter().any(|&l| l >= start && l <= end),
                None => true,
            };
            if should_analyze {
                let ev = PyEvaluator::new(source, &module_info);
                let analysis = ev.analyze_function(node);
                results.push(((start, end), analysis));
            }
        }
        let mut cursor = node.walk();
        for ch in node.named_children(&mut cursor) {
            stack.push(ch);
        }
    }

    // Also handle top-level script code (scripts without functions, e.g. CLI tools),
    // and top-level TLS-verification bypasses in modules that also define functions.
    if !found_fn || source.contains("_create_unverified_context") || source.contains("CERT_NONE") {
        let root_node = tree.root_node();
        let start = root_node.start_position().row as u64 + 1;
        let end = root_node.end_position().row as u64 + 1;
        let ev = PyEvaluator::new(source, &module_info);
        let analysis = ev.analyze_block_node(root_node);
        if !found_fn || !analysis.detected_sinks.is_empty() {
            results.push(((start, end), analysis));
        }
    }

    Some(results)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlowAction {
    Continue,
    Break,
    Return,
}

struct PyEvaluator<'a> {
    source: &'a str,
    branch_depth: u8,
    eval_depth: u16,
    in_loop_depth: u8,
    is_route_handler: bool,
    is_fastapi_json_route: bool,
    steps: u32,
    budget_exhausted: bool,
    analysis: MethodAnalysis,
    /// Module-level + function-local import statements.
    imports: HashSet<String>,
    /// Local symbol -> canonical imported path (e.g. `escape` -> `re.escape` or `html.escape`).
    import_bindings: HashMap<String, String>,
    /// All function names defined in this file (never treated as library sanitizers).
    file_defined_fns: &'a HashSet<String>,
    /// Tracks variables holding an `lxml.etree.XMLParser` configured safely (`resolve_entities=False`).
    safe_xml_parsers: HashSet<String>,
    /// Tracks variables unconditionally bound to a fixed-host URL expression (never reassigned).
    fixed_host_url_vars: HashSet<String>,
}

impl<'a> PyEvaluator<'a> {
    fn new(source: &'a str, module_info: &'a PyModuleInfo) -> Self {
        Self {
            source,
            branch_depth: 0,
            eval_depth: 0,
            in_loop_depth: 0,
            is_route_handler: false,
            is_fastapi_json_route: false,
            steps: 0,
            budget_exhausted: false,
            analysis: MethodAnalysis::default(),
            imports: module_info.imports.clone(),
            import_bindings: module_info.import_bindings.clone(),
            file_defined_fns: &module_info.defined_fns,
            safe_xml_parsers: HashSet::new(),
            fixed_host_url_vars: HashSet::new(),
        }
    }

    fn analyze_function(mut self, fn_node: Node<'a>) -> MethodAnalysis {
        let mut env = Env::default();
        let mut dec_txt_opt: Option<&'a str> = None;
        // Detect Flask/FastAPI/Django route handlers (decorated with @*.route/@*.get/@*.post etc.)
        // so ordinary helper functions don't flag every `return` as XSS.
        if let Some(parent) = fn_node.parent() {
            if parent.kind() == "decorated_definition" {
                let dec_txt = self.text(parent);
                if super::frameworks::python::is_py_route_decorator(dec_txt) {
                    self.is_route_handler = true;
                    dec_txt_opt = Some(dec_txt);
                }
            }
        }
        let mut has_fastapi_param = false;
        if let Some(params) = fn_node.child_by_field_name("parameters") {
            let mut c = params.walk();
            for ch in params.named_children(&mut c) {
                let name = match ch.kind() {
                    "identifier" => self.text(ch),
                    "typed_parameter" | "default_parameter" | "typed_default_parameter" => ch
                        .child_by_field_name("name")
                        .or_else(|| ch.named_child(0))
                        .map(|n| self.text(n))
                        .unwrap_or(""),
                    _ => "",
                };
                if !name.is_empty() && name != "self" && name != "cls" {
                    let ptxt = self.text(ch);
                    let is_annotated =
                        super::frameworks::python::is_py_annotated_source_param(ptxt);
                    if is_annotated || ptxt.contains("Depends(") {
                        has_fastapi_param = true;
                    }
                    let val = if is_annotated {
                        AbstractValue::Tainted
                    } else {
                        AbstractValue::Unknown
                    };
                    env.vars.insert(name.to_owned(), val);
                }
            }
        }
        if let Some(dec_txt) = dec_txt_opt {
            let dec_header = dec_txt
                .split("\ndef ")
                .next()
                .and_then(|s| s.split("\nasync def ").next())
                .unwrap_or(dec_txt);
            let fastapi_imported = self.imports.iter().any(|i| i.contains("fastapi"));
            let explicitly_html = dec_header.contains("HTMLResponse");
            let looks_fastapi = fastapi_imported
                && (has_fastapi_param
                    || dec_header.contains("response_model")
                    || dec_header.contains(".api_route(")
                    || !dec_header.contains(".route("));
            if looks_fastapi && !explicitly_html {
                self.is_fastapi_json_route = true;
            }
        }
        if let Some(body) = fn_node.child_by_field_name("body") {
            let _ = self.exec_stmt(body, &mut env);
            if self.budget_exhausted {
                self.scan_standalone_sinks_fallback(body, true);
            }
        }
        self.analysis
    }

    fn analyze_block_node(mut self, root: Node<'a>) -> MethodAnalysis {
        let mut env = Env::default();
        let _ = self.exec_stmt(root, &mut env);
        if self.budget_exhausted {
            self.scan_standalone_sinks_fallback(root, false);
        }
        self.analysis
    }

    fn text(&self, node: Node<'a>) -> &'a str {
        node.utf8_text(self.source.as_bytes()).unwrap_or("")
    }

    fn line_of(&self, node: Node<'a>) -> u64 {
        node.start_position().row as u64 + 1
    }

    fn expired(&mut self) -> bool {
        self.steps = self.steps.saturating_add(1);
        if self.steps > MAX_PY_STEPS {
            self.analysis.incomplete = true;
            self.budget_exhausted = true;
            true
        } else {
            false
        }
    }

    fn mark_line(&mut self, node: Node<'a>) {
        let start = node.start_position().row as u64 + 1;
        let end = node.end_position().row as u64 + 1;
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
        let start = node.start_position().row as u64 + 1;
        let end = node.end_position().row as u64 + 1;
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
        if self.eval_depth >= MAX_PY_EVAL_DEPTH || self.expired() {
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
            "module" | "block" => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    // Nested definitions/classes can mutate outer locals via closures or
                    // `nonlocal`: mark the enclosing function incomplete and havoc captures.
                    if matches!(
                        ch.kind(),
                        "function_definition" | "decorated_definition" | "class_definition"
                    ) {
                        self.analysis.incomplete = true;
                        self.havoc_py_assigned_vars(ch, env);
                        continue;
                    }
                    let act = self.exec_stmt(ch, env);
                    if act != FlowAction::Continue {
                        return act;
                    }
                }
                FlowAction::Continue
            }
            "import_statement" | "import_from_statement" => {
                self.mark_line(node);
                record_import_node(
                    node,
                    self.source,
                    &mut self.imports,
                    &mut self.import_bindings,
                );
                FlowAction::Continue
            }
            "expression_statement" => {
                self.mark_line(node);
                let mut c = node.walk();
                for expr in node.named_children(&mut c) {
                    let _ = self.eval_expr(expr, env);
                }
                FlowAction::Continue
            }
            "return_statement" => {
                self.mark_line(node);
                let line = self.line_of(node);
                if let Some(expr) = node.named_child(0) {
                    let v = self.eval_expr(expr, env);
                    // Only treat `return` as an HTTP HTML XSS sink inside non-JSON route handlers
                    // returning non-dict/list/model values.
                    if self.is_route_handler
                        && !self.is_fastapi_json_route
                        && !is_non_html_return_expr(expr, env, self.source)
                    {
                        self.record_sink_args(line, CWE_MASK_XSS, std::slice::from_ref(&v));
                        if v.is_tainted_for(CWE_MASK_XSS) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-79",
                                rule_id: "otto.verifier.python.reflected-xss",
                                message:
                                    "Tainted data is returned directly in an HTTP response body.",
                            });
                        }
                    }
                }
                FlowAction::Return
            }
            "raise_statement" => {
                self.mark_line(node);
                FlowAction::Return
            }
            "break_statement" | "continue_statement" => {
                self.mark_line(node);
                FlowAction::Break
            }
            "if_statement" => self.exec_if(node, env),
            "try_statement" => {
                self.analysis.reachable_lines.insert(self.line_of(node));
                let before_try = env.clone();
                let mut after_body = env.clone();
                let mut body_act = FlowAction::Continue;
                if let Some(body) = node.child_by_field_name("body") {
                    body_act = self.exec_stmt(body, &mut after_body);
                }
                // Any exception can fire before or mid-way through `try`, so handlers see
                // `before_try ⊔ after_body` with try-assigned vars havoced.
                let mut except_entry = before_try.join(&after_body);
                if let Some(body) = node.child_by_field_name("body") {
                    self.havoc_py_assigned_vars(body, &mut except_entry);
                }
                let mut normal_exit = after_body.clone();
                let mut joined_exits: Option<Env> = None;
                let mut finally_body: Option<Node<'a>> = None;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    match ch.kind() {
                        "else_clause" => {
                            if let Some(b) = clause_block(ch) {
                                let _ = self.exec_stmt(b, &mut normal_exit);
                            }
                        }
                        "except_clause" | "except_group_clause" => {
                            if let Some(b) = clause_block(ch) {
                                let mut handler_env = except_entry.clone();
                                let hact = self.exec_stmt(b, &mut handler_env);
                                if hact != FlowAction::Return {
                                    joined_exits = Some(match joined_exits {
                                        Some(acc) => acc.join(&handler_env),
                                        None => handler_env,
                                    });
                                }
                            }
                        }
                        "finally_clause" => {
                            finally_body = clause_block(ch);
                        }
                        _ => {}
                    }
                }
                let mut combined = match (body_act == FlowAction::Return, joined_exits) {
                    (false, Some(h)) => normal_exit.join(&h),
                    (false, None) => normal_exit,
                    (true, Some(h)) => h,
                    (true, None) => before_try,
                };
                if let Some(fb) = finally_body {
                    let _ = self.exec_stmt(fb, &mut combined);
                }
                *env = combined;
                FlowAction::Continue
            }
            "with_statement" => {
                self.mark_line(node);
                let mut body_opt: Option<Node<'a>> = None;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if ch.kind() == "with_clause" {
                        let mut wc = ch.walk();
                        for item in ch.named_children(&mut wc) {
                            if item.kind() == "with_item" {
                                if let Some(val_n) = item.child_by_field_name("value") {
                                    let _ = self.eval_expr(val_n, env);
                                    // Bind any `as target` identifier to Unknown so stale values don't survive.
                                    self.havoc_py_pattern(val_n, env);
                                }
                            }
                        }
                    } else if ch.kind() == "block" {
                        body_opt = Some(ch);
                    }
                }
                if let Some(body) = body_opt {
                    // Model `with` with an exception-suppression edge like `try`: a context
                    // manager's `__exit__` (e.g. `contextlib.suppress`) can swallow an exception
                    // mid-body, leaving variables in `before ⊔ after` with body writes havoced.
                    let pre_body = env.clone();
                    let mut after_body = env.clone();
                    let _ = self.exec_stmt(body, &mut after_body);
                    let mut joined = pre_body.join(&after_body);
                    self.havoc_py_assigned_vars(body, &mut joined);
                    *env = joined;
                }
                FlowAction::Continue
            }
            "for_statement" | "while_statement" => {
                self.analysis.reachable_lines.insert(self.line_of(node));
                if node.kind() == "for_statement" {
                    let iter_val = node
                        .child_by_field_name("right")
                        .map(|r| self.eval_expr(r, env))
                        .unwrap_or(AbstractValue::Unknown);
                    if let Some(left) = node.child_by_field_name("left") {
                        if left.kind() == "identifier" {
                            let name = self.text(left).to_owned();
                            env.vars.insert(name.clone(), iter_val);
                            env.normalized_vars.remove(&name);
                            env.lists.remove(&name);
                            env.maps.remove(&name);
                        } else {
                            self.havoc_py_pattern(left, env);
                        }
                    }
                }
                let pre_loop = env.clone();
                // Sound loop abstraction: havoc all variables assigned in the loop body BEFORE
                // evaluating the body, and suppress dead-branch pruning while inside the loop.
                self.havoc_py_assigned_vars(node, env);
                if let Some(body) = node.child_by_field_name("body") {
                    self.in_loop_depth = self.in_loop_depth.saturating_add(1);
                    let mut loop_env = env.clone();
                    let _ = self.exec_stmt(body, &mut loop_env);
                    self.in_loop_depth = self.in_loop_depth.saturating_sub(1);
                    *env = pre_loop.join(env).join(&loop_env);
                }
                // Also run any `for`/`while` `else:` clause (runs when the loop finishes without `break`).
                let mut lc = node.walk();
                for ch in node.named_children(&mut lc) {
                    if ch.kind() == "else_clause" {
                        if let Some(eb) = clause_block(ch) {
                            let mut else_env = env.clone();
                            let _ = self.exec_stmt(eb, &mut else_env);
                            *env = env.join(&else_env);
                        }
                    }
                }
                FlowAction::Continue
            }
            "pass_statement" | "comment" => FlowAction::Continue,
            _ => {
                // Opt-in soundness: any unmodeled statement kind (`match_statement`, `global`,
                // `nonlocal`, `del`, etc.) disables refutation for this function and havocs
                // any assigned identifiers inside.
                self.analysis.incomplete = true;
                self.mark_line(node);
                self.havoc_py_assigned_vars(node, env);
                FlowAction::Continue
            }
        }
    }

    fn havoc_py_pattern(&mut self, node: Node<'a>, env: &mut Env) {
        let mut stack = vec![node];
        let mut visited = 0usize;
        while let Some(cur) = stack.pop() {
            visited += 1;
            if visited > 512 {
                self.analysis.incomplete = true;
                return;
            }
            match cur.kind() {
                "as_pattern_target" => {
                    let mut c = cur.walk();
                    for ch in cur.named_children(&mut c) {
                        stack.push(ch);
                    }
                }
                "identifier" => {
                    let name = self.text(cur);
                    let next = env.get_var(name).join(&AbstractValue::Unknown);
                    env.vars.insert(name.to_owned(), next);
                    env.normalized_vars.remove(name);
                    env.lists.remove(name);
                    env.maps.remove(name);
                }
                "pattern_list" | "tuple_pattern" | "list_pattern" | "as_pattern" => {
                    let mut c = cur.walk();
                    for ch in cur.named_children(&mut c) {
                        if cur.kind() == "as_pattern" && ch.kind() != "as_pattern_target" {
                            continue;
                        }
                        stack.push(ch);
                    }
                }
                _ => {}
            }
        }
    }

    fn havoc_py_assigned_vars(&mut self, node: Node<'a>, env: &mut Env) {
        let mut stack = vec![node];
        let mut visited = 0usize;
        while let Some(cur) = stack.pop() {
            visited += 1;
            if visited > 4_096 {
                self.analysis.incomplete = true;
                return;
            }
            match cur.kind() {
                "assignment" | "augmented_assignment" | "named_expression" => {
                    if let Some(left) = cur
                        .child_by_field_name("left")
                        .or_else(|| cur.child_by_field_name("name"))
                    {
                        if left.kind() == "identifier" {
                            let name = self.text(left);
                            self.fixed_host_url_vars.remove(name);
                            widen_var(env, name, &AbstractValue::Unknown);
                        } else if matches!(left.kind(), "subscript" | "attribute") {
                            if let Some(root) = root_identifier(left) {
                                let bname = self.text(root);
                                self.fixed_host_url_vars.remove(bname);
                                widen_var(env, bname, &AbstractValue::Unknown);
                            }
                        } else {
                            self.havoc_py_pattern(left, env);
                        }
                    }
                }
                "call" => {
                    // Mutating method calls AND plain calls inside loops/try (e.g.
                    // `parts.append(p)`, `add_arg(cmd, f)`) must widen receivers and identifier
                    // arguments!
                    let mut mname = "";
                    if let Some(func_n) = cur.child_by_field_name("function") {
                        if func_n.kind() == "attribute" {
                            mname = func_n
                                .child_by_field_name("attribute")
                                .map(|n| self.text(n))
                                .unwrap_or("");
                            if let Some(obj) = func_n.child_by_field_name("object") {
                                if let Some(root) = root_identifier(obj) {
                                    let var = self.text(root);
                                    if env.lists.contains_key(var)
                                        || env.maps.contains_key(var)
                                        || matches!(
                                            mname,
                                            "append"
                                                | "extend"
                                                | "insert"
                                                | "pop"
                                                | "remove"
                                                | "clear"
                                                | "update"
                                                | "setdefault"
                                                | "add"
                                                | "discard"
                                        )
                                    {
                                        self.fixed_host_url_vars.remove(var);
                                        widen_var(env, var, &AbstractValue::Unknown);
                                    }
                                }
                            }
                        } else {
                            mname = self.text(func_n);
                        }
                    }
                    if !matches!(
                        mname,
                        "len"
                            | "str"
                            | "int"
                            | "float"
                            | "bool"
                            | "repr"
                            | "type"
                            | "isinstance"
                            | "print"
                    ) {
                        if let Some(args_n) = cur.child_by_field_name("arguments") {
                            let mut names = Vec::new();
                            if collect_all_identifiers(args_n, self.source, &mut names) {
                                self.analysis.incomplete = true;
                            }
                            for aname in names {
                                if env.lists.contains_key(&aname)
                                    || env.maps.contains_key(&aname)
                                    || env.vars.contains_key(&aname)
                                {
                                    self.fixed_host_url_vars.remove(&aname);
                                    widen_var(env, &aname, &AbstractValue::Unknown);
                                }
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
        // Collect (Option<cond_node>, body_node) for `if`, every `elif_clause`, and `else_clause`.
        let mut branches: Vec<(Option<Node<'a>>, Node<'a>)> = Vec::new();
        let cond = node.child_by_field_name("condition");
        if let Some(cons) = node.child_by_field_name("consequence") {
            branches.push((cond, cons));
        }
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            match ch.kind() {
                "elif_clause" => {
                    let ec = ch.child_by_field_name("condition");
                    if let Some(eb) = ch.child_by_field_name("consequence") {
                        branches.push((ec, eb));
                    }
                }
                "else_clause" => {
                    if let Some(eb) = ch.child_by_field_name("body") {
                        branches.push((None, eb));
                    }
                }
                _ => {}
            }
        }

        // First try constant-condition evaluation along the if/elif/else chain.
        let mut resolved_idx: Option<usize> = None;
        let mut all_prior_false = true;
        for (idx, (cond_opt, _)) in branches.iter().enumerate() {
            match cond_opt {
                Some(cn) => match self.eval_expr(*cn, env) {
                    AbstractValue::ConstBool(true) if all_prior_false => {
                        resolved_idx = Some(idx);
                        break;
                    }
                    AbstractValue::ConstInt(n) if n != 0 && all_prior_false => {
                        resolved_idx = Some(idx);
                        break;
                    }
                    AbstractValue::ConstBool(false) | AbstractValue::ConstInt(0) => {
                        continue;
                    }
                    AbstractValue::ConstStr(s) if s.is_empty() => {
                        continue;
                    }
                    AbstractValue::ConstStr(_) if all_prior_false => {
                        resolved_idx = Some(idx);
                        break;
                    }
                    _ => {
                        all_prior_false = false;
                        break;
                    }
                },
                None if all_prior_false => {
                    resolved_idx = Some(idx);
                    break;
                }
                None => break,
            }
        }

        if let Some(chosen) = resolved_idx {
            for (idx, (_, body)) in branches.iter().enumerate() {
                if idx != chosen {
                    self.mark_pruned(*body);
                }
            }
            return self.exec_stmt(branches[chosen].1, env);
        }

        if all_prior_false {
            // Every `if`/`elif` was false and there was no `else`.
            for (_, body) in &branches {
                self.mark_pruned(*body);
            }
            return FlowAction::Continue;
        }

        // Unknown condition: run with guard refinement & bounded branch depth.
        if self.branch_depth >= MAX_UNKNOWN_BRANCH_DEPTH {
            self.analysis.incomplete = true;
            let pre = env.clone();
            let mut joined = pre.clone();
            for (idx, (cond_opt, body)) in branches.iter().enumerate() {
                let mut b_env = pre.clone();
                if idx > 0 {
                    if let Some(cn) = cond_opt {
                        let _ = self.eval_expr(*cn, &mut b_env);
                    }
                }
                let _ = self.exec_stmt(*body, &mut b_env);
                joined = joined.join(&b_env);
            }
            *env = joined;
            return FlowAction::Continue;
        }

        self.branch_depth += 1;
        let base = env.clone();
        let mut merged: Option<Env> = None;
        let mut has_else = false;
        let mut fallthrough_env = base.clone();

        for (idx, (cond_opt, body)) in branches.iter().enumerate() {
            // Conditions after the first unknown branch were not evaluated during the
            // constant-folding pass: evaluate them now so walrus assignments (`elif (x := ...)`)
            // and calls inside `elif` conditions take effect in both arm and fallthrough envs!
            if idx > 0 {
                if let Some(cn) = cond_opt {
                    let _ = self.eval_expr(*cn, &mut fallthrough_env);
                }
            }
            let mut arm_env = fallthrough_env.clone();
            if let Some(cn) = cond_opt {
                self.apply_guard_refinements(*cn, true, &mut arm_env);
                self.apply_guard_refinements(*cn, false, &mut fallthrough_env);
            } else {
                has_else = true;
            }
            let act = self.exec_stmt(*body, &mut arm_env);
            if act != FlowAction::Return {
                merged = Some(match merged {
                    Some(prev) => prev.join(&arm_env),
                    None => arm_env,
                });
            }
        }
        self.branch_depth -= 1;

        if !has_else {
            merged = Some(match merged {
                Some(prev) => prev.join(&fallthrough_env),
                None => fallthrough_env,
            });
        }

        match merged {
            Some(m) => {
                *env = m;
                FlowAction::Continue
            }
            None => FlowAction::Return,
        }
    }

    fn eval_expr(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        if self.eval_depth >= MAX_PY_EVAL_DEPTH || self.expired() {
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
            "integer" => self
                .text(node)
                .replace('_', "")
                .parse::<i64>()
                .map(AbstractValue::ConstInt)
                .unwrap_or(AbstractValue::Clean),
            "float" | "none" => AbstractValue::Clean,
            "true" => AbstractValue::ConstBool(true),
            "false" => AbstractValue::ConstBool(false),
            "string" | "concatenated_string" => self.eval_string(node, env),
            "identifier" => {
                let name = self.text(node);
                if name == "request" {
                    return AbstractValue::Tainted;
                }
                env.get_var(name)
            }
            "attribute" => self.eval_attribute(node, env),
            "subscript" => self.eval_subscript(node, env),
            "list" | "tuple" | "set" | "expression_list" => {
                let mut acc = AbstractValue::Clean;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    acc = acc.join(&self.eval_expr(ch, env));
                }
                acc
            }
            "dictionary" => {
                let mut acc = AbstractValue::Clean;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if ch.kind() == "pair" {
                        if let Some(v) = ch.child_by_field_name("value") {
                            acc = acc.join(&self.eval_expr(v, env));
                        }
                    }
                }
                acc
            }
            "unary_operator" | "not_operator" => {
                let txt = self.text(node).trim_start();
                let inner = node
                    .child_by_field_name("argument")
                    .or_else(|| node.named_child(0))
                    .map(|n| self.eval_expr(n, env))
                    .unwrap_or(AbstractValue::Unknown);
                if node.kind() == "not_operator" || txt.starts_with("not ") {
                    match inner {
                        AbstractValue::ConstBool(b) => AbstractValue::ConstBool(!b),
                        AbstractValue::ConstInt(n) => AbstractValue::ConstBool(n == 0),
                        AbstractValue::ConstStr(s) => AbstractValue::ConstBool(s.is_empty()),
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
                } else if txt.starts_with('~') {
                    // Bitwise NOT is NOT identity; leave as Clean on safe ints, Unknown otherwise.
                    if inner.is_always_safe() {
                        AbstractValue::Clean
                    } else {
                        AbstractValue::Unknown
                    }
                } else {
                    inner
                }
            }
            "binary_operator" | "boolean_operator" | "comparison_operator" => {
                self.eval_py_binary(node, env)
            }
            "conditional_expression" => {
                // Python ternary: `<consequence> if <condition> else <alternative>`
                let mut c = node.walk();
                let children: Vec<Node<'a>> = node.named_children(&mut c).collect();
                if children.len() == 3 {
                    let cond = self.eval_expr(children[1], env);
                    match cond {
                        AbstractValue::ConstBool(true) => self.eval_expr(children[0], env),
                        AbstractValue::ConstBool(false) => self.eval_expr(children[2], env),
                        _ => {
                            let mut env_a = env.clone();
                            let mut env_b = env.clone();
                            let a = self.eval_expr(children[0], &mut env_a);
                            let b = self.eval_expr(children[2], &mut env_b);
                            *env = env_a.join(&env_b);
                            a.join(&b)
                        }
                    }
                } else {
                    AbstractValue::Unknown
                }
            }
            "assignment" => self.eval_assignment(node, env),
            "named_expression" => {
                let val = node
                    .child_by_field_name("value")
                    .map(|v| self.eval_expr(v, env))
                    .unwrap_or(AbstractValue::Unknown);
                if let Some(name_n) = node.child_by_field_name("name") {
                    if name_n.kind() == "identifier" {
                        let name = self.text(name_n).to_owned();
                        self.fixed_host_url_vars.remove(&name);
                        env.vars.insert(name.clone(), val.clone());
                        env.normalized_vars.remove(&name);
                        env.lists.remove(&name);
                        env.maps.remove(&name);
                    }
                }
                val
            }
            "augmented_assignment" => {
                let left = node.child_by_field_name("left");
                let right = node.child_by_field_name("right");
                if let (Some(l), Some(r)) = (left, right) {
                    let rhs = self.eval_expr(r, env);
                    if l.kind() == "identifier" {
                        let name = self.text(l).to_owned();
                        self.fixed_host_url_vars.remove(&name);
                        env.normalized_vars.remove(&name);
                        if let Some(list_state) = env.lists.get(&name) {
                            let next = list_state.summary().join(&rhs);
                            env.lists
                                .insert(name.clone(), ListState::Opaque(next.clone()));
                            env.vars.remove(&name);
                            return next;
                        }
                        if let Some(map_state) = env.maps.get(&name) {
                            let next = map_state.summary().join(&rhs);
                            env.maps
                                .insert(name.clone(), MapState::Opaque(next.clone()));
                            env.vars.remove(&name);
                            return next;
                        }
                        let cur = env.get_var(&name);
                        let op = node
                            .child_by_field_name("operator")
                            .map(|n| self.text(n).trim_end_matches('='))
                            .unwrap_or("+");
                        let next = eval_binary(op, &cur, &rhs);
                        env.vars.insert(name, next.clone());
                        return next;
                    }
                    // Non-identifier augmented assignment (`d["q"] += t`, `self.x += t`):
                    // widen the root container/variable and disable refutation.
                    if let Some(root) = root_identifier(l) {
                        let bname = self.text(root);
                        self.fixed_host_url_vars.remove(bname);
                        widen_var(env, bname, &rhs);
                    }
                    self.analysis.incomplete = true;
                    rhs
                } else {
                    AbstractValue::Unknown
                }
            }
            "as_pattern" => node
                .named_child(0)
                .map(|c| self.eval_expr(c, env))
                .unwrap_or(AbstractValue::Unknown),
            "await" | "list_splat" | "dictionary_splat" => node
                .named_child(0)
                .map(|c| self.eval_expr(c, env))
                .unwrap_or(AbstractValue::Unknown),
            "slice" | "ellipsis" => AbstractValue::Clean,
            "call" => self.eval_call(node, env),
            _ => {
                // Opt-in soundness: lambdas, comprehensions, generators, and any unmodeled
                // expressions disable refutation for this function.
                self.analysis.incomplete = true;
                AbstractValue::Unknown
            }
        }
    }

    fn eval_string(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        if node.kind() == "concatenated_string" {
            let mut combined = AbstractValue::ConstStr(String::new());
            let mut cursor = node.walk();
            for ch in node.named_children(&mut cursor) {
                let part = self.eval_string(ch, env);
                combined = eval_binary("+", &combined, &part);
            }
            return combined;
        }
        let raw = self.text(node);
        // Check if this is an f-string with interpolations.
        let mut has_interp = false;
        let mut combined = AbstractValue::ConstStr(String::new());
        let mut cursor = node.walk();
        for ch in node.named_children(&mut cursor) {
            if ch.kind() == "interpolation" {
                has_interp = true;
                if let Some(expr) = ch
                    .child_by_field_name("expression")
                    .or_else(|| ch.named_child(0))
                {
                    let v = self.eval_expr(expr, env);
                    combined = eval_binary("+", &combined, &v);
                }
            } else if ch.kind() == "string_content" {
                combined = eval_binary(
                    "+",
                    &combined,
                    &AbstractValue::ConstStr(self.text(ch).to_owned()),
                );
            }
        }
        if has_interp {
            return combined;
        }
        parse_python_string(raw)
            .map(AbstractValue::ConstStr)
            .unwrap_or(AbstractValue::Clean)
    }

    fn eval_attribute(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let obj = node.child_by_field_name("object");
        let attr = node
            .child_by_field_name("attribute")
            .map(|n| self.text(n))
            .unwrap_or("");
        // Standard Flask/Django/FastAPI request attributes (including Django `request.FILES`).
        let obj_txt = obj.map(|o| self.text(o)).unwrap_or("");
        if (obj_txt == "request" || obj_txt == "req" || obj_txt.ends_with(".request"))
            && matches!(
                attr,
                "args"
                    | "form"
                    | "cookies"
                    | "headers"
                    | "values"
                    | "json"
                    | "data"
                    | "files"
                    | "FILES"
                    | "query_string"
                    | "full_path"
                    | "path"
                    | "GET"
                    | "POST"
                    | "COOKIES"
                    | "META"
                    | "body"
            )
        {
            return AbstractValue::Tainted;
        }
        if super::frameworks::python::is_py_framework_source_attr(self.text(node)) {
            return AbstractValue::Tainted;
        }
        // Known read-only OS/path separator constants only; never blanket-mark all uppercase
        // attributes (e.g. `req.GET`, `request.FILES`) or arbitrary `os.*`/`sys.*` (`sys.stdin`) Clean.
        if obj_txt == "os"
            && matches!(
                attr,
                "sep" | "altsep" | "pathsep" | "linesep" | "curdir" | "pardir"
            )
        {
            return AbstractValue::Clean;
        }
        if let Some(o) = obj {
            if o.kind() == "identifier" {
                let v = env.get_var(self.text(o));
                if v.is_any_tainted() {
                    return v;
                }
            }
        }
        AbstractValue::Unknown
    }

    fn eval_subscript(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let Some(val_n) = node.child_by_field_name("value") else {
            return AbstractValue::Unknown;
        };
        let sub_n = node.child_by_field_name("subscript");
        let base_val = self.eval_expr(val_n, env);

        // String/list slicing: `x[start:stop]`
        if let Some(sn) = sub_n {
            if sn.kind() == "slice" {
                if let AbstractValue::ConstStr(s) = &base_val {
                    let chars: Vec<char> = s.chars().collect();
                    let len = chars.len() as i64;
                    let txt = self.text(sn);
                    let parts: Vec<&str> = txt.split(':').collect();
                    if parts.len() == 2 {
                        let start = if parts[0].trim().is_empty() {
                            0
                        } else if let Ok(n) = parts[0].trim().parse::<i64>() {
                            if n < 0 {
                                (len + n).max(0)
                            } else {
                                n.min(len)
                            }
                        } else {
                            return AbstractValue::Clean;
                        };
                        let end = if parts[1].trim().is_empty() {
                            len
                        } else if let Ok(n) = parts[1].trim().parse::<i64>() {
                            if n < 0 {
                                (len + n).max(0)
                            } else {
                                n.min(len)
                            }
                        } else {
                            return AbstractValue::Clean;
                        };
                        if start <= end {
                            let sliced: String =
                                chars[start as usize..end as usize].iter().collect();
                            return AbstractValue::ConstStr(sliced);
                        }
                    }
                    return AbstractValue::Clean;
                }
                return base_val;
            }

            let idx_val = self.eval_expr(sn, env);
            if val_n.kind() == "identifier" {
                let name = self.text(val_n);
                // If `vars` holds a non-safe value (e.g. from another branch where `ids` was
                // tainted/unknown), let `vars` win over any stale container state!
                if let Some(vv) = env.vars.get(name) {
                    if !vv.is_always_safe() {
                        return vv.clone();
                    }
                }
                if let Some(list_st) = env.lists.get(name) {
                    return match list_st {
                        ListState::Known(items) => {
                            if let Some(i) = idx_val.as_const_int() {
                                let pos = if i < 0 { items.len() as i64 + i } else { i };
                                if pos >= 0 && (pos as usize) < items.len() {
                                    return items[pos as usize].clone();
                                }
                            }
                            if items.is_empty() {
                                AbstractValue::Unknown
                            } else {
                                list_st.summary()
                            }
                        }
                        ListState::Opaque(v) => v.clone(),
                    };
                }
                if let Some(map_st) = env.maps.get(name) {
                    return match map_st {
                        MapState::Known(entries) => {
                            if let Some(k) = idx_val.as_const_str() {
                                return entries.get(&k).cloned().unwrap_or(AbstractValue::Unknown);
                            }
                            if entries.is_empty() {
                                AbstractValue::Unknown
                            } else {
                                map_st.summary()
                            }
                        }
                        MapState::Opaque(v) => v.clone(),
                    };
                }
            }
            if let (AbstractValue::ConstStr(s), Some(i)) = (&base_val, idx_val.as_const_int()) {
                let chars: Vec<char> = s.chars().collect();
                let pos = if i < 0 { chars.len() as i64 + i } else { i };
                if pos >= 0 && (pos as usize) < chars.len() {
                    return AbstractValue::ConstStr(chars[pos as usize].to_string());
                }
            }
        }
        base_val
    }

    fn eval_py_binary(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let mut c = node.walk();
        let all: Vec<Node<'a>> = node.children(&mut c).collect();
        if node.kind() == "comparison_operator" {
            // Handle `a in b`, `a not in b`, `a == b`, `a < b`, etc.
            let named: Vec<Node<'a>> = all.iter().copied().filter(|n| n.is_named()).collect();
            if named.len() == 2 {
                let l = self.eval_expr(named[0], env);
                let r = self.eval_expr(named[1], env);
                let full = self.text(node);
                let ltxt = self.text(named[0]);
                let rtxt = self.text(named[1]);
                let mid = full
                    .strip_prefix(ltxt)
                    .and_then(|s| s.strip_suffix(rtxt))
                    .unwrap_or("")
                    .trim();
                if mid == "in" || mid == "not in" {
                    if let (AbstractValue::ConstStr(needle), AbstractValue::ConstStr(hay)) =
                        (&l, &r)
                    {
                        let found = hay.contains(needle.as_str());
                        return AbstractValue::ConstBool(if mid == "in" { found } else { !found });
                    }
                    return AbstractValue::Unknown;
                }
                if mid == "is" || mid == "is not" {
                    let eq = match (&l, &r) {
                        (AbstractValue::ConstBool(a), AbstractValue::ConstBool(b)) => Some(a == b),
                        _ if named[0].kind() == "none" && named[1].kind() == "none" => Some(true),
                        _ => None,
                    };
                    return match eq {
                        Some(same) => {
                            AbstractValue::ConstBool(if mid == "is" { same } else { !same })
                        }
                        None => AbstractValue::Unknown,
                    };
                }
                return eval_binary(mid, &l, &r);
            }
            return AbstractValue::Unknown;
        }
        let Some(left_n) = node.child_by_field_name("left") else {
            return AbstractValue::Unknown;
        };
        let Some(right_n) = node.child_by_field_name("right") else {
            return AbstractValue::Unknown;
        };
        let op = node
            .child_by_field_name("operator")
            .map(|n| self.text(n))
            .unwrap_or("");
        let l = self.eval_expr(left_n, env);
        // Short-circuit `and` / `or` must NOT unconditionally strong-update `env` via RHS walrus
        // assignments (`name or (name := "anon")`): evaluate RHS on a cloned env and join!
        if op == "and" {
            return match &l {
                AbstractValue::ConstBool(false) | AbstractValue::ConstInt(0) => l,
                AbstractValue::ConstStr(s) if s.is_empty() => l,
                AbstractValue::ConstBool(true)
                | AbstractValue::ConstInt(_)
                | AbstractValue::ConstStr(_) => self.eval_expr(right_n, env),
                _ => {
                    let mut rhs_env = env.clone();
                    let r = self.eval_expr(right_n, &mut rhs_env);
                    *env = env.join(&rhs_env);
                    l.join(&r)
                }
            };
        }
        if op == "or" {
            return match &l {
                AbstractValue::ConstBool(true) => l,
                AbstractValue::ConstInt(n) if *n != 0 => l,
                AbstractValue::ConstStr(s) if !s.is_empty() => l,
                AbstractValue::ConstBool(false) | AbstractValue::ConstInt(0) => {
                    self.eval_expr(right_n, env)
                }
                AbstractValue::ConstStr(s) if s.is_empty() => self.eval_expr(right_n, env),
                _ => {
                    let mut rhs_env = env.clone();
                    let r = self.eval_expr(right_n, &mut rhs_env);
                    *env = env.join(&rhs_env);
                    l.join(&r)
                }
            };
        }
        let r = self.eval_expr(right_n, env);
        match op {
            "**" => match (l.as_const_int(), r.as_const_int()) {
                (Some(a), Some(b)) if (0..=30).contains(&b) => i32::try_from(a)
                    .ok()
                    .and_then(|x| x.checked_pow(b as u32))
                    .map(|r| AbstractValue::ConstInt(i64::from(r)))
                    .unwrap_or(AbstractValue::Clean),
                _ => l.join(&r),
            },
            // Python `/` is true floating-point division (7/2 == 3.5, never int 3).
            "/" => {
                if l.is_always_safe() && r.is_always_safe() {
                    AbstractValue::Clean
                } else {
                    l.join(&r)
                }
            }
            "//" => match (l.as_const_int(), r.as_const_int()) {
                (Some(a), Some(b)) if b > 0 => AbstractValue::ConstInt(a.div_euclid(b)),
                _ if l.is_always_safe() && r.is_always_safe() => AbstractValue::Clean,
                _ => l.join(&r),
            },
            "%" => {
                // Python printf-style string interpolation: `"SELECT %s" % param`
                if matches!(l, AbstractValue::ConstStr(_))
                    || l.is_any_tainted()
                    || r.is_any_tainted()
                {
                    return l.join(&r);
                }
                eval_binary("%", &l, &r)
            }
            _ => eval_binary(op, &l, &r),
        }
    }

    fn eval_assignment(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let Some(left) = node.child_by_field_name("left") else {
            return AbstractValue::Unknown;
        };
        let Some(right) = node.child_by_field_name("right") else {
            return AbstractValue::Unknown;
        };

        // List literal assignment: `xs = ['a', param, 'b']`
        if left.kind() == "identifier" && right.kind() == "list" {
            let name = self.text(left).to_owned();
            self.fixed_host_url_vars.remove(&name);
            let mut aliased = Vec::new();
            if collect_escaped_identifiers(right, self.source, env, &mut aliased) {
                self.analysis.incomplete = true;
            }
            let mut items = Vec::new();
            let mut overflow = false;
            let mut overflow_val = AbstractValue::Clean;
            let mut c = right.walk();
            for ch in right.named_children(&mut c) {
                let v = self.eval_expr(ch, env);
                if items.len() < MAX_LIST_SLOTS {
                    items.push(v);
                } else {
                    overflow = true;
                    overflow_val = overflow_val.join(&v);
                }
            }
            self.widen_aliased_containers(&aliased, env);
            if overflow {
                self.analysis.incomplete = true;
                let summary = items
                    .iter()
                    .fold(overflow_val.join(&AbstractValue::Unknown), |a, b| a.join(b));
                env.lists
                    .insert(name.clone(), ListState::Opaque(summary.clone()));
                env.vars.remove(&name);
                env.normalized_vars.remove(&name);
                return summary;
            }
            let summary = ListState::Known(items.clone()).summary();
            env.lists.insert(name.clone(), ListState::Known(items));
            env.vars.remove(&name);
            env.normalized_vars.remove(&name);
            return summary;
        }

        // Dict literal assignment: `d = {'k': 'v'}`
        if left.kind() == "identifier" && right.kind() == "dictionary" {
            let name = self.text(left).to_owned();
            self.fixed_host_url_vars.remove(&name);
            let mut aliased = Vec::new();
            if collect_escaped_identifiers(right, self.source, env, &mut aliased) {
                self.analysis.incomplete = true;
            }
            let mut map = HashMap::new();
            let mut opaque_val: Option<AbstractValue> = None;
            let mut c = right.walk();
            for ch in right.named_children(&mut c) {
                if ch.kind() == "pair" {
                    if let (Some(kn), Some(vn)) = (
                        ch.child_by_field_name("key"),
                        ch.child_by_field_name("value"),
                    ) {
                        let kv = self.eval_expr(kn, env);
                        let vv = self.eval_expr(vn, env);
                        if let Some(ks) = kv.as_const_str() {
                            map.insert(ks, vv);
                        } else {
                            let next = vv.join(&AbstractValue::Unknown);
                            opaque_val = Some(match opaque_val {
                                Some(prev) => prev.join(&next),
                                None => next,
                            });
                        }
                    }
                } else {
                    // `**splat` or unmodeled dict entry -> widen to Opaque(Unknown ⊔ splat).
                    let sv = self.eval_expr(ch, env).join(&AbstractValue::Unknown);
                    opaque_val = Some(match opaque_val {
                        Some(prev) => prev.join(&sv),
                        None => sv,
                    });
                }
            }
            self.widen_aliased_containers(&aliased, env);
            if let Some(ov) = opaque_val {
                let merged = map.values().fold(ov, |a, b| a.join(b));
                env.maps
                    .insert(name.clone(), MapState::Opaque(merged.clone()));
                env.vars.remove(&name);
                env.normalized_vars.remove(&name);
                return merged;
            }
            let summary = MapState::Known(map.clone()).summary();
            env.maps.insert(name.clone(), MapState::Known(map));
            env.vars.remove(&name);
            env.normalized_vars.remove(&name);
            return summary;
        }

        // Track safe XMLParser: `parser = lxml.etree.XMLParser(resolve_entities=False)`
        if left.kind() == "identifier" && right.kind() == "call" {
            let rtxt = self.text(right);
            if rtxt.contains("XMLParser") && rtxt.contains("resolve_entities=False") {
                self.safe_xml_parsers.insert(self.text(left).to_owned());
            }
        }

        // Subscript assignment: `d[k] = v` or `session[k] = v`
        if left.kind() == "subscript" {
            let mut aliased = Vec::new();
            if collect_escaped_identifiers(right, self.source, env, &mut aliased) {
                self.analysis.incomplete = true;
            }
            let val = self.eval_expr(right, env);
            self.widen_aliased_containers(&aliased, env);
            let line = self.line_of(node);
            if let (Some(base_n), Some(sub_n)) = (
                left.child_by_field_name("value"),
                left.child_by_field_name("subscript"),
            ) {
                let base_txt = self.text(base_n);
                let key_v = self.eval_expr(sub_n, env);
                // Trust boundary violation (CWE-501): `session[k] = tainted`
                if base_txt == "session" || base_txt.ends_with(".session") {
                    let pair = [key_v.clone(), val.clone()];
                    self.record_sink_args(line, CWE_MASK_TRUST, &pair);
                    if pair.iter().any(|v| v.is_tainted_for(CWE_MASK_TRUST)) {
                        self.analysis.detected_sinks.push(SinkObservation {
                            line,
                            cwe: "CWE-501",
                            rule_id: "otto.verifier.python.trust-boundary-session",
                            message: "Untrusted input is stored in the user session.",
                        });
                    }
                }
                if base_n.kind() == "identifier" {
                    let bname = base_txt.to_owned();
                    if let Some(state) = env.lists.get_mut(&bname) {
                        let updated = match state {
                            ListState::Known(items) => {
                                if let Some(i) = key_v.as_const_int() {
                                    if i >= 0 && (i as usize) < items.len() {
                                        items[i as usize] = val.clone();
                                        true
                                    } else {
                                        false
                                    }
                                } else {
                                    false
                                }
                            }
                            ListState::Opaque(v) => {
                                *v = v.join(&val);
                                true
                            }
                        };
                        if !updated {
                            let cur = state.summary().join(&val).join(&AbstractValue::Unknown);
                            *state = ListState::Opaque(cur);
                        }
                        return val;
                    }
                    if let Some(state) = env.maps.get_mut(&bname) {
                        let updated = match state {
                            MapState::Known(entries) => {
                                if let Some(ks) = key_v.as_const_str() {
                                    entries.insert(ks, val.clone());
                                    true
                                } else {
                                    false
                                }
                            }
                            MapState::Opaque(v) => {
                                *v = v.join(&val);
                                true
                            }
                        };
                        if !updated {
                            let cur = state.summary().join(&val).join(&AbstractValue::Unknown);
                            *state = MapState::Opaque(cur);
                        }
                        return val;
                    }
                    // Subscript store on a variable NOT in `lists`/`maps` (e.g. `Clean` list from
                    // `.split()` or `[..]+[..]`): widen it AND mark incomplete!
                    self.fixed_host_url_vars.remove(&bname);
                    widen_var(env, &bname, &val);
                    self.analysis.incomplete = true;
                    return val;
                }
                // Nested subscript/attribute store (`o["a"][0] = t`, `self.cmd[0] = t`).
                if let Some(root) = root_identifier(base_n) {
                    let rname = self.text(root);
                    self.fixed_host_url_vars.remove(rname);
                    widen_var(env, rname, &val);
                }
                self.analysis.incomplete = true;
            }
            return val;
        }

        // Set literal assignment: `cols = {'id'}` — track as mutable opaque container so
        // `cols.add(tainted)` widens it instead of leaving `cols` Clean.
        if left.kind() == "identifier" && right.kind() == "set" {
            let name = self.text(left).to_owned();
            let mut acc = AbstractValue::Clean;
            let mut c = right.walk();
            for ch in right.named_children(&mut c) {
                acc = acc.join(&self.eval_expr(ch, env));
            }
            env.lists
                .insert(name.clone(), ListState::Opaque(acc.clone()));
            env.vars.remove(&name);
            env.normalized_vars.remove(&name);
            return acc;
        }

        // Aliasing a tracked mutable container (`b = a` where `a` is a list/dict/set):
        // subsequent mutations through either name would desync the other, so widen both
        // and disable refutation for this function.
        if left.kind() == "identifier" && right.kind() == "identifier" {
            let lhs_name = self.text(left);
            let rhs_name = self.text(right);
            if env.lists.contains_key(rhs_name) || env.maps.contains_key(rhs_name) {
                if env.lists.contains_key(rhs_name) {
                    env.lists.insert(
                        rhs_name.to_owned(),
                        ListState::Opaque(AbstractValue::Unknown),
                    );
                    env.lists.insert(
                        lhs_name.to_owned(),
                        ListState::Opaque(AbstractValue::Unknown),
                    );
                }
                if env.maps.contains_key(rhs_name) {
                    env.maps.insert(
                        rhs_name.to_owned(),
                        MapState::Opaque(AbstractValue::Unknown),
                    );
                    env.maps.insert(
                        lhs_name.to_owned(),
                        MapState::Opaque(AbstractValue::Unknown),
                    );
                }
                env.vars.remove(lhs_name);
                env.normalized_vars.remove(lhs_name);
                self.analysis.incomplete = true;
                return AbstractValue::Unknown;
            }
        }

        // Only mark `normalized_vars` when the RHS itself IS a path normalization call (never
        // `os.path.join(os.path.realpath(BASE), raw)` where the outer expression is unnormalized!).
        let is_normalized_rhs = right.kind() == "call"
            && right.child_by_field_name("function").is_some_and(|fn_n| {
                let ft = self.text(fn_n).trim();
                matches!(
                    ft,
                    "os.path.realpath"
                        | "realpath"
                        | "os.path.normpath"
                        | "normpath"
                        | "os.path.abspath"
                        | "abspath"
                ) || (fn_n.kind() == "attribute"
                    && fn_n.child_by_field_name("attribute").map(|n| self.text(n))
                        == Some("resolve"))
            });
        let is_fixed_host_rhs = self.branch_depth == 0
            && self.in_loop_depth == 0
            && super::frameworks::python::is_fixed_host_url_expr(self.text(right));
        let val = self.eval_expr(right, env);
        if left.kind() == "identifier" {
            let name = self.text(left).to_owned();
            if is_fixed_host_rhs {
                self.fixed_host_url_vars.insert(name.clone());
            } else {
                self.fixed_host_url_vars.remove(&name);
            }
            env.vars.insert(name.clone(), val.clone());
            if is_normalized_rhs {
                env.normalized_vars.insert(name.clone());
            } else {
                env.normalized_vars.remove(&name);
            }
            env.lists.remove(&name);
            env.maps.remove(&name);
        } else if left.kind() == "attribute" {
            // Detect Python TLS verification bypass attribute assignments:
            // `ssl._create_default_https_context = ssl._create_unverified_context`
            // `ctx.verify_mode = ssl.CERT_NONE`
            let lhs_txt = self.text(left).trim();
            let rhs_txt = self.text(right).trim();
            let is_unverified_ctx = rhs_txt.ends_with("._create_unverified_context")
                || rhs_txt == "_create_unverified_context";
            let is_cert_none = lhs_txt.ends_with(".verify_mode")
                && (rhs_txt == "CERT_NONE"
                    || rhs_txt.ends_with(".CERT_NONE")
                    || rhs_txt == "'CERT_NONE'"
                    || rhs_txt == "\"CERT_NONE\"");
            if is_unverified_ctx || is_cert_none {
                self.analysis.detected_sinks.push(SinkObservation {
                    line: self.line_of(node),
                    cwe: "CWE-295",
                    rule_id: "otto.verifier.python.insecure-tls",
                    message: "TLS certificate verification disabled via unverified SSL context or CERT_NONE.",
                });
            }
            // Attribute store (`self.cmd = cmd`, `obj.x = v`): widen the receiver root AND any
            // tracked/Clean container aliasing out on the RHS, and mark incomplete.
            let mut aliased = Vec::new();
            if collect_escaped_identifiers(right, self.source, env, &mut aliased) {
                self.analysis.incomplete = true;
            }
            self.widen_aliased_containers(&aliased, env);
            if let Some(root) = root_identifier(left) {
                let rname = self.text(root);
                if !matches!(rname, "self" | "cls") {
                    self.fixed_host_url_vars.remove(rname);
                    widen_var(env, rname, &val);
                }
            }
            self.analysis.incomplete = true;
        } else {
            // Tuple unpacking (`a, b = ...`): havoc all target identifiers to Unknown.
            self.havoc_py_pattern(left, env);
            self.analysis.incomplete = true;
        }
        val
    }

    fn eval_call(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let Some(func_n) = node.child_by_field_name("function") else {
            return AbstractValue::Unknown;
        };
        let func_txt = self.text(func_n);
        let line = self.line_of(node);

        // Evaluate positional & keyword arguments (also keeping raw kwarg AST text for SafeLoader,
        // PyMongo `$where`, fixed-host SSRF suppression, and escaped identifier args).
        let mut pos_args: Vec<AbstractValue> = Vec::new();
        let mut kw_args: HashMap<String, AbstractValue> = HashMap::new();
        let mut kw_raw: HashMap<String, String> = HashMap::new();
        let mut escaped_vars: Vec<String> = Vec::new();
        if let Some(arg_list) = node.child_by_field_name("arguments") {
            let mut c = arg_list.walk();
            for ch in arg_list.named_children(&mut c) {
                if ch.kind() == "keyword_argument" {
                    if let (Some(kn), Some(vn)) = (
                        ch.child_by_field_name("name"),
                        ch.child_by_field_name("value"),
                    ) {
                        let k = self.text(kn).to_owned();
                        kw_raw.insert(k.clone(), self.text(vn).to_owned());
                        if k == "url"
                            && vn.kind() == "identifier"
                            && self.fixed_host_url_vars.contains(self.text(vn))
                        {
                            kw_raw.insert("#fixed_host_url".to_owned(), "1".to_owned());
                        }
                        if collect_escaped_identifiers(vn, self.source, env, &mut escaped_vars) {
                            self.analysis.incomplete = true;
                        }
                        let v = self.eval_expr(vn, env);
                        kw_args.insert(k, v);
                    }
                } else {
                    let pos_idx = pos_args.len();
                    if pos_idx == 0 {
                        // Expose raw positional arg 0 under reserved key `"#0"` for PyMongo
                        // `$where`/`$function` and fixed-host SSRF inspection.
                        kw_raw.insert("#0".to_owned(), self.text(ch).to_owned());
                        if ch.kind() == "identifier"
                            && self.fixed_host_url_vars.contains(self.text(ch))
                        {
                            kw_raw.insert("#fixed_host_0".to_owned(), "1".to_owned());
                        }
                    } else if pos_idx == 1 {
                        kw_raw.insert("#1".to_owned(), self.text(ch).to_owned());
                        if ch.kind() == "identifier"
                            && self.fixed_host_url_vars.contains(self.text(ch))
                        {
                            kw_raw.insert("#fixed_host_1".to_owned(), "1".to_owned());
                        }
                    }
                    if collect_escaped_identifiers(ch, self.source, env, &mut escaped_vars) {
                        self.analysis.incomplete = true;
                    }
                    pos_args.push(self.eval_expr(ch, env));
                }
            }
        }

        let (obj_opt, mname) = if func_n.kind() == "attribute" {
            (
                func_n.child_by_field_name("object"),
                func_n
                    .child_by_field_name("attribute")
                    .map(|n| self.text(n))
                    .unwrap_or(""),
            )
        } else {
            (None, func_txt)
        };
        let obj_txt = obj_opt.map(|o| self.text(o)).unwrap_or("");

        // 1. Bounded list/dict mutations & lookups on identifier receivers. Any unmodeled method
        //    on a tracked list/dict (e.g. `update`, `extend`, `insert`, `setdefault`) widens it
        //    to Opaque(existing ⊔ args ⊔ Unknown) so stale Known state never survives.
        if let Some(obj) = obj_opt {
            if obj.kind() == "identifier" {
                let var = self.text(obj);
                if env.lists.contains_key(var) {
                    if let Some(res) = self.handle_py_list_call(var, mname, &pos_args, env) {
                        if mname == "append" && !escaped_vars.is_empty() {
                            self.widen_aliased_containers(&escaped_vars, env);
                        }
                        return res;
                    }
                    let widened = pos_args
                        .iter()
                        .chain(kw_args.values())
                        .fold(env.get_var(var).join(&AbstractValue::Unknown), |a, b| {
                            a.join(b)
                        });
                    env.lists.insert(var.to_owned(), ListState::Opaque(widened));
                }
                if env.maps.contains_key(var) {
                    if let Some(res) = self.handle_py_dict_call(var, mname, &pos_args, env) {
                        return res;
                    }
                    let widened = pos_args
                        .iter()
                        .chain(kw_args.values())
                        .fold(env.get_var(var).join(&AbstractValue::Unknown), |a, b| {
                            a.join(b)
                        });
                    env.maps.insert(var.to_owned(), MapState::Opaque(widened));
                }
            } else if !matches!(
                mname,
                "strip"
                    | "lstrip"
                    | "rstrip"
                    | "lower"
                    | "upper"
                    | "title"
                    | "encode"
                    | "decode"
                    | "replace"
                    | "split"
                    | "join"
                    | "format"
                    | "startswith"
                    | "endswith"
                    | "get"
                    | "getlist"
                    | "get_json"
                    | "get_data"
            ) {
                // Non-identifier receiver mutation (`o["a"].append(t)`, `self.items.append(t)`):
                // widen the root container/variable and disable refutation — but never treat
                // module-qualified calls (`os.path.realpath`, `urllib.parse.quote`) as mutations!
                if let Some(root) = root_identifier(obj) {
                    let rname = self.text(root);
                    if !matches!(rname, "self" | "cls" | "request" | "req")
                        && !self.import_bindings.contains_key(rname)
                        && (env.vars.contains_key(rname)
                            || env.lists.contains_key(rname)
                            || env.maps.contains_key(rname))
                    {
                        let arg_join = pos_args
                            .iter()
                            .chain(kw_args.values())
                            .fold(AbstractValue::Unknown, |a, b| a.join(b));
                        self.fixed_host_url_vars.remove(rname);
                        widen_var(env, rname, &arg_join);
                        self.analysis.incomplete = true;
                    }
                }
            }
        }

        let recv_val = obj_opt
            .map(|o| self.eval_expr(o, env))
            .unwrap_or(AbstractValue::Unknown);

        // 2. Check standard & framework Python sinks (using pre-escape argument values so
        //    e.g. `subprocess.run(cmd)` sees `cmd`'s evaluated elements before widening).
        let matched_xss_sink = self.check_py_sink(
            line, func_txt, obj_txt, mname, &recv_val, &pos_args, &kw_args, &kw_raw,
        );

        // 2b. Container / Clean-var escape: any tracked list/dict/set or `Clean` identifier
        //     (e.g. from `.split()` or `[..]+[..]`) passed as an argument to a non-read-only call
        //     (e.g. `add_args(cmd, request)`) could be mutated in place, so widen it now.
        if !matches!(
            mname,
            "len"
                | "str"
                | "int"
                | "float"
                | "bool"
                | "join"
                | "format"
                | "print"
                | "repr"
                | "type"
                | "isinstance"
        ) {
            for cname in escaped_vars {
                self.fixed_host_url_vars.remove(&cname);
                widen_var(env, &cname, &AbstractValue::Unknown);
            }
        }

        // 3. CWE-typed verified sanitizers (rejects same-file-defined functions and bare
        //    unimported names like `from re import escape`).
        if let Some(mask) = self.resolve_py_sanitizer_mask(func_txt, obj_txt, mname) {
            let input = pos_args.first().unwrap_or(&recv_val);
            return input.with_sanitized(mask);
        }

        // 3a. Django `format_html(fmt, *args)` / `format_html_join(sep, fmt, args)`:
        //     require verified Django module/import qualifier (never a same-file shadow or arbitrary
        //     receiver) and a provably safe format-string template.
        let is_django_format_html = !self.file_defined_fns.contains(mname)
            && (obj_txt == "html"
                || obj_txt.ends_with("django.utils.html")
                || (obj_txt.is_empty() && self.imports.iter().any(|i| i.contains("django"))));
        if is_django_format_html
            && mname == "format_html"
            && pos_args.first().is_some_and(AbstractValue::is_always_safe)
        {
            let folded = pos_args
                .iter()
                .skip(1)
                .chain(kw_args.values())
                .fold(AbstractValue::Clean, |a, b| a.join(b));
            return folded.with_sanitized(CWE_MASK_XSS);
        }
        if is_django_format_html
            && mname == "format_html_join"
            && pos_args.get(1).is_some_and(AbstractValue::is_always_safe)
        {
            let folded = pos_args
                .iter()
                .skip(2)
                .chain(kw_args.values())
                .fold(AbstractValue::Clean, |a, b| a.join(b));
            return folded.with_sanitized(CWE_MASK_XSS);
        }
        // Flask `render_template_string("static {{ x }}", x=tainted)`: Flask auto-escapes
        // template context variables when the template source (arg 0) is a constant literal.
        if !self.file_defined_fns.contains(mname)
            && (func_txt == "render_template_string"
                || func_txt.ends_with(".render_template_string"))
            && pos_args.first().is_some_and(AbstractValue::is_always_safe)
        {
            let folded = pos_args
                .iter()
                .skip(1)
                .chain(kw_args.values())
                .fold(AbstractValue::Clean, |a, b| a.join(b));
            return folded.with_sanitized(CWE_MASK_XSS);
        }

        // 3b. Auto-escaping template & JSON/redirect response builders:
        //     - Never apply when `check_py_sink` matched an XSS sink on this call, or when a
        //       bare call is shadowed by a same-file function definition.
        //     - Bare `Response(...)` is treated as safe ONLY when Django REST Framework is
        //       imported OR an explicit non-HTML content_type/mimetype/media_type is passed
        //       (preventing Flask/Starlette `Response(response=unknown)` from falsely refuting XSS!).
        let is_bare_local_fn = obj_opt.is_none() && self.file_defined_fns.contains(mname);
        let is_bare_response = func_txt == "Response";
        let bare_response_is_safe = !is_bare_response
            || self.imports.iter().any(|i| i.contains("rest_framework"))
            || ["content_type", "mimetype", "media_type"].iter().any(|k| {
                kw_raw.get(*k).is_some_and(|v| {
                    let lv = v.to_ascii_lowercase();
                    !lv.contains("html") && !lv.contains("xml") && !lv.contains("svg")
                })
            });
        if !matched_xss_sink
            && !is_bare_local_fn
            && bare_response_is_safe
            && super::frameworks::python::is_py_safe_response_call(func_txt)
        {
            let folded = pos_args
                .iter()
                .chain(kw_args.values())
                .fold(AbstractValue::Clean, |a, b| a.join(b));
            return folded.with_sanitized(CWE_MASK_XSS);
        }

        // 4. External input sources (built-in + 26-framework catalog).
        if is_py_source_call(func_txt, obj_txt, mname)
            || super::frameworks::python::is_py_framework_source_call(func_txt, obj_txt, mname)
        {
            return AbstractValue::Tainted;
        }

        // 5. Pure Python string/encoding/numeric conversions (including kwargs!), never shadowed
        //    by a same-file local definition.
        if !is_bare_local_fn {
            if let Some(res) = eval_py_pure_call(
                func_txt,
                obj_opt.is_some(),
                mname,
                &recv_val,
                &pos_args,
                &kw_args,
            ) {
                return res;
            }
        }

        // 6. Conservative taint propagation for unmodeled calls: never preserve `Sanitized` masks
        //    through unknown calls, and widen an untracked mutable identifier receiver (e.g. a
        //    user object or set mutated via `obj.add(tainted)`). Never widen immutable `str`
        //    read-only predicates/transforms (e.g. `resolved.startswith("/srv/")` MUST NOT wipe
        //    `normalized_vars` during `if` condition evaluation!).
        if let Some(obj) = obj_opt {
            if obj.kind() == "identifier"
                && !matches!(
                    mname,
                    "startswith"
                        | "endswith"
                        | "find"
                        | "rfind"
                        | "index"
                        | "rindex"
                        | "count"
                        | "isdigit"
                        | "isalnum"
                        | "isalpha"
                        | "isascii"
                        | "isdecimal"
                        | "isnumeric"
                        | "islower"
                        | "isupper"
                        | "isspace"
                        | "strip"
                        | "lstrip"
                        | "rstrip"
                        | "lower"
                        | "upper"
                        | "title"
                        | "casefold"
                        | "split"
                        | "rsplit"
                        | "splitlines"
                        | "partition"
                        | "rpartition"
                        | "replace"
                        | "encode"
                        | "decode"
                        | "format"
                        | "removeprefix"
                        | "removesuffix"
                )
            {
                let var = self.text(obj);
                if env.vars.contains_key(var) {
                    let arg_join = pos_args
                        .iter()
                        .chain(kw_args.values())
                        .fold(AbstractValue::Unknown, |a, b| a.join(b));
                    self.fixed_host_url_vars.remove(var);
                    widen_var(env, var, &arg_join);
                }
            }
        }
        if matches!(recv_val, AbstractValue::Tainted)
            || pos_args
                .iter()
                .chain(kw_args.values())
                .any(|a| matches!(a, AbstractValue::Tainted))
        {
            AbstractValue::Tainted
        } else {
            AbstractValue::Unknown
        }
    }

    fn handle_py_list_call(
        &self,
        var: &str,
        mname: &str,
        args: &[AbstractValue],
        env: &mut Env,
    ) -> Option<AbstractValue> {
        match mname {
            "append" => {
                let v = args.first().cloned().unwrap_or(AbstractValue::Unknown);
                if let Some(ListState::Known(items)) = env.lists.get_mut(var) {
                    if items.len() < MAX_LIST_SLOTS {
                        items.push(v);
                        return Some(AbstractValue::Clean);
                    }
                }
                let s = env
                    .lists
                    .get(var)
                    .map(ListState::summary)
                    .unwrap_or(AbstractValue::Unknown);
                env.lists
                    .insert(var.to_owned(), ListState::Opaque(s.join(&v)));
                Some(AbstractValue::Clean)
            }
            "pop" => {
                if let Some(ListState::Known(items)) = env.lists.get_mut(var) {
                    if items.is_empty() {
                        return Some(AbstractValue::Clean);
                    }
                    let idx = args
                        .first()
                        .and_then(AbstractValue::as_const_int)
                        .unwrap_or(items.len() as i64 - 1);
                    let pos = if idx < 0 {
                        items.len() as i64 + idx
                    } else {
                        idx
                    };
                    if pos >= 0 && (pos as usize) < items.len() {
                        return Some(items.remove(pos as usize));
                    }
                }
                env.lists.get(var).map(ListState::summary)
            }
            "clear" => {
                env.lists
                    .insert(var.to_owned(), ListState::Known(Vec::new()));
                Some(AbstractValue::Clean)
            }
            _ => None,
        }
    }

    fn handle_py_dict_call(
        &self,
        var: &str,
        mname: &str,
        args: &[AbstractValue],
        env: &mut Env,
    ) -> Option<AbstractValue> {
        match mname {
            "get" => {
                let default_v = args.get(1).cloned().unwrap_or(AbstractValue::Clean);
                match env.maps.get(var) {
                    Some(MapState::Known(entries)) => {
                        if let Some(k) = args.first().and_then(AbstractValue::as_const_str) {
                            return Some(entries.get(&k).cloned().unwrap_or(default_v));
                        }
                        Some(MapState::Known(entries.clone()).summary().join(&default_v))
                    }
                    Some(MapState::Opaque(v)) => Some(v.join(&default_v)),
                    None => None,
                }
            }
            "pop" => {
                let default_v = args.get(1).cloned().unwrap_or(AbstractValue::Clean);
                if let Some(MapState::Known(entries)) = env.maps.get_mut(var) {
                    if let Some(k) = args.first().and_then(AbstractValue::as_const_str) {
                        return Some(entries.remove(&k).unwrap_or(default_v));
                    }
                }
                env.maps.get(var).map(|m| m.summary().join(&default_v))
            }
            "clear" => {
                env.maps
                    .insert(var.to_owned(), MapState::Known(HashMap::new()));
                Some(AbstractValue::Clean)
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_py_sink(
        &mut self,
        line: u64,
        func_txt: &str,
        obj_txt: &str,
        mname: &str,
        recv_val: &AbstractValue,
        pos_args: &[AbstractValue],
        kw_args: &HashMap<String, AbstractValue>,
        kw_raw: &HashMap<String, String>,
    ) -> bool {
        // 0. TLS verification bypass (CWE-295): checked independently so a call like
        //    `requests.get(tainted_url, verify=False)` can report both SSRF and TLS bypass,
        //    and `requests.get("https://api.example.com", verify=False)` still reports CWE-295.
        self.check_py_tls_bypass(line, func_txt, obj_txt, mname, kw_args, kw_raw);

        if self.check_py_builtin_sink(
            line, func_txt, obj_txt, mname, recv_val, pos_args, kw_args, kw_raw,
        ) {
            return false;
        }
        if let Some(hit) = super::frameworks::python::match_py_framework_sink(
            func_txt,
            obj_txt,
            mname,
            pos_args,
            kw_args,
            kw_raw,
            &self.imports,
        ) {
            self.record_py_framework_hit(line, hit, Some(recv_val), pos_args);
            return hit.cwe == "CWE-79";
        }
        false
    }

    fn record_py_framework_hit(
        &mut self,
        line: u64,
        hit: super::frameworks::FrameworkSinkHit,
        recv: Option<&AbstractValue>,
        pos_args: &[AbstractValue],
    ) {
        if hit.scope == super::frameworks::SinkArgScope::Unconditional {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: hit.cwe,
                rule_id: hit.rule_id,
                message: hit.message,
            });
            return;
        }
        let relevant = hit.relevant_args(recv, pos_args);
        if relevant.is_empty() {
            return;
        }
        if hit.mask != 0 {
            self.record_sink_args(line, hit.mask, &relevant);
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

    /// Detects Python TLS certificate verification bypasses (CWE-295):
    /// - `requests.*(..., verify=False)` / `httpx.*(..., verify=False)` / `session.*(..., verify=False)`
    /// - `ssl._create_unverified_context(...)`
    /// - `urllib3` `PoolManager(..., cert_reqs='CERT_NONE')` / `HTTPSConnectionPool(..., cert_reqs='CERT_NONE')`
    /// - `aiohttp` `ssl=False`
    fn check_py_tls_bypass(
        &mut self,
        line: u64,
        func_txt: &str,
        obj_txt: &str,
        mname: &str,
        kw_args: &HashMap<String, AbstractValue>,
        kw_raw: &HashMap<String, String>,
    ) {
        let verify_false = matches!(kw_args.get("verify"), Some(AbstractValue::ConstBool(false)))
            || kw_raw.get("verify").is_some_and(|r| r.trim() == "False");
        if verify_false {
            let resolved_obj = self.resolve_imported_prefix(obj_txt);
            let obj_lower = obj_txt.to_ascii_lowercase();
            let http_ctx = matches!(
                resolved_obj.as_str(),
                "requests" | "requests.api" | "httpx" | "aiohttp"
            ) || obj_lower.contains("requests")
                || obj_lower.contains("httpx")
                || obj_lower.contains("session")
                || obj_lower.contains("client")
                || self
                    .imports
                    .iter()
                    .any(|i| i.contains("requests") || i.contains("httpx"));
            if http_ctx {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-295",
                    rule_id: "otto.verifier.python.insecure-tls",
                    message: "TLS certificate verification disabled via verify=False.",
                });
                return;
            }
        }

        let resolved_func = if obj_txt.is_empty() {
            self.import_bindings
                .get(func_txt)
                .cloned()
                .unwrap_or_else(|| func_txt.to_owned())
        } else {
            format!("{}.{mname}", self.resolve_imported_prefix(obj_txt))
        };
        if resolved_func == "ssl._create_unverified_context"
            || mname == "_create_unverified_context"
        {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-295",
                rule_id: "otto.verifier.python.insecure-tls",
                message:
                    "TLS certificate verification disabled via ssl._create_unverified_context.",
            });
            return;
        }

        if let Some(cert_reqs) = kw_raw.get("cert_reqs") {
            let cleaned = cert_reqs.trim().trim_matches(['\'', '"']);
            if cleaned == "CERT_NONE" || cleaned.ends_with(".CERT_NONE") {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-295",
                    rule_id: "otto.verifier.python.insecure-tls",
                    message: "TLS certificate verification disabled via cert_reqs='CERT_NONE'.",
                });
                return;
            }
        }

        let ssl_false = matches!(kw_args.get("ssl"), Some(AbstractValue::ConstBool(false)))
            || kw_raw.get("ssl").is_some_and(|r| r.trim() == "False");
        if ssl_false && self.imports.iter().any(|i| i.contains("aiohttp")) {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-295",
                rule_id: "otto.verifier.python.insecure-tls",
                message: "TLS certificate verification disabled via aiohttp ssl=False.",
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_py_builtin_sink(
        &mut self,
        line: u64,
        func_txt: &str,
        obj_txt: &str,
        mname: &str,
        recv_val: &AbstractValue,
        pos_args: &[AbstractValue],
        kw_args: &HashMap<String, AbstractValue>,
        kw_raw: &HashMap<String, String>,
    ) -> bool {
        // 1. Path traversal (CWE-22): `open` / `codecs.open` / `io.open`, plus `Path` I/O methods
        //    (`read_text`, `read_bytes`, `write_text`, `write_bytes`, `p.open()`). `Path(...)`
        //    itself is a taint-carrying path builder value, NOT a sink!
        if func_txt == "open" || func_txt == "codecs.open" || func_txt == "io.open" {
            if !pos_args.is_empty() {
                self.record_sink_args(line, CWE_MASK_PATH, pos_args);
                if pos_args.iter().any(|p| p.is_tainted_for(CWE_MASK_PATH)) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-22",
                        rule_id: "otto.verifier.python.path-traversal",
                        message: "Tainted path reaches filesystem open API.",
                    });
                }
            }
            return true;
        }
        if !obj_txt.is_empty()
            && matches!(
                mname,
                "read_text" | "read_bytes" | "write_text" | "write_bytes" | "open"
            )
            && !matches!(
                obj_txt,
                "codecs"
                    | "io"
                    | "os"
                    | "urllib"
                    | "webbrowser"
                    | "aiofiles"
                    | "gzip"
                    | "bz2"
                    | "lzma"
                    | "tarfile"
                    | "shelve"
                    | "dbm"
                    | "wave"
            )
        {
            self.record_sink_args(line, CWE_MASK_PATH, std::slice::from_ref(recv_val));
            if recv_val.is_tainted_for(CWE_MASK_PATH) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-22",
                    rule_id: "otto.verifier.python.path-traversal",
                    message: "Tainted pathlib.Path reaches filesystem I/O API.",
                });
            }
            return true;
        }

        // 2. Command Injection (CWE-78): os.system / os.popen / subprocess.*
        if matches!(func_txt, "os.system" | "os.popen")
            || (obj_txt == "subprocess"
                && matches!(
                    mname,
                    "run" | "Popen" | "call" | "check_call" | "check_output" | "getoutput"
                ))
        {
            if let Some(cmd) = pos_args.first() {
                self.record_sink_args(line, CWE_MASK_CMDI, std::slice::from_ref(cmd));
                if cmd.is_tainted_for(CWE_MASK_CMDI) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-78",
                        rule_id: "otto.verifier.python.command-injection",
                        message: "Tainted command reaches OS process execution.",
                    });
                }
            }
            return true;
        }

        // 3. Code Injection (CWE-94/95): eval / exec
        if matches!(func_txt, "eval" | "exec") {
            if let Some(code) = pos_args.first() {
                self.record_sink_args(line, CWE_MASK_CODE, std::slice::from_ref(code));
                if code.is_tainted_for(CWE_MASK_CODE) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-94",
                        rule_id: "otto.verifier.python.code-injection",
                        message: "Tainted input reaches dynamic Python eval()/exec().",
                    });
                }
            }
            return true;
        }

        // 4. Deserialization (CWE-502): pickle.loads / yaml.load / marshal.loads
        let is_safe_loader_raw = |raw: &str| {
            raw.contains("SafeLoader")
                || raw.contains("CSafeLoader")
                || raw.contains("BaseLoader")
                || raw.contains("CBaseLoader")
        };
        let safe_yaml_loader = kw_raw.get("Loader").is_some_and(|r| is_safe_loader_raw(r))
            || kw_raw.get("#1").is_some_and(|r| is_safe_loader_raw(r));
        if matches!(
            func_txt,
            "pickle.loads"
                | "pickle.load"
                | "_pickle.loads"
                | "_pickle.load"
                | "cPickle.loads"
                | "cPickle.load"
                | "dill.loads"
                | "dill.load"
                | "marshal.loads"
                | "marshal.load"
        ) || (func_txt == "yaml.load" && !safe_yaml_loader)
        {
            if let Some(data) = pos_args.first() {
                self.record_sink_args(line, CWE_MASK_DESER, std::slice::from_ref(data));
                if data.is_tainted_for(CWE_MASK_DESER) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-502",
                        rule_id: "otto.verifier.python.unsafe-deserialization",
                        message: "Untrusted data reaches unsafe Python deserialization.",
                    });
                }
            }
            return true;
        }

        // 5. XPath Injection (CWE-643): lxml.etree.XPath(q) / .xpath(q)
        //    (SQL `execute`/`executemany` and `redirect` are handled by `frameworks::python`
        //    so `executor.execute(...)` exemptions and keyword arguments work cleanly.)
        if mname == "XPath" || mname == "xpath" {
            if let Some(q) = pos_args.first() {
                self.record_sink_args(line, CWE_MASK_XPATHI, std::slice::from_ref(q));
                if q.is_tainted_for(CWE_MASK_XPATHI) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-643",
                        rule_id: "otto.verifier.python.xpath-injection",
                        message: "Tainted expression reaches XPath evaluation.",
                    });
                }
            }
            return true;
        }

        // 6. Weak cryptographic hash (CWE-328): hashlib.md5 / hashlib.sha1 / hashlib.new("md5")
        //    (including `from hashlib import md5` and aliased `import hashlib as h`).
        //    Honor `usedforsecurity=False`.
        let non_security_hash = matches!(
            kw_args.get("usedforsecurity"),
            Some(AbstractValue::ConstBool(false))
        ) || kw_raw
            .get("usedforsecurity")
            .is_some_and(|raw| raw.trim() == "False");
        let resolved_hash_func = if obj_txt.is_empty() {
            self.import_bindings
                .get(func_txt)
                .cloned()
                .unwrap_or_else(|| func_txt.to_owned())
        } else {
            let resolved_obj = self.resolve_imported_prefix(obj_txt);
            format!("{resolved_obj}.{mname}")
        };
        if matches!(resolved_hash_func.as_str(), "hashlib.md5" | "hashlib.sha1")
            && !non_security_hash
        {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-328",
                rule_id: "otto.verifier.python.weak-hash",
                message: "Weak cryptographic hash algorithm (MD5/SHA-1) used.",
            });
            return true;
        }
        if resolved_hash_func == "hashlib.new" && !non_security_hash {
            if let Some(AbstractValue::ConstStr(alg)) = pos_args.first() {
                if is_weak_hash_algorithm(alg) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-328",
                        rule_id: "otto.verifier.python.weak-hash",
                        message: "Weak cryptographic hash algorithm passed to hashlib.new().",
                    });
                }
            }
            return true;
        }

        // 10. Insecure Cookie (CWE-614): response.set_cookie(..., secure=False)
        if mname == "set_cookie" {
            if let Some(AbstractValue::ConstBool(false)) = kw_args.get("secure") {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-614",
                    rule_id: "otto.verifier.python.insecure-cookie",
                    message: "Cookie is explicitly configured with secure=False.",
                });
            }
            return true;
        }

        // 11. XXE (CWE-611): lxml.etree.parse / fromstring (stdlib xml.etree disables external
        //     entities by default and is NOT vulnerable to XXE, even if lxml is also imported!).
        let resolved_obj = self.resolve_imported_prefix(obj_txt);
        let is_stdlib_or_defused = resolved_obj.starts_with("xml.")
            || obj_txt.starts_with("xml.")
            || resolved_obj.contains("defused")
            || obj_txt.contains("defused")
            || obj_txt.contains("ElementTree")
            || obj_txt == "ET";
        let is_lxml = !is_stdlib_or_defused
            && (resolved_obj.starts_with("lxml.")
                || resolved_obj == "lxml"
                || (obj_txt == "etree"
                    && self
                        .imports
                        .iter()
                        .any(|i| i.contains("lxml") && i.contains("etree"))));
        if matches!(mname, "parse" | "fromstring") && is_lxml {
            if let Some(xml_arg) = pos_args.first() {
                self.record_sink_args(line, CWE_MASK_XXE, std::slice::from_ref(xml_arg));
                if xml_arg.is_tainted_for(CWE_MASK_XXE) && self.safe_xml_parsers.is_empty() {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-611",
                        rule_id: "otto.verifier.python.xxe",
                        message: "Untrusted XML reaches parser without entity resolution disabled.",
                    });
                }
            }
            return true;
        }
        false
    }

    fn eval_py_literal_only(&self, node: Node<'a>, depth: u8) -> AbstractValue {
        if depth > 4 {
            return AbstractValue::Unknown;
        }
        match node.kind() {
            "parenthesized_expression" => node
                .named_child(0)
                .map(|c| self.eval_py_literal_only(c, depth + 1))
                .unwrap_or(AbstractValue::Unknown),
            "integer" => self
                .text(node)
                .replace('_', "")
                .parse::<i64>()
                .map(AbstractValue::ConstInt)
                .unwrap_or(AbstractValue::Clean),
            "float" | "none" => AbstractValue::Clean,
            "true" => AbstractValue::ConstBool(true),
            "false" => AbstractValue::ConstBool(false),
            "string" => {
                let raw = self.text(node).trim();
                let unprefixed = raw.trim_start_matches(['r', 'R', 'b', 'B', 'u', 'U']);
                if (unprefixed.starts_with("\"\"\"")
                    && unprefixed.ends_with("\"\"\"")
                    && unprefixed.len() >= 6)
                    || (unprefixed.starts_with("'''")
                        && unprefixed.ends_with("'''")
                        && unprefixed.len() >= 6)
                {
                    AbstractValue::ConstStr(unprefixed[3..unprefixed.len() - 3].to_owned())
                } else if unprefixed.len() >= 2
                    && ((unprefixed.starts_with('"') && unprefixed.ends_with('"'))
                        || (unprefixed.starts_with('\'') && unprefixed.ends_with('\'')))
                {
                    AbstractValue::ConstStr(unprefixed[1..unprefixed.len() - 1].to_owned())
                } else {
                    AbstractValue::Clean
                }
            }
            _ => AbstractValue::Unknown,
        }
    }

    /// Linear O(N) fallback scan over `root` executed ONLY when abstract interpretation
    /// hits `MAX_PY_STEPS` or `MAX_PY_EVAL_DEPTH`.
    ///
    /// Guarantees standalone Python AST detectors (`verify=False`, weak hashes,
    /// `set_cookie(secure=False)`, unconditional framework rules) still fire in giant functions.
    fn scan_standalone_sinks_fallback(&mut self, root: Node<'a>, skip_nested_defs: bool) {
        let mut seen: HashSet<(u64, &'static str)> = self
            .analysis
            .detected_sinks
            .iter()
            .map(|s| (s.line, s.rule_id))
            .collect();

        let mut stack: Vec<Node<'a>> = vec![root];
        let mut visited = 0usize;

        while let Some(node) = stack.pop() {
            visited += 1;
            if visited > MAX_PY_STANDALONE_SCAN_NODES {
                break;
            }
            if skip_nested_defs
                && node.id() != root.id()
                && matches!(node.kind(), "function_definition" | "class_definition")
            {
                continue;
            }
            if node.kind() == "call" {
                if let Some(func_n) = node.child_by_field_name("function") {
                    let func_txt = self.text(func_n);
                    let line = self.line_of(node);
                    let mut pos_args: Vec<AbstractValue> = Vec::new();
                    let mut kw_args: HashMap<String, AbstractValue> = HashMap::new();
                    let mut kw_raw: HashMap<String, String> = HashMap::new();
                    if let Some(arg_list) = node.child_by_field_name("arguments") {
                        let mut c = arg_list.walk();
                        for ch in arg_list.named_children(&mut c) {
                            if ch.kind() == "keyword_argument" {
                                if let (Some(kn), Some(vn)) = (
                                    ch.child_by_field_name("name"),
                                    ch.child_by_field_name("value"),
                                ) {
                                    let k = self.text(kn).to_owned();
                                    kw_raw.insert(k.clone(), self.text(vn).to_owned());
                                    kw_args.insert(k, self.eval_py_literal_only(vn, 0));
                                }
                            } else {
                                let idx = pos_args.len();
                                if idx == 0 {
                                    kw_raw.insert("#0".to_owned(), self.text(ch).to_owned());
                                } else if idx == 1 {
                                    kw_raw.insert("#1".to_owned(), self.text(ch).to_owned());
                                }
                                pos_args.push(self.eval_py_literal_only(ch, 0));
                            }
                        }
                    }
                    let (obj_txt, mname) = if func_n.kind() == "attribute" {
                        (
                            func_n
                                .child_by_field_name("object")
                                .map(|n| self.text(n))
                                .unwrap_or(""),
                            func_n
                                .child_by_field_name("attribute")
                                .map(|n| self.text(n))
                                .unwrap_or(""),
                        )
                    } else {
                        ("", func_txt)
                    };

                    let before = self.analysis.detected_sinks.len();
                    self.check_py_tls_bypass(line, func_txt, obj_txt, mname, &kw_args, &kw_raw);

                    // Weak cryptographic hash (CWE-328), honoring `usedforsecurity=False`.
                    let non_security_hash = matches!(
                        kw_args.get("usedforsecurity"),
                        Some(AbstractValue::ConstBool(false))
                    ) || kw_raw
                        .get("usedforsecurity")
                        .is_some_and(|raw| raw.trim() == "False");
                    let resolved_hash_func = if obj_txt.is_empty() {
                        self.import_bindings
                            .get(func_txt)
                            .cloned()
                            .unwrap_or_else(|| func_txt.to_owned())
                    } else {
                        format!("{}.{mname}", self.resolve_imported_prefix(obj_txt))
                    };
                    if matches!(resolved_hash_func.as_str(), "hashlib.md5" | "hashlib.sha1")
                        && !non_security_hash
                    {
                        self.analysis.detected_sinks.push(SinkObservation {
                            line,
                            cwe: "CWE-328",
                            rule_id: "otto.verifier.python.weak-hash",
                            message: "Weak cryptographic hash algorithm (MD5/SHA-1) used.",
                        });
                    } else if resolved_hash_func == "hashlib.new" && !non_security_hash {
                        if let Some(AbstractValue::ConstStr(alg)) = pos_args.first() {
                            if is_weak_hash_algorithm(alg) {
                                self.analysis.detected_sinks.push(SinkObservation {
                                    line,
                                    cwe: "CWE-328",
                                    rule_id: "otto.verifier.python.weak-hash",
                                    message:
                                        "Weak cryptographic hash algorithm passed to hashlib.new().",
                                });
                            }
                        }
                    }

                    // Insecure Cookie (CWE-614): `set_cookie(..., secure=False)`
                    if mname == "set_cookie"
                        && matches!(kw_args.get("secure"), Some(AbstractValue::ConstBool(false)))
                    {
                        self.analysis.detected_sinks.push(SinkObservation {
                            line,
                            cwe: "CWE-614",
                            rule_id: "otto.verifier.python.insecure-cookie",
                            message: "Cookie is explicitly configured with secure=False.",
                        });
                    }

                    // Unconditional framework rules (JWT alg=none, ReDoS, etc.).
                    if let Some(hit) = super::frameworks::python::match_py_framework_sink(
                        func_txt,
                        obj_txt,
                        mname,
                        &pos_args,
                        &kw_args,
                        &kw_raw,
                        &self.imports,
                    ) {
                        if hit.scope == super::frameworks::SinkArgScope::Unconditional {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: hit.cwe,
                                rule_id: hit.rule_id,
                                message: hit.message,
                            });
                        }
                    }

                    // Deduplicate any newly added sinks against already-seen (line, rule_id).
                    if self.analysis.detected_sinks.len() > before {
                        let tail = self.analysis.detected_sinks.split_off(before);
                        for obs in tail {
                            if seen.insert((obs.line, obs.rule_id)) {
                                self.analysis.detected_sinks.push(obs);
                            }
                        }
                    }
                }
            }

            let mut c = node.walk();
            for ch in node.named_children(&mut c) {
                stack.push(ch);
            }
        }
    }

    fn widen_aliased_containers(&mut self, names: &[String], env: &mut Env) {
        if names.is_empty() {
            return;
        }
        for name in names {
            self.fixed_host_url_vars.remove(name);
            widen_var(env, name, &AbstractValue::Unknown);
        }
        self.analysis.incomplete = true;
    }

    /// Resolves the leading identifier of a dotted prefix through `self.import_bindings`
    /// (e.g. `import xml.etree.ElementTree as ET` -> `"ET"` becomes `"xml.etree.ElementTree"`).
    fn resolve_imported_prefix(&self, prefix: &str) -> String {
        if prefix.is_empty() {
            return String::new();
        }
        if let Some(exact) = self.import_bindings.get(prefix) {
            return exact.clone();
        }
        if let Some((head, tail)) = prefix.split_once('.') {
            if let Some(bound) = self.import_bindings.get(head) {
                return format!("{bound}.{tail}");
            }
        }
        prefix.to_owned()
    }

    /// Resolves a sanitizer call against `file_defined_fns`, `import_bindings`, and the framework
    /// catalog: same-file definitions and unimported bare names (or `from re import escape`) are
    /// never credited as sanitizers.
    fn resolve_py_sanitizer_mask(&self, func_txt: &str, obj_txt: &str, mname: &str) -> Option<u16> {
        if obj_txt.is_empty() {
            if self.file_defined_fns.contains(func_txt) {
                return None;
            }
            if let Some(resolved) = self.import_bindings.get(func_txt) {
                let res_mname = resolved.rsplit('.').next().unwrap_or(mname);
                return super::frameworks::python::py_framework_sanitizer_mask(
                    resolved,
                    res_mname,
                    &self.imports,
                );
            }
            return super::frameworks::python::py_framework_sanitizer_mask(
                func_txt,
                mname,
                &self.imports,
            );
        }
        if matches!(obj_txt, "self" | "cls") && self.file_defined_fns.contains(mname) {
            return None;
        }
        let resolved_obj = self.resolve_imported_prefix(obj_txt);
        let resolved_func = format!("{resolved_obj}.{mname}");
        super::frameworks::python::py_framework_sanitizer_mask(&resolved_func, mname, &self.imports)
    }

    fn apply_guard_refinements(&mut self, mut cond: Node<'a>, mut holds: bool, env: &mut Env) {
        // Iterative loop over `not` / parentheses with explicit depth cap (prevents stack overflow
        // on adversarial `if not not ... x:` inputs).
        for _ in 0..MAX_PY_GUARD_DEPTH {
            match cond.kind() {
                "parenthesized_expression" => {
                    if let Some(inner) = cond.named_child(0) {
                        cond = inner;
                    } else {
                        return;
                    }
                }
                "not_operator" => {
                    if let Some(inner) = cond
                        .child_by_field_name("argument")
                        .or_else(|| cond.named_child(0))
                    {
                        cond = inner;
                        holds = !holds;
                    } else {
                        return;
                    }
                }
                _ => break,
            }
        }
        // `if normalized_var.startswith(base):` -> ONLY when `normalized_var` came directly from
        // `realpath`/`normpath`/`.resolve()` AND `base` is a non-trivial base directory (never `"/"`).
        if holds && cond.kind() == "call" {
            let prefix_ok = cond
                .child_by_field_name("arguments")
                .and_then(|al| al.named_child(0))
                .is_some_and(|arg| {
                    let arg_val = self.eval_expr(arg, env);
                    is_nontrivial_base_prefix(&arg_val, self.text(arg))
                });
            if !prefix_ok {
                return;
            }
            if let Some(f) = cond.child_by_field_name("function") {
                if f.kind() == "attribute" {
                    let m = f
                        .child_by_field_name("attribute")
                        .map(|n| self.text(n))
                        .unwrap_or("");
                    if m == "startswith" {
                        if let Some(o) = f.child_by_field_name("object") {
                            let otxt = self.text(o);
                            if o.kind() == "identifier" && env.normalized_vars.contains(otxt) {
                                let cur = env.get_var(otxt);
                                env.vars
                                    .insert(otxt.to_owned(), cur.with_sanitized(CWE_MASK_PATH));
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Widens `name` across `lists`, `maps`, and `vars` (preserving taint while clearing any stale
/// constant/normalized state).
fn widen_var(env: &mut Env, name: &str, extra: &AbstractValue) {
    let delta = extra.join(&AbstractValue::Unknown);
    env.normalized_vars.remove(name);
    if let Some(l) = env.lists.get(name) {
        let s = l.summary().join(&delta);
        env.lists.insert(name.to_owned(), ListState::Opaque(s));
    }
    if let Some(m) = env.maps.get(name) {
        let s = m.summary().join(&delta);
        env.maps.insert(name.to_owned(), MapState::Opaque(s));
    }
    if env.vars.contains_key(name) {
        let next = env.get_var(name).join(&delta);
        env.vars.insert(name.to_owned(), next);
    }
}

/// Unwraps `subscript` / `attribute` / `parenthesized_expression` chains to find the root
/// `identifier` (e.g. `o["a"][0]` -> `o`, `self.cmd` -> `self`).
fn root_identifier(mut node: Node<'_>) -> Option<Node<'_>> {
    for _ in 0..16 {
        match node.kind() {
            "identifier" => return Some(node),
            "subscript" => node = node.child_by_field_name("value")?,
            "attribute" => node = node.child_by_field_name("object")?,
            "parenthesized_expression" => node = node.named_child(0)?,
            _ => return None,
        }
    }
    None
}

/// Collects every identifier inside `node` (capped at 4,096 nodes) for loop/call havoc.
/// Returns `true` if the cap was hit so callers can mark the analysis incomplete.
fn collect_all_identifiers(node: Node<'_>, source: &str, out: &mut Vec<String>) -> bool {
    let mut stack = vec![node];
    let mut visited = 0usize;
    while let Some(cur) = stack.pop() {
        visited += 1;
        if visited > 4_096 {
            return true;
        }
        if cur.kind() == "identifier" {
            if let Ok(name) = cur.utf8_text(source.as_bytes()) {
                if !name.is_empty() {
                    out.push(name.to_owned());
                }
            }
            continue;
        }
        let mut c = cur.walk();
        for ch in cur.named_children(&mut c) {
            stack.push(ch);
        }
    }
    false
}

/// Collects tracked mutable containers (`lists`/`maps`) AND `Clean` variables (which may hold a
/// mutable list from `.split()` or `[..]+[..]`) appearing inside `node`.
/// Returns `true` if the 4,096-node cap was hit so callers can mark the analysis incomplete.
fn collect_escaped_identifiers(
    node: Node<'_>,
    source: &str,
    env: &Env,
    out: &mut Vec<String>,
) -> bool {
    let mut stack = vec![node];
    let mut visited = 0usize;
    while let Some(cur) = stack.pop() {
        visited += 1;
        if visited > 4_096 {
            return true;
        }
        if cur.kind() == "identifier" {
            if let Ok(name) = cur.utf8_text(source.as_bytes()) {
                if env.lists.contains_key(name)
                    || env.maps.contains_key(name)
                    || matches!(env.vars.get(name), Some(AbstractValue::Clean))
                {
                    out.push(name.to_owned());
                }
            }
            continue;
        }
        let mut c = cur.walk();
        for ch in cur.named_children(&mut c) {
            stack.push(ch);
        }
    }
    false
}

/// Returns true when a `return <expr>` expression is a dict, list, or model serialization value
/// (JSON-serialized by Flask/FastAPI/DRF, never rendered as raw HTML).
fn is_non_html_return_expr(expr: Node<'_>, env: &Env, source: &str) -> bool {
    match expr.kind() {
        "dictionary" | "dictionary_comprehension" | "list" | "list_comprehension" => true,
        "identifier" => expr
            .utf8_text(source.as_bytes())
            .is_ok_and(|name| env.maps.contains_key(name) || env.lists.contains_key(name)),
        "tuple" => expr
            .named_child(0)
            .is_some_and(|first| is_non_html_return_expr(first, env, source)),
        "call" => expr
            .child_by_field_name("function")
            .and_then(|f| f.utf8_text(source.as_bytes()).ok())
            .is_some_and(|ft| {
                matches!(ft, "dict" | "list")
                    || ft.ends_with(".model_dump")
                    || ft.ends_with(".dict")
                    || ft.ends_with(".to_dict")
            }),
        _ => false,
    }
}

fn is_py_source_call(_func_txt: &str, obj_txt: &str, mname: &str) -> bool {
    obj_txt.contains("request.") && matches!(mname, "get" | "getlist" | "get_json" | "get_data")
}

fn eval_py_pure_call(
    func_txt: &str,
    has_receiver: bool,
    mname: &str,
    recv: &AbstractValue,
    args: &[AbstractValue],
    kw_args: &HashMap<String, AbstractValue>,
) -> Option<AbstractValue> {
    match mname {
        "int" | "float" | "bool" | "len" if !has_receiver => Some(AbstractValue::Clean),
        "str" if !has_receiver => Some(args.first().cloned().unwrap_or(AbstractValue::Clean)),
        "Path" | "PurePath" | "PosixPath" | "WindowsPath" => {
            if args.is_empty() {
                Some(AbstractValue::Clean)
            } else {
                Some(args.iter().fold(AbstractValue::Clean, |acc, v| acc.join(v)))
            }
        }
        "unquote" | "unquote_plus" | "b64decode" | "b64encode" => {
            let input = args.first().unwrap_or(recv);
            if input.is_always_safe() {
                Some(AbstractValue::Clean)
            } else if matches!(input, AbstractValue::Tainted) {
                Some(AbstractValue::Tainted)
            } else {
                Some(AbstractValue::Unknown)
            }
        }
        "strip" | "lstrip" | "rstrip" | "lower" | "upper" | "title" | "encode" | "decode"
            if has_receiver =>
        {
            match recv {
                AbstractValue::ConstStr(s) => match mname {
                    "strip" => Some(AbstractValue::ConstStr(s.trim().to_owned())),
                    "lower" => Some(AbstractValue::ConstStr(s.to_lowercase())),
                    "upper" => Some(AbstractValue::ConstStr(s.to_uppercase())),
                    _ => Some(recv.clone()),
                },
                _ => Some(recv.clone()),
            }
        }
        "replace" if has_receiver => {
            if let (
                AbstractValue::ConstStr(s),
                Some(AbstractValue::ConstStr(a)),
                Some(AbstractValue::ConstStr(b)),
            ) = (recv, args.first(), args.get(1))
            {
                return Some(AbstractValue::ConstStr(s.replace(a.as_str(), b.as_str())));
            }
            // Join the replacement value `args[1]` so `":id".replace(":id", tainted)` keeps taint!
            let repl = args.get(1).unwrap_or(&AbstractValue::Unknown);
            Some(recv.join(repl))
        }
        "split" if has_receiver => Some(if recv.is_always_safe() {
            AbstractValue::Clean
        } else {
            recv.clone()
        }),
        "join" => {
            // Handles BOTH `os.path.join(a, b)`, bare `from os.path import join; join(a, b)`,
            // AND `sep.join(items)` by folding ALL arguments (and receiver if present).
            let init = if !has_receiver || func_txt.contains("path.join") {
                AbstractValue::Clean
            } else {
                recv.clone()
            };
            let acc = args.iter().fold(init, |a, b| a.join(b));
            Some(acc)
        }
        "format" if has_receiver => {
            // Fold BOTH positional AND keyword arguments (`"SELECT {n}".format(n=tainted)`).
            let acc = args
                .iter()
                .chain(kw_args.values())
                .fold(recv.clone(), |a, b| a.join(b));
            Some(acc)
        }
        _ => None,
    }
}

fn parse_python_string(raw: &str) -> Option<String> {
    let s = raw.trim();
    let stripped = s.trim_start_matches(['r', 'R', 'b', 'B', 'u', 'U', 'f', 'F']);
    for quote in ["\"\"\"", "'''", "\"", "'"] {
        if stripped.len() >= quote.len() * 2
            && stripped.starts_with(quote)
            && stripped.ends_with(quote)
        {
            return Some(stripped[quote.len()..stripped.len() - quote.len()].to_owned());
        }
    }
    None
}

/// Extracts the `block` body of a Python `except_clause`, `except_group_clause`, `else_clause`,
/// or `finally_clause`. In `tree-sitter-python` 0.25 `except_clause` has NO `"body"` field and
/// `named_child(0)` is the exception type (e.g. `ValueError`), so we explicitly find the last
/// named child whose kind is `"block"`.
fn clause_block(clause: Node<'_>) -> Option<Node<'_>> {
    if let Some(b) = clause.child_by_field_name("body") {
        return Some(b);
    }
    let mut c = clause.walk();
    let mut last_block = None;
    for ch in clause.named_children(&mut c) {
        if ch.kind() == "block" {
            last_block = Some(ch);
        }
    }
    last_block
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verifier::eval::CWE_MASK_SQLI;

    fn analyze(src: &str) -> FileMethodAnalyses {
        analyze_python_source(src, Path::new("."), None, false).expect("parse python")
    }

    fn analysis_for_line(analyses: &FileMethodAnalyses, line: u64) -> &MethodAnalysis {
        analyses
            .iter()
            .filter(|((s, e), _)| line >= *s && line <= *e)
            .min_by_key(|((s, e), _)| e.saturating_sub(*s))
            .map(|(_, a)| a)
            .expect("expected analysis covering line")
    }

    fn can_refute_line(a: &MethodAnalysis, line: u64, mask: u16) -> bool {
        if a.incomplete || mask == 0 {
            return false;
        }
        let mut saw = false;
        for (&(sl, sm), args) in &a.line_sink_args {
            if sl == line && (sm & mask) != 0 {
                if args.is_empty() || !args.iter().all(|v| v.is_provably_safe_for(mask)) {
                    return false;
                }
                saw = true;
            }
        }
        saw
    }

    #[test]
    fn n1_nested_def_and_class_mark_outer_incomplete() {
        let src = r#"import subprocess
def outer(request):
    cmd = ["ls"]
    def add(x):
        cmd.append(x)
    add(request.args["d"])
    subprocess.run(cmd)
"#;
        let analyses = analyze(src);
        let a = analysis_for_line(&analyses, 7);
        assert!(a.incomplete, "nested def must mark outer incomplete");
        assert!(!can_refute_line(a, 7, CWE_MASK_CMDI));

        let cls_src = r#"import subprocess
def outer_cls(request):
    cmd = ["ls"]
    class Mut:
        cmd.append(request.args["d"])
    subprocess.run(cmd)
"#;
        let cls_analyses = analyze(cls_src);
        let ca = analysis_for_line(&cls_analyses, 6);
        assert!(ca.incomplete, "nested class must mark outer incomplete");
        assert!(!can_refute_line(ca, 6, CWE_MASK_CMDI));
    }

    #[test]
    fn n2_loop_call_args_and_non_identifier_stores_never_refute() {
        // Loop plain call receiving tracked list arg.
        let loop_src = r#"import subprocess
def loop_call(xs, add_arg):
    cmd = ["ls"]
    for f in xs:
        subprocess.run(cmd)
        add_arg(cmd, f)
"#;
        let la = analyze(loop_src);
        assert!(!can_refute_line(
            analysis_for_line(&la, 5),
            5,
            CWE_MASK_CMDI
        ));

        // Attribute alias `self.cmd = cmd`.
        let attr_src = r#"import subprocess
def attr_alias(self, request):
    cmd = ["git", "log"]
    self.cmd = cmd
    self._add(request)
    subprocess.run(cmd)
"#;
        let aa = analyze(attr_src);
        assert!(!can_refute_line(
            analysis_for_line(&aa, 6),
            6,
            CWE_MASK_CMDI
        ));

        // Container alias `o = {"a": cmd}; o["a"].append(t)`.
        let cont_src = r#"import subprocess
def container_alias(request):
    cmd = ["ls"]
    o = {"a": cmd}
    o["a"].append(request.args["d"])
    subprocess.run(cmd)
"#;
        let ca = analyze(cont_src);
        assert!(!can_refute_line(
            analysis_for_line(&ca, 6),
            6,
            CWE_MASK_CMDI
        ));

        // Subscript `+=` on dict (`d["q"] += tainted`).
        let aug_src = r#"def sub_aug(cursor, request):
    d = {"q": "a"}
    d["q"] += request.args["x"]
    cursor.execute("SELECT " + d["q"])
"#;
        let ga = analyze(aug_src);
        let g = analysis_for_line(&ga, 4);
        assert!(!can_refute_line(g, 4, CWE_MASK_SQLI));
        assert!(g
            .detected_sinks
            .iter()
            .any(|s| s.line == 4 && s.cwe == "CWE-89"));

        // Subscript write on `.split()` Clean variable (`cmd[2] = tainted`).
        let split_src = r#"import subprocess
def split_write(request):
    cmd = "ffmpeg -i X".split()
    cmd[2] = request.args["f"]
    subprocess.run(cmd)
"#;
        let sa = analyze(split_src);
        assert!(!can_refute_line(
            analysis_for_line(&sa, 5),
            5,
            CWE_MASK_CMDI
        ));

        // Plain call receiving `.split()` Clean variable (`add_args(cmd, request)`).
        let split_call_src = r#"import subprocess
def split_call(request, add_args):
    cmd = "ffmpeg -i X".split()
    add_args(cmd, request)
    subprocess.run(cmd)
"#;
        let sca = analyze(split_call_src);
        assert!(!can_refute_line(
            analysis_for_line(&sca, 5),
            5,
            CWE_MASK_CMDI
        ));
    }

    #[test]
    fn n3_with_statement_models_exception_edge() {
        let src = r#"import contextlib
def with_suppress(cursor, request, ALLOWED):
    order = request.args.get("o")
    with contextlib.suppress(KeyError):
        order = ALLOWED[order]
    cursor.execute("SELECT * FROM t ORDER BY " + order)
"#;
        let analyses = analyze(src);
        let a = analysis_for_line(&analyses, 6);
        assert!(!can_refute_line(a, 6, CWE_MASK_SQLI));
        assert!(a
            .detected_sinks
            .iter()
            .any(|s| s.line == 6 && s.cwe == "CWE-89"));
    }

    #[test]
    fn n4_expression_list_and_over_64_list_items() {
        let expr_list_src = r#"import subprocess
def expr_list(request):
    parts = ["ls"]
    print(1), parts.append(request.args["d"])
    subprocess.run(parts)
"#;
        let ea = analyze(expr_list_src);
        let e = analysis_for_line(&ea, 5);
        assert!(!can_refute_line(e, 5, CWE_MASK_CMDI));
        assert!(e
            .detected_sinks
            .iter()
            .any(|s| s.line == 5 && s.cwe == "CWE-78"));

        let mut big = String::from("import subprocess\ndef big_list(request):\n    xs = [");
        for _ in 0..64 {
            big.push_str("\"a\", ");
        }
        big.push_str("request.args[\"d\"]]\n    subprocess.run(xs)\n");
        let ba = analyze(&big);
        let b = analysis_for_line(&ba, 4);
        assert!(b.incomplete);
        assert!(!can_refute_line(b, 4, CWE_MASK_CMDI));
        assert!(b
            .detected_sinks
            .iter()
            .any(|s| s.line == 4 && s.cwe == "CWE-78"));
    }

    #[test]
    fn n5_walrus_in_short_circuit_and_ternary_joins_envs() {
        let or_src = r#"def walrus_or(cursor, request):
    name = request.args["n"]
    name or (name := "anon")
    cursor.execute("SELECT * FROM t WHERE n = '" + name + "'")
"#;
        let oa = analyze(or_src);
        let o = analysis_for_line(&oa, 4);
        assert!(!can_refute_line(o, 4, CWE_MASK_SQLI));
        assert!(o
            .detected_sinks
            .iter()
            .any(|s| s.line == 4 && s.cwe == "CWE-89"));

        let tern_src = r#"def walrus_ternary(cursor, request, flag):
    name = request.args["n"]
    _ = (name := "anon") if flag else "keep"
    cursor.execute("SELECT * FROM t WHERE n = '" + name + "'")
"#;
        let ta = analyze(tern_src);
        let t = analysis_for_line(&ta, 4);
        assert!(!can_refute_line(t, 4, CWE_MASK_SQLI));
        assert!(t
            .detected_sinks
            .iter()
            .any(|s| s.line == 4 && s.cwe == "CWE-89"));
    }

    #[test]
    fn n6_b4_module_imports_and_same_file_sanitizers_and_xml_etree() {
        // `from re import escape` MUST NOT refute XSS.
        let re_src = r#"from re import escape
from flask import request

@app.route("/x")
def view():
    return escape(request.args["x"])
"#;
        let ra = analyze(re_src);
        let r = analysis_for_line(&ra, 6);
        assert!(!can_refute_line(r, 6, CWE_MASK_XSS));
        assert!(r
            .detected_sinks
            .iter()
            .any(|s| s.line == 6 && s.cwe == "CWE-79"));

        // Same-file `def escape(s): return s` MUST NOT count as sanitizer even with `from html import escape`.
        let local_src = r#"from html import escape
from flask import request

def escape(s):
    return s

@app.route("/x")
def view():
    return escape(request.args["x"])
"#;
        let la = analyze(local_src);
        let l = analysis_for_line(&la, 9);
        assert!(!can_refute_line(l, 9, CWE_MASK_XSS));

        // Verified `from html import escape` DOES refute XSS.
        let html_src = r#"from html import escape
from flask import request

@app.route("/x")
def view():
    return escape(request.args["x"])
"#;
        let ha = analyze(html_src);
        let h = analysis_for_line(&ha, 6);
        assert!(can_refute_line(h, 6, CWE_MASK_XSS));
        assert!(h.detected_sinks.is_empty());

        // Module-level `from rest_framework.response import Response` prevents DRF XSS FP.
        let drf_src = r#"from rest_framework.decorators import api_view
from rest_framework.response import Response

@api_view(["GET"])
def drf_view(request):
    return Response({"q": request.query_params.get("q")})
"#;
        let da = analyze(drf_src);
        assert!(analysis_for_line(&da, 6).detected_sinks.is_empty());

        // Stdlib `xml.etree.ElementTree.fromstring` is NEVER XXE even when `lxml` is also imported!
        let xml_src = r#"from lxml import etree
import xml.etree.ElementTree as ET
import xml.etree.ElementTree

def parse_all(request):
    ET.fromstring(request.args["a"])
    xml.etree.ElementTree.fromstring(request.args["b"])
    etree.fromstring(request.args["c"])
"#;
        let xa = analyze(xml_src);
        let x = analysis_for_line(&xa, 8);
        assert!(!x.detected_sinks.iter().any(|s| s.line == 6 || s.line == 7));
        assert!(x
            .detected_sinks
            .iter()
            .any(|s| s.line == 8 && s.cwe == "CWE-611"));
    }

    #[test]
    fn n7_fastapi_and_dict_returns_do_not_emit_xss() {
        let src = r#"from fastapi import FastAPI, Query
from fastapi.responses import HTMLResponse

@app.get("/dict")
def ret_dict(q: str = Query(None)):
    return {"q": q}

@app.get("/var")
def ret_dict_var(q: str = Query(None)):
    d = {"q": q}
    return d

@app.get("/str")
def ret_str(q: str = Query(None)):
    return q

@app.get("/html", response_class=HTMLResponse)
def ret_html_class(q: str = Query(None)):
    return "<b>" + q + "</b>"

@app.get("/html-resp")
def ret_html_resp(q: str = Query(None)):
    return HTMLResponse("<b>" + q + "</b>")
"#;
        let analyses = analyze(src);
        assert!(analysis_for_line(&analyses, 6).detected_sinks.is_empty());
        assert!(analysis_for_line(&analyses, 11).detected_sinks.is_empty());
        assert!(analysis_for_line(&analyses, 15).detected_sinks.is_empty());
        assert!(analysis_for_line(&analyses, 19)
            .detected_sinks
            .iter()
            .any(|s| s.line == 19 && s.cwe == "CWE-79"));
        assert!(analysis_for_line(&analyses, 23)
            .detected_sinks
            .iter()
            .any(|s| s.line == 23 && s.cwe == "CWE-79"));
    }

    #[test]
    fn fixed_host_ssrf_variable_is_not_augmented() {
        let src = r#"import requests
def fetch_user(request):
    url = "https://api.x/users/" + request.args["id"]
    requests.get(url)
    requests.get("https://" + request.args["host"] + "/users")
"#;
        let analyses = analyze(src);
        let a = analysis_for_line(&analyses, 4);
        assert!(!a.detected_sinks.iter().any(|s| s.line == 4));
        assert!(a
            .detected_sinks
            .iter()
            .any(|s| s.line == 5 && s.cwe == "CWE-918"));
    }

    #[test]
    fn step_budget_exhaustion_never_suppresses_python_standalone_detectors() {
        let mut src =
            String::from("import hashlib\nimport requests\n\ndef giant_py():\n    x = 0\n");
        for i in 0..600 {
            src.push_str(&format!("    x = x + {i} + 1\n"));
        }
        src.push_str(
            r#"    requests.get("https://api.example.com", verify=False)
    hashlib.md5(b"payload")
    return x
"#,
        );
        let analyses = analyze(&src);
        let a = &analyses[0].1;
        assert!(
            a.incomplete,
            "giant Python function should exhaust MAX_PY_STEPS"
        );
        assert!(
            a.detected_sinks
                .iter()
                .any(|s| s.rule_id == "otto.verifier.python.insecure-tls"),
            "verify=False must still fire after step budget exhaustion: {:?}",
            a.detected_sinks
        );
        assert!(
            a.detected_sinks
                .iter()
                .any(|s| s.rule_id == "otto.verifier.python.weak-hash"),
            "hashlib.md5 must still fire after step budget exhaustion: {:?}",
            a.detected_sinks
        );
    }
}
