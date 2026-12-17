//! Untrusted HTTP / CGI / RPC / WebSocket source detection for C and C++ libraries.

use super::helpers::{
    free_name, is_request_ident, last_seg, lower_has, split_callee, strip_template,
};

/// CGI request variables (RFC 3875) carrying attacker-controlled request data.
const CGI_REQUEST_VARS: &[&str] = &[
    "QUERY_STRING",
    "PATH_INFO",
    "PATH_TRANSLATED",
    "REQUEST_URI",
    "SCRIPT_URL",
    "CONTENT_TYPE",
];

/// Request accessor methods (Crow, cpp-httplib, Drogon, Oat++, Pistache, Beast, QtHttpServer,
/// uWebSockets, Poco, Seastar, CppCMS, Cutelyst, RESTinio, Userver, cinatra, wfrest, served,
/// restbed, cpprestsdk, ngrest, libhttpserver, TreeFrog, bRPC, tRPC-C++, Simple-Web-Server).
const REQUEST_SOURCE_METHODS: &[&str] = &[
    // cpp-httplib / cinatra / served / restbed / Seastar / libhttpserver / Simple-Web-Server
    "get_param_value",
    "get_param_values",
    "get_header_value",
    "get_file_value",
    "get_query_value",
    "get_query_param",
    "get_path_param",
    "get_query_parameter",
    "get_path_parameter",
    "get_header",
    "get_multipart_field_name",
    "get_arg",
    "get_arg_flat",
    "get_path",
    "get_content",
    "get_cookie",
    "parse_query_string",
    // Drogon / Oat++ / uWebSockets / Poco / Cutelyst / ngrest / TreeFrog
    "getParameter",
    "getParameters",
    "getOptionalParameter",
    "getHeader",
    "getHeaders",
    "getCookie",
    "getCookies",
    "getBody",
    "getQuery",
    "getPath",
    "getJsonObject",
    "getQueryParameter",
    "getQueryParameters",
    "getPathVariable",
    "getPathTail",
    "readBodyToString",
    "getURI",
    "getUrl",
    "getUri",
    "queryParam",
    "bodyParam",
    "formItemValue",
    // Userver / Apache bRPC / tRPC-C++
    "GetArg",
    "GetHeader",
    "GetCookie",
    "GetPathArg",
    "RequestBody",
    "GetQuery",
    "GetQueryParameter",
    "GetContent",
    // Boost.Beast / Pistache / QtHttpServer / wfrest / RESTinio / CppCMS / cpprestsdk / bRPC
    "target",
    "body",
    "param",
    "query",
    "default_query",
    "resource",
    "header",
    "headers",
    "cookie",
    "cookies",
    "url",
    "uri",
    "value",
    "queryItemValue",
    "at",
    "find",
    "get",
    "post",
    "getenv",
    "http_cookie",
    "request_uri",
    "extract_string",
    "extract_utf8string",
];

/// Request sub-collections whose element accessors return attacker data (`req.url_params.get`).
const REQUEST_COLLECTIONS: &[&str] = &[
    "url_params",
    "query",
    "headers",
    "cookies",
    "params",
    "form",
    "url",
    "body",
    "files",
];

/// Non-data accessors on a request or request collection.
const NON_DATA_METHODS: &[&str] = &[
    "has",
    "has_param",
    "has_header",
    "count",
    "size",
    "empty",
    "contains",
    "hasQueryItem",
    "isEmpty",
    "keys",
];

/// True when a call returns attacker-controlled HTTP/CGI/RPC request data. `getenv` is a source
/// ONLY for CGI request variables (`QUERY_STRING`, `HTTP_*`, ...), never for `HOME`/`PATH`/config.
pub(crate) fn is_c_source_call(func_txt: &str, mname: &str, raw_args: &[&str]) -> bool {
    if let Some(name) = free_name(func_txt) {
        return is_c_free_source(name, raw_args);
    }
    let (recv, name) = split_callee(func_txt);
    let m = if mname.is_empty() {
        name
    } else {
        strip_template(mname)
    };
    if NON_DATA_METHODS.contains(&m) {
        return false;
    }
    if is_request_ident(last_seg(recv)) && REQUEST_SOURCE_METHODS.contains(&m) {
        return true;
    }
    if is_framework_specific_cpp_source(recv, m) {
        return true;
    }
    // `req.url_params.get("x")` (Crow), `request.query().get("x")` (Pistache),
    // `request.query().queryItemValue("x")` (QtHttpServer).
    let (outer, coll) = split_callee(recv);
    let coll = coll.split('(').next().unwrap_or(coll);
    REQUEST_COLLECTIONS.contains(&coll) && is_request_ident(last_seg(outer))
}

fn is_c_free_source(name: &str, raw_args: &[&str]) -> bool {
    match name {
        // libc / Win32 / FastCGI
        "gets" | "_getws" | "FCGI_gets" | "FCGI_fgets" => true,
        // CGI / FastCGI env vars (RFC 3875 only)
        "getenv" | "secure_getenv" | "_wgetenv" | "FCGX_GetParam" => {
            raw_args.first().is_some_and(|r| is_cgi_request_var(r))
        }
        // libmicrohttpd
        "MHD_lookup_connection_value" => true,
        // CivetWeb & Mongoose
        "mg_get_header"
        | "mg_get_request_info"
        | "mg_get_var"
        | "mg_get_var2"
        | "mg_get_cookie"
        | "mg_http_get_var"
        | "mg_http_get_header" => true,
        // libevent evhttp
        "evhttp_request_get_uri" | "evhttp_find_header" | "evhttp_parse_query_str" => true,
        // Kore
        "http_argument_get_string" | "http_request_header" | "http_request_cookie" => true,
        // Ulfius (only on request parameter maps or JSON body)
        "u_map_get" | "u_map_get_case" => raw_args.first().is_some_and(|r| {
            lower_has(
                r,
                &["req", "map_url", "map_header", "map_post", "map_cookie"],
            )
        }),
        "ulfius_get_json_body_request" => true,
        // H2O
        "h2o_find_header" => true,
        // facil.io
        "fio_http_header_find" | "http_parse_query" => true,
        // libonion
        "onion_request_get_query"
        | "onion_request_get_post"
        | "onion_request_get_header"
        | "onion_request_get_cookie" => true,
        // libwebsockets
        "lws_hdr_copy" | "lws_hdr_copy_fragment" | "lws_get_urlarg_by_name" => true,
        // Lwan
        "lwan_request_get_query_param"
        | "lwan_request_get_post_param"
        | "lwan_request_get_cookie"
        | "lwan_request_get_header" => true,
        // picohttpparser & llhttp
        "phr_parse_request" | "phr_parse_headers" | "llhttp_execute" => true,
        _ => false,
    }
}

fn is_framework_specific_cpp_source(recv: &str, m: &str) -> bool {
    let recv_l = last_seg(recv).to_ascii_lowercase();
    // Poco `HTMLForm form(request); form.get("x")`.
    if matches!(m, "get" | "getValue")
        && (recv_l == "form" || recv_l.ends_with("_form") || recv_l.ends_with("htmlform"))
    {
        return true;
    }
    // gRPC C++ `ServerContext::client_metadata()`.
    if m == "client_metadata" && !recv.is_empty() {
        return true;
    }
    // Meta Proxygen `HTTPMessage` (`headers->getQueryParam`, `getSingleOrEmpty`, `getPath`, `getURL`).
    if matches!(
        m,
        "getQueryParam" | "getQueryParamRaw" | "getSingleOrEmpty" | "getPath" | "getURL"
    ) && matches!(
        recv_l.as_str(),
        "headers" | "hdrs" | "msg" | "message" | "http_msg"
    ) {
        return true;
    }
    // RESTinio `restinio::parse_query(req->header().query())`.
    if m == "parse_query" && recv.contains("restinio") {
        return true;
    }
    false
}

fn is_cgi_request_var(raw: &str) -> bool {
    let name = raw.trim().trim_start_matches('L').trim_matches('"');
    CGI_REQUEST_VARS.contains(&name) || name.starts_with("HTTP_")
}
