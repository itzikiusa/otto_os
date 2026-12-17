//! Svelte & SvelteKit untrusted input sources (load/action/handler events, stores,
//! routers, form libraries, auth/session providers, and RPC endpoints).
//!
//! Soundness guardrails:
//! - Never taint unannotated `event`/`req`/`ctx` params (DOM UI handlers like `onClick(event)`).
//! - Never taint Svelte 5 `$props()` (internal component props without external provenance stay
//!   `Unknown`, never `Tainted`).
//! - Never taint server-verified session objects (`lucia.validateSession`), static route IDs
//!   (`$page.route`), or server bindings (`locals`, `platform`).
//! - Destructured parameter tainting requires at least one unambiguous SvelteKit handler key
//!   (`request`, `url`, `params`, `cookies`, `searchParams`).

use super::{split_top_level, SvelteCallee};

/// Parameter types whose values represent untrusted SvelteKit / adapter / RPC request inputs.
const SVELTE_EVENT_TYPES: &[&str] = &[
    "LoadEvent",
    "ServerLoadEvent",
    "PageLoadEvent",
    "PageServerLoadEvent",
    "LayoutLoadEvent",
    "LayoutServerLoadEvent",
    "RequestEvent",
    "ActionEvent",
    "RequestHandler",
    "Actions",
    "Handle",
    "HandleFetch",
    "HandleServerError",
    "Reroute",
    "ServerInit",
    "Request",
    // Adapter / platform request wrappers
    "IncomingMessage",
    "NetlifyContext",
    "CloudflarePlatform",
    "VercelRequest",
    "APIGatewayProxyEventV2",
    "APIGatewayProxyEvent",
    // tRPC / Auth contexts
    "TRPCContext",
    "AuthRequest",
];

/// Unambiguous SvelteKit handler keys: at least one must appear in a destructured parameter
/// before any sibling keys are treated as request sources.
const SVELTE_ANCHOR_EVENT_KEYS: &[&str] = &["request", "url", "params", "cookies", "searchParams"];

/// Destructured properties from SvelteKit `LoadEvent`/`RequestEvent`/actions/hooks that carry
/// attacker-controlled HTTP input (explicitly excludes `locals`, `route`, `platform`, `event`,
/// `data`).
const SVELTE_TAINTED_EVENT_KEYS: &[&str] = &[
    "request",
    "url",
    "params",
    "cookies",
    "searchParams",
    "formData",
    "query",
    "headers",
    "body",
    "input",
];

/// Returns true ONLY when a Svelte/SvelteKit function parameter carries an explicit request or
/// SvelteKit event type annotation (`event: RequestEvent`, `req: Request`, etc.).
/// Unannotated `event`/`request`/`req`/`ctx` parameters are NOT tainted so DOM event handlers
/// like `function onClick(event)` stay clean.
pub(crate) fn is_svelte_source_param(param_txt: &str) -> bool {
    let t = param_txt.trim();
    if t.is_empty() || t.starts_with('{') {
        return false;
    }
    let Some((_, ty)) = t.split_once(':') else {
        return false;
    };
    let clean_ty = ty
        .split('=')
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches('?')
        .trim();
    let base_ty = clean_ty.split('<').next().unwrap_or("").trim();
    let short_ty = base_ty.rsplit('.').next().unwrap_or(base_ty);
    SVELTE_EVENT_TYPES.contains(&short_ty)
}

/// Extracts tainted local variable names bound via destructuring from SvelteKit `LoadEvent` /
/// `RequestEvent` / action handlers (e.g. `({ request, url, params, cookies })`).
/// Requires at least one unambiguous SvelteKit anchor key (`request`/`url`/`params`/`cookies`/
/// `searchParams`) so ordinary helpers like `function fmt({ query })` are never tainted.
pub(crate) fn svelte_source_destructured_bindings(param_txt: &str) -> Vec<String> {
    let trimmed = param_txt.trim();
    let Some(start) = trimmed.find('{') else {
        return Vec::new();
    };
    let Some(end) = trimmed.rfind('}') else {
        return Vec::new();
    };
    if end <= start {
        return Vec::new();
    }
    let inner = &trimmed[start + 1..end];
    let parts = split_top_level(inner, ',');
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    for part in &parts {
        let p = part.trim();
        if p.is_empty() || p.starts_with("...") {
            continue;
        }
        let no_default = p.split('=').next().unwrap_or("").trim();
        let (key, local) = if let Some((k, v)) = no_default.split_once(':') {
            (k.trim(), v.trim())
        } else {
            (no_default, no_default)
        };
        if !key.is_empty() && !local.is_empty() && !local.contains('{') {
            pairs.push((key, local));
        }
    }
    // Require an unambiguous SvelteKit handler anchor key.
    if !pairs
        .iter()
        .any(|(k, _)| SVELTE_ANCHOR_EVENT_KEYS.contains(k))
    {
        return Vec::new();
    }
    pairs
        .into_iter()
        .filter(|(k, _)| SVELTE_TAINTED_EVENT_KEYS.contains(k))
        .map(|(_, local)| local.to_owned())
        .collect()
}

/// Returns true when a member access reads untrusted user input in Svelte / SvelteKit
/// (`$page.url`, `$page.params`, `$page.form`, `$page.data`, Svelte 5 `page.url.searchParams`,
/// `$navigating.to`, router stores `$location`/`$querystring`/`$params`, form stores `$form`,
/// `event.url`, `event.params`, `event.cookies`, `event.request`, `platform.req`, etc.).
pub(crate) fn is_svelte_source_member(txt: &str) -> bool {
    let c = SvelteCallee::parse(txt);
    let root = c.root();
    let path = c.path();

    // SvelteKit `$app/stores` (`$page`, `$navigating`) and Svelte 5 `$app/state` (`page`, `navigating`)
    // Note: `$page.route` is a static route pattern (`"/users/[id]"`) and is NOT tainted.
    if matches!(root, "$page" | "page") {
        return matches!(
            c.bases.get(1).map(String::as_str),
            Some("url" | "params" | "form" | "data")
        );
    }
    if matches!(root, "$navigating" | "navigating") {
        return matches!(c.bases.get(1).map(String::as_str), Some("to" | "from"));
    }

    // SvelteKit `event.*` (excludes `locals` and `platform`, which hold server state/bindings)
    if matches!(root, "event" | "e") {
        return matches!(
            c.bases.get(1).map(String::as_str),
            Some("url" | "params" | "cookies" | "request")
        );
    }
    if matches!(root, "url" | "location" | "$location" | "window") {
        return matches!(
            c.method(),
            "searchParams" | "search" | "hash" | "pathname" | "href" | "origin" | "querystring"
        ) || path.contains(".url.searchParams")
            || path.contains(".url.search")
            || path.contains(".url.hash");
    }

    // Adapter-specific inbound request inputs (Node, Cloudflare, Vercel, Netlify, AWS Lambda)
    if path.starts_with("platform.req")
        || path.starts_with("platform.request")
        || path.starts_with("event.platform.req")
        || path.starts_with("event.platform.request")
        || path.starts_with("platform.context.params")
        || path.starts_with("platform.cf")
        || path.starts_with("platform.lambdaEvent")
        || path.starts_with("event.platform.lambdaEvent")
    {
        return true;
    }

    // Routers: svelte-spa-router (`$querystring`, `$location`), @roxi/routify (`$params`, `$url`),
    // tinro (`meta.query`, `meta.params`), svelte5-router (`route.result.querystring`),
    // sv-router (`route.search`, `route.params`), svelte-forms-lib (`$form`)
    if matches!(root, "$querystring" | "$params" | "$url" | "$form") {
        return true;
    }
    if matches!(root, "meta" | "route")
        && matches!(
            c.method(),
            "query" | "params" | "querystring" | "search" | "path" | "url"
        )
    {
        return true;
    }

    // Session/cookie-backed stores (`svelte-kit-sessions`, `pocketbase`)
    if path.contains("locals.session.data")
        || path.contains("session.data")
        || path.contains("pb.authStore.model")
    {
        return true;
    }

    // Browser DOM / cookie / storage sources
    if path == "document.cookie"
        || path == "document.URL"
        || path == "document.referrer"
        || path == "window.name"
    {
        return true;
    }

    false
}

/// Returns true when a call expression returns untrusted user input in Svelte / SvelteKit
/// and its ecosystem (cookies, searchParams, formData, superValidate, queryParam, routers,
/// form libraries, flash messages, persisted browser storage, etc.).
pub(crate) fn is_svelte_source_call(func_txt: &str, mname: &str) -> bool {
    let c = SvelteCallee::parse(func_txt);
    let m = if mname.is_empty() { c.method() } else { mname };
    let root = c.root();
    let recv = c.recv();
    let recv_lower = recv.to_ascii_lowercase();
    let path = c.path();

    // SvelteKit Request / URLSearchParams / Cookies / Headers / ClientAddress
    if matches!(
        m,
        "formData" | "json" | "text" | "arrayBuffer" | "blob" | "getClientAddress"
    ) && matches!(root, "request" | "event" | "req" | "platform")
    {
        return true;
    }
    if matches!(m, "get" | "getAll" | "entries" | "values")
        && (matches!(
            recv,
            "searchParams" | "cookies" | "headers" | "formData" | "params"
        ) || path.contains("url.searchParams")
            || path.contains("event.cookies")
            || path.contains("request.headers"))
    {
        return true;
    }

    // sveltekit-search-params (`queryParam`, `queryParameters`)
    if c.bare() && matches!(m, "queryParam" | "queryParameters") {
        return true;
    }

    // sveltekit-superforms / formsnap / felte / svelte-forms-lib / svelte-use-form
    if c.bare()
        && matches!(
            m,
            "superValidate" | "superForm" | "fieldProxy" | "createForm" | "useForm"
        )
    {
        return true;
    }
    // svelte-forms (require qualified receiver, never bare `form`/`field`)
    if matches!(recv_lower.as_str(), "svelteforms" | "forms") && matches!(m, "form" | "field") {
        return true;
    }

    // svelte-routing / svelte-navigator hooks (`useLocation`, `useParams`)
    if c.bare() && matches!(m, "useLocation" | "useParams") {
        return true;
    }

    // Cookie/flash/session extractors (never `lucia.validateSession`, which is server DB state)
    if (m == "auth" || m == "getSession") && matches!(root, "locals" | "kindeAuth") {
        return true;
    }
    if c.bare() && matches!(m, "loadFlash" | "getFlash" | "getIronSession") {
        return true;
    }
    if m == "loadFromCookie" && path.contains("authStore") {
        return true;
    }
    // Realtime message/upload sources (`partysocket`, `@uploadthing/svelte`)
    // Note: `socket.on(...)` returns the `Socket` instance (not the payload), so it is never a source.
    if (matches!(recv, "party" | "partySocket") && m == "onMessage")
        || (c.bare() && m == "createUploadThing")
    {
        return true;
    }

    // Yup schema validation of untrusted payload
    if m == "validate" && matches!(root, "yup") {
        return true;
    }

    // Browser storage & svelte-persisted-store (`persisted(key, init)` reads localStorage)
    if (matches!(recv, "localStorage" | "sessionStorage") && m == "getItem")
        || (c.bare() && m == "persisted")
    {
        return true;
    }

    // Remult `@BackendMethod` request context
    if recv == "remult" && matches!(m, "context" | "user") {
        return true;
    }

    false
}
