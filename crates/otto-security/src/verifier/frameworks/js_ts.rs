//! JavaScript / TypeScript framework catalog (backend, frontend, ORMs, template engines).
//!
//! Frameworks are ordered from most used to niche:
//! 1. Express (+ Node `http`)
//! 2. Next.js (App + Pages Router)
//! 3. React
//! 4. Angular
//! 5. Vue / Nuxt (h3)
//! 6. Svelte / SvelteKit
//! 7. NestJS (+ routing-controllers, tsoa, TypeGraphQL)
//! 8. Fastify
//! 9. Koa
//! 10. Hono / Hapi / Remix
//! 11. Prisma / Sequelize / TypeORM / Knex / pg / mysql2 / better-sqlite3 / pg-promise /
//!     postgres.js / Drizzle / Mongoose
//! 12. Node.js core (child_process, vm, fs, crypto, http(s)) + HTTP clients (fetch, axios, got,
//!     undici, ky, needle)
//! 13. Template engines: EJS, Pug, Handlebars, Nunjucks, Lodash/Underscore, Mustache, doT
//! 14. Sanitizer libraries (DOMPurify, sanitize-html, he, xss, validator, shell-quote, sqlstring)
//!
//! Soundness rules encoded here:
//! - `process.env` / `process.argv` are operator-controlled and NEVER sources.
//! - `RegExp.prototype.exec` (`/re/.exec(s)`, `pattern.exec(s)`) is NEVER a command sink: only
//!   `child_process`-style receivers (or a bare destructured `exec`) are.
//! - Parameterized SQL checks ONLY the SQL text (arg 0); Prisma `$queryRaw` / `$executeRaw`
//!   tagged templates and any tagged-template SQL argument (`sql\`...\``) are never flagged.
//! - Auto-escaping / JSON responders (`res.json`, `NextResponse.json`, `c.json`, `c.text`,
//!   `res.render(view, data)` data, Fastify `reply.send` without an HTML content type) are never
//!   XSS sinks.
//! - Sanitizers are strictly CWE-typed and import-checked for bare names: HTML escapers set only
//!   `CWE_MASK_XSS`, shell quoting only `CWE_MASK_CMDI`. `path.basename` is NOT a path sanitizer
//!   (`basename("..") == ".."`), and path normalizers (`path.resolve`/`normalize`) are NOT
//!   sanitizers (see [`is_jsts_path_normalizer`]).
//! - Unknown/unmodeled callees return `None`, never a clean verdict.
//!
//! Pure, deterministic string inspection: no regex, no I/O.

use std::collections::HashSet;

use super::super::eval::{
    is_weak_hash_algorithm, AbstractValue, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_CRLF,
    CWE_MASK_DESER, CWE_MASK_LDAPI, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI,
    CWE_MASK_XPATHI, CWE_MASK_XSS, CWE_MASK_XXE,
};
use super::{contains_any, FrameworkSinkHit, SinkArgScope};

/// CWE classes with no dedicated sanitizer bit (SSRF CWE-918, NoSQL CWE-943, weak crypto
/// CWE-327/328): mask 0 means no CWE-typed sanitizer can ever refute the finding.
const MASK_NONE: u16 = 0;

// ---------------------------------------------------------------------------------------------
// Callee parsing
// ---------------------------------------------------------------------------------------------

/// A normalized callee / member path: `this.` stripped, optional chaining (`?.`) and TS non-null
/// (`!.`) folded to `.`, insignificant whitespace removed, and split on top-level dots only (dots
/// inside call arguments, brackets or string literals never split a segment).
struct Callee {
    /// Raw top-level segments (`type('text/html')`, `query['id']`).
    segs: Vec<String>,
    /// Segment base names (call arguments, subscripts and TS generics stripped).
    bases: Vec<String>,
    /// Lower-cased normalized text, for content-type / option inspection.
    lower: String,
    /// The original expression started with `this.` (e.g. Angular `this.http.get`).
    had_this: bool,
}

impl Callee {
    fn parse(txt: &str) -> Self {
        let mut s = squash_ws(txt).replace("?.", ".").replace("!.", ".");
        let had_this = s.starts_with("this.");
        if had_this {
            s.replace_range(..5, "");
        }
        let segs = split_top_level(&s, '.');
        let bases = segs.iter().map(|g| seg_base(g).to_owned()).collect();
        Self {
            segs,
            bases,
            lower: s.to_ascii_lowercase(),
            had_this,
        }
    }

    fn n(&self) -> usize {
        self.bases.len()
    }

    fn bare(&self) -> bool {
        self.bases.len() == 1
    }

    fn root(&self) -> &str {
        self.bases.first().map_or("", String::as_str)
    }

    fn method(&self) -> &str {
        self.bases.last().map_or("", String::as_str)
    }

    /// Base name of the segment immediately left of the method (`cookies` in `cookies().get`).
    fn recv(&self) -> &str {
        match self.bases.len() {
            0 | 1 => "",
            n => self.bases[n - 2].as_str(),
        }
    }

    /// Raw text of the receiver segment (`cookies()` in `cookies().get`).
    fn recv_seg(&self) -> &str {
        match self.segs.len() {
            0 | 1 => "",
            n => self.segs[n - 2].as_str(),
        }
    }

    fn root_in(&self, set: &[&str]) -> bool {
        set.contains(&self.root())
    }

    /// Dotted base path (`req.query.id` for `req.query['id']`).
    fn path(&self) -> String {
        self.bases.join(".")
    }
}

/// Removes whitespace except a single space between two identifier characters (`new URL`).
fn squash_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            pending_ws = true;
            continue;
        }
        if pending_ws && is_ident_char(ch) && out.chars().last().is_some_and(is_ident_char) {
            out.push(' ');
        }
        pending_ws = false;
        out.push(ch);
    }
    out
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Splits `s` on `sep` occurring at bracket depth 0 and outside string/template literals.
fn split_top_level(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in s.chars() {
        if let Some(q) = quote {
            cur.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' | '`' => quote = Some(ch),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
        if ch == sep && depth == 0 {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    out.push(cur);
    out
}

fn seg_base(seg: &str) -> &str {
    let end = seg.find(['(', '[', '<']).unwrap_or(seg.len());
    seg[..end].trim()
}

/// Inner text of the trailing top-level `( ... )` group of a call or argument-list text.
fn call_args_inner(raw: &str) -> Option<&str> {
    let t = raw.trim();
    if !t.ends_with(')') {
        return None;
    }
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut open_at = None;
    for (i, ch) in t.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' | '`' => quote = Some(ch),
            '(' | '[' | '{' => {
                if depth == 0 && ch == '(' {
                    open_at = Some(i);
                }
                depth += 1;
            }
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
    }
    open_at.map(|o| &t[o + 1..t.len() - 1])
}

/// Raw text of positional argument `idx` (trimmed), if recoverable from `raw_call_txt`.
fn arg_text(raw: &str, idx: usize) -> Option<String> {
    let inner = call_args_inner(raw)?;
    split_top_level(inner, ',')
        .into_iter()
        .nth(idx)
        .map(|a| a.trim().to_owned())
        .filter(|a| !a.is_empty())
}

/// `sql\`...\``, `Prisma.sql\`...\``, `html\`...\``: a tagged template whose tag binds the
/// interpolations as parameters / escapes them. A plain template literal (`` `...${x}` ``) is
/// NOT tagged.
fn is_tagged_template(arg: &str) -> bool {
    match arg.find('`') {
        Some(0) | None => false,
        Some(i) => arg[..i]
            .chars()
            .last()
            .is_some_and(|c| is_ident_char(c) || c == '.'),
    }
}

fn is_object_or_array_literal(arg: &str) -> bool {
    arg.starts_with('{') || arg.starts_with('[')
}

fn is_function_literal(arg: &str) -> bool {
    arg.contains("=>") || arg.starts_with("function") || arg.starts_with("async")
}

fn const_str(v: Option<&AbstractValue>) -> Option<&str> {
    match v {
        Some(AbstractValue::ConstStr(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn method_or<'c>(c: &'c Callee, mname: &'c str) -> &'c str {
    let m = c.method();
    if m.is_empty() {
        mname.trim()
    } else {
        m
    }
}

fn hit(
    cwe: &'static str,
    mask: u16,
    rule_id: &'static str,
    message: &'static str,
    scope: SinkArgScope,
) -> Option<FrameworkSinkHit> {
    Some(FrameworkSinkHit {
        cwe,
        mask,
        rule_id,
        message,
        scope,
    })
}

// ---------------------------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------------------------

/// NestJS / routing-controllers / tsoa / TypeGraphQL parameter decorators binding attacker input.
/// `@Req()` / `@Request()` are deliberately absent: the whole request object also carries
/// server-trusted state (`req.user`, `req.session`); its attacker-controlled members
/// (`req.query`, `req.body`, ...) are sources through [`is_jsts_source_member`] regardless.
const SOURCE_DECORATORS: &[&str] = &[
    "@Query(",
    "@Param(",
    "@Body(",
    "@Headers(",
    "@Cookies(",
    "@HostParam(",
    "@UploadedFile(",
    "@UploadedFiles(",
    "@MessageBody(",
    "@Args(",
    "@Arg(",
    "@QueryParam(",
    "@QueryParams(",
    "@BodyParam(",
    "@HeaderParam(",
    "@HeaderParams(",
    "@CookieParam(",
    "@CookieParams(",
    "@Params(",
    "@Path(",
    "@Header(",
    "@BodyProp(",
    "@FormField(",
];

/// NestJS pipes that coerce the bound value into a number / boolean / UUID / enum member.
const COERCING_PIPES: &[&str] = &[
    "ParseIntPipe",
    "ParseFloatPipe",
    "ParseBoolPipe",
    "ParseUUIDPipe",
    "ParseEnumPipe",
    // LoopBack 4 `@param.path.number('id')` / `@param.query.integer` / `.boolean` coerce too.
    ".number(",
    ".integer(",
    ".boolean(",
];

/// LoopBack 4 parameter decorators (`@param.query.string('q')`, `@requestBody()`).
const LOOPBACK_DECORATORS: &[&str] = &[
    "@param.query.",
    "@param.path.",
    "@param.header.",
    "@param.cookie.",
    "@param.query(",
    "@param.path(",
    "@param(",
    "@requestBody(",
];

/// Keys of a destructured route-handler / page / load parameter that carry request data
/// (Next.js `{ params, searchParams }`, SvelteKit/Remix `{ params, url, request, cookies }`).
const DESTRUCTURED_SOURCE_KEYS: &[&str] = &[
    "params",
    "searchParams",
    "query",
    "url",
    "request",
    "cookies",
    "headers",
    "body",
    // tRPC procedure resolvers `({ input, ctx })`.
    "input",
    // Qwik City request events `({ params, query, cookie })`.
    "cookie",
];

/// A destructured pattern is only treated as a framework handler parameter when it binds at
/// least one of these unambiguous request keys (a bare `{ url }` helper argument is not).
const DESTRUCTURED_STRONG_KEYS: &[&str] = &["params", "searchParams", "request", "input"];

/// graphql-codegen resolver argument types (`args: QueryUserArgs`, `{ id }: MutationDeleteArgs`)
/// used by Apollo Server / GraphQL Yoga / Mercurius resolvers.
fn is_graphql_args_type(compact: &str) -> bool {
    let ty = compact.rsplit(':').next().unwrap_or("");
    let ty = ty.split('=').next().unwrap_or("");
    ty.len() > 4
        && ty.ends_with("Args")
        && (ty.starts_with("Query") || ty.starts_with("Mutation") || ty.starts_with("Subscription"))
        && ty.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Returns true when a function parameter declaration binds attacker-controlled request data:
/// NestJS-style decorators (`@Query('q') q: string`, `@Body() dto`) without a coercing pipe, or a
/// destructured handler parameter whose keys are ALL request-derived (`{ params, searchParams }`).
pub(crate) fn is_jsts_source_param(param_txt: &str) -> bool {
    let compact: String = param_txt.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.contains("process.") {
        return false;
    }
    if compact.starts_with('@') {
        return (contains_any(&compact, SOURCE_DECORATORS)
            || contains_any(&compact, LOOPBACK_DECORATORS))
            && !contains_any(&compact, COERCING_PIPES);
    }
    if compact.contains(':') && is_graphql_args_type(&compact) {
        return true;
    }
    let keys = destructured_keys(param_txt);
    !keys.is_empty()
        && keys
            .iter()
            .any(|(k, _)| DESTRUCTURED_STRONG_KEYS.contains(&k.as_str()))
        && keys
            .iter()
            .all(|(k, _)| DESTRUCTURED_SOURCE_KEYS.contains(&k.as_str()))
}

/// For a destructured handler parameter (`{ params, locals }: PageServerLoadEvent`), returns the
/// local binding names that hold request data (`["params"]`). Empty unless the pattern binds a
/// strong request key. Nested patterns under a source key bind every nested name
/// (`{ params: { id } }` -> `["id"]`); renames bind the alias (`{ params: p }` -> `["p"]`).
pub(crate) fn jsts_source_destructured_bindings(param_txt: &str) -> Vec<String> {
    let keys = destructured_keys(param_txt);
    if !keys
        .iter()
        .any(|(k, _)| DESTRUCTURED_STRONG_KEYS.contains(&k.as_str()))
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (key, value) in &keys {
        if !DESTRUCTURED_SOURCE_KEYS.contains(&key.as_str()) {
            continue;
        }
        if value.starts_with('{') {
            out.extend(destructured_keys(value).into_iter().map(|(k, v)| {
                if v.is_empty() || v.starts_with('{') {
                    k
                } else {
                    v
                }
            }));
        } else if value.is_empty() {
            out.push(key.clone());
        } else {
            out.push(value.clone());
        }
    }
    out
}

/// Parses the top-level `{ ... }` object pattern of `txt` into `(key, value)` pairs, where
/// `value` is the rename / nested pattern (empty for shorthand). Rest elements are skipped.
fn destructured_keys(txt: &str) -> Vec<(String, String)> {
    let t = txt.trim();
    if !t.starts_with('{') {
        return Vec::new();
    }
    let mut depth = 0i32;
    let mut end = None;
    for (i, ch) in t.char_indices() {
        match ch {
            '{' | '[' | '(' => depth += 1,
            '}' | ']' | ')' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(end) = end else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in split_top_level(&t[1..end], ',') {
        let e = entry.trim();
        if e.is_empty() || e.starts_with("...") {
            continue;
        }
        let mut kv = split_top_level(e, ':').into_iter();
        let key = kv.next().unwrap_or_default();
        let key = key.split('=').next().unwrap_or("").trim().to_owned();
        let value = kv.collect::<Vec<_>>().join(":");
        let value = if value.trim_start().starts_with('{') {
            value.trim().to_owned()
        } else {
            value.split('=').next().unwrap_or("").trim().to_owned()
        };
        if !key.is_empty() {
            out.push((key, value));
        }
    }
    out
}

/// Attacker-controlled member paths, matched on dotted segment boundaries.
const SOURCE_MEMBER_PREFIXES: &[&str] = &[
    // Express / Fastify / Hapi / Next.js Pages API / Node http.
    "req.query",
    "req.body",
    "req.params",
    "req.headers",
    "req.cookies",
    "req.files",
    "req.file",
    "req.url",
    "req.originalUrl",
    "req.path",
    "req.hostname",
    "req.rawBody",
    "req.nextUrl",
    "request.query",
    "request.body",
    "request.params",
    "request.headers",
    "request.cookies",
    "request.files",
    "request.url",
    "request.path",
    "request.hostname",
    "request.payload",
    "request.state",
    "request.raw.headers",
    "request.raw.url",
    "request.nextUrl",
    // Koa (+ koa-router / koa-body).
    "ctx.query",
    "ctx.params",
    "ctx.headers",
    "ctx.header",
    "ctx.querystring",
    "ctx.url",
    "ctx.originalUrl",
    "ctx.path",
    "ctx.href",
    "ctx.search",
    "ctx.request.body",
    "ctx.request.query",
    "ctx.request.headers",
    "ctx.request.header",
    "ctx.request.files",
    "ctx.request.querystring",
    "ctx.request.url",
    "ctx.req.headers",
    "ctx.req.url",
    // Next.js getServerSideProps context.
    "context.query",
    "context.params",
    "context.resolvedUrl",
    "context.req.headers",
    "context.req.cookies",
    "context.req.url",
    "props.searchParams",
    // Nuxt / h3 and SvelteKit request events.
    "event.context.params",
    "event.node.req.headers",
    "event.node.req.url",
    "event.path",
    "event.params",
    "event.url",
    "event.request.headers",
    "event.request.url",
    // SvelteKit page stores.
    "$page.params",
    "$page.url",
    "page.params",
    "page.url",
    // Astro components / endpoints.
    "Astro.params",
    "Astro.url",
    "Astro.request.headers",
    "Astro.request.url",
    // Qwik City request events and `useLocation()`.
    "requestEvent.query",
    "requestEvent.params",
    "requestEvent.url",
    "requestEvent.request.headers",
    "useLocation.params",
    "useLocation.url",
    // Next.js App Router `searchParams` prop, SolidStart `const [searchParams] = ...`.
    "searchParams",
    // tRPC `(opts) => opts.input`.
    "opts.input",
    // Next.js Pages Router / Vue Router.
    "router.query",
    "router.asPath",
    "router.currentRoute.value.query",
    "router.currentRoute.value.params",
    // Browser DOM.
    "window.location",
    "document.location",
    "location.search",
    "location.hash",
    "location.href",
    "location.pathname",
    "document.URL",
    "document.documentURI",
    "document.baseURI",
    "document.referrer",
    "document.cookie",
    "window.name",
];

/// Route-object fields carrying URL data (Vue `route.query`, Angular `route.queryParams`).
const ROUTE_FIELDS: &[&str] = &[
    "query",
    "params",
    "hash",
    "fullPath",
    "queryParams",
    "fragment",
    "queryParamMap",
    "paramMap",
];

/// Angular `ActivatedRoute.snapshot` fields carrying URL data.
const SNAPSHOT_FIELDS: &[&str] = &[
    "queryParams",
    "params",
    "fragment",
    "queryParamMap",
    "paramMap",
    "url",
];

/// Returns true when a member-access expression reads attacker-controlled request / URL data.
pub(crate) fn is_jsts_source_member(txt: &str) -> bool {
    let c = Callee::parse(txt);
    if c.root() == "process" || c.n() < 2 || matches!(c.method(), "length" | "byteLength") {
        return false;
    }
    let path = c.path();
    if SOURCE_MEMBER_PREFIXES
        .iter()
        .any(|p| path == *p || (path.starts_with(p) && path.as_bytes()[p.len()] == b'.'))
    {
        return true;
    }
    // Angular `this.route.snapshot.queryParams` / `activatedRoute.snapshot.paramMap`.
    let is_route = |b: &str| {
        let l = b.to_ascii_lowercase();
        l.contains("route") && !l.contains("router")
    };
    for i in 1..c.n().saturating_sub(1) {
        if c.bases[i] == "snapshot"
            && is_route(&c.bases[i - 1])
            && SNAPSHOT_FIELDS.contains(&c.bases[i + 1].as_str())
        {
            return true;
        }
    }
    // Vue `route.query` / `$route.params` / `useRoute().query`, Angular `route.queryParams`.
    is_route(c.root()) && ROUTE_FIELDS.contains(&c.bases[1].as_str())
}

/// Bare (imported) helpers returning request data: Nuxt/h3, Hono cookie helper, Vue/Next/React
/// Router hooks.
const BARE_SOURCE_CALLS: &[&str] = &[
    "getQuery",
    "getValidatedQuery",
    "readBody",
    "readValidatedBody",
    "readRawBody",
    "readFormData",
    "readMultipartFormData",
    "getRouterParam",
    "getRouterParams",
    "getValidatedRouterParams",
    "getCookie",
    "parseCookies",
    "getRequestHeader",
    "getRequestHeaders",
    "getHeader",
    "getHeaders",
    "getRequestURL",
    "useRoute",
    "useSearchParams",
    "useParams",
    "useLocation",
];

/// Hono `c.req.*` accessors.
const HONO_REQ_METHODS: &[&str] = &[
    "query",
    "queries",
    "param",
    "header",
    "valid",
    "parseBody",
    "json",
    "formData",
    "text",
    "arrayBuffer",
    "blob",
];

/// Returns true when a call returns attacker-controlled request data.
pub(crate) fn is_jsts_source_call(func_txt: &str, mname: &str) -> bool {
    let c = Callee::parse(func_txt);
    if c.root() == "process" {
        return false;
    }
    let m = method_or(&c, mname);
    if c.bare() {
        return BARE_SOURCE_CALLS.contains(&m);
    }
    let (root, recv) = (c.root(), c.recv());
    // Express `req.get('X')` / `req.header('X')` / `req.param('id')`.
    if c.n() == 2 && matches!(root, "req" | "request") && matches!(m, "get" | "header" | "param") {
        return true;
    }
    // Fetch API `Request` bodies: Next.js route handlers, SvelteKit, Remix, Hono `c.req.json()`.
    if matches!(recv, "req" | "request")
        && matches!(m, "json" | "formData" | "text" | "arrayBuffer" | "blob")
    {
        return true;
    }
    // Hono `c.req.query('q')` / `c.req.param('id')` / `c.req.valid('json')`.
    if recv == "req" && matches!(root, "c" | "ctx" | "context") && HONO_REQ_METHODS.contains(&m) {
        return true;
    }
    // Koa `ctx.get('X-Header')` / `ctx.request.get('X')`.
    if matches!(root, "ctx" | "context") && m == "get" && (c.n() == 2 || recv == "request") {
        return true;
    }
    if is_request_accessor_call(&c, m) {
        return true;
    }
    if !matches!(m, "get" | "getAll") {
        return false;
    }
    // Next.js `cookies().get`, SvelteKit/Astro `cookies.get`, Koa `ctx.cookies.get`, js-cookie,
    // Qwik `requestEvent.cookie.get`.
    if matches!(recv, "cookies" | "Cookies")
        || (recv == "cookie" && matches!(root, "requestEvent" | "event" | "ev" | "cookie"))
    {
        return true;
    }
    // Qwik `requestEvent.query.get('q')` (a URLSearchParams).
    if recv == "query" && matches!(root, "requestEvent" | "event" | "ev" | "query") {
        return true;
    }
    // Next.js `headers().get`, Fetch `request.headers.get`.
    if recv == "headers"
        && (c.recv_seg().ends_with(')')
            || matches!(root, "req" | "request" | "event" | "ctx" | "c" | "context"))
    {
        return true;
    }
    // `url.searchParams.get`, `useSearchParams().get`, `new URLSearchParams(location.search).get`,
    // Angular `route.snapshot.paramMap.get` / `queryParamMap.get`.
    matches!(
        recv,
        "searchParams" | "useSearchParams" | "paramMap" | "queryParamMap"
    ) || recv.ends_with("URLSearchParams")
}

/// AdonisJS `HttpContext.request` accessors.
const ADONIS_REQUEST_METHODS: &[&str] = &[
    "input",
    "all",
    "only",
    "except",
    "qs",
    "body",
    "params",
    "cookie",
    "file",
    "files",
    "allFiles",
    "raw",
    "original",
    "url",
    "completeUrl",
    "headers",
];

/// Request accessor METHODS of AdonisJS (`request.input('q')`, `request.all()`), Sails.js
/// (`req.allParams()`) and LoopBack/Express-style `req.header`.
fn is_request_accessor_call(c: &Callee, m: &str) -> bool {
    c.n() == 2
        && ((c.root() == "request" && ADONIS_REQUEST_METHODS.contains(&m))
            || (c.root() == "req" && m == "allParams"))
}

// ---------------------------------------------------------------------------------------------
// Sanitizers
// ---------------------------------------------------------------------------------------------

/// True when any specifier in `imports` matches one of `pkgs` (exact or subpath `<pkg>/...`).
fn has_import(imports: &HashSet<String>, pkgs: &[&str]) -> bool {
    imports.iter().any(|imp| {
        pkgs.iter().any(|pkg| {
            imp == pkg
                || imp
                    .strip_prefix(pkg)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    })
}

/// CWE-typed sanitizer mask for a call, or `None` when the callee is not a modeled sanitizer.
/// Bare sanitizer names require a matching library import/require in `imports` (so a local
/// helper or unrelated function named `escapeHtml`/`sanitizeHtml` never refutes findings).
/// `path.basename`, `mysql.escape`, `ldapEscape.dn`, and path normalizers are NOT sanitizers.
pub(crate) fn jsts_sanitizer_mask(
    func_txt: &str,
    mname: &str,
    imports: &HashSet<String>,
) -> Option<u16> {
    let c = Callee::parse(func_txt);
    let m = method_or(&c, mname);
    let recv_l = c.recv().to_ascii_lowercase();
    // --- XSS-only HTML encoders / sanitizers ---------------------------------------------
    let xss = match m {
        // Only 1-arg DOMPurify-style sanitizers. Angular `DomSanitizer.sanitize(ctx, value)` is
        // deliberately absent: arg 0 is a `SecurityContext` (`NONE` does nothing, `URL` does not
        // HTML-escape) and the evaluator inspects arg 0.
        "sanitize" => !c.bare() && recv_l.contains("purify"),
        "sanitizeHtml" => c.bare() && has_import(imports, &["sanitize-html"]),
        "escapeHtml" | "escapeHTML" | "htmlEscape" | "escape_html" => {
            (c.bare()
                && has_import(
                    imports,
                    &[
                        "escape-html",
                        "html-escaper",
                        "lodash",
                        "underscore",
                        "he",
                        "entities",
                        "html-entities",
                        "validator",
                    ],
                ))
                || (!c.bare()
                    && matches!(
                        c.recv(),
                        "he" | "entities"
                            | "htmlEntities"
                            | "validator"
                            | "_"
                            | "lodash"
                            | "underscore"
                    ))
        }
        "encodeHTML" | "encodeHtml" | "escapeXml" | "escapeXML" => {
            (c.bare()
                && has_import(
                    imports,
                    &[
                        "entities",
                        "html-entities",
                        "he",
                        "xml-escape",
                        "escape-html",
                    ],
                ))
                || (!c.bare() && matches!(c.recv(), "he" | "entities" | "htmlEntities"))
        }
        "filterXSS" | "xss" => {
            (c.bare() && has_import(imports, &["xss"]))
                || (!c.bare() && matches!(c.recv(), "xss" | "xssModule"))
        }
        "escapeExpression" => {
            (!c.bare() && matches!(c.recv(), "Handlebars" | "handlebars" | "hbs"))
                || (c.bare() && has_import(imports, &["handlebars"]))
        }
        "encode" | "escape" | "encodeHTML5" => {
            !c.bare()
                && matches!(
                    c.recv(),
                    "he" | "entities"
                        | "htmlEntities"
                        | "validator"
                        | "_"
                        | "lodash"
                        | "underscore"
                )
        }
        "inHTMLData" | "inHTMLComment" | "inSingleQuotedAttr" | "inDoubleQuotedAttr"
        | "inUnQuotedAttr" => !c.bare() && recv_l.contains("xssfilters"),
        _ => false,
    };
    if xss {
        return Some(CWE_MASK_XSS);
    }
    // --- SQL identifier / pg literal escapers (NEVER mysqljs `conn.escape` object bypass!) ---
    let sqli = match m {
        "escapeId" => {
            (c.bare() && has_import(imports, &["sqlstring", "mysql", "mysql2"]))
                || (!c.bare()
                    && matches!(
                        recv_l.as_str(),
                        "mysql" | "mysql2" | "sqlstring" | "connection" | "conn" | "pool"
                    ))
        }
        "escapeIdentifier" | "escapeLiteral" => {
            (c.bare() && has_import(imports, &["pg", "pg-format"]))
                || (!c.bare() && is_db_receiver(&c))
        }
        "literal" | "ident" => {
            !c.bare()
                && (c.recv() == "pgFormat"
                    || (c.recv() == "format" && has_import(imports, &["pg-format"])))
        }
        _ => false,
    };
    if sqli {
        return Some(CWE_MASK_SQLI);
    }
    // --- Shell argument quoting ----------------------------------------------------------
    if (matches!(
        m,
        "shellEscape" | "shellescape" | "shellQuote" | "escapeShellArg" | "shellEscapeArg"
    ) && c.bare()
        && has_import(
            imports,
            &[
                "shell-escape",
                "any-shell-escape",
                "shell-quote",
                "shescape",
            ],
        ))
        || (!c.bare()
            && m == "quote"
            && (recv_l.contains("shell") || recv_l == "shq" || recv_l == "shescape"))
    {
        return Some(CWE_MASK_CMDI);
    }
    // --- File-name sanitization (NEVER `path.basename`, since `basename("..") == ".."`) ---
    if matches!(m, "sanitizeFilename" | "sanitizeFileName")
        && c.bare()
        && has_import(imports, &["sanitize-filename"])
    {
        return Some(CWE_MASK_PATH);
    }
    // --- LDAP filter escaping ONLY (NEVER `ldapEscape.dn`, which does not escape `*()`) ---
    if m == "filter" && !c.bare() && recv_l.contains("ldapescape") {
        return Some(CWE_MASK_LDAPI);
    }
    // --- `encodeURIComponent` encodes CR/LF (header splitting) but NOT `'` (not XSS-safe) --
    if m == "encodeURIComponent" && c.bare() {
        return Some(CWE_MASK_CRLF);
    }
    None
}

/// Path normalizers: their output has `..` collapsed, so a subsequent `startsWith(base)` check is
/// a valid containment guard, but they are NOT path-traversal sanitizers on their own. Mirrors
/// the evaluator's `is_path_normalizer_node` (no `path.join`).
pub(crate) fn is_jsts_path_normalizer(func_txt: &str) -> bool {
    let c = Callee::parse(func_txt);
    let m = c.method();
    (matches!(m, "resolve" | "normalize") && (c.root() == "path" || c.root() == "upath"))
        || (matches!(m, "realpath" | "realpathSync")
            && (c.bare() || matches!(c.root(), "fs" | "fsp" | "fsPromises")))
}

// ---------------------------------------------------------------------------------------------
// Sinks
// ---------------------------------------------------------------------------------------------

/// Matches a JS/TS framework security sink. `args` are the evaluated positional arguments;
/// `raw_call_txt` is the call (or argument-list) source text, used for option / content-type /
/// tagged-template inspection. Returns `None` for safe or unmodeled callees.
pub(crate) fn match_jsts_sink(
    func_txt: &str,
    mname: &str,
    args: &[AbstractValue],
    raw_call_txt: &str,
) -> Option<FrameworkSinkHit> {
    let c = Callee::parse(func_txt);
    let m = method_or(&c, mname);
    command_sink(&c, m)
        .or_else(|| code_sink(&c, m, raw_call_txt))
        .or_else(|| sql_sink(&c, m, raw_call_txt))
        .or_else(|| nosql_sink(m, raw_call_txt))
        .or_else(|| path_sink(&c, m, raw_call_txt))
        .or_else(|| xss_sink(&c, m, args, raw_call_txt))
        .or_else(|| redirect_sink(&c, m, args, raw_call_txt))
        .or_else(|| ssrf_sink(&c, m, raw_call_txt))
        .or_else(|| crypto_sink(m, args))
        .or_else(|| misc_sink(&c, m, raw_call_txt))
}

const CHILD_PROCESS_ROOTS: &[&str] = &[
    "child_process",
    "childProcess",
    "cp",
    "childprocess",
    "shell",
    "shelljs",
];

/// CWE-78: child_process / execa / shelljs / Bun / ssh2. Never `RegExp.exec`, `db.exec`, `qb.execute`.
fn command_sink(c: &Callee, m: &str) -> Option<FrameworkSinkHit> {
    const RULE: &str = "otto.verifier.js.command-injection";
    let cp_receiver = c.root_in(CHILD_PROCESS_ROOTS)
        || c.lower.starts_with("require('child_process')")
        || c.lower.starts_with("require(\"child_process\")")
        || c.lower.starts_with("require('node:child_process')");
    let recv_l = c.recv().to_ascii_lowercase();
    let ssh_receiver =
        !c.bare() && (recv_l.contains("ssh") || matches!(recv_l.as_str(), "conn" | "connection"));
    match m {
        "exec" | "execSync" if c.bare() || (cp_receiver && c.n() == 2) => hit(
            "CWE-78",
            CWE_MASK_CMDI,
            RULE,
            "Tainted input reaches child_process shell execution.",
            SinkArgScope::Index(0),
        ),
        // `ssh2` `conn.exec(cmd, cb)` / `ssh.exec(cmd, cb)` executes remote shell commands.
        "exec" if ssh_receiver => hit(
            "CWE-78",
            CWE_MASK_CMDI,
            RULE,
            "Tainted input reaches SSH remote command execution.",
            SinkArgScope::Index(0),
        ),
        // Check ALL args (executable + arg vector) so `spawnSync("sh", ["-c", tainted])` is never
        // refuted on its constant arg 0!
        "spawn" | "spawnSync" | "execFile" | "execFileSync" | "fork"
            if c.bare() || (cp_receiver && c.n() == 2) =>
        {
            hit(
                "CWE-78",
                CWE_MASK_CMDI,
                RULE,
                "Tainted executable or command arguments reach child_process spawn.",
                SinkArgScope::All,
            )
        }
        "execa" | "execaSync" | "execaCommand" | "execaCommandSync" if c.bare() => hit(
            "CWE-78",
            CWE_MASK_CMDI,
            RULE,
            "Tainted command or arguments reach execa.",
            SinkArgScope::All,
        ),
        "command" | "commandSync" if c.root() == "execa" => hit(
            "CWE-78",
            CWE_MASK_CMDI,
            RULE,
            "Tainted command string reaches execa.command.",
            SinkArgScope::All,
        ),
        "spawn" | "spawnSync" if c.root() == "Bun" => hit(
            "CWE-78",
            CWE_MASK_CMDI,
            RULE,
            "Tainted command reaches Bun.spawn.",
            SinkArgScope::All,
        ),
        _ => None,
    }
}

/// CWE-94: eval / Function / timers with string code / vm / dynamic require / template-source
/// injection (SSTI) in EJS, Pug, Handlebars, Nunjucks, Lodash, doT.
fn code_sink(c: &Callee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    const RULE: &str = "otto.verifier.js.code-injection";
    let global = c.bare() || (c.n() == 2 && c.root_in(&["window", "globalThis", "global", "self"]));
    let code = |msg: &'static str, scope| hit("CWE-94", CWE_MASK_CODE, RULE, msg, scope);
    match m {
        "eval" if global => code("Tainted input reaches dynamic eval().", SinkArgScope::All),
        "Function" if global => code(
            "Tainted input reaches dynamic Function() constructor.",
            SinkArgScope::All,
        ),
        "setTimeout" | "setInterval" if global => {
            // Only string-literal / concatenated code: an identifier or `.bind(...)` callback
            // (`setTimeout(this.tick.bind(this, id), 50)`) is a function, not code.
            let first = arg_text(raw, 0)?;
            let stringy = first.starts_with(['\'', '"', '`']) || first.contains('+');
            if !stringy || is_function_literal(&first) || first.contains(".bind(") {
                return None;
            }
            code(
                "Tainted string evaluated as code by a timer.",
                SinkArgScope::Index(0),
            )
        }
        "require" | "import" if c.bare() => code(
            "Tainted module specifier reaches dynamic require/import.",
            SinkArgScope::Index(0),
        ),
        "runInContext" | "runInNewContext" | "runInThisContext"
            if c.bare() || c.root_in(&["vm", "vm2"]) =>
        {
            code(
                "Tainted code reaches Node.js vm execution.",
                SinkArgScope::Index(0),
            )
        }
        "compileFunction" if c.bare() || c.root_in(&["vm", "vm2"]) => code(
            "Tainted code or parameter names reach vm.compileFunction.",
            SinkArgScope::All,
        ),
        "Script" | "SourceTextModule" | "run" if c.root_in(&["vm", "vm2"]) && c.n() == 2 => code(
            "Tainted code reaches Node.js vm execution.",
            SinkArgScope::Index(0),
        ),
        _ => template_source_sink(c, m),
    }
}

/// Server-side template injection: the TEMPLATE SOURCE (arg 0) is checked, never the data /
/// context object (which these engines escape on `<%= %>` / `#{}` / `{{ }}`).
fn template_source_sink(c: &Callee, m: &str) -> Option<FrameworkSinkHit> {
    let engine = match (c.root(), m) {
        ("ejs", "render" | "compile") => true,
        ("pug" | "jade", "render" | "compile" | "compileClient") => true,
        ("Handlebars" | "handlebars" | "hbs", "compile" | "precompile") => true,
        ("nunjucks", "renderString" | "compile") => true,
        ("_" | "lodash" | "underscore", "template") => true,
        ("doT" | "dot", "template" | "compile") => true,
        (_, "renderString") => c.n() == 2,
        // AdonisJS Edge `view.renderRaw(src)` / `edge.renderRaw(src)`.
        (_, "renderRaw" | "renderRawSync") => c.n() == 2,
        _ => false,
    };
    if !engine {
        return None;
    }
    hit(
        "CWE-94",
        CWE_MASK_CODE,
        "otto.verifier.js.template-injection",
        "Tainted template source compiled by a server-side template engine.",
        SinkArgScope::Index(0),
    )
}

/// Receivers that are (very likely) SQL clients / ORMs: pg, mysql2, mssql, oracledb,
/// cassandra-driver, better-sqlite3, sqlite3, pg-promise, postgres.js, Sequelize, TypeORM, Knex,
/// Objection, Bookshelf, MikroORM, Drizzle, Kysely, Lucid (AdonisJS), LoopBack.
fn is_db_receiver(c: &Callee) -> bool {
    let r = c.recv().to_ascii_lowercase();
    // Non-SQL clients whose names contain `client`/`db`/`conn` (Apollo/GraphQL/tRPC `query`,
    // Redis/Mongo/Elasticsearch/S3/gRPC/HTTP/WebSocket/OAuth clients).
    if contains_any(
        &r,
        &[
            "http",
            "api",
            "apollo",
            "graphql",
            "gql",
            "redis",
            "mongo",
            "elastic",
            "s3",
            "grpc",
            "trpc",
            "ws",
            "oauth",
            "dynamo",
            "firestore",
            "feedback",
        ],
    ) {
        return false;
    }
    contains_any(
        &r,
        &[
            "db",
            "pool",
            "client",
            "conn",
            "sequelize",
            "knex",
            "pg",
            "mysql",
            "sql",
            "manager",
            "datasource",
            "runner",
            "repository",
            "repo",
            "trx",
            "database",
            "sqlite",
        ],
    ) || matches!(r.as_str(), "em" | "tx" | "orm")
}

const KNEX_RAW_METHODS: &[&str] = &[
    "whereRaw",
    "orWhereRaw",
    "andWhereRaw",
    "havingRaw",
    "orHavingRaw",
    "orderByRaw",
    "groupByRaw",
    "joinRaw",
    "fromRaw",
    "onRaw",
];

const QUERY_BUILDER_METHODS: &[&str] = &[
    "where",
    "andWhere",
    "orWhere",
    "having",
    "andHaving",
    "orHaving",
    "orderBy",
    "addOrderBy",
    "groupBy",
    "addGroupBy",
    "select",
    "addSelect",
];

/// CWE-89. Checks ONLY the SQL text argument; bound values, tagged templates, Prisma
/// `$queryRaw`/`$executeRaw` and object-config arguments are never flagged.
fn sql_sink(c: &Callee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    const RULE: &str = "otto.verifier.js.sql-injection";
    let sql = |msg: &'static str| hit("CWE-89", CWE_MASK_SQLI, RULE, msg, SinkArgScope::Index(0));
    // Prisma: the `Unsafe` variants take a raw string; tagged `$queryRaw` is parameterized.
    match m {
        "$queryRaw" | "$executeRaw" => return None,
        "$queryRawUnsafe" | "$executeRawUnsafe" => {
            return sql("Tainted SQL reaches Prisma $queryRawUnsafe/$executeRawUnsafe.")
        }
        _ => {}
    }
    let first = arg_text(raw, 0);
    if first
        .as_deref()
        .is_some_and(|a| is_tagged_template(a) || is_object_or_array_literal(a))
    {
        return None;
    }
    if m == "raw" && c.root() == "Prisma" {
        return sql("Tainted SQL fragment reaches Prisma.raw.");
    }
    if m == "literal"
        && (c.root() == "Sequelize" || c.recv().to_ascii_lowercase().contains("sequelize"))
    {
        return sql("Tainted SQL reaches Sequelize.literal.");
    }
    if KNEX_RAW_METHODS.contains(&m) {
        return sql("Tainted SQL reaches a Knex raw clause.");
    }
    // Sails/Waterline `sendNativeQuery`, AdonisJS Lucid `db.rawQuery`.
    if matches!(m, "sendNativeQuery" | "rawQuery") {
        return sql("Tainted SQL reaches a native/raw ORM query.");
    }
    let is_qb = c.lower.contains("createquerybuilder(")
        || c.recv().to_ascii_lowercase().ends_with("qb")
        || c.recv().to_ascii_lowercase().contains("querybuilder");
    if m == "raw" && c.root() != "String" && (is_db_receiver(c) || is_qb) {
        return sql("Tainted SQL reaches a raw query builder fragment.");
    }
    // Bookshelf `Model.query('whereRaw', sql)`: the SQL is arg 1.
    if m == "query"
        && first
            .as_deref()
            .is_some_and(|a| a.trim_matches(['\'', '"']).ends_with("Raw"))
    {
        return hit(
            "CWE-89",
            CWE_MASK_SQLI,
            RULE,
            "Tainted SQL reaches a Bookshelf raw query clause.",
            SinkArgScope::Index(1),
        );
    }
    // mssql `pool.request().query(sql)` / `new sql.Request().batch(sql)` (`.input()` binds).
    if matches!(m, "query" | "batch") && matches!(c.recv(), "request" | "Request") {
        return sql("Tainted SQL reaches mssql Request.query/batch.");
    }
    if is_qb && QUERY_BUILDER_METHODS.contains(&m) {
        if first
            .as_deref()
            .is_some_and(|a| is_function_literal(a) || a.starts_with("new "))
        {
            return None;
        }
        return sql("Tainted SQL condition reaches a TypeORM query builder.");
    }
    let recv_l = c.recv().to_ascii_lowercase();
    let sqlite_exec = m == "exec"
        && contains_any(&recv_l, &["db", "sqlite", "database", "sql"])
        && !recv_l.contains("ssh");
    let db_method = sqlite_exec
        || matches!(
            m,
            "query"
                | "execute"
                | "prepare"
                | "run"
                | "all"
                | "each"
                | "unsafe"
                | "any"
                | "one"
                | "many"
                | "none"
                | "oneOrNone"
                | "manyOrNone"
                | "multi"
        );
    if db_method && c.n() >= 2 && c.root() != "Promise" && is_db_receiver(c) {
        return sql("Tainted SQL reaches database query execution.");
    }
    None
}

const MONGO_FILTER_METHODS: &[&str] = &[
    "find",
    "findOne",
    "findOneAndUpdate",
    "findOneAndDelete",
    "findOneAndReplace",
    "countDocuments",
    "count",
    "deleteOne",
    "deleteMany",
    "updateOne",
    "updateMany",
];

/// MongoDB / Mongoose: server-side JavaScript (`$where`, `$function`, `$accumulator`,
/// `mapReduce`) is CWE-94; a whole request object used as a query filter (`User.find(req.body)`,
/// operator injection such as `{ "password": { "$ne": null } }`) is CWE-943 (mask 0).
fn nosql_sink(m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    const RULE: &str = "otto.verifier.js.nosql-injection";
    let filter_method = MONGO_FILTER_METHODS.contains(&m);
    let js_operator = (filter_method && raw.contains("$where"))
        || (m == "aggregate" && (raw.contains("$function") || raw.contains("$accumulator")));
    // Server-side JavaScript execution is code injection (CWE-94, refutable dataflow CWE).
    if m == "$where" || js_operator {
        return hit(
            "CWE-94",
            CWE_MASK_CODE,
            RULE,
            "Tainted JavaScript reaches MongoDB server-side evaluation.",
            SinkArgScope::Index(0),
        );
    }
    if m == "mapReduce" {
        return hit(
            "CWE-94",
            CWE_MASK_CODE,
            RULE,
            "Tainted map/reduce JavaScript reaches MongoDB mapReduce.",
            SinkArgScope::FirstN(2),
        );
    }
    if filter_method && arg_text(raw, 0).is_some_and(|a| is_jsts_source_member(&a)) {
        return hit(
            "CWE-943",
            MASK_NONE,
            RULE,
            "Raw request object used as a MongoDB query filter (operator injection).",
            SinkArgScope::Index(0),
        );
    }
    None
}

const FS_METHODS_ONE: &[&str] = &[
    "readFile",
    "readFileSync",
    "writeFile",
    "writeFileSync",
    "appendFile",
    "appendFileSync",
    "createReadStream",
    "createWriteStream",
    "unlink",
    "unlinkSync",
    "rm",
    "rmSync",
    "rmdir",
    "rmdirSync",
    "readdir",
    "readdirSync",
    "open",
    "openSync",
    "opendir",
    "truncate",
    "truncateSync",
    "mkdir",
    "mkdirSync",
    "readJson",
    "readJsonSync",
    "writeJson",
    "writeJsonSync",
    "outputFile",
    "outputFileSync",
    "outputJson",
    "remove",
    "removeSync",
];

const FS_METHODS_TWO: &[&str] = &[
    "copyFile",
    "copyFileSync",
    "cp",
    "cpSync",
    "rename",
    "renameSync",
    "copy",
    "copySync",
    "move",
    "moveSync",
    "symlink",
    "symlinkSync",
    "link",
    "linkSync",
];

/// Distinctive fs names that are also matched when imported bare (`import { readFile }`).
const FS_BARE_OK: &[&str] = &[
    "readFile",
    "readFileSync",
    "writeFile",
    "writeFileSync",
    "appendFile",
    "appendFileSync",
    "createReadStream",
    "createWriteStream",
    "unlink",
    "unlinkSync",
    "readdir",
    "readdirSync",
    "rmSync",
    "copyFile",
    "copyFileSync",
    "renameSync",
    "outputFile",
];

const RES_ROOTS: &[&str] = &["res", "response", "resp", "rsp"];

/// CWE-22: fs / fs-extra / fs.promises, Express `sendFile`/`download`/`render(view)`, Fastify
/// `reply.sendFile`, EJS/Pug `renderFile`, Bun/Deno file APIs.
fn path_sink(c: &Callee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    const RULE: &str = "otto.verifier.js.path-traversal";
    let path = |msg: &'static str, scope| hit("CWE-22", CWE_MASK_PATH, RULE, msg, scope);
    let recv_l = c.recv().to_ascii_lowercase();
    let fs_receiver = c.root_in(&["fs", "fsp", "fsPromises", "fse", "fsExtra", "fs_extra"])
        || recv_l.contains("fs")
        || recv_l == "promises"
        || c.lower.starts_with("require('fs")
        || c.lower.starts_with("require(\"fs")
        || c.lower.starts_with("require('node:fs");
    let fs_ok = fs_receiver || (c.bare() && (FS_BARE_OK.contains(&m)));
    if fs_ok && FS_METHODS_ONE.contains(&m) {
        return path(
            "Tainted path reaches Node.js filesystem API.",
            SinkArgScope::Index(0),
        );
    }
    if fs_ok && FS_METHODS_TWO.contains(&m) {
        return path(
            "Tainted path reaches Node.js filesystem API.",
            SinkArgScope::FirstN(2),
        );
    }
    let squashed = squash_ws(raw);
    match m {
        // Express `send` blocks `..` escapes when a `root` option is supplied.
        "sendFile" | "download" if c.root_in(RES_ROOTS) => {
            if squashed.contains("root:") {
                return None;
            }
            path(
                "Tainted path reaches Express res.sendFile/download.",
                SinkArgScope::Index(0),
            )
        }
        "sendFile" | "download" if c.root() == "reply" => path(
            "Tainted path reaches Fastify reply.sendFile.",
            SinkArgScope::Index(0),
        ),
        // `res.render(view, data)`: only the VIEW NAME is checked; `data` is auto-escaped.
        "render" if c.root_in(RES_ROOTS) && c.n() == 2 => path(
            "Tainted view name reaches Express res.render.",
            SinkArgScope::Index(0),
        ),
        "renderFile" | "compileFile" if c.root_in(&["ejs", "pug", "jade"]) => path(
            "Tainted template path reaches a template engine.",
            SinkArgScope::Index(0),
        ),
        "file" | "write" if c.root() == "Bun" => {
            path("Tainted path reaches Bun file API.", SinkArgScope::Index(0))
        }
        "readTextFile" | "readFile" | "writeTextFile" | "writeFile" | "remove" | "open"
            if c.root() == "Deno" =>
        {
            path(
                "Tainted path reaches Deno file API.",
                SinkArgScope::Index(0),
            )
        }
        _ => None,
    }
}

/// True when the response chain pins a non-HTML content type (`res.type('json').send(...)`).
fn has_non_html_type(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "application/json",
            "text/plain",
            "type('json')",
            "type(\"json\")",
            "type('text')",
            "type('txt')",
        ],
    )
}

/// CWE-79: Express/Node responses, Fastify (HTML only), Hono `c.html`, Hapi `h.response`,
/// Angular `bypassSecurityTrust*` / Renderer2, React/Vue `createElement` with raw HTML props,
/// DOM HTML APIs, jQuery/cheerio `.html`, Handlebars `SafeString`, Mustache template source.
fn xss_sink(c: &Callee, m: &str, args: &[AbstractValue], raw: &str) -> Option<FrameworkSinkHit> {
    const RULE: &str = "otto.verifier.js.xss";
    let xss = |msg: &'static str, scope| hit("CWE-79", CWE_MASK_XSS, RULE, msg, scope);
    let first = arg_text(raw, 0).unwrap_or_default();
    let raw_l = squash_ws(raw).to_ascii_lowercase();
    let html_typed = c.lower.contains("text/html") || raw_l.contains("text/html");
    if m.starts_with("bypassSecurityTrust") {
        return xss(
            "Tainted value marked trusted via Angular DomSanitizer.bypassSecurityTrust*.",
            SinkArgScope::Index(0),
        );
    }
    match m {
        // Express / Node http / Next.js Pages API. Object/array bodies are serialized as JSON.
        "send" | "write" | "end"
            if c.root_in(RES_ROOTS) || (c.root() == "reply" && c.recv() == "raw") =>
        {
            if has_non_html_type(&c.lower) || is_object_or_array_literal(&first) {
                return None;
            }
            xss(
                "Tainted data written unescaped to the HTTP response.",
                SinkArgScope::Index(0),
            )
        }
        // Fastify serializes objects to JSON and strings as text/plain unless typed as HTML.
        "send" if c.root() == "reply" && html_typed => xss(
            "Tainted data sent as text/html via Fastify reply.send.",
            SinkArgScope::Index(0),
        ),
        // Hono `c.html` (tagged `html\`\`` and JSX auto-escape), jQuery / cheerio `$(...).html`.
        "html" if c.root_in(&["c", "ctx", "context", "$", "jQuery", "cheerio"]) => {
            if is_tagged_template(&first) || first.starts_with('<') {
                return None;
            }
            xss("Tainted HTML rendered unescaped.", SinkArgScope::Index(0))
        }
        // Qwik City `requestEvent.html(status, html)`.
        "html" if c.root_in(&["requestEvent", "ev"]) && c.n() == 2 => xss(
            "Tainted HTML returned via Qwik requestEvent.html.",
            SinkArgScope::Index(1),
        ),
        // Lit `unsafeHTML(x)` / `unsafeSVG(x)` directives disable escaping.
        "unsafeHTML" | "unsafeSVG" if c.bare() => xss(
            "Tainted value rendered through Lit unsafeHTML.",
            SinkArgScope::Index(0),
        ),
        // Hapi: string payloads default to text/html.
        "response" if c.root() == "h" && c.n() == 2 => {
            if is_object_or_array_literal(&first) {
                return None;
            }
            xss(
                "Tainted string payload returned via Hapi h.response.",
                SinkArgScope::Index(0),
            )
        }
        "Response" | "NextResponse" if c.n() <= 2 && html_typed => xss(
            "Tainted body returned as text/html Response.",
            SinkArgScope::Index(0),
        ),
        "send" if c.bare() && html_typed => xss(
            "Tainted data sent as text/html via h3 send.",
            SinkArgScope::Index(1),
        ),
        "insertAdjacentHTML" => xss(
            "Tainted HTML reaches insertAdjacentHTML.",
            SinkArgScope::Index(1),
        ),
        "write" | "writeln" if c.root() == "document" || c.recv() == "document" => {
            xss("Tainted HTML reaches document.write.", SinkArgScope::All)
        }
        "createContextualFragment" | "setHTMLUnsafe" | "parseHTMLUnsafe" => {
            xss("Tainted HTML parsed into live DOM.", SinkArgScope::Index(0))
        }
        "createElement" | "h" | "cloneElement"
            if raw.contains("dangerouslySetInnerHTML") || raw.contains("innerHTML") =>
        {
            xss(
                "Tainted raw HTML passed as an element prop.",
                SinkArgScope::Index(1),
            )
        }
        "SafeString" => xss(
            "Tainted value wrapped in Handlebars.SafeString bypasses escaping.",
            SinkArgScope::Index(0),
        ),
        "render" if c.root_in(&["Mustache", "mustache"]) => {
            xss("Tainted Mustache template source.", SinkArgScope::Index(0))
        }
        "setProperty" | "setAttribute" => dom_property_sink(args),
        _ => None,
    }
}

/// Angular `Renderer2.setProperty(el, 'innerHTML', v)` / `setAttribute(el, 'srcdoc', v)` and DOM
/// `el.setAttribute('onclick', v)`: only fires when the property name is a known HTML sink.
fn dom_property_sink(args: &[AbstractValue]) -> Option<FrameworkSinkHit> {
    let (name_idx, value_idx) = if args.len() >= 3 { (1, 2) } else { (0, 1) };
    let name = const_str(args.get(name_idx))?.to_ascii_lowercase();
    let html_prop = matches!(name.as_str(), "innerhtml" | "outerhtml" | "srcdoc")
        || (name.starts_with("on") && name.len() > 2);
    if !html_prop {
        return None;
    }
    hit(
        "CWE-79",
        CWE_MASK_XSS,
        "otto.verifier.js.xss",
        "Tainted value assigned to an HTML/event-handler property.",
        SinkArgScope::Index(value_idx),
    )
}

/// `redirect(302, url)` (SvelteKit, Fastify v4, Express) checks arg 1; `redirect(url, 302)`
/// checks arg 0; single-arg `redirect(url)` checks arg 0; otherwise falls back to `All` so a
/// non-constant status variable never refutes a tainted URL.
fn status_first_scope(args: &[AbstractValue]) -> SinkArgScope {
    if args.len() <= 1 {
        SinkArgScope::Index(0)
    } else if matches!(args[0], AbstractValue::ConstInt(_)) {
        SinkArgScope::Index(1)
    } else if matches!(args.get(1), Some(AbstractValue::ConstInt(_))) {
        SinkArgScope::Index(0)
    } else {
        SinkArgScope::All
    }
}

/// CWE-601: Express `res.redirect`/`location`/`Location` header, Next.js / SvelteKit / Remix
/// `redirect`, `NextResponse.redirect`, Fastify, Koa, Hono, Hapi, h3 `sendRedirect`, Nuxt
/// `navigateTo(..., { external: true })`, Angular `navigateByUrl`, DOM `location.assign`.
fn redirect_sink(
    c: &Callee,
    m: &str,
    args: &[AbstractValue],
    raw: &str,
) -> Option<FrameworkSinkHit> {
    const RULE: &str = "otto.verifier.js.open-redirect";
    let redir = |msg: &'static str, scope| hit("CWE-601", CWE_MASK_REDIRECT, RULE, msg, scope);
    let squashed = squash_ws(raw);
    match m {
        "redirect" if c.root_in(RES_ROOTS) => redir(
            "Tainted URL reaches HTTP redirect.",
            status_first_scope(args),
        ),
        "redirect" | "permanentRedirect" => redir(
            "Tainted URL reaches framework redirect.",
            status_first_scope(args),
        ),
        "location" if c.root_in(RES_ROOTS) && c.n() == 2 => redir(
            "Tainted URL set as Location header.",
            SinkArgScope::Index(0),
        ),
        "setHeader" | "set" | "header" | "append"
            if c.root_in(RES_ROOTS)
                || c.root_in(&["reply", "ctx", "context", "c", "h"])
                || matches!(c.recv(), "headers" | "Headers") =>
        {
            let name = const_str(args.first())?;
            if !name.eq_ignore_ascii_case("location") {
                return None;
            }
            redir(
                "Tainted URL set as Location header.",
                SinkArgScope::Index(1),
            )
        }
        "writeHead"
            if c.root_in(RES_ROOTS) && squashed.to_ascii_lowercase().contains("location") =>
        {
            redir("Tainted URL set as Location header.", SinkArgScope::Last)
        }
        "sendRedirect" if c.bare() => redir(
            "Tainted URL reaches h3 sendRedirect.",
            SinkArgScope::Index(1),
        ),
        "navigateTo" if c.bare() && squashed.contains("external:true") => redir(
            "Tainted URL reaches Nuxt navigateTo with external navigation.",
            SinkArgScope::Index(0),
        ),
        "navigateByUrl" => redir(
            "Tainted URL reaches Angular Router.navigateByUrl.",
            SinkArgScope::Index(0),
        ),
        // AdonisJS `response.redirect().toPath(url)`.
        "toPath" if c.lower.contains("redirect()") => redir(
            "Tainted URL reaches AdonisJS redirect().toPath.",
            SinkArgScope::Index(0),
        ),
        "assign" | "replace" if c.recv() == "location" => redir(
            "Tainted URL reaches window.location navigation.",
            SinkArgScope::Index(0),
        ),
        "open" if c.root() == "window" && c.n() == 2 => {
            redir("Tainted URL reaches window.open.", SinkArgScope::Index(0))
        }
        _ => None,
    }
}

const HTTP_CLIENT_ROOTS: &[&str] = &[
    "axios",
    "got",
    "ky",
    "needle",
    "superagent",
    "undici",
    "http",
    "https",
    "httpService",
    "ofetch",
    "phin",
    // Meteor `HTTP.get(url)` / `HTTP.call(method, url)`.
    "HTTP",
    "wretch",
];

/// Returns true when the URL argument begins with a hardcoded `http(s)://host/` origin literal
/// (e.g. `"https://api.x/users/" + id` or `` `https://api.x/users/${id}` ``), so path-only
/// suffix interpolation does not cause false-positive SSRF augmentations. Dynamic hosts
/// (`"https://" + host`, `` `https://${host}/a` ``, `` `https://api.x${s}` ``) return false.
fn is_fixed_host_url_expr(arg: &str) -> bool {
    let t = arg.trim();
    let Some(q) = t.chars().next().filter(|c| matches!(c, '\'' | '"' | '`')) else {
        return false;
    };
    let rest = &t[q.len_utf8()..];
    let end = if q == '`' {
        let mut stop = rest.len();
        if let Some(i) = rest.find('`') {
            stop = stop.min(i);
        }
        if let Some(i) = rest.find("${") {
            stop = stop.min(i);
        }
        stop
    } else {
        rest.find(q).unwrap_or(rest.len())
    };
    let lower = rest[..end].to_ascii_lowercase();
    let after_scheme = if let Some(s) = lower.strip_prefix("https://") {
        s
    } else if let Some(s) = lower.strip_prefix("http://") {
        s
    } else {
        return false;
    };
    let Some(slash) = after_scheme.find('/') else {
        return false;
    };
    let host = &after_scheme[..slash];
    !host.is_empty()
        && !host
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '@' | '?' | '#' | '$'))
}

/// CWE-918: server-side HTTP clients. The URL is arg 0 (arg 1 for `needle(method, url)` and
/// Meteor `HTTP.call(method, url)`); request bodies / options never are.
/// Angular `this.http.get` (browser HttpClient) is not SSRF.
fn ssrf_sink(c: &Callee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    let bare_client = c.bare()
        && matches!(
            m,
            "fetch"
                | "axios"
                | "got"
                | "request"
                | "ky"
                | "ofetch"
                | "$fetch"
                | "needle"
                | "phin"
                | "wretch"
        );
    let method_first = (c.bare() && m == "needle") || (c.root() == "HTTP" && m == "call");
    let recv_l = c.recv().to_ascii_lowercase();
    let member_client = c.n() >= 2
        && (c.root_in(HTTP_CLIENT_ROOTS) || recv_l.contains("axios"))
        && !(c.had_this && matches!(c.root(), "http" | "https"))
        && matches!(
            m,
            "get"
                | "post"
                | "put"
                | "patch"
                | "delete"
                | "head"
                | "options"
                | "request"
                | "stream"
                | "fetch"
                | "call"
        );
    if !(bare_client || member_client) {
        return None;
    }
    let url_idx = usize::from(method_first);
    // `axios({ url, data })` / `http.request({ ... })` config objects and fixed-origin URLs
    // (`"https://api.x/users/" + id`) are not flagged.
    if arg_text(raw, url_idx)
        .is_some_and(|a| is_object_or_array_literal(&a) || is_fixed_host_url_expr(&a))
    {
        return None;
    }
    hit(
        "CWE-918",
        MASK_NONE,
        "otto.verifier.js.ssrf",
        "Tainted URL reaches a server-side HTTP request.",
        SinkArgScope::Index(url_idx),
    )
}

/// CWE-328 / CWE-327: weak hash and cipher algorithms (constant algorithm names only).
fn crypto_sink(m: &str, args: &[AbstractValue]) -> Option<FrameworkSinkHit> {
    match m {
        "createHash" => {
            let alg = const_str(args.first())?;
            is_weak_hash_algorithm(alg).then_some(())?;
            hit(
                "CWE-328",
                MASK_NONE,
                "otto.verifier.js.weak-hash",
                "Weak cryptographic hash (MD5/SHA-1) passed to crypto.createHash.",
                SinkArgScope::Unconditional,
            )
        }
        "createCipher" | "createDecipher" => hit(
            "CWE-327",
            MASK_NONE,
            "otto.verifier.js.weak-cipher",
            "Deprecated crypto.createCipher (MD5 key derivation, no IV).",
            SinkArgScope::Unconditional,
        ),
        "createCipheriv" | "createDecipheriv" => {
            let alg = const_str(args.first())?.to_ascii_lowercase();
            let weak = alg.starts_with("des")
                || alg.starts_with("rc2")
                || alg.starts_with("rc4")
                || alg.starts_with("bf")
                || alg.starts_with("blowfish")
                || alg.ends_with("-ecb");
            weak.then_some(())?;
            hit(
                "CWE-327",
                MASK_NONE,
                "otto.verifier.js.weak-cipher",
                "Weak cipher algorithm or ECB mode passed to crypto.createCipheriv.",
                SinkArgScope::Unconditional,
            )
        }
        _ => None,
    }
}

/// CWE-502 node-serialize, CWE-643 XPath, CWE-611 libxmljs with entity expansion, CWE-94 Redis
/// Lua scripts (`redis.eval(script, ...)`; `evalsha` takes a digest, not code).
fn misc_sink(c: &Callee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    match m {
        "eval" | "evalRo" | "eval_ro" if c.recv().to_ascii_lowercase().contains("redis") => hit(
            "CWE-94",
            CWE_MASK_CODE,
            "otto.verifier.js.code-injection",
            "Tainted Lua script reaches Redis EVAL.",
            SinkArgScope::Index(0),
        ),
        "unserialize" if c.bare() || c.root_in(&["serialize", "nodeSerialize", "serializer"]) => {
            hit(
                "CWE-502",
                CWE_MASK_DESER,
                "otto.verifier.js.unsafe-deserialization",
                "Tainted data reaches node-serialize unserialize (IIFE execution).",
                SinkArgScope::Index(0),
            )
        }
        "select" | "select1" | "evaluate" | "parse"
            if c.root() == "xpath" || (m == "evaluate" && c.root() == "document") =>
        {
            hit(
                "CWE-643",
                CWE_MASK_XPATHI,
                "otto.verifier.js.xpath-injection",
                "Tainted XPath expression evaluated.",
                SinkArgScope::Index(0),
            )
        }
        "parseXml" | "parseXmlString" | "parseXmlAsync"
            if squash_ws(raw).contains("noent:true") =>
        {
            hit(
                "CWE-611",
                CWE_MASK_XXE,
                "otto.verifier.js.xxe",
                "Tainted XML parsed with external entity expansion (noent: true).",
                SinkArgScope::Index(0),
            )
        }
        _ => None,
    }
}

/// Returns true when an assigned expression contains an HTML tag fragment (e.g. `<p>`, `</div>`,
/// `<!doctype`), distinguishing Koa HTML bodies from plain-text bodies like `` `Hi ${q}` ``.
fn looks_like_html_rhs(rhs: &str) -> bool {
    let bytes = rhs.as_bytes();
    for i in 0..bytes.len().saturating_sub(1) {
        if bytes[i] == b'<'
            && (bytes[i + 1].is_ascii_alphabetic() || matches!(bytes[i + 1], b'/' | b'!'))
        {
            return true;
        }
    }
    false
}

/// Assignment sinks (`target = rhs`): DOM / Angular `nativeElement.innerHTML`, `outerHTML`,
/// iframe `srcdoc`, Koa `ctx.body` HTML bodies (plain strings are served as `text/plain`), and
/// `window.location[.href]` navigation. Scope `Index(0)` denotes the assigned right-hand value.
pub(crate) fn match_jsts_assignment_sink(
    target_txt: &str,
    rhs_txt: &str,
) -> Option<FrameworkSinkHit> {
    let c = Callee::parse(target_txt);
    if c.n() < 2 {
        return None;
    }
    let m = c.method();
    if matches!(m, "innerHTML" | "outerHTML" | "srcdoc") {
        return hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.js.xss",
            "Tainted HTML assigned to innerHTML/outerHTML/srcdoc.",
            SinkArgScope::Index(0),
        );
    }
    let path = c.path();
    if matches!(
        path.as_str(),
        "ctx.body" | "context.body" | "ctx.response.body"
    ) {
        let trimmed = rhs_txt.trim();
        if is_object_or_array_literal(trimmed) || !looks_like_html_rhs(trimmed) {
            return None;
        }
        return hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.js.xss",
            "Tainted HTML string assigned to Koa ctx.body (served as text/html).",
            SinkArgScope::Index(0),
        );
    }
    if matches!(
        path.as_str(),
        "window.location"
            | "window.location.href"
            | "location.href"
            | "document.location"
            | "document.location.href"
            | "top.location"
            | "top.location.href"
    ) {
        return hit(
            "CWE-601",
            CWE_MASK_REDIRECT,
            "otto.verifier.js.open-redirect",
            "Tainted URL assigned to window.location.",
            SinkArgScope::Index(0),
        );
    }
    None
}

/// Template / JSX attributes that render their value as raw HTML: React/Preact/Qwik
/// `dangerouslySetInnerHTML`, Vue `v-html` (and `:innerHTML` / `v-bind:innerHTML`), Astro
/// `set:html`, Solid `innerHTML`, Lit `.innerHTML`, iframe `srcdoc`. Angular `[innerHTML]` is
/// NOT a sink: Angular sanitizes that binding. Scope `Index(0)` denotes the attribute value.
pub(crate) fn match_jsts_html_attr_sink(attr_name: &str) -> Option<FrameworkSinkHit> {
    let a = attr_name.trim();
    let raw_html = matches!(
        a,
        "dangerouslySetInnerHTML"
            | "v-html"
            | ":innerHTML"
            | "v-bind:innerHTML"
            | "set:html"
            | "innerHTML"
            | ".innerHTML"
            | "outerHTML"
            | "srcdoc"
            | ":srcdoc"
    );
    if !raw_html {
        return None;
    }
    hit(
        "CWE-79",
        CWE_MASK_XSS,
        "otto.verifier.js.xss",
        "Tainted value bound to a raw-HTML template attribute.",
        SinkArgScope::Index(0),
    )
}

/// Fast prefilter: false only when `src` cannot contain any sink modeled above.
pub(crate) fn might_contain_jsts_sink(src: &str) -> bool {
    contains_any(
        src,
        &[
            // ORM / NoSQL / framework additions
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
            // command / code
            "exec",
            "spawn",
            "fork(",
            "eval",
            "Function(",
            "setTimeout(",
            "setInterval(",
            "vm.",
            "vm2",
            "runIn",
            "compileFunction",
            "require(",
            "import(",
            "render",
            "compile",
            "template(",
            "SafeString", // sql / nosql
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
            "Where(",
            "where(",
            "having(",
            "Having(",
            "rderBy(",
            "roupBy(",
            "elect(",
            // path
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
            "Bun.",
            "Deno.", // xss
            ".send(",
            ".write(",
            ".end(",
            "writeln(",
            ".html(",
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
            "innerHTML",
            "outerHTML",
            "srcdoc",
            "ctx.body",
            "context.body",
            "response.body",
            "Mustache",
            "mustache", // redirect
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
            ".open(", // ssrf
            "fetch",
            "axios",
            "got",
            "request(",
            "ky",
            "needle",
            "superagent",
            "undici",
            "http",
            "phin", // crypto / misc
            "createHash",
            "createCipher",
            "createDecipher",
            "unserialize",
            "xpath",
            "evaluate(",
            "parseXml",
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t() -> AbstractValue {
        AbstractValue::Tainted
    }
    fn s(v: &str) -> AbstractValue {
        AbstractValue::ConstStr(v.to_owned())
    }
    fn n(v: i64) -> AbstractValue {
        AbstractValue::ConstInt(v)
    }
    fn mname(f: &str) -> &str {
        f.rsplit(['.', ':', '>']).next().unwrap_or(f).trim()
    }

    /// Simulates the polyglot wiring: the CWE fires when the sink is unconditional or any
    /// relevant argument is tainted for the sink's mask.
    fn fires(func: &str, args: &[AbstractValue], raw: &str) -> Option<&'static str> {
        let h = match_jsts_sink(func, mname(func), args, raw)?;
        if h.scope == SinkArgScope::Unconditional {
            return Some(h.cwe);
        }
        let rel = h.relevant_args(None, args);
        rel.iter()
            .any(|v| v.is_tainted_for(h.mask))
            .then_some(h.cwe)
    }

    fn src_call(func: &str) -> bool {
        is_jsts_source_call(func, mname(func))
    }

    fn san(func: &str) -> Option<u16> {
        jsts_sanitizer_mask(func, mname(func), &HashSet::new())
    }

    fn san_with(func: &str, imports: &[&str]) -> Option<u16> {
        let set: HashSet<String> = imports.iter().map(|s| (*s).to_owned()).collect();
        jsts_sanitizer_mask(func, mname(func), &set)
    }

    // ---------------- 1. Express ----------------

    #[test]
    fn express_sources() {
        for m in [
            "req.query.id",
            "req.query['id']",
            "req.body.name",
            "req.params.id",
            "req.headers['x-forwarded-for']",
            "req.cookies.session",
            "req.originalUrl",
            "this.req.query?.q",
        ] {
            assert!(is_jsts_source_member(m), "{m}");
        }
        assert!(src_call("req.get"));
        assert!(src_call("req.header"));
        assert!(src_call("req.param"));
        for m in [
            "req.user.id",
            "req.session.userId",
            "req.signedCookies.sid",
            "req.app.locals",
        ] {
            assert!(!is_jsts_source_member(m), "{m}");
        }
    }

    #[test]
    fn express_sinks_and_safe_responders() {
        assert_eq!(fires("res.send", &[t()], "(html)"), Some("CWE-79"));
        assert_eq!(
            fires("res.status(200).send", &[t()], "(html)"),
            Some("CWE-79")
        );
        assert_eq!(fires("res.write", &[t()], "(x)"), Some("CWE-79"));
        assert_eq!(fires("res.end", &[t()], "(x)"), Some("CWE-79"));
        assert_eq!(fires("res.json", &[t()], "(x)"), None);
        assert_eq!(fires("res.jsonp", &[t()], "(x)"), None);
        assert_eq!(fires("res.send", &[t()], "({ q: req.query.q })"), None);
        assert_eq!(fires("res.type('json').send", &[t()], "(x)"), None);
        assert_eq!(fires("res.redirect", &[t()], "(url)"), Some("CWE-601"));
        assert_eq!(
            fires("res.redirect", &[n(301), t()], "(301, url)"),
            Some("CWE-601")
        );
        assert_eq!(
            fires("res.redirect", &[n(301), s("/home")], "(301, '/home')"),
            None
        );
        assert_eq!(
            fires("res.redirect", &[t(), n(302)], "(url, 302)"),
            Some("CWE-601")
        );
        // Non-const status var + tainted URL falls back to `All` (never refutes!).
        assert_eq!(
            fires("res.redirect", &[AbstractValue::Clean, t()], "(code, url)"),
            Some("CWE-601")
        );
        assert_eq!(fires("res.location", &[t()], "(u)"), Some("CWE-601"));
        assert_eq!(
            fires("res.setHeader", &[s("Location"), t()], "('Location', u)"),
            Some("CWE-601")
        );
        assert_eq!(
            fires("res.setHeader", &[s("X-Trace"), t()], "('X-Trace', u)"),
            None
        );
        assert_eq!(fires("res.sendFile", &[t()], "(p)"), Some("CWE-22"));
        assert_eq!(
            fires("res.sendFile", &[t()], "(p, { root: __dirname })"),
            None
        );
        assert_eq!(fires("res.download", &[t()], "(p)"), Some("CWE-22"));
        // `res.render(view, data)`: data is auto-escaped, only the view name matters.
        assert_eq!(
            fires("res.render", &[s("index"), t()], "('index', { q })"),
            None
        );
        assert_eq!(fires("res.render", &[t()], "(view)"), Some("CWE-22"));
    }

    // ---------------- 2. Next.js ----------------

    #[test]
    fn nextjs_sources_and_sinks() {
        assert!(src_call("searchParams.get"));
        assert!(src_call("request.nextUrl.searchParams.get"));
        assert!(src_call("useSearchParams().get"));
        assert!(src_call("cookies().get"));
        assert!(src_call("headers().get"));
        assert!(src_call("request.headers.get"));
        assert!(src_call("request.json"));
        assert!(src_call("req.formData"));
        assert!(src_call("useParams"));
        assert!(!src_call("response.json"));
        assert!(!src_call("response.headers.get"));
        assert!(is_jsts_source_member("router.query.next"));
        assert!(is_jsts_source_member("context.query.id"));
        assert!(is_jsts_source_member("request.nextUrl.pathname"));
        assert!(is_jsts_source_param("{ params, searchParams }: PageProps"));
        assert_eq!(
            fires("NextResponse.redirect", &[t()], "(new URL(next))"),
            Some("CWE-601")
        );
        assert_eq!(fires("redirect", &[t()], "(next)"), Some("CWE-601"));
        assert_eq!(
            fires("permanentRedirect", &[t()], "(next)"),
            Some("CWE-601")
        );
        assert_eq!(fires("NextResponse.json", &[t()], "({ q })"), None);
        assert_eq!(fires("Response.json", &[t()], "(data)"), None);
        assert_eq!(
            fires(
                "NextResponse",
                &[t(), AbstractValue::Unknown],
                "(html, { headers: { 'Content-Type': 'text/html' } })"
            ),
            Some("CWE-79")
        );
        assert_eq!(fires("NextResponse", &[t()], "(body)"), None);
    }

    // ---------------- 3. React ----------------

    #[test]
    fn react_raw_html_props() {
        assert_eq!(
            fires(
                "React.createElement",
                &[s("div"), t()],
                "('div', { dangerouslySetInnerHTML: { __html: html } })"
            ),
            Some("CWE-79")
        );
        assert_eq!(
            fires(
                "React.createElement",
                &[s("div"), t()],
                "('div', { title })"
            ),
            None
        );
        // ReactDOMServer escapes element children; it is not a sink on its own.
        assert_eq!(
            fires("ReactDOMServer.renderToString", &[t()], "(<App q={q} />)"),
            None
        );
        assert_eq!(san("DOMPurify.sanitize"), Some(CWE_MASK_XSS));
        assert!(is_jsts_source_member("window.location.search"));
        assert!(is_jsts_source_member("document.cookie"));
        assert!(src_call("useLocation"));
        assert_eq!(
            match_jsts_assignment_sink("el.innerHTML", "html").map(|h| h.cwe),
            Some("CWE-79")
        );
    }

    // ---------------- 4. Angular ----------------

    #[test]
    fn angular_sources_and_sinks() {
        for m in [
            "this.route.snapshot.queryParams.q",
            "this.activatedRoute.snapshot.params['id']",
            "route.snapshot.fragment",
            "this.route.queryParams",
        ] {
            assert!(is_jsts_source_member(m), "{m}");
        }
        assert!(src_call("this.route.snapshot.paramMap.get"));
        assert!(src_call("this.route.snapshot.queryParamMap.get"));
        assert!(!is_jsts_source_member("this.route.snapshot.data.title"));
        for b in [
            "this.sanitizer.bypassSecurityTrustHtml",
            "this.sanitizer.bypassSecurityTrustScript",
            "this.sanitizer.bypassSecurityTrustUrl",
            "this.sanitizer.bypassSecurityTrustResourceUrl",
            "this.sanitizer.bypassSecurityTrustStyle",
        ] {
            assert_eq!(fires(b, &[t()], "(v)"), Some("CWE-79"), "{b}");
        }
        assert_eq!(
            fires("this.router.navigateByUrl", &[t()], "(u)"),
            Some("CWE-601")
        );
        assert_eq!(
            fires(
                "this.renderer.setProperty",
                &[AbstractValue::Unknown, s("innerHTML"), t()],
                "(el, 'innerHTML', v)"
            ),
            Some("CWE-79")
        );
        assert_eq!(
            fires(
                "this.renderer.setProperty",
                &[AbstractValue::Unknown, s("textContent"), t()],
                "(el, 'textContent', v)"
            ),
            None
        );
        assert_eq!(
            match_jsts_assignment_sink("this.el.nativeElement.innerHTML", "v").map(|h| h.cwe),
            Some("CWE-79")
        );
        // Angular `DomSanitizer.sanitize(SecurityContext, v)`: arg 0 is a context, never a sanitizer.
        assert_eq!(san("this.sanitizer.sanitize"), None);
        // Browser HttpClient is not server-side SSRF.
        assert_eq!(fires("this.http.get", &[t()], "(url)"), None);
    }

    // ---------------- 5. Vue / Nuxt ----------------

    #[test]
    fn vue_nuxt_sources_and_sinks() {
        assert!(is_jsts_source_member("useRoute().query.q"));
        assert!(is_jsts_source_member("route.params.id"));
        assert!(is_jsts_source_member("this.$route.query.redirect"));
        assert!(is_jsts_source_member("event.context.params.id"));
        assert!(!is_jsts_source_member("router.push"));
        for f in [
            "getQuery",
            "readBody",
            "getRouterParam",
            "getCookie",
            "useRoute",
        ] {
            assert!(src_call(f), "{f}");
        }
        assert!(!src_call("useQuery"));
        assert_eq!(
            fires(
                "sendRedirect",
                &[AbstractValue::Unknown, t()],
                "(event, to)"
            ),
            Some("CWE-601")
        );
        assert_eq!(fires("sendRedirect", &[t(), s("/")], "(event, '/')"), None);
        assert_eq!(
            fires("navigateTo", &[t()], "(to, { external: true })"),
            Some("CWE-601")
        );
        assert_eq!(fires("navigateTo", &[t()], "(to)"), None);
        assert_eq!(
            fires("h", &[s("div"), t()], "('div', { innerHTML: html })"),
            Some("CWE-79")
        );
        assert_eq!(fires("$fetch", &[t()], "(target)"), Some("CWE-918"));
    }

    // ---------------- 6. Svelte / SvelteKit ----------------

    #[test]
    fn sveltekit_sources_and_sinks() {
        assert!(src_call("url.searchParams.get"));
        assert!(src_call("event.url.searchParams.get"));
        assert!(src_call("request.formData"));
        assert!(src_call("event.request.formData"));
        assert!(src_call("cookies.get"));
        assert!(is_jsts_source_member("event.params.slug"));
        assert!(is_jsts_source_member("$page.url.pathname"));
        assert!(is_jsts_source_param("{ params }"));
        assert!(!is_jsts_source_param("{ params, locals }"));
        assert_eq!(
            jsts_source_destructured_bindings("{ params, locals, url }: RequestEvent"),
            vec!["params".to_owned(), "url".to_owned()]
        );
        assert_eq!(
            jsts_source_destructured_bindings("{ params: { slug }, request: req }"),
            vec!["slug".to_owned(), "req".to_owned()]
        );
        assert!(jsts_source_destructured_bindings("{ url, method }").is_empty());
        assert!(!is_jsts_source_param("{ url }"));
        assert_eq!(
            fires("redirect", &[n(302), t()], "(302, next)"),
            Some("CWE-601")
        );
        assert_eq!(
            fires("redirect", &[n(303), s("/login")], "(303, '/login')"),
            None
        );
        assert_eq!(
            fires("redirect", &[t(), s("/x")], "(302, '/x')"),
            Some("CWE-601")
        );
    }

    // ---------------- 7. NestJS ----------------

    #[test]
    fn nestjs_params_and_sinks() {
        for p in [
            "@Query('q') q: string",
            "@Query() query: SearchDto",
            "@Param('id') id: string",
            "@Body() dto: CreateUserDto",
            "@Headers('x-api') h: string",
            "@Cookies('sid') sid: string",
            "@MessageBody() body: any",
            "@Args('id') id: string",
        ] {
            assert!(is_jsts_source_param(p), "{p}");
        }
        assert!(!is_jsts_source_param(
            "@Param('id', ParseIntPipe) id: number"
        ));
        assert!(!is_jsts_source_param(
            "@Query('page', new ParseIntPipe()) page: number"
        ));
        assert!(!is_jsts_source_param("@Req() req: Request"));
        assert!(!is_jsts_source_param("@Inject(CONFIG) cfg: Config"));
        assert!(!is_jsts_source_param(
            "private readonly users: UsersService"
        ));
        assert_eq!(fires("res.send", &[t()], "(html)"), Some("CWE-79"));
        assert_eq!(fires("res.redirect", &[t()], "(u)"), Some("CWE-601"));
        assert_eq!(
            fires("this.httpService.get", &[t()], "(url)"),
            Some("CWE-918")
        );
        assert_eq!(
            fires(
                "this.usersRepository.query",
                &[t()],
                "(`SELECT * FROM u WHERE id = ${id}`)"
            ),
            Some("CWE-89")
        );
        assert_eq!(
            fires(
                "this.usersRepository.query",
                &[s("SELECT * FROM u WHERE id = $1"), t()],
                "('SELECT * FROM u WHERE id = $1', [id])"
            ),
            None
        );
        assert_eq!(
            fires(
                "this.repo.createQueryBuilder('u').where",
                &[t()],
                "(`u.name = '${name}'`)"
            ),
            Some("CWE-89")
        );
        assert_eq!(
            fires(
                "this.repo.createQueryBuilder('u').where",
                &[s("u.name = :name"), t()],
                "('u.name = :name', { name })"
            ),
            None
        );
        assert_eq!(fires("qb.andWhere", &[t()], "(cond)"), Some("CWE-89"));
    }

    // ---------------- 8. Fastify ----------------

    #[test]
    fn fastify_sources_and_sinks() {
        for m in [
            "request.query.q",
            "request.body.x",
            "request.params.id",
            "request.headers.host",
        ] {
            assert!(is_jsts_source_member(m), "{m}");
        }
        assert_eq!(fires("reply.redirect", &[t()], "(url)"), Some("CWE-601"));
        assert_eq!(
            fires("reply.redirect", &[n(302), t()], "(302, url)"),
            Some("CWE-601")
        );
        assert_eq!(
            fires("reply.code(302).redirect", &[s("/home")], "('/home')"),
            None
        );
        // Strings default to text/plain and objects to JSON: only HTML-typed replies are XSS.
        assert_eq!(fires("reply.send", &[t()], "(body)"), None);
        assert_eq!(
            fires("reply.type('text/html').send", &[t()], "(html)"),
            Some("CWE-79")
        );
        assert_eq!(
            fires(
                "reply.header('Content-Type', 'text/html').send",
                &[t()],
                "(html)"
            ),
            Some("CWE-79")
        );
        assert_eq!(fires("reply.sendFile", &[t()], "(name)"), Some("CWE-22"));
        assert_eq!(fires("reply.raw.end", &[t()], "(x)"), Some("CWE-79"));
    }

    // ---------------- 9. Koa ----------------

    #[test]
    fn koa_sources_and_sinks() {
        for m in [
            "ctx.query.q",
            "ctx.params.id",
            "ctx.request.body.name",
            "ctx.headers.referer",
        ] {
            assert!(is_jsts_source_member(m), "{m}");
        }
        assert!(!is_jsts_source_member("ctx.state.user"));
        assert!(src_call("ctx.get"));
        assert!(src_call("ctx.request.get"));
        assert!(src_call("ctx.cookies.get"));
        assert_eq!(fires("ctx.redirect", &[t()], "(url)"), Some("CWE-601"));
        assert_eq!(
            fires("ctx.set", &[s("Location"), t()], "('Location', u)"),
            Some("CWE-601")
        );
        assert_eq!(
            match_jsts_assignment_sink("ctx.body", "`<p>${q}</p>`").map(|h| h.cwe),
            Some("CWE-79")
        );
        // Koa serves plain-text strings as `text/plain`, NOT `text/html`.
        assert!(match_jsts_assignment_sink("ctx.body", "`Hi ${q}`").is_none());
        assert!(match_jsts_assignment_sink("ctx.body", "plainText").is_none());
        assert!(match_jsts_assignment_sink("ctx.body", "{ q: ctx.query.q }").is_none());
    }

    // ---------------- 10. Hono / Hapi / Remix ----------------

    #[test]
    fn hono_hapi_sources_and_sinks() {
        for f in [
            "c.req.query",
            "c.req.param",
            "c.req.header",
            "c.req.valid",
            "c.req.json",
            "c.req.parseBody",
        ] {
            assert!(src_call(f), "{f}");
        }
        assert!(!src_call("c.get"));
        assert_eq!(fires("c.html", &[t()], "(page)"), Some("CWE-79"));
        assert_eq!(fires("c.html", &[t()], "(html`<p>${q}</p>`)"), None);
        assert_eq!(fires("c.html", &[t()], "(<Page q={q} />)"), None);
        assert_eq!(fires("c.json", &[t()], "({ q })"), None);
        assert_eq!(fires("c.text", &[t()], "(q)"), None);
        assert_eq!(fires("c.redirect", &[t()], "(to)"), Some("CWE-601"));
        assert_eq!(
            fires("c.redirect", &[t(), n(301)], "(to, 301)"),
            Some("CWE-601")
        );
        // Hapi
        assert!(is_jsts_source_member("request.payload.name"));
        assert!(is_jsts_source_member("request.state.session"));
        assert_eq!(fires("h.redirect", &[t()], "(to)"), Some("CWE-601"));
        assert_eq!(fires("h.response", &[t()], "(msg)"), Some("CWE-79"));
        assert_eq!(fires("h.response", &[t()], "({ msg })"), None);
        // Remix
        assert!(is_jsts_source_param(
            "{ request, params }: LoaderFunctionArgs"
        ));
        assert_eq!(
            fires("redirect", &[t(), n(302)], "(to, 302)"),
            Some("CWE-601")
        );
    }

    // ---------------- 11. ORMs / SQL / Mongo ----------------

    #[test]
    fn orm_sql_sinks_only_check_sql_text() {
        assert_eq!(
            fires("prisma.$queryRawUnsafe", &[t()], "(sql)"),
            Some("CWE-89")
        );
        assert_eq!(
            fires("prisma.$executeRawUnsafe", &[t(), t()], "(sql, id)"),
            Some("CWE-89")
        );
        assert_eq!(
            fires(
                "prisma.$queryRawUnsafe",
                &[s("SELECT * FROM u WHERE id = $1"), t()],
                "('SELECT * FROM u WHERE id = $1', id)"
            ),
            None
        );
        // Tagged templates are parameterized: NEVER flag `$queryRaw`.
        assert_eq!(fires("prisma.$queryRaw", &[t()], ""), None);
        assert_eq!(fires("prisma.$executeRaw", &[t()], ""), None);
        assert_eq!(fires("Prisma.raw", &[t()], "(frag)"), Some("CWE-89"));
        assert_eq!(fires("sequelize.query", &[t()], "(sql)"), Some("CWE-89"));
        assert_eq!(
            fires(
                "sequelize.query",
                &[s("SELECT * FROM u WHERE id = :id"), t()],
                "('SELECT * FROM u WHERE id = :id', { replacements: { id } })"
            ),
            None
        );
        assert_eq!(fires("Sequelize.literal", &[t()], "(x)"), Some("CWE-89"));
        assert_eq!(fires("knex.raw", &[t()], "(sql)"), Some("CWE-89"));
        assert_eq!(
            fires("knex.raw", &[s("select ?"), t()], "('select ?', [id])"),
            None
        );
        assert_eq!(
            fires("knex('u').whereRaw", &[t()], "(cond)"),
            Some("CWE-89")
        );
        assert_eq!(fires("pool.query", &[t()], "(sql)"), Some("CWE-89"));
        assert_eq!(
            fires("pool.query", &[s("SELECT $1"), t()], "('SELECT $1', [id])"),
            None
        );
        assert_eq!(fires("connection.query", &[t()], "(sql)"), Some("CWE-89"));
        assert_eq!(fires("connection.execute", &[t()], "(sql)"), Some("CWE-89"));
        assert_eq!(fires("db.query", &[t()], "(sql)"), Some("CWE-89"));
        assert_eq!(fires("manager.query", &[t()], "(sql)"), Some("CWE-89"));
        assert_eq!(fires("db.prepare", &[t()], "(sql)"), Some("CWE-89"));
        assert_eq!(fires("db.exec", &[t()], "(sql)"), Some("CWE-89"));
        assert_eq!(fires("sql.unsafe", &[t()], "(q)"), Some("CWE-89"));
        assert_eq!(fires("db.any", &[t()], "(q)"), Some("CWE-89"));
        // Drizzle / postgres.js tagged templates and config objects are never flagged.
        assert_eq!(
            fires(
                "db.execute",
                &[t()],
                "(sql`select * from u where id = ${id}`)"
            ),
            None
        );
        assert_eq!(
            fires(
                "client.query",
                &[t()],
                "({ text: 'SELECT $1', values: [id] })"
            ),
            None
        );
        assert_eq!(fires("Promise.all", &[t()], "(ps)"), None);
        assert_eq!(fires("String.raw", &[t()], ""), None);
        assert_eq!(fires("cache.query", &[t()], "(k)"), None);
        // Mongo / Mongoose $where
        assert_eq!(
            fires(
                "User.find",
                &[t()],
                "({ $where: `this.name == '${name}'` })"
            ),
            Some("CWE-94")
        );
        assert_eq!(fires("User.find().$where", &[t()], "(js)"), Some("CWE-94"));
        assert_eq!(fires("User.find", &[t()], "({ name })"), None);
    }

    // ---------------- 12. Node.js core ----------------

    #[test]
    fn node_core_command_and_code() {
        assert_eq!(fires("child_process.exec", &[t()], "(cmd)"), Some("CWE-78"));
        assert_eq!(fires("exec", &[t()], "(cmd)"), Some("CWE-78"));
        assert_eq!(fires("cp.execSync", &[t()], "(cmd)"), Some("CWE-78"));
        assert_eq!(
            fires("child_process.spawnSync", &[t()], "(bin, ['-a'])"),
            Some("CWE-78")
        );
        assert_eq!(
            fires("spawn", &[s("ls"), t()], "('ls', [dir])"),
            Some("CWE-78")
        );
        assert_eq!(
            fires("spawnSync", &[s("sh"), t()], "('sh', ['-c', req.query.c])"),
            Some("CWE-78")
        );
        assert_eq!(
            fires("execFile", &[s("sh"), t()], "('sh', ['-c', req.query.c])"),
            Some("CWE-78")
        );
        assert_eq!(
            fires("execa", &[s("sh"), t()], "('sh', ['-c', req.query.c])"),
            Some("CWE-78")
        );
        assert_eq!(
            fires(
                "spawn",
                &[s("sh"), t()],
                "('sh', ['-c', x], { shell: true })"
            ),
            Some("CWE-78")
        );
        // ssh2 `conn.exec(cmd, cb)` is CWE-78 (Command Injection), NEVER CWE-89 (SQLi)!
        assert_eq!(fires("conn.exec", &[t()], "(cmd, cb)"), Some("CWE-78"));
        assert_eq!(fires("sshClient.exec", &[t()], "(cmd, cb)"), Some("CWE-78"));
        assert_eq!(
            fires("require('child_process').exec", &[t()], "(cmd)"),
            Some("CWE-78")
        );
        assert_eq!(fires("shell.exec", &[t()], "(cmd)"), Some("CWE-78"));
        // RegExp.exec is NEVER command execution.
        assert_eq!(fires("/^\\d+$/.exec", &[t()], "(input)"), None);
        assert_eq!(fires("pattern.exec", &[t()], "(input)"), None);
        assert_eq!(fires("re.exec", &[t()], "(input)"), None);
        assert_eq!(fires("new RegExp(p).exec", &[t()], "(input)"), None);
        assert_eq!(fires("eval", &[t()], "(code)"), Some("CWE-94"));
        assert_eq!(
            fires("Function", &[s("a"), t()], "('a', body)"),
            Some("CWE-94")
        );
        assert_eq!(
            fires("vm.runInContext", &[t()], "(code, ctx)"),
            Some("CWE-94")
        );
        assert_eq!(
            fires("vm.runInNewContext", &[t()], "(code)"),
            Some("CWE-94")
        );
        assert_eq!(
            fires("vm.runInThisContext", &[t()], "(code)"),
            Some("CWE-94")
        );
        assert_eq!(
            fires("setTimeout", &[t()], "('run(' + q + ')', 10)"),
            Some("CWE-94")
        );
        assert_eq!(fires("setTimeout", &[t()], "(code, 10)"), None);
        assert_eq!(
            fires("setTimeout", &[t()], "(this.tick.bind(this, id), 50)"),
            None
        );
        assert_eq!(fires("setTimeout", &[t()], "(() => run(q), 10)"), None);
        assert_eq!(fires("require", &[s("fs")], "('fs')"), None);
        assert_eq!(fires("require", &[t()], "(mod)"), Some("CWE-94"));
    }

    #[test]
    fn node_core_fs_crypto_ssrf() {
        for f in [
            "fs.readFile",
            "fs.readFileSync",
            "fs.promises.readFile",
            "fsp.writeFile",
            "fs.createReadStream",
            "fs.unlinkSync",
            "readFile",
            "fse.outputFile",
        ] {
            assert_eq!(fires(f, &[t()], "(p)"), Some("CWE-22"), "{f}");
        }
        assert_eq!(
            fires("fs.writeFileSync", &[s("/tmp/a"), t()], "('/tmp/a', data)"),
            None
        );
        assert_eq!(
            fires("fs.rename", &[s("/a"), t()], "('/a', dst)"),
            Some("CWE-22")
        );
        assert_eq!(fires("cache.open", &[t()], "(p)"), None);
        assert_eq!(
            fires("crypto.createHash", &[s("md5")], "('md5')"),
            Some("CWE-328")
        );
        assert_eq!(
            fires("crypto.createHash", &[s("sha1")], "('sha1')"),
            Some("CWE-328")
        );
        assert_eq!(
            fires("crypto.createHash", &[s("sha256")], "('sha256')"),
            None
        );
        assert_eq!(fires("crypto.createHash", &[t()], "(alg)"), None);
        assert_eq!(
            fires(
                "crypto.createCipheriv",
                &[s("des-ede3-cbc")],
                "('des-ede3-cbc', k, iv)"
            ),
            Some("CWE-327")
        );
        assert_eq!(
            fires(
                "crypto.createCipheriv",
                &[s("aes-256-gcm")],
                "('aes-256-gcm', k, iv)"
            ),
            None
        );
        for f in [
            "fetch",
            "axios.get",
            "axios.post",
            "axios",
            "got",
            "got.get",
            "http.get",
            "https.get",
            "request",
            "https.request",
        ] {
            assert_eq!(fires(f, &[t()], "(url)"), Some("CWE-918"), "{f}");
        }
        assert_eq!(
            fires(
                "axios.post",
                &[s("https://api"), t()],
                "('https://api', req.body)"
            ),
            None
        );
        assert_eq!(
            fires("axios", &[t()], "({ url: CONST, data: req.body })"),
            None
        );
        // Fixed-origin URLs with path suffix interpolation are NOT SSRF FPs, while dynamic
        // hosts remain SSRF!
        assert_eq!(
            fires("fetch", &[t()], "(\"https://api.x/users/\" + id)"),
            None
        );
        assert_eq!(
            fires("axios.get", &[t()], "(`https://api.x/users/${id}`)"),
            None
        );
        assert_eq!(
            fires("fetch", &[t()], "(\"https://\" + req.query.host + \"/a\")"),
            Some("CWE-918")
        );
        assert_eq!(
            fires("fetch", &[t()], "(`https://${host}/a`)"),
            Some("CWE-918")
        );
        assert_eq!(
            fires("fetch", &[t()], "(`https://api.x${suffix}`)"),
            Some("CWE-918")
        );
        // `.length` / `.byteLength` are never source members (`"LIMIT " + req.body.items.length`).
        assert!(!is_jsts_source_member("req.body.items.length"));
        assert!(!is_jsts_source_member("req.query.q.byteLength"));
        assert!(is_jsts_path_normalizer("path.resolve"));
        assert!(is_jsts_path_normalizer("path.normalize"));
        assert!(is_jsts_path_normalizer("fs.realpathSync"));
        assert!(!is_jsts_path_normalizer("path.join"));
        assert_eq!(san("path.resolve"), None);
        assert_eq!(san("path.normalize"), None);
        assert_eq!(san("path.join"), None);
    }

    #[test]
    fn process_env_and_argv_are_never_sources() {
        for m in [
            "process.env.DATABASE_URL",
            "process.env['HOME']",
            "process.argv[2]",
            "process.argv",
        ] {
            assert!(!is_jsts_source_member(m), "{m}");
        }
        assert!(!src_call("process.env.get"));
        assert!(!src_call("process.cwd"));
        assert!(!is_jsts_source_param("{ params = process.env.X }"));
    }

    // ---------------- 13. Template engines ----------------

    #[test]
    fn template_engine_source_injection_only() {
        assert_eq!(fires("ejs.render", &[t()], "(tpl, data)"), Some("CWE-94"));
        assert_eq!(
            fires(
                "ejs.render",
                &[s("<p><%= q %></p>"), t()],
                "('<p><%= q %></p>', { q })"
            ),
            None
        );
        assert_eq!(fires("pug.render", &[t()], "(tpl)"), Some("CWE-94"));
        assert_eq!(fires("pug.compile", &[t()], "(tpl)"), Some("CWE-94"));
        assert_eq!(fires("Handlebars.compile", &[t()], "(tpl)"), Some("CWE-94"));
        assert_eq!(
            fires("nunjucks.renderString", &[t()], "(tpl, ctx)"),
            Some("CWE-94")
        );
        assert_eq!(
            fires(
                "nunjucks.renderString",
                &[s("{{ q }}"), t()],
                "('{{ q }}', { q })"
            ),
            None
        );
        assert_eq!(fires("_.template", &[t()], "(tpl)"), Some("CWE-94"));
        assert_eq!(
            fires("new Handlebars.SafeString", &[t()], "(html)"),
            Some("CWE-79")
        );
        assert_eq!(
            fires("Handlebars.SafeString", &[t()], "(html)"),
            Some("CWE-79")
        );
        assert_eq!(
            fires("Mustache.render", &[t()], "(tpl, view)"),
            Some("CWE-79")
        );
        assert_eq!(
            fires("Mustache.render", &[s("{{q}}"), t()], "('{{q}}', view)"),
            None
        );
        assert_eq!(fires("ejs.renderFile", &[t()], "(p)"), Some("CWE-22"));
    }

    // ---------------- 14. Sanitizers (CWE-typed isolation) ----------------

    #[test]
    fn sanitizers_are_cwe_typed() {
        // Qualified known-library sanitizers work without needing bare-name import lookup.
        for f in [
            "DOMPurify.sanitize",
            "purify.sanitize",
            "he.encode",
            "he.escape",
            "validator.escape",
            "_.escape",
            "Handlebars.escapeExpression",
        ] {
            assert_eq!(san(f), Some(CWE_MASK_XSS), "{f}");
        }
        // B4: Bare sanitizer names MUST NOT match without a matching library import!
        for bare in [
            "sanitizeHtml",
            "escapeHtml",
            "xss",
            "filterXSS",
            "escapeId",
            "escapeLiteral",
            "shellEscape",
            "shellQuote",
            "escapeShellArg",
            "sanitizeFilename",
        ] {
            assert_eq!(san(bare), None, "bare `{bare}` without import must be None");
        }
        // With matching library imports, bare sanitizer names match their exact CWE mask.
        assert_eq!(
            san_with("sanitizeHtml", &["sanitize-html"]),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(san_with("escapeHtml", &["escape-html"]), Some(CWE_MASK_XSS));
        assert_eq!(san_with("xss", &["xss"]), Some(CWE_MASK_XSS));
        assert_eq!(san_with("filterXSS", &["xss"]), Some(CWE_MASK_XSS));
        assert_eq!(san_with("escapeId", &["sqlstring"]), Some(CWE_MASK_SQLI));
        assert_eq!(san_with("escapeLiteral", &["pg"]), Some(CWE_MASK_SQLI));
        assert_eq!(
            san_with("shellEscape", &["shell-escape"]),
            Some(CWE_MASK_CMDI)
        );
        assert_eq!(
            san_with("shellQuote", &["shell-quote"]),
            Some(CWE_MASK_CMDI)
        );
        assert_eq!(
            san_with("escapeShellArg", &["shescape"]),
            Some(CWE_MASK_CMDI)
        );
        assert_eq!(
            san_with("sanitizeFilename", &["sanitize-filename"]),
            Some(CWE_MASK_PATH)
        );
        assert_eq!(san("shellQuote.quote"), Some(CWE_MASK_CMDI));
        assert_eq!(san("connection.escapeId"), Some(CWE_MASK_SQLI));
        assert_eq!(san("client.escapeLiteral"), Some(CWE_MASK_SQLI));
        assert_eq!(san("ldapEscape.filter"), Some(CWE_MASK_LDAPI));
        assert_eq!(san("encodeURIComponent"), Some(CWE_MASK_CRLF));

        // Removed unsound sanitizers:
        // - `basename`/`path.basename` returns `".."` for `".."` -> NOT a PATH sanitizer!
        assert_eq!(san("path.basename"), None);
        assert_eq!(san("basename"), None);
        // - mysqljs `conn.escape(obj)` object-bypass -> NOT a SQLI sanitizer!
        assert_eq!(san("mysql.escape"), None);
        assert_eq!(san("conn.escape"), None);
        // - `ldapEscape.dn` does not escape `*()` -> NOT an LDAP-filter sanitizer!
        assert_eq!(san("ldapEscape.dn"), None);

        // Unrelated / generic names are never sanitizers.
        assert_eq!(san("escape"), None);
        assert_eq!(san("obj.sanitize"), None);
        assert_eq!(san("myHelper.escapeHtml"), None);
        assert_eq!(san("JSON.stringify"), None);
        assert_eq!(san("url.parse"), None);
        assert_eq!(san("String"), None);

        // An HTML escaper never refutes SQLi / CMDi / Path / Redirect sinks.
        let html_escaped =
            AbstractValue::Sanitized(san_with("escapeHtml", &["escape-html"]).unwrap());
        assert_eq!(
            fires("res.send", std::slice::from_ref(&html_escaped), "(x)"),
            None
        );
        assert_eq!(
            fires("pool.query", std::slice::from_ref(&html_escaped), "(x)"),
            Some("CWE-89")
        );
        assert_eq!(
            fires("exec", std::slice::from_ref(&html_escaped), "(x)"),
            Some("CWE-78")
        );
        assert_eq!(
            fires("fs.readFile", std::slice::from_ref(&html_escaped), "(x)"),
            Some("CWE-22")
        );
        assert_eq!(
            fires("res.redirect", std::slice::from_ref(&html_escaped), "(x)"),
            Some("CWE-601")
        );
        // A path sanitizer never refutes XSS, and shell quoting never refutes SQLi.
        let safe_name =
            AbstractValue::Sanitized(san_with("sanitizeFilename", &["sanitize-filename"]).unwrap());
        assert_eq!(
            fires("fs.readFile", std::slice::from_ref(&safe_name), "(x)"),
            None
        );
        assert_eq!(
            fires("res.send", std::slice::from_ref(&safe_name), "(x)"),
            Some("CWE-79")
        );
        let quoted = AbstractValue::Sanitized(san_with("shellEscape", &["shell-escape"]).unwrap());
        assert_eq!(fires("exec", std::slice::from_ref(&quoted), "(x)"), None);
        assert_eq!(
            fires("db.query", std::slice::from_ref(&quoted), "(x)"),
            Some("CWE-89")
        );
        // Nothing sanitizes SSRF / NoSQL (mask 0).
        assert_eq!(
            fires("fetch", std::slice::from_ref(&html_escaped), "(x)"),
            Some("CWE-918")
        );
    }

    // ---------------- #28 expansion: DB / ORM / NoSQL ----------------

    #[test]
    fn db_orm_nosql_expansion() {
        // Drizzle / Kysely: `sql.raw` is raw, the `sql` tagged template is parameterized.
        assert_eq!(fires("sql.raw", &[t()], "(col)"), Some("CWE-89"));
        assert_eq!(fires("db.execute", &[t()], "(sql`select ${id}`)"), None);
        // MikroORM / Objection / Bookshelf / Lucid / Sails-Waterline.
        assert_eq!(fires("em.execute", &[t()], "(q)"), Some("CWE-89"));
        assert_eq!(
            fires("em.getConnection().execute", &[t()], "(q)"),
            Some("CWE-89")
        );
        assert_eq!(fires("qb.raw", &[t()], "(q)"), Some("CWE-89"));
        assert_eq!(fires("Person.knex().raw", &[t()], "(q)"), Some("CWE-89"));
        assert_eq!(
            fires("Person.query().whereRaw", &[t()], "(q)"),
            Some("CWE-89")
        );
        assert_eq!(
            fires("User.query", &[s("whereRaw"), t()], "('whereRaw', q)"),
            Some("CWE-89")
        );
        assert_eq!(
            fires("User.query", &[s("where"), t()], "('where', 'id', id)"),
            None
        );
        assert_eq!(fires("db.rawQuery", &[t()], "(q)"), Some("CWE-89"));
        assert_eq!(
            fires(
                "Database.rawQuery",
                &[s("select ?"), t()],
                "('select ?', [id])"
            ),
            None
        );
        assert_eq!(
            fires("sails.getDatastore().sendNativeQuery", &[t()], "(q)"),
            Some("CWE-89")
        );
        // mssql / oracledb / cassandra-driver / better-sqlite3 / sqlite3 / LoopBack repositories.
        assert_eq!(fires("pool.request().query", &[t()], "(q)"), Some("CWE-89"));
        assert_eq!(
            fires("new sql.Request().batch", &[t()], "(q)"),
            Some("CWE-89")
        );
        assert_eq!(
            fires(
                "connection.execute",
                &[s("select :id"), t()],
                "('select :id', { id })"
            ),
            None
        );
        assert_eq!(
            fires("cassandraClient.execute", &[t()], "(cql)"),
            Some("CWE-89")
        );
        assert_eq!(fires("db.all", &[t()], "(q)"), Some("CWE-89"));
        assert_eq!(
            fires("this.productRepository.execute", &[t()], "(q)"),
            Some("CWE-89")
        );
        // Non-SQL clients are never SQL sinks.
        for f in [
            "apolloClient.query",
            "graphqlClient.query",
            "redisClient.multi",
            "mongoClient.db",
            "httpClient.query",
            "s3Client.execute",
        ] {
            assert_eq!(fires(f, &[t()], "(x)"), None, "{f}");
        }
        // Mongo: server-side JS is CWE-94; raw request objects as filters are CWE-943.
        assert_eq!(
            fires(
                "collection.aggregate",
                &[t()],
                "([{ $match: { $expr: { $function: f } } }])"
            ),
            Some("CWE-94")
        );
        assert_eq!(
            fires("collection.mapReduce", &[t(), s("r")], "(map, 'r')"),
            Some("CWE-94")
        );
        assert_eq!(fires("User.findOne", &[t()], "(req.body)"), Some("CWE-943"));
        assert_eq!(
            fires("User.find", &[t()], "(ctx.request.body)"),
            Some("CWE-943")
        );
        assert_eq!(
            fires("User.findOne", &[t()], "({ email: req.body.email })"),
            None
        );
        // Redis / ioredis Lua scripts.
        assert_eq!(
            fires("redis.eval", &[t(), n(0)], "(script, 0)"),
            Some("CWE-94")
        );
        assert_eq!(
            fires("redis.eval", &[s("return 1"), n(0)], "('return 1', 0)"),
            None
        );
        assert_eq!(fires("redis.get", &[t()], "(key)"), None);
    }

    // ---------------- #28 expansion: meta-frameworks / backends / clients ----------------

    #[test]
    fn meta_framework_expansion() {
        // Astro
        assert!(is_jsts_source_member("Astro.params.slug"));
        assert!(is_jsts_source_member("Astro.url.pathname"));
        assert!(src_call("Astro.url.searchParams.get"));
        assert!(src_call("Astro.cookies.get"));
        assert!(src_call("Astro.request.formData"));
        assert_eq!(fires("Astro.redirect", &[t()], "(next)"), Some("CWE-601"));
        // SolidStart / Solid Router
        assert!(is_jsts_source_member("searchParams.q"));
        assert!(src_call("useParams"));
        // Qwik City
        assert!(src_call("requestEvent.query.get"));
        assert!(src_call("requestEvent.cookie.get"));
        assert!(is_jsts_source_member("requestEvent.params.id"));
        assert!(is_jsts_source_member("useLocation().url.searchParams"));
        assert_eq!(
            fires("requestEvent.redirect", &[n(302), t()], "(302, to)"),
            Some("CWE-601")
        );
        assert_eq!(
            fires("requestEvent.html", &[n(200), t()], "(200, page)"),
            Some("CWE-79")
        );
        assert_eq!(
            fires("requestEvent.json", &[n(200), t()], "(200, data)"),
            None
        );
        // AdonisJS
        for f in [
            "request.input",
            "request.all",
            "request.only",
            "request.qs",
            "request.param",
            "request.header",
            "request.cookie",
        ] {
            assert!(src_call(f), "{f}");
        }
        assert_eq!(
            fires("response.redirect().toPath", &[t()], "(to)"),
            Some("CWE-601")
        );
        assert_eq!(fires("view.renderRaw", &[t()], "(src)"), Some("CWE-94"));
        assert_eq!(
            fires("view.render", &[s("home"), t()], "('home', { q })"),
            None
        );
        // Sails.js
        assert!(src_call("req.allParams"));
        // LoopBack 4
        assert!(is_jsts_source_param("@param.query.string('q') q: string"));
        assert!(is_jsts_source_param("@requestBody() body: Note"));
        assert!(!is_jsts_source_param("@param.path.number('id') id: number"));
        // tRPC / Apollo / GraphQL Yoga resolvers
        // `ctx` is server state: the whole pattern is not a source, but `input` binds one.
        assert!(!is_jsts_source_param("{ input, ctx }"));
        assert!(is_jsts_source_param("{ input }"));
        assert_eq!(
            jsts_source_destructured_bindings("{ input, ctx }"),
            vec!["input".to_owned()]
        );
        assert!(is_jsts_source_member("opts.input.id"));
        assert!(is_jsts_source_param("args: QueryUserArgs"));
        assert!(is_jsts_source_param("{ id }: MutationDeletePostArgs"));
        assert!(!is_jsts_source_param("args: string[]"));
        assert!(!is_jsts_source_param("ctx: Context"));
        // Meteor / Undici / Got / Superagent / needle / wretch
        assert_eq!(fires("HTTP.get", &[t()], "(url)"), Some("CWE-918"));
        assert_eq!(
            fires("HTTP.call", &[s("GET"), t()], "('GET', url)"),
            Some("CWE-918")
        );
        assert_eq!(
            fires("needle", &[s("get"), t()], "('get', url)"),
            Some("CWE-918")
        );
        assert_eq!(
            fires("needle", &[t(), s("https://x")], "(method, 'https://x')"),
            None
        );
        assert_eq!(fires("undici.request", &[t()], "(url)"), Some("CWE-918"));
        assert_eq!(fires("superagent.post", &[t()], "(url)"), Some("CWE-918"));
        assert_eq!(fires("wretch", &[t()], "(url)"), Some("CWE-918"));
        // Lit / raw-HTML template attributes (Angular `[innerHTML]` is sanitized by Angular).
        assert_eq!(fires("unsafeHTML", &[t()], "(html)"), Some("CWE-79"));
        for a in [
            "dangerouslySetInnerHTML",
            "v-html",
            "set:html",
            "innerHTML",
            ":innerHTML",
        ] {
            assert_eq!(
                match_jsts_html_attr_sink(a).map(|h| h.cwe),
                Some("CWE-79"),
                "{a}"
            );
        }
        assert!(match_jsts_html_attr_sink("[innerHTML]").is_none());
        assert!(match_jsts_html_attr_sink("title").is_none());
    }

    // ---------------- Misc + prefilter ----------------

    #[test]
    fn misc_sinks() {
        assert_eq!(
            fires("serialize.unserialize", &[t()], "(data)"),
            Some("CWE-502")
        );
        assert_eq!(
            fires("xpath.select", &[t()], "(expr, doc)"),
            Some("CWE-643")
        );
        assert_eq!(
            fires("libxmljs.parseXml", &[t()], "(xml, { noent: true })"),
            Some("CWE-611")
        );
        assert_eq!(fires("libxmljs.parseXml", &[t()], "(xml)"), None);
        assert_eq!(fires("document.write", &[t()], "(h)"), Some("CWE-79"));
        assert_eq!(
            fires(
                "el.insertAdjacentHTML",
                &[s("beforeend"), t()],
                "('beforeend', h)"
            ),
            Some("CWE-79")
        );
        assert_eq!(fires("$('#out').html", &[t()], "(h)"), Some("CWE-79"));
        assert_eq!(
            fires("window.location.assign", &[t()], "(u)"),
            Some("CWE-601")
        );
        assert_eq!(fires("window.open", &[t()], "(u)"), Some("CWE-601"));
        assert_eq!(
            match_jsts_assignment_sink("window.location.href", "next").map(|h| h.cwe),
            Some("CWE-601")
        );
        assert!(match_jsts_assignment_sink("el.textContent", "x").is_none());
        assert_eq!(fires("console.log", &[t()], "(x)"), None);
        assert_eq!(
            fires("map.set", &[s("location"), t()], "('location', x)"),
            None
        );
    }

    #[test]
    fn prefilter_covers_sinks() {
        for src in [
            "res.send(x)",
            "ctx.response.body = h",
            "fs.symlinkSync(a, b)",
            "child_process.exec(c)",
            "prisma.$queryRawUnsafe(q)",
            "knex.raw(q)",
            "this.sanitizer.bypassSecurityTrustHtml(v)",
            "el.innerHTML = v",
            "NextResponse.redirect(u)",
            "redirect(302, u)",
            "fetch(u)",
            "crypto.createHash('md5')",
            "vm.runInNewContext(c)",
            "ejs.render(t)",
            "fs.readFileSync(p)",
            "c.html(p)",
            "User.find({ $where: w })",
            "qb.where(c)",
            "User.findOne(req.body)",
            "pool.request().batch(q)",
            "collection.mapReduce(m, r)",
            "unsafeSVG(x)",
            "HTTP.call('GET', u)",
        ] {
            assert!(might_contain_jsts_sink(src), "{src}");
        }
        assert!(!might_contain_jsts_sink(
            "const a = 1 + 2;\nconsole.log(a);"
        ));
    }

    #[test]
    fn callee_parsing_is_top_level() {
        let c = Callee::parse("reply.type('a.b/c').send");
        assert_eq!(c.bases, vec!["reply", "type", "send"]);
        let c = Callee::parse("this.route?.snapshot!.paramMap.get");
        assert_eq!(c.path(), "route.snapshot.paramMap.get");
        assert!(c.had_this);
        assert_eq!(arg_text("(a, f(b, c), 'x,y')", 2).as_deref(), Some("'x,y'"));
        assert_eq!(arg_text("foo.bar(x)(1, 2)", 1).as_deref(), Some("2"));
        assert!(is_tagged_template("sql`select ${x}`"));
        assert!(is_tagged_template("Prisma.sql`select ${x}`"));
        assert!(!is_tagged_template("`select ${x}`"));
    }
}
