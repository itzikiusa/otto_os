//! C++ web frameworks, RPC clients/servers, and template engine sinks.
//!
//! Covers: Crow, Drogon, Oat++, cpp-httplib, Pistache, uWebSockets, Boost.Beast, Poco::Net,
//! Wt (Witty), Seastar, Meta Proxygen, gRPC C++, Apache Thrift, Cap'n Proto (safe reader vs
//! EzRpcClient SSRF), CppCMS, Cutelyst, RESTinio, Userver, cinatra, wfrest / Sogou Workflow,
//! ngrest, served, restbed, cpprestsdk (Casablanca), inja, mstch, Kainjow/Mustache,
//! Jinja2Cpp, and ctemplate.

use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::helpers::{
    any_arg_from_has, arg_count, arg_has, hit, is_request_ident, is_response_ident, last_seg,
    lower_has, strip_template,
};

/// Dispatcher for C++ web, RPC, and template sinks.
pub(super) fn match_cpp_web(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    match_cpp_http_responses(func_txt, recv, m, args, raw_args)
        .or_else(|| match_cpp_http_rpc_clients(func_txt, recv, m, args, raw_args))
        .or_else(|| match_cpp_templates(func_txt, recv, m, args, raw_args))
}

/// Server-side HTTP response XSS, open-redirect, and file-serve sinks.
fn match_cpp_http_responses(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const XSS: &str = "otto.verifier.cpp.xss";
    const REDIRECT: &str = "otto.verifier.cpp.open-redirect";
    const PATH: &str = "otto.verifier.cpp.path-traversal";
    let html = [
        "text/html",
        "ct_text_html",
        "html)",
        "application/xhtml",
        "req_content_type::html",
        "\"html\"",
    ];
    let f = strip_template(func_txt.trim());
    let seg = last_seg(recv);
    let n = arg_count(args, raw_args);
    let resp = is_response_ident(seg);

    // Wt `WText(user, Wt::TextFormat::UnsafeXHTML)` (default Plain/XHTML is safe -> None).
    if matches!(f, "WText" | "Wt::WText") && any_arg_from_has(args, raw_args, 1, &["unsafexhtml"]) {
        return hit(
            "CWE-79",
            XSS,
            "Tainted HTML rendered via Wt::WText with TextFormat::UnsafeXHTML.",
            SinkArgScope::Index(0),
        );
    }
    // Crow `crow::response(html)` / `crow::response(200, html)` (safe when JSON/plain content-type).
    if f == "crow::response"
        && n >= 1
        && !any_arg_from_has(args, raw_args, 0, &["application/json", "text/plain"])
    {
        let scope = if n == 1 {
            SinkArgScope::Index(0)
        } else {
            SinkArgScope::Last
        };
        return hit(
            "CWE-79",
            XSS,
            "Tainted body returned via Crow crow::response.",
            scope,
        );
    }
    if n == 0 {
        return None;
    }
    match m {
        "set_redirect" | "redirect_perm" | "moved" | "moved_perm" | "set_redirect_header"
            if resp =>
        {
            hit(
                "CWE-601",
                REDIRECT,
                "Tainted URL reaches an HTTP redirect.",
                SinkArgScope::Index(0),
            )
        }
        "redirect"
            if resp
                || recv.ends_with("WApplication")
                || matches!(seg, "app" | "wapp" | "application") =>
        {
            hit(
                "CWE-601",
                REDIRECT,
                "Tainted URL reaches an HTTP/Wt redirect.",
                SinkArgScope::Index(0),
            )
        }
        "newRedirectionResponse" if recv.ends_with("HttpResponse") => hit(
            "CWE-601",
            REDIRECT,
            "Tainted URL reaches Drogon HttpResponse::newRedirectionResponse.",
            SinkArgScope::Index(0),
        ),
        "set_header"
        | "add_header"
        | "addHeader"
        | "putHeader"
        | "setHeader"
        | "putHeaderIfNotExists"
        | "writeHeader"
        | "append_header"
        | "header"
            if (resp || lower_has(seg, &["builder", "headers"]))
                && arg_has(args, raw_args, 0, &["location"]) =>
        {
            hit(
                "CWE-601",
                REDIRECT,
                "Tainted Location header set on a C++ HTTP response.",
                SinkArgScope::Index(1),
            )
        }
        // Boost.Beast `res.set(http::field::location, url)` / Proxygen `HTTPHeaders::set(HTTP_HEADER_LOCATION, u)`.
        "set"
            if (resp || lower_has(seg, &["headers", "hdrs"]))
                && arg_has(args, raw_args, 0, &["location"]) =>
        {
            hit(
                "CWE-601",
                REDIRECT,
                "Tainted Location header set on a Boost.Beast/Proxygen response.",
                SinkArgScope::Index(1),
            )
        }
        "add" if func_txt.contains("Header::Location") => hit(
            "CWE-601",
            REDIRECT,
            "Tainted Location header added to Pistache response.",
            SinkArgScope::Index(0),
        ),
        // cpp-httplib
        "set_content" if resp && any_arg_from_has(args, raw_args, 1, &html) => hit(
            "CWE-79",
            XSS,
            "Tainted body served as text/html (cpp-httplib set_content).",
            SinkArgScope::Index(0),
        ),
        // cinatra `res.set_status_and_content(status_type::ok, body, req_content_type::html)`
        "set_status_and_content" if resp && any_arg_from_has(args, raw_args, 2, &html) => hit(
            "CWE-79",
            XSS,
            "Tainted body served as HTML (cinatra set_status_and_content).",
            SinkArgScope::Index(1),
        ),
        // Seastar `rep->write_body("html", body)`
        "write_body" if resp && arg_has(args, raw_args, 0, &html) => hit(
            "CWE-79",
            XSS,
            "Tainted HTML body written to Seastar reply.",
            SinkArgScope::Index(1),
        ),
        // Drogon / Cutelyst / RESTinio / served / wfrest
        "setBody" | "set_body" | "Html" if resp => hit(
            "CWE-79",
            XSS,
            "Tainted body set on an HTTP response.",
            SinkArgScope::Index(0),
        ),
        // uWebSockets `res->end(body)` / `res->write(body)` / `res->tryEnd(body)` and Crow `res.write(body)`
        "end" | "tryEnd" if resp && func_txt.contains("->") => hit(
            "CWE-79",
            XSS,
            "Tainted body written to a uWebSockets HTTP response.",
            SinkArgScope::Index(0),
        ),
        "write" if resp && (func_txt.contains("->") || (func_txt.contains('.') && n == 1)) => hit(
            "CWE-79",
            XSS,
            "Tainted body written to a uWebSockets/Crow HTTP response.",
            SinkArgScope::Index(0),
        ),
        // Pistache `response.send(Http::Code::Ok, body, MIME(Text, Html))`
        "send" if resp && any_arg_from_has(args, raw_args, 2, &html) => hit(
            "CWE-79",
            XSS,
            "Tainted body served as text/html (Pistache ResponseWriter::send).",
            SinkArgScope::Index(1),
        ),
        // cpprestsdk `request.reply(status_codes::OK, body, "text/html")`
        "reply" if is_request_ident(seg) && any_arg_from_has(args, raw_args, 2, &html) => hit(
            "CWE-79",
            XSS,
            "Tainted HTML body returned via cpprestsdk request.reply.",
            SinkArgScope::Index(1),
        ),
        // Oat++ `createResponse(Status::CODE_200, body)`
        "createResponse"
            if recv.is_empty() || recv == "this" || recv.ends_with("ResponseFactory") =>
        {
            hit(
                "CWE-79",
                XSS,
                "Tainted body returned via Oat++ createResponse.",
                SinkArgScope::Index(1),
            )
        }
        // wfrest `resp->File(path)`
        "File" if resp => hit(
            "CWE-22",
            PATH,
            "Tainted file path served via wfrest resp->File.",
            SinkArgScope::Index(0),
        ),
        _ => None,
    }
}

/// C++ HTTP / RPC outbound clients (SSRF): Poco::Net, httplib::Client, gRPC, Thrift,
/// Cap'n Proto, Seastar, Userver, cinatra, wfrest/Sogou Workflow, ngrest, restbed, cpprestsdk.
fn match_cpp_http_rpc_clients(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const SSRF: &str = "otto.verifier.cpp.ssrf";
    let f = strip_template(func_txt.trim());
    let seg = last_seg(recv);
    if arg_count(args, raw_args) == 0 {
        return None;
    }
    if matches!(
        f,
        "Poco::Net::HTTPClientSession"
            | "HTTPClientSession"
            | "Poco::Net::HTTPSClientSession"
            | "httplib::Client"
            | "httplib::SSLClient"
    ) {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted host reaches Poco/httplib HTTP client.",
            SinkArgScope::All,
        );
    }
    if matches!(
        f,
        "web::http::client::http_client"
            | "http_client"
            | "TSocket"
            | "apache::thrift::transport::TSocket"
            | "THttpClient"
            | "apache::thrift::transport::THttpClient"
            | "capnp::EzRpcClient"
            | "EzRpcClient"
    ) {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted endpoint reaches cpprestsdk/Thrift/Cap'n Proto client.",
            SinkArgScope::Index(0),
        );
    }
    match m {
        "CreateChannel" | "CreateCustomChannel" if recv.contains("grpc") => hit(
            "CWE-918",
            SSRF,
            "Tainted target URI reaches gRPC C++ CreateChannel.",
            SinkArgScope::Index(0),
        ),
        "make_request" if lower_has(recv, &["http", "client", "seastar"]) => hit(
            "CWE-918",
            SSRF,
            "Tainted request reaches Seastar HTTP client.",
            SinkArgScope::All,
        ),
        // Userver `http_client.CreateRequest().url(target)`
        "url" if lower_has(recv, &["createrequest", "http_req", "req_builder"]) => hit(
            "CWE-918",
            SSRF,
            "Tainted URL reaches Userver HTTP client.",
            SinkArgScope::Index(0),
        ),
        // cinatra `coro_http_client::async_get` / `get` / `post`
        "async_get" | "async_post" | "get" | "post"
            if lower_has(seg, &["coro_http", "http_client", "httpclient"]) =>
        {
            hit(
                "CWE-918",
                SSRF,
                "Tainted URL reaches cinatra/HTTP client.",
                SinkArgScope::Index(0),
            )
        }
        // Sogou Workflow / wfrest
        "create_http_task" | "create_mysql_task" | "create_redis_task"
            if recv.ends_with("WFTaskFactory") =>
        {
            hit(
                "CWE-918",
                SSRF,
                "Tainted URL reaches Sogou Workflow WFTaskFactory.",
                SinkArgScope::Index(0),
            )
        }
        // ngrest `ngrest::HttpClient::send`
        "send" if recv.contains("HttpClient") || lower_has(seg, &["httpclient", "http_client"]) => {
            hit(
                "CWE-918",
                SSRF,
                "Tainted URL reaches ngrest/HTTP client send.",
                SinkArgScope::Index(0),
            )
        }
        // restbed `restbed::Http::sync` / `async`
        "sync" | "async" if recv == "restbed::Http" || recv == "Http" => hit(
            "CWE-918",
            SSRF,
            "Tainted request reaches restbed::Http client.",
            SinkArgScope::Index(0),
        ),
        _ => None,
    }
}

/// C++ template engine SSTI and template-file traversal sinks:
/// Crow Mustache, inja, mstch, Kainjow/Mustache, Jinja2Cpp, ctemplate.
fn match_cpp_templates(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const SSTI: &str = "otto.verifier.cpp.ssti";
    const PATH: &str = "otto.verifier.cpp.path-traversal";
    let f = strip_template(func_txt.trim());
    let seg = last_seg(recv);
    if arg_count(args, raw_args) == 0 {
        return None;
    }
    if matches!(f, "kainjow::mustache::mustache" | "mustache::mustache") {
        return hit(
            "CWE-94",
            SSTI,
            "Tainted template string passed to Kainjow/Mustache.",
            SinkArgScope::Index(0),
        );
    }
    match m {
        "compile" if recv.contains("mustache") => hit(
            "CWE-94",
            SSTI,
            "Tainted template string compiled by Crow Mustache.",
            SinkArgScope::Index(0),
        ),
        // inja (`env.render(tpl, data)` / `inja::render(tpl, data)`) & mstch (`mstch::render(tpl, ctx)`)
        "render"
            if recv == "inja"
                || recv == "mstch"
                || lower_has(seg, &["inja", "env", "mustache", "mstch"]) =>
        {
            hit(
                "CWE-94",
                SSTI,
                "Tainted template string rendered by inja/mstch/Mustache.",
                SinkArgScope::Index(0),
            )
        }
        "parse_template" | "render_file" if recv == "inja" || lower_has(seg, &["inja", "env"]) => {
            hit(
                "CWE-22",
                PATH,
                "Tainted template path loaded by inja.",
                SinkArgScope::Index(0),
            )
        }
        // Jinja2Cpp `tpl.Load(src)` / `tpl.LoadFromFile(path)`
        "Load" if lower_has(seg, &["tpl", "template", "jinja"]) => hit(
            "CWE-94",
            SSTI,
            "Tainted template string loaded into Jinja2Cpp.",
            SinkArgScope::Index(0),
        ),
        "LoadFromFile" if lower_has(seg, &["tpl", "template", "jinja"]) => hit(
            "CWE-22",
            PATH,
            "Tainted template path loaded into Jinja2Cpp.",
            SinkArgScope::Index(0),
        ),
        // ctemplate
        "ExpandTemplate" | "GetTemplate" if recv.contains("ctemplate") => hit(
            "CWE-22",
            PATH,
            "Tainted template filename loaded by ctemplate.",
            SinkArgScope::Index(0),
        ),
        "StringToTemplateCache" if recv.contains("ctemplate") => hit(
            "CWE-94",
            SSTI,
            "Tainted template content registered in ctemplate cache.",
            SinkArgScope::Index(1),
        ),
        _ => None,
    }
}
