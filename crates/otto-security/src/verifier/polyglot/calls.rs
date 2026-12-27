//! Constructors, calls and the sinks they reach.

use super::*;
use crate::verifier::eval::{carries_input, is_guess, GUESSED};

impl<'a> PolyEvaluator<'a> {
    pub(super) fn eval_new(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let line = self.line_of(node);
        let ty = node
            .child_by_field_name("type")
            .or_else(|| node.child_by_field_name("constructor"))
            .map(|n| self.text(n))
            .unwrap_or("");
        let arg_node = node.child_by_field_name("arguments");
        let mut args = self.eval_arg_list(arg_node, env);
        let raw_args = self.raw_arg_texts(arg_node);
        if self.is_js() {
            self.check_js_error_answer(node, ty, ty);
        }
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
            if let Some(hit) = super::super::frameworks::csharp::match_cs_sink(
                ty,
                short_ty,
                Some(short_ty),
                &args,
                &raw_args,
            ) {
                let seen = Self::cs_folder_args(short_ty, &args);
                let reported = !self.cs_hit_is_harmless(hit.cwe, short_ty, &raw_args)
                    && !self.cs_only_reads_name(node, short_ty);
                self.record_poly_framework_hit(line, hit, None, &seen, reported);
            }
            self.check_cs_new(short_ty, init_node, &args, &raw_args, line, env);
            // `new Uri(text)` is the same address.
            if let ("Uri", [only]) = (short_ty, args.as_slice()) {
                return only.clone();
            }
            if !args.iter().any(|v| matches!(v, AbstractValue::Tainted)) {
                let value = cs_flow::mixed(args.iter());
                if value.is_any_tainted() {
                    return value;
                }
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
                let real = self.js_real_callee(ty);
                let ty = real.as_ref();
                let short_ty = ty.rsplit('.').next().unwrap_or(ty).trim();
                let raw = match short_ty {
                    "Response" | "NextResponse" => self.with_header_type(self.text(node)),
                    _ => std::borrow::Cow::Borrowed(self.text(node)),
                };
                if let Some(hit) =
                    super::super::frameworks::js_ts::match_jsts_sink(ty, short_ty, &args, &raw)
                {
                    self.record_poly_framework_hit(line, hit, None, &args, true);
                }
            }
        }
        if matches!(self.lang, PolyLang::C | PolyLang::Cpp) {
            let short_ty = ty.rsplit(['.', ':']).next().unwrap_or(ty).trim();
            if let Some(hit) =
                super::super::frameworks::c_cpp::match_c_sink(ty, short_ty, &args, &raw_args)
            {
                self.record_poly_framework_hit(line, hit, None, &args, true);
            }
        }
        if self.is_js() && ty == "URL" {
            if let Some(address) = self.js_new_url(&raw_args, &args) {
                return address;
            }
        }
        // `new Request(url, options)`: only the address decides where it goes.
        let args = match self.is_js() && ty == "Request" {
            true => &args[..args.len().min(1)],
            false => &args[..],
        };
        if args.iter().any(AbstractValue::is_any_tainted) {
            AbstractValue::Tainted
        } else {
            // Unknown/mutable constructors (`new Dictionary<>()`, `new Map()`, `new Foo()`)
            // start as Unknown, never Clean.
            AbstractValue::Unknown
        }
    }

    pub(super) fn eval_arg_list(
        &mut self,
        arg_list: Option<Node<'a>>,
        env: &mut Env,
    ) -> Vec<AbstractValue> {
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
                // `value: x`
                let last = ch.named_child_count().saturating_sub(1) as u32;
                let named = ch.child_by_field_name("name").is_some();
                let expr = ch.named_child(if named { last } else { 0 }).unwrap_or(ch);
                out.push(self.eval_expr(expr, env));
            } else {
                out.push(self.eval_expr(ch, env));
            }
        }
        out
    }

    /// Arrays and objects written out with constants hold no input.
    fn note_js_constant_args(
        &mut self,
        callee: &str,
        list: Node<'a>,
        args: &mut [AbstractValue],
        env: &mut Env,
    ) {
        if list.kind() == "template_string" {
            self.check_js_shell_template(callee, list, env);
            return;
        }
        for (arg, value) in list.named_children(&mut list.walk()).zip(args.iter_mut()) {
            if matches!(arg.kind(), "array" | "object") && super::super::js_flow::is_constant(arg) {
                *value = AbstractValue::SafeFor(CWE_MASK_ALL_INJECTION);
            }
        }
    }

    pub(super) fn eval_call(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let line = self.line_of(node);
        let func_node = node
            .child_by_field_name("function")
            .or_else(|| node.child_by_field_name("macro"))
            .or_else(|| node.named_child(0));
        let mut func_txt = func_node.map(|n| self.text(n)).unwrap_or("");
        if self.is_c() {
            func_txt = self.file_ctx.c.real_name(func_txt);
            if let Some(target) = self.c.other_names.get(func_txt) {
                func_txt = self
                    .file_ctx
                    .defined_fns
                    .get(target)
                    .map_or(func_txt, String::as_str);
            }
        }
        let mname = extract_method_name(func_txt);
        // `fp.Base` after `import fp "path/filepath"`.
        let library_name = match self.go_real_callee(func_txt) {
            Cow::Owned(name) if self.lang == PolyLang::Go => Some(name),
            _ => None,
        };
        let library_txt = library_name.as_deref().unwrap_or(func_txt);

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
        let mut args = self.eval_arg_list(raw_arg_node, env);
        let raw_args = self.raw_arg_texts(raw_arg_node);
        let raw_call_txt = self.text(node);
        // HTML methods turn the `location` object into its text.
        if self.is_js()
            && matches!(
                mname,
                "append" | "prepend" | "before" | "after" | "html" | "write"
            )
            && matches!(
                raw_args.first(),
                Some(&("location" | "window.location" | "document.location"))
            )
        {
            if let Some(value) = args.first_mut() {
                *value = AbstractValue::Tainted;
            }
        }
        if let Some(list) = raw_arg_node.filter(|_| self.is_js()) {
            self.note_js_constant_args(func_txt, list, &mut args, env);
        }
        super::super::url_safety::whole_folder_args(mname, &mut args);
        env.note_content_type(func_txt, mname, &args, &raw_args);
        // `filepath.Join(base, filepath.Clean("/"+x))`: cleaning a rooted path drops every `..`.
        if self.lang == PolyLang::Go && matches!(library_txt, "filepath.Join" | "path.Join") {
            for (value, raw) in args.iter_mut().zip(&raw_args).skip(1) {
                let raw: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
                if raw.starts_with("filepath.Clean(\"/\"+") || raw.starts_with("path.Clean(\"/\"+")
                {
                    *value = value.with_sanitized(CWE_MASK_PATH);
                }
            }
            if let Some((base, rest)) = args.split_first_mut() {
                for value in rest {
                    *value = super::super::url_safety::concat_origin(base, value, value.clone());
                }
            }
        }
        let is_macro = node.kind() == "macro_invocation";

        // `x.parse::<i32>`
        let callee_node = func_node.map(|f| match f.child_by_field_name("function") {
            Some(plain) if f.kind() == "generic_function" => plain,
            _ => f,
        });
        let recv_node = callee_node.and_then(|f| {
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
        } else if let Some(f) = callee_node {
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

        self.widen_receiver(recv_node, mname, &args, env);

        // Record cross-file tainted call sites when running under `sys_project`.
        if self.taint_calls.is_some() && !is_macro {
            let tainted_args: Vec<usize> = args
                .iter()
                .enumerate()
                .filter_map(|(i, v)| v.is_unprotected().then_some(i))
                .collect();
            if !tainted_args.is_empty() {
                if let Some((qualifier, method)) =
                    sys_project::classify_taint_call(self.lang, func_txt, mname, &self.var_types)
                {
                    if let Some(ref mut log) = self.taint_calls {
                        log.push(sys_project::TaintCall {
                            qualifier,
                            method,
                            tainted_args,
                            arg_count: args.len(),
                        });
                    }
                }
            }
        }

        if self.lang == PolyLang::CSharp {
            if let Some(value) = self.run_cs_method(node, func_txt, &args, &raw_args, env) {
                return value;
            }
        }
        let c_result = if self.is_c() {
            self.eval_c_call(func_txt, raw_arg_node, &args, &raw_args, line, env)
        } else if self.lang == PolyLang::CSharp {
            self.eval_cs_call(func_txt, mname, &recv_val, &args, &raw_args, line)
        } else {
            None
        };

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

        if self.lang == PolyLang::Go {
            super::super::go_safety::end_git_options(func_txt, &mut args);
        }
        if self.is_js() {
            if let Some(callee) = func_node {
                self.check_js_dynamic_call(callee, env);
                if matches!(mname, "replace" | "replaceAll") {
                    self.check_js_filter(callee, &raw_args);
                }
                self.check_js_hana(node, func_txt, &args, &raw_args);
                self.check_js_jquery(node, func_txt, &args);
                self.check_js_router(node, func_txt, &args);
                self.check_js_client_object(node, func_txt, mname);
                self.check_js_error_answer(node, func_txt, mname);
                self.check_js_shell_address(node, func_txt);
            }
        }
        self.plain_first_write =
            self.lang == PolyLang::Go && self.starts_plain_text(node, func_txt, &raw_args);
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

        if self.lang == PolyLang::Go {
            self.taint_go_out_params(func_txt, mname, &recv_val, raw_arg_node, &args, env);
        }

        // A compiled expression is reported where it is built.
        if self.lang == PolyLang::Go && matches!(mname, "Compile" | "MustCompile") && matched_sink {
            return AbstractValue::Unknown;
        }
        let address = self.js_url_call(node, func_txt, mname, &recv_val, &args, &raw_args);
        let recv_val = self.open_js_addresses(func_txt, &mut args, recv_val);
        let returned = self.follow_local_call(func_txt, mname, &args, &raw_args);
        if let Some(known) = address.or(returned) {
            return known;
        }

        // 2. CWE-typed sanitizers per language (preserving `Unknown -> Unknown` so sanitizing
        //    an unknown value never triggers another CWE, and respecting multi-arg C sanitizers).
        if let Some(mask) = self.sanitizer_mask(func_txt, mname) {
            let idx = if matches!(self.lang, PolyLang::C | PolyLang::Cpp) {
                super::super::frameworks::c_cpp::c_sanitizer_input_index(func_txt, mname)
            } else {
                0
            };
            let input = args.get(idx).or_else(|| args.first()).unwrap_or(&recv_val);
            return input.with_sanitized(mask);
        }
        if let Some(result) = c_result {
            self.analysis.incomplete = true;
            return result;
        }

        let names = (func_txt, library_txt, mname);
        if let Some(value) = self.cut_text(node, names, &recv_val, &args, &raw_args) {
            return value;
        }

        // Angular signal input call: `this.rawBanner()` where `this.rawBanner` is seeded Tainted.
        if self.is_js() && args.is_empty() {
            if let Some(v) = env.vars.get(func_txt).filter(|v| v.is_any_tainted()) {
                return v.clone();
            }
        }
        // 3. Language-specific external input sources.
        if self.is_source_call(func_txt, mname, &raw_args) {
            if self.lang == PolyLang::CSharp {
                return self.cs_request_answer(func_txt, mname, &args, &raw_args);
            }
            return AbstractValue::Tainted;
        }
        if self.lang == PolyLang::Rust && !is_macro && !self.file_ctx.defined_fns.contains(mname) {
            let receiver = recv_node.map(|_| &recv_val);
            if matches!(mname, "and_then" | "map") && receiver.is_some() {
                if let Some(val) = self.eval_rust_combinator_closure(raw_arg_node, &recv_val, env) {
                    return val;
                }
            }
            if let Some(moved) =
                super::super::rust_flow::moved_value(func_txt, mname, receiver, &args, &raw_args)
            {
                // Not reported as a path or HTML, but not proven safe there either.
                self.analysis.incomplete |= super::super::rust_flow::is_download(func_txt);
                return moved;
            }
        }
        if self.lang == PolyLang::Rust && !is_macro {
            if let Some(val) = self.eval_same_file_rust_call(node, func_txt, mname, &args) {
                return val;
            }
            if let Some(ref summaries) = self.rust_crate_summaries {
                if summaries.is_path_confiner(self.caller_rel, func_txt, mname) {
                    return AbstractValue::Sanitized(CWE_MASK_PATH);
                }
                if summaries.is_validated_struct_loader(self.caller_rel, func_txt, mname) {
                    return super::super::js_url::lookup_value();
                }
            }
        }

        // Shell quoting from another file: its body is not seen, so its result is neither reported
        // nor counted as safe.
        if self.is_js()
            && !func_txt.contains('.')
            && !self.file_ctx.defined_fns.contains(mname)
            && super::super::js_flow::is_shell_quoter(func_txt)
            && self.sanitizer_mask(func_txt, mname).is_none()
        {
            self.analysis.incomplete = true;
            return AbstractValue::Unknown;
        }

        if let Some(value) = self.eval_known_call(
            node,
            library_txt,
            mname,
            &mut args,
            (raw_arg_node, &raw_args),
            env,
        ) {
            return value;
        }
        if let Some(value) = self.go_claim(node, func_txt, mname, &recv_val, &args, env) {
            return value;
        }
        if let Some(value) = self.follow_go_call(node, (func_txt, mname), &recv_val, &args) {
            return value;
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
                        // Input behind a fixed prefix (`/srv/` + name) is still input.
                        let kept = matches!(
                            env.get_var(self.text(ch)),
                            AbstractValue::Sanitized(m) if m & super::super::eval::CWE_MASK_SSRF != 0
                        );
                        if !kept {
                            self.havoc_root_ident(ch, env);
                        }
                        had_lvalue = true;
                    }
                }
                if had_lvalue {
                    self.analysis.incomplete = true;
                }
            }
        }

        if self.is_c() {
            return self.c_unknown_call(func_txt, mname, &recv_val, &args);
        }
        if self.lang == PolyLang::CSharp {
            return self.cs_unknown_call(func_txt, mname, &recv_val, &args, &raw_args);
        }
        if !recv_val.is_unprotected()
            && args.iter().any(AbstractValue::is_unprotected)
            && (self.drops_input(func_txt, mname, node)
                || self.is_foreign_sanitizer(func_txt, mname))
        {
            return AbstractValue::Unknown;
        }

        // The arguments of an MCP tool often go through a builder in another file, which may well
        // quote them.
        if self.tool_input
            && !recv_val.is_unprotected()
            && is_plain_ident(func_txt)
            && !self.file_ctx.defined_fns.contains(mname)
        {
            self.analysis.incomplete = true;
            return AbstractValue::Unknown;
        }

        // 5. Conservative fallback for unknown calls: never preserve `Sanitized` masks through
        //    unknown functions (e.g. `he.decode(escapeHtml(x))`).
        //    When all tainted inputs are already `LOOKED_UP` store/DB records (e.g. passing a
        //    DB-loaded `account` into a helper), keep `LOOKED_UP` instead of stripping it.
        if (self.is_js() || self.lang == PolyLang::Rust)
            && !recv_val.is_unprotected()
            && !args.iter().any(AbstractValue::is_unprotected)
            && (carries_input(&recv_val) || args.iter().any(carries_input))
            && std::iter::once(&recv_val)
                .chain(args.iter())
                .filter(|v| carries_input(v))
                .all(super::super::js_url::is_lookup)
        {
            return super::super::js_url::lookup_value();
        }
        let own = self.file_ctx.defined_fns.contains(mname) && !self.js_calls_elsewhere(func_txt);
        let known = own || self.hands_on_text(func_txt) || args.iter().all(|a| !carries_input(a));
        if recv_val.is_unprotected() || (known && args.iter().any(AbstractValue::is_unprotected)) {
            AbstractValue::Tainted
        } else if carries_input(&recv_val) || args.iter().any(carries_input) {
            if (self.is_js() || self.lang == PolyLang::Rust) && !carries_input(&recv_val) {
                super::super::js_url::unread_answer(func_txt, &raw_args)
            } else {
                AbstractValue::Sanitized(GUESSED)
            }
        } else {
            AbstractValue::Unknown
        }
    }

    /// Mutating container/path/string methods (`arr.push(t)`, `base.push(t)`, `url.replace(...)`):
    /// widen receiver identifier and invalidate stale path-base / fixed-host assumptions.
    fn widen_receiver(
        &mut self,
        recv_node: Option<Node<'a>>,
        mname: &str,
        args: &[AbstractValue],
        env: &mut Env,
    ) {
        let appended = self.lang == PolyLang::CSharp
            && recv_node
                .filter(|o| o.kind() == "identifier")
                .is_some_and(|o| self.cs_append(self.text(o), mname, args, env));
        if let Some(o) = recv_node {
            // Rust `Vec::push`/`String::push`/`PathBuf::push` always take 1 argument; multi-arg
            // domain methods like `staged.push(path, sha, content)` are not container pushes.
            let is_rust_multi_arg_push =
                self.lang == PolyLang::Rust && mname == "push" && args.len() != 1;
            if o.kind() == "identifier"
                && !appended
                && !is_rust_multi_arg_push
                && matches!(
                    mname,
                    "push"
                        | "push_str"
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
                for a in args {
                    next = next.join(a);
                }
                env.vars.insert(rname.to_owned(), next);
                env.normalized_vars.remove(rname);
                self.safe_path_bases.remove(rname);
                self.fixed_host_url_vars.remove(rname);
            }
        }
    }

    /// The value of a call that cuts or replaces a part of a text or a path.
    fn cut_text(
        &self,
        node: Node<'a>,
        (func_txt, library_txt, mname): (&str, &str, &str),
        recv_val: &AbstractValue,
        args: &[AbstractValue],
        raw_args: &[&str],
    ) -> Option<AbstractValue> {
        // Only the last part of a path. An uploaded part's name is cut the same way.
        if matches!(
            library_txt,
            "path.basename" | "filepath.Base" | "path.Base" | "Path.GetFileName"
        ) {
            if let Some(path) = args.first() {
                return Some(path.with_sanitized(super::super::url_safety::ONE_SEGMENT));
            }
        }
        if self.lang == PolyLang::Go && mname == "FileName" && recv_val.is_any_tainted() {
            return Some(
                AbstractValue::Tainted.with_sanitized(super::super::url_safety::ONE_SEGMENT),
            );
        }
        if matches!(mname, "replace" | "replaceAll") && self.is_js() {
            if let Some(replaced) = super::super::url_safety::js_replaced(recv_val, raw_args) {
                return Some(replaced);
            }
            if recv_val.is_any_tainted()
                && super::super::js_flow::escapes_html(node, self.source, &self.file_ctx.patterns)
            {
                return Some(recv_val.with_sanitized(super::super::eval::CWE_MASK_XSS));
            }
        }
        if let ("strings.ReplaceAll", [_, r#""..""#, r#""""#], Some(value)) =
            (func_txt, raw_args, args.first())
        {
            if let Some(replaced) =
                super::super::url_safety::js_replaced(value, &[r"/\.\./g", "''"])
            {
                return Some(replaced);
            }
        }
        if super::super::go_safety::keeps_archive_name(func_txt) {
            let archive_name = AbstractValue::Sanitized(super::super::go_safety::ARCHIVE_NAME);
            if args.first() == Some(&archive_name) {
                return Some(archive_name);
            }
        }
        // Gorilla removes `..` from the path before it matches a route.
        if func_txt == "mux.Vars" && !super::super::go_safety::mux_skips_cleaning(self.source) {
            return Some(
                AbstractValue::Tainted.with_sanitized(super::super::url_safety::NO_PARENT_STEP),
            );
        }
        None
    }

    fn cs_unknown_call(
        &self,
        callee: &str,
        method: &str,
        receiver: &AbstractValue,
        args: &[AbstractValue],
        raw_args: &[&str],
    ) -> AbstractValue {
        let all = cs_flow::mixed(std::iter::once(receiver).chain(args));
        let another = (!receiver.is_any_tainted() || is_guess(receiver))
            && cs_flow::is_call_on_another_object(callee)
            && (!self.file_ctx.defined_fns.contains(method) || self.cs_is_foreign(callee));
        // The query is added to the address given first.
        let address =
            method == "AddQueryString" && !args.first().is_some_and(AbstractValue::is_unprotected);
        if all == AbstractValue::Unknown {
            let mut values = vec![receiver];
            values.extend(args);
            return cs_address::own_address_after_call(method, &values, raw_args, another)
                .unwrap_or(all);
        }
        if all != AbstractValue::Tainted {
            return all;
        }
        let elsewhere = !self.file_ctx.defined_fns.contains(method) || self.cs_is_foreign(callee);
        if let Some(named) = cs_address::named_result(callee, method, args).filter(|_| elsewhere) {
            named
        } else if another {
            cs_flow::service_answer(receiver, args, raw_args)
        } else if address {
            AbstractValue::Sanitized(GUESSED)
        } else {
            all
        }
    }

    /// A function of the language's own library that gives back the text it got, maybe in another
    /// encoding.
    pub(in crate::verifier) fn hands_on_text(&self, callee: &str) -> bool {
        let real = match self.lang {
            PolyLang::Go => self.go_real_callee(callee),
            _ if self.is_js() => self.js_real_callee(callee),
            _ => return false,
        };
        let real = real.as_ref();
        let Some((module, _)) = real.split_once('.') else {
            return self.is_js()
                && matches!(
                    real,
                    "String"
                        | "decodeURI"
                        | "decodeURIComponent"
                        | "unescape"
                        | "atob"
                        | "btoa"
                        | "clsx"
                        | "moment"
                );
        };
        let method = real.rsplit('.').next().unwrap_or(real);
        if self.is_js() && matches!(method, "concat" | "fromCharCode" | "format" | "toFormat") {
            return true;
        }
        if self.lang == PolyLang::Go {
            return matches!(
                module,
                "url"
                    | "strings"
                    | "bytes"
                    | "fmt"
                    | "path"
                    | "filepath"
                    | "strconv"
                    | "base64"
                    | "hex"
                    | "json"
                    | "io"
                    | "bufio"
                    | "slices"
                    | "maps"
            );
        }
        matches!(
            module,
            "JSON"
                | "Object"
                | "Array"
                | "Buffer"
                | "Promise"
                | "url"
                | "querystring"
                | "moment"
                | "ansiToHtml"
                | "qs"
                | "path"
                | "util"
                | "_"
                | "lodash"
        )
    }

    /// Conversions, formats and path joins of the languages' own libraries.
    pub(super) fn eval_known_call(
        &mut self,
        node: Node<'a>,
        func_txt: &str,
        mname: &str,
        args: &mut [AbstractValue],
        (raw_arg_node, raw_args): (Option<Node<'a>>, &[&'a str]),
        env: &mut Env,
    ) -> Option<AbstractValue> {
        let line = self.line_of(node);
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
                    | "strconv.Itoa"
                    | "strconv.FormatInt"
                    | "strconv.FormatUint"
                    | "strconv.FormatFloat"
                    | "strconv.FormatBool"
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
            return Some(AbstractValue::Clean);
        }
        // Go built-in type conversions (`string(x)`, `[]byte(x)`, `[]rune(x)`) preserve inner
        // taint/safety, and `len(...)`/`cap(...)` return injection-safe integers.
        // `sqlx.In(sqlTemplate, boundArgs...)` / `sqlx.Named(sqlTemplate, arg)` / `db.Rebind(q)`
        // return the SQL template without propagating taint from bound slice/struct arguments.
        if self.lang == PolyLang::Go && !shadowed_locally {
            if matches!(trimmed_func, "string" | "[]byte" | "[]rune") && args.len() == 1 {
                return Some(args[0].clone());
            }
            if matches!(trimmed_func, "len" | "cap") {
                return Some(AbstractValue::SafeFor(CWE_MASK_ALL_INJECTION));
            }
            if let ("append", Some((list, items))) = (trimmed_func, args.split_first()) {
                return Some(super::super::go_safety::appended(list, items));
            }
            let real_go = self.go_real_callee(trimmed_func);
            if matches!(real_go.as_ref(), "sqlx.In" | "sqlx.Named") && !args.is_empty() {
                return Some(args[0].clone());
            }
            if real_go.as_ref() == "sqlx.Rebind" && args.len() >= 2 {
                return Some(args[1].clone());
            }
            if mname == "Rebind" && args.len() == 1 {
                return Some(args[0].clone());
            }
        }
        // JS/TS `String(x)` and regex-escaping sanitizers (`escapeRegExp`, `escapeStringRegexp`, `RegExp.escape`).
        if matches!(
            self.lang,
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte
        ) && !shadowed_locally
        {
            if trimmed_func == "String" && args.len() == 1 {
                return Some(args[0].clone());
            }
            if matches!(
                mname,
                "escapeRegExp" | "escapeStringRegexp" | "escapeRegex" | "escape"
            ) && (mname != "escape" || trimmed_func == "RegExp.escape")
            {
                return Some(AbstractValue::Clean);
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
            return Some(args[0].clone());
        }
        // Qualified Rust path-confinement helpers (`otto_core::paths::confine_join`,
        // `path_jail::join`, `*::safe_join`, `*::safe_component`) confine joins inside a safe base.
        if self.lang == PolyLang::Rust && !shadowed_locally && trimmed_func.contains("::") {
            if matches!(
                mname,
                "confine_join" | "confined_join" | "jailed_join" | "safe_join" | "join_confined"
            ) || (trimmed_func.contains("path_jail::") && mname == "join")
            {
                if args.len() >= 2 && !args[0].is_any_tainted() {
                    return Some(args[1].with_sanitized(CWE_MASK_PATH));
                }
            } else if mname == "safe_component" && !args.is_empty() {
                return Some(args[0].with_sanitized(CWE_MASK_PATH));
            }
        }
        // Rust `format!(...)` macro: detect dynamic SQL DML string interpolation (CWE-89) and
        // treat `{ident}` captures or empty arg lists conservatively as Unknown (never silently Clean!).
        if node.kind() == "macro_invocation" && matches!(func_txt, "format" | "std::format") {
            let tt_txt = raw_arg_node.map(|n| self.text(n)).unwrap_or("");
            if self.lang == PolyLang::Rust && is_rust_sql_format_injection(tt_txt, args, env) {
                let text = super::super::rust_flow::formatted(tt_txt, args, env);
                self.pending_rust_sql_format_sinks.push(if text.is_tainted_for(CWE_MASK_SQLI) {
                    SinkObservation {
                        line,
                        cwe: "CWE-89",
                        rule_id: "otto.verifier.rust.sql-injection",
                        message: "Input is formatted into an SQL query with format!(); bind it as a parameter.",
                    }
                } else {
                    SinkObservation {
                        line,
                        cwe: "CWE-89",
                        rule_id: "otto.verifier.rust.sql-format",
                        message: "Dynamic SQL query built with format!() interpolating non-literal arguments.",
                    }
                });
            }
            return Some(super::super::rust_flow::formatted(tt_txt, args, env));
        }
        if matches!(func_txt, "fmt.Sprintf" | "String.Format" | "string.Format") && !args.is_empty()
        {
            // `%d` prints the text of a string that an `interface{}` holds.
            if self.lang == PolyLang::Go && raw_args.iter().skip(1).any(|a| a.contains(['[', '{']))
            {
                if let AbstractValue::ConstStr(text) = &args[0] {
                    args[0] = AbstractValue::ConstStr(text.replace("%d", "%v"));
                }
            }
            let text = super::super::url_safety::eval_format(&args[0], &args[1..]);
            if self.lang == PolyLang::Go && is_sql_text(&args[0]) {
                // Rules also report the line that builds the query.
                self.record_sink_args(line, CWE_MASK_SQLI, std::slice::from_ref(&text));
            }
            if self.lang == PolyLang::CSharp && raw_args[0] != "\"{0}\"" {
                return Some(cs_flow::joined(&args[0], &text));
            }
            return Some(text);
        }
        if matches!(
            func_txt,
            "filepath.Join" | "path.Join" | "path.join" | "path.resolve" | "Path.Combine"
        ) {
            if let Some(inside) = super::super::url_safety::joined_path(args) {
                return Some(inside);
            }
        }
        if matches!(func_txt, "filepath.Join" | "path.join" | "Path.Combine") && !args.is_empty() {
            return Some(args.iter().fold(AbstractValue::Clean, |acc, v| acc.join(v)));
        }
        None
    }

    pub(super) fn sanitizer_mask(&self, func_txt: &str, mname: &str) -> Option<u32> {
        use super::super::frameworks;
        // B4: Never treat a same-file-defined function as a sanitizer.
        let trimmed = func_txt.trim();
        let is_bare = !trimmed.contains(['.', ':', '>']);
        let is_local_recv = trimmed.starts_with("this.")
            || trimmed.starts_with("self.")
            || trimmed.starts_with("Self::");
        if (is_bare || is_local_recv) && self.file_ctx.defined_fns.contains(mname) {
            let known = self.file_ctx.escapers.get(mname).copied();
            let once =
                self.lang == PolyLang::Go || self.file_ctx.flows.definitions.get(mname) == Some(&1);
            return known.filter(|mask| is_bare && once && *mask != 0);
        }
        match self.lang {
            PolyLang::Go => {
                frameworks::go::go_sanitizer_mask(&self.go_real_callee(func_txt), mname)
            }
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
                    let real = self.js_real_callee(func_txt);
                    let mname = match &real {
                        std::borrow::Cow::Owned(real) => real.rsplit('.').next().unwrap_or(mname),
                        std::borrow::Cow::Borrowed(_) => mname,
                    };
                    frameworks::js_ts::jsts_sanitizer_mask(&real, mname, &self.file_ctx.imports)
                }
            }
            PolyLang::CSharp => {
                frameworks::csharp::cs_sanitizer_mask(func_txt, mname).map(|mask| {
                    if cs_flow::escapes_quotes(func_txt) {
                        mask | super::super::eval::XML_ESCAPED
                    } else {
                        mask
                    }
                })
            }
            PolyLang::Rust => frameworks::rust::rust_sanitizer_mask(func_txt, mname),
            PolyLang::C | PolyLang::Cpp => frameworks::c_cpp::c_sanitizer_mask(func_txt, mname)
                .or_else(|| {
                    let typed = self.c_typed_callee(func_txt)?;
                    frameworks::c_cpp::c_sanitizer_mask(&typed, mname)
                }),
            PolyLang::Zig => None,
        }
    }

    pub(super) fn is_source_call(&self, func_txt: &str, mname: &str, raw_args: &[&str]) -> bool {
        use super::super::frameworks;
        match self.lang {
            PolyLang::Go => {
                frameworks::go::is_go_source_call(&self.go_conventional_root(func_txt), mname)
                    // A model fills in the arguments of an MCP tool, often from foreign text.
                    || (matches!(mname, "RequireString" | "GetString" | "GetArguments")
                        && func_txt
                            .split_once('.')
                            .and_then(|(root, _)| self.var_types.get(root))
                            .is_some_and(|ty| ty.ends_with("mcp.CallToolRequest")))
            }
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                // A function of this file is not the framework's helper of that name.
                if func_txt == mname && self.file_ctx.defined_fns.contains(mname) {
                    return false;
                }
                (self.uses_svelte_catalog()
                    && frameworks::svelte::is_svelte_source_call(func_txt, mname))
                    || frameworks::js_ts::is_jsts_source_call(func_txt, mname)
                    // `event.clipboardData.getData('text/html')`
                    || (mname == "getData"
                        && raw_args.first().is_some_and(|a| a.contains("text/html"))
                        && ["clipboardData.getData", "dataTransfer.getData"]
                            .iter()
                            .any(|call| func_txt.ends_with(call)))
            }
            PolyLang::Rust => frameworks::rust::is_rust_source_call(func_txt, mname),
            PolyLang::CSharp => {
                frameworks::csharp::is_cs_source_call(func_txt, mname)
                    && !self.cs_is_own_request_path(func_txt)
            }
            PolyLang::C | PolyLang::Cpp => {
                frameworks::c_cpp::is_c_source_call(func_txt, mname, raw_args)
            }
            PolyLang::Zig => false,
        }
    }

    pub(in crate::verifier) fn record_poly_framework_hit(
        &mut self,
        line: u64,
        hit: super::super::frameworks::FrameworkSinkHit,
        recv: Option<&AbstractValue>,
        args: &[AbstractValue],
        allow_augment: bool,
    ) {
        if hit.scope == super::super::frameworks::SinkArgScope::Unconditional {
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
        let own;
        let args = if self.is_c() {
            own = c_flow::without_operator_choice(hit.cwe, args);
            &own
        } else if self.lang == PolyLang::CSharp {
            own = cs_flow::visible_args(hit.cwe, args);
            &own
        } else if (self.is_js() && hit.cwe == "CWE-22")
            || (self.lang == PolyLang::Rust && matches!(hit.cwe, "CWE-22" | "CWE-78" | "CWE-918"))
        {
            own = super::super::js_url::without_lookups(args);
            &own
        } else {
            args
        };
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
        if hit.is_tainted(&relevant) {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: hit.cwe,
                rule_id: hit.rule_id,
                message: hit.message,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_poly_sink(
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
        use super::super::frameworks;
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
            && !super::super::js_flow::reads_only_token_facts(self.fn_text, raw_call_txt)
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
                let real = self.go_real_callee(func_txt);
                frameworks::go::match_go_sink(func_txt, mname, raw_args)
                    .or_else(|| {
                        frameworks::go::match_go_sink(&real, mname, raw_args)
                            .filter(|_| !raw_args.is_empty())
                    })
                    .filter(|hit| self.is_go_sink_in_context(hit.cwe, func_txt, mname))
                    .or_else(|| {
                        frameworks::go::match_go_text_template_exec(
                            mname,
                            raw_args,
                            self.file_ctx.go_imports_text_template,
                        )
                    })
            }
            PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx | PolyLang::Svelte => {
                let real = self.js_real_callee(func_txt);
                let with_options = self.with_option_text(raw_call_txt, raw_args);
                let raw_call_txt = with_options.as_ref();
                let (func_txt, mname) = match &real {
                    std::borrow::Cow::Owned(real) => {
                        (real.as_str(), real.rsplit('.').next().unwrap_or(mname))
                    }
                    std::borrow::Cow::Borrowed(_) => (func_txt, mname),
                };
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
            PolyLang::Rust => frameworks::rust::match_rust_sink(
                func_txt, mname, raw_args, is_macro,
            )
            .or_else(|| {
                let recv_ident = func_txt
                    .split('.')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_start_matches('&')
                    .trim();
                (matches!(mname, "arg" | "args") && self.rust_shell_cmds.contains(recv_ident))
                    .then_some(frameworks::FrameworkSinkHit {
                        cwe: "CWE-78",
                        mask: CWE_MASK_CMDI,
                        rule_id: "otto.verifier.rust.command-injection",
                        message:
                            "Tainted shell argument reaches Rust Command::new shell invocation.",
                        scope: frameworks::SinkArgScope::All,
                    })
            }),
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
                if self.file_ctx.defined_fns.contains(func_txt) {
                    None
                } else {
                    frameworks::c_cpp::match_c_sink(func_txt, mname, args, raw_args).or_else(|| {
                        let typed = self.c_typed_callee(func_txt)?;
                        frameworks::c_cpp::match_c_sink(&typed, mname, args, raw_args)
                    })
                }
            }
            PolyLang::Zig => None,
        };
        // `readFile` from another package or file only shares its name with the file system's. The
        // body of a function of this file is followed instead.
        let hit = hit.filter(|hit| match hit.cwe {
            "CWE-918" => !self.is_own_js_function(func_txt, mname),
            "CWE-22" => {
                !self.file_ctx.js_foreign_names.contains(func_txt)
                    && !self.is_own_js_function(func_txt, mname)
            }
            _ => true,
        });
        if let Some(hit) = hit {
            let harmless = match hit.cwe {
                // The browser shows this response as text or data, never as a page.
                "CWE-79" => {
                    hit.scope != frameworks::SinkArgScope::Unconditional
                        && (env.is_plain_response(func_txt)
                            || raw_args.first().is_some_and(|w| {
                                matches!(func_txt.split('.').next(), Some("fmt" | "io"))
                                    && env.is_plain_response(w)
                            })
                            || (self.is_js() && super::super::js_url::is_sandboxed(self.fn_text))
                            || (self.is_js()
                                && matches!(mname, "send" | "end")
                                && raw_args.first().is_some_and(|body| {
                                    super::super::js_url::is_object_value(body, self.fn_text)
                                }))
                            || self.plain_first_write)
                }
                "CWE-89" => {
                    self.is_js()
                        && (super::super::js_url::is_entity_query(raw_call_txt, self.fn_text)
                            || raw_args.first().is_some_and(|options| {
                                super::super::js_url::is_bound_query(options, self.fn_text)
                            }))
                }
                "CWE-22" => {
                    self.lang == PolyLang::Go
                        && super::super::go_safety::is_single_file_name(func_txt, args, raw_args)
                }
                "CWE-601" if self.is_js() => {
                    super::super::js_url::answers_created(self.source, line, raw_args)
                        || raw_args.first().is_some_and(|address| {
                            super::super::js_url::stays_on_this_page(address, env)
                                || super::super::js_url::is_page_fragment(address, self.fn_text)
                        })
                }
                "CWE-601" => {
                    self.lang == PolyLang::Go
                        && raw_args
                            .get(if func_txt == "http.Redirect" { 2 } else { 1 })
                            .filter(|a| {
                                func_txt == "http.Redirect" || a.starts_with("fmt.Sprintf(")
                            })
                            .is_some_and(|a| {
                                frameworks::go::is_unforgeable_redirect(a)
                                    || self.is_same_host_redirect(a, env)
                                    || a.trim().strip_suffix(".Value").is_some_and(|cookie| {
                                        super::super::url_safety::bound_from_call(
                                            self.fn_text,
                                            cookie,
                                            ".Cookie(",
                                        )
                                    })
                            })
                }
                _ => false,
            };
            if harmless {
                self.record_sink_args(line, hit.mask, &[AbstractValue::Sanitized(hit.mask)]);
                return true;
            }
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
            // C# dynamic SQL concatenation (`ExecuteSqlRaw("SELECT ... " + id)`,
            // `new SqlCommand("SELECT ... " + id, conn)`) and shell command concatenation
            // (`Process.Start("cmd.exe", "/c ping " + host)`) are real injection bugs even in
            // service/repository classes without `[ApiController]`.
            if self.lang == PolyLang::CSharp
                && !self.cs_hit_is_harmless(hit.cwe, mname, raw_args)
                && self.cs_has_dynamic_sql_or_cmd_concat(&hit, args, raw_args)
            {
                self.record_sink_args(line, hit.mask, args);
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: hit.cwe,
                    rule_id: hit.rule_id,
                    message: hit.message,
                });
                return true;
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
                && !is_fixed_host_var_ssrf
                && !(hit.cwe == "CWE-918" && self.is_browser_code())
                && !(self.is_c() && self.c_hit_is_harmless(&hit, func_txt, args, raw_args))
                && !(self.lang == PolyLang::CSharp
                    && self.cs_hit_is_harmless(hit.cwe, mname, raw_args));
            let seen;
            let args = if self.lang == PolyLang::CSharp {
                seen = Self::cs_folder_args(func_txt, args);
                &seen
            } else {
                args
            };
            self.record_poly_framework_hit(line, hit, Some(recv), args, allow_augment);
            return true;
        }
        false
    }

    fn cs_has_dynamic_sql_or_cmd_concat(
        &self,
        hit: &super::super::frameworks::FrameworkSinkHit,
        args: &[AbstractValue],
        raw_args: &[&str],
    ) -> bool {
        if !matches!(hit.cwe, "CWE-89" | "CWE-78") {
            return false;
        }
        raw_args.iter().zip(args.iter()).any(|(raw, val)| {
            if val.is_provably_safe_for(hit.mask) {
                return false;
            }
            let has_concat = raw.contains('+') || raw.trim_start().starts_with("$\"");
            if !has_concat {
                return false;
            }
            let has_non_scalar_dynamic = raw.split('+').any(|part| {
                let p = part.trim();
                if p.is_empty()
                    || (p.starts_with('"') && p.ends_with('"'))
                    || (p.starts_with('\'') && p.ends_with('\''))
                    || p.chars().all(|c| c.is_ascii_digit() || c == '_')
                {
                    return false;
                }
                if is_plain_ident(p) {
                    let is_safe_scalar = self.var_types.get(p).is_some_and(|ty| {
                        matches!(
                            ty.trim_end_matches('?'),
                            "int"
                                | "Int32"
                                | "long"
                                | "Int64"
                                | "short"
                                | "Int16"
                                | "byte"
                                | "sbyte"
                                | "uint"
                                | "ulong"
                                | "ushort"
                                | "bool"
                                | "Boolean"
                                | "double"
                                | "float"
                                | "decimal"
                                | "Guid"
                                | "DateTime"
                                | "DateTimeOffset"
                                | "DateOnly"
                                | "TimeOnly"
                                | "TimeSpan"
                        )
                    });
                    return !is_safe_scalar;
                }
                true
            });
            if !has_non_scalar_dynamic {
                return false;
            }
            let lower = raw.to_ascii_lowercase();
            if hit.cwe == "CWE-89" {
                ["select ", "insert ", "update ", "delete ", " where "]
                    .iter()
                    .any(|kw| lower.contains(kw))
            } else {
                let is_shell_exe = raw_args.first().is_some_and(|exe| {
                    let e = exe.to_ascii_lowercase();
                    e.contains("cmd.exe")
                        || e.contains("\"cmd\"")
                        || e.contains("/sh\"")
                        || e.contains("\"sh\"")
                        || e.contains("bash")
                        || e.contains("powershell")
                        || e.contains("pwsh")
                });
                is_shell_exe
                    && (lower.contains("/c ")
                        || lower.contains("-c ")
                        || lower.contains("-command "))
            }
        })
    }
}
