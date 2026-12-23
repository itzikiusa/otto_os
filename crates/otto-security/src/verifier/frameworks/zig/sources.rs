//! Zig untrusted sources, pure stdlib propagators, and CWE-typed sanitizers.

use super::super::super::eval::{
    CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CRLF, CWE_MASK_LDAPI, CWE_MASK_SQLI,
    CWE_MASK_XSS,
};
use super::scanner::{find_token, is_ident_char};

/// Request receivers whose accessor members return attacker-controlled data.
pub(super) const REQ_RECVS: &[&str] = &[
    "req",
    "request",
    "r",
    "ctx.request",
    "ctx.req",
    "context.request",
    "self.request",
];

/// Request accessor members across std.http, Zap, http.zig, Jetzig, Zzz, Tokamak, Apple Pie,
/// Ox, zhttp, routerz, zhp, zwsgi, hzzp.
pub(super) const REQ_MEMBERS: &[&str] = &[
    "query",
    "queryParams",
    "param",
    "params",
    "header",
    "headers",
    "body",
    "json",
    "jsonValue",
    "jsonObject",
    "formData",
    "multiFormData",
    "url",
    "uri",
    "path",
    "target",
    "head",
    "getParamStr",
    "getParamSlice",
    "getParam",
    "getHeader",
    "getCookieStr",
    "getCookie",
    "cookies",
    "iterateHeaders",
    "readerExpectContinue",
    "getQuery",
    "getQueryParam",
    "environ",
    "readBody",
    "bodySlice",
];

/// Zinc / Zzz / routerz context accessors (`ctx.getQuery("q")`, `ctx.params.get("id")`).
pub(super) const CTX_MEMBERS: &[&str] = &[
    "getQuery",
    "getQueryString",
    "getParam",
    "getHeader",
    "queries",
    "params",
    "queryString",
    "param",
    "query",
];

/// WebSocket / gRPC / HTTP parser message sources (`ws.readMessage()`, `call.metadata`, `parser.next()`).
const EXTRA_SOURCE_CALLS: &[&str] = &[
    "ws.readMessage",
    "ws.clientMessage",
    "call.metadata",
    "call.request",
    "call.getMetadata",
    "hzzp_parser.next",
    "parser.nextHeader",
    "c.gets",
    "FCGI_gets",
];

const CGI_VARS: &[&str] = &[
    "\"QUERY_STRING\"",
    "\"PATH_INFO\"",
    "\"REQUEST_URI\"",
    "\"HTTP_COOKIE\"",
    "\"HTTP_REFERER\"",
    "\"HTTP_USER_AGENT\"",
    "\"HTTP_HOST\"",
    "\"CONTENT_TYPE\"",
];

/// `std.*` namespaces whose functions are pure propagators of their arguments.
pub(super) const PURE_STD: &[&str] = &[
    "std.fmt.",
    "std.mem.",
    "std.ascii.",
    "std.unicode.",
    "std.fs.path.",
    "std.json.",
    "std.Uri.",
    "std.crypto.",
    "std.math.",
    "std.meta.",
    "std.debug.",
    "std.log.",
    "std.heap.",
    "std.ArrayList",
    "std.StringHashMap",
    "std.AutoHashMap",
    "std.http.Method",
    "std.http.Status",
];

/// True when the expression reads attacker-controlled request data.
/// Generic `std.c.getenv("HOME")` / `std.posix.getenv("PATH")` are NEVER sources.
pub(super) fn contains_source(raw: &str, masked: &str) -> bool {
    for recv in REQ_RECVS {
        for at in find_token(masked, recv) {
            let rest = &masked[at + recv.len()..];
            let Some(member_rest) = rest.strip_prefix('.') else {
                continue;
            };
            let member: String = member_rest
                .chars()
                .take_while(|c| is_ident_char(*c))
                .collect();
            if REQ_MEMBERS.contains(&member.as_str()) {
                return true;
            }
        }
    }
    for at in find_token(masked, "ctx") {
        let rest = &masked[at + 3..];
        if let Some(member_rest) = rest.strip_prefix('.') {
            let member: String = member_rest
                .chars()
                .take_while(|c| is_ident_char(*c))
                .collect();
            if CTX_MEMBERS.contains(&member.as_str()) {
                return true;
            }
        }
    }
    for at in masked.match_indices("getenv(").map(|(i, _)| i) {
        if CGI_VARS
            .iter()
            .any(|v| raw[at + 7..].trim_start().starts_with(v))
        {
            return true;
        }
    }
    for call in EXTRA_SOURCE_CALLS {
        let pat = format!("{call}(");
        if masked.contains(&pat) {
            return true;
        }
    }
    false
}

/// CWE-typed Zig sanitizers.
///
/// Soundness invariants:
/// - `std.fs.path.basename("..") == ".."` so it is NEVER a CWE-22 sanitizer.
/// - HTML escapers require an explicit known module prefix (never bare `escapeHtml`) and set
///   ONLY `CWE_MASK_XSS`.
/// - `std.Uri.*` percent encoders leave `javascript:` schemes intact -> `CWE_MASK_CRLF` only.
/// - Numeric & UUID parsers yield strictly typed values safe for all injection CWEs.
pub(super) fn zig_sanitizer_mask(callee: &str) -> Option<u32> {
    let last = callee.rsplit('.').next().unwrap_or(callee);
    match callee {
        "std.fmt.parseInt"
        | "std.fmt.parseUnsigned"
        | "std.fmt.parseFloat"
        | "std.fmt.parseIntSizeSuffix"
        | "std.fmt.charToDigit"
        | "uuid.parse"
        | "Uuid.parse"
        | "uuid.Uuid.parse" => Some(CWE_MASK_ALL_INJECTION),
        "std.Uri.escapeString"
        | "std.Uri.escapeQuery"
        | "std.Uri.escapePath"
        | "std.Uri.Component.percentEncode"
        | "percent.encode"
        | "percent.encodeAlloc" => Some(CWE_MASK_CRLF),
        "shlex.quote" | "shlex.quoteAlloc" | "shellescape.quote" => Some(CWE_MASK_CMDI),
        "c.PQescapeLiteral"
        | "c.PQescapeIdentifier"
        | "pq.escapeLiteral"
        | "pq.escapeIdentifier" => Some(CWE_MASK_SQLI),
        "ldap.escapeFilter" => Some(CWE_MASK_LDAPI),
        _ if matches!(
            last,
            "escapeHtml" | "htmlEscape" | "escapeHTML" | "escapeHtmlAlloc" | "escapeAttr"
        ) && callee.rsplit_once('.').is_some_and(|(prefix, _)| {
            matches!(
                prefix,
                "html"
                    | "std.html"
                    | "jetzig"
                    | "jetzig.html"
                    | "zzz"
                    | "zap"
                    | "httpz"
                    | "mustache"
                    | "zmpl"
                    | "zine"
                    | "superhtml"
            )
        }) =>
        {
            Some(CWE_MASK_XSS)
        }
        _ => None,
    }
}
