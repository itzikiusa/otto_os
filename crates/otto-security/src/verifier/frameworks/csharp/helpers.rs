//! Shared text, receiver, type, and argument inspection helpers for the C# / .NET catalog.

use crate::verifier::eval::{cwe_to_mask, AbstractValue};
use crate::verifier::frameworks::{contains_any, FrameworkSinkHit, SinkArgScope};

/// Non-SQL connections/sessions/executors that must not be treated as Dapper/ADO/ORM SQL sinks.
pub(super) const NON_SQL_RECVS: &[&str] = &[
    "redis",
    "mongo",
    "http",
    "ws",
    "hub",
    "signalr",
    "ssh",
    "tcp",
    "udp",
    "grpc",
    "rabbit",
    "kafka",
    "amqp",
    "user",
    "auth",
    "web",
    "asp",
    "elastic",
    "cosmos",
    "mediator",
    "polly",
    "policy",
    "pipeline",
    "hangfire",
    "quartz",
    "couchbase",
    "cassandra",
    "cql",
    "neo4j",
    "cypher",
    "raven",
    "litedb",
    "dynamo",
    "jint",
    "jsengine",
    "v8",
    "script",
    "lua",
];

/// Strips a trailing balanced generic argument list (`Query<User>` -> `Query`).
fn strip_generic(s: &str) -> &str {
    let t = s.trim();
    if !t.ends_with('>') {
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

/// Simple method name without generic arguments.
pub(super) fn base_method(mname: &str) -> &str {
    strip_generic(mname)
}

/// Byte index of the last top-level member separator (`.` / `?.`) outside brackets/strings.
fn last_separator(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut last = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\\' {
                i += 1;
            } else if b == b'"' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'(' | b'[' | b'<' | b'{' => depth += 1,
                b')' | b']' | b'>' | b'}' => depth -= 1,
                b'.' if depth == 0 => last = Some(i),
                _ => {}
            }
        }
        i += 1;
    }
    last
}

/// Receiver expression of a call (`Request.Query.Get` -> `Request.Query`), `""` when bare.
pub(super) fn receiver(func_txt: &str) -> &str {
    let f = strip_generic(func_txt.trim());
    let f = f.strip_prefix("new ").unwrap_or(f).trim();
    match last_separator(f) {
        Some(i) => f[..i].trim_end_matches(['?', '!']).trim(),
        None => "",
    }
}

/// Last member segment of an expression with index/call/null-forgiving suffixes removed.
pub(super) fn last_segment(expr: &str) -> &str {
    let e = expr.trim();
    let seg = match last_separator(e) {
        Some(i) => &e[i + 1..],
        None => e,
    };
    let seg = seg.split(['[', '(']).next().unwrap_or(seg);
    strip_generic(
        seg.trim_end_matches(['?', '!'])
            .trim()
            .trim_start_matches('@'),
    )
}

/// Simple type name of an object-creation callee (`new System.Data.SqlClient.SqlCommand`).
fn simple_type(func_txt: &str) -> &str {
    let f = func_txt.trim();
    let f = f.strip_prefix("new ").unwrap_or(f).trim();
    last_segment(f)
}

pub(super) fn is_ctor_of(func_txt: &str, mname: &str, types: &[&str]) -> bool {
    let ty = simple_type(func_txt);
    let ty = if ty.is_empty() {
        base_method(mname)
    } else {
        ty
    };
    types.contains(&ty) && (ty == base_method(mname) || func_txt.trim_start().starts_with("new "))
}

/// Bare controller/endpoint helper call (`Redirect(url)`, `this.Content(...)`, `Results.X`).
pub(super) fn is_result_helper_receiver(recv: &str) -> bool {
    matches!(
        recv,
        "" | "this" | "base" | "Results" | "TypedResults" | "Controller" | "ControllerBase"
    )
}

pub(super) fn is_response_receiver(recv: &str) -> bool {
    let seg = last_segment(recv);
    seg == "Response" || seg == "response" || seg == "res" || seg == "resp"
}

pub(super) fn is_request_object(seg: &str) -> bool {
    let lower = seg.to_ascii_lowercase();
    lower.ends_with("request") || lower == "req"
}

pub(super) fn lower_contains_any(s: &str, needles: &[&str]) -> bool {
    let lower = s.to_ascii_lowercase();
    needles.iter().any(|n| lower.contains(n))
}

pub(super) fn type_or_recv_is(recv_type: Option<&str>, recv: &str, names: &[&str]) -> bool {
    if let Some(t) = recv_type {
        let t = strip_generic(t.rsplit('.').next().unwrap_or(t));
        if names.contains(&t) {
            return true;
        }
    }
    let lower = recv.to_ascii_lowercase();
    names
        .iter()
        .any(|n| recv.contains(n) || lower.contains(&n.to_ascii_lowercase()))
}

/// Constant-string view of argument `idx` (folded value first, raw literal text second).
pub(super) fn arg_text_contains(
    args: &[AbstractValue],
    raw_args: &[&str],
    idx: usize,
    needles: &[&str],
) -> bool {
    if let Some(AbstractValue::ConstStr(s)) = args.get(idx) {
        if lower_contains_any(s, needles) {
            return true;
        }
    }
    raw_args
        .get(idx)
        .is_some_and(|r| lower_contains_any(r, needles))
}

pub(super) fn raw_any_contains(raw_args: &[&str], needles: &[&str]) -> bool {
    raw_args.iter().any(|r| contains_any(r, needles))
}

/// `$"..."` / `$@"..."` / `@$"..."` interpolated literal (EF converts it to parameters).
pub(super) fn is_interpolated_literal(raw: Option<&&str>) -> bool {
    raw.is_some_and(|r| {
        let t = r.trim();
        t.starts_with("$\"") || t.starts_with("$@\"") || t.starts_with("@$\"")
    })
}

/// `api/items/{id}`, `/v1/find?q=`: the client puts its own server in front. The first folder is
/// fixed, so nothing behind it can name another server.
fn is_relative_address(text: &str) -> bool {
    let fixed = text.split(['{', '"']).next().unwrap_or("");
    let fixed = fixed.strip_prefix('/').unwrap_or(fixed);
    fixed.find('/').is_some_and(|at| at > 0) && !fixed.contains([':', '\\'])
}

/// True when the raw URL expression starts with a fixed `http://host/` or `https://host/`
/// prefix (or `string.Format("https://host/...", ...)`) — dynamic path/query segments on a
/// compile-time-constant host are not SSRF.
pub(super) fn is_fixed_host_url(raw: Option<&&str>) -> bool {
    let Some(r) = raw else {
        return false;
    };
    let mut t = r.trim();
    while let Some(inner) = t
        .strip_prefix("new Uri(")
        .or_else(|| t.strip_prefix("new System.Uri("))
        .or_else(|| t.strip_prefix("string.Format("))
        .or_else(|| t.strip_prefix("String.Format("))
    {
        t = inner.trim_start();
    }
    let t = t.trim_start_matches(['$', '@']);
    let Some(after_quote) = t.strip_prefix('"') else {
        return false;
    };
    let rest = after_quote
        .strip_prefix("https://")
        .or_else(|| after_quote.strip_prefix("http://"));
    let Some(rest) = rest else {
        return is_relative_address(after_quote);
    };
    let Some(slash) = rest.find('/') else {
        return false;
    };
    let host = &rest[..slash];
    !host.is_empty() && !host.contains(['{', '}', '"', '+', '@', ' ', '\t'])
}

/// True when receiver/type is an actual .NET HTTP client (`HttpClient`, `WebClient`, `RestClient`),
/// never an arbitrary typed API client such as `orderClient` or `userClient`.
pub(super) fn is_http_client_receiver(recv_type: Option<&str>, recv: &str) -> bool {
    if type_or_recv_is(
        recv_type,
        recv,
        &[
            "HttpClient",
            "WebClient",
            "RestClient",
            "IHttpClientFactory",
            "FlurlClient",
            "IFlurlClient",
            "FlurlRequest",
            "IFlurlRequest",
        ],
    ) {
        return true;
    }
    let seg_l = last_segment(recv)
        .trim_start_matches('_')
        .to_ascii_lowercase();
    matches!(
        seg_l.as_str(),
        "http"
            | "httpclient"
            | "http_client"
            | "webclient"
            | "web_client"
            | "restclient"
            | "rest_client"
            | "flurlclient"
            | "flurl_client"
            | "flurlrequest"
            | "flurlreq"
            | "flurl_req"
            | "flurl"
            | "wc"
    )
}

pub(super) fn split_top_level_segments(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = first_top_level_separator(rest) {
        out.push(&rest[..i]);
        rest = &rest[i + 1..];
    }
    out.push(rest);
    out.into_iter()
        .map(|p| p.trim_end_matches('?'))
        .filter(|p| !p.is_empty())
        .collect()
}

fn first_top_level_separator(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_str = false;
    let mut prev = 0u8;
    for (i, b) in s.bytes().enumerate() {
        if in_str {
            if b == b'"' && prev != b'\\' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'(' | b'[' | b'<' => depth += 1,
                b')' | b']' | b'>' => depth -= 1,
                b'.' if depth == 0 => return Some(i),
                _ => {}
            }
        }
        prev = b;
    }
    None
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
