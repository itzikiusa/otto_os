//! Generic, deterministic Python AST abstract interpreter built on `tree-sitter-python`.
//!
//! Shares the core abstract-value lattice (`AbstractValue`, `Env`, `MethodAnalysis`)
//! with the Java verifier (`eval.rs`). Supports:
//! - Constant folding (`int`/`bool`/`str` arithmetic, comparisons, `in`/`not in`,
//!   string indexing & slicing, f-strings, `%` / `.format()` interpolation).
//! - Dead-branch pruning for constant `if`/`elif`/`else` and ternary (`a if c else b`).
//! - Flow-sensitive bounded `list` (`append`, `insert`, `pop`, `remove`, `clear`, `x[i]`)
//!   and `dict` (`x[k] = v`, `x.get(k, d)`, `x.pop(k)`, `x.clear()`) tracking.
//! - Generic validation guards (`if ".." in x: return/raise`, `if not x.startswith(b): return`,
//!   `if not re.match(...): return`, `if x not in allowed: return`).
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
    eval_binary, is_weak_hash_algorithm, AbstractValue, Env, ListState, MapState, MethodAnalysis,
    SinkObservation, CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_CRLF,
    CWE_MASK_DESER, CWE_MASK_LDAPI, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI,
    CWE_MASK_TRUST, CWE_MASK_XPATHI, CWE_MASK_XSS, CWE_MASK_XXE,
};
use super::FileMethodAnalyses;

const MAX_LIST_SLOTS: usize = 64;
const MAX_UNKNOWN_BRANCH_DEPTH: u8 = 4;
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
            steps: 0,
            analysis: MethodAnalysis::default(),
            imports: HashSet::new(),
            safe_xml_parsers: HashSet::new(),
        }
    }

    fn analyze_function(mut self, fn_node: Node<'a>) -> MethodAnalysis {
        let mut env = Env::default();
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
                    env.vars.insert(name.to_owned(), AbstractValue::Unknown);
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
        let start = node.start_position().row as u64 + 1;
        let end = node.end_position().row as u64 + 1;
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
                    // Flask route returning tainted string directly (`return RESPONSE` / `return f"...{bar}"`).
                    self.record_sink_args(line, CWE_MASK_XSS, std::slice::from_ref(&v));
                    if v.is_tainted_for(CWE_MASK_XSS) {
                        self.analysis.detected_sinks.push(SinkObservation {
                            line,
                            cwe: "CWE-79",
                            rule_id: "otto.verifier.python.reflected-xss",
                            message: "Tainted data is returned directly in an HTTP response body.",
                        });
                    }
                }
                FlowAction::Return
            }
            "raise_statement" => {
                self.mark_line(node);
                FlowAction::Return
            }
            "break_statement" => {
                self.mark_line(node);
                FlowAction::Break
            }
            "if_statement" => self.exec_if(node, env),
            "try_statement" => {
                self.analysis.reachable_lines.insert(self.line_of(node));
                if let Some(body) = node.child_by_field_name("body") {
                    let _ = self.exec_stmt(body, env);
                }
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if matches!(
                        ch.kind(),
                        "except_clause" | "else_clause" | "finally_clause"
                    ) {
                        if let Some(b) =
                            ch.child_by_field_name("body").or_else(|| ch.named_child(0))
                        {
                            let mut sub_env = env.clone();
                            let _ = self.exec_stmt(b, &mut sub_env);
                            if ch.kind() == "finally_clause" {
                                *env = sub_env;
                            }
                        }
                    }
                }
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
                if let Some(body) = node.child_by_field_name("body") {
                    let mut loop_env = env.clone();
                    let _ = self.exec_stmt(body, &mut loop_env);
                    *env = env.join(&loop_env);
                }
                FlowAction::Continue
            }
            _ => {
                self.mark_line(node);
                FlowAction::Continue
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
            let pre = env.clone();
            let mut joined = pre.clone();
            for (_, body) in &branches {
                let mut b_env = pre.clone();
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

        for (cond_opt, body) in &branches {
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
        if self.expired() {
            return AbstractValue::Unknown;
        }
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
                        AbstractValue::ConstInt(n) => AbstractValue::ConstInt(n.wrapping_neg()),
                        _ => inner,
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
            "augmented_assignment" => {
                let left = node.child_by_field_name("left");
                let right = node.child_by_field_name("right");
                if let (Some(l), Some(r)) = (left, right) {
                    let rhs = self.eval_expr(r, env);
                    if l.kind() == "identifier" {
                        let name = self.text(l).to_owned();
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
            "call" => self.eval_call(node, env),
            _ => AbstractValue::Unknown,
        }
    }

    fn eval_string(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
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
        let txt = self.text(node);
        let obj = node.child_by_field_name("object");
        let attr = node
            .child_by_field_name("attribute")
            .map(|n| self.text(n))
            .unwrap_or("");
        // Standard Flask/Django/FastAPI request attributes.
        let obj_txt = obj.map(|o| self.text(o)).unwrap_or("");
        if (obj_txt == "request" || obj_txt.ends_with(".request"))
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
        if (obj_txt == "os" && attr == "environ") || (obj_txt == "sys" && attr == "argv") {
            return AbstractValue::Tainted;
        }
        // Module-level UPPERCASE constants (e.g. `helpers.utils.TESTFILES_DIR`, `os.sep`).
        if attr
            .chars()
            .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
            && attr.chars().any(|c| c.is_ascii_uppercase())
        {
            return AbstractValue::Clean;
        }
        if let Some(o) = obj {
            if o.kind() == "identifier" {
                let v = env.get_var(self.text(o));
                if v.is_always_safe() || v.is_any_tainted() {
                    return v;
                }
            }
        }
        if txt.starts_with("os.") || txt.starts_with("sys.") {
            return AbstractValue::Clean;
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
                if let Some(list_st) = env.lists.get(name) {
                    return match list_st {
                        ListState::Known(items) => {
                            if let Some(i) = idx_val.as_const_int() {
                                let pos = if i < 0 { items.len() as i64 + i } else { i };
                                if pos >= 0 && (pos as usize) < items.len() {
                                    return items[pos as usize].clone();
                                }
                            }
                            list_st.summary()
                        }
                        ListState::Opaque(v) => v.clone(),
                    };
                }
                if let Some(map_st) = env.maps.get(name) {
                    return match map_st {
                        MapState::Known(entries) => {
                            if let Some(k) = idx_val.as_const_str() {
                                return entries.get(&k).cloned().unwrap_or(AbstractValue::Clean);
                            }
                            map_st.summary()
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
            "and" => eval_binary("&&", &l, &r),
            "or" => eval_binary("||", &l, &r),
            "**" => match (l.as_const_int(), r.as_const_int()) {
                (Some(a), Some(b)) if (0..=62).contains(&b) => {
                    AbstractValue::ConstInt(a.saturating_pow(b as u32))
                }
                _ => l.join(&r),
            },
            "//" => eval_binary("/", &l, &r),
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
                        }
                    }
                }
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
                    if let Some(ListState::Known(items)) = env.lists.get_mut(&bname) {
                        if let Some(i) = key_v.as_const_int() {
                            if i >= 0 && (i as usize) < items.len() {
                                items[i as usize] = val.clone();
                                return val;
                            }
                        }
                    }
                    if let Some(MapState::Known(entries)) = env.maps.get_mut(&bname) {
                        if let Some(ks) = key_v.as_const_str() {
                            entries.insert(ks, val.clone());
                            return val;
                        }
                    }
                }
            }
            return val;
        }

        let val = self.eval_expr(right, env);
        if left.kind() == "identifier" {
            let name = self.text(left).to_owned();
            env.vars.insert(name.clone(), val.clone());
            env.lists.remove(&name);
            env.maps.remove(&name);
        }
        val
    }

    fn eval_call(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let Some(func_n) = node.child_by_field_name("function") else {
            return AbstractValue::Unknown;
        };
        let func_txt = self.text(func_n);
        let line = self.line_of(node);

        // Evaluate positional & keyword arguments.
        let mut pos_args: Vec<AbstractValue> = Vec::new();
        let mut kw_args: HashMap<String, AbstractValue> = HashMap::new();
        if let Some(arg_list) = node.child_by_field_name("arguments") {
            let mut c = arg_list.walk();
            for ch in arg_list.named_children(&mut c) {
                if ch.kind() == "keyword_argument" {
                    if let (Some(kn), Some(vn)) = (
                        ch.child_by_field_name("name"),
                        ch.child_by_field_name("value"),
                    ) {
                        let k = self.text(kn).to_owned();
                        let v = self.eval_expr(vn, env);
                        kw_args.insert(k, v);
                    }
                } else {
                    pos_args.push(self.eval_expr(ch, env));
                }
            }
        }
        self.record_call_args(line, &pos_args);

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

        // 1. Bounded list/dict mutations & lookups on identifier receivers.
        if let Some(obj) = obj_opt {
            if obj.kind() == "identifier" {
                let var = self.text(obj);
                if env.lists.contains_key(var) {
                    if let Some(res) = self.handle_py_list_call(var, mname, &pos_args, env) {
                        return res;
                    }
                }
                if env.maps.contains_key(var) {
                    if let Some(res) = self.handle_py_dict_call(var, mname, &pos_args, env) {
                        return res;
                    }
                }
            }
        }

        let recv_val = obj_opt
            .map(|o| self.eval_expr(o, env))
            .unwrap_or(AbstractValue::Clean);

        // 2. Check standard Python/Flask/Django sinks.
        self.check_py_sink(line, func_txt, obj_txt, mname, &pos_args, &kw_args);

        // 3. CWE-typed standard sanitizers.
        if let Some(mask) = py_sanitizer_mask(func_txt, mname) {
            let input = pos_args.first().unwrap_or(&recv_val);
            if input.is_always_safe() {
                return AbstractValue::Clean;
            }
            return AbstractValue::Sanitized(mask);
        }

        // 4. External input sources.
        if is_py_source_call(func_txt, obj_txt, mname) {
            return AbstractValue::Tainted;
        }

        // 5. Pure Python string/encoding/numeric conversions.
        if let Some(res) = eval_py_pure_call(func_txt, mname, &recv_val, &pos_args) {
            return res;
        }

        // 6. Conservative taint propagation for unmodeled calls.
        if recv_val.is_any_tainted() || pos_args.iter().any(AbstractValue::is_any_tainted) {
            let mut acc = if recv_val.is_any_tainted() {
                recv_val
            } else {
                AbstractValue::Clean
            };
            for a in &pos_args {
                if a.is_any_tainted() {
                    acc = acc.join(a);
                }
            }
            acc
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
                        Some(MapState::Known(entries.clone()).summary())
                    }
                    Some(MapState::Opaque(v)) => Some(v.clone()),
                    None => None,
                }
            }
            "pop" => {
                if let Some(MapState::Known(entries)) = env.maps.get_mut(var) {
                    if let Some(k) = args.first().and_then(AbstractValue::as_const_str) {
                        return Some(entries.remove(&k).unwrap_or(AbstractValue::Clean));
                    }
                }
                env.maps.get(var).map(MapState::summary)
            }
            "clear" => {
                env.maps
                    .insert(var.to_owned(), MapState::Known(HashMap::new()));
                Some(AbstractValue::Clean)
            }
            _ => None,
        }
    }

    fn check_py_sink(
        &mut self,
        line: u64,
        func_txt: &str,
        obj_txt: &str,
        mname: &str,
        pos_args: &[AbstractValue],
        kw_args: &HashMap<String, AbstractValue>,
    ) {
        // 1. Path traversal (CWE-22): open / codecs.open / pathlib.Path
        if func_txt == "open"
            || func_txt == "codecs.open"
            || func_txt == "io.open"
            || func_txt.ends_with(".Path")
            || func_txt == "Path"
        {
            if let Some(p) = pos_args.first() {
                self.record_sink_args(line, CWE_MASK_PATH, std::slice::from_ref(p));
                if p.is_tainted_for(CWE_MASK_PATH) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-22",
                        rule_id: "otto.verifier.python.path-traversal",
                        message: "Tainted path reaches filesystem open API.",
                    });
                }
            }
            return;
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
            return;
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
            return;
        }

        // 4. Deserialization (CWE-502): pickle.loads / yaml.load / marshal.loads
        let safe_yaml_loader = kw_args
            .get("Loader")
            .is_some_and(|v| matches!(v, AbstractValue::ConstStr(s) if s.contains("Safe")));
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
            return;
        }

        // 5. SQL Injection (CWE-89): cursor.execute / executemany
        if matches!(mname, "execute" | "executemany") && !obj_txt.is_empty() {
            if let Some(sql) = pos_args.first() {
                self.record_sink_args(line, CWE_MASK_SQLI, std::slice::from_ref(sql));
                if sql.is_tainted_for(CWE_MASK_SQLI) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-89",
                        rule_id: "otto.verifier.python.sql-injection",
                        message: "Tainted SQL statement reaches database execution.",
                    });
                }
            }
            return;
        }

        // 6. XPath Injection (CWE-643): lxml.etree.XPath(q) / .xpath(q)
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
            return;
        }

        // 7. LDAP Injection (CWE-90): ldap.search_s / search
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
            return;
        }

        // 8. Open Redirect (CWE-601): flask.redirect(url)
        if func_txt == "redirect" || func_txt == "flask.redirect" {
            if let Some(url) = pos_args.first() {
                self.record_sink_args(line, CWE_MASK_REDIRECT, std::slice::from_ref(url));
                if url.is_tainted_for(CWE_MASK_REDIRECT) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-601",
                        rule_id: "otto.verifier.python.open-redirect",
                        message: "Tainted URL reaches HTTP redirect.",
                    });
                }
            }
            return;
        }

        // 9. XSS / SSTI (CWE-79): render_template_string / make_response
        if matches!(
            func_txt,
            "render_template_string" | "flask.render_template_string" | "make_response"
        ) {
            if let Some(body) = pos_args.first() {
                self.record_sink_args(line, CWE_MASK_XSS, std::slice::from_ref(body));
                if body.is_tainted_for(CWE_MASK_XSS) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-79",
                        rule_id: "otto.verifier.python.reflected-xss",
                        message: "Tainted content reaches HTTP response rendering.",
                    });
                }
            }
            return;
        }

        // 10. Weak cryptographic hash (CWE-328): hashlib.md5 / hashlib.sha1 / hashlib.new("md5")
        if obj_txt == "hashlib" && matches!(mname, "md5" | "sha1") {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-328",
                rule_id: "otto.verifier.python.weak-hash",
                message: "Weak cryptographic hash algorithm (MD5/SHA-1) used.",
            });
            return;
        }
        if func_txt == "hashlib.new" {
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
            return;
        }

        // 11. Insecure Cookie (CWE-614): response.set_cookie(..., secure=False)
        if mname == "set_cookie" {
            if let Some(AbstractValue::ConstBool(false)) = kw_args.get("secure") {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-614",
                    rule_id: "otto.verifier.python.insecure-cookie",
                    message: "Cookie is explicitly configured with secure=False.",
                });
            }
            return;
        }

        // 12. XXE (CWE-611): lxml.etree.parse / fromstring with resolve_entities=True
        if matches!(mname, "parse" | "fromstring") && obj_txt.contains("etree") {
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
        }
    }

    fn apply_guard_refinements(&mut self, cond: Node<'a>, holds: bool, env: &mut Env) {
        let txt = self.text(cond).trim();
        if cond.kind() == "not_operator" {
            if let Some(inner) = cond
                .child_by_field_name("argument")
                .or_else(|| cond.named_child(0))
            {
                self.apply_guard_refinements(inner, !holds, env);
            }
            return;
        }
        // `if ".." in var:` or `if '../' in var:` -> when holds == false, `var` is path-sanitized.
        if !holds && txt.contains("..") && txt.contains(" in ") {
            if let Some(var) = txt.rsplit(" in ").next().map(str::trim) {
                let clean_var = var.trim_end_matches(':').trim();
                if env.vars.contains_key(clean_var) {
                    env.vars.insert(
                        clean_var.to_owned(),
                        AbstractValue::Sanitized(CWE_MASK_PATH),
                    );
                    self.analysis.path_guarded_vars.insert(clean_var.to_owned());
                }
            }
            return;
        }
        // `if var.startswith(base):` -> when holds == true, `var` is path-sanitized.
        if holds && cond.kind() == "call" {
            if let Some(f) = cond.child_by_field_name("function") {
                if f.kind() == "attribute" {
                    let m = f
                        .child_by_field_name("attribute")
                        .map(|n| self.text(n))
                        .unwrap_or("");
                    if m == "startswith" {
                        if let Some(o) = f.child_by_field_name("object") {
                            if o.kind() == "identifier" {
                                let var = self.text(o).to_owned();
                                env.vars
                                    .insert(var.clone(), AbstractValue::Sanitized(CWE_MASK_PATH));
                                self.analysis.path_guarded_vars.insert(var);
                            }
                        }
                    } else if m == "match" || m == "fullmatch" {
                        if let Some(al) = cond.child_by_field_name("arguments") {
                            if let Some(arg1) = al.named_child(1) {
                                if arg1.kind() == "identifier" {
                                    env.vars.insert(
                                        self.text(arg1).to_owned(),
                                        AbstractValue::Sanitized(CWE_MASK_ALL_INJECTION),
                                    );
                                }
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

fn is_py_source_call(func_txt: &str, obj_txt: &str, mname: &str) -> bool {
    if obj_txt.contains("request.") && matches!(mname, "get" | "getlist" | "get_json" | "get_data")
    {
        return true;
    }
    matches!(func_txt, "os.getenv" | "os.environ.get" | "input")
}

fn eval_py_pure_call(
    func_txt: &str,
    mname: &str,
    recv: &AbstractValue,
    args: &[AbstractValue],
) -> Option<AbstractValue> {
    match mname {
        "int" | "float" | "bool" | "len" => Some(AbstractValue::Clean),
        "str" => Some(args.first().cloned().unwrap_or(AbstractValue::Clean)),
        "unquote" | "unquote_plus" | "b64decode" | "b64encode" => {
            let input = args.first().unwrap_or(recv);
            if input.is_always_safe() {
                Some(AbstractValue::Clean)
            } else {
                Some(input.clone())
            }
        }
        "strip" | "lstrip" | "rstrip" | "lower" | "upper" | "title" | "encode" | "decode" => {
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
        "replace" => {
            if let (
                AbstractValue::ConstStr(s),
                Some(AbstractValue::ConstStr(a)),
                Some(AbstractValue::ConstStr(b)),
            ) = (recv, args.first(), args.get(1))
            {
                return Some(AbstractValue::ConstStr(s.replace(a.as_str(), b.as_str())));
            }
            if let Some(AbstractValue::ConstStr(a)) = args.first() {
                if a.contains('\r') || a.contains('\n') {
                    return Some(AbstractValue::Sanitized(CWE_MASK_CRLF));
                }
            }
            Some(recv.clone())
        }
        "split" => Some(if recv.is_always_safe() {
            AbstractValue::Clean
        } else {
            recv.clone()
        }),
        "join" if func_txt.contains("os.path.join") => {
            let mut acc = AbstractValue::Clean;
            for a in args {
                acc = acc.join(a);
            }
            Some(acc)
        }
        "join" => {
            let arg = args.first().unwrap_or(&AbstractValue::Clean);
            Some(recv.join(arg))
        }
        "format" => {
            let mut acc = recv.clone();
            for a in args {
                acc = acc.join(a);
            }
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
