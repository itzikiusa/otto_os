//! Rust framework knowledge catalog for the Stage-2 polyglot verifier.
//!
//! Frameworks (most used -> niche):
//! 1. Axum
//! 2. Actix-web / Ntex
//! 3. Rocket
//! 4. Warp
//! 5. Poem
//! 6. Salvo
//! 7. Tide
//! 8. Hyper
//! 9. Rouille
//! 10. Gotham
//! 11. Maud / Yew raw HTML
//! 12. SQLx
//! 13. Diesel
//! 14. SeaORM / SeaQuery
//! 15. Rusqlite
//! 16. tokio-postgres / postgres
//! 17. mysql / mysql_async
//! 18. mongodb
//! 19. redis-rs
//! 20. clickhouse-rs
//! 21. Reqwest / Ureq / Surf / isahc / attohttpc
//! 22. Tera / Askama / Handlebars / MiniJinja / ammonia / html-escape
//! 23. `std::process`, `std::fs` / `tokio::fs`, RustCrypto `md-5`/`sha1`/`des`/`rc4`, OpenSSL
//! 24. ldap3, rhai, mlua
//!
//! Inputs are callee texts as produced by tree-sitter-rust (`func_txt` such as
//! `sqlx::query_as::<_, User>` or `Command::new("sh").arg`), the final method/function name
//! `mname` (recomputed when empty), and the source text of each positional argument.
//! Everything is pure string inspection: zero regex, zero I/O.
//! `std::env::var` / `std::env::args` are NEVER attacker-tainted sources here.

// Exported entry points are consumed by `polyglot.rs` once wired; tests exercise all of them.

use super::super::eval::{
    CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_CRLF, CWE_MASK_LDAPI,
    CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XSS,
};
use super::{contains_any, FrameworkSinkHit, SinkArgScope};

/// SSRF (CWE-918) has no sanitizer bit: mask 0 never refutes.
const NO_SANITIZER_MASK: u16 = 0;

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
];

const REQUEST_ROOTS: &[&str] = &["req", "request", "http_req", "hreq", "sreq", "rq"];

/// Request accessor segments (Actix, Ntex, Poem, Salvo, Tide, Hyper, Rouille).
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
];

const RUST_SINK_TOKENS: &[&str] = &[
    "Command::new",
    ".arg(",
    ".args(",
    "fs::",
    "File::open",
    "File::create",
    "OpenOptions",
    "NamedFile",
    "ServeFile",
    "Html",
    "PreEscaped",
    "from_html_unchecked",
    "html(",
    "Redirect",
    "redirect",
    ".body(",
    "LOCATION",
    "sqlx::",
    "query_as",
    "query_scalar",
    "raw_sql",
    "QueryBuilder",
    "sql_query",
    "sql::<",
    "dsl::sql",
    "Statement::from",
    "execute_unprepared",
    "Expr::cust",
    ".execute(",
    ".execute_batch(",
    ".batch_execute(",
    ".simple_query(",
    ".query(",
    ".query_row(",
    ".query_one(",
    ".query_opt(",
    ".prepare(",
    ".query_drop(",
    ".exec_drop(",
    ".query_first(",
    ".exec_first(",
    "reqwest::",
    "ureq::",
    "surf::",
    "isahc::",
    "attohttpc::",
    ".get(",
    ".post(",
    "md5::",
    "Md5::",
    "Sha1::",
    "MessageDigest::",
    "Des::",
    "Rc4::",
    "Cipher::des",
    "Cipher::rc4",
    "Tera::one_off",
    "render_str",
    "add_raw_template",
    "render_template",
    "register_template_string",
    "template_from_str",
    "add_template",
    "no_escape",
    "AutoEscape::None",
    "autoescape_on",
    "$where",
    "Script::new",
    "redis::cmd",
    ".search(",
    ".eval(",
    ".load(",
];

const fn hit(
    cwe: &'static str,
    mask: u16,
    rule_id: &'static str,
    message: &'static str,
    scope: SinkArgScope,
) -> FrameworkSinkHit {
    FrameworkSinkHit {
        cwe,
        mask,
        rule_id,
        message,
        scope,
    }
}

const fn sqli(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-89",
        CWE_MASK_SQLI,
        "otto.verifier.rust.sql-injection",
        message,
        scope,
    )
}

const fn xss(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-79",
        CWE_MASK_XSS,
        "otto.verifier.rust.xss",
        message,
        scope,
    )
}

const fn path(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-22",
        CWE_MASK_PATH,
        "otto.verifier.rust.path-traversal",
        message,
        scope,
    )
}

const fn redirect(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-601",
        CWE_MASK_REDIRECT,
        "otto.verifier.rust.open-redirect",
        message,
        scope,
    )
}

const fn code(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-94",
        CWE_MASK_CODE,
        "otto.verifier.rust.code-injection",
        message,
        scope,
    )
}

const fn ssrf(scope: SinkArgScope) -> FrameworkSinkHit {
    hit(
        "CWE-918",
        NO_SANITIZER_MASK,
        "otto.verifier.rust.ssrf",
        "Tainted URL reaches an outbound Rust HTTP client request.",
        scope,
    )
}

/// Removes whitespace and turbofish generics (`sqlx::query_as::<_, User>` -> `sqlx::query_as`,
/// `req.query::<String>` -> `req.query`) so chained calls spanning lines compare cleanly.
fn normalize(func_txt: &str) -> String {
    let mut out = String::with_capacity(func_txt.len());
    let mut depth = 0usize;
    let mut chars = func_txt.chars().peekable();
    while let Some(ch) = chars.next() {
        if depth > 0 {
            match ch {
                '<' => depth += 1,
                '>' => depth -= 1,
                _ => {}
            }
            continue;
        }
        if ch.is_whitespace() {
            continue;
        }
        if ch == ':' && out.ends_with(':') && chars.peek() == Some(&'<') {
            out.pop();
            chars.next();
            depth = 1;
            continue;
        }
        out.push(ch);
    }
    out
}

/// Splits on the LAST `.` or `::` (`Redirect::to` -> (`Redirect`, `to`); `conn.execute` ->
/// (`conn`, `execute`); bare `Html` -> (``, `Html`)).
fn split_callee(f: &str) -> (&str, &str) {
    let dot = f.rfind('.');
    let colon = f.rfind("::");
    match (dot, colon) {
        (Some(d), Some(c)) if c > d => (&f[..c], &f[c + 2..]),
        (Some(d), _) => (&f[..d], &f[d + 1..]),
        (None, Some(c)) => (&f[..c], &f[c + 2..]),
        (None, None) => ("", f),
    }
}

/// Last path / field segment without call parens (`axum::response::Redirect` -> `Redirect`,
/// `self.pool` -> `pool`, `HttpResponse::Ok()` -> `Ok`).
fn tail_segment(recv: &str) -> &str {
    let r = recv.trim_end_matches("()");
    let start = r.rfind([':', '.']).map_or(0, |i| i + 1);
    let seg = &r[start..];
    seg.find('(').map_or(seg, |i| &seg[..i])
}

/// First identifier (`req` for `req.match_info().get`, `reqwest` for `reqwest::get`).
fn root_ident(f: &str) -> &str {
    let t = f.trim_start_matches(['&', '*', '(']);
    let t = t
        .strip_prefix("mut")
        .filter(|r| r.starts_with(['*', '&', ' ']))
        .map_or(t, |r| r.trim_start_matches(['*', '&', ' ']));
    let end = t.find(['.', '(', ':', '[', ')']).unwrap_or(t.len());
    &t[..end]
}

/// `.`-separated call segments with parens stripped (`req.match_info().get` -> req, match_info, get).
fn call_segments(f: &str) -> impl Iterator<Item = &str> {
    f.split('.').map(|s| s.find('(').map_or(s, |i| &s[..i]))
}

fn resolve<'a>(f: &'a str, mname: &'a str) -> &'a str {
    let m = mname.trim();
    if m.is_empty() || m.contains(['<', '>', ':']) {
        split_callee(f).1
    } else {
        m
    }
}

/// Handler parameter TYPE sources across Axum, Actix-web, Ntex, Rocket, Poem, Salvo, Tide,
/// Hyper, and Rouille (`Query<Params>`, `web::Json<T>`, `HeaderMap`, `&mut Request`).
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
    if head.contains("reqwest::") || head.contains("ureq::") {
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
    RAW_EXTRACTORS.contains(&name)
}

/// Call-expression sources: request accessors (Actix `req.query_string()` /
/// `req.match_info().get`, Tide `req.param`, Salvo `req.query::<T>`, Hyper `req.uri().query()`,
/// Rouille `request.get_param`), Warp filters, Gotham extractors, Rocket cookie jars, multipart.
/// Never `std::env::var` / `env::args`.
pub(crate) fn is_rust_source_call(func_txt: &str, mname: &str) -> bool {
    let f = normalize(func_txt);
    let mname = resolve(&f, mname);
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
    if matches!(root, "cookies" | "jar" | "cookie_jar")
        && matches!(mname, "get" | "get_private" | "get_pending")
    {
        return true;
    }
    matches!(root, "multipart" | "field")
        && matches!(
            mname,
            "next_field" | "text" | "bytes" | "chunk" | "file_name" | "content_type"
        )
}

/// CWE-typed Rust sanitizers.
///
/// Soundness invariants:
/// - All sanitizers require a qualified crate/type path (never bare names like `encode_text` or
///   `ldap_escape` that could shadow a local helper).
/// - HTML escapers set ONLY `CWE_MASK_XSS`; `urlencoding::encode` sets ONLY `CWE_MASK_CRLF`.
/// - `ldap3::dn_escape` does not escape `*()`, so only `ldap3::ldap_escape` sets `CWE_MASK_LDAPI`.
/// - Basename/filename strippers (`Path::file_name`, `sanitize_filename::sanitize`) are NOT
///   path sanitizers (`sanitize("..") == ""` can still target the base dir).
/// - `Url::parse`, `regex::escape`, and `Path::canonicalize` are NOT sanitizers.
pub(crate) fn rust_sanitizer_mask(func_txt: &str, mname: &str) -> Option<u16> {
    let raw = func_txt;
    let f = normalize(func_txt);
    let mname = resolve(&f, mname);
    let xss_fns = [
        "ammonia::clean",
        "ammonia::clean_text",
        "html_escape::encode_text",
        "html_escape::encode_safe",
        "html_escape::encode_quoted_attribute",
        "html_escape::encode_unquoted_attribute",
        "htmlescape::encode_minimal",
        "htmlescape::encode_attribute",
        "askama::filters::escape",
        "askama_escape::escape",
        "tera::escape_html",
        "v_htmlescape::escape",
    ];
    if xss_fns.contains(&f.as_str()) || (mname == "clean" && f.contains("ammonia")) {
        return Some(CWE_MASK_XSS);
    }
    if f == "urlencoding::encode" {
        return Some(CWE_MASK_CRLF);
    }
    if matches!(
        f.as_str(),
        "shell_escape::escape" | "shell_escape::unix::escape" | "shlex::quote" | "shlex::try_quote"
    ) {
        return Some(CWE_MASK_CMDI);
    }
    if f == "ldap3::ldap_escape" {
        return Some(CWE_MASK_LDAPI);
    }
    // Typed numeric / UUID parsing yields a value safe for every injection class.
    if matches!(f.as_str(), "Uuid::parse_str" | "uuid::Uuid::parse_str")
        || is_numeric_parse(raw, mname)
    {
        return Some(CWE_MASK_ALL_INJECTION);
    }
    None
}

/// `x.parse::<i64>()` / `x.parse::<u32>()` / `x.parse::<bool>()`.
fn is_numeric_parse(raw: &str, mname: &str) -> bool {
    if mname != "parse" {
        return false;
    }
    let Some((_, ty)) = raw.rsplit_once("parse::<") else {
        return false;
    };
    let Some(ty) = ty.trim().strip_suffix('>') else {
        return false;
    };
    matches!(
        ty.trim(),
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

/// Cheap substring prefilter for files that may contain a modeled Rust sink.
pub(crate) fn might_contain_rust_sink(src: &str) -> bool {
    contains_any(src, RUST_SINK_TOKENS)
}

/// Matches a Rust framework security sink. Macro invocations (`sqlx::query!`,
/// `sqlx::query_as!`, `format!`) are compile-time checked / non-sinks and never match.
/// `Json(...)`, Askama/Maud auto-escaped templates, and `.bind()`-parameterized queries are SAFE.
pub(crate) fn match_rust_sink(
    func_txt: &str,
    mname: &str,
    args_txt: &[&str],
    is_macro: bool,
) -> Option<FrameworkSinkHit> {
    if is_macro {
        return None;
    }
    let f = normalize(func_txt);
    let mname = resolve(&f, mname);
    match_rust_std_sink(&f, mname)
        .or_else(|| match_rust_web_sink(&f, mname, args_txt))
        .or_else(|| match_rust_template_sink(&f, mname, args_txt))
        .or_else(|| match_rust_client_sink(&f, mname))
        .or_else(|| match_rust_nosql_sink(&f, mname, args_txt))
        .or_else(|| match_rust_sql_sink(&f, func_txt, mname, args_txt))
}

/// `std::process::Command`, `std::fs` / `tokio::fs` / `async_std::fs`, RustCrypto & OpenSSL
/// weak primitives.
fn match_rust_std_sink(f: &str, mname: &str) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index, Unconditional};
    let (recv, _) = split_callee(f);
    let tail = tail_segment(recv);
    let weak_hash = matches!(
        (tail, mname),
        ("md5", "compute")
            | ("Md5", "new" | "digest" | "default" | "new_with_prefix")
            | (
                "Sha1",
                "new" | "digest" | "default" | "from" | "new_with_prefix"
            )
            | ("MessageDigest", "md5" | "sha1")
            | ("Context", "new")
    ) && (tail != "Context" || recv.contains("md5"));
    if weak_hash {
        return Some(hit(
            "CWE-328",
            0,
            "otto.verifier.rust.weak-hash",
            "Weak cryptographic hash (MD5/SHA-1) used in Rust.",
            Unconditional,
        ));
    }
    let weak_cipher = matches!(
        (tail, mname),
        (
            "Des" | "TdesEde3" | "TdesEde2" | "Rc4",
            "new" | "new_from_slice"
        ) | (
            "Cipher",
            "des_ecb" | "des_cbc" | "des_ede3" | "des_ede3_cbc" | "rc4"
        )
    );
    if weak_cipher {
        return Some(hit(
            "CWE-327",
            0,
            "otto.verifier.rust.weak-cipher",
            "Broken cipher (DES/3DES/RC4) used in Rust.",
            Unconditional,
        ));
    }
    let cmd_msg = "Tainted program or argument reaches std::process::Command.";
    if tail == "Command" && mname == "new" {
        return Some(hit(
            "CWE-78",
            CWE_MASK_CMDI,
            "otto.verifier.rust.command-injection",
            cmd_msg,
            All,
        ));
    }
    let cmd_chain = f.contains("Command::new(") || matches!(root_ident(f), "cmd" | "command");
    if matches!(mname, "arg" | "args") && cmd_chain && !f.contains("redis") {
        return Some(hit(
            "CWE-78",
            CWE_MASK_CMDI,
            "otto.verifier.rust.command-injection",
            cmd_msg,
            All,
        ));
    }
    let fs_msg = "Tainted path reaches Rust filesystem API.";
    let h = match (tail, mname) {
        (
            "fs",
            "read" | "read_to_string" | "write" | "remove_file" | "remove_dir" | "remove_dir_all"
            | "create_dir" | "create_dir_all" | "read_dir" | "set_permissions" | "metadata"
            | "read_link",
        )
        | ("File", "open" | "create" | "create_new")
        | ("NamedFile", "open" | "open_async")
        | ("ServeFile", "new") => path(Index(0), fs_msg),
        ("fs", "copy" | "rename" | "hard_link") => path(All, fs_msg),
        (_, "open") if f.contains("OpenOptions") => path(Index(0), fs_msg),
        _ => return None,
    };
    Some(h)
}

/// Axum, Actix-web / Ntex, Rocket, Warp, Poem, Salvo, Tide, Rouille, Gotham, Maud, Yew sinks.
fn match_rust_web_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    let (recv, _) = split_callee(f);
    let tail = tail_segment(recv);
    let html_msg = "Tainted data rendered as raw HTML response.";
    let raw_html = matches!(
        mname,
        "Html" | "RawHtml" | "PreEscaped" | "from_html_unchecked"
    ) || (tail == "Html" && mname == "from")
        || (tail == "reply" && mname == "html")
        || (tail == "Response" && mname == "html");
    if raw_html {
        return Some(xss(Index(0), html_msg));
    }
    // Actix / Ntex `HttpResponse::Ok().body(x)`: unless JSON / plain text is declared, the body
    // is served without a safe content type.
    if mname == "body" && (f.starts_with("HttpResponse::") || f.contains("HttpResponseBuilder")) {
        let lower = f.to_ascii_lowercase();
        if contains_any(
            &lower,
            &["json", "text/plain", "plaintext", "octet", "image/"],
        ) {
            return None;
        }
        return Some(xss(Index(0), html_msg));
    }
    // Gotham `create_response(&state, StatusCode::OK, mime::TEXT_HTML, body)`.
    if mname == "create_response" && args_txt.get(2).is_some_and(|m| m.contains("HTML")) {
        return Some(xss(Index(3), html_msg));
    }
    let redir_msg = "Tainted URL reaches HTTP redirect.";
    let redirect_ctor = (tail == "Redirect"
        && matches!(
            mname,
            "to" | "permanent"
                | "temporary"
                | "see_other"
                | "found"
                | "other"
                | "moved_permanent"
                | "new"
        ))
        || (f == "warp::redirect")
        || (tail == "redirect"
            && matches!(mname, "found" | "see_other" | "temporary" | "permanent"))
        || (tail == "Response" && mname.starts_with("redirect_30"));
    // Use `All` so 2-arg Actix `web::Redirect::new(from, to)` checks `to` (arg 1) and never
    // refutes on a constant `from` path at arg 0.
    if redirect_ctor {
        return Some(redirect(All, redir_msg));
    }
    // Actix `.append_header((header::LOCATION, url))` / `.insert_header(("Location", url))`
    // / `.header("Location", url)`.
    if matches!(mname, "append_header" | "insert_header" | "header")
        && args_txt
            .first()
            .is_some_and(|a| a.to_ascii_lowercase().contains("location"))
    {
        return Some(redirect(All, redir_msg));
    }
    None
}

/// Tera / Handlebars / MiniJinja template injection & autoescape disabling; rhai / mlua eval.
fn match_rust_template_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index, Unconditional};
    let (recv, _) = split_callee(f);
    let tail = tail_segment(recv);
    let root = root_ident(f).to_ascii_lowercase();
    let ssti = "Tainted template source compiled by a Rust template engine.";
    if tail == "Tera" && mname == "one_off" {
        if args_txt.get(2).is_some_and(|a| a.trim() == "false") {
            return Some(xss(All, "Tera::one_off renders with autoescape disabled."));
        }
        return Some(code(Index(0), ssti));
    }
    let disables_escape = (mname == "register_escape_fn"
        && args_txt.first().is_some_and(|a| a.contains("no_escape")))
        || (mname == "set_auto_escape_callback"
            && args_txt
                .first()
                .is_some_and(|a| a.contains("AutoEscape::None")))
        || (mname == "autoescape_on"
            && args_txt
                .first()
                .is_some_and(|a| a.replace(' ', "") == "vec![]"));
    if disables_escape {
        return Some(xss(Unconditional, "Template HTML auto-escaping disabled."));
    }
    let h = match mname {
        "render_str" | "render_template" | "template_from_str" => code(Index(0), ssti),
        "add_raw_template" | "register_template_string" | "add_template" | "render_named_str" => {
            code(Index(1), ssti)
        }
        "eval" | "eval_expression" | "run" | "eval_with_scope" if root.contains("engine") => code(
            Index(usize::from(mname == "eval_with_scope")),
            "Tainted script evaluated by rhai Engine.",
        ),
        "load" if root.contains("lua") => code(Index(0), "Tainted Lua chunk loaded by mlua."),
        _ => return None,
    };
    Some(h)
}

/// Reqwest / Ureq / Surf / isahc / attohttpc / Hyper client requests (CWE-918).
fn match_rust_client_sink(f: &str, mname: &str) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    const VERBS: &[&str] = &["get", "post", "put", "patch", "delete", "head"];
    let (recv, _) = split_callee(f);
    let pkg_call = matches!(
        recv,
        "reqwest" | "reqwest::blocking" | "ureq" | "surf" | "isahc" | "attohttpc"
    );
    if pkg_call && VERBS.contains(&mname) {
        return Some(ssrf(Index(0)));
    }
    if pkg_call && mname == "request" {
        return Some(ssrf(Index(1)));
    }
    let client_recv = !recv.contains('(');
    // Field paths decide by their last segment (`self.client.get`, `state.http.post`).
    let recv_name = if client_recv {
        recv.rsplit('.').next().unwrap_or(recv)
    } else {
        root_ident(f)
    };
    let lower = recv_name.to_ascii_lowercase();
    // Key-value / database clients share `get`/`delete` verbs but are never SSRF.
    let non_http = contains_any(
        &lower,
        &[
            "redis", "cache", "memcache", "etcd", "mongo", "db", "pg", "sql", "s3",
        ],
    );
    let client_like = (client_recv
        && !non_http
        && (lower.contains("client") || lower.contains("agent") || lower.contains("http")))
        || recv.ends_with("Client::new()");
    if client_like && VERBS.contains(&mname) {
        return Some(ssrf(Index(0)));
    }
    if client_like && mname == "request" {
        return Some(ssrf(Index(1)));
    }
    None
}

/// mongodb `$where` server-side JavaScript and redis-rs Lua scripts / command names (CWE-94),
/// ldap3 search (CWE-90).
fn match_rust_nosql_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    let mongo_op = matches!(
        mname,
        "find"
            | "find_one"
            | "aggregate"
            | "count_documents"
            | "delete_one"
            | "delete_many"
            | "update_one"
            | "update_many"
            | "find_one_and_update"
            | "find_one_and_delete"
    );
    if mongo_op {
        let at = args_txt.iter().position(|a| a.contains("\"$where\""))?;
        return Some(code(
            Index(at),
            "Tainted JavaScript reaches a MongoDB $where filter.",
        ));
    }
    let (recv, _) = split_callee(f);
    if tail_segment(recv) == "Script" && mname == "new" {
        return Some(code(
            Index(0),
            "Tainted Lua script reaches redis::Script::new.",
        ));
    }
    // A tainted command name lets the caller run any Redis command, including `EVAL` Lua.
    if f == "redis::cmd" {
        return Some(code(
            Index(0),
            "Tainted Redis command name reaches redis::cmd.",
        ));
    }
    if matches!(mname, "search" | "streaming_search")
        && root_ident(f).to_ascii_lowercase().contains("ldap")
    {
        return Some(hit(
            "CWE-90",
            CWE_MASK_LDAPI,
            "otto.verifier.rust.ldap-injection",
            "Tainted base DN or filter reaches ldap3 search.",
            All,
        ));
    }
    None
}

/// Database receivers: `conn`, `db`, `pool`, `tx`, `client`, `self.pool`, `state.db`.
/// Prepared statements (`stmt.query(params)`) take bound VALUES and never match.
fn db_receiver(recv: &str) -> Option<&str> {
    if recv.contains('(') {
        return None;
    }
    let last = recv.rsplit('.').next().unwrap_or(recv);
    let last = last.trim_start_matches(['&', '*']);
    let l = last.to_ascii_lowercase();
    if l.contains("stmt") || l.contains("statement") {
        return None;
    }
    let long = [
        "conn",
        "pool",
        "client",
        "sqlite",
        "postgres",
        "transaction",
        "executor",
        "database",
        "mysql",
        "clickhouse",
    ];
    let short = ["db", "tx", "pg", "txn", "ch"];
    if contains_any(
        &l,
        &[
            "http", "api", "graphql", "gql", "redis", "mongo", "s3", "grpc",
        ],
    ) {
        return None;
    }
    let affix =
        |m: &str| l == m || l.starts_with(&format!("{m}_")) || l.ends_with(&format!("_{m}"));
    (contains_any(&l, &long) || short.iter().any(|m| affix(m))).then_some(last)
}

/// SQLx, Diesel, SeaORM / SeaQuery, Rusqlite, tokio-postgres, mysql, clickhouse: ONLY the SQL
/// text argument is checked; `.bind(x)` / `params![x]` / `&[&x]` values never are.
fn match_rust_sql_sink(
    f: &str,
    raw: &str,
    mname: &str,
    args_txt: &[&str],
) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    let (recv, _) = split_callee(f);
    let tail = tail_segment(recv);
    let msg = "Tainted dynamic SQL reaches Rust database API.";
    let sqlx_fn = matches!(
        mname,
        "query"
            | "query_as"
            | "query_scalar"
            | "raw_sql"
            | "query_with"
            | "query_as_with"
            | "query_scalar_with"
    );
    if sqlx_fn && (recv == "sqlx" || (recv.is_empty() && mname != "query")) {
        return Some(sqli(Index(0), msg));
    }
    let pkg_raw = (tail == "QueryBuilder" && mname == "new")
        || (mname == "sql_query" && matches!(recv, "" | "diesel"))
        || (mname == "sql" && (tail == "dsl" || raw.replace(' ', "").contains("sql::<")))
        || (tail == "Expr" && mname.starts_with("cust"));
    if pkg_raw {
        return Some(sqli(Index(0), msg));
    }
    if tail == "Statement" && matches!(mname, "from_string" | "from_sql_and_values") {
        return Some(sqli(Index(1), msg));
    }
    if mname == "push"
        && matches!(
            root_ident(f),
            "qb" | "query_builder" | "sql_builder" | "qbuilder" | "builder"
        )
    {
        return Some(sqli(Index(0), msg));
    }
    let db = db_receiver(recv)?;
    let is_client = db.to_ascii_lowercase().contains("client");
    let h = match mname {
        "execute_unprepared" | "execute_batch" | "batch_execute" | "simple_query" | "query_row"
        | "query_row_and_then" | "query_one" | "query_opt" | "query_raw" | "prepare"
        | "prepare_cached" | "query_drop" | "query_first" | "query_iter" | "exec_drop"
        | "exec_first" | "exec_iter" | "exec_map" | "exec_batch" | "prep" => sqli(Index(0), msg),
        // reqwest `client.execute(request)` has one argument; tokio-postgres always passes params.
        "execute" if !is_client || args_txt.len() >= 2 => sqli(Index(0), msg),
        "query" | "query_map" => sqli(Index(0), msg),
        _ => return None,
    };
    Some(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idx(h: Option<FrameworkSinkHit>) -> Option<(&'static str, SinkArgScope)> {
        h.map(|h| (h.cwe, h.scope))
    }

    fn sink(f: &str, args: &[&str]) -> Option<(&'static str, SinkArgScope)> {
        idx(match_rust_sink(f, "", args, false))
    }

    #[test]
    fn normalize_and_split() {
        assert_eq!(normalize("sqlx::query_as::<_, User>"), "sqlx::query_as");
        assert_eq!(normalize("req.query::<String>"), "req.query");
        assert_eq!(
            normalize("Command::new(\"sh\")\n    .arg"),
            "Command::new(\"sh\").arg"
        );
        assert_eq!(split_callee("Redirect::to"), ("Redirect", "to"));
        assert_eq!(split_callee("conn.execute"), ("conn", "execute"));
        assert_eq!(split_callee("Html"), ("", "Html"));
        assert_eq!(tail_segment("axum::response::Redirect"), "Redirect");
        assert_eq!(tail_segment("self.pool"), "pool");
    }

    // ---- 1. Axum ----

    #[test]
    fn axum() {
        for t in [
            "Query<Params>",
            "Path<(u32, String)>",
            "Form<Login>",
            "Json<CreateUser>",
            "HeaderMap",
            "axum::extract::Query<HashMap<String, String>>",
            "RawQuery",
            "Multipart",
            "Valid<Json<T>>",
            "Option<Query<P>>",
        ] {
            assert!(is_rust_source_param(t), "{t}");
        }
        for t in [
            "State<AppState>",
            "Extension<Db>",
            "&Path",
            "PathBuf",
            "String",
            "ConnectInfo<SocketAddr>",
            "reqwest::Request",
            "ureq::Request",
        ] {
            assert!(!is_rust_source_param(t), "{t}");
        }
        assert_eq!(
            sink("Html", &["body"]),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("axum::response::Html", &["b"]),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        for m in ["to", "permanent", "temporary"] {
            assert_eq!(
                sink(&format!("Redirect::{m}"), &["u"]),
                Some(("CWE-601", SinkArgScope::All))
            );
        }
        assert!(sink("Json", &["data"]).is_none());
        assert!(sink("axum::Json", &["data"]).is_none());
    }

    // ---- 2. Actix-web / Ntex ----

    #[test]
    fn actix_ntex() {
        for t in [
            "web::Query<Info>",
            "web::Path<(u32,)>",
            "web::Form<F>",
            "web::Json<T>",
            "HttpRequest",
            "web::Bytes",
            "web::types::Query<Q>",
        ] {
            assert!(is_rust_source_param(t), "{t}");
        }
        assert!(!is_rust_source_param("web::Data<AppState>"));
        assert!(!is_rust_source_param("bytes::Bytes"));
        assert!(is_rust_source_call("req.query_string", "query_string"));
        assert!(is_rust_source_call("req.match_info().get", "get"));
        assert!(is_rust_source_call("req.match_info().query", "query"));
        assert!(is_rust_source_call("req.headers().get", "get"));
        assert!(!is_rust_source_call("req.app_data", "app_data"));
        assert_eq!(
            sink("HttpResponse::Ok().body", &["html"]),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink(
                "HttpResponse::Ok().content_type(\"text/html\").body",
                &["h"]
            ),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        assert!(sink(
            "HttpResponse::Ok().content_type(ContentType::json()).body",
            &["s"]
        )
        .is_none());
        assert!(sink("HttpResponse::Ok().json", &["v"]).is_none());
        assert_eq!(
            sink("NamedFile::open", &["p"]),
            Some(("CWE-22", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("actix_files::NamedFile::open_async", &["p"]),
            Some(("CWE-22", SinkArgScope::Index(0)))
        );
        // Actix `web::Redirect::new(from, to)` takes target at arg 1: MUST use `All`.
        assert_eq!(
            sink("web::Redirect::new", &["\"/old\"", "next_url"]),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert_eq!(
            sink(
                "HttpResponse::Found().append_header",
                &["(header::LOCATION, url)"]
            ),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert_eq!(
            sink("HttpResponse::Found().header", &["\"Location\"", "url"]),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert!(sink("HttpResponse::Ok().insert_header", &["(\"X-Id\", id)"]).is_none());
    }

    // ---- 3. Rocket ----

    #[test]
    fn rocket() {
        assert!(is_rust_source_param("Form<Task>"));
        assert!(is_rust_source_param("&RawStr"));
        assert!(is_rust_source_param("&CookieJar<'_>"));
        assert!(is_rust_source_call("cookies.get", "get"));
        assert!(is_rust_source_call("jar.get_private", "get_private"));
        assert_eq!(
            sink("RawHtml", &["s"]),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("content::RawHtml", &["s"]),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("Redirect::to", &["uri"]),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert_eq!(
            sink("rocket::fs::NamedFile::open", &["p"]),
            Some(("CWE-22", SinkArgScope::Index(0)))
        );
    }

    // ---- 4. Warp ----

    #[test]
    fn warp() {
        assert!(is_rust_source_call(
            "warp::query::<HashMap<String, String>>",
            ""
        ));
        assert!(is_rust_source_call("warp::query::raw", "raw"));
        assert!(is_rust_source_call("warp::path::param::<String>", ""));
        assert!(is_rust_source_call("warp::header::<String>", ""));
        assert!(is_rust_source_call("warp::body::json", "json"));
        assert!(!is_rust_source_call("warp::reply::json", "json"));
        assert_eq!(
            sink("warp::reply::html", &["b"]),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("warp::redirect", &["uri"]),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert_eq!(
            sink("warp::redirect::see_other", &["uri"]),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert!(sink("warp::reply::json", &["v"]).is_none());
    }

    // ---- 5. Poem / 6. Salvo / 7. Tide / 8. Hyper / 9. Rouille / 10. Gotham ----

    #[test]
    fn poem_salvo_tide_hyper_rouille_gotham() {
        assert!(is_rust_source_param("poem::web::Query<P>"));
        assert!(is_rust_source_param("&mut Request"));
        assert!(is_rust_source_param("Request<State>"));
        assert!(is_rust_source_param("Request<Body>"));
        assert!(is_rust_source_param("&Request"));
        assert_eq!(
            sink("poem::web::Html", &["s"]),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("salvo::writing::Html", &["s"]),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("Text::Html", &["s"]),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("Redirect::found", &["u"]),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert!(is_rust_source_call("req.query::<String>", ""));
        assert!(is_rust_source_call("req.param::<i64>", ""));
        assert!(is_rust_source_call("req.form::<String>", ""));
        assert!(is_rust_source_call("req.body_string", "body_string"));
        assert_eq!(
            sink("tide::Redirect::new", &["u"]),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert!(is_rust_source_call("req.uri().query", "query"));
        assert!(is_rust_source_call("req.into_body", "into_body"));
        assert!(is_rust_source_call("request.get_param", "get_param"));
        assert!(is_rust_source_call(
            "rouille::input::post::raw_urlencoded_post_input",
            ""
        ));
        assert_eq!(
            sink("Response::html", &["s"]),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("Response::redirect_302", &["u"]),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert!(is_rust_source_call(
            "QueryStringExtractor::take_from",
            "take_from"
        ));
        assert!(is_rust_source_call(
            "PathExtractor::borrow_from",
            "borrow_from"
        ));
        assert!(!is_rust_source_call("AppState::borrow_from", "borrow_from"));
        assert_eq!(
            sink(
                "create_response",
                &["&state", "StatusCode::OK", "mime::TEXT_HTML", "body"]
            ),
            Some(("CWE-79", SinkArgScope::Index(3)))
        );
        assert!(sink(
            "create_response",
            &["&state", "StatusCode::OK", "mime::APPLICATION_JSON", "b"]
        )
        .is_none());
    }

    #[test]
    fn env_and_args_never_sources() {
        assert!(!is_rust_source_call("std::env::var", "var"));
        assert!(!is_rust_source_call("env::var", "var"));
        assert!(!is_rust_source_call("std::env::args", "args"));
        assert!(!is_rust_source_call("env::args().nth", "nth"));
        assert!(!is_rust_source_call("dotenvy::var", "var"));
    }

    // ---- 11. Maud / Yew ----

    #[test]
    fn maud_yew_raw_html() {
        assert_eq!(
            sink("PreEscaped", &["s"]),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("Html::from_html_unchecked", &["s"]),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
    }

    // ---- 12. SQLx ----

    #[test]
    fn sqlx() {
        for f in [
            "sqlx::query",
            "sqlx::query_as::<_, User>",
            "sqlx::query_scalar",
            "sqlx::raw_sql",
            "query_as",
        ] {
            assert_eq!(
                sink(f, &["&sql"]),
                Some(("CWE-89", SinkArgScope::Index(0))),
                "{f}"
            );
        }
        // Compile-time checked macros never match.
        assert!(match_rust_sink("sqlx::query", "query", &["\"SELECT 1\""], true).is_none());
        assert!(match_rust_sink("sqlx::query_as", "query_as", &["User", "\"..\""], true).is_none());
        // Constant SQL with `.bind()`: only arg 0 (the constant) is checked.
        let h = match_rust_sink(
            "sqlx::query",
            "query",
            &["\"SELECT * FROM u WHERE id = $1\""],
            false,
        )
        .unwrap();
        assert_eq!(h.scope, SinkArgScope::Index(0));
        assert!(sink("sqlx::query(\"SELECT $1\").bind", &["id"]).is_none());
        assert_eq!(
            sink("QueryBuilder::new", &["s"]),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("qb.push", &["s"]),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
        assert!(sink("qb.push_bind", &["v"]).is_none());
        assert!(sink("items.push", &["v"]).is_none());
        assert_eq!(
            sink("pool.execute", &["s"]),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("self.pool.execute", &["s"]),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
    }

    // ---- 13. Diesel ----

    #[test]
    fn diesel() {
        assert_eq!(
            sink("diesel::sql_query", &["s"]),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("sql_query", &["s"]),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("diesel::dsl::sql::<Bool>", &["s"]),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("sql::<Bool>", &["s"]),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
        assert!(sink("users.filter(name.eq(n)).load", &["&mut conn"]).is_none());
        assert!(sink("sql_query(\"..\").bind::<Text, _>", &["n"]).is_none());
    }

    // ---- 14. SeaORM / SeaQuery ----

    #[test]
    fn sea_orm() {
        assert_eq!(
            sink("Statement::from_string", &["DbBackend::Postgres", "s"]),
            Some(("CWE-89", SinkArgScope::Index(1)))
        );
        assert_eq!(
            sink("Statement::from_sql_and_values", &["b", "s", "[id.into()]"]),
            Some(("CWE-89", SinkArgScope::Index(1)))
        );
        assert_eq!(
            sink("db.execute_unprepared", &["s"]),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("Expr::cust", &["s"]),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("Expr::cust_with_values", &["s", "[v]"]),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
        assert!(sink("Entity::find().filter", &["Column::Id.eq(id)"]).is_none());
    }

    // ---- 15. Rusqlite / 16. tokio-postgres / 17. mysql / 20. clickhouse ----

    #[test]
    fn rusqlite_postgres_mysql_clickhouse() {
        for m in ["execute", "query_row", "execute_batch", "prepare"] {
            assert_eq!(
                sink(&format!("conn.{m}"), &["s", "params![id]"]),
                Some(("CWE-89", SinkArgScope::Index(0))),
                "{m}"
            );
        }
        assert!(sink("stmt.query", &["params![id]"]).is_none());
        assert!(sink("stmt.execute", &["[id]"]).is_none());
        for m in [
            "query",
            "query_one",
            "batch_execute",
            "simple_query",
            "execute",
        ] {
            assert_eq!(
                sink(&format!("client.{m}"), &["s", "&[&id]"]),
                Some(("CWE-89", SinkArgScope::Index(0))),
                "{m}"
            );
        }
        // reqwest `client.execute(request)` is not SQL.
        assert!(sink("client.execute", &["req"]).is_none());
        for m in ["query_drop", "exec_drop", "query_first", "exec_first"] {
            assert_eq!(
                sink(&format!("conn.{m}"), &["s"]),
                Some(("CWE-89", SinkArgScope::Index(0))),
                "{m}"
            );
        }
        assert_eq!(
            sink("client.query", &["s"]),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
        assert!(sink("client.query(\"SELECT ?\").bind", &["x"]).is_none());
        assert!(sink("vec.query", &["s"]).is_none());
        assert!(sink("ctx.query", &["s"]).is_none());
    }

    // ---- 18. mongodb / 19. redis-rs / ldap3 ----

    #[test]
    fn mongo_redis_ldap() {
        let h = match_rust_sink(
            "coll.find",
            "find",
            &["doc! { \"$where\": js }", "None"],
            false,
        )
        .unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-94", CWE_MASK_CODE, SinkArgScope::Index(0))
        );
        assert!(sink("coll.find", &["doc! { \"name\": n }", "None"]).is_none());
        assert_eq!(
            sink("redis::Script::new", &["s"]),
            Some(("CWE-94", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("redis::cmd", &["c"]),
            Some(("CWE-94", SinkArgScope::Index(0)))
        );
        assert!(sink("redis::cmd(\"SET\").arg", &["k"]).is_none());
        // redis / database clients are never SSRF; HTTP / API clients are never SQL.
        assert!(sink("redis_client.get", &["&user_key"]).is_none());
        assert!(sink("self.cache_client.get", &["k"]).is_none());
        assert!(sink("db_client.delete", &["k"]).is_none());
        assert!(sink("api_client.query", &["q"]).is_none());
        assert!(sink("http_client.execute", &["q", "p"]).is_none());
        assert!(sink("redis_conn.query", &["q"]).is_none());
        let l = match_rust_sink(
            "ldap.search",
            "search",
            &["base", "Scope::Subtree", "filter", "vec![]"],
            false,
        )
        .unwrap();
        assert_eq!((l.cwe, l.scope), ("CWE-90", SinkArgScope::All));
        assert_eq!(
            rust_sanitizer_mask("ldap3::ldap_escape", ""),
            Some(CWE_MASK_LDAPI)
        );
        assert_eq!(rust_sanitizer_mask("ldap3::dn_escape", ""), None);
        assert_eq!(rust_sanitizer_mask("ldap_escape", ""), None);
    }

    // ---- 21. Reqwest / Ureq / Surf / isahc ----

    #[test]
    fn http_clients() {
        for f in [
            "reqwest::get",
            "reqwest::blocking::get",
            "ureq::get",
            "ureq::post",
            "surf::get",
            "isahc::get",
        ] {
            let h = match_rust_sink(f, "", &["u"], false).unwrap();
            assert_eq!(
                (h.cwe, h.mask, h.scope),
                ("CWE-918", 0, SinkArgScope::Index(0)),
                "{f}"
            );
        }
        assert_eq!(
            sink("client.get", &["u"]),
            Some(("CWE-918", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("self.client.post", &["u"]),
            Some(("CWE-918", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("reqwest::Client::new().get", &["u"]),
            Some(("CWE-918", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("agent.get", &["u"]),
            Some(("CWE-918", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("client.request", &["Method::GET", "u"]),
            Some(("CWE-918", SinkArgScope::Index(1)))
        );
        assert!(sink("map.get", &["k"]).is_none());
        assert!(sink("client.get(u).query", &["&q"]).is_none());
    }

    // ---- 22. std::process / std::fs / crypto / templates / sanitizers ----

    #[test]
    fn std_process_fs() {
        assert_eq!(
            sink("Command::new", &["bin"]),
            Some(("CWE-78", SinkArgScope::All))
        );
        assert_eq!(
            sink("std::process::Command::new", &["b"]),
            Some(("CWE-78", SinkArgScope::All))
        );
        assert_eq!(
            sink("tokio::process::Command::new", &["b"]),
            Some(("CWE-78", SinkArgScope::All))
        );
        assert_eq!(
            sink("Command::new(\"sh\").arg(\"-c\").arg", &["c"]),
            Some(("CWE-78", SinkArgScope::All))
        );
        assert_eq!(
            sink("cmd.args", &["v"]),
            Some(("CWE-78", SinkArgScope::All))
        );
        assert!(sink("parser.arg", &["x"]).is_none());
        for f in [
            "std::fs::read",
            "fs::read_to_string",
            "fs::write",
            "File::open",
            "std::fs::remove_file",
            "tokio::fs::read",
        ] {
            assert_eq!(
                sink(f, &["p"]),
                Some(("CWE-22", SinkArgScope::Index(0))),
                "{f}"
            );
        }
        assert_eq!(
            sink("fs::copy", &["a", "b"]),
            Some(("CWE-22", SinkArgScope::All))
        );
        assert_eq!(
            sink("OpenOptions::new().write(true).open", &["p"]),
            Some(("CWE-22", SinkArgScope::Index(0)))
        );
    }

    #[test]
    fn weak_crypto() {
        for f in [
            "md5::compute",
            "Md5::new",
            "Sha1::new",
            "sha1::Sha1::digest",
            "MessageDigest::md5",
            "md5::Context::new",
        ] {
            let h = match_rust_sink(f, "", &[], false).unwrap();
            assert_eq!(
                (h.cwe, h.scope),
                ("CWE-328", SinkArgScope::Unconditional),
                "{f}"
            );
        }
        for f in ["Des::new", "Rc4::new_from_slice", "Cipher::des_ecb"] {
            let h = match_rust_sink(f, "", &["k"], false).unwrap();
            assert_eq!(h.cwe, "CWE-327", "{f}");
        }
        assert!(sink("Sha256::new", &[]).is_none());
        assert!(sink("Context::new", &[]).is_none());
    }

    #[test]
    fn templates_and_eval() {
        assert_eq!(
            sink("Tera::one_off", &["tpl", "&ctx", "true"]),
            Some(("CWE-94", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("Tera::one_off", &["tpl", "&ctx", "false"]),
            Some(("CWE-79", SinkArgScope::All))
        );
        assert_eq!(
            sink("tera.render_str", &["tpl", "&ctx"]),
            Some(("CWE-94", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("tera.add_raw_template", &["\"n\"", "tpl"]),
            Some(("CWE-94", SinkArgScope::Index(1)))
        );
        assert_eq!(
            sink("hb.render_template", &["tpl", "&data"]),
            Some(("CWE-94", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("hb.register_escape_fn", &["handlebars::no_escape"]),
            Some(("CWE-79", SinkArgScope::Unconditional))
        );
        assert!(sink("hb.register_escape_fn", &["html_escape"]).is_none());
        assert_eq!(
            sink("env.template_from_str", &["src"]),
            Some(("CWE-94", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("env.add_template", &["\"n\"", "src"]),
            Some(("CWE-94", SinkArgScope::Index(1)))
        );
        // MiniJinja `render_named_str(name, source, ctx)` takes source at arg 1, not arg 0.
        assert_eq!(
            sink("env.render_named_str", &["\"page.html\"", "src", "&ctx"]),
            Some(("CWE-94", SinkArgScope::Index(1)))
        );
        assert_eq!(
            sink("env.set_auto_escape_callback", &["|_| AutoEscape::None"]),
            Some(("CWE-79", SinkArgScope::Unconditional))
        );
        // Askama `tpl.render()` and Tera `tera.render(name, &ctx)` auto-escape -> safe.
        assert!(sink("tpl.render", &[]).is_none());
        assert!(sink("tera.render", &["\"index.html\"", "&ctx"]).is_none());
        assert_eq!(
            sink("engine.eval", &["script"]),
            Some(("CWE-94", SinkArgScope::Index(0)))
        );
        assert_eq!(
            sink("lua.load", &["chunk"]),
            Some(("CWE-94", SinkArgScope::Index(0)))
        );
        assert!(sink("serde_json::from_str", &["s"]).is_none());
    }

    #[test]
    fn sanitizers_are_cwe_typed() {
        for f in [
            "ammonia::clean",
            "html_escape::encode_text",
            "askama_escape::escape",
            "htmlescape::encode_minimal",
        ] {
            assert_eq!(rust_sanitizer_mask(f, ""), Some(CWE_MASK_XSS), "{f}");
        }
        let h = rust_sanitizer_mask("ammonia::clean", "clean").unwrap();
        assert_eq!(h & (CWE_MASK_SQLI | CWE_MASK_CMDI | CWE_MASK_PATH), 0);
        // Bare names, single-quote-only escapers, and buffer wrappers are NOT sanitizers.
        assert_eq!(rust_sanitizer_mask("encode_text", ""), None);
        assert_eq!(rust_sanitizer_mask("encode_safe", ""), None);
        assert_eq!(rust_sanitizer_mask("maud::Escaper::new", ""), None);
        assert_eq!(
            rust_sanitizer_mask("html_escape::encode_double_quoted_attribute", ""),
            None
        );
        // urlencoding::encode is CRLF-only (no XSS or Redirect bit).
        assert_eq!(
            rust_sanitizer_mask("urlencoding::encode", ""),
            Some(CWE_MASK_CRLF)
        );
        // Basename/filename strippers are NOT CWE-22 path sanitizers.
        assert_eq!(
            rust_sanitizer_mask("Path::new(p).file_name", "file_name"),
            None
        );
        assert_eq!(rust_sanitizer_mask("field.file_name", "file_name"), None);
        assert_eq!(rust_sanitizer_mask("sanitize_filename::sanitize", ""), None);
        assert_eq!(
            rust_sanitizer_mask("shlex::try_quote", ""),
            Some(CWE_MASK_CMDI)
        );
        assert_eq!(
            rust_sanitizer_mask("uuid::Uuid::parse_str", ""),
            Some(CWE_MASK_ALL_INJECTION)
        );
        assert_eq!(rust_sanitizer_mask("MyUuid::parse_str", ""), None);
        assert_eq!(
            rust_sanitizer_mask("id.parse::<i64>", ""),
            Some(CWE_MASK_ALL_INJECTION)
        );
        assert_eq!(
            rust_sanitizer_mask("s.trim().parse::<u32>", "parse"),
            Some(CWE_MASK_ALL_INJECTION)
        );
        assert_eq!(rust_sanitizer_mask("s.parse::<Url>", ""), None);
        assert_eq!(rust_sanitizer_mask("Url::parse", "parse"), None);
        assert_eq!(rust_sanitizer_mask("regex::escape", ""), None);
        assert_eq!(
            rust_sanitizer_mask("ammonia::Builder::new().clean", "clean"),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(
            rust_sanitizer_mask("PathBuilder::new().clean", "clean"),
            None
        );
        assert_eq!(rust_sanitizer_mask("QueryBuilder::clean", "clean"), None);
        assert_eq!(rust_sanitizer_mask("fs::canonicalize", ""), None);
    }

    #[test]
    fn prefilter() {
        assert!(might_contain_rust_sink("let r = sqlx::query(&q)"));
        assert!(might_contain_rust_sink("Redirect::to(&next)"));
        assert!(might_contain_rust_sink("Command::new(bin)"));
        assert!(!might_contain_rust_sink(
            "fn add(a: i32, b: i32) -> i32 { a + b }"
        ));
    }
}
