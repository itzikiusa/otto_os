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
    MapState, MethodAnalysis, SinkObservation, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_CRLF,
    CWE_MASK_DESER, CWE_MASK_LDAPI, CWE_MASK_PATH, CWE_MASK_TRUST, CWE_MASK_XPATHI, CWE_MASK_XSS,
    CWE_MASK_XXE,
};
use super::FileMethodAnalyses;

const MAX_LIST_SLOTS: usize = 64;
const MAX_UNKNOWN_BRANCH_DEPTH: u8 = 4;
const MAX_PY_EVAL_DEPTH: u16 = 160;
const MAX_PY_GUARD_DEPTH: u8 = 64;
const MAX_PY_STEPS: u32 = 1_500;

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
        || src.contains("hashlib.")
        || src.contains("set_cookie(")
        || src.contains("XMLParser(")
        || src.contains("etree.parse")
        || src.contains("etree.fromstring")
        || src.contains("session[")
        || src.contains("request.")
}

pub(crate) fn analyze_python_source(
    source: &str,
    _root: &Path,
    only_lines: Option<&HashSet<u64>>,
    prefilter_fns: bool,
) -> Option<FileMethodAnalyses> {
    let tree = parse_python(source)?;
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
                None if prefilter_fns => node
                    .utf8_text(source.as_bytes())
                    .is_ok_and(might_contain_py_sink),
                None => true,
            };
            if should_analyze {
                let ev = PyEvaluator::new(source);
                let analysis = ev.analyze_function(node);
                results.push(((start, end), analysis));
            }
        }
        let mut cursor = node.walk();
        for ch in node.named_children(&mut cursor) {
            stack.push(ch);
        }
    }

    // Also handle top-level script code (scripts without functions, e.g. CLI tools).
    if !found_fn {
        let root_node = tree.root_node();
        let start = root_node.start_position().row as u64 + 1;
        let end = root_node.end_position().row as u64 + 1;
        let ev = PyEvaluator::new(source);
        let analysis = ev.analyze_block_node(root_node);
        results.push(((start, end), analysis));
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
    steps: u32,
    analysis: MethodAnalysis,
    /// Tracks whether `import random` or `import hashlib` etc. was seen in scope.
    imports: HashSet<String>,
    /// Tracks variables holding an `lxml.etree.XMLParser` configured safely (`resolve_entities=False`).
    safe_xml_parsers: HashSet<String>,
}

impl<'a> PyEvaluator<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            branch_depth: 0,
            eval_depth: 0,
            in_loop_depth: 0,
            is_route_handler: false,
            steps: 0,
            analysis: MethodAnalysis::default(),
            imports: HashSet::new(),
            safe_xml_parsers: HashSet::new(),
        }
    }

    fn analyze_function(mut self, fn_node: Node<'a>) -> MethodAnalysis {
        let mut env = Env::default();
        // Detect Flask/FastAPI/Django route handlers (decorated with @*.route/@*.get/@*.post etc.
        // or taking a `request` parameter) so ordinary helper functions don't flag every `return` as XSS.
        if let Some(parent) = fn_node.parent() {
            if parent.kind() == "decorated_definition" {
                let dec_txt = self.text(parent);
                if super::frameworks::python::is_py_route_decorator(dec_txt) {
                    self.is_route_handler = true;
                }
            }
        }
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
                    let val =
                        if super::frameworks::python::is_py_annotated_source_param(self.text(ch)) {
                            AbstractValue::Tainted
                        } else {
                            AbstractValue::Unknown
                        };
                    env.vars.insert(name.to_owned(), val);
                }
            }
        }
        if let Some(body) = fn_node.child_by_field_name("body") {
            let _ = self.exec_stmt(body, &mut env);
        }
        self.analysis
    }

    fn analyze_block_node(mut self, root: Node<'a>) -> MethodAnalysis {
        let mut env = Env::default();
        let _ = self.exec_stmt(root, &mut env);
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
                    // Do not descend into nested function definitions (analyzed separately).
                    if ch.kind() == "function_definition" || ch.kind() == "decorated_definition" {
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
                self.imports.insert(self.text(node).to_owned());
                FlowAction::Continue
            }
            "expression_statement" => {
                self.mark_line(node);
                if let Some(expr) = node.named_child(0) {
                    let _ = self.eval_expr(expr, env);
                }
                FlowAction::Continue
            }
            "return_statement" => {
                self.mark_line(node);
                let line = self.line_of(node);
                if let Some(expr) = node.named_child(0) {
                    let v = self.eval_expr(expr, env);
                    // Only treat `return` as an HTTP XSS sink inside web route handlers!
                    if self.is_route_handler {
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
                        return self.exec_stmt(ch, env);
                    }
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
                            let next = env.get_var(name).join(&AbstractValue::Unknown);
                            env.vars.insert(name.to_owned(), next);
                            env.normalized_vars.remove(name);
                            if let Some(l) = env.lists.get(name) {
                                let s = l.summary().join(&AbstractValue::Unknown);
                                env.lists.insert(name.to_owned(), ListState::Opaque(s));
                            }
                            if let Some(m) = env.maps.get(name) {
                                let s = m.summary().join(&AbstractValue::Unknown);
                                env.maps.insert(name.to_owned(), MapState::Opaque(s));
                            }
                        } else if left.kind() == "subscript" {
                            if let Some(base) = left.child_by_field_name("value") {
                                if base.kind() == "identifier" {
                                    let bname = self.text(base);
                                    if let Some(l) = env.lists.get(bname) {
                                        let s = l.summary().join(&AbstractValue::Unknown);
                                        env.lists.insert(bname.to_owned(), ListState::Opaque(s));
                                    }
                                    if let Some(m) = env.maps.get(bname) {
                                        let s = m.summary().join(&AbstractValue::Unknown);
                                        env.maps.insert(bname.to_owned(), MapState::Opaque(s));
                                    }
                                }
                            }
                        } else {
                            self.havoc_py_pattern(left, env);
                        }
                    }
                }
                "call" => {
                    // Mutating method calls inside loops/try (e.g. `parts.append(p)`,
                    // `d.update(...)`, `s.add(...)`) must widen the receiver container!
                    if let Some(func_n) = cur.child_by_field_name("function") {
                        if func_n.kind() == "attribute" {
                            if let Some(obj) = func_n.child_by_field_name("object") {
                                if obj.kind() == "identifier" {
                                    let var = self.text(obj);
                                    if let Some(l) = env.lists.get(var) {
                                        let s = l.summary().join(&AbstractValue::Unknown);
                                        env.lists.insert(var.to_owned(), ListState::Opaque(s));
                                    }
                                    if let Some(m) = env.maps.get(var) {
                                        let s = m.summary().join(&AbstractValue::Unknown);
                                        env.maps.insert(var.to_owned(), MapState::Opaque(s));
                                    }
                                    let attr = func_n
                                        .child_by_field_name("attribute")
                                        .map(|n| self.text(n))
                                        .unwrap_or("");
                                    if matches!(
                                        attr,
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
                                    ) && env.vars.contains_key(var)
                                    {
                                        let next = env.get_var(var).join(&AbstractValue::Unknown);
                                        env.vars.insert(var.to_owned(), next);
                                    }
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
            "list" | "tuple" | "set" => {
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
                            let a = self.eval_expr(children[0], env);
                            let b = self.eval_expr(children[2], env);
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
        let r = self.eval_expr(right_n, env);
        match op {
            // Python `and`/`or` return one of their operands (never coerce `tainted or True` to `ConstBool(true)`!).
            "and" => match &l {
                AbstractValue::ConstBool(false) | AbstractValue::ConstInt(0) => l,
                AbstractValue::ConstStr(s) if s.is_empty() => l,
                AbstractValue::ConstBool(true) => r,
                AbstractValue::ConstInt(_) | AbstractValue::ConstStr(_) => r,
                _ => l.join(&r),
            },
            "or" => match &l {
                AbstractValue::ConstBool(true) => l,
                AbstractValue::ConstInt(n) if *n != 0 => l,
                AbstractValue::ConstStr(s) if !s.is_empty() => l,
                AbstractValue::ConstBool(false) | AbstractValue::ConstInt(0) => r,
                AbstractValue::ConstStr(s) if s.is_empty() => r,
                _ => l.join(&r),
            },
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
            let mut items = Vec::new();
            let mut c = right.walk();
            for ch in right.named_children(&mut c) {
                if items.len() < MAX_LIST_SLOTS {
                    items.push(self.eval_expr(ch, env));
                }
            }
            let summary = ListState::Known(items.clone()).summary();
            env.lists.insert(name.clone(), ListState::Known(items));
            env.vars.remove(&name);
            return summary;
        }

        // Dict literal assignment: `d = {'k': 'v'}`
        if left.kind() == "identifier" && right.kind() == "dictionary" {
            let name = self.text(left).to_owned();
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
            if let Some(ov) = opaque_val {
                let merged = map.values().fold(ov, |a, b| a.join(b));
                env.maps
                    .insert(name.clone(), MapState::Opaque(merged.clone()));
                env.vars.remove(&name);
                return merged;
            }
            let summary = MapState::Known(map.clone()).summary();
            env.maps.insert(name.clone(), MapState::Known(map));
            env.vars.remove(&name);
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
            let val = self.eval_expr(right, env);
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
                }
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
                    "os.path.realpath" | "realpath" | "os.path.normpath" | "normpath"
                ) || (fn_n.kind() == "attribute"
                    && fn_n.child_by_field_name("attribute").map(|n| self.text(n))
                        == Some("resolve"))
            });
        let val = self.eval_expr(right, env);
        if left.kind() == "identifier" {
            let name = self.text(left).to_owned();
            env.vars.insert(name.clone(), val.clone());
            if is_normalized_rhs {
                env.normalized_vars.insert(name.clone());
            } else {
                env.normalized_vars.remove(&name);
            }
            env.lists.remove(&name);
            env.maps.remove(&name);
        } else {
            // Tuple unpacking (`a, b = ...`): havoc all target identifiers to Unknown.
            self.havoc_py_pattern(left, env);
        }
        val
    }

    fn eval_call(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let Some(func_n) = node.child_by_field_name("function") else {
            return AbstractValue::Unknown;
        };
        let func_txt = self.text(func_n);
        let line = self.line_of(node);

        // Evaluate positional & keyword arguments (also keeping raw kwarg AST text for SafeLoader
        // and tracking identifier args that may be mutated by the callee).
        let mut pos_args: Vec<AbstractValue> = Vec::new();
        let mut kw_args: HashMap<String, AbstractValue> = HashMap::new();
        let mut kw_raw: HashMap<String, String> = HashMap::new();
        let mut escaped_containers: Vec<String> = Vec::new();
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
                        if vn.kind() == "identifier" {
                            let aname = self.text(vn);
                            if env.lists.contains_key(aname) || env.maps.contains_key(aname) {
                                escaped_containers.push(aname.to_owned());
                            }
                        }
                        let v = self.eval_expr(vn, env);
                        kw_args.insert(k, v);
                    }
                } else {
                    if pos_args.is_empty() {
                        // Expose raw positional arg 0 under reserved key `"#0"` for PyMongo
                        // `$where`/`$function` filter inspection without colliding with Python kwargs.
                        kw_raw.insert("#0".to_owned(), self.text(ch).to_owned());
                    }
                    if ch.kind() == "identifier" {
                        let aname = self.text(ch);
                        if env.lists.contains_key(aname) || env.maps.contains_key(aname) {
                            escaped_containers.push(aname.to_owned());
                        }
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

        // 2b. Container escape: any tracked list/dict/set passed as an argument to an unmodeled
        //     call (e.g. `add_args(cmd, request)`) could be mutated in place, so widen it now.
        if !matches!(
            mname,
            "len" | "str" | "join" | "format" | "print" | "repr" | "type" | "isinstance"
        ) {
            for cname in escaped_containers {
                if env.lists.contains_key(&cname) {
                    env.lists
                        .insert(cname.clone(), ListState::Opaque(AbstractValue::Unknown));
                }
                if env.maps.contains_key(&cname) {
                    env.maps
                        .insert(cname, MapState::Opaque(AbstractValue::Unknown));
                }
            }
        }

        // 3. CWE-typed standard & framework sanitizers (only return `Sanitized` on actually
        //    tainted input, and `Unknown` on unknown input so sanitizing an unknown value never
        //    triggers another CWE).
        if let Some(mask) = py_sanitizer_mask(func_txt, mname)
            .or_else(|| super::frameworks::python::py_framework_sanitizer_mask(func_txt, mname))
        {
            let input = pos_args.first().unwrap_or(&recv_val);
            return input.with_sanitized(mask);
        }

        // 3a. Django `format_html(fmt, *args)` / `format_html_join(sep, fmt, args)`:
        //     only sanitized when the format-string template itself is provably safe, without
        //     fabricating phantom taint when all inputs are Clean or Unknown.
        if mname == "format_html" && pos_args.first().is_some_and(AbstractValue::is_always_safe) {
            let folded = pos_args
                .iter()
                .skip(1)
                .chain(kw_args.values())
                .fold(AbstractValue::Clean, |a, b| a.join(b));
            return folded.with_sanitized(CWE_MASK_XSS);
        }
        if mname == "format_html_join" && pos_args.get(1).is_some_and(AbstractValue::is_always_safe)
        {
            let folded = pos_args
                .iter()
                .skip(2)
                .chain(kw_args.values())
                .fold(AbstractValue::Clean, |a, b| a.join(b));
            return folded.with_sanitized(CWE_MASK_XSS);
        }

        // 3b. Auto-escaping template & JSON/redirect response builders:
        //     - Never apply when `check_py_sink` matched an XSS sink on this call.
        //     - Bare `Response(...)` is treated as safe ONLY when Django REST Framework is
        //       imported OR an explicit non-HTML content_type/mimetype/media_type is passed
        //       (preventing Flask/Starlette `Response(response=unknown)` from falsely refuting XSS!).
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

        // 5. Pure Python string/encoding/numeric conversions (including kwargs!).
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

        // 6. Conservative taint propagation for unmodeled calls: never preserve `Sanitized` masks
        //    through unknown calls, and widen an untracked mutable identifier receiver (e.g. a
        //    user object or set mutated via `obj.add(tainted)`).
        if let Some(obj) = obj_opt {
            if obj.kind() == "identifier" {
                let var = self.text(obj);
                if env.vars.contains_key(var) {
                    let next = env.get_var(var).join(&AbstractValue::Unknown);
                    env.vars.insert(var.to_owned(), next);
                    env.normalized_vars.remove(var);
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
        let safe_yaml_loader = kw_raw.get("Loader").is_some_and(|raw| {
            raw.contains("SafeLoader") || raw.contains("CSafeLoader") || raw.contains("BaseLoader")
        });
        if matches!(
            func_txt,
            "pickle.loads" | "pickle.load" | "_pickle.loads" | "cPickle.loads" | "marshal.loads"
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

        // 6. LDAP Injection (CWE-90): ldap.search_s / search
        if matches!(mname, "search_s" | "search_ext_s") {
            let relevant: Vec<AbstractValue> = pos_args.iter().take(3).cloned().collect();
            self.record_sink_args(line, CWE_MASK_LDAPI, &relevant);
            if relevant.iter().any(|v| v.is_tainted_for(CWE_MASK_LDAPI)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-90",
                    rule_id: "otto.verifier.python.ldap-injection",
                    message: "Tainted filter reaches LDAP directory search.",
                });
            }
            return true;
        }

        // 9. Weak cryptographic hash (CWE-328): hashlib.md5 / hashlib.sha1 / hashlib.new("md5")
        //    Honor `usedforsecurity=False`. (XSS/SSTI/Response sinks are handled with full
        //    framework precision in `frameworks::python::match_py_framework_sink`.)
        let non_security_hash = matches!(
            kw_args.get("usedforsecurity"),
            Some(AbstractValue::ConstBool(false))
        );
        if obj_txt == "hashlib" && matches!(mname, "md5" | "sha1") && !non_security_hash {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-328",
                rule_id: "otto.verifier.python.weak-hash",
                message: "Weak cryptographic hash algorithm (MD5/SHA-1) used.",
            });
            return true;
        }
        if func_txt == "hashlib.new" && !non_security_hash {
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
        //     entities by default and is NOT vulnerable to XXE).
        let is_lxml = obj_txt.contains("lxml")
            || (obj_txt.contains("etree") && self.imports.iter().any(|i| i.contains("lxml")));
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

fn py_sanitizer_mask(func_txt: &str, mname: &str) -> Option<u16> {
    match mname {
        "escape" | "escape_for_html"
            if func_txt.contains("html")
                || func_txt.contains("markupsafe")
                || func_txt == "escape"
                || func_txt == "escape_for_html" =>
        {
            Some(CWE_MASK_XSS)
        }
        "quote" if func_txt.contains("shlex") => Some(CWE_MASK_CMDI),
        "quote" | "quote_plus" if func_txt.contains("urllib") => Some(CWE_MASK_CRLF | CWE_MASK_XSS),
        "basename" | "secure_filename" => Some(CWE_MASK_PATH),
        "escape_dn_chars" | "escape_filter_chars" => Some(CWE_MASK_LDAPI),
        _ => None,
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
