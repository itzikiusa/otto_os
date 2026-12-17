//! Web server, router, HTTP client, WebSocket, and HTML/template sinks for Zig.

use super::analyzer::{is_http_client_recv, is_req_recv, is_resp_recv, Mk, Sel, ZigSink};
use super::scanner::{field_value, CallSite};

/// Matches std.http, Zap, http.zig, Jetzig, Zzz, Tokamak, Apple Pie, Zinc, Ox, zhttp, routerz,
/// hzzp, zhp, zwsgi, zmpl, zine, mustache-zig, zig-curl, zfetch, zig-fetch, zig-network,
/// websocket.zig, and std.net sinks.
pub(super) fn match_web_sink(
    site: &CallSite,
    recv: &str,
    method: &str,
    html: bool,
    mk: &Mk<'_>,
) -> Option<ZigSink> {
    const XSS: &str = "otto.verifier.zig.xss";
    const REDIR: &str = "otto.verifier.zig.open-redirect";
    const SSRF: &str = "otto.verifier.zig.ssrf";
    const PATH: &str = "otto.verifier.zig.path-traversal";
    let client = is_http_client_recv(recv);
    let lower = recv.to_ascii_lowercase();
    match method {
        "sendBody" => mk(
            "CWE-79",
            XSS,
            "Tainted value sent as a raw Zap response body.",
            Sel::Index(0),
            true,
        ),
        "sendFile" | "serveFile" => mk(
            "CWE-22",
            PATH,
            "Tainted path reaches Zig HTTP file response.",
            Sel::Index(0),
            true,
        ),
        "file" if recv == "ctx" || is_resp_recv(recv) => mk(
            "CWE-22",
            PATH,
            "Tainted path reaches Zinc/router file response.",
            Sel::Index(0),
            true,
        ),
        "redirectTo" => mk(
            "CWE-601",
            REDIR,
            "Tainted URL reaches Zap redirectTo.",
            Sel::Index(0),
            true,
        ),
        "redirect" if is_req_recv(recv) => mk(
            "CWE-601",
            REDIR,
            "Tainted URL reaches Jetzig request.redirect.",
            Sel::Index(0),
            true,
        ),
        "redirect" if recv == "ctx" || is_resp_recv(recv) => mk(
            "CWE-601",
            REDIR,
            "Tainted URL reaches Zig framework redirect.",
            Sel::All,
            true,
        ),
        "setBody" | "writeBody" if is_resp_recv(recv) => mk(
            "CWE-79",
            XSS,
            "Tainted body set on a Zig HTTP response.",
            Sel::Index(0),
            true,
        ),
        "writeHtml" | "sendHtml" if recv == "ctx" || is_resp_recv(recv) => mk(
            "CWE-79",
            XSS,
            "Tainted HTML written to zhttp/routerz/zwsgi response.",
            Sel::All,
            true,
        ),
        "rawHtml" | "raw"
            if lower.contains("zmpl") || lower.contains("zine") || lower.contains("superhtml") =>
        {
            mk(
                "CWE-79",
                XSS,
                "Tainted data marked raw HTML in zmpl/zine template.",
                Sel::Index(0),
                true,
            )
        }
        "respond" if is_req_recv(recv) => mk(
            "CWE-79",
            XSS,
            "Tainted content served via std.http.Server respond as HTML.",
            Sel::Index(0),
            html,
        ),
        "respond" if recv == "ctx" => mk(
            "CWE-79",
            XSS,
            "Tainted body served via Zzz ctx.respond as HTML.",
            Sel::Field("body"),
            html,
        ),
        "html" if recv == "ctx" || is_resp_recv(recv) => mk(
            "CWE-79",
            XSS,
            "Tainted HTML rendered via Zinc/Tokamak/Ox html().",
            Sel::All,
            true,
        ),
        "writeAll" | "print" if recv.ends_with(".writer()") && is_resp_recv(recv) => mk(
            "CWE-79",
            XSS,
            "Tainted value written to an HTTP response writer.",
            Sel::All,
            true,
        ),
        "header" | "writeHeaderValue"
            if (is_resp_recv(recv) || lower.contains("hzzp"))
                && site
                    .args
                    .first()
                    .is_some_and(|a| a.to_ascii_lowercase().contains("location")) =>
        {
            mk(
                "CWE-601",
                REDIR,
                "Tainted Location header set on a Zig HTTP response.",
                Sel::Index(1),
                true,
            )
        }
        "fetch" if client || recv == "zfetch" => {
            let joined = site.args.join(", ");
            let sel = if field_value(&joined, "location").is_some() {
                Sel::Field("location")
            } else if field_value(&joined, "url").is_some() {
                Sel::Field("url")
            } else {
                Sel::Index(0)
            };
            mk(
                "CWE-918",
                SSRF,
                "Tainted URL reaches Zig HTTP client fetch.",
                sel,
                true,
            )
        }
        "open" | "request" if client || recv == "fetch" => {
            let idx = usize::from(site.args.len() >= 2);
            mk(
                "CWE-918",
                SSRF,
                "Tainted URI reaches Zig HTTP client open/request.",
                Sel::Index(idx),
                true,
            )
        }
        "get" | "post" | "put" | "delete" if matches!(recv, "curl" | "fetch" | "zfetch") => mk(
            "CWE-918",
            SSRF,
            "Tainted URL reaches curl/fetch HTTP request.",
            Sel::SqlArg,
            true,
        ),
        "init" if recv.ends_with("zfetch.Request") => mk(
            "CWE-918",
            SSRF,
            "Tainted URL reaches zfetch.Request.init.",
            Sel::SqlArg,
            true,
        ),
        "setUrl" => mk(
            "CWE-918",
            SSRF,
            "Tainted URL reaches curl easy.setUrl.",
            Sel::Index(0),
            true,
        ),
        "tcpConnectToHost" | "getAddressList" if recv.ends_with("net") => mk(
            "CWE-918",
            SSRF,
            "Tainted host reaches std.net outbound connection/DNS lookup.",
            Sel::SqlArg,
            true,
        ),
        "resolveIp" | "parseIpAndPort" if recv.ends_with("Address") => mk(
            "CWE-918",
            SSRF,
            "Tainted host reaches std.net.Address resolution.",
            Sel::Index(0),
            true,
        ),
        "connectToHost" if lower.contains("network") => mk(
            "CWE-918",
            SSRF,
            "Tainted host reaches zig-network connectToHost.",
            Sel::SqlArg,
            true,
        ),
        "connect"
            if lower.contains("ws")
                || lower.contains("websocket")
                || lower.contains("mqtt")
                || lower.contains("amqp")
                || lower.contains("nats")
                || lower.contains("zmq") =>
        {
            mk(
                "CWE-918",
                SSRF,
                "Tainted URL/host reaches outbound broker/WebSocket connect.",
                Sel::SqlArg,
                true,
            )
        }
        "mosquitto_connect"
        | "amqp_tcp_socket_open"
        | "zmq_connect"
        | "rd_kafka_brokers_add"
        | "memcached_connect" => mk(
            "CWE-918",
            SSRF,
            "Tainted host/broker address reaches C broker/cache client connect.",
            Sel::Index(1),
            true,
        ),
        "rd_kafka_conf_set"
            if site.args.get(1).is_some_and(|a| {
                a.contains("ssl.endpoint.identification.algorithm")
                    || a.contains("enable.ssl.certificate.verification")
            }) && site
                .args
                .get(2)
                .is_some_and(|a| a.contains("none") || a.contains("false")) =>
        {
            mk(
                "CWE-295",
                "otto.verifier.zig.tls-skip-verify",
                "zig-kafka disables TLS certificate/hostname verification.",
                Sel::Unconditional,
                true,
            )
        }
        _ => None,
    }
}
