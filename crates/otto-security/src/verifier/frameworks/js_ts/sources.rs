//! JS / TS / Angular untrusted input sources (parameters, member accesses, and call accessors).
//!
//! Soundness invariant: `process.env` and `process.argv` are operator-controlled and NEVER
//! sources.

use super::super::contains_any;
use super::callee::{method_or, split_top_level, Callee};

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

/// NestJS / LoopBack pipes and coercers that narrow the bound value to number / bool / UUID / enum.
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
/// (Next.js `{ params, searchParams }`, SvelteKit/Remix `{ params, url, request, cookies }`,
/// Elysia `{ query, body, params, headers, cookie }`).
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
    // Qwik City / Elysia request events `({ params, query, cookie })`.
    "cookie",
];

/// A destructured pattern is treated as a framework handler parameter when it binds at least one
/// of these unambiguous request keys, OR binds at least two Elysia/HTTP request keys together
/// (e.g. `{ query, body }`). A bare `{ url }` helper argument is NOT treated as a source.
const DESTRUCTURED_STRONG_KEYS: &[&str] = &["params", "searchParams", "request", "input"];

/// Keys that indicate an Elysia / HTTP handler when at least two appear together (`{ query, body }`).
const DESTRUCTURED_PAIR_KEYS: &[&str] = &["query", "body", "headers", "cookie", "cookies"];

fn has_strong_destructured_keys(keys: &[(String, String)]) -> bool {
    if keys
        .iter()
        .any(|(k, _)| DESTRUCTURED_STRONG_KEYS.contains(&k.as_str()))
    {
        return true;
    }
    let pair_hits = keys
        .iter()
        .filter(|(k, _)| DESTRUCTURED_PAIR_KEYS.contains(&k.as_str()))
        .count();
    pair_hits >= 2
}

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
/// NestJS/LoopBack-style decorators (`@Query('q') q: string`, `@Body() dto`) without a coercing
/// pipe, GraphQL codegen `*Args` types, or a destructured handler parameter whose keys are ALL
/// request-derived (`{ params, searchParams }`, `{ query, body }`).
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
        && has_strong_destructured_keys(&keys)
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
    if !has_strong_destructured_keys(&keys) {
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
    // Express / Fastify / Hapi / Restify / Polka / Next.js Pages API / Node http.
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
    "req.pathname",
    "req.search",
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
    // Koa (+ koa-router / koa-body) & Elysia (`ctx.query`, `ctx.body`, `ctx.params`, `ctx.cookie`).
    "ctx.query",
    "ctx.body",
    "ctx.params",
    "ctx.headers",
    "ctx.header",
    "ctx.cookie",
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
    // FeathersJS hooks / service context.
    "context.params.query",
    "context.params.headers",
    "context.params.route",
    "context.data",
    "hook.params.query",
    "hook.params.headers",
    "hook.data",
    // Next.js getServerSideProps / Apollo / GraphQL Yoga / Mercurius contexts.
    "context.query",
    "context.params",
    "context.resolvedUrl",
    "context.req.headers",
    "context.req.cookies",
    "context.req.url",
    "context.request.headers",
    "context.reply.request.query",
    "context.reply.request.headers",
    "contextValue.req.headers",
    "contextValue.headers",
    "initialContext.request.headers",
    "props.searchParams",
    // Gatsby page component `props.location.*`.
    "props.location.search",
    "props.location.hash",
    "props.location.href",
    "props.location.pathname",
    // Nuxt / h3 / AnalogJS and SvelteKit request events.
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
    // Socket.IO handshake & request metadata.
    "socket.handshake.query",
    "socket.handshake.headers",
    "socket.handshake.auth",
    "socket.handshake.url",
    "socket.request.headers",
    "socket.request.url",
    // Meteor server method connection headers.
    "connection.httpHeaders",
    // Next.js App Router `searchParams` prop, SolidStart `const [searchParams] = ...`.
    "searchParams",
    // tRPC `(opts) => opts.input`.
    "opts.input",
    // Next.js Pages Router / Vue Router.
    "router.query",
    "router.asPath",
    "router.currentRoute.value.query",
    "router.currentRoute.value.params",
    "win.location",
    // AngularJS routes.
    "$routeParams",
    "$stateParams",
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

/// Bare (imported) helpers returning request data: Nuxt/h3/AnalogJS, Hono, Vue/Next/React/
/// SolidStart/TanStack Router/Qwik/NgRx Router Store hooks.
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
    // TanStack Start / Router hooks.
    "useSearch",
    "useLoaderDeps",
    // NgRx `@ngrx/router-store` URL/query/param selectors.
    "selectQueryParam",
    "selectQueryParams",
    "selectRouteParam",
    "selectRouteParams",
    "selectUrl",
    "selectFragment",
    // Angular / AnalogJS route parameter injectors.
    "injectParams",
    "injectQueryParams",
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
    // Express / Restify / Sails `req.get('X')` / `req.header('X')` / `req.param('id')`.
    if (c.n() == 2 && matches!(root, "req" | "request") && matches!(m, "get" | "header" | "param"))
        // AngularJS
        || (root == "$location" && matches!(m, "search" | "hash" | "url" | "absUrl"))
    {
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
    is_get_accessor_call(&c, m)
}

/// Request accessor METHODS of AdonisJS (`request.input`/`ctx.request.qs`), Sails.js
/// (`req.allParams`), Micro (`micro.json`/`text`/`buffer`), Meteor (`FlowRouter.getQueryParam`),
/// and TanStack Router (`Route.useSearch`/`Route.useParams`).
fn is_request_accessor_call(c: &Callee, m: &str) -> bool {
    let adonis = ((c.n() == 2 && c.root() == "request")
        || (c.n() == 3 && matches!(c.root(), "ctx" | "context") && c.recv() == "request"))
        && ADONIS_REQUEST_METHODS.contains(&m);
    let sails = c.n() == 2 && c.root() == "req" && m == "allParams";
    let micro = c.n() == 2 && c.root() == "micro" && matches!(m, "json" | "text" | "buffer");
    let meteor =
        c.n() == 2 && c.root() == "FlowRouter" && matches!(m, "getQueryParam" | "getParam");
    let tanstack = c.n() == 2
        && c.root() == "Route"
        && matches!(m, "useSearch" | "useParams" | "useLoaderDeps");
    adonis || sails || micro || meteor || tanstack
}

/// `get` / `getAll` accessors on cookies, headers, query maps, and `URLSearchParams`.
fn is_get_accessor_call(c: &Callee, m: &str) -> bool {
    if !matches!(m, "get" | "getAll") {
        return false;
    }
    let (root, recv) = (c.root(), c.recv());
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
