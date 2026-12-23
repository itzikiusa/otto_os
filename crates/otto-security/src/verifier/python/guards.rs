//! What a passed check proves about a Python value.

use super::*;

impl<'a> PyEvaluator<'a> {
    pub(super) fn refine_guard(
        &mut self,
        mut cond: Node<'a>,
        mut holds: bool,
        env: &mut Env,
        depth: usize,
    ) {
        if depth >= 16 {
            return;
        }
        if depth == 0 {
            self.refine_string_literal(cond, holds, env);
        }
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
        match cond.kind() {
            "boolean_operator" => {
                let op = cond.child_by_field_name("operator").map(|n| self.text(n));
                if op == Some(if holds { "and" } else { "or" }) {
                    for side in ["left", "right"] {
                        if let Some(n) = cond.child_by_field_name(side) {
                            self.refine_guard(n, holds, env, depth + 1);
                        }
                    }
                } else if depth < 4 {
                    // One of the two sides holds: only what both of them prove is known.
                    let (left, right) = (
                        cond.child_by_field_name("left"),
                        cond.child_by_field_name("right"),
                    );
                    if let (Some(left), Some(right)) = (left, right) {
                        let mut other = env.clone();
                        let mut one = env.clone();
                        self.refine_guard(left, holds, &mut one, depth + 1);
                        self.refine_guard(right, holds, &mut other, depth + 1);
                        for (name, value) in &mut env.vars {
                            if let (Some(a), Some(b)) = (one.vars.get(name), other.vars.get(name)) {
                                if *a != *value && *b != *value {
                                    *value = a.join(b);
                                }
                            }
                        }
                    }
                }
                return;
            }
            "comparison_operator" if cond.named_child_count() == 2 => {
                self.refine_comparison(cond, holds, env);
                return;
            }
            "call" if holds => self.refine_call_guard(cond, env),
            "call" => self.refine_failed_call(cond, env),
            "attribute" if !holds => env.note_empty_url_part(self.text(cond)),
            // `ok = url_has_allowed_host_and_scheme(x, …)`, then `if ok:`.
            "identifier" if holds => {
                let kind = env.obj_concrete.get(self.text(cond));
                let url = kind.and_then(|k| k.strip_prefix(checks::KIND_URL_OK));
                if let Some(url) = url.map(str::to_owned) {
                    env.mark_validated_url(&url);
                }
            }
            _ => {}
        }
        // `if normalized_var.startswith(base):` -> ONLY when `normalized_var` came directly from
        // `realpath`/`normpath`/`.resolve()` AND `base` is a non-trivial base directory (never `"/"`).
        if holds && cond.kind() == "call" {
            let prefix_ok = cond
                .child_by_field_name("arguments")
                .and_then(|al| al.named_child(0))
                .is_some_and(|arg| {
                    let arg_val = self.eval_expr(arg, env);
                    let method = cond
                        .child_by_field_name("function")
                        .map_or("", |f| self.text(f));
                    // `str()` of a `Path` never ends with a separator, and `is_relative_to`
                    // compares whole path components.
                    let path_base = method.ends_with(".is_relative_to")
                        || (method.starts_with("str(") && self.text(arg).starts_with("str("));
                    (path_base
                        && !arg_val.is_any_tainted()
                        && arg_val.as_const_str().as_deref() != Some("/"))
                        || is_nontrivial_base_prefix(&arg_val, self.text(arg))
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
                    if matches!(m, "startswith" | "is_relative_to") {
                        if let Some(o) = f.child_by_field_name("object") {
                            // `str(p).startswith(str(base))` checks the resolved `Path` in `p`.
                            let otxt = self.text(o);
                            let otxt = otxt
                                .strip_prefix("str(")
                                .and_then(|t| t.strip_suffix(')'))
                                .or_else(|| otxt.strip_suffix(".as_posix()"))
                                .unwrap_or(otxt);
                            if env.normalized_vars.contains(otxt) {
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

    /// Splits a condition into the parts that all hold, each with whether it is true.
    pub(super) fn holding_parts(
        &self,
        cond: Node<'a>,
        holds: bool,
        out: &mut Vec<(Node<'a>, bool)>,
        depth: u8,
    ) {
        if depth > 16 {
            return;
        }
        match cond.kind() {
            "parenthesized_expression" => {
                if let Some(inner) = cond.named_child(0) {
                    self.holding_parts(inner, holds, out, depth + 1);
                }
            }
            "not_operator" => {
                if let Some(inner) = cond.child_by_field_name("argument") {
                    self.holding_parts(inner, !holds, out, depth + 1);
                }
            }
            "boolean_operator" => {
                let op = cond.child_by_field_name("operator").map(|n| self.text(n));
                if op == Some(if holds { "and" } else { "or" }) {
                    for side in ["left", "right"] {
                        if let Some(n) = cond.child_by_field_name(side) {
                            self.holding_parts(n, holds, out, depth + 1);
                        }
                    }
                }
            }
            _ => out.push((cond, holds)),
        }
    }

    /// Text that starts and ends with a quote and has no such quote in between is one string
    /// literal: `eval` returns its text or fails, and runs nothing.
    pub(super) fn refine_string_literal(&mut self, cond: Node<'a>, holds: bool, env: &mut Env) {
        let mut parts = Vec::new();
        self.holding_parts(cond, holds, &mut parts, 0);
        if parts.len() < 3 {
            return;
        }
        let quote_of = |node: Option<Node<'a>>| {
            let text = super::super::frameworks::literal_text(self.text(node?))?;
            let quote = text.trim_start_matches('\\').to_owned();
            matches!(quote.as_str(), "'" | "\"").then_some(quote)
        };
        let ends = |method: &str| -> Vec<(&'a str, String)> {
            parts
                .iter()
                .filter(|(n, holds)| *holds && n.kind() == "call")
                .filter_map(|(n, _)| {
                    let func = n.child_by_field_name("function")?;
                    let value = self.text(func).strip_suffix(method)?;
                    let args = n.child_by_field_name("arguments")?;
                    let quote = quote_of(
                        args.named_child(0)
                            .filter(|_| args.named_child_count() == 1),
                    )?;
                    Some((value, quote))
                })
                .collect()
        };
        let (starts, stops) = (ends(".startswith"), ends(".endswith"));
        for (name, quote) in starts {
            let inner = format!("{name}[1:-1]");
            let free = parts.iter().any(|(n, holds)| {
                let (Some(l), Some(r)) = (n.named_child(0), n.named_child(1)) else {
                    return false;
                };
                let op = self.source[l.end_byte()..r.start_byte()].trim();
                n.kind() == "comparison_operator"
                    && n.named_child_count() == 2
                    && op == if *holds { "not in" } else { "in" }
                    && self.text(r).replace(' ', "") == inner
                    && quote_of(Some(l)).as_ref() == Some(&quote)
            });
            if free && stops.contains(&(name, quote)) {
                env.mark_checked(name, CWE_MASK_CODE);
            }
        }
    }

    /// `(body, status, headers)`: only the body can hold markup.
    pub(super) fn response_body(
        &mut self,
        expr: Node<'a>,
        all: AbstractValue,
        env: &Env,
    ) -> AbstractValue {
        match expr.named_child(0) {
            Some(body) if matches!(expr.kind(), "tuple" | "expression_list") => {
                self.eval_expr(body, &mut env.clone())
            }
            _ => all,
        }
    }

    /// The arm a constant string subject selects: `Some(None)` when no arm matches, `None` when
    /// an arm reached first has a guard or a pattern that is not a plain string.
    pub(super) fn constant_match_arm(
        &self,
        subject: &AbstractValue,
        arms: &[(Node<'a>, Node<'a>)],
    ) -> Option<Option<usize>> {
        let AbstractValue::ConstStr(subject) = subject else {
            return None;
        };
        for (i, (arm, block)) in arms.iter().enumerate() {
            let head = self.source[arm.start_byte()..block.start_byte()].trim();
            let patterns = head.strip_prefix("case ")?.trim().strip_suffix(':')?;
            if patterns.trim() == "_" {
                return Some(Some(i));
            }
            for pattern in patterns.split('|') {
                if super::super::frameworks::literal_text(pattern)? == *subject {
                    return Some(Some(i));
                }
            }
        }
        Some(None)
    }

    /// After `if "'" in x: return`, `x` cannot leave the quoted string it sits in. Holds only
    /// when every f-string of the function that uses `x` puts it between those quotes.
    pub(super) fn mark_quote_free(&self, cond: Node<'a>, name: &str, env: &mut Env) {
        let mut func = cond;
        while func.kind() != "function_definition" {
            let Some(parent) = func.parent() else { return };
            func = parent;
        }
        let text = self.text(func);
        let used = text.matches(&format!("{{{name}}}")).count();
        let quoted = text.matches(&format!("'{{{name}}}'")).count()
            + text.matches(&format!("'{{{name}}}\\'")).count();
        if used > 0 && used == quoted && !text.contains(&format!("+ {name}")) {
            env.mark_checked(name, super::super::eval::CWE_MASK_XPATHI);
        }
    }

    /// `x == "a"`, `urlparse(x).netloc in ("a.com", "b.com")`, `x not in ALLOWED`.
    pub(super) fn refine_comparison(&mut self, cond: Node<'a>, holds: bool, env: &mut Env) {
        let (Some(l), Some(r)) = (cond.named_child(0), cond.named_child(1)) else {
            return;
        };
        let op = self.source[l.end_byte()..r.start_byte()].trim();
        let same = match op {
            "==" | "in" => holds,
            "!=" | "not in" => !holds,
            _ => return,
        };
        if !same {
            if op.ends_with("in") && r.kind() == "identifier" {
                match self.eval_expr(l, env).as_const_str().as_deref() {
                    Some(".." | "../") => env.mark_no_parent_steps(self.text(r)),
                    Some("/") => env.mark_no_separators(self.text(r)),
                    Some("'" | "\\'") => self.mark_quote_free(cond, self.text(r), env),
                    _ => {}
                }
            }
            return;
        }
        self.refine_parent_folder((l, r), op, env);
        // `x.lower() in ("asc", "desc")`: `x` is one of them but for its case.
        let any_case = responses::without_case_call(self.text(l));
        if op.ends_with("in") {
            if let Some(url) = self.text(l).trim().strip_suffix(".netloc") {
                let known = |v: &AbstractValue| matches!(v, AbstractValue::ConstStr(_));
                let hosts: Vec<Node<'a>> = r.named_children(&mut r.walk()).collect();
                let fixed = match r.kind() {
                    "list" | "tuple" | "set" => {
                        hosts.iter().all(|&h| known(&self.eval_expr(h, env)))
                    }
                    "dictionary" => hosts.iter().all(|h| {
                        h.child_by_field_name("key")
                            .is_some_and(|key| known(&self.eval_expr(key, env)))
                    }),
                    _ => {
                        matches!(env.lists.get(self.text(r)), Some(ListState::Known(items)) if items.iter().all(known))
                    }
                };
                if fixed {
                    env.note_url_fact(url, super::super::url_safety::url_facts::HOST_CHECKED);
                }
            }
            let nonempty =
                |v: &AbstractValue| matches!(v, AbstractValue::ConstStr(s) if !s.is_empty());
            // `netloc in ["", "a.com"]` also accepts URLs without a host, such as `///evil.com`.
            let hosts_ok = match r.kind() {
                "list" | "tuple" | "set" => {
                    let items: Vec<Node<'a>> = r.named_children(&mut r.walk()).collect();
                    items
                        .iter()
                        .all(|&item| nonempty(&self.eval_expr(item, env)))
                }
                "dictionary" => {
                    let pairs: Vec<Node<'a>> = r.named_children(&mut r.walk()).collect();
                    pairs.iter().all(|pair| {
                        pair.child_by_field_name("key")
                            .is_some_and(|key| nonempty(&self.eval_expr(key, env)))
                    })
                }
                "identifier" => match (env.lists.get(self.text(r)), env.vars.get(self.text(r))) {
                    (Some(ListState::Known(items)), _) => items.iter().all(nonempty),
                    (_, Some(AbstractValue::ConstStr(_))) => return,
                    _ => super::super::url_safety::is_allowlist_name(self.text(r)),
                },
                _ => super::super::url_safety::is_allowlist_name(self.text(r)),
            };
            if hosts_ok {
                env.mark_allowlisted(self.text(l));
            }
            if (!hosts_ok || any_case.is_some())
                && self.is_collection(r, env)
                && !self.eval_expr(r, env).is_any_tainted()
            {
                env.mark_listed_value(any_case.unwrap_or(self.text(l)));
            }
        } else if matches!(self.eval_expr(r, env), AbstractValue::ConstStr(s) if s.is_empty()) {
            env.note_empty_url_part(self.text(l));
        } else if matches!(self.eval_expr(r, env), AbstractValue::ConstStr(s) if !s.is_empty()) {
            env.mark_allowlisted(self.text(l));
            if let Some(name) = any_case {
                env.mark_listed_value(name);
            }
        } else if matches!(self.eval_expr(l, env), AbstractValue::ConstStr(s) if !s.is_empty()) {
            env.mark_allowlisted(self.text(r));
        }
    }

    /// `x.startswith("///")` is false here.
    pub(super) fn refine_failed_call(&mut self, call: Node<'a>, env: &mut Env) {
        let func = call
            .child_by_field_name("function")
            .map_or("", |n| self.text(n));
        // `x.startswith("///", 1)` skips the start of the text.
        let arg = call
            .child_by_field_name("arguments")
            .filter(|al| al.named_child_count() == 1)
            .and_then(|al| al.named_child(0));
        if let (Some((value, "startswith")), Some(arg)) = (func.rsplit_once('.'), arg) {
            let prefixes = match arg.kind() {
                "tuple" => arg.named_children(&mut arg.walk()).collect(),
                _ => vec![arg],
            };
            if prefixes.into_iter().any(|p| {
                matches!(self.eval_expr(p, env), AbstractValue::ConstStr(s) if matches!(s.as_str(), "/" | "//" | "///"))
            }) {
                env.note_url_fact(value, super::super::url_safety::url_facts::NO_EXTRA_SLASH);
            }
        }
    }

    /// `x.isalnum()`, `re.fullmatch("[a-z]+", x)`, `is_safe_url(x)`.
    pub(super) fn refine_call_guard(&mut self, call: Node<'a>, env: &mut Env) {
        let func = call
            .child_by_field_name("function")
            .map(|n| self.text(n))
            .unwrap_or("");
        if let Some((value, "isalnum" | "isalpha" | "isdigit" | "isdecimal" | "isnumeric")) =
            func.rsplit_once('.')
        {
            env.mark_alphanumeric(value);
            return;
        }
        if let Some((value, "isprintable")) = func.rsplit_once('.') {
            env.note_url_fact(value, super::super::url_safety::url_facts::PRINTABLE);
            return;
        }
        let args: Vec<Node<'a>> = call
            .child_by_field_name("arguments")
            .map(|al| al.named_children(&mut al.walk()).collect())
            .unwrap_or_default();
        let Some(&first) = args.first() else {
            return;
        };
        if let Some((value, "startswith")) = func.rsplit_once('.') {
            let prefix = self.eval_expr(first, env);
            env.mark_url_prefix(value, &prefix);
        } else if matches!(func, "re.fullmatch" | "re.match") {
            if let (AbstractValue::ConstStr(p), Some(&value)) =
                (self.eval_expr(first, env), args.get(1))
            {
                let anchored = if func == "re.match" && !p.starts_with('^') {
                    format!("^{p}")
                } else {
                    p
                };
                env.mark_pattern_match(self.text(value), &anchored, func == "re.fullmatch");
            }
        } else if let Some((name, method @ ("match" | "fullmatch"))) = func.rsplit_once('.') {
            if let Some(p) = super::super::url_safety::compiled_patterns(self.source).get(name) {
                let anchored = format!("^{}", p.trim_start_matches('^'));
                env.mark_pattern_match(self.text(first), &anchored, method == "fullmatch");
            }
        } else if super::super::url_safety::is_inside_check(func) {
            for arg in args {
                env.mark_local_path(self.text(arg));
            }
        } else if let Some(url) = self.checked_url(call) {
            self.mark_checked_url(url, env);
        } else if super::super::url_safety::is_validator_name(func) {
            env.mark_validated_url(self.text(first));
        }
    }

    /// The URL a call such as `url_has_allowed_host_and_scheme(url=x, allowed_hosts=…)` checks.
    pub(super) fn checked_url(&self, call: Node<'a>) -> Option<Node<'a>> {
        let func = call
            .child_by_field_name("function")
            .filter(|_| call.kind() == "call")?;
        if !is_url_check(self.text(func)) {
            return None;
        }
        self.argument(call, 0, &["url", "target", "target_url", "next_url"])
    }

    fn mark_checked_url(&self, url: Node<'a>, env: &mut Env) {
        let checked = super::super::url_safety::URL_CHECKED;
        match self.request_read(url) {
            Some(key) => *env.field_checks.entry(key).or_insert(0) |= checked,
            None => env.mark_validated_url(self.text(url)),
        }
    }

    /// One name for `request.GET.get("next")` and `request.GET["next"]`, so that a check of one
    /// counts for the other.
    fn request_read(&self, node: Node<'a>) -> Option<String> {
        let (from, key) = match node.kind() {
            "subscript" => (
                node.child_by_field_name("value")?,
                node.child_by_field_name("subscript")?,
            ),
            "call" => {
                let func = node.child_by_field_name("function")?;
                let method = func.child_by_field_name("attribute")?;
                let other = self.argument(node, 1, &["default"]);
                if self.text(method) != "get"
                    || other.is_some_and(|d| self.text(d).contains("request"))
                {
                    return None;
                }
                (
                    func.child_by_field_name("object")?,
                    self.argument(node, 0, &["key"])?,
                )
            }
            _ => return None,
        };
        let from = self.text(from);
        let key = super::super::frameworks::literal_text(self.text(key))?;
        from.strip_prefix("self.")
            .unwrap_or(from)
            .starts_with("request.")
            .then(|| format!("{from}[{key}]"))
    }

    /// What is known about input read from a request: the checks it passed, and that the address of
    /// this page stays on this host.
    pub(super) fn known_about_read(
        &self,
        node: Node<'a>,
        value: AbstractValue,
        env: &Env,
    ) -> AbstractValue {
        // Only the digits of a hash value are left, also when nobody read the hash function.
        if node.kind() == "call"
            && value.is_any_tainted()
            && self.text(node).ends_with(".hexdigest()")
        {
            return value.with_sanitized(super::super::url_safety::FULLY_CHECKED);
        }
        if !matches!(node.kind(), "call" | "subscript" | "attribute") || !value.is_unprotected() {
            return value;
        }
        if self.is_own_address(self.text(node)) {
            return value.with_sanitized(super::super::url_safety::FIXED_ORIGIN);
        }
        if env.field_checks.is_empty() {
            return value;
        }
        match self
            .request_read(node)
            .and_then(|key| env.field_checks.get(&key))
        {
            Some(mask) => value.with_sanitized(*mask),
            None => value,
        }
    }

    /// Django only calls a view for a path that one of its routes matches, and `get_full_path`
    /// never starts with two slashes.
    fn is_own_address(&self, text: &str) -> bool {
        matches!(
            text.strip_prefix("self.").unwrap_or(text),
            "request.path"
                | "request.path_info"
                | "request.get_full_path()"
                | "request.get_full_path_info()"
        ) && self.imports.iter().any(|i| i.contains("django"))
    }
}

/// `url_has_allowed_host_and_scheme`, `safe_for_redirect`, `is_allowed_next_url`: a yes/no check of
/// a web address. `get_safe_url` and `sanitize_url` return another address instead.
fn is_url_check(func: &str) -> bool {
    let name = func.rsplit('.').next().unwrap_or(func).to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    let makes = [
        "get", "make", "build", "to_", "create", "sanitize", "clean", "ensure", "set", "add_",
    ];
    has(&[
        "valid",
        "safe",
        "allow",
        "trusted",
        "same_origin",
        "same_host",
    ]) && has(&["url", "redirect", "host", "next", "link", "origin"])
        && !has(&[
            "invalid",
            "unsafe",
            "untrusted",
            "disallow",
            "not_",
            "urlsafe",
            "encode",
            "decode",
            "quote",
        ])
        && !makes
            .iter()
            .any(|w| name.trim_start_matches('_').starts_with(w))
}

#[cfg(test)]
mod tests {
    use super::super::tests::hits;
    use super::is_url_check;

    #[test]
    fn an_address_that_passed_the_check_of_django_is_no_open_redirect() {
        let page = |body: &str| {
            let src = format!("from django.shortcuts import redirect\nfrom django.utils.http import url_has_allowed_host_and_scheme\ndef a(request):\n    n = request.GET.get('next')\n{body}");
            hits(&src, "CWE-601")
        };
        assert!(page("    if url_has_allowed_host_and_scheme(url=n, allowed_hosts=None):\n        return redirect(n)\n").is_empty());
        assert!(page(
            "    if n and url_has_allowed_host_and_scheme(n, None):\n        return redirect(n)\n"
        )
        .is_empty());
        assert!(page("    ok = url_has_allowed_host_and_scheme(n, allowed_hosts=None)\n    if not ok:\n        return None\n    return redirect(n)\n").is_empty());
        assert!(page("    if 'next' in request.GET and url_has_allowed_host_and_scheme(request.GET.get('next'), None):\n        return redirect(request.GET['next'])\n").is_empty());
        assert!(page(
            "    return redirect(n if url_has_allowed_host_and_scheme(n, None) else '/')\n"
        )
        .is_empty());
        assert_eq!(page("    if not url_has_allowed_host_and_scheme(n, None):\n        return redirect(n)\n"), [6]);
        assert_eq!(page("    if url_has_allowed_host_and_scheme(request.GET['next'], None):\n        return redirect(request.GET['back'])\n"), [6]);
        assert_eq!(
            page("    return redirect('/' if url_has_allowed_host_and_scheme(n, None) else n)\n"),
            [5]
        );
        assert_eq!(page("    if n:\n        return redirect(n)\n"), [6]);
    }

    #[test]
    fn the_address_of_the_page_itself_stays_on_this_host() {
        let src = "from django.shortcuts import redirect\ndef a(request):\n    return redirect(request.get_full_path())\ndef b(request):\n    return redirect(request.path + '?saved=1')\ndef c(request):\n    back = request.path_info\n    return redirect(back)\ndef d(request):\n    return redirect(request.GET['p'] + request.path)\n";
        assert_eq!(hits(src, "CWE-601"), [10]);
    }

    #[test]
    fn names_of_address_checks() {
        for name in [
            "url_has_allowed_host_and_scheme",
            "http.safe_for_redirect",
            "is_safe_url",
            "_is_allowed_next_url",
            "_allow_redirect",
        ] {
            assert!(is_url_check(name), "{name}");
        }
        for name in [
            "get_safe_url",
            "sanitize_url",
            "urlsafe_b64decode",
            "is_unsafe_url",
            "disallow_redirect",
            "validate_form",
        ] {
            assert!(!is_url_check(name), "{name}");
        }
    }

    #[test]
    fn escaped_text_stays_escaped_when_a_loop_hands_it_on() {
        let src = "from flask import request\nimport re\ndef a(cur):\n    p = re.escape(request.args['p'])\n    for row in cur:\n        note(p)\n        re.search(p, row)\ndef b(cur):\n    p = request.args['p']\n    for row in cur:\n        note(p)\n        re.search(p, row)\n";
        assert_eq!(hits(src, "CWE-1333"), [12]);
    }
}
