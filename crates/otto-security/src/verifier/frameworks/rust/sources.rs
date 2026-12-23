//! Rust untrusted input sources across Axum, Actix-web, Ntex, Rocket, Warp, Poem, Salvo, Tide,
//! Hyper, Rouille, Gotham, Tonic, Volo, Viz, Pavex, Dropshot, Trillium, Thruster, Iron, Nickel.
//!
//! `std::env::var`, `std::env::args`, and `dotenvy::var` are NEVER attacker-tainted sources here.

use super::{call_segments, normalize, resolve, root_ident, split_callee, tail_segment};

/// Extractor types whose value is attacker-controlled ONLY when generic (`Path<T>` is an Axum
/// extractor; a bare `&Path` is `std::path::Path` and is NOT a source).
const GENERIC_EXTRACTORS: &[&str] = &[
    "Query",
    "Path",
    "Form",
    "Json",
    "TypedHeader",
    "Xml",
    "MultipartForm",
    "QsQuery",
    "Params",
    // Pavex & Dropshot typed extractors
    "QueryParams",
    "PathParams",
    "JsonBody",
    "UrlEncodedBody",
    "TypedBody",
];

/// Wrappers whose inner type decides (`Valid<Json<T>>`, `Option<Query<T>>`).
const EXTRACTOR_WRAPPERS: &[&str] = &[
    "Valid",
    "Validated",
    "Garde",
    "WithRejection",
    "Option",
    "Result",
];

/// Request objects / raw extractors that are attacker-controlled without generics.
const RAW_EXTRACTORS: &[&str] = &[
    "RawQuery",
    "RawForm",
    "RawPathParams",
    "HeaderMap",
    "Multipart",
    "OriginalUri",
    "Uri",
    "CookieJar",
    "PrivateCookieJar",
    "SignedCookieJar",
    "Host",
    "Request",
    "HttpRequest",
    "ServiceRequest",
    "RawStr",
    "Payload",
    // Pavex, Dropshot, Trillium
    "RawIncomingBody",
    "RequestHead",
    "UntypedBody",
    "MultipartBody",
    "BasicContext",
];

const REQUEST_ROOTS: &[&str] = &["req", "request", "http_req", "hreq", "sreq", "rq", "rqctx"];

/// Request accessor segments (Actix, Ntex, Poem, Salvo, Tide, Hyper, Rouille, Tonic, Volo,
/// Viz, Dropshot, Iron, Nickel).
const REQUEST_ACCESSORS: &[&str] = &[
    "query_string",
    "match_info",
    "headers",
    "header",
    "get_header",
    "uri",
    "url",
    "path",
    "query",
    "queries",
    "param",
    "params",
    "form",
    "form_data",
    "cookie",
    "cookies",
    "body",
    "into_body",
    "take_body",
    "body_string",
    "body_json",
    "body_form",
    "body_bytes",
    "get_param",
    "parse_json",
    "parse_form",
    "parse_queries",
    "parse_body",
    "payload",
    "extract",
    "data",
    // Tonic / Volo gRPC
    "into_inner",
    "get_ref",
    "get_mut",
    "metadata",
    // Viz / Nickel / Dropshot
    "json",
    "json_as",
    "form_body",
    "text",
    "request",
];

/// Handler parameter TYPE sources across Axum, Actix-web, Ntex, Rocket, Poem, Salvo, Tide,
/// Hyper, Rouille, Tonic, Volo, Viz, Pavex, Dropshot, Trillium, Thruster, and Iron.
/// `State<T>`, `Extension<T>`, `Data<T>`, `ConnectInfo<T>`, and `&Path` are NOT sources.
pub(crate) fn is_rust_source_param(param_type: &str) -> bool {
    let mut t = param_type.trim().trim_start_matches('&').trim_start();
    if let Some(rest) = t.strip_prefix('\'') {
        t = rest.split_once(' ').map_or("", |(_, r)| r).trim_start();
    }
    if let Some(rest) = t.strip_prefix("mut ") {
        t = rest.trim_start();
    }
    let (head, inner) = match t.split_once('<') {
        Some((h, rest)) => (
            h.trim(),
            Some(rest.rsplit_once('>').map_or(rest, |(i, _)| i)),
        ),
        None => (t, None),
    };
    let name = head.rsplit("::").next().unwrap_or(head);
    if head.contains("reqwest::") || head.contains("ureq::") || head.contains("nyquest::") {
        return false;
    }
    if EXTRACTOR_WRAPPERS.contains(&name) {
        return inner.is_some_and(is_rust_source_param);
    }
    if GENERIC_EXTRACTORS.contains(&name) {
        return inner.is_some();
    }
    if name == "Bytes" {
        return head.contains("web::") || head.contains("body::");
    }
    // Trillium `trillium::Conn` (qualified so DB `Conn` is never mistaken for an HTTP source).
    if name == "Conn" {
        return head.contains("trillium::");
    }
    // Thruster `thruster::Context` (qualified so generic `Context` is never a source).
    if name == "Context" {
        return head.contains("thruster::");
    }
    RAW_EXTRACTORS.contains(&name)
}

const WARP_FILTERS: &[&str] = &[
    "warp::query",
    "warp::path::param",
    "warp::path::tail",
    "warp::path::full",
    "warp::header",
    "warp::body::json",
    "warp::body::form",
    "warp::body::bytes",
    "warp::body::stream",
    "warp::cookie",
    "warp::filters::query",
    "warp::filters::header",
    "warp::filters::body",
    "warp::filters::cookie",
];

/// A warp filter chain that extracts part of the request.
pub(crate) fn is_warp_input_filter(chain: &str) -> bool {
    let chain = normalize(chain);
    WARP_FILTERS.iter().any(|filter| chain.contains(filter))
}

/// Call-expression sources: request accessors (Actix, Ntex, Poem, Salvo, Tide, Hyper, Rouille,
/// Tonic, Volo, Viz, Dropshot, Trillium, Thruster, Iron, Nickel), Warp filters, Gotham
/// extractors, Rocket cookie jars, multipart. Never `std::env::var` / `env::args`.
pub(crate) fn is_rust_source_call(func_txt: &str, mname: &str) -> bool {
    let f = normalize(func_txt);
    let mname = resolve(&f, mname);
    if WARP_FILTERS.iter().any(|p| f.starts_with(p))
        || f.starts_with("rouille::input::")
        || f == "post_input"
    {
        return true;
    }
    let (recv, _) = split_callee(&f);
    // Gotham `QueryStringExtractor::take_from(&mut state)`.
    if matches!(
        mname,
        "take_from" | "borrow_from" | "try_take_from" | "try_borrow_from"
    ) {
        let t = tail_segment(recv);
        return t.ends_with("Extractor") || matches!(t, "Body" | "HeaderMap" | "Uri");
    }
    let root = root_ident(&f);
    if REQUEST_ROOTS.contains(&root)
        && call_segments(&f)
            .skip(1)
            .any(|s| REQUEST_ACCESSORS.contains(&s))
    {
        return true;
    }
    // Trillium `conn.querystring()`, `conn.request_headers()`, `conn.request_body_string()`,
    // `conn.take_request_body()`, `conn.param(...)`.
    if root == "conn"
        && matches!(
            mname,
            "querystring"
                | "request_headers"
                | "request_body_string"
                | "take_request_body"
                | "param"
        )
    {
        return true;
    }
    // Thruster `context.body_string()`, `context.query_params()`, `context.params()`.
    if matches!(root, "context" | "thruster_ctx")
        && matches!(mname, "body_string" | "query_params" | "params")
    {
        return true;
    }
    // Tonic `metadata.get(...)` / `metadata.get_bin(...)`.
    if root == "metadata" && matches!(mname, "get" | "get_bin" | "get_all" | "get_all_bin") {
        return true;
    }
    // Rocket cookie jars.
    if matches!(root, "cookies" | "jar" | "cookie_jar")
        && matches!(mname, "get" | "get_private" | "get_pending")
    {
        return true;
    }
    // Multipart uploads.
    matches!(root, "multipart" | "field")
        && matches!(
            mname,
            "next_field" | "text" | "bytes" | "chunk" | "file_name" | "content_type"
        )
}
