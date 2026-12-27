//! Statements: declarations, assignments, branches and loops.

use super::*;

impl<'a> PolyEvaluator<'a> {
    pub(in crate::verifier) fn exec_stmt(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        if self.eval_depth >= MAX_POLY_EVAL_DEPTH || self.expired() {
            self.analysis.incomplete = true;
            self.budget_exhausted = true;
            self.analysis.cut = true;
            return FlowAction::Continue;
        }
        self.eval_depth += 1;
        let res = self.exec_stmt_inner(node, env);
        self.eval_depth -= 1;
        res
    }

    pub(super) fn exec_stmt_inner(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        match node.kind() {
            "program" | "source_file" | "compilation_unit" | "translation_unit" | "block"
            | "statement_block" | "statement_list" | "compound_statement" | "else_clause" => {
                self.exec_block_stmt(node, env)
            }
            "return_statement" | "return_expression" | "throw_statement" => {
                self.mark_line(node);
                let mut c = node.walk();
                let mut values: Vec<Node<'a>> = node.named_children(&mut c).collect();
                if let [list] = values.as_slice() {
                    if self.lang == PolyLang::Go && list.kind() == "expression_list" {
                        let list = *list;
                        values = list.named_children(&mut list.walk()).collect();
                    }
                }
                let mut last = None;
                for (index, ch) in values.into_iter().enumerate() {
                    let value = self.eval_expr(ch, env);
                    if index == 0 && node.kind() != "throw_statement" {
                        self.note_return(&value);
                        self.note_go_return(node, Some(&value), env);
                    }
                    last = Some(value);
                }
                if last.is_none() {
                    self.note_go_return(node, None, env);
                }
                if self.is_c() {
                    self.note_c_return(last, env);
                } else if self.lang == PolyLang::CSharp {
                    self.check_cs_return(last.as_ref(), self.line_of(node));
                    self.note_c_return(last, env);
                }
                FlowAction::Return
            }
            "break_statement" | "continue_statement" => {
                self.mark_line(node);
                if let Some(seen) = self.cs.jumps.last_mut() {
                    *seen = Some(seen.take().map_or_else(|| env.clone(), |e| e.join(env)));
                }
                FlowAction::Break
            }
            "if_statement" | "if_expression" => self.exec_if(node, env),
            "export_statement" => {
                self.mark_line(node);
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if is_function_node(ch.kind()) {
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
                    if expr.kind() == "call_expression" && self.ends_program(expr) {
                        return FlowAction::Return;
                    }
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
                        if self.lang == PolyLang::CSharp {
                            self.note_cs_catch(ch);
                        }
                        let mut sub = catch_base.clone();
                        let mut leaves = false;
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
                            leaves = self.exec_stmt(cb, &mut sub) == FlowAction::Return;
                        }
                        // Code after `catch (e) { throw e }` runs only when nothing failed.
                        if !(leaves && self.is_js()) {
                            *env = env.join(&sub);
                        }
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
            "unsafe_block" if self.lang == PolyLang::Rust => {
                self.analysis.incomplete = true;
                if let Some(inner) = node.named_child(0) {
                    self.exec_stmt(inner, env)
                } else {
                    FlowAction::Continue
                }
            }
            "match_expression" if self.lang == PolyLang::Rust => {
                let _ = self.eval_rust_match_expr(node, env);
                FlowAction::Continue
            }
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
            "switch_statement" if self.is_c() => {
                self.exec_c_switch(node, env);
                FlowAction::Continue
            }
            "preproc_if" | "preproc_ifdef" | "preproc_else" | "preproc_elif" if self.is_c() => {
                self.exec_c_preproc(node, env);
                FlowAction::Continue
            }
            // Svelte reactive statements (`$: cleanBio = DOMPurify.sanitize(data.bio);`).
            "labeled_statement"
                if self.lang == PolyLang::Svelte
                    && node
                        .child_by_field_name("label")
                        .or_else(|| node.named_child(0))
                        .is_some_and(|l| self.text(l).trim() == "$") =>
            {
                self.mark_line(node);
                let body = node
                    .child_by_field_name("body")
                    .or_else(|| node.named_child(1));
                match body {
                    Some(inner) => self.exec_stmt(inner, env),
                    None => FlowAction::Continue,
                }
            }
            // Other ways to the label are not followed.
            "labeled_statement" if self.is_c() => {
                self.analysis.incomplete = true;
                let last = node.named_child_count().saturating_sub(1) as u32;
                match node.named_child(last) {
                    Some(inner) => self.exec_stmt(inner, env),
                    None => FlowAction::Continue,
                }
            }
            "goto_statement" if self.is_c() => {
                self.analysis.incomplete = true;
                FlowAction::Continue
            }
            "switch_statement" if self.lang == PolyLang::CSharp => {
                self.mark_line(node);
                match self.exec_cs_switch(node, env) {
                    Some(act) => act,
                    None => {
                        self.eval_unmodeled_children(node, env);
                        FlowAction::Continue
                    }
                }
            }
            _ => {
                // Opt-in soundness: any unmodeled statement (`switch`, `match`, `defer`, `go`,
                // etc.) disables refutation for this function. Evaluate children on cloned envs
                // (never strong-updating across arms!) and havoc all assigned vars.
                self.mark_line(node);
                self.eval_unmodeled_children(node, env);
                FlowAction::Continue
            }
        }
    }

    /// Executes a block / statement list while preserving lexical block scoping (so Go bare
    /// `{ cmd := "ls"; _ = cmd }` and JS/Rust/C/C++/C# inner `let`/`const`/local declarations
    /// never overwrite outer variables) and marking nested local functions incomplete.
    pub(super) fn exec_block_stmt(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        let is_nested_block = match node.kind() {
            "block" | "statement_block" | "compound_statement" => {
                node.parent().is_some_and(|p| !is_function_node(p.kind()))
            }
            // In tree-sitter-go, `block` wraps its statements in a `statement_list` child.
            "statement_list" => node.parent().is_some_and(|p| {
                p.kind() == "block" && p.parent().is_some_and(|gp| !is_function_node(gp.kind()))
            }),
            _ => false,
        };
        let saved_outer = is_nested_block.then(|| (env.vars.clone(), env.normalized_vars.clone()));
        let mut block_declared: HashSet<String> = HashSet::new();

        let mut act = FlowAction::Continue;
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            if is_function_node(ch.kind()) {
                // Nested hoisted `function pick() { cmd = req.query.c; }` or local function may
                // mutate outer variables when invoked: havoc assigned vars and mark incomplete.
                self.exec_closure(ch, env);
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

    pub(super) fn collect_declared_names(&self, decl: Node<'a>, out: &mut HashSet<String>) {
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
    pub(in crate::verifier) fn collect_pattern_ident_names(
        &self,
        node: Node<'a>,
        out: &mut HashSet<String>,
    ) {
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

    pub(super) fn havoc_ident(&mut self, name: &str, env: &mut Env) {
        if !is_plain_ident(name) || name == "_" {
            return;
        }
        let next = env.get_var(name).join(&AbstractValue::Unknown);
        env.vars.insert(name.to_owned(), next);
        env.normalized_vars.remove(name);
        env.forget_checks(name);
        self.safe_path_bases.remove(name);
        self.fixed_host_url_vars.remove(name);
    }

    pub(super) fn havoc_pattern_identifiers(&mut self, node: Node<'a>, env: &mut Env) {
        let mut names = HashSet::new();
        self.collect_pattern_ident_names(node, &mut names);
        for name in names {
            self.havoc_ident(&name, env);
        }
    }

    /// Havocs the root identifier of an lvalue (`a[1]` -> `a`, `obj.x` -> `obj`, `cmd` -> `cmd`).
    pub(super) fn havoc_root_ident(&mut self, mut node: Node<'a>, env: &mut Env) {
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
    pub(super) fn eval_lhs_side_effects(&mut self, l: Node<'a>, env: &mut Env) {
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

    pub(super) fn exec_loop(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        self.analysis.reachable_lines.insert(self.line_of(node));
        if self.lang == PolyLang::CSharp {
            if let Some(act) = self.exec_cs_single_pass(node, env) {
                return act;
            }
        }
        if self.is_c() {
            if let Some(act) = self.exec_c_block_loop(node, env) {
                return act;
            }
        }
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
        if self.lang == PolyLang::CSharp {
            self.note_cs_loop_type(node);
        }
        // `while (fgets(line, n, in))`, `while ((line = reader.ReadLine()) != null)`
        if (self.is_c() || self.lang == PolyLang::CSharp) && node.kind() != "do_statement" {
            if let Some(init) = node.child_by_field_name("initializer") {
                if init.kind().ends_with("declaration") {
                    self.exec_var_decl(init, env);
                } else {
                    let _ = self.eval_expr(init, env);
                }
            }
            if let Some(cond) = node.child_by_field_name("condition") {
                let cond = cond.child_by_field_name("value").unwrap_or(cond);
                let _ = self.eval_expr(cond, env);
            }
        }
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
            self.cs.jumps.push(None);
            let _ = self.exec_stmt(body, &mut loop_env);
            if let Some(Some(jumped)) = self.cs.jumps.pop() {
                loop_env = loop_env.join(&jumped);
            }
            self.in_loop_depth = self.in_loop_depth.saturating_sub(1);
            *env = pre_loop.join(env).join(&loop_env);
            self.note_go_characters(node, &pre_loop, env);
        }
        FlowAction::Continue
    }

    pub(super) fn havoc_loop_targets(&mut self, node: Node<'a>, env: &mut Env) {
        let mut iterable = AbstractValue::Unknown;
        for field in ["right", "value"] {
            if let Some(iter) = node.child_by_field_name(field) {
                iterable = self.eval_expr(iter, env);
            }
        }
        for field in ["left", "pattern", "declarator"] {
            if let Some(target) = node.child_by_field_name(field) {
                if target.kind() != "identifier" {
                    self.analysis.incomplete = true;
                }
                self.bind_loop_target(target, &iterable, env);
            }
        }
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            if ch.kind() == "range_clause" {
                let iterable = ch
                    .child_by_field_name("right")
                    .map(|right| self.eval_expr(right, env))
                    .unwrap_or(AbstractValue::Unknown);
                if let Some(left) = ch.child_by_field_name("left") {
                    // `for i, v := range x`: `i` is the index, only `v` carries the element.
                    self.bind_loop_target(left, &AbstractValue::Unknown, env);
                    if let Some(value) = left.named_child(1) {
                        self.bind_loop_target(value, &iterable, env);
                    }
                }
            }
        }
    }

    /// Every iteration assigns the loop target anew. Elements of a tainted collection are
    /// tainted, anything else is unknown.
    pub(super) fn bind_loop_target(
        &mut self,
        target: Node<'a>,
        iterable: &AbstractValue,
        env: &mut Env,
    ) {
        self.havoc_pattern_identifiers(target, env);
        let mut names = HashSet::new();
        self.collect_pattern_ident_names(target, &mut names);
        for name in names {
            let element = if iterable.is_any_tainted() {
                iterable.clone()
            } else {
                AbstractValue::Unknown
            };
            env.vars.insert(name, element);
        }
    }

    pub(super) fn havoc_poly_assigned_vars(&mut self, node: Node<'a>, env: &mut Env) {
        let mut stack = vec![node];
        let mut visited = 0usize;
        while let Some(cur) = stack.pop() {
            visited += 1;
            if visited > 4_096 {
                self.analysis.incomplete = true;
                self.analysis.cut = true;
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
                // In Rust, `&x` is an immutable shared borrow that cannot mutate `x`; only `&mut x` can.
                "pointer_expression" | "reference_expression" | "unary_expression"
                    if self.text(cur).trim_start().starts_with('&')
                        && (self.lang != PolyLang::Rust
                            || self.text(cur).trim_start().starts_with("&mut")) =>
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

    pub(super) fn exec_if(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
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
        // Rust `if let Some(x) = expr { ... }`: evaluate `expr` and remember pattern bindings for `env_then`.
        let rust_let_bindings: Option<(Vec<String>, AbstractValue)> = if self.lang == PolyLang::Rust
            && cond_node.is_some_and(|c| c.kind() == "let_condition")
        {
            let lc = cond_node.expect("checked");
            let rhs_val = lc
                .child_by_field_name("value")
                .map(|v| self.eval_expr(v, env))
                .unwrap_or(AbstractValue::Unknown);
            let mut names = Vec::new();
            if let Some(pat) = lc.child_by_field_name("pattern") {
                self.collect_rust_pattern_bindings(pat, &mut names);
            }
            Some((names, rhs_val))
        } else {
            None
        };
        let cond_val = if rust_let_bindings.is_some() {
            AbstractValue::Unknown
        } else {
            cond_node
                .map(|c| self.eval_expr(c, env))
                .unwrap_or(AbstractValue::Unknown)
        };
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
                    if let Some((ref names, ref rhs_val)) = rust_let_bindings {
                        for name in names {
                            env_then.vars.insert(name.clone(), rhs_val.clone());
                        }
                    } else if let Some(cn) = cond_node {
                        self.apply_guard_refinements(cn, true, &mut env_then, 0);
                        self.apply_guard_refinements(cn, false, &mut env_else, 0);
                    }
                    let act_then = cons
                        .map(|c| self.exec_stmt(c, &mut env_then))
                        .unwrap_or(FlowAction::Continue);
                    if self.lang == PolyLang::Rust
                        && act_then == FlowAction::Return
                        && cond_node.is_some_and(|c| c.kind() == "let_condition")
                    {
                        let lc = cond_node.expect("checked");
                        let is_err_pat = lc
                            .child_by_field_name("pattern")
                            .is_some_and(|p| self.text(p).trim_start().starts_with("Err("));
                        if is_err_pat {
                            if let Some(val_n) = lc.child_by_field_name("value") {
                                self.note_rust_err_exit_guards(val_n, &mut env_else);
                            }
                        }
                    }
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
                        (FlowAction::Break, FlowAction::Continue) if self.leaves_round(node) => {
                            *env = env_else;
                            FlowAction::Continue
                        }
                        (FlowAction::Continue, FlowAction::Break) if self.leaves_round(node) => {
                            *env = env_then;
                            FlowAction::Continue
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
            // Re-join the outer variables that `if x := ...;` shadows. The others keep what the
            // condition proved about them.
            let mut declared = HashSet::new();
            if let Some(init) = node.child_by_field_name("initializer") {
                self.collect_declared_names(init, &mut declared);
            }
            for (k, v) in outer.vars {
                if !declared.contains(&k) {
                    continue;
                }
                let merged = env.get_var(&k).join(&v);
                env.vars.insert(k, merged);
            }
        }
        act
    }

    fn leaves_round(&self, branch: Node<'a>) -> bool {
        !self.cs.jumps.is_empty() && crate::verifier::eval::skips_the_round(branch)
    }

    /// Returns true ONLY when the AST node itself IS a filesystem path normalization call
    /// (never `str.normalize("NFC")` Unicode normalization or `x || path.resolve(d)`).
    pub(super) fn is_path_normalizer_node(&self, mut node: Node<'a>) -> bool {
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
                            "unwrap"
                                | "expect"
                                | "unwrap_or_default"
                                | "unwrap_or"
                                | "unwrap_or_else"
                                | "or_else"
                                | "or"
                                | "ok"
                                | "ok_or"
                                | "ok_or_else"
                                | "map_err"
                                | "context"
                                | "with_context"
                                | "inspect"
                                | "inspect_err"
                                | "as_path"
                                | "to_path_buf"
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
                // Joining also removes the `..` steps.
                | "filepath.Join"
                | "path.Join"
                | "path.join"
                | "path.normalize"
                | "path.resolve"
                | "Path.GetFullPath"
                | "fs.realpathSync"
                | "realpathSync"
                | "realpath"
                | "std::fs::canonicalize"
                | "fs::canonicalize"
                | "tokio::fs::canonicalize"
                | "async_std::fs::canonicalize"
        ) || (self.lang == PolyLang::Rust
            && (ft.ends_with(".canonicalize") || ft.ends_with("::canonicalize_prospective")))
            || (matches!(
                self.lang,
                PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
            ) && super::super::frameworks::js_ts::is_jsts_path_normalizer(ft))
            || (self.lang == PolyLang::CSharp
                && super::super::frameworks::csharp::is_cs_path_normalizer(ft, mname))
            || (matches!(self.lang, PolyLang::C | PolyLang::Cpp)
                && super::super::frameworks::c_cpp::is_c_path_normalizer(ft, mname))
    }

    pub(super) fn bind_var(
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
        let base_not_untrusted = !val.is_any_tainted() || is_looked_up_record(&val);
        let is_path_base = base_not_untrusted
            && rhs_node.is_some_and(|n| match self.lang {
                PolyLang::Rust => {
                    self.in_loop_depth == self.closure_depth
                        && (is_nontrivial_rust_path_base_expr(self.text(n))
                            || is_rust_configured_dir_expr(self.text(n))
                            || is_rust_matched_root_expr(self.text(n)))
                }
                PolyLang::CSharp => cs_flow::ends_with_separator(self.text(n)),
                _ => false,
            });
        if is_path_base {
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
        env.note_url_alias(&name, rhs_node.map_or("", |n| self.text(n)));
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
            self.note_js_match(&name, rhs_node, env);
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

    pub(super) fn exec_var_decl(&mut self, node: Node<'a>, env: &mut Env) {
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
                if raw_name == "_" {
                    // Discard binding (`let _ = expr;`) binds no variable and never makes flow incomplete.
                } else if is_plain_ident(raw_name) {
                    self.bind_var(env, raw_name.to_owned(), val, val_n);
                } else {
                    self.havoc_pattern_identifiers(pat, env);
                    if self.lang == PolyLang::Rust
                        && self.in_loop_depth == self.closure_depth
                        && (!val.is_any_tainted() || is_looked_up_record(&val))
                        && val_n.is_some_and(|n| {
                            is_rust_configured_dir_expr(self.text(n))
                                || is_rust_matched_root_expr(self.text(n))
                        })
                    {
                        let mut bound = Vec::new();
                        self.collect_rust_pattern_bindings(pat, &mut bound);
                        if let Some(first) = bound.first() {
                            self.safe_path_bases.insert(first.clone());
                        }
                    }
                    self.analysis.incomplete = true;
                }
            }
            return;
        }
        if self.is_c() && node.kind() == "declaration" {
            self.exec_c_declaration(node, env);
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
                    if vn.kind() == "equals_value_clause"
                        || (vn.kind() == "expression_list" && vn.named_child_count() == 1)
                    {
                        val_n = vn.named_child(0);
                    }
                }
                // `var id int64`: the second child is the type.
                if self.lang == PolyLang::Go && cur.child_by_field_name("value").is_none() {
                    val_n = None;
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
                let val = if self.lang == PolyLang::CSharp {
                    self.cs_found_things(cur, val_n, val)
                } else {
                    val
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
                            self.note_cs_binding(trimmed, val_n);
                        }
                        self.bind_var(env, trimmed.to_owned(), val, val_n);
                    } else {
                        let mut bound = HashSet::new();
                        self.collect_pattern_ident_names(nn, &mut bound);
                        for b in bound {
                            let part = self.js_destructured(nn, val_n, &val, &b);
                            let next = part.unwrap_or_else(|| {
                                if val.is_any_tainted() {
                                    AbstractValue::Tainted
                                } else {
                                    env.get_var(&b).join(&AbstractValue::Unknown)
                                }
                            });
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

    pub(super) fn assign_go_target(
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
            let part = |var: &str| {
                var.strip_prefix(name.as_str())
                    .is_some_and(|rest| rest.starts_with(['.', '[']))
            };
            env.vars.retain(|var, _| !part(var));
            if is_compound {
                let next = env.get_var(&name).join(&val);
                self.bind_var(env, name, next, None);
            } else {
                let val = self.split_struct_fields(&name, val, rhs_node, env);
                self.bind_var(env, name, val, rhs_node);
            }
        } else {
            self.eval_lhs_side_effects(lnode, env);
            self.havoc_root_ident(lnode, env);
            if val.is_any_tainted() {
                let target = match lnode.kind() {
                    "selector_expression" => Some(lnode),
                    "index_expression" => lnode.named_child(0),
                    _ => None,
                };
                if let Some(target) = target {
                    let name = self.text(target).replace("(*", "").replace(')', "");
                    if name.split('.').all(is_plain_ident) {
                        // `m["name"] = x` changes one entry of the map.
                        // Which one `m[key] = x` changes is not known.
                        let key = lnode.named_child(1).filter(|_| target != lnode);
                        let entry = match key.map(|k| (k.kind(), self.text(k))) {
                            Some((kind, key)) if kind.ends_with("string_literal") => {
                                Some(format!("{name}[{key}]"))
                            }
                            None | Some(("int_literal", _)) => Some(name),
                            Some(_) => None,
                        };
                        if let Some(entry) = entry {
                            env.vars.insert(entry, val);
                        }
                    }
                }
            } else if lnode.kind() == "index_expression" {
                env.vars.remove(self.text(lnode));
            }
            if !matches!(
                lnode.kind(),
                "index_expression" | "selector_expression" | "subscript_expression"
            ) {
                self.havoc_pattern_identifiers(lnode, env);
                self.analysis.incomplete = true;
            }
        }
    }

    /// `u := User{Name: t, Id: 1}`: only `u.Name` holds the input. Returns the value of `u` itself.
    pub(super) fn split_struct_fields(
        &mut self,
        name: &str,
        val: AbstractValue,
        rhs: Option<Node<'a>>,
        env: &mut Env,
    ) -> AbstractValue {
        let literal = rhs.map(|n| match n.kind() {
            "unary_expression" => n.child_by_field_name("operand").unwrap_or(n),
            _ => n,
        });
        let Some(literal) = literal.filter(|n| {
            val.is_any_tainted()
                && n.kind() == "composite_literal"
                && n.child_by_field_name("type")
                    .is_some_and(|t| self.text(t).split('.').all(is_plain_ident))
        }) else {
            return val;
        };
        let Some(body) = literal.child_by_field_name("body") else {
            return val;
        };
        let entries = self.composite_entries(body);
        let field = |key: &Option<Node<'a>>| key.filter(|k| k.kind() == "identifier");
        if entries.iter().any(|(key, _)| field(key).is_none()) {
            return val;
        }
        for (key, value) in &entries {
            let v = self.eval_expr(*value, env);
            if let Some(key) = field(key).filter(|_| v.is_any_tainted()) {
                env.vars.insert(format!("{name}.{}", self.text(key)), v);
            }
        }
        AbstractValue::Unknown
    }

    pub(super) fn exec_go_assignment(&mut self, node: Node<'a>, env: &mut Env) {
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
                } else if idx == 1 && self.text(rnodes[0]).contains(".FormFile(") {
                    // The file's name and headers.
                    self.assign_go_target(*lnode, v.clone(), None, false, env);
                } else {
                    // Multi-return (`u, cmd := parse(r)`): never leave secondary targets with
                    // stale constants from earlier assignments!
                    self.assign_go_target(*lnode, AbstractValue::Unknown, None, false, env);
                }
            }
            if lnodes[0].kind() == "identifier" && rnodes[0].kind() == "call_expression" {
                self.note_pattern_result(self.text(lnodes[0]), rnodes[0], env);
            }
        } else {
            for (l, r) in lnodes.iter().zip(rnodes.iter()) {
                let v = self.eval_expr(*r, env);
                self.assign_go_target(*l, v, Some(*r), is_compound, env);
            }
        }
    }

    /// Evaluates a Rust `block` as an expression, returning the value of its trailing expression.
    pub(in crate::verifier) fn eval_rust_block_expr(
        &mut self,
        block: Node<'a>,
        env: &mut Env,
    ) -> AbstractValue {
        let mut c = block.walk();
        let children: Vec<Node<'a>> = block
            .named_children(&mut c)
            .filter(|n| !matches!(n.kind(), "line_comment" | "block_comment"))
            .collect();
        let mut last_val = AbstractValue::Unknown;
        for (idx, ch) in children.iter().enumerate() {
            let is_last = idx + 1 == children.len();
            // In tree-sitter-rust, block-ending expressions (`if`, `match`, `{ ... }`) without a
            // trailing `;` can still be wrapped in `expression_statement` even when they are the
            // block's tail return expression.
            let tail_expr = if is_last
                && ch.kind() == "expression_statement"
                && !self.text(*ch).trim_end().ends_with(';')
            {
                ch.named_child(0)
                    .filter(|n| matches!(n.kind(), "if_expression" | "match_expression" | "block"))
            } else if is_last
                && (matches!(ch.kind(), "if_expression" | "match_expression" | "block")
                    || (!is_statement_node(ch.kind()) && ch.kind() != "let_declaration"))
            {
                Some(*ch)
            } else {
                None
            };
            if let Some(expr) = tail_expr {
                self.mark_line(expr);
                last_val = self.eval_expr(expr, env);
            } else {
                let act = self.exec_stmt(*ch, env);
                if act != FlowAction::Continue {
                    break;
                }
            }
        }
        last_val
    }

    /// True when a Rust `if`/`else` branch's trailing expression is an error/empty variant
    /// (`Err(...)` / `None` / `return Err(...)` / `return None`), which never produces an `Ok`/`Some`
    /// value when the caller unwraps with `?` or `.unwrap()`.
    fn is_rust_err_or_none_branch(&self, node: Node<'a>) -> bool {
        let mut cur = node;
        if cur.kind() == "else_clause" {
            if let Some(ch) = cur.named_child(0) {
                cur = ch;
            }
        }
        if cur.kind() == "block" {
            let mut c = cur.walk();
            let last = cur
                .named_children(&mut c)
                .filter(|n| !matches!(n.kind(), "line_comment" | "block_comment"))
                .last();
            let Some(tail) = last else { return false };
            cur = tail;
        }
        let raw = self.text(cur).trim().trim_end_matches(';').trim();
        let raw = raw.strip_prefix("return ").map(str::trim).unwrap_or(raw);
        matches!(raw, "None" | "Option::None")
            || raw.starts_with("Err(")
            || raw.starts_with("Err (")
            || raw.starts_with("Result::Err(")
            || raw.starts_with("std::result::Result::Err(")
    }

    /// Evaluates a Rust `if` / `if let` expression, returning the joined value of its branches.
    pub(super) fn eval_rust_if_expr(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let cond_node = node.child_by_field_name("condition");
        let rust_let_bindings: Option<(Vec<String>, AbstractValue)> =
            if cond_node.is_some_and(|c| c.kind() == "let_condition") {
                let lc = cond_node.expect("checked");
                let rhs_val = lc
                    .child_by_field_name("value")
                    .map(|v| self.eval_expr(v, env))
                    .unwrap_or(AbstractValue::Unknown);
                let mut names = Vec::new();
                if let Some(pat) = lc.child_by_field_name("pattern") {
                    self.collect_rust_pattern_bindings(pat, &mut names);
                }
                Some((names, rhs_val))
            } else {
                None
            };
        if rust_let_bindings.is_none() {
            if let Some(cn) = cond_node {
                let _ = self.eval_expr(cn, env);
            }
        }
        let mut env_then = env.clone();
        let mut env_else = env.clone();
        if let Some((names, rhs_val)) = rust_let_bindings {
            for name in names {
                env_then.vars.insert(name, rhs_val.clone());
            }
        } else if let Some(cn) = cond_node {
            self.apply_guard_refinements(cn, true, &mut env_then, 0);
            self.apply_guard_refinements(cn, false, &mut env_else, 0);
        }
        let then_node = node.child_by_field_name("consequence");
        let else_node = node.child_by_field_name("alternative");
        let v_then = then_node
            .map(|c| self.eval_rust_block_expr(c, &mut env_then))
            .unwrap_or(AbstractValue::Unknown);
        let v_else = else_node
            .map(|a| {
                let inner = if a.kind() == "else_clause" {
                    a.named_child(0).unwrap_or(a)
                } else {
                    a
                };
                if inner.kind() == "if_expression" {
                    self.eval_rust_if_expr(inner, &mut env_else)
                } else {
                    self.eval_rust_block_expr(inner, &mut env_else)
                }
            })
            .unwrap_or(AbstractValue::Unknown);
        *env = env_then.join(&env_else);
        let then_err = then_node.is_some_and(|c| self.is_rust_err_or_none_branch(c));
        let else_err = else_node.is_some_and(|a| self.is_rust_err_or_none_branch(a));
        if then_err && !else_err {
            v_else
        } else if !then_err && else_err {
            v_then
        } else {
            v_then.join(&v_else)
        }
    }

    /// Evaluates a Rust `match expr { pat => body, ... }` binding arm pattern identifiers to
    /// the scrutinee's abstract value and joining arm environments & values.
    pub(super) fn eval_rust_match_expr(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        self.analysis.incomplete = true;
        let scrutinee = node
            .child_by_field_name("value")
            .map(|v| self.eval_expr(v, env))
            .unwrap_or(AbstractValue::Unknown);
        let Some(body) = node.child_by_field_name("body") else {
            return AbstractValue::Unknown;
        };
        let base = env.clone();
        let mut out_val: Option<AbstractValue> = None;
        let mut out_env: Option<Env> = None;
        let mut c = body.walk();
        for arm in body.named_children(&mut c) {
            if arm.kind() != "match_arm" {
                continue;
            }
            let mut arm_env = base.clone();
            let mut arm_bound = Vec::new();
            if let Some(pat) = arm.child_by_field_name("pattern") {
                self.collect_rust_pattern_bindings(pat, &mut arm_bound);
                for name in &arm_bound {
                    arm_env.vars.insert(name.clone(), scrutinee.clone());
                }
                if let Some(guard) = pat.child_by_field_name("condition") {
                    let _ = self.eval_expr(guard, &mut arm_env);
                    self.apply_guard_refinements(guard, true, &mut arm_env, 0);
                }
            }
            let (val, arm_exits) = if let Some(v) = arm.child_by_field_name("value") {
                if v.kind() == "block" {
                    let exits = v
                        .named_child(v.named_child_count().saturating_sub(1) as u32)
                        .is_some_and(|last| {
                            last.kind() == "return_expression"
                                || (last.kind() == "expression_statement"
                                    && last
                                        .named_child(0)
                                        .is_some_and(|c| c.kind() == "return_expression"))
                        });
                    (self.eval_rust_block_expr(v, &mut arm_env), exits)
                } else if v.kind() == "return_expression" {
                    let _ = self.eval_expr(v, &mut arm_env);
                    (AbstractValue::Unknown, true)
                } else if is_statement_node(v.kind()) {
                    let _ = self.exec_stmt(v, &mut arm_env);
                    (AbstractValue::Unknown, false)
                } else {
                    (self.eval_expr(v, &mut arm_env), false)
                }
            } else {
                (AbstractValue::Unknown, false)
            };
            if arm_exits {
                continue;
            }
            // Match arm bindings are lexically scoped to the arm and must not leak into outer env.
            for name in arm_bound {
                if let Some(prev) = base.vars.get(&name) {
                    arm_env.vars.insert(name, prev.clone());
                } else {
                    arm_env.vars.remove(&name);
                }
            }
            out_val = Some(match out_val {
                Some(prev) => prev.join(&val),
                None => val,
            });
            out_env = Some(match out_env {
                Some(prev) => prev.join(&arm_env),
                None => arm_env,
            });
        }
        if let Some(joined) = out_env {
            *env = base.join(&joined);
        }
        out_val.unwrap_or(AbstractValue::Unknown)
    }
}

/// True when `val` represents a value looked up from a DB/store/repo record (carrying `LOOKED_UP`),
/// not raw attacker-controlled input.
pub(super) fn is_looked_up_record(val: &AbstractValue) -> bool {
    matches!(
        val,
        AbstractValue::Sanitized(m)
            if (*m & (CWE_MASK_ALL_INJECTION | super::super::eval::CWE_MASK_SSRF)
                == super::super::eval::GUESSED)
                && (*m & super::super::js_url::LOOKED_UP != 0)
    )
}

/// True when a Rust expression reads a non-literal configured/canonicalized base directory
/// field or accessor (e.g. `plugin_meta_for(&rec).canon_ui_dir.ok_or(...)?`, `cfg.data_dir`),
/// excluding literal root constructors (`PathBuf::from("/")`) and path concatenation.
fn is_rust_configured_dir_expr(raw: &str) -> bool {
    let t = raw.trim();
    if t.contains("PathBuf::from(")
        || t.contains("Path::new(")
        || t.contains(".join(")
        || t.contains(".push(")
    {
        return false;
    }
    const DIR_FIELDS: &[&str] = &[
        ".canon_ui_dir",
        ".ui_dir",
        ".data_dir",
        ".root_dir",
        ".base_dir",
        ".workspace_dir",
        ".static_dir",
        ".assets_dir",
        ".work_dir",
        ".plugin_dir",
        ".canon_dir",
    ];
    DIR_FIELDS.iter().any(|f| t.contains(f))
}

/// True when a Rust expression selects an authorized root directory from an allowlist of roots
/// (e.g. `allowed_roots.iter().find(|r| cand.starts_with(r))` or `allowed_roots.first()`).
fn is_rust_matched_root_expr(raw: &str) -> bool {
    let t = raw.trim();
    (t.contains(".find(") && t.contains(".starts_with("))
        || (t.contains("roots") && t.contains(".first()"))
}
