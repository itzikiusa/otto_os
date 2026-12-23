//! C# control flow with a known outcome, calls to methods of the same class, and what a check
//! proves about a value.

use super::super::eval::CWE_MASK_XPATHI;
use super::super::url_safety::is_inside_check;
use super::*;
use crate::verifier::eval::XML_ESCAPED;

/// (first line, last line) of a method, 1-based.
type Lines = (u64, u64);

/// What one C# file declares.
#[derive(Default)]
pub(super) struct CsFile {
    /// Fields that always hold the literal they are declared with.
    fixed_fields: HashMap<String, AbstractValue>,
    /// The other fields.
    fields: HashSet<String>,
    /// Methods that reach a sink line, themselves or through a method they call.
    pub(super) reaching: HashSet<String>,
    /// The file has log or account calls worth checking.
    text_sinks: bool,
}

/// Bodies a call by name must run; a name defined twice or open to overriding is left out.
pub(super) type CsMethods<'t> = HashMap<String, Node<'t>>;

fn has_modifier(node: Node<'_>, source: &str, wanted: &[&str]) -> bool {
    node.children(&mut node.walk())
        .filter(|ch| ch.kind() == "modifier")
        .any(|ch| wanted.contains(&ch.utf8_text(source.as_bytes()).unwrap_or("")))
}

pub(super) fn collect_cs_methods<'t>(root: Node<'t>, source: &str) -> CsMethods<'t> {
    let mut found = HashMap::new();
    let mut dropped = HashSet::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "method_declaration" {
            let name = node
                .child_by_field_name("name")
                .map_or("", |n| n.utf8_text(source.as_bytes()).unwrap_or(""))
                .to_owned();
            let open = has_modifier(
                node,
                source,
                &["virtual", "override", "abstract", "extern", "partial"],
            );
            let lazy = node
                .utf8_text(source.as_bytes())
                .is_ok_and(|t| t.contains("yield return"));
            if open || lazy || found.insert(name.clone(), node).is_some() {
                dropped.insert(name);
            }
            continue;
        }
        stack.extend(node.named_children(&mut node.walk()));
    }
    found.retain(|name, _| !dropped.contains(name));
    found
}

/// Names written anywhere in the file: `x = 1`, `this.x += 1`, `x++`, `ref x`, `out x`.
fn written_names(root: Node<'_>, source: &str) -> HashSet<String> {
    let text = |n: Node<'_>| n.utf8_text(source.as_bytes()).unwrap_or("").to_owned();
    let mut names = HashSet::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let target = match node.kind() {
            "assignment_expression" => node.child_by_field_name("left"),
            "postfix_unary_expression" | "prefix_unary_expression"
                if text(node).contains("++") || text(node).contains("--") =>
            {
                node.named_child(0)
            }
            "argument" if text(node).starts_with("ref ") || text(node).starts_with("out ") => {
                Some(node)
            }
            _ => None,
        };
        if let Some(target) = target {
            let whole = text(target);
            names.extend(
                whole
                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned),
            );
        }
        stack.extend(node.named_children(&mut node.walk()));
    }
    names
}

fn literal_value(node: Node<'_>, source: &str) -> Option<AbstractValue> {
    let text = node.utf8_text(source.as_bytes()).ok()?;
    match node.kind() {
        "integer_literal" => parse_java_int(text).map(AbstractValue::ConstInt),
        "boolean_literal" => Some(AbstractValue::ConstBool(text == "true")),
        "string_literal" => parse_poly_string(text).map(AbstractValue::ConstStr),
        _ => None,
    }
}

/// Reads the fields, and which methods lead to one of `sink_lines` (1-based, sorted).
pub(super) fn collect_cs_file(
    root: Node<'_>,
    source: &str,
    methods: &CsMethods<'_>,
    sink_lines: &[u64],
) -> CsFile {
    let mut file = CsFile {
        text_sinks: cs_log::mentions(source),
        ..CsFile::default()
    };
    let mut repeated = HashSet::new();
    let written = written_names(root, source);
    let partial = source.contains("partial class");
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() != "field_declaration" {
            stack.extend(node.named_children(&mut node.walk()));
            continue;
        }
        let constant = has_modifier(node, source, &["const"]);
        let own = has_modifier(node, source, &["readonly"])
            || !has_modifier(node, source, &["public", "protected", "internal"]);
        let mut inner = vec![node];
        while let Some(n) = inner.pop() {
            if n.kind() != "variable_declarator" {
                inner.extend(n.named_children(&mut n.walk()));
                continue;
            }
            let Some(name) = n
                .child_by_field_name("name")
                .or_else(|| n.named_child(0))
                .and_then(|id| id.utf8_text(source.as_bytes()).ok())
            else {
                continue;
            };
            let value = n
                .named_child(1)
                .and_then(|v| literal_value(v, source))
                .filter(|_| constant || (own && !partial && !written.contains(name)));
            if file.fields.contains(name) || file.fixed_fields.contains_key(name) {
                repeated.insert(name.to_owned());
            } else if let Some(value) = value {
                file.fixed_fields.insert(name.to_owned(), value);
            } else {
                file.fields.insert(name.to_owned());
            }
        }
    }
    file.fixed_fields.retain(|name, _| !repeated.contains(name));

    let has_line = |node: &Node<'_>| {
        let (start, end) = (
            node.start_position().row as u64 + 1,
            node.end_position().row as u64 + 1,
        );
        let i = sink_lines.partition_point(|&l| l < start);
        sink_lines.get(i).is_some_and(|&l| l <= end)
    };
    file.reaching = methods
        .iter()
        .filter(|(_, node)| has_line(node))
        .map(|(name, _)| name.clone())
        .collect();
    for _ in 0..3 {
        let more: Vec<String> = methods
            .iter()
            .filter(|(name, node)| {
                !file.reaching.contains(*name) && file.calls_reaching(**node, source)
            })
            .map(|(name, _)| name.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        file.reaching.extend(more);
    }
    file
}

impl CsFile {
    /// Fields that always hold one text, with that text.
    pub(super) fn fixed_texts(&self) -> impl Iterator<Item = (&str, &str)> {
        self.fixed_fields
            .iter()
            .filter_map(|(name, value)| match value {
                AbstractValue::ConstStr(text) => Some((name.as_str(), text.as_str())),
                _ => None,
            })
    }

    /// Whether `node` calls a method that leads to a sink, or writes to the log.
    pub(super) fn calls_reaching(&self, node: Node<'_>, source: &str) -> bool {
        let text = node.utf8_text(source.as_bytes()).unwrap_or("");
        // `handler.Check = (..) => true` in a constructor.
        let around = || {
            let member = cs_settings::outer_member(node)
                .filter(|m| m.id() != node.id())
                .and_then(|m| m.utf8_text(source.as_bytes()).ok());
            member.is_some_and(cs_settings::mentions)
        };
        let connects = || {
            self.fixed_texts()
                .any(|(_, value)| cs_settings::connection_password(value).is_some())
        };
        (self.text_sinks && (cs_log::mentions_call(text) || around() || connects()))
            || self
                .reaching
                .iter()
                .any(|name| text.contains(&format!("{name}(")))
    }
}

/// Private methods see only the arguments of the calls in their file. When each of those was
/// followed, what the runs proved about a line holds.
pub(super) fn apply_helper_runs(
    results: &mut FileMethodAnalyses,
    methods: &CsMethods<'_>,
    root: Node<'_>,
    source: &str,
) {
    if source.contains("partial class") || results.iter().any(|(_, a)| a.cut) {
        return;
    }
    let mut sinks: HashMap<(u64, u32), bool> = HashMap::new();
    let mut calls: HashMap<&str, HashSet<usize>> = HashMap::new();
    for (_, analysis) in results.iter() {
        for (key, fixed) in &analysis.helpers.sinks {
            *sinks.entry(*key).or_insert(true) &= fixed;
        }
        for (name, at) in &analysis.helpers.calls {
            calls.entry(name).or_default().insert(*at);
        }
    }
    let mut uses: HashMap<&str, usize> = HashMap::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "identifier" {
            let name = node.utf8_text(source.as_bytes()).unwrap_or("");
            *uses.entry(name).or_default() += 1;
        }
        stack.extend(node.named_children(&mut node.walk()));
    }
    let mut proven: Vec<Lines> = Vec::new();
    for (name, node) in methods {
        let closed = !has_modifier(*node, source, &["public", "protected", "internal"]);
        // One use is the declaration itself.
        let followed = calls.get(name.as_str()).map_or(0, HashSet::len);
        if closed && followed > 0 && uses.get(name.as_str()) == Some(&(followed + 1)) {
            proven.push((
                node.start_position().row as u64 + 1,
                node.end_position().row as u64 + 1,
            ));
        }
    }
    for (range, analysis) in results.iter_mut() {
        if proven.contains(range) {
            for (key, fixed) in &sinks {
                if key.0 >= range.0 && key.0 <= range.1 {
                    analysis.fixed_sinks.insert(*key, *fixed);
                }
            }
        }
    }
}

/// Whether `nodes` leave an enclosing loop or `switch` from anywhere but their last statement.
fn leaves_early(nodes: &[Node<'_>]) -> bool {
    let mut end = nodes.last().copied();
    while let Some(block) = end.filter(|n| n.kind() == "block") {
        end = block.named_children(&mut block.walk()).last();
    }
    let last = end.map(|n| n.id());
    let mut stack: Vec<(Node<'_>, bool)> = nodes.iter().map(|n| (*n, false)).collect();
    while let Some((node, nested)) = stack.pop() {
        match node.kind() {
            "goto_statement" | "yield_statement" => return true,
            // Inside a nested loop these leave that loop.
            "break_statement" | "continue_statement" if !nested && Some(node.id()) != last => {
                return true
            }
            kind if is_function_node(kind) => continue,
            _ => {}
        }
        // `continue` inside a nested `switch` still belongs to the loop outside it.
        let own_loop = nested
            || matches!(
                node.kind(),
                "for_statement" | "foreach_statement" | "while_statement" | "do_statement"
            );
        stack.extend(
            node.named_children(&mut node.walk())
                .map(|ch| (ch, own_loop)),
        );
    }
    false
}

/// A nested `switch` has `break` statements of its own.
fn has_nested_switch(nodes: &[Node<'_>]) -> bool {
    let mut stack = nodes.to_vec();
    while let Some(node) = stack.pop() {
        if node.kind() == "switch_statement" {
            return true;
        }
        stack.extend(node.named_children(&mut node.walk()));
    }
    false
}

impl<'a> PolyEvaluator<'a> {
    /// Types of the fields a method sees and of its parameters.
    pub(super) fn note_cs_types(&mut self, method: Node<'a>) {
        self.seed_cs_enclosing_fields(method);
        for (name, ty) in self.cs_params(method) {
            self.var_types.insert(name, simple_type_name(ty));
        }
    }

    fn cs_params(&self, method: Node<'a>) -> Vec<(String, &'a str)> {
        let Some(list) = method.child_by_field_name("parameters") else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for p in list.named_children(&mut list.walk()) {
            if p.kind() != "parameter" {
                continue;
            }
            let field = |f: &str| p.child_by_field_name(f).map_or("", |n| self.text(n));
            out.push((field("name").to_owned(), field("type")));
        }
        out
    }

    /// `string error = null`
    fn cs_has_default(method: Node<'a>, index: usize) -> bool {
        let Some(list) = method.child_by_field_name("parameters") else {
            return false;
        };
        let param = list
            .named_children(&mut list.walk())
            .filter(|p| p.kind() == "parameter")
            .nth(index);
        param.is_some_and(|p| {
            p.children(&mut p.walk())
                .any(|ch| matches!(ch.kind(), "=" | "equals_value_clause"))
        })
    }

    /// Makes fields with one value known, except where a parameter hides one.
    pub(super) fn seed_cs_fields(&self, method: Node<'a>, env: &mut Env) {
        let params = self.cs_params(method);
        for (name, value) in &self.file_ctx.cs.fixed_fields {
            if !params.iter().any(|(p, _)| p == name) {
                env.vars.insert(name.clone(), value.clone());
            }
        }
    }

    fn cs_class(mut node: Node<'a>) -> Option<Node<'a>> {
        while let Some(parent) = node.parent() {
            if parent.kind() == "declaration_list" {
                return Some(parent);
            }
            node = parent;
        }
        None
    }

    /// Runs a method of the same class with the values of this call. A method of this file that
    /// cannot be followed may have changed any field.
    pub(super) fn run_cs_method(
        &mut self,
        call: Node<'a>,
        func_txt: &str,
        args: &[AbstractValue],
        raw_args: &[&str],
        env: &mut Env,
    ) -> Option<AbstractValue> {
        self.check_cs_text_sinks(call, args, env);
        let name = func_txt.strip_prefix("this.").unwrap_or(func_txt);
        if !is_plain_ident(name) || !self.file_ctx.defined_fns.contains(name) {
            return None;
        }
        let ran = self.follow_cs_method(call, name, args, raw_args, env);
        let calls = &self.analysis.helpers.calls;
        if ran.is_none() || !calls.contains(&(name.to_owned(), call.id())) {
            for field in &self.file_ctx.cs.fields {
                if env.vars.contains_key(field) {
                    let next = env.get_var(field).join(&AbstractValue::Unknown);
                    env.vars.insert(field.clone(), next);
                }
            }
        }
        ran
    }

    fn follow_cs_method(
        &mut self,
        call: Node<'a>,
        name: &str,
        args: &[AbstractValue],
        raw_args: &[&str],
        env: &mut Env,
    ) -> Option<AbstractValue> {
        let method = *self.cs.methods?.get(name)?;
        let body = method.child_by_field_name("body")?;
        let params = self.cs_params(method);
        // `Page(url)` for `Page(string url, string error = null)`
        let complete = args.len() <= params.len()
            && (args.len()..params.len()).all(|i| Self::cs_has_default(method, i));
        let plain = complete
            && !raw_args.iter().any(|a| {
                let named = a
                    .split_once(':')
                    .is_some_and(|(n, _)| is_plain_ident(n.trim()));
                a.starts_with("ref ") || a.starts_with("out ") || named
            });
        if !plain
            || !self.can_inline(name)
            || Self::cs_class(method)?.id() != Self::cs_class(call)?.id()
        {
            return None;
        }
        let file = self.file_ctx;
        let mut inner = Env::default();
        for field in &file.cs.fields {
            if let Some(v) = env.vars.get(field) {
                inner.vars.insert(field.clone(), v.clone());
            }
        }
        self.seed_cs_fields(method, &mut inner);
        self.seed_constants(method, &mut inner);
        let hidden: HashSet<&String> = params.iter().map(|(p, _)| p).collect();
        for ((param, _), value) in params.iter().zip(args) {
            inner.vars.insert(param.clone(), value.clone());
        }
        for (param, _) in params.iter().skip(args.len()) {
            inner.vars.insert(param.clone(), AbstractValue::Unknown);
        }
        let held = self.cs_held_args(call, &params, env);
        let outer = std::mem::replace(&mut self.cs.held, held);
        let (value, finished) = self.run_helper(name, method, body, &mut inner);
        self.cs.held = outer;
        if !finished {
            return value.filter(AbstractValue::is_any_tainted);
        }
        self.analysis
            .helpers
            .calls
            .insert((name.to_owned(), call.id()));
        let declared = self.cs_locals(body);
        for field in &file.cs.fields {
            if hidden.contains(field) || declared.contains(field) {
                continue;
            }
            if let Some(v) = inner.vars.remove(field) {
                env.vars.insert(field.clone(), v);
            }
        }
        Some(value.unwrap_or(AbstractValue::Unknown))
    }

    fn cs_locals(&self, body: Node<'a>) -> HashSet<String> {
        let mut names = HashSet::new();
        let mut stack = vec![body];
        while let Some(node) = stack.pop() {
            if matches!(node.kind(), "variable_declarator" | "declaration_pattern") {
                let name = node
                    .child_by_field_name("name")
                    .or_else(|| node.named_child(0));
                names.extend(name.map(|n| self.text(n).to_owned()));
            }
            stack.extend(node.named_children(&mut node.walk()));
        }
        names
    }

    /// Remembers whether all text reaching a sink is the program's own.
    pub(super) fn note_cs_sink(&mut self, line: u64, mask: u32, args: &[AbstractValue]) {
        let fixed = args.iter().all(AbstractValue::is_always_safe);
        let seen = if self.in_helper() {
            &mut self.analysis.helpers.sinks
        } else {
            &mut self.analysis.fixed_sinks
        };
        *seen.entry((line, mask)).or_insert(true) &= fixed;
    }

    /// Runs a loop whose body runs exactly once as a block: `while (true) { ..; break; }` and
    /// `for (int i = 0; i < 1; i++) { .. }`.
    pub(super) fn exec_cs_single_pass(
        &mut self,
        node: Node<'a>,
        env: &mut Env,
    ) -> Option<FlowAction> {
        let body = node.child_by_field_name("body")?;
        if body.kind() != "block" {
            return None;
        }
        let statements: Vec<Node<'a>> = body
            .named_children(&mut body.walk())
            .filter(|n| n.kind() != "comment")
            .collect();
        if leaves_early(&statements) || has_nested_switch(&statements) {
            return None;
        }
        let last = statements.last()?.kind();
        let condition = node.child_by_field_name("condition");
        let endless = condition.is_none_or(|c| self.text(c) == "true");
        if node.kind() == "while_statement" && endless && last == "break_statement" {
            return Some(self.exec_cs_block(body, env));
        }
        if node.kind() != "for_statement"
            || matches!(last, "break_statement" | "continue_statement")
        {
            return None;
        }
        let init = node.child_by_field_name("initializer")?;
        let declarator = init
            .named_children(&mut init.walk())
            .find(|n| n.kind() == "variable_declarator")?;
        let name = self.text(declarator.child_by_field_name("name")?);
        let start = parse_java_int(self.text(declarator.named_child(1)?))?;
        let compact = |n: Node<'a>| -> String {
            self.text(n)
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect()
        };
        let limit = parse_java_int(compact(condition?).strip_prefix(&format!("{name}<"))?)?;
        let step = compact(node.child_by_field_name("update")?);
        let counts = [
            format!("{name}++"),
            format!("++{name}"),
            format!("{name}+=1"),
        ];
        if limit != start + 1
            || !counts.contains(&step)
            || written_names(body, self.source).contains(name)
        {
            return None;
        }
        self.exec_var_decl(init, env);
        let act = self.exec_cs_block(body, env);
        env.vars.remove(name);
        Some(act)
    }

    fn exec_cs_block(&mut self, body: Node<'a>, env: &mut Env) -> FlowAction {
        match self.exec_stmt(body, env) {
            FlowAction::Return => FlowAction::Return,
            _ => FlowAction::Continue,
        }
    }

    /// `switch`: the matching arm when the value and all labels are constant, else each arm on
    /// its own.
    pub(super) fn exec_cs_switch(&mut self, node: Node<'a>, env: &mut Env) -> Option<FlowAction> {
        let body = node.child_by_field_name("body")?;
        // Labels and statements; `case 1: case 2: ..` share the statements of the last.
        let mut arms: Vec<(Vec<Option<Node<'a>>>, Vec<Node<'a>>)> = Vec::new();
        let mut labels = Vec::new();
        let mut plain = true;
        for section in body.named_children(&mut body.walk()) {
            if section.kind() != "switch_section" {
                continue;
            }
            let default = section.child(0).is_some_and(|c| c.kind() == "default");
            let mut label = None;
            let mut statements = Vec::new();
            for ch in section.named_children(&mut section.walk()) {
                if is_statement_node(ch.kind()) {
                    statements.push(ch);
                } else if ch.kind() != "comment" {
                    plain &= label.is_none();
                    label = Some(ch);
                }
            }
            plain &= default == label.is_none();
            labels.push(label);
            if !statements.is_empty() {
                if leaves_early(&statements) || has_nested_switch(&statements) {
                    return None;
                }
                arms.push((std::mem::take(&mut labels), statements));
            }
        }
        let subject = self.eval_expr(node.child_by_field_name("value")?, env);
        let has_default = arms.iter().any(|(l, _)| l.iter().any(Option::is_none));
        if plain && subject.as_const_str().is_some() {
            let mut chosen = None;
            let mut known = true;
            for (i, (labels, _)) in arms.iter().enumerate() {
                for label in labels.iter().flatten() {
                    let text = self.text(*label);
                    let value = literal_value(label.named_child(0).unwrap_or(*label), self.source)
                        .or_else(|| literal_value(*label, self.source))
                        .or_else(|| self.file_ctx.cs.fixed_fields.get(text).cloned());
                    match value {
                        Some(v) if v == subject => {
                            chosen.get_or_insert(i);
                        }
                        Some(_) => {}
                        None => known = false,
                    }
                }
            }
            if known {
                let default = arms.iter().position(|(l, _)| l.iter().any(Option::is_none));
                let Some(i) = chosen.or(default) else {
                    return Some(FlowAction::Continue);
                };
                return Some(self.exec_cs_arm(&arms[i].1, env));
            }
        }
        self.branch_depth = self.branch_depth.saturating_add(1);
        let mut after: Option<Env> = (!has_default).then(|| env.clone());
        for (_, statements) in &arms {
            let mut own = env.clone();
            if self.exec_cs_arm(statements, &mut own) != FlowAction::Return {
                after = Some(match after {
                    Some(other) => other.join(&own),
                    None => own,
                });
            }
        }
        self.branch_depth = self.branch_depth.saturating_sub(1);
        match after {
            Some(after) => {
                *env = after;
                Some(FlowAction::Continue)
            }
            None => Some(FlowAction::Return),
        }
    }

    fn exec_cs_arm(&mut self, statements: &[Node<'a>], env: &mut Env) -> FlowAction {
        for statement in statements {
            match self.exec_stmt(*statement, env) {
                FlowAction::Continue => {}
                FlowAction::Break => return FlowAction::Continue,
                FlowAction::Return => return FlowAction::Return,
            }
        }
        FlowAction::Continue
    }

    /// The quote character open at the end of `node`, given the one open before it. The outer
    /// `None` means nobody can tell.
    #[allow(clippy::option_option)]
    fn cs_open_quote(&self, node: Node<'a>, env: &Env, open: Option<char>) -> Option<Option<char>> {
        match node.kind() {
            "binary_expression" => {
                let left = self.cs_open_quote(node.child_by_field_name("left")?, env, open)?;
                self.cs_open_quote(node.child_by_field_name("right")?, env, left)
            }
            "parenthesized_expression" => self.cs_open_quote(node.named_child(0)?, env, open),
            "string_literal" | "verbatim_string_literal" => {
                Some(quote_after(&parse_poly_string(self.text(node))?, open))
            }
            "identifier" => match env.get_var(self.text(node)) {
                AbstractValue::ConstStr(s) => Some(quote_after(&s, open)),
                AbstractValue::ConstInt(_) => Some(open),
                AbstractValue::Sanitized(m) | AbstractValue::SafeFor(m) if m & XML_ESCAPED != 0 => {
                    Some(open)
                }
                _ => None,
            },
            "invocation_expression" => {
                let callee = self.text(node.child_by_field_name("function")?);
                cs_flow::escapes_quotes(callee).then_some(open)
            }
            _ => None,
        }
    }

    /// `left + right`. Text with its quotes encoded cannot end a quoted XPath literal.
    pub(super) fn cs_concat(
        &self,
        left: Node<'a>,
        lv: &AbstractValue,
        rv: AbstractValue,
        env: &Env,
    ) -> AbstractValue {
        let escaped = matches!(rv, AbstractValue::Sanitized(m) if m & XML_ESCAPED != 0);
        let rv = if escaped && matches!(self.cs_open_quote(left, env, None), Some(Some(_))) {
            rv.with_sanitized(CWE_MASK_XPATHI)
        } else {
            rv
        };
        let right = left
            .parent()
            .and_then(|sum| sum.child_by_field_name("right"))
            .map_or("", |n| self.text(n));
        // `"https://" + host + Request.Path`: the path begins with `/` and ends the host.
        let rv = if cs_flow::is_request_path(right)
            && !lv.is_any_tainted()
            && self.cs_left_names_server(left)
        {
            rv.with_sanitized(CWE_MASK_REDIRECT)
        } else {
            rv
        };
        if rv.is_any_tainted() && self.cs_left_opens_query(left) {
            return cs_flow::joined(lv, &Self::cs_in_query(lv, rv));
        }
        cs_flow::joined(lv, &rv)
    }

    /// The parts of `$"a '{x}'"` in order.
    pub(super) fn cs_interpolated(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let mut text = AbstractValue::ConstStr(String::new());
        let mut open = Some(None);
        // `{_base}` at the very start, and how many parts came so far.
        let mut base = None;
        let mut parts = 0;
        // Some text before the current part opened the query of an address.
        let mut in_query = false;
        // How many parts there were when `https://` ended.
        let mut scheme = None;
        for ch in node.named_children(&mut node.walk()) {
            if ch.kind() == "interpolation" {
                let expr = ch
                    .named_children(&mut ch.walk())
                    .find(|n| !n.kind().starts_with("interpolation_"));
                let Some(expr) = expr else { continue };
                let mut value = self.eval_expr(expr, env);
                let raw = self.text(expr);
                // The text of `Request.QueryString` begins with `?`.
                if in_query || (parts > 0 && raw.ends_with("Request.QueryString")) {
                    value = Self::cs_in_query(&text, value);
                }
                // `https://{host}{Request.Path}`: the path begins with `/` and ends the host.
                if scheme.is_some_and(|at| parts > at)
                    && cs_flow::is_request_path(raw)
                    && !text.is_any_tainted()
                {
                    value = value.with_sanitized(CWE_MASK_REDIRECT);
                }
                // `{_base}{Request.Path}`: the path stands behind a folder of this site.
                let below_base = parts == 1
                    && cs_flow::is_request_path(raw)
                    && base.is_some_and(|name| self.cs_checked_not_empty(node, name));
                if parts == 0 && is_plain_ident(raw) && !value.is_any_tainted() {
                    base = Some(raw);
                }
                parts += 1;
                match value {
                    AbstractValue::Sanitized(m) | AbstractValue::SafeFor(m)
                        if m & XML_ESCAPED != 0 =>
                    {
                        if matches!(open, Some(Some(_))) {
                            value = value.with_sanitized(CWE_MASK_XPATHI);
                        }
                    }
                    AbstractValue::ConstInt(_) => {}
                    AbstractValue::ConstStr(ref s) => open = open.map(|o| quote_after(s, o)),
                    _ => open = None,
                }
                text = cs_flow::joined(&text, &value);
                if below_base {
                    text = cs_flow::on_this_site(&text);
                }
            } else if !ch.kind().starts_with("interpolation_") {
                parts += 1;
                let part = self.text(ch);
                if parts <= 2 && matches!(part, "https://" | "http://" | "://") {
                    scheme = Some(parts);
                }
                in_query |= cs_address::opens_query(part);
                open = open.map(|o| quote_after(part, o));
                text = cs_flow::joined(&text, &AbstractValue::ConstStr(part.to_owned()));
            }
        }
        text
    }

    /// Inside `if (!string.IsNullOrEmpty(name))` or `if (name.IsNotNullOrWhiteSpace() && ..)`.
    fn cs_checked_not_empty(&self, node: Node<'a>, name: &str) -> bool {
        let checks = [
            format!("!string.IsNullOrEmpty({name})"),
            format!("!string.IsNullOrWhiteSpace({name})"),
            format!("!String.IsNullOrEmpty({name})"),
            format!("!String.IsNullOrWhiteSpace({name})"),
            format!("{name}.IsNotNullOrEmpty()"),
            format!("{name}.IsNotNullOrWhiteSpace()"),
        ];
        let mut inner = node;
        while let Some(parent) = inner.parent() {
            if is_function_node(parent.kind()) {
                return false;
            }
            if parent.kind() == "if_statement"
                && parent.child_by_field_name("consequence").map(|n| n.id()) == Some(inner.id())
            {
                let test = parent
                    .child_by_field_name("condition")
                    .map_or("", |n| self.text(n));
                let checked = test
                    .split("&&")
                    .any(|part| checks.iter().any(|c| part.trim() == c.as_str()));
                if checked && !test.contains("||") {
                    return true;
                }
            }
            inner = parent;
        }
        false
    }

    /// `error == null`, where `error = ValidateName(name)` and that method of this file returns
    /// null only for a path inside a folder: `name` stays inside it there.
    pub(super) fn cs_checked_path(&self, cond: Node<'a>, holds: bool) -> Option<&'a str> {
        let test = self.text(cond).trim();
        let endings = if holds {
            ["== null", "is null"]
        } else {
            ["!= null", "is not null"]
        };
        let name = endings.iter().find_map(|e| test.strip_suffix(*e))?.trim();
        let mut method = cond;
        while !is_function_node(method.kind()) {
            method = method.parent()?;
        }
        if !is_plain_ident(name) || written_names(method, self.source).contains(name) {
            return None;
        }
        let mut declared = Vec::new();
        let mut stack = vec![method];
        while let Some(node) = stack.pop() {
            if node.kind() == "variable_declarator" {
                let id = node
                    .child_by_field_name("name")
                    .or_else(|| node.named_child(0))?;
                if self.text(id) == name {
                    declared.push(node);
                }
            }
            stack.extend(node.named_children(&mut node.walk()));
        }
        let [declared] = declared[..] else {
            return None;
        };
        let mut call = declared.named_child(1)?;
        if call.kind() == "await_expression" {
            call = call.named_child(0)?;
        }
        let callee = self.text(call.child_by_field_name("function")?);
        let callee = callee.strip_prefix("this.").unwrap_or(callee);
        let validator = *self.cs.methods?.get(callee)?;
        let list = call.child_by_field_name("arguments")?;
        let given: Vec<&'a str> = list
            .named_children(&mut list.walk())
            .map(|n| self.text(n))
            .collect();
        let between = self.source.get(declared.end_byte()..cond.start_byte())?;
        self.cs_params(validator)
            .iter()
            .zip(given)
            .find(|((param, _), text)| {
                let root = text.split('.').next().unwrap_or(text);
                text.split('.').all(is_plain_ident)
                    && !between.contains(root)
                    && self.cs_rejects_outside(validator, param)
            })
            .map(|(_, text)| text)
    }

    /// `if (!IsInside(folder, param)) { return error; }` in a method that ends in `return null;`
    fn cs_rejects_outside(&self, method: Node<'a>, param: &str) -> bool {
        let Some(body) = method.child_by_field_name("body") else {
            return false;
        };
        let nulls = self.text(body).matches("return null;").count();
        let last = body.named_children(&mut body.walk()).last();
        if nulls != 1
            || last.is_none_or(|n| self.text(n) != "return null;")
            || written_names(body, self.source).contains(param)
        {
            return false;
        }
        body.named_children(&mut body.walk())
            .filter(|n| n.kind() == "if_statement")
            .any(|n| {
                let test = n.child_by_field_name("condition");
                let then = n
                    .child_by_field_name("consequence")
                    .map_or("", |n| self.text(n));
                let returns = then
                    .trim_start_matches(['{', ' ', '\r', '\n', '\t'])
                    .starts_with("return ");
                returns && test.is_some_and(|t| self.cs_true_outside(t, param))
            })
    }

    /// Whether `test` holds for every `param` outside the folder: `a || !IsInside(folder, param)`
    fn cs_true_outside(&self, test: Node<'a>, param: &str) -> bool {
        match test.kind() {
            "parenthesized_expression" => test
                .named_child(0)
                .is_some_and(|n| self.cs_true_outside(n, param)),
            "binary_expression" => {
                let either = test
                    .child_by_field_name("operator")
                    .is_some_and(|op| self.text(op) == "||");
                either
                    && ["left", "right"]
                        .iter()
                        .filter_map(|side| test.child_by_field_name(side))
                        .any(|n| self.cs_true_outside(n, param))
            }
            "prefix_unary_expression" if self.text(test).starts_with('!') => {
                let call = test.named_child(0);
                let callee = call
                    .and_then(|c| c.child_by_field_name("function"))
                    .map_or("", |n| self.text(n));
                let args = call.and_then(|c| c.child_by_field_name("arguments"));
                is_inside_check(callee)
                    && args.is_some_and(|list| {
                        list.named_children(&mut list.walk())
                            .any(|n| self.text(n) == param)
                    })
            }
            _ => false,
        }
    }

    /// `n != null` or `n.HasValue`, where `n` starts as null and is only ever set by
    /// `n = int.Parse(text)`: `text` is a number there.
    pub(super) fn cs_parsed_text(&self, cond: Node<'a>, holds: bool) -> Option<&'a str> {
        let compact: String = self
            .text(cond)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let name = if holds {
            compact
                .strip_suffix("!=null")
                .or_else(|| compact.strip_suffix(".HasValue"))
        } else {
            compact.strip_suffix("==null")
        };
        let name = name.filter(|n| is_plain_ident(n))?;
        let mut method = cond;
        while !is_function_node(method.kind()) {
            method = method.parent()?;
        }
        // The block that declares `n`: a sibling block may have an `n` of its own.
        let declares = |block: Node<'a>| {
            block
                .named_children(&mut block.walk())
                .filter(|n| n.kind() == "local_declaration_statement")
                .flat_map(|n| n.named_children(&mut n.walk()).collect::<Vec<_>>())
                .flat_map(|n| n.named_children(&mut n.walk()).collect::<Vec<_>>())
                .any(|n| {
                    n.kind() == "variable_declarator"
                        && n.named_child(0).is_some_and(|id| self.text(id) == name)
                })
        };
        let mut scope = cond;
        while !declares(scope) {
            scope = scope.parent().filter(|p| p.id() != method.id())?;
        }
        let mut declared = None;
        let mut parsed = None;
        let mut writes: Vec<(&'a str, Node<'a>)> = Vec::new();
        let mut stack = vec![method];
        while let Some(node) = stack.pop() {
            let in_scope =
                scope.start_byte() <= node.start_byte() && node.end_byte() <= scope.end_byte();
            match node.kind() {
                "variable_declarator" => {
                    let id = node
                        .child_by_field_name("name")
                        .or_else(|| node.named_child(0))?;
                    if self.text(id) == name && in_scope {
                        if declared.replace(node).is_some()
                            || self.text(node.named_child(1)?) != "null"
                        {
                            return None;
                        }
                    } else {
                        writes.push((self.text(id), node));
                    }
                }
                "assignment_expression" => {
                    let left = node.child_by_field_name("left")?;
                    if self.text(left) == name && in_scope {
                        if parsed.replace(node).is_some() {
                            return None;
                        }
                    } else {
                        writes.push((self.text(left), node));
                    }
                }
                "argument" | "postfix_unary_expression" | "prefix_unary_expression" => {
                    writes.push((self.text(node), node));
                }
                _ => {}
            }
            stack.extend(node.named_children(&mut node.walk()));
        }
        let (declared, parsed) = (declared?, parsed?);
        let call = parsed.child_by_field_name("right")?;
        let callee = self.text(call.child_by_field_name("function")?);
        if !is_number_parser(callee) || parsed.end_byte() > cond.start_byte() {
            return None;
        }
        let list = call.child_by_field_name("arguments")?;
        let text = self.text(list.named_child(0)?);
        if !is_plain_ident(text) || list.named_child_count() != 1 {
            return None;
        }
        // In a loop an earlier pass could have set `n` from other text.
        let mut outer = parsed;
        while let Some(parent) = outer.parent().filter(|p| p.id() != method.id()) {
            let holds_both = parent.start_byte() <= declared.start_byte()
                && declared.end_byte() <= parent.end_byte();
            if is_function_node(parent.kind())
                || (!holds_both
                    && matches!(
                        parent.kind(),
                        "for_statement" | "foreach_statement" | "while_statement" | "do_statement"
                    ))
            {
                return None;
            }
            outer = parent;
        }
        let changed = writes.iter().any(|(target, node)| {
            let mut words = target.split(|c: char| !(c.is_alphanumeric() || c == '_'));
            let passed = node.kind() == "argument"
                && !(target.starts_with("ref ") || target.starts_with("out "));
            let counted = !matches!(
                node.kind(),
                "postfix_unary_expression" | "prefix_unary_expression"
            ) || target.contains("++")
                || target.contains("--");
            let mut inside = *node;
            let mut in_callback = false;
            while let Some(p) = inside.parent().filter(|p| p.id() != method.id()) {
                in_callback |= is_function_node(p.kind());
                inside = p;
            }
            !passed
                && counted
                && words.any(|w| w == text)
                && (in_callback
                    || (node.start_byte() > parsed.start_byte()
                        && node.end_byte() <= scope.end_byte()))
        });
        (!changed).then_some(text)
    }
}

fn is_number_parser(callee: &str) -> bool {
    let callee = callee.strip_prefix("System.").unwrap_or(callee);
    let Some((ty, "Parse")) = callee.split_once('.') else {
        return false;
    };
    matches!(
        ty,
        "int" | "long" | "short" | "byte" | "uint" | "ulong" | "Int16" | "Int32" | "Int64"
    )
}

fn quote_after(text: &str, mut open: Option<char>) -> Option<char> {
    for c in text.chars().filter(|c| matches!(c, '\'' | '"')) {
        match open {
            Some(q) if q == c => open = None,
            Some(_) => {}
            None => open = Some(c),
        }
    }
    open
}
