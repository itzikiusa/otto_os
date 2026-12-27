//! What a passed check proves about a value.

use super::*;

impl<'a> PolyEvaluator<'a> {
    pub(in crate::verifier) fn apply_guard_refinements(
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
                "condition_clause"
                    if cur.named_child_count() == 1
                        && cur
                            .named_child(0)
                            .is_some_and(|n| n.kind() != "declaration") =>
                {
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
                // `if ((m = re.exec(x)))`
                "assignment_expression" => match cur.child_by_field_name("right") {
                    Some(right) => cur = right,
                    None => return,
                },
                _ => break,
            }
        }
        if let Some((value, pattern)) = env.pattern_results.get(self.text(cur)).cloned() {
            if holds {
                env.mark_pattern_match(&value, &pattern, false);
            } else {
                env.mark_pattern_absent(&value, &pattern);
            }
            return;
        }
        if cur.kind() == "identifier"
            && !holds
            && matches!(
                self.lang,
                PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
            )
            && env.get_var(self.text(cur)).is_any_tainted()
        {
            // Empty or missing: there is no input left in it.
            env.vars
                .insert(self.text(cur).to_owned(), AbstractValue::Clean);
            return;
        }
        if self.is_c() && self.apply_c_guard(cur, holds, env) {
            return;
        }
        if self.lang == PolyLang::CSharp {
            if let Some(text) = self.cs_parsed_text(cur, holds) {
                env.vars.insert(text.to_owned(), AbstractValue::Clean);
                return;
            }
            if let Some(text) = self.cs_checked_path(cur, holds) {
                env.mark_passed_check(text, CWE_MASK_PATH);
                return;
            }
            if self.note_cs_known_return_url(cur, holds, env) {
                return;
            }
        }
        if cur.kind() == "binary_expression" {
            self.note_go_no_error(cur, holds, env);
            let op = cur
                .child_by_field_name("operator")
                .map(|n| self.text(n))
                .unwrap_or("");
            // `x == "home"` (or past `if x != "home" { return }`): `x` is that literal here. Not
            // for C/C++, where `==` on strings compares pointers.
            if (holds && matches!(op, "==" | "===")) || (!holds && matches!(op, "!=" | "!==")) {
                if let (Some(l), Some(r), false) = (
                    cur.child_by_field_name("left"),
                    cur.child_by_field_name("right"),
                    matches!(self.lang, PolyLang::C | PolyLang::Cpp),
                ) {
                    self.note_js_same_origin(l, r, env);
                    for (var, literal) in [(l, r), (r, l)] {
                        let named = literal.kind() == "identifier"
                            && matches!(env.vars.get(self.text(literal)), Some(AbstractValue::ConstStr(s)) if !s.is_empty());
                        if var.kind() == "identifier"
                            && (named || literal.kind().contains("string"))
                        {
                            let value = self.eval_expr(literal, env);
                            if matches!(value, AbstractValue::ConstStr(_)) {
                                env.vars.insert(self.text(var).to_owned(), value);
                            }
                        } else if named
                            || (literal.kind().contains("string")
                                && self.text(literal).trim().len() > 2)
                        {
                            env.mark_allowlisted(self.text(var));
                        }
                    }
                }
            }
            // `IsValidReturnUrl(x) || Url.IsLocalUrl(x)`: `x` passed one of them.
            // `!string.IsNullOrEmpty(x) && x.Contains("/")` failed: `x` is empty or has none.
            let either = (holds && op == "||") || (!holds && op == "&&");
            let names_text = || {
                let test = self.text(cur);
                test.contains("Url") || test.contains(".IsNullOr")
            };
            // Go: `path == "/a" || path == "/b"`
            let lists_texts = || {
                let sign = if holds { "== \"" } else { "!= \"" };
                self.text(cur).contains(sign)
            };
            let in_scope = match self.lang {
                PolyLang::CSharp => either && names_text(),
                PolyLang::Go => either && lists_texts(),
                _ => false,
            };
            if in_scope {
                let mut passed = Vec::new();
                for side in ["left", "right"] {
                    let mut own = env.clone();
                    if let Some(test) = cur.child_by_field_name(side) {
                        self.apply_guard_refinements(test, holds, &mut own, guard_depth + 1);
                    }
                    passed.push(own);
                }
                *env = passed[0].join(&passed[1]);
                return;
            }
            if (holds && op == "&&") || (!holds && op == "||") {
                if let Some(l) = cur.child_by_field_name("left") {
                    self.apply_guard_refinements(l, holds, env, guard_depth + 1);
                }
                if let Some(r) = cur.child_by_field_name("right") {
                    self.apply_guard_refinements(r, holds, env, guard_depth + 1);
                }
                // A prefix check counts only next to a `..` check, which may come after it.
                if guard_depth == 0 {
                    if let Some(l) = cur.child_by_field_name("left") {
                        self.apply_guard_refinements(l, holds, env, 1);
                    }
                }
                // Same-origin relative redirect guard:
                // - JS/TS: `url.startsWith('/') && !url.startsWith('//')`
                // - Rust:  `p.next.starts_with('/') && !p.next.starts_with("//")`
                // - C#:    `url.StartsWith("/") && !url.StartsWith("//")`
                // - C++:   `url.starts_with('/') && !url.starts_with("//")`
                // Also handles early-return negation: `if (!x.starts_with('/') || x.starts_with("//")) return`.
                let escapes = self.fn_text.contains(r"\\") || self.fn_text.contains("new URL(");
                let allow_rel_redirect = match self.lang {
                    PolyLang::JavaScript
                    | PolyLang::TypeScript
                    | PolyLang::Tsx
                    | PolyLang::Svelte => escapes || !self.is_browser_code(),
                    PolyLang::Rust | PolyLang::CSharp | PolyLang::Cpp => true,
                    _ => false,
                };
                if allow_rel_redirect {
                    let ctxt = self.text(cur).replace(' ', "");
                    let sep = [".startsWith(", ".StartsWith(", ".starts_with("]
                        .into_iter()
                        .find(|s| ctxt.contains(s));
                    if let Some(sep) = sep {
                        let checks_single_slash = ctxt.contains(&format!("{sep}'/')"))
                            || ctxt.contains(&format!("{sep}\"/\")"));
                        let checks_double_slash = ctxt.contains(&format!("{sep}'//')"))
                            || ctxt.contains(&format!("{sep}\"//\")"));
                        let negated_double = (holds && op == "&&")
                            && (ctxt.contains("&&!") || ctxt.contains("!.starts"));
                        let early_return_or = (!holds && op == "||")
                            && (ctxt.starts_with('!') || ctxt.starts_with("(!"));
                        if checks_single_slash
                            && checks_double_slash
                            && (negated_double || early_return_or)
                        {
                            if let Some(target) = ctxt
                                .split(sep)
                                .next()
                                .map(|s| s.trim_start_matches(['(', '!']))
                                .filter(|s| !s.is_empty() && s.split('.').all(is_plain_ident))
                            {
                                if is_plain_ident(target) {
                                    let v = env.get_var(target);
                                    env.vars.insert(
                                        target.to_owned(),
                                        v.with_sanitized(CWE_MASK_REDIRECT),
                                    );
                                } else {
                                    env.mark_passed_check(target, CWE_MASK_REDIRECT);
                                }
                            }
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
        if !matches!(cur.kind(), "call_expression" | "invocation_expression") {
            return;
        }
        if !holds {
            self.apply_failed_call_guard(cur, env);
            return;
        }
        let txt = self.text(cur).trim();
        self.apply_call_guard(cur, env);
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
                self.mark_js_listed_value(cur, arg_txt, env);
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
                let rust_safe_base = self.lang == PolyLang::Rust
                    && is_starts_with
                    && (!arg_val.is_any_tainted() || stmts::is_looked_up_record(&arg_val))
                    && {
                        let base_ident = raw.trim_start_matches('&').trim();
                        is_plain_ident(base_ident) && self.safe_path_bases.contains(base_ident)
                    };
                let cs_safe_base = self.lang == PolyLang::CSharp
                    && !arg_val.is_any_tainted()
                    && (self.safe_path_bases.contains(raw)
                        || cs_flow::ends_with_separator(raw)
                        || cs_flow::separator_added(self.fn_text, raw));
                is_nontrivial_base_prefix(&arg_val, raw)
                    || rust_safe_base
                    || (self.lang == PolyLang::Rust
                        && super::super::rust_flow::is_fixed_folder(&arg_val))
                    || cs_safe_base
            });
        if !prefix_ok {
            return;
        }
        if let Some(target_expr) = extract_prefix_guard_target(txt) {
            if let Some((var, target_is_normalized)) = resolve_normalized_target(target_expr, env) {
                if target_is_normalized || env.has_no_parent_step(&var) {
                    let cur = env.get_var(&var);
                    if self.lang == PolyLang::CSharp {
                        for folder in cs_flow::folders_of(self.fn_text, &var) {
                            env.mark_checked(&folder, CWE_MASK_PATH);
                        }
                    }
                    env.vars.insert(var, cur.with_sanitized(CWE_MASK_PATH));
                }
            }
        }
    }
    /// The branch where a call guard failed: `if strings.Contains(x, "..") { return }`,
    /// `if (/[^\w-]/.test(x)) return`.
    pub(super) fn apply_failed_call_guard(&mut self, call: Node<'a>, env: &mut Env) {
        let func = call
            .child_by_field_name("function")
            .map_or("", |n| self.text(n).trim());
        // Rust `if otto_core::paths::safe_component(&id).is_none() { return ...; }`
        if self.lang == PolyLang::Rust && func.ends_with(".is_none") {
            if let Some(inner_call) = call
                .child_by_field_name("function")
                .and_then(|f| f.child_by_field_name("value"))
                .filter(|v| v.kind() == "call_expression")
            {
                let inner_fn = inner_call
                    .child_by_field_name("function")
                    .map_or("", |n| self.text(n).trim());
                if inner_fn.contains("::") && inner_fn.ends_with("::safe_component") {
                    if let Some(arg) = inner_call
                        .child_by_field_name("arguments")
                        .and_then(|al| al.named_child(0))
                    {
                        let raw = self
                            .text(arg)
                            .trim()
                            .trim_start_matches("&mut ")
                            .trim_start_matches('&')
                            .trim();
                        env.mark_passed_check(raw, CWE_MASK_PATH);
                    }
                }
            }
        }
        let args: Vec<Node<'a>> = call
            .child_by_field_name("arguments")
            .map(|al| al.named_children(&mut al.walk()).collect())
            .unwrap_or_default();
        let Some(&first) = args.first() else { return };
        // Rust `if x.chars().all(|c| c == '.') { return ...; }` failing proves `x` is not `.` or `..`.
        // Combined with `ONE_SEGMENT` (no path separators), `x` cannot traverse directories.
        if self.lang == PolyLang::Rust {
            if let Some(recv) = func.strip_suffix(".chars().all") {
                let target = recv.trim();
                let arg_txt = self.text(first);
                if is_plain_ident(target)
                    && arg_txt.contains("== '.'")
                    && matches!(
                        env.get_var(target),
                        AbstractValue::Sanitized(m) if m & super::super::url_safety::ONE_SEGMENT != 0
                    )
                {
                    env.mark_checked(target, CWE_MASK_PATH);
                }
            }
        }
        if self.lang == PolyLang::CSharp {
            self.note_cs_no_dot_start(func, first, env);
        }
        self.note_go_check(func, &args, false, env);
        self.note_go_relative(func, &args, env);
        let parent_step =
            |v: AbstractValue| matches!(v.as_const_str().as_deref(), Some(".." | "../"));
        let slash = |v: AbstractValue| v.as_const_str().as_deref() == Some("/");
        if func.ends_with(".isAbsolute") || func == "filepath.IsAbs" {
            env.note_path_fact(
                self.text(first),
                super::super::url_safety::url_facts::RELATIVE,
            );
        } else if let ("strings.HasPrefix", Some(&prefix)) = (func, args.get(1)) {
            if parent_step(self.eval_expr(prefix, env)) {
                env.note_path_fact(
                    self.text(first),
                    super::super::url_safety::url_facts::NO_PARENT_START,
                );
            }
        } else if let Some((value, "startsWith" | "StartsWith")) = func.rsplit_once('.') {
            if parent_step(self.eval_expr(first, env)) {
                env.note_path_fact(value, super::super::url_safety::url_facts::NO_PARENT_START);
            }
        } else if func == "strings.Contains" {
            if let Some(&needle) = args.get(1) {
                if parent_step(self.eval_expr(needle, env)) {
                    env.mark_no_parent_steps(self.text(first));
                } else if slash(self.eval_expr(needle, env)) {
                    env.mark_no_separators(self.text(first));
                }
            }
        } else if let Some((value, "includes" | "Contains" | "contains")) = func.rsplit_once('.') {
            let arg = if first.kind() == "argument" {
                first.named_child(0).unwrap_or(first)
            } else {
                first
            };
            // `x.Replace(@"\", "/").Contains("/")` asks about `x`.
            let value = match self.lang {
                PolyLang::CSharp => cs_address::before_slashes(value),
                _ => value,
            };
            if parent_step(self.eval_expr(arg, env)) {
                env.mark_no_parent_steps(value);
            } else if slash(self.eval_expr(arg, env)) {
                env.mark_no_separators(value);
            }
        } else if let Some((pattern, "MatchString" | "test" | "exec")) = func.rsplit_once('.') {
            let known = super::super::url_safety::regex_literal(pattern)
                .or_else(|| self.file_ctx.patterns.get(pattern).map(String::as_str));
            if let Some(p) = known {
                env.mark_pattern_absent(self.text(first), p);
            }
        } else if let Some((value, "match")) = func.rsplit_once('.') {
            if let Some(p) = super::super::url_safety::regex_literal(self.text(first)) {
                env.mark_pattern_absent(value, p);
            }
        }
    }

    /// Calls that never return, so code after `if bad { log.Fatal() }` runs only when it was good.
    pub(super) fn ends_program(&self, call: Node<'a>) -> bool {
        let func = call
            .child_by_field_name("function")
            .map_or("", |n| self.text(n));
        match self.lang {
            PolyLang::Go => matches!(
                func,
                "panic"
                    | "os.Exit"
                    | "log.Fatal"
                    | "log.Fatalf"
                    | "log.Fatalln"
                    | "log.Panic"
                    | "log.Panicf"
            ),
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx => func == "process.exit",
            _ => false,
        }
    }

    /// Conditions that are one call: `isValidRedirect(x)`, `regexp.MatchString("^[a-z]+$", x)`,
    /// `AllowedHosts.Contains(uri.Host)`.
    pub(super) fn apply_call_guard(&mut self, call: Node<'a>, env: &mut Env) {
        let func = call
            .child_by_field_name("function")
            .map(|n| self.text(n).trim())
            .unwrap_or("");
        let args: Vec<Node<'a>> = call
            .child_by_field_name("arguments")
            .map(|al| al.named_children(&mut al.walk()).collect())
            .unwrap_or_default();
        if self.lang == PolyLang::CSharp {
            let first = args.first().map(|n| self.text(*n));
            self.note_cs_checked_url(func, first, env);
            Self::note_cs_empty(func, first, env);
        }
        let Some(&first) = args.first() else {
            // 0-arg Rust method guards: `x.strip_prefix(base).is_ok()`, `builtin_catalog_manifest(x).is_some()`.
            if self.lang == PolyLang::Rust {
                self.apply_rust_zero_arg_call_guard(call, func, env);
            }
            return;
        };
        if func == "regexp.MatchString" {
            if let (AbstractValue::ConstStr(p), Some(&value)) =
                (self.eval_expr(first, env), args.get(1))
            {
                env.mark_pattern_match(self.text(value), &p, false);
            }
        } else if func == "strings.HasPrefix" {
            if let Some(&prefix) = args.get(1) {
                let prefix = self.eval_expr(prefix, env);
                env.mark_url_prefix(self.text(first), &prefix);
            }
        } else if let Some((value, "startsWith" | "StartsWith" | "starts_with")) =
            func.rsplit_once('.')
        {
            let arg = if first.kind() == "argument" {
                first.named_child(0).unwrap_or(first)
            } else {
                first
            };
            let prefix = self.eval_expr(arg, env);
            env.mark_url_prefix(value, &prefix);
            self.note_js_leading_slash(value, &prefix, env);
        } else if func == "filepath.IsLocal" {
            env.mark_local_path(self.text(first));
        } else if let Some((pattern, "MatchString" | "test" | "exec")) = func.rsplit_once('.') {
            let known = super::super::url_safety::regex_literal(pattern)
                .or_else(|| self.file_ctx.patterns.get(pattern).map(String::as_str));
            if let Some(p) = known {
                env.mark_pattern_match(self.text(first), p, false);
            } else {
                self.trust_js_pattern(pattern, self.text(first), env);
            }
        } else if let Some((value, "match")) = func.rsplit_once('.') {
            let raw = self.text(first);
            let constant = self.eval_expr(first, env);
            let known = super::super::url_safety::regex_literal(raw)
                .or_else(|| self.file_ctx.patterns.get(raw).map(String::as_str))
                .or(match &constant {
                    AbstractValue::ConstStr(p) => Some(p.as_str()),
                    _ => None,
                });
            if let Some(p) = known {
                env.mark_pattern_match(value, p, false);
            }
        } else if func
            .strip_suffix(".Contains")
            .or_else(|| func.strip_suffix(".contains"))
            .is_some_and(super::super::url_safety::is_allowlist_name)
        {
            env.mark_allowlisted(self.text(first).trim_start_matches('&'));
        } else if self.lang == PolyLang::Rust && func.ends_with(".chars().all") {
            let target = func.trim_end_matches(".chars().all").trim();
            if is_plain_ident(target) {
                if let Some(mask) = super::super::rust_flow::char_allowlist_mask(self.text(first)) {
                    env.mark_passed_check(target, mask);
                }
            }
        } else if self.lang == PolyLang::Rust && func.ends_with(".components().all") {
            let target = func.trim_end_matches(".components().all").trim();
            let arg_txt = self.text(first);
            if is_plain_ident(target)
                && arg_txt.contains("Component::Normal(")
                && !arg_txt.contains("ParentDir")
                && !arg_txt.contains("RootDir")
                && !arg_txt.contains("Prefix")
            {
                env.mark_passed_check(target, CWE_MASK_PATH);
            }
        } else if self.lang == PolyLang::Rust && func.ends_with(".any") {
            if let Some(target) =
                super::super::rust_flow::extract_rust_find_starts_with_target(self.text(call))
            {
                if env.normalized_vars.contains(target) {
                    env.mark_checked(target, CWE_MASK_PATH);
                }
            }
        } else if self.lang == PolyLang::Rust
            && is_plain_ident(func)
            && self.file_ctx.defined_fns.contains(func)
            && self.rust_helper_is_path_confiner(call, func)
        {
            let target = self
                .text(first)
                .trim()
                .trim_start_matches("&mut ")
                .trim_start_matches('&')
                .trim();
            if env.normalized_vars.contains(target) {
                env.mark_checked(target, CWE_MASK_PATH);
            }
        } else if self.lang == PolyLang::Rust
            && func
                .rsplit("::")
                .next()
                .and_then(|s| s.rsplit('.').next())
                .is_some_and(|m| m.starts_with("is_confined") || m.starts_with("confine_"))
        {
            let target = self
                .text(first)
                .trim()
                .trim_start_matches("&mut ")
                .trim_start_matches('&')
                .trim();
            let is_norm = resolve_normalized_target(target, env).is_some_and(|(_, norm)| norm);
            if is_norm || env.has_no_parent_step(target) {
                env.mark_passed_check(target, CWE_MASK_PATH);
            }
        } else if super::super::url_safety::is_inside_check(func) {
            for arg in args {
                if self.lang == PolyLang::CSharp {
                    env.mark_passed_check(self.text(arg), CWE_MASK_PATH);
                } else {
                    env.mark_local_path(self.text(arg));
                    self.mark_js_resolved_path(arg, env);
                }
            }
        } else {
            if super::super::url_safety::is_validator_name(func) {
                env.mark_validated_url(self.text(first));
            } else if self.is_js() && super::super::js_url::checks_own_site(func) {
                env.mark_passed_check(self.text(first), CWE_MASK_REDIRECT);
            }
            // `validator.isAlpha(x, locale, { ignore })` can let anything through.
            let known = if args.len() == 1 {
                super::super::url_safety::library_check_mask(func)
            } else {
                0
            };
            let mask = known | self.file_ctx.checks.get(func).copied().unwrap_or(0);
            env.mark_passed_check(self.text(first), mask);
            self.note_go_check(func, &args, true, env);
            if mask == 0 {
                self.check_go_path_guard(func, self.text(first), env);
            }
            self.check_go_site_guard(func, &args, env);
        }
    }

    /// Handles 0-argument Rust method guards like `canon.strip_prefix(base).is_ok()` and
    /// `builtin_catalog_manifest(source).is_some()`.
    fn apply_rust_zero_arg_call_guard(&self, call: Node<'a>, func: &str, env: &mut Env) {
        let Some(inner_call) = call
            .child_by_field_name("function")
            .and_then(|f| f.child_by_field_name("value"))
            .filter(|v| v.kind() == "call_expression")
        else {
            return;
        };
        let inner_fn = inner_call
            .child_by_field_name("function")
            .map_or("", |n| self.text(n).trim());
        if func.ends_with(".is_ok") {
            if let Some((recv, "strip_prefix")) = inner_fn.rsplit_once('.') {
                let target = recv.trim();
                let arg_raw = inner_call
                    .child_by_field_name("arguments")
                    .and_then(|al| al.named_child(0))
                    .map_or("", |n| self.text(n).trim());
                if is_plain_ident(target)
                    && env.normalized_vars.contains(target)
                    && !arg_raw.is_empty()
                    && arg_raw != "\"/\""
                    && arg_raw != "\"\""
                {
                    env.mark_checked(target, CWE_MASK_PATH);
                }
            }
        } else if func.ends_with(".is_some") {
            let mname = extract_method_name(inner_fn);
            let is_allowlist_lookup = (is_plain_ident(inner_fn)
                && self.file_ctx.defined_fns.contains(inner_fn)
                && self.rust_helper_is_literal_option_lookup(inner_call, inner_fn))
                || self
                    .rust_crate_summaries
                    .as_ref()
                    .is_some_and(|s| s.is_literal_option_lookup(self.caller_rel, inner_fn, mname));
            if is_allowlist_lookup {
                if let Some(arg) = inner_call
                    .child_by_field_name("arguments")
                    .and_then(|al| al.named_child(0))
                {
                    let raw = self
                        .text(arg)
                        .trim()
                        .trim_start_matches("&mut ")
                        .trim_start_matches('&')
                        .trim();
                    env.mark_allowlisted(raw);
                }
            }
        }
    }

    /// AST-sound fixed-host URL check: unwraps `parenthesized_expression`, descends `left` ONLY
    /// through `+` `binary_expression`s, and accepts ONLY a string literal or JS/TS `template_string`
    /// whose constant prefix before any `${` starts with `http(s)://host/`. Never accepts
    /// `.replace(...)`, ternary, comma, `||`, or `??`.
    pub(super) fn is_fixed_host_poly_url_node(&self, mut node: Node<'a>) -> bool {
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
    pub(super) fn mark_validated_url_target(&self, expr_txt: &str, env: &mut Env) {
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
    pub(super) fn extract_new_url_source_ident(&self, mut node: Node<'a>) -> Option<String> {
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
}
