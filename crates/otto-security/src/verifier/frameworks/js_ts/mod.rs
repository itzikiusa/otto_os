//! JavaScript / TypeScript / Angular framework catalog (backend, frontend, edge/runtimes, ORMs,
//! SQL/NoSQL drivers, HTTP clients, headless browsers, template engines, crypto, and sanitizers).
//!
//! Soundness rules encoded across this module tree:
//! - `process.env` / `process.argv` are operator-controlled and NEVER sources.
//! - `RegExp.prototype.exec` (`/re/.exec(s)`, `pattern.exec(s)`) is NEVER a command sink: only
//!   `child_process`-style receivers (or a bare destructured `exec`) and `ssh2` receivers are.
//! - Parameterized SQL checks ONLY the SQL text (arg 0); Prisma `$queryRaw` / `$executeRaw`,
//!   Slonik `sql.type`, Kysely `selectFrom`, and tagged-template SQL arguments (`sql\`...\``) are
//!   never flagged.
//! - Auto-escaping / JSON responders (`res.json`, `NextResponse.json`, `c.json`, `c.text`,
//!   `res.render(view, data)` data, Fastify `reply.send` without an HTML content type) are never
//!   XSS sinks.
//! - Sanitizers are strictly CWE-typed and import-checked for bare names: HTML escapers set only
//!   `CWE_MASK_XSS`, shell quoting only `CWE_MASK_CMDI`. `path.basename` is NOT a path sanitizer
//!   (`basename("..") == ".."`), `mysql.escape` is NOT a SQLi sanitizer, `ldapEscape.dn` is NOT
//!   an LDAP-filter sanitizer, and path normalizers (`path.resolve`/`normalize`) are NOT
//!   sanitizers (see [`is_jsts_path_normalizer`]).
//! - CWE-918 (SSRF), CWE-943 (NoSQL), and CWE-327/328 (weak crypto) keep `mask == 0`.
//! - Unknown/unmodeled callees return `None`, never a clean verdict.
//!
//! Pure, deterministic string inspection: no regex, no I/O, no AI.

mod callee;
mod sanitizers;
mod sinks_data;
mod sinks_extra;
mod sinks_libs;
mod sinks_web;
mod sources;
#[cfg(test)]
mod tests;

use super::super::eval::AbstractValue;
use super::FrameworkSinkHit;
use callee::{method_or, Callee};

pub(crate) use sanitizers::{is_jsts_path_normalizer, jsts_sanitizer_mask};
pub(crate) use sinks_extra::has_nested_quantifier_redos;
pub(crate) use sinks_libs::{element_url_sink, jquery_url_sink, jsx_url_sink};
pub(crate) use sinks_web::is_fixed_host_url_expr;
pub(crate) use sinks_web::{
    match_jsts_assignment_sink, match_jsts_html_attr_sink, sets_one_prototype,
};
pub(crate) use sources::{
    is_jsts_source_call, is_jsts_source_member, is_jsts_source_param,
    jsts_source_destructured_bindings,
};

/// Distinct real-world JS / TS / Angular / Node / React / Vue frameworks and libraries with active
/// source, sink, safe-exemption, or CWE-typed sanitizer modeling in this catalog.
#[allow(dead_code)]
pub(crate) const CATALOG_FRAMEWORKS: &[&str] = &[
    // Backend web, meta, edge & RPC frameworks
    "express",
    "node:http",
    "next.js",
    "nuxt",
    "h3",
    "sveltekit",
    "nestjs",
    "routing-controllers",
    "tsoa",
    "type-graphql",
    "fastify",
    "koa",
    "hono",
    "hapi",
    "remix",
    "elysia",
    "adonisjs",
    "sails.js",
    "loopback",
    "feathersjs",
    "restify",
    "polka",
    "micro",
    "astro",
    "solidstart",
    "qwik-city",
    "tanstack-router",
    "gatsby",
    "meteor",
    "socket.io",
    "ws",
    "trpc",
    "apollo-server",
    "graphql-yoga",
    "mercurius",
    // Angular & frontend UI frameworks
    "react",
    "vue",
    "@angular/core",
    "@angular/platform-browser",
    "@angular/router",
    "@angular/common/http",
    "@angular/ssr",
    "ngrx",
    "analogjs",
    "lit",
    "jquery",
    "cheerio",
    // JS/TS runtimes & edge platforms
    "node:core",
    "deno",
    "bun",
    "cloudflare-workers",
    // SQL ORMs, query builders, SQL drivers & NoSQL databases
    "prisma",
    "sequelize",
    "typeorm",
    "knex",
    "drizzle-orm",
    "kysely",
    "slonik",
    "mikro-orm",
    "objection.js",
    "bookshelf.js",
    "waterline",
    "pg",
    "mysql2",
    "better-sqlite3",
    "sqlite3",
    "pg-promise",
    "postgres.js",
    "mssql",
    "tedious",
    "oracledb",
    "duckdb-node",
    "cassandra-driver",
    "@clickhouse/client",
    "mongodb",
    "mongoose",
    "ioredis",
    "node-redis",
    "@elastic/elasticsearch",
    "@opensearch-project/opensearch",
    "neo4j-driver",
    "couchbase",
    // HTTP clients, browsers, process & filesystem libraries
    "node-fetch",
    "cross-fetch",
    "axios",
    "got",
    "undici",
    "ky",
    "needle",
    "superagent",
    "ofetch",
    "wretch",
    "bent",
    "phin",
    "playwright",
    "puppeteer",
    "execa",
    "shelljs",
    "zx",
    "cross-spawn",
    "ssh2",
    "fs-extra",
    // Template engines, VM, serialization, XML, XPath, LDAP & crypto
    "ejs",
    "pug",
    "handlebars",
    "nunjucks",
    "lodash",
    "underscore",
    "mustache",
    "dot",
    "eta",
    "liquidjs",
    "twig",
    "swig",
    "marko",
    "vm2",
    "isolated-vm",
    "node-serialize",
    "serialize-javascript",
    "js-yaml",
    "libxmljs",
    "xpath",
    "ldapjs",
    "crypto-js",
    // Security & sanitizer libraries
    "dompurify",
    "isomorphic-dompurify",
    "sanitize-html",
    "he",
    "xss",
    "xss-filters",
    "validator",
    "escape-html",
    "escape-goat",
    "insane",
    "entities",
    "html-entities",
    "pg-format",
    "sqlstring",
    "shell-quote",
    "shell-escape",
    "shescape",
    "sanitize-filename",
    "ldap-escape",
];

/// Zero-alloc call-level prefilter built once from [`JSTS_SINK_TOKENS`] (with
/// leading `.` and trailing `(` stripped so bare callee/method slices match).
fn jsts_call_ac() -> &'static aho_corasick::AhoCorasick {
    static AC: std::sync::OnceLock<aho_corasick::AhoCorasick> = std::sync::OnceLock::new();
    AC.get_or_init(|| {
        let pats: Vec<&str> = JSTS_SINK_TOKENS
            .iter()
            .filter_map(|&t| {
                let s = t.trim_start_matches('.').trim_end_matches('(');
                (!s.is_empty()).then_some(s)
            })
            .collect();
        aho_corasick::AhoCorasickBuilder::new()
            .ascii_case_insensitive(true)
            .build(pats)
            .expect("static JSTS call prefilter builds")
    })
}

/// Matches a JS/TS/Angular framework security sink. `args` are the evaluated positional arguments;
/// `raw_call_txt` is the call (or argument-list) source text, used for option / content-type /
/// tagged-template inspection. Returns `None` for safe or unmodeled callees.
pub(crate) fn match_jsts_sink(
    func_txt: &str,
    mname: &str,
    args: &[AbstractValue],
    raw_call_txt: &str,
) -> Option<FrameworkSinkHit> {
    let ac = jsts_call_ac();
    if !ac.is_match(func_txt)
        && (mname.is_empty() || !ac.is_match(mname))
        && !ac.is_match(raw_call_txt)
    {
        return None;
    }
    let c = Callee::parse(func_txt);
    let m = method_or(&c, mname);
    sinks_extra::command_sink(&c, m)
        .filter(|_| !sinks_extra::is_fixed_program_with_arg_list(&c, m, args, raw_call_txt))
        .or_else(|| sinks_extra::code_sink(&c, m, raw_call_txt))
        .or_else(|| sinks_data::sql_sink(&c, m, raw_call_txt))
        .or_else(|| sinks_data::nosql_sink(&c, m, raw_call_txt))
        .or_else(|| sinks_extra::path_sink(&c, m, raw_call_txt))
        .or_else(|| sinks_web::xss_sink(&c, m, args, raw_call_txt))
        .or_else(|| sinks_web::redirect_sink(&c, m, args, raw_call_txt))
        .or_else(|| sinks_web::ssrf_sink(&c, m, raw_call_txt))
        .or_else(|| sinks_extra::crypto_sink(&c, m, args, raw_call_txt))
        .or_else(|| sinks_extra::jwt_sink(&c, m, args, raw_call_txt))
        .or_else(|| sinks_extra::redos_sink(&c, m, args, raw_call_txt))
        .or_else(|| sinks_extra::misc_sink(&c, m, raw_call_txt))
        .or_else(|| sinks_libs::library_sink(&c, m, args, raw_call_txt))
}

/// Fast prefilter: false only when `src` cannot contain any sink modeled in this catalog.
const JSTS_SINK_TOKENS: &[&str] = &[
    // ORM / SQL / NoSQL / Redis / Search / Graph
    "batch(",
    "mapReduce",
    "$function",
    "$accumulator",
    "aggregate",
    "find",
    "count",
    "delete",
    "update",
    "toPath",
    "SVG",
    "HTTP",
    "wretch",
    "Database",
    "sendCommand",
    ".call(",
    ".search(",
    ".get(",
    "command(",
    "query",
    "Query",
    "execute(",
    "prepare(",
    ".run(",
    ".all(",
    ".each(",
    "unsafe(",
    "Raw",
    "raw(",
    "literal(",
    "$where",
    ".any(",
    ".one(",
    ".many(",
    ".none(",
    "OrNone(",
    ".multi(",
    ".result(",
    "Where(",
    "where(",
    "having(",
    "Having(",
    "rderBy(",
    "roupBy(",
    "elect(",
    // command / code / VM / templates
    "exec",
    "spawn",
    "crossSpawn",
    "fork(",
    ".$",
    "zx.",
    "eval",
    "Function(",
    "setTimeout(",
    "setInterval(",
    "vm.",
    "vm2",
    "VM.",
    "NodeVM",
    "runIn",
    "compileFunction",
    "require(",
    "import(",
    "render",
    "compile",
    "template(",
    "SafeString",
    "parseAndRender",
    "liquid",
    "twig(",
    "marko",
    "addInitScript",
    // path / fs / edge storage
    "File",
    "Stream",
    "unlink",
    "rm(",
    "rmSync",
    "rmdir",
    "readdir",
    "open",
    "truncate",
    "mkdir",
    "Json",
    "remove",
    "copy",
    "cp(",
    "cpSync",
    "rename",
    "move",
    "link",
    "download(",
    "BUCKET",
    "bucket",
    "Bun.",
    "Deno.",
    // xss / DOM / browser
    ".send(",
    "status(5",
    "status: 5",
    "SERVER_ERROR",
    "ServerError",
    "HttpException",
    ", 500",
    "sendRaw",
    ".write(",
    ".end(",
    "writeln(",
    "html(",
    "response(",
    "Response",
    "send(",
    "HTML",
    "bypassSecurityTrust",
    "createElement",
    "h(",
    "Fragment",
    "setProperty",
    "setAttribute",
    "setContent",
    "innerHTML",
    "outerHTML",
    "set:html",
    "srcdoc",
    "ctx.body",
    "context.body",
    "response.body",
    "Mustache",
    "mustache",
    "prepend(",
    "after(",
    "before(",
    "replaceWith(",
    "parseHTML",
    "serialize(",
    // redirect
    "edirect",
    "location",
    "Location",
    "etHeader",
    ".set(",
    "header(",
    "append(",
    "writeHead",
    "navigateTo",
    "navigateByUrl",
    ".open(",
    // ssrf / network / headless browser
    "fetch",
    "Fetch",
    "axios",
    "got",
    "request(",
    "ky",
    "needle",
    "superagent",
    "undici",
    "http",
    "phin",
    "bent(",
    ".goto(",
    "WebSocket",
    // crypto / jwt / redos / prototype-pollution / deser / xml / xpath / ldap
    "createHash",
    "createCipher",
    "createDecipher",
    "CryptoJS",
    "cryptoJs",
    "cryptoJS",
    "jwt.",
    "jsonwebtoken",
    "RegExp",
    "+)",
    "*)",
    "__proto__",
    "prototype",
    "] =",
    "]=",
    "unserialize",
    "FULL_SCHEMA",
    "xpath",
    "evaluate",
    "parseXml",
    // smaller libraries, AngularJS, URL attributes and filters
    "rimraf",
    "mkdirp",
    "trustAs",
    "$apply",
    "$watch",
    "$compile",
    "$parse",
    "$interpolate",
    "_compile",
    "openExternal",
    "require(",
    "WebView",
    "$(",
    "jQuery(",
    "angular.element",
    "createContextualFragment",
    "SafeString",
    "HTMLUnsafe",
    "pipeStdout",
    "pipeStderr",
    "pipeAll",
    "JSDOM",
    "router.",
    "render",
    "where",
    "distinct",
    "pdf",
    "screenshot",
    "sendMail",
    "Worker(",
    "importScripts",
    "makeDirectory",
    ".mv(",
    "href",
    "$`",
    "})`",
    "text",
    "exec",
    "prepare",
    "yaml",
    "fromURL",
    ".attr(",
    ".href",
    ".src",
    ".action",
    ".formaction",
    ".data",
    "replace(",
    "window[",
    "sql",
    "QueryString",
    "Statement",
    "Expression",
    "romisify",
];

fn jsts_sink_ac() -> &'static aho_corasick::AhoCorasick {
    static AC: std::sync::OnceLock<aho_corasick::AhoCorasick> = std::sync::OnceLock::new();
    AC.get_or_init(|| super::build_ac(JSTS_SINK_TOKENS))
}

/// Fast prefilter: false only when `src` cannot contain any sink modeled in this catalog.
pub(crate) fn might_contain_jsts_sink(src: &str) -> bool {
    jsts_sink_ac().is_match(src)
}

pub(crate) fn jsts_sink_lines(src: &str) -> Vec<u64> {
    super::sink_lines_for_ac(src, jsts_sink_ac())
}
