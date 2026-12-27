//! Rust framework knowledge catalog for the Stage-2 polyglot verifier.
//!
//! Covers 125+ distinct Rust std modules and ecosystem crates/frameworks across web servers,
//! RPC, SSR frontends, template engines, SQL ORMs/drivers, NoSQL/graph/search stores, HTTP
//! clients, embedded scripting engines, process/filesystem/archive crates, weak crypto/TLS,
//! and CWE-typed sanitizers.
//!
//! Inputs are callee texts as produced by tree-sitter-rust (`func_txt` such as
//! `sqlx::query_as::<_, User>` or `Command::new("sh").arg`), the final method/function name
//! `mname` (recomputed when empty), and the source text of each positional argument.
//! Everything is pure string inspection: zero regex, zero I/O, zero AI.
//! `std::env::var` / `std::env::args` are NEVER attacker-tainted sources here.

mod data;
mod sanitizers;
mod sources;
mod system;
mod web;

#[cfg(test)]
mod tests;

use crate::verifier::eval::{
    CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XPATHI,
    CWE_MASK_XSS,
};
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

pub(crate) use sanitizers::rust_sanitizer_mask;
pub(crate) use sources::{is_rust_source_call, is_rust_source_param, is_warp_input_filter};

/// Authoritative list of modeled Rust std modules and ecosystem crates/frameworks.
/// Every entry has active matcher logic (source, sink, safe exemption, or CWE-typed sanitizer)
/// and unit test coverage in `tests.rs`.
#[allow(dead_code)]
pub(crate) const CATALOG_FRAMEWORKS: &[&str] = &[
    // Std & async runtimes
    "std::process",
    "std::fs",
    "tokio::fs",
    "tokio::process",
    "async-std",
    "async-process",
    "smol",
    // Web, RPC & SSR frontend frameworks
    "axum",
    "actix-web",
    "ntex",
    "rocket",
    "warp",
    "poem",
    "salvo",
    "tide",
    "hyper",
    "rouille",
    "gotham",
    "tower-http",
    "tonic",
    "volo",
    "viz",
    "pavex",
    "dropshot",
    "trillium",
    "thruster",
    "iron",
    "nickel",
    "maud",
    "yew",
    "leptos",
    "dioxus",
    "sycamore",
    // Template engines
    "tera",
    "askama",
    "handlebars",
    "minijinja",
    "horrorshow",
    "sailfish",
    "liquid",
    "rinja",
    "ramhorns",
    "tinytemplate",
    // SQL ORMs, query builders & drivers
    "sqlx",
    "diesel",
    "sea-orm",
    "sea-query",
    "rusqlite",
    "tokio-postgres",
    "postgres",
    "mysql",
    "mysql_async",
    "clickhouse",
    "deadpool-postgres",
    "bb8-postgres",
    "r2d2-sqlite",
    "libsql",
    "turso",
    "duckdb",
    "tiberius",
    "oracle",
    "odbc-api",
    // NoSQL, graph, search & cache
    "mongodb",
    "redis",
    "fred",
    "deadpool-redis",
    "scylla",
    "cassandra-cpp",
    "neo4rs",
    "surrealdb",
    "elasticsearch",
    "opensearch",
    // Outbound HTTP clients
    "reqwest",
    "ureq",
    "surf",
    "isahc",
    "attohttpc",
    "hyper-util",
    "awc",
    "cyper",
    "nyquest",
    "curl",
    "hreq",
    "minreq",
    // Embedded scripting, WASM & command wrappers
    "rhai",
    "mlua",
    "boa_engine",
    "deno_core",
    "v8",
    "rquickjs",
    "rune",
    "cel-interpreter",
    "wasmtime",
    "wasmer",
    "duct",
    "xshell",
    // Filesystem, archives, XML/XPath & LDAP
    "fs-err",
    "camino",
    "tempfile",
    "zip",
    "tar",
    "sxd-xpath",
    "quick-xml",
    "ldap3",
    // Weak crypto & TLS verification
    "md-5",
    "sha-1",
    "md4",
    "ripemd",
    "des",
    "rc4",
    "blowfish",
    "rc2",
    "openssl",
    "native-tls",
    "ring",
    // Sanitizers & escapers
    "ammonia",
    "html-escape",
    "htmlescape",
    "v_htmlescape",
    "html-sanitizer",
    "shell-escape",
    "shlex",
    "urlencoding",
    "percent-encoding",
    "uuid",
];

/// SSRF (CWE-918), NoSQLi (CWE-943), weak crypto (CWE-327/328), and TLS bypass (CWE-295)
/// have no sanitizer bit: mask 0 never refutes.
pub(super) const NO_SANITIZER_MASK: u32 = 0;

const RUST_SINK_TOKENS: &[&str] = &[
    // Process & shell execution
    "Command::new",
    ".arg(",
    ".args(",
    "duct::cmd",
    ".cmd(",
    // Filesystem, archives & serving files
    "fs::",
    "fs_err::",
    "File::open",
    "File::create",
    "OpenOptions",
    "NamedFile",
    "ServeFile",
    "ServeDir",
    "warp::fs::",
    "from_file",
    "send_file",
    "new_in(",
    "tempdir_in(",
    "tempfile_in(",
    ".unpack(",
    ".unpack_in(",
    ".extract(",
    ".by_name(",
    "read_dir_utf8",
    ".metadata(",
    "symlink_metadata",
    // Web HTML & redirects
    "Html",
    "PreEscaped",
    "from_html_unchecked",
    "inner_html",
    "dangerous_inner_html",
    "dangerously_set_inner_html",
    "html(",
    "Redirect",
    "redirect",
    "see_other",
    "temporary_redirect",
    "permanent_redirect",
    ".body(",
    ".with_body(",
    "LOCATION",
    "create_response",
    "Raw(",
    // SQL & ORMs
    "sqlx::",
    "query_as",
    "query_scalar",
    "raw_sql",
    "QueryBuilder",
    "sql_query",
    "sql::<",
    "dsl::sql",
    "Statement::from",
    "Statement::new",
    "execute_unprepared",
    "Expr::cust",
    ".execute(",
    ".execute_batch(",
    ".execute_transactional_batch(",
    ".batch_execute(",
    ".simple_query(",
    ".query(",
    ".query_row",
    ".query_one(",
    ".query_opt(",
    ".query_raw(",
    ".query_unpaged(",
    ".query_iter(",
    ".query_map(",
    ".prepare",
    ".prep(",
    ".query_drop(",
    ".exec_drop(",
    ".query_first(",
    ".query_first_opt(",
    ".query_fold",
    ".query_map_opt(",
    ".query_stream",
    ".exec_first(",
    ".exec_iter(",
    ".exec_map(",
    ".exec_batch(",
    ".statement(",
    ".push(",
    // NoSQL, graph, search, LDAP & XPath
    "$where",
    "$function",
    "$accumulator",
    "Script::new",
    "redis::cmd",
    "neo4rs::query",
    ".run(",
    ".custom(",
    ".custom_raw(",
    ".search(",
    "streaming_search",
    "evaluate_xpath",
    "sxd_xpath",
    ".build(",
    // Outbound HTTP & RPC clients
    "reqwest::",
    "ureq::",
    "surf::",
    "isahc::",
    "attohttpc::",
    "minreq::",
    "awc::",
    "cyper::",
    "nyquest::",
    "hreq::",
    "volo_http::",
    "from_shared(",
    ".url(",
    ".get(",
    ".post(",
    ".put(",
    ".patch(",
    ".delete(",
    ".head(",
    ".request(",
    "get_async(",
    "post_async(",
    // Weak crypto & TLS bypass
    "md5::",
    "Md5::",
    "Md4::",
    "Sha1::",
    "Ripemd",
    "MessageDigest::",
    "Des::",
    "TdesEde",
    "Rc4::",
    "Rc2::",
    "Blowfish::",
    "Cipher::des",
    "Cipher::rc4",
    "Cipher::rc2",
    "Cipher::bf_",
    "SHA1_FOR_LEGACY_USE_ONLY",
    "danger_accept_invalid_certs",
    "danger_accept_invalid_hostnames",
    "ssl_verify_peer",
    "ssl_verify_host",
    "SslVerifyMode::NONE",
    // ReDoS, JWT, weak PRNG
    "Regex::new",
    "RegexBuilder::new",
    "RegexSet::new",
    "fancy_regex::",
    "dangerous_insecure_decode",
    "insecure_decode",
    "insecure_disable_signature_validation",
    "EncodingKey::from_secret",
    "SmallRng",
    "seed_from_u64",
    // Templates & embedded scripting / WASM eval
    "Tera::one_off",
    "render_str",
    "add_raw_template",
    "render_template",
    "register_template_string",
    "template_from_str",
    "add_template",
    "render_named_str",
    "no_escape",
    "AutoEscape::None",
    "autoescape_on",
    "format_unescaped",
    "Template::new",
    "parse_file(",
    ".parse(",
    ".eval(",
    ".eval_expression(",
    ".eval_with_scope(",
    ".eval_with_options(",
    ".exec(",
    ".load(",
    "Source::from_bytes",
    "Source::from_reader",
    "Source::new",
    "Source::memory",
    "execute_script",
    "Script::compile",
    "Program::compile",
    "Module::new",
    "Module::from_file",
    ".compile(",
    // Unsafe memory / transmute & dynamic SQL format!
    "transmute",
    "from_raw_parts",
    "ptr::read",
    "ptr::copy_nonoverlapping",
    "SELECT ",
    "select ",
    "DELETE FROM",
    "delete from",
    "INSERT INTO",
    "insert into",
    "UPDATE ",
    "update ",
];

pub(super) const fn hit(
    cwe: &'static str,
    mask: u32,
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

pub(super) const fn sqli(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-89",
        CWE_MASK_SQLI,
        "otto.verifier.rust.sql-injection",
        message,
        scope,
    )
}

pub(super) const fn nosqli(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-943",
        NO_SANITIZER_MASK,
        "otto.verifier.rust.nosql-injection",
        message,
        scope,
    )
}

pub(super) const fn xss(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-79",
        CWE_MASK_XSS,
        "otto.verifier.rust.xss",
        message,
        scope,
    )
}

pub(super) const fn path(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-22",
        CWE_MASK_PATH,
        "otto.verifier.rust.path-traversal",
        message,
        scope,
    )
}

pub(super) const fn redirect(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-601",
        CWE_MASK_REDIRECT,
        "otto.verifier.rust.open-redirect",
        message,
        scope,
    )
}

pub(super) const fn code(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-94",
        CWE_MASK_CODE,
        "otto.verifier.rust.code-injection",
        message,
        scope,
    )
}

pub(super) const fn cmdi(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-78",
        CWE_MASK_CMDI,
        "otto.verifier.rust.command-injection",
        message,
        scope,
    )
}

pub(super) const fn ssrf(scope: SinkArgScope) -> FrameworkSinkHit {
    hit(
        "CWE-918",
        NO_SANITIZER_MASK,
        "otto.verifier.rust.ssrf",
        "Tainted URL reaches an outbound Rust HTTP client request.",
        scope,
    )
}

pub(super) const fn xpath(scope: SinkArgScope) -> FrameworkSinkHit {
    hit(
        "CWE-643",
        CWE_MASK_XPATHI,
        "otto.verifier.rust.xpath-injection",
        "Tainted XPath expression reaches Rust XML/XPath library.",
        scope,
    )
}

/// Removes whitespace and turbofish generics (`sqlx::query_as::<_, User>` -> `sqlx::query_as`,
/// `req.query::<String>` -> `req.query`) so chained calls spanning lines compare cleanly.
pub(super) fn normalize(func_txt: &str) -> String {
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
pub(super) fn split_callee(f: &str) -> (&str, &str) {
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
pub(super) fn tail_segment(recv: &str) -> &str {
    let r = recv.trim_end_matches("()");
    let start = r.rfind([':', '.']).map_or(0, |i| i + 1);
    let seg = &r[start..];
    seg.find('(').map_or(seg, |i| &seg[..i])
}

/// First identifier (`req` for `req.match_info().get`, `reqwest` for `reqwest::get`).
pub(super) fn root_ident(f: &str) -> &str {
    let t = f.trim_start_matches(['&', '*', '(']);
    let t = t
        .strip_prefix("mut")
        .filter(|r| r.starts_with(['*', '&', ' ']))
        .map_or(t, |r| r.trim_start_matches(['*', '&', ' ']));
    let end = t.find(['.', '(', ':', '[', ')']).unwrap_or(t.len());
    &t[..end]
}

/// `.`-separated call segments with parens stripped (`req.match_info().get` -> req, match_info, get).
pub(super) fn call_segments(f: &str) -> impl Iterator<Item = &str> {
    f.split('.').map(|s| s.find('(').map_or(s, |i| &s[..i]))
}

pub(super) fn resolve<'a>(f: &'a str, mname: &'a str) -> &'a str {
    let m = mname.trim();
    if m.is_empty() || m.contains(['<', '>', ':']) {
        split_callee(f).1
    } else {
        m
    }
}

fn rust_sink_ac() -> &'static aho_corasick::AhoCorasick {
    static AC: std::sync::OnceLock<aho_corasick::AhoCorasick> = std::sync::OnceLock::new();
    AC.get_or_init(|| super::build_ac(RUST_SINK_TOKENS))
}

/// Cheap substring prefilter for files that may contain a modeled Rust sink.
pub(crate) fn might_contain_rust_sink(src: &str) -> bool {
    rust_sink_ac().is_match(src)
}

pub(crate) fn rust_sink_lines(src: &str) -> Vec<u64> {
    super::sink_lines_for_ac(src, rust_sink_ac())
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
    if system::changes_only_lifetimes(func_txt) {
        return None;
    }
    let f = normalize(func_txt);
    let mname = resolve(&f, mname);
    system::match_rust_system_sink(&f, mname, args_txt)
        .or_else(|| web::match_rust_web_layer_sink(&f, mname, args_txt))
        .or_else(|| data::match_rust_data_sink(&f, func_txt, mname, args_txt))
}
