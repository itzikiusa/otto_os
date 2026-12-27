//! How Rust values keep or lose their taint: conversions, `format!`, downloaded text and warp
//! handler parameters.

use super::eval::{
    AbstractValue, Env, SinkObservation, CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CODE,
    CWE_MASK_REGEX, CWE_MASK_SQLI, CWE_MASK_SSRF,
};
use super::polyglot::PolyEvaluator;
use super::polyglot_detectors::{
    extract_rust_format_literal, is_plain_ident, parse_rust_format_placeholders,
};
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
            | "clone"
            | "cloned"
            | "display"
            | "expect"
            | "into"
            | "into_boxed_str"
            | "into_bytes"
            | "into_inner"
            | "into_os_string"
            | "into_owned"
            | "into_string"
            | "ok"
            | "strip_prefix"
            | "strip_suffix"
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
    if parts.iter().any(AbstractValue::is_unprotected) {
        return AbstractValue::Tainted;
    }
    parts
        .iter()
        .fold(AbstractValue::Clean, |all, part| all.join(part))
}

/// `"/srv/files"`: `Path::starts_with` compares whole steps, so no trailing slash is needed.
pub(super) fn is_fixed_folder(value: &AbstractValue) -> bool {
    matches!(value, AbstractValue::ConstStr(folder)
        if folder.len() > 1 && folder.starts_with('/') && !folder.starts_with("//")
            && !folder.contains(".."))
}

impl<'a> PolyEvaluator<'a> {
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
                ty.contains("State<")
                    || ty.contains("Extension<")
                    || super::frameworks::rust::is_rust_source_param(ty)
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
