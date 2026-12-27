//! Response bodies a browser never renders as HTML, tracked per response variable.

use super::eval::{AbstractValue, Env};
use super::polyglot_detectors::is_plain_ident;

/// Content types whose body cannot run script. Anything unknown counts as HTML.
pub(super) fn is_plain_type(value: &str) -> bool {
    let v = value.to_ascii_lowercase();
    let v = v.split(';').next().unwrap_or("").trim();
    matches!(
        v,
        "json"
            | "txt"
            | "text"
            | "text/plain"
            | "text/csv"
            | "text/css"
            | "text/event-stream"
            | "application/json"
            | "application/octet-stream"
            | "application/pdf"
            | "application/zip"
            | "image/png"
            | "image/jpeg"
            | "image/gif"
    ) || (v.starts_with("application/") && v.ends_with("+json"))
}

/// The `Content-Type` entry of an inline header object: `{'Content-Type': 'text/plain'}`.
fn header_object_type(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    if !raw.trim_start().starts_with('{') {
        return None;
    }
    let (_, rest) = lower.split_once("content-type")?;
    let rest = rest.trim_start_matches(['"', '\'', '`']).trim_start();
    let value = rest.strip_prefix(':')?.trim_start();
    let quote = value.chars().next()?;
    if !matches!(quote, '"' | '\'' | '`') {
        return Some(String::new());
    }
    Some(value[1..].split(quote).next().unwrap_or("").to_owned())
}

fn value_is_plain(value: Option<&AbstractValue>, raw: Option<&&str>) -> bool {
    match value {
        Some(AbstractValue::ConstStr(v)) => is_plain_type(v),
        _ => raw.is_some_and(|r| {
            matches!(
                r.trim().rsplit('.').next().unwrap_or(""),
                "TEXT_PLAIN" | "TEXT_PLAIN_VALUE" | "APPLICATION_JSON" | "APPLICATION_JSON_VALUE"
            )
        }),
    }
}

/// Whether this call sets a response's content type, and if so whether the type is a plain one.
fn content_type_set(method: &str, args: &[AbstractValue], raw: &[&str]) -> Option<bool> {
    match method {
        "setContentType" | "SetContentType" | "contentType" | "type" if args.len() == 1 => {
            Some(value_is_plain(args.first(), raw.first()))
        }
        "setHeader" | "addHeader" | "header" | "headers" | "set" | "Set" | "Add" | "Header"
        | "writeHead" => {
            if let Some(object) = raw.iter().find_map(|r| header_object_type(r)) {
                return Some(is_plain_type(&object));
            }
            match args.first() {
                Some(AbstractValue::ConstStr(name))
                    if name.eq_ignore_ascii_case("content-type") =>
                {
                    Some(value_is_plain(args.get(1), raw.get(1)))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn root(expr: &str) -> Option<&str> {
    let t = expr.trim().trim_start_matches(['&', '*', '(']);
    let end = t.find(['.', '(', '[', ')', ' ']).unwrap_or(t.len());
    Some(&t[..end]).filter(|r| is_plain_ident(r) && !matches!(*r, "this" | "self"))
}

pub(super) fn note_content_type_set(
    plain_responses: &mut std::collections::HashSet<String>,
    callee: &str,
    method: &str,
    args: &[AbstractValue],
    raw: &[&str],
) {
    let (Some(plain), Some(name)) = (content_type_set(method, args, raw), root(callee)) else {
        return;
    };
    if plain {
        plain_responses.insert(name.to_owned());
    } else {
        plain_responses.remove(name);
    }
}

pub(super) fn is_plain_response_set(
    plain_responses: &std::collections::HashSet<String>,
    expr: &str,
) -> bool {
    root(expr).is_some_and(|name| plain_responses.contains(name))
}

impl Env {
    /// Records `w.Header().Set("Content-Type", …)`, `res.type('json')`, `resp.setContentType(…)`.
    pub(super) fn note_content_type(
        &mut self,
        callee: &str,
        method: &str,
        args: &[AbstractValue],
        raw: &[&str],
    ) {
        note_content_type_set(&mut self.plain_responses, callee, method, args, raw);
    }

    pub(super) fn is_plain_response(&self, expr: &str) -> bool {
        is_plain_response_set(&self.plain_responses, expr)
    }

    /// `name = rhs`: a writer taken from a plain response is plain too.
    pub(super) fn note_response_alias(&mut self, name: &str, rhs: &str) {
        let rhs = rhs.trim();
        let plain = (rhs.ends_with(".getWriter()") || rhs.ends_with(".getOutputStream()"))
            && self.is_plain_response(rhs);
        if plain {
            self.plain_responses.insert(name.to_owned());
        } else {
            self.plain_responses.remove(name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_plain_types_count() {
        for plain in ["text/plain; charset=utf-8", "application/hal+json", "json"] {
            assert!(is_plain_type(plain), "{plain}");
        }
        for html in [
            "text/html",
            "image/svg+xml",
            "application/xhtml+xml",
            "",
            "*/*",
        ] {
            assert!(!is_plain_type(html), "{html}");
        }
        assert_eq!(
            header_object_type("{'Content-Type': 'text/plain'}").as_deref(),
            Some("text/plain")
        );
        assert_eq!(
            header_object_type("{'Content-Type': kind()}").as_deref(),
            Some("")
        );
        assert_eq!(header_object_type("{'X-Id': 'a'}"), None);
    }
}
