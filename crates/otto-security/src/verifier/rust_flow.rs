//! How Rust values keep or lose their taint: conversions, `format!`, downloaded text and warp
//! handler parameters.

use super::eval::{
    AbstractValue, Env, SinkObservation, CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CODE,
    CWE_MASK_PATH, CWE_MASK_REGEX, CWE_MASK_SQLI, CWE_MASK_SSRF,
};
use super::js_url;
use super::polyglot::{PolyEvaluator, PolyLang};
use super::polyglot_detectors::{
    extract_rust_format_literal, is_plain_ident, parse_rust_format_placeholders,
};
use super::url_safety::ONE_SEGMENT;
use tree_sitter::Node;

/// Text from another server: input for commands, code and SQL. Saving it or showing it is normal.
const DOWNLOADED: u32 =
    (CWE_MASK_ALL_INJECTION | CWE_MASK_SSRF) & !(CWE_MASK_CMDI | CWE_MASK_CODE | CWE_MASK_SQLI);

/// Methods that return their receiver's text unchanged, or cut/transform only parts of it.
fn keeps_value(method: &str) -> bool {
    matches!(
        method,
        "as_str"
            | "as_os_str"
            | "as_ref"
            | "as_deref"
            | "as_bytes"
            | "as_path"
            | "borrow"
            | "bytes"
            | "chars"
            | "clone"
            | "cloned"
            | "collect"
            | "context"
            | "display"
            | "expect"
            | "file_stem"
            | "inspect"
            | "inspect_err"
            | "into"
            | "into_boxed_str"
            | "into_bytes"
            | "into_inner"
            | "into_os_string"
            | "into_owned"
            | "into_string"
            | "map_err"
            | "ok"
            | "ok_or"
            | "ok_or_else"
            | "parent"
            | "strip_prefix"
            | "strip_suffix"
            | "take"
            | "text"
            | "to_ascii_lowercase"
            | "to_ascii_uppercase"
            | "to_lowercase"
            | "to_owned"
            | "to_path_buf"
            | "to_str"
            | "to_string"
            | "to_string_lossy"
            | "to_uppercase"
            | "to_vec"
            | "trim"
            | "trim_end"
            | "trim_end_matches"
            | "trim_matches"
            | "trim_start"
            | "trim_start_matches"
            | "unwrap"
            | "unwrap_or"
            | "unwrap_or_default"
            | "unwrap_or_else"
            | "or"
            | "or_else"
            | "with_context"
            | "with_extension"
            | "with_file_name"
    )
}

pub(super) fn is_download(callee: &str) -> bool {
    let callee: String = callee.chars().filter(|c| !c.is_whitespace()).collect();
    matches!(callee.as_str(), "reqwest::get" | "reqwest::blocking::get")
        || (callee.starts_with("reqwest::") && callee.ends_with(".send"))
}

/// Result of a call that only moves or combines values along; `None` for every other call.
pub(super) fn moved_value(
    callee: &str,
    method: &str,
    receiver: Option<&AbstractValue>,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<AbstractValue> {
    if is_download(callee) {
        return Some(AbstractValue::Tainted.with_sanitized(DOWNLOADED));
    }
    if matches!(callee, "regex::escape" | "regex_syntax::escape") {
        return args.first().map(|v| v.with_sanitized(CWE_MASK_REGEX));
    }
    if matches!(
        callee,
        "String::from"
            | "OsString::from"
            | "std::ffi::OsString::from"
            | "CString::new"
            | "std::ffi::CString::new"
            | "Cow::Borrowed"
            | "Cow::Owned"
            | "std::borrow::Cow::Borrowed"
            | "std::borrow::Cow::Owned"
            | "Box::new"
            | "Arc::new"
            | "Rc::new"
            | "Some"
            | "Ok"
            | "Url::parse"
            | "url::Url::parse"
            | "reqwest::Url::parse"
            | "Uri::from_str"
            | "http::Uri::from_str"
            | "HeaderValue::from_str"
            | "http::HeaderValue::from_str"
    ) {
        return args.first().cloned();
    }
    if let Some(recv) = receiver {
        if method == "filter" && recv.is_any_tainted() {
            if let Some(mask) = raw_args.first().and_then(|r| char_allowlist_mask(r)) {
                return Some(recv.with_sanitized(mask));
            }
            if callee.contains("canonicalize")
                && raw_args
                    .first()
                    .is_some_and(|r| rust_filter_checks_prefix(r))
            {
                return Some(recv.with_sanitized(CWE_MASK_PATH));
            }
        }
        // `base.join(user_path)`, `slice.join("/")`, `tpl.replace("{x}", user)`, `["a", b].concat()`
        if matches!(method, "join" | "replace" | "replacen" | "concat") {
            let mut acc = recv.clone();
            for a in args {
                acc = acc.join(a);
            }
            return Some(acc);
        }
        // `Option`/`Result` combinators whose receiver is already tainted keep taint.
        if matches!(
            method,
            "map" | "and_then" | "filter" | "flatten" | "collect"
        ) && recv.is_any_tainted()
        {
            return Some(recv.clone());
        }
    }
    let receiver = receiver.filter(|_| keeps_value(method))?;
    let moved = match receiver {
        AbstractValue::ConstStr(text) if method.starts_with("trim") => {
            AbstractValue::ConstStr(text.trim().to_owned())
        }
        other => other.clone(),
    };
    // The default of `unwrap_or(x)` / `or(x)` or replacement arg of `with_file_name(x)` can carry taint.
    Some(
        match args.first().filter(|_| {
            matches!(
                method,
                "unwrap_or" | "or" | "with_file_name" | "with_extension"
            )
        }) {
            Some(default) => moved.join(default),
            None => moved,
        },
    )
}

/// Checks a Rust `.chars().filter(|c| ...)` or `.chars().all(|c| ...)` closure that strictly
/// allowlists safe filename characters (alphanumeric + `-`, `_`, optional `.`), or strips both
/// path separators (`'/'` and `'\\'`), guaranteeing no directory separators (`ONE_SEGMENT`).
pub(super) fn char_allowlist_mask(raw: &str) -> Option<u32> {
    let body = raw.trim().split_once('|')?.1.split_once('|')?.1.trim();
    // Explicit separator-stripping filter: `!matches!(c, '/' | '\\' | ...)` removes both `/` and `\`
    // (`ONE_SEGMENT` only — caller must still rule out `.` / `..` before clearing `CWE_MASK_PATH`).
    if body.contains("!matches!(")
        && body.contains("'/'")
        && (body.contains("'\\\\'") || body.contains("'\\'"))
    {
        return Some(ONE_SEGMENT);
    }
    // Reject negations (denylist filters can miss separators or control chars) and separators.
    if body.contains('!') && !body.contains("matches!(") {
        return None;
    }
    if body.contains("'/'") || body.contains("'\\\\'") || body.contains("':'") {
        return None;
    }
    let has_alnum = body.contains("is_ascii_alphanumeric")
        || body.contains("is_alphanumeric")
        || body.contains("is_ascii_alphabetic")
        || body.contains("is_ascii_digit")
        || body.contains("is_ascii_hexdigit");
    if !has_alnum {
        return None;
    }
    // Verify no bare `!` outside `matches!(` (e.g. `!c.is_whitespace()`).
    let without_matches = body.replace("matches!(", "(");
    if without_matches.contains('!') {
        return None;
    }
    if body.contains("'.'") {
        Some(ONE_SEGMENT)
    } else {
        Some(CWE_MASK_PATH | ONE_SEGMENT)
    }
}

/// True when a `.filter(|p| ...)` closure chained on `canonicalize(...)` verifies `p.starts_with(base)`
/// against a non-trivial base directory (never `"/"` or `""`).
fn rust_filter_checks_prefix(raw: &str) -> bool {
    let Some((params, body)) = raw
        .trim()
        .split_once('|')
        .and_then(|(_, rest)| rest.split_once('|'))
    else {
        return false;
    };
    let param = params
        .trim()
        .trim_start_matches("mut ")
        .trim_start_matches('&')
        .trim();
    if !is_plain_ident(param) {
        return false;
    }
    let needle = format!("{param}.starts_with(");
    let Some((_, after)) = body.split_once(&needle) else {
        return false;
    };
    let arg = after.split(')').next().unwrap_or("").trim();
    !arg.is_empty() && arg != "\"/\"" && arg != "\"\"" && arg != "\"\\\\\""
}

/// Value of `format!(...)`. `args` holds the format string, then its arguments.
pub(super) fn formatted(tokens: &str, args: &[AbstractValue], env: &Env) -> AbstractValue {
    let Some((format, _)) = extract_rust_format_literal(tokens) else {
        return AbstractValue::Unknown;
    };
    let (_, captured) = parse_rust_format_placeholders(&format);
    let parts: Vec<AbstractValue> = args
        .iter()
        .skip(1)
        .cloned()
        .chain(captured.iter().map(|name| env.get_var(name)))
        .collect();
    let base = if parts.iter().any(AbstractValue::is_unprotected) {
        AbstractValue::Tainted
    } else {
        parts
            .iter()
            .fold(AbstractValue::Clean, |all, part| all.join(part))
    };
    if is_posix_single_quoted_format(&format, tokens) {
        return if base.is_any_tainted() {
            base.with_sanitized(CWE_MASK_CMDI)
        } else {
            AbstractValue::SafeFor(CWE_MASK_CMDI)
        };
    }
    if !base.is_any_tainted() {
        return base;
    }
    let mut san = 0u32;
    if has_fixed_host_format_prefix(&format) {
        san |= CWE_MASK_SSRF;
    }
    // Single-segment inputs (no `/` or `\`) wrapped with non-dot literal text in `format!`
    // (e.g. `"{}-{stem}.{ext}"`) cannot equal `.` or `..` and cannot traverse directories.
    let all_tainted_one_segment = parts
        .iter()
        .filter(|p| p.is_any_tainted())
        .all(|p| matches!(p, AbstractValue::Sanitized(m) if m & ONE_SEGMENT != 0));
    if all_tainted_one_segment && has_non_dot_filename_frame(&format) {
        san |= CWE_MASK_PATH | ONE_SEGMENT;
    }
    if san != 0 {
        base.with_sanitized(san)
    } else {
        base
    }
}

/// True when `fmt` has no path separators outside placeholders and contains at least one
/// literal non-dot character (e.g. `-`, `_`, or alphanumeric), so substituting `ONE_SEGMENT`
/// values yields a single path component that can never be `.` or `..`.
fn has_non_dot_filename_frame(fmt: &str) -> bool {
    let mut in_brace = false;
    let mut has_non_dot = false;
    let bytes = fmt.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' if i + 1 < bytes.len() && bytes[i + 1] == b'{' => i += 1,
            b'}' if i + 1 < bytes.len() && bytes[i + 1] == b'}' => i += 1,
            b'{' => in_brace = true,
            b'}' => in_brace = false,
            b if !in_brace => {
                if b == b'/' || b == b'\\' {
                    return false;
                }
                if b != b'.' && !b.is_ascii_whitespace() {
                    has_non_dot = true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    has_non_dot
}

/// True when a `format!(...)` URL template pins a fixed host before `/` (or a loopback host
/// `127.0.0.1` / `localhost` / `[::1]` before `:` or `/`), so dynamic path/port/query segments
/// cannot redirect the outbound request to an attacker-chosen host.
fn has_fixed_host_format_prefix(fmt: &str) -> bool {
    let Some(rest) = fmt
        .strip_prefix("https://")
        .or_else(|| fmt.strip_prefix("http://"))
    else {
        return false;
    };
    if rest.starts_with("127.0.0.1:")
        || rest.starts_with("127.0.0.1/")
        || rest.starts_with("localhost:")
        || rest.starts_with("localhost/")
        || rest.starts_with("[::1]:")
        || rest.starts_with("[::1]/")
    {
        return true;
    }
    let Some(slash) = rest.find('/') else {
        return false;
    };
    let host = &rest[..slash];
    !host.is_empty() && !host.contains(['{', '}', '@', ' ', '\t'])
}

/// True when every `{...}` placeholder in `format!(...)` sits inside POSIX single quotes `'...'`
/// and the call escapes single quotes via `.replace('\'', "'\\''")`.
pub(super) fn is_posix_single_quoted_format(fmt: &str, tokens: &str) -> bool {
    if !tokens.contains(".replace(") || !tokens.contains("'\\\\''") {
        return false;
    }
    let mut in_single = false;
    let mut saw_placeholder = false;
    let bytes = fmt.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => in_single = !in_single,
            b'{' if i + 1 < bytes.len() && bytes[i + 1] == b'{' => i += 1,
            b'{' => {
                if !in_single {
                    return false;
                }
                saw_placeholder = true;
            }
            _ => {}
        }
        i += 1;
    }
    saw_placeholder && !in_single
}

/// `"/srv/files"`: `Path::starts_with` compares whole steps, so no trailing slash is needed.
pub(super) fn is_fixed_folder(value: &AbstractValue) -> bool {
    matches!(value, AbstractValue::ConstStr(folder)
        if folder.len() > 1 && folder.starts_with('/') && !folder.starts_with("//")
            && !folder.contains(".."))
}

/// True when a Rust `mod_item` or `function_item` carries a `#[cfg(test)]` / `#[test]`
/// attribute (so inline unit-test modules and test functions are skipped by production SAST).
pub(super) fn is_rust_cfg_test_item(node: Node<'_>, bytes: &[u8]) -> bool {
    if !matches!(node.kind(), "mod_item" | "function_item") {
        return false;
    }
    let mut cur = node.prev_sibling();
    while let Some(prev) = cur {
        match prev.kind() {
            "attribute_item" => {
                let raw = prev.utf8_text(bytes).unwrap_or("");
                let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
                if compact.starts_with("#[cfg(test)]")
                    || compact.starts_with("#[test]")
                    || compact.contains("::test]")
                    || compact.contains("::test(")
                    || compact.starts_with("#[rstest")
                {
                    return true;
                }
            }
            "line_comment" | "block_comment" => {}
            _ => break,
        }
        cur = prev.prev_sibling();
    }
    false
}

/// Unwraps Rust `.await`, `?`, parentheses, and Result/Option error-mapping suffixes
/// (`.map_err(...)`, `.ok_or(...)`, `.ok_or_else(...)`, `.context(...)`) to reach the inner call.
fn unwrap_rust_guarded_call<'a>(mut node: Node<'a>, source: &'a str) -> Option<Node<'a>> {
    let bytes = source.as_bytes();
    for _ in 0..16 {
        match node.kind() {
            "try_expression" | "await_expression" | "parenthesized_expression" => {
                node = node.named_child(0)?;
            }
            "call_expression" => {
                let func = node.child_by_field_name("function")?;
                if func.kind() == "field_expression" {
                    let field = func
                        .child_by_field_name("field")
                        .and_then(|f| f.utf8_text(bytes).ok())
                        .unwrap_or("");
                    if matches!(
                        field,
                        "map_err"
                            | "ok_or"
                            | "ok_or_else"
                            | "context"
                            | "with_context"
                            | "unwrap_or_else"
                            | "inspect_err"
                    ) {
                        if let Some(recv) = func.child_by_field_name("value") {
                            node = recv;
                            continue;
                        }
                    }
                }
                return Some(node);
            }
            _ => return None,
        }
    }
    None
}

/// True when `func_txt` names an explicit qualified Rust SSRF / URL-pinning guard.
fn is_rust_ssrf_guard(func_txt: &str) -> bool {
    if !func_txt.contains("::") {
        return false;
    }
    let lower = func_txt.to_ascii_lowercase();
    let method = lower.rsplit("::").next().unwrap_or(&lower);
    let has_guard_crate = lower.contains("netguard") || lower.contains("ssrf");
    (has_guard_crate
        && (method.contains("check")
            || method.contains("validate")
            || method.contains("verify")
            || method.contains("pinned_client")
            || method.contains("safe_url")))
        || matches!(
            method,
            "pinned_client_builder_for" | "check_https_url" | "assert_safe_url"
        )
}

fn first_call_arg_expr<'a>(call: Node<'a>, source: &'a str) -> Option<&'a str> {
    let arg = call.child_by_field_name("arguments")?.named_child(0)?;
    let raw = arg
        .utf8_text(source.as_bytes())
        .ok()?
        .trim()
        .trim_start_matches("&mut ")
        .trim_start_matches('&')
        .trim();
    (!raw.is_empty()).then_some(raw)
}

fn is_rust_repo_lookup_call(func_txt: &str) -> bool {
    let Some((recv, method)) = func_txt.rsplit_once('.') else {
        return false;
    };
    let recv_lower = recv.to_ascii_lowercase();
    let is_store = recv_lower.contains("repo") || recv_lower.contains("store");
    let m = method.trim();
    let is_lookup_method = m == "get"
        || m.starts_with("get_")
        || m.starts_with("find_")
        || m == "find"
        || m.starts_with("load_");
    is_store && is_lookup_method
}

fn find_same_file_rust_fn<'a>(root: Node<'a>, name: &str, bytes: &[u8]) -> Option<Node<'a>> {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if is_rust_cfg_test_item(n, bytes) {
            continue;
        }
        if n.kind() == "function_item"
            && n.child_by_field_name("name")
                .and_then(|id| id.utf8_text(bytes).ok())
                .map(str::trim)
                == Some(name)
        {
            return Some(n);
        }
        let mut c = n.walk();
        for ch in n.named_children(&mut c) {
            stack.push(ch);
        }
    }
    None
}

impl<'a> PolyEvaluator<'a> {
    /// Marks URLs validated by an explicit SSRF guard whose `Err` branch exits
    /// (`if let Err(_) = otto_netguard::check_url(&url).await { return ...; }` or `...?`).
    pub(super) fn note_rust_err_exit_guards(&self, expr: Node<'a>, env: &mut Env) {
        let Some(call) = unwrap_rust_guarded_call(expr, self.source) else {
            return;
        };
        let func_txt = call
            .child_by_field_name("function")
            .map_or("", |n| self.text(n).trim());
        if is_rust_ssrf_guard(func_txt) {
            if let Some(arg) = first_call_arg_expr(call, self.source) {
                env.mark_passed_check(arg, CWE_MASK_SSRF);
                env.validated_url_vars.insert(arg.to_owned());
            }
        }
    }

    /// Applies Rust `?` (`try_expression`) guards after the expression succeeds:
    /// 1) Explicit SSRF guards (`otto_netguard::pinned_client_builder_for(&url, ...).await?`).
    /// 2) Primary-key DB/store lookups (`ctx.reviews_store.get_review(&review_id).await?` or a
    ///    same-file `load_*` helper that performs a `?`-gated repo lookup on `&id`), marking a
    ///    non-path ID variable as `LOOKED_UP` so verified DB keys do not trigger CWE-22 FPs.
    pub(super) fn note_rust_try_guards(&self, try_node: Node<'a>, env: &mut Env) {
        self.note_rust_err_exit_guards(try_node, env);
        // Rust iterator prefix confinement under `?`:
        // `roots.iter().find(|r| resolved_path.starts_with(r)).ok_or_else(...)?`
        if let Some(var) = extract_rust_find_starts_with_target(self.text(try_node)) {
            if env.normalized_vars.contains(var) {
                env.mark_checked(var, CWE_MASK_PATH);
            }
        }
        let Some(call) = unwrap_rust_guarded_call(try_node, self.source) else {
            return;
        };
        let func_txt = call
            .child_by_field_name("function")
            .map_or("", |n| self.text(n).trim());
        let direct_repo = is_rust_repo_lookup_call(func_txt);
        let helper_repo = !direct_repo
            && is_plain_ident(func_txt)
            && self.file_ctx.defined_fns.contains(func_txt)
            && self.rust_helper_checks_repo_lookup(try_node, func_txt);
        if !direct_repo && !helper_repo {
            return;
        }
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };
        let mut c = args.walk();
        for ch in args.named_children(&mut c) {
            let raw = self
                .text(ch)
                .trim()
                .trim_start_matches("&mut ")
                .trim_start_matches('&')
                .trim();
            if is_plain_ident(raw)
                && !js_url::names_a_path(raw)
                && matches!(env.get_var(raw), AbstractValue::Tainted)
            {
                env.vars.insert(raw.to_owned(), js_url::lookup_value());
            }
        }
    }

    fn rust_helper_checks_repo_lookup(&self, from: Node<'a>, name: &str) -> bool {
        let mut root = from;
        while let Some(p) = root.parent() {
            root = p;
        }
        let Some(fn_node) = find_same_file_rust_fn(root, name, self.source.as_bytes()) else {
            return false;
        };
        let body = self.text(fn_node);
        let lower = body.to_ascii_lowercase();
        (lower.contains("repo") || lower.contains("store"))
            && (body.contains(".get(") || body.contains(".get_") || body.contains(".find("))
            && body.contains('?')
    }

    /// Bounded 1-hop return-value evaluation for a same-file Rust helper function
    /// (e.g. `lookup(&ctx, &aid)` -> `LOOKED_UP`, `png_path(&ctx, &id)` -> `Sanitized(CWE_MASK_PATH)`,
    /// while `build_bad_path(name)` -> `Tainted`).
    pub(super) fn eval_same_file_rust_call(
        &self,
        call_node: Node<'a>,
        func_txt: &str,
        mname: &str,
        args: &[AbstractValue],
    ) -> Option<AbstractValue> {
        if self.lang != PolyLang::Rust
            || self.closure_depth >= 2
            || self.fn_name == mname
            || func_txt.contains(['.', ':', '>'])
            || !self.file_ctx.defined_fns.contains(mname)
            || self.file_ctx.flows.definitions.get(mname) != Some(&1)
        {
            return None;
        }
        let mut root = call_node;
        while let Some(p) = root.parent() {
            root = p;
        }
        let fn_node = find_same_file_rust_fn(root, mname, self.source.as_bytes())?;
        let params = fn_node.child_by_field_name("parameters")?;
        let body = fn_node.child_by_field_name("body")?;
        let mut sub_env = Env::default();
        let mut idx = 0usize;
        let mut pc = params.walk();
        for p in params.named_children(&mut pc) {
            if p.kind() != "parameter" {
                continue;
            }
            if let Some(pat) = p.child_by_field_name("pattern") {
                let pname = self.text(pat).trim().trim_start_matches("mut ").trim();
                if is_plain_ident(pname) {
                    if let Some(arg_val) = args.get(idx) {
                        sub_env.vars.insert(pname.to_owned(), arg_val.clone());
                    }
                }
            }
            idx += 1;
        }
        let mut sub = PolyEvaluator::new(self.lang, self.source, 0, self.file_ctx);
        sub.fn_name = mname;
        sub.fn_text = self.text(fn_node);
        sub.closure_depth = self.closure_depth + 1;
        sub.rust_crate_summaries = self.rust_crate_summaries.clone();
        sub.caller_rel = self.caller_rel;
        let tail = sub.eval_rust_block_expr(body, &mut sub_env);
        let ret = sub.rust_explicit_return(&body, &mut sub_env, tail);
        if ret.is_any_tainted()
            || ret.is_always_safe()
            || !sub.analysis.incomplete
            || (!sub.budget_exhausted
                && rust_body_returns_local_ident(body, self.source.as_bytes(), &sub_env))
        {
            Some(ret)
        } else {
            None
        }
    }

    /// Joins any non-error explicit `return <expr>;` statements inside `body` (skipping nested
    /// closures/inner functions and `return Err(...)` / `return None`) into `tail` so same-file
    /// Rust helpers never silently drop an early tainted return.
    fn rust_explicit_return(
        &mut self,
        body: &Node<'a>,
        env: &mut Env,
        mut acc: AbstractValue,
    ) -> AbstractValue {
        let mut stack = vec![*body];
        while let Some(n) = stack.pop() {
            if n.id() != body.id() && matches!(n.kind(), "closure_expression" | "function_item") {
                continue;
            }
            if n.kind() == "return_expression" {
                if let Some(expr) = n.named_child(0) {
                    let raw = self.text(expr).trim();
                    if raw == "None" || raw.starts_with("Err(") || raw.starts_with("Err (") {
                        continue;
                    }
                    let v = self.eval_expr(expr, env);
                    acc = if matches!(acc, AbstractValue::Unknown) {
                        v
                    } else {
                        acc.join(&v)
                    };
                }
                continue;
            }
            let mut c = n.walk();
            for ch in n.named_children(&mut c) {
                stack.push(ch);
            }
        }
        acc
    }

    /// True when a same-file Rust predicate `name(&canon, ...)` inspects `strip_prefix` /
    /// `starts_with` against a non-trivial base directory (e.g. `dest_dir_allowed(&canon, &home)`).
    pub(super) fn rust_helper_is_path_confiner(&self, from: Node<'a>, name: &str) -> bool {
        let mut root = from;
        while let Some(p) = root.parent() {
            root = p;
        }
        let Some(fn_node) = find_same_file_rust_fn(root, name, self.source.as_bytes()) else {
            return false;
        };
        let txt = self.text(fn_node);
        (txt.contains(".strip_prefix(") || txt.contains(".starts_with("))
            && !txt.contains(".starts_with(\"/\")")
    }

    /// True when a same-file Rust function `name(x) -> Option<...>` matches `x` against literal
    /// strings and returns `None` for `_` (compile-time allowlist lookup).
    pub(super) fn rust_helper_is_literal_option_lookup(&self, from: Node<'a>, name: &str) -> bool {
        let mut root = from;
        while let Some(p) = root.parent() {
            root = p;
        }
        let Some(fn_node) = find_same_file_rust_fn(root, name, self.source.as_bytes()) else {
            return false;
        };
        is_rust_literal_option_lookup_body(self.text(fn_node))
    }

    /// Evaluates the body of a Rust `.and_then(|x| ...)` / `.map(|x| ...)` closure argument,
    /// binding its first parameter to `recv` so `req.id.as_ref().and_then(|id| lookup(&ctx, id))`
    /// returns `LOOKED_UP` while `opt.map(|s| format!("/srv/{s}"))` preserves `Tainted`.
    pub(super) fn eval_rust_combinator_closure(
        &mut self,
        arg_list: Option<Node<'a>>,
        recv: &AbstractValue,
        env: &mut Env,
    ) -> Option<AbstractValue> {
        let closure = arg_list?.named_child(0)?;
        if closure.kind() != "closure_expression" || self.closure_depth >= 3 {
            return None;
        }
        let body = closure.child_by_field_name("body")?;
        let mut sub_env = env.clone();
        if let Some(first_p) = closure
            .child_by_field_name("parameters")
            .and_then(|params| params.named_child(0))
        {
            let pname = self
                .text(first_p)
                .split(':')
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches("mut ")
                .trim_start_matches('&')
                .trim();
            if is_plain_ident(pname) {
                sub_env.vars.insert(pname.to_owned(), recv.clone());
            }
        }
        self.closure_depth += 1;
        let val = if body.kind() == "block" {
            self.eval_rust_block_expr(body, &mut sub_env)
        } else {
            self.eval_expr(body, &mut sub_env)
        };
        self.closure_depth -= 1;
        Some(val)
    }

    /// True when the `idx`-th element of a Rust extractor type like `Path<(Id, usize)>` or
    /// `Path<u64>` is a scalar numeric/bool/UUID type that cannot carry injection payloads.
    pub(super) fn rust_extractor_elem_is_scalar(param_ty: &str, idx: usize) -> bool {
        let Some((_, inner)) = param_ty.split_once('<') else {
            return false;
        };
        let inner = inner.trim().strip_suffix('>').unwrap_or(inner).trim();
        let elem = if let Some(tup) = inner.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            tup.split(',').nth(idx).unwrap_or("").trim()
        } else if idx == 0 {
            inner
        } else {
            ""
        };
        is_safe_rust_handler_param_type(elem)
    }

    /// `warp::path::param().map(|name: String| ...)`: the filters pass request text to the closure.
    pub(super) fn seed_warp_handler(&self, closure: Node<'a>, env: &mut Env) {
        if closure.kind() != "closure_expression" {
            return;
        }
        let from_filter = closure
            .parent()
            .and_then(|arguments| arguments.parent())
            .and_then(|call| call.child_by_field_name("function"))
            .map(|callee| self.text(callee))
            .and_then(|callee| callee.rsplit_once('.'))
            .is_some_and(|(filters, method)| {
                matches!(method, "map" | "then" | "and_then")
                    && filters.trim_start().starts_with("warp::")
                    && super::frameworks::rust::is_warp_input_filter(filters)
            });
        let Some(parameters) = closure
            .child_by_field_name("parameters")
            .filter(|_| from_filter)
        else {
            return;
        };
        for parameter in parameters.named_children(&mut parameters.walk()) {
            let part = |field| {
                parameter
                    .child_by_field_name(field)
                    .map_or("", |n| self.text(n))
            };
            let text = ["String", "Bytes", "Value", "HashMap<", "Vec<"];
            if text.iter().any(|t| part("type").contains(t)) {
                let name = part("pattern").trim_start_matches("mut ").trim();
                env.vars.insert(name.to_owned(), AbstractValue::Tainted);
            }
        }
    }

    /// Rocket route handlers (`#[get("/users/<id>")]`, `#[post("/submit", data = "<body>")]`) and
    /// Axum handlers taking a `String`/`Bytes` body extractor alongside `State`/`Extension`/extractors.
    pub(super) fn seed_rust_route_handler(&self, fn_node: Node<'a>, env: &mut Env) {
        if fn_node.kind() != "function_item" {
            return;
        }
        let is_rocket_route = self.has_rust_route_attr(fn_node);
        let is_axum_file = self.source.contains("axum::") || self.source.contains("use axum");
        let Some(params) = fn_node.child_by_field_name("parameters") else {
            return;
        };
        let param_nodes: Vec<Node<'a>> = params
            .named_children(&mut params.walk())
            .filter(|n| n.kind() == "parameter")
            .collect();
        let has_axum_sibling = is_axum_file
            && param_nodes.iter().any(|p| {
                let ty = p.child_by_field_name("type").map_or("", |n| self.text(n));
                let resolved =
                    super::polyglot::resolve_rust_param_type(&self.file_ctx.rust_type_aliases, ty);
                ty.contains("State<")
                    || ty.contains("Extension<")
                    || super::frameworks::rust::is_rust_source_param(&resolved)
            });
        let registered_axum_route = is_axum_file
            && !self.fn_name.is_empty()
            && ["get(", "post(", "put(", "delete(", "patch(", "any("]
                .iter()
                .any(|m| self.source.contains(&format!("{m}{})", self.fn_name)));
        if !is_rocket_route && !has_axum_sibling && !registered_axum_route {
            return;
        }
        for p in param_nodes {
            let Some(ty_n) = p.child_by_field_name("type") else {
                continue;
            };
            let ty = self.text(ty_n).trim();
            if is_safe_rust_handler_param_type(ty) {
                continue;
            }
            let should_taint = if is_rocket_route {
                // Rocket route params are string/data types, never State/Db/Connection/Cookies.
                let simple = ty.trim_start_matches('&').trim();
                !simple.starts_with("State<")
                    && !simple.contains("::State<")
                    && !simple.contains("Pool")
                    && !simple.contains("Conn")
                    && !simple.contains("Client")
                    && !simple.contains("Database")
            } else {
                // Axum raw body extractor: `body: String` or `body: Bytes`.
                matches!(
                    ty,
                    "String" | "Bytes" | "axum::body::Bytes" | "bytes::Bytes"
                )
            };
            if !should_taint {
                continue;
            }
            if let Some(pat) = p.child_by_field_name("pattern") {
                let name = self.text(pat).trim().trim_start_matches("mut ").trim();
                if is_plain_ident(name) {
                    env.vars.insert(name.to_owned(), AbstractValue::Tainted);
                }
            }
        }
    }

    /// Preceding `#[get(...)]` / `#[post(...)]` / `#[rocket::get(...)]` attribute on a Rust `fn`.
    fn has_rust_route_attr(&self, fn_node: Node<'a>) -> bool {
        let mut cur = fn_node.prev_sibling();
        while let Some(prev) = cur {
            match prev.kind() {
                "attribute_item" => {
                    let t = self.text(prev).trim();
                    let route = [
                        "#[get(",
                        "#[post(",
                        "#[put(",
                        "#[delete(",
                        "#[patch(",
                        "#[rocket::get(",
                        "#[rocket::post(",
                        "#[rocket::put(",
                        "#[rocket::delete(",
                        "#[rocket::patch(",
                    ]
                    .iter()
                    .any(|p| t.starts_with(p));
                    if route {
                        return true;
                    }
                }
                "line_comment" | "block_comment" => {}
                _ => break,
            }
            cur = prev.prev_sibling();
        }
        false
    }

    /// Flags weak non-cryptographic PRNGs (`SmallRng`, `StdRng::seed_from_u64(const)`) when used
    /// inside a function or variable that generates a secret/token/key/nonce/salt/password.
    pub(super) fn check_rust_weak_random(&mut self, fn_node: Node<'a>) {
        if !(self.fn_text.contains("SmallRng") || self.fn_text.contains("seed_from_u64")) {
            return;
        }
        let fn_lower = self.fn_name.to_ascii_lowercase();
        let fn_is_secret = is_rust_secret_ident(&fn_lower);
        let mut stack = vec![fn_node];
        while let Some(node) = stack.pop() {
            if node.kind() == "call_expression" {
                let callee = node
                    .child_by_field_name("function")
                    .map_or("", |n| self.text(n));
                let weak_rng = callee.contains("SmallRng::")
                    || (callee.ends_with("seed_from_u64")
                        && node
                            .child_by_field_name("arguments")
                            .and_then(|a| a.named_child(0))
                            .is_some_and(|arg| arg.kind() == "integer_literal"));
                if weak_rng && (fn_is_secret || self.assigned_to_secret_ident(node, fn_node)) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line: self.line_of(node),
                        cwe: "CWE-338",
                        rule_id: "otto.verifier.rust.weak-random",
                        message: "Non-cryptographic or fixed-seed PRNG used to generate a security secret; use OsRng or rand::thread_rng().",
                    });
                }
            }
            stack.extend(node.named_children(&mut node.walk()));
        }
    }

    fn assigned_to_secret_ident(&self, node: Node<'a>, fn_node: Node<'a>) -> bool {
        let mut at = Some(node);
        while let Some(cur) = at {
            if cur.kind() == "let_declaration" {
                if let Some(pat) = cur.child_by_field_name("pattern") {
                    if is_rust_secret_ident(&self.text(pat).to_ascii_lowercase()) {
                        return true;
                    }
                }
            }
            at = cur.parent().filter(|_| cur.id() != fn_node.id());
        }
        false
    }
}

/// Extracts `<var>` from Rust `.find(|r| <var>.starts_with(r))` / `.any(|r| <var>.starts_with(r))`.
pub(super) fn extract_rust_find_starts_with_target(expr: &str) -> Option<&str> {
    let pos = expr.find(".find(").or_else(|| expr.find(".any("))?;
    let rest = &expr[pos..];
    let after_pipe = rest.split_once('|')?.1.split_once('|')?.1;
    let before_sw = after_pipe.split_once(".starts_with(")?.0.trim();
    let ident = before_sw
        .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
        .next()
        .unwrap_or("");
    is_plain_ident(ident).then_some(ident)
}

/// True when a Rust function body matches its argument against string literals and returns
/// `Some(...)` / `None` (a compile-time allowlist lookup such as `builtin_catalog_manifest`).
pub(super) fn is_rust_literal_option_lookup_body(fn_txt: &str) -> bool {
    fn_txt.contains("-> Option<")
        && fn_txt.contains("match ")
        && (fn_txt.contains("_ => None") || fn_txt.contains("_ => return None"))
        && (fn_txt.contains("=> Some(") || fn_txt.contains("\" =>"))
}

/// True when a Rust function body's tail expression is `ident`, `Ok(ident)`, or `Some(ident)`
/// where `ident` is bound in `env` to a non-tainted value (so an unrelated closure/unmodeled
/// expression elsewhere in the body does not falsely force-taint the return value).
fn rust_body_returns_local_ident(body: Node<'_>, bytes: &[u8], env: &Env) -> bool {
    let mut last = None;
    let mut c = body.walk();
    for ch in body.named_children(&mut c) {
        if !matches!(ch.kind(), "line_comment" | "block_comment") {
            last = Some(ch);
        }
    }
    let Some(tail) = last else { return false };
    let txt = tail.utf8_text(bytes).unwrap_or("").trim();
    let ident = txt
        .strip_prefix("Ok(")
        .or_else(|| txt.strip_prefix("Some("))
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(txt)
        .trim();
    is_plain_ident(ident) && env.vars.get(ident).is_some_and(|v| !v.is_any_tainted())
}

fn is_safe_rust_handler_param_type(ty: &str) -> bool {
    let t = ty.trim().trim_start_matches('&').trim();
    matches!(
        t,
        "i8" | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
            | "bool"
            | "Uuid"
            | "uuid::Uuid"
    )
}

fn is_rust_secret_ident(lower: &str) -> bool {
    let about = ["count", "len", "size", "index", "test", "mock", "dummy"]
        .iter()
        .any(|w| lower.contains(w));
    if about {
        return false;
    }
    [
        "token",
        "secret",
        "password",
        "passwd",
        "nonce",
        "salt",
        "otp",
        "api_key",
        "apikey",
        "session_id",
        "csrf",
        "reset_code",
        "auth_key",
        "signing_key",
    ]
    .iter()
    .any(|w| lower.contains(w))
}
