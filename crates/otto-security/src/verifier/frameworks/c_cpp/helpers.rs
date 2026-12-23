//! Shared pure text/argument helpers for the C / C++ framework catalog.

use crate::verifier::eval::{cwe_to_mask, AbstractValue};
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

/// Splits a callee into `(receiver, name)` at the last top-level `.`, `->` or `::`.
pub(crate) fn split_callee(func_txt: &str) -> (&str, &str) {
    let f = strip_template(func_txt.trim());
    let bytes = f.as_bytes();
    let mut depth = 0i32;
    let mut cut: Option<(usize, usize)> = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'<' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'>' if i > 0 && bytes[i - 1] == b'-' => {
                if depth == 0 {
                    cut = Some((i - 1, i + 1));
                }
            }
            b'>' => depth -= 1,
            b'.' if depth == 0 => cut = Some((i, i + 1)),
            b':' if depth == 0 && bytes.get(i + 1) == Some(&b':') => {
                cut = Some((i, i + 2));
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    match cut {
        Some((s, e)) => (f[..s].trim(), f[e..].trim()),
        None => ("", f),
    }
}

/// Strips a trailing balanced template argument list (`add<Http::Header::Location>` -> `add`).
pub(super) fn strip_template(s: &str) -> &str {
    let t = s.trim();
    if !t.ends_with('>') || t.ends_with("->") {
        return t;
    }
    let mut depth = 0i32;
    for (i, ch) in t.char_indices().rev() {
        match ch {
            '>' => depth += 1,
            '<' => {
                depth -= 1;
                if depth == 0 {
                    return t[..i].trim_end();
                }
            }
            _ => {}
        }
    }
    t
}

/// Name of a free (non-member) function call: `system`, `::system`, `std::system`.
pub(crate) fn free_name(func_txt: &str) -> Option<&str> {
    let f = func_txt.trim();
    let f = f.strip_prefix("::").unwrap_or(f);
    let f = f.strip_prefix("std::").unwrap_or(f);
    if f.contains('.') || f.contains("->") || f.contains("::") || f.is_empty() {
        None
    } else {
        Some(f)
    }
}

/// Last identifier segment of a receiver expression (`req.url_params` -> `url_params`).
pub(super) fn last_seg(recv: &str) -> &str {
    let (_, name) = split_callee(recv);
    let name = name.split(['(', '[']).next().unwrap_or(name);
    name.trim_start_matches(['*', '&']).trim()
}

pub(super) fn is_request_ident(seg: &str) -> bool {
    let l = seg.trim_start_matches(['*', '&', '_']).to_ascii_lowercase();
    let l = l.trim_end_matches('_');
    l == "req" || l == "request" || l.ends_with("request") || l.ends_with("_req")
}

pub(super) fn is_response_ident(seg: &str) -> bool {
    let l = seg.trim_start_matches(['*', '&', '_']).to_ascii_lowercase();
    let l = l.trim_end_matches('_');
    matches!(l, "res" | "resp" | "rsp" | "rep" | "response" | "reply") || l.ends_with("response")
}

pub(super) fn lower_has(s: &str, needles: &[&str]) -> bool {
    let l = s.to_ascii_lowercase();
    needles.iter().any(|n| l.contains(n))
}

pub(super) fn arg_count(args: &[AbstractValue], raw_args: &[&str]) -> usize {
    args.len().max(raw_args.len())
}

/// Folded constant or raw text of argument `idx` contains (case-insensitive) one of `needles`.
pub(super) fn arg_has(
    args: &[AbstractValue],
    raw_args: &[&str],
    idx: usize,
    needles: &[&str],
) -> bool {
    match args.get(idx) {
        Some(AbstractValue::ConstStr(s)) if lower_has(s, needles) => return true,
        Some(AbstractValue::ConstBool(b))
            if needles.contains(&if *b { "true" } else { "false" }) =>
        {
            return true;
        }
        _ => {}
    }
    raw_args.get(idx).is_some_and(|r| lower_has(r, needles))
}

pub(super) fn any_arg_from_has(
    args: &[AbstractValue],
    raw_args: &[&str],
    from: usize,
    needles: &[&str],
) -> bool {
    (from..arg_count(args, raw_args)).any(|i| arg_has(args, raw_args, i, needles))
}

/// A `printf`-family format literal with no `%s` / `%ls` / `%[` conversion cannot overflow from
/// attacker text (numeric conversions are bounded); `None` when the format is not a literal.
pub(super) fn format_has_string_conversion(raw_fmt: Option<&&str>) -> Option<bool> {
    let fmt = raw_fmt?.trim();
    if !(fmt.starts_with('"') || fmt.starts_with("L\"")) {
        return None;
    }
    let bytes = fmt.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let mut j = i + 1;
            while j < bytes.len()
                && (bytes[j].is_ascii_digit() || b"-+ #.*lhzjt".contains(&bytes[j]))
            {
                j += 1;
            }
            if j < bytes.len() && matches!(bytes[j], b's' | b'S' | b'[') {
                return Some(true);
            }
            i = j;
        }
        i += 1;
    }
    Some(false)
}

/// A `scanf`-family format containing a width-less `%s` / `%[` conversion (always overflowable).
pub(super) fn has_unbounded_scan(raw_fmt: Option<&&str>) -> bool {
    let Some(fmt) = raw_fmt else { return false };
    let bytes = fmt.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'%' {
            let next = bytes[i + 1];
            if next == b'%' {
                i += 2;
                continue;
            }
            if matches!(next, b's' | b'[') {
                return true;
            }
            if next == b'l' && bytes.get(i + 2).is_some_and(|b| matches!(b, b's' | b'[')) {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Extracts the top-level template argument from `foo<T>` (returns `None` when absent).
pub(super) fn extract_template_arg(s: &str) -> Option<&str> {
    let t = s.trim();
    if !t.ends_with('>') || t.ends_with("->") {
        return None;
    }
    let mut depth = 0i32;
    for (i, ch) in t.char_indices().rev() {
        match ch {
            '>' => depth += 1,
            '<' => {
                depth -= 1;
                if depth == 0 {
                    return Some(t[i + 1..t.len() - 1].trim());
                }
            }
            _ => {}
        }
    }
    None
}

/// True when `ty` is an explicitly numeric or boolean C/C++ scalar type (never `string`).
pub(crate) fn is_numeric_cpp_type(ty: &str) -> bool {
    let norm: String = ty
        .split_whitespace()
        .filter(|tok| !matches!(*tok, "const" | "volatile"))
        .collect::<Vec<_>>()
        .join(" ");
    let base = norm.strip_prefix("std::").unwrap_or(&norm);
    matches!(
        base,
        "int"
            | "long"
            | "long long"
            | "short"
            | "unsigned"
            | "unsigned int"
            | "unsigned long"
            | "unsigned long long"
            | "unsigned short"
            | "signed"
            | "signed int"
            | "signed long"
            | "signed long long"
            | "signed short"
            | "size_t"
            | "ssize_t"
            | "ptrdiff_t"
            | "int8_t"
            | "int16_t"
            | "int32_t"
            | "int64_t"
            | "uint8_t"
            | "uint16_t"
            | "uint32_t"
            | "uint64_t"
            | "float"
            | "double"
            | "long double"
            | "bool"
    )
}

/// True when `recv_seg` is a libpqxx transaction/work receiver (never `ctx` or `context`).
pub(super) fn is_pqxx_tx_receiver(recv_seg: &str) -> bool {
    let l = recv_seg
        .trim_start_matches(['*', '&', '_'])
        .trim_end_matches('_')
        .to_ascii_lowercase();
    matches!(l.as_str(), "tx" | "txn" | "ntx" | "nontx" | "work")
        || l.ends_with("_tx")
        || l.ends_with("_txn")
        || l.contains("txn")
        || l.contains("transaction")
        || l.contains("pqxx")
        || l.contains("conn")
}

/// True when a C/C++ URL expression starts with a compile-time-constant `http://host/` or
/// `https://host/` prefix (including `cpr::Url{"https://host/..."}`, `cpr::Url{std::string("...")}`,
/// and `QUrl("https://host/...")`) so dynamic path/query segments appended after `/` cannot
/// redirect the target host (not SSRF).
pub(super) fn is_fixed_host_c_url(raw: Option<&&str>) -> bool {
    let Some(r) = raw else {
        return false;
    };
    let mut t = r.trim();
    const WRAPPERS: &[&str] = &[
        "cpr::Url{",
        "cpr::Url(",
        "QUrl(",
        "std::string(",
        "std::string{",
        "QString(",
        "QStringLiteral(",
        "QLatin1String(",
    ];
    loop {
        let mut stripped = false;
        for wrapper in WRAPPERS {
            if let Some(inner) = t.strip_prefix(wrapper) {
                t = inner.trim_start();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    let Some(after_quote) = t.strip_prefix('"') else {
        return false;
    };
    let rest = after_quote
        .strip_prefix("https://")
        .or_else(|| after_quote.strip_prefix("http://"));
    let Some(rest) = rest else {
        return false;
    };
    let Some(slash) = rest.find('/') else {
        return false;
    };
    let host = &rest[..slash];
    !host.is_empty() && !host.contains(['%', '"', '+', '@', ' ', '\t', '{', '}'])
}

/// True when an argument to a C API (`curl_easy_setopt`) is EITHER a pure single closed string
/// literal `"http(s)://host/..."` (no `+` pointer arithmetic!) OR explicitly wrapped in a C++
/// string type (`std::string(...)`, `QString(...)`, `QStringLiteral(...)`).
/// In pure C, `"https://api.example.com/v1/" + offset` is `const char*` pointer arithmetic and
/// MUST NOT be treated as a fixed-host string concatenation!
pub(super) fn is_fixed_host_c_api_url(raw: Option<&&str>) -> bool {
    let Some(r) = raw else {
        return false;
    };
    let t = r.trim();
    let cpp_wrapped = t.starts_with("std::string(")
        || t.starts_with("std::string{")
        || t.starts_with("(std::string(")
        || t.starts_with("(std::string{")
        || t.starts_with("QString(")
        || t.starts_with("QStringLiteral(")
        || t.starts_with("QLatin1String(");
    if cpp_wrapped {
        let stripped = t.strip_prefix('(').unwrap_or(t);
        return is_fixed_host_c_url(Some(&stripped));
    }
    // Pure single C string literal with no trailing operators (`+`, `-`, etc.).
    let Some(inner) = t.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return false;
    };
    // Ensure there are no unescaped interior quotes (which would indicate `"a" + "b"` or concat).
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'"' {
            return false;
        }
        i += 1;
    }
    is_fixed_host_c_url(Some(&t))
}

/// True when a `cpr::Get`/`Post`/etc. call targets only fixed-host URLs (at any argument position)
/// and does not pass an attacker-controlled `cpr::Proxies` option.
pub(super) fn is_cpr_fixed_host_call(raw_args: &[&str]) -> bool {
    if raw_args.is_empty() || raw_args.iter().any(|a| a.contains("cpr::Proxies")) {
        return false;
    }
    let mut saw_url_wrapper = false;
    for a in raw_args {
        let t = a.trim();
        if t.starts_with("cpr::Url{") || t.starts_with("cpr::Url(") {
            saw_url_wrapper = true;
            if !is_fixed_host_c_url(Some(a)) {
                return false;
            }
        }
    }
    if saw_url_wrapper {
        return true;
    }
    is_fixed_host_c_url(raw_args.first())
}

pub(super) fn hit(
    cwe: &'static str,
    rule_id: &'static str,
    message: &'static str,
    scope: SinkArgScope,
) -> Option<FrameworkSinkHit> {
    Some(FrameworkSinkHit {
        cwe,
        mask: cwe_to_mask(cwe),
        rule_id,
        message,
        scope,
    })
}
