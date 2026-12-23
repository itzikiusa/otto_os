//! How Rust values keep or lose their taint: conversions, `format!`, downloaded text and warp
//! handler parameters.

use super::eval::{
    AbstractValue, Env, CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_SQLI,
    CWE_MASK_SSRF,
};
use super::polyglot::PolyEvaluator;
use super::polyglot_detectors::{extract_rust_format_literal, parse_rust_format_placeholders};
use tree_sitter::Node;

/// Text from another server: input for commands, code and SQL. Saving it or showing it is normal.
const DOWNLOADED: u32 =
    (CWE_MASK_ALL_INJECTION | CWE_MASK_SSRF) & !(CWE_MASK_CMDI | CWE_MASK_CODE | CWE_MASK_SQLI);

/// Methods that return their receiver's text unchanged, or cut only its ends.
fn keeps_value(method: &str) -> bool {
    matches!(
        method,
        "as_str"
            | "as_ref"
            | "as_deref"
            | "as_bytes"
            | "as_path"
            | "borrow"
            | "bytes"
            | "clone"
            | "cloned"
            | "expect"
            | "into"
            | "into_boxed_str"
            | "into_bytes"
            | "into_owned"
            | "into_string"
            | "ok"
            | "text"
            | "to_owned"
            | "to_path_buf"
            | "to_string"
            | "to_vec"
            | "trim"
            | "trim_end"
            | "trim_start"
            | "unwrap"
            | "unwrap_or"
            | "unwrap_or_default"
    )
}

pub(super) fn is_download(callee: &str) -> bool {
    let callee: String = callee.chars().filter(|c| !c.is_whitespace()).collect();
    matches!(callee.as_str(), "reqwest::get" | "reqwest::blocking::get")
        || (callee.starts_with("reqwest::") && callee.ends_with(".send"))
}

/// Result of a call that only moves a value along; `None` for every other call.
pub(super) fn moved_value(
    callee: &str,
    method: &str,
    receiver: Option<&AbstractValue>,
    args: &[AbstractValue],
) -> Option<AbstractValue> {
    if is_download(callee) {
        return Some(AbstractValue::Tainted.with_sanitized(DOWNLOADED));
    }
    if matches!(callee, "String::from" | "Some" | "Ok") {
        return args.first().cloned();
    }
    let receiver = receiver.filter(|_| keeps_value(method))?;
    let moved = match receiver {
        AbstractValue::ConstStr(text) if method.starts_with("trim") => {
            AbstractValue::ConstStr(text.trim().to_owned())
        }
        other => other.clone(),
    };
    // The default of `unwrap_or(x)` can be the result too.
    Some(match args.first().filter(|_| method == "unwrap_or") {
        Some(default) => moved.join(default),
        None => moved,
    })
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
}
