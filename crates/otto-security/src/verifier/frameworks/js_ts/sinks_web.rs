//! Web, DOM, XSS, open-redirect, SSRF, assignment, and template-attribute sinks for JS/TS/Angular.
//!
//! Soundness rules:
//! - Auto-escaping / JSON responders (`res.json`, `NextResponse.json`, `c.json`, `c.text`,
//!   Fastify `reply.send` without `text/html`, Koa plain-text `ctx.body`) are never XSS sinks.
//! - Angular `[innerHTML]` template binding is auto-sanitized by Angular and never flagged.
//! - Angular browser `this.http.get` is client-side and not server-side SSRF.
//! - Fixed-origin URLs (`"https://api.x/users/" + id`) are not flagged as SSRF; dynamic hosts
//!   (`"https://" + host + "/a"`) remain SSRF (CWE-918, mask 0).

use super::super::super::eval::{AbstractValue, CWE_MASK_REDIRECT, CWE_MASK_XSS};
use super::super::{contains_any, FrameworkSinkHit, SinkArgScope};
use super::callee::{
    arg_text, const_str, hit, is_object_or_array_literal, is_tagged_template, squash_ws, Callee,
    MASK_NONE, RES_ROOTS,
};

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
    "httpClient",
    "ofetch",
    "phin",
    // Meteor `HTTP.get(url)` / `HTTP.call(method, url)`.
    "HTTP",
    "wretch",
];

const HTTP_METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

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

fn is_browser_page_receiver(recv_l: &str) -> bool {
    recv_l == "page" || recv_l == "frame" || recv_l.ends_with("page") || recv_l.ends_with("frame")
}

/// CWE-79: Express/Node/Restify/Polka/Micro responses, Fastify (HTML only), Hono `c.html`,
/// Elysia `html()`, Hapi `h.response`, Qwik `requestEvent.html`, Angular `bypassSecurityTrust*` /
/// `Renderer2` / `@angular/ssr` `CommonEngine.render`, React/Vue `createElement`, DOM HTML APIs,
/// jQuery/Cheerio DOM insertion, Playwright/Puppeteer `page.setContent`, Handlebars `SafeString`,
/// Mustache template source, `serialize-javascript` unsafe mode.
pub(super) fn xss_sink(
    c: &Callee,
    m: &str,
    args: &[AbstractValue],
    raw: &str,
) -> Option<FrameworkSinkHit> {
    const RULE: &str = "otto.verifier.js.xss";
    let xss = |msg: &'static str, scope| hit("CWE-79", CWE_MASK_XSS, RULE, msg, scope);
    if m.starts_with("bypassSecurityTrust") {
        return xss(
            "Tainted value marked trusted via Angular DomSanitizer.bypassSecurityTrust*.",
            SinkArgScope::Index(0),
        );
    }
    let recv_l = c.recv_lower();
    let html_typed = || {
        c.lower.contains("text/html") || squash_ws(raw).to_ascii_lowercase().contains("text/html")
    };
    match m {
        // Express / Node http / Next.js Pages API / Restify `sendRaw` / Fastify `reply.raw`.
        "send" | "sendRaw" | "write" | "end"
            if c.root_in(RES_ROOTS) || (c.root() == "reply" && c.recv() == "raw") =>
        {
            if has_non_html_type(&c.lower)
                || is_object_or_array_literal(&arg_text(raw, 0).unwrap_or_default())
            {
                return None;
            }
            xss(
                "Tainted data written unescaped to the HTTP response.",
                SinkArgScope::Index(0),
            )
        }
        // Fastify serializes objects to JSON and strings as text/plain unless typed as HTML.
        "send" if c.root() == "reply" && html_typed() => xss(
            "Tainted data sent as text/html via Fastify reply.send.",
            SinkArgScope::Index(0),
        ),
        // Micro `micro.send(res, 200, html)` when typed as HTML.
        "send" if c.root() == "micro" && html_typed() => xss(
            "Tainted data sent as text/html via micro.send.",
            SinkArgScope::Index(2),
        ),
        // h3 `send(event, html, 'text/html')` and Polka `@polka/send-type` `send(res, 200, html)`.
        "send" if c.bare() && html_typed() => {
            let body_idx = if matches!(args.get(1), Some(AbstractValue::ConstInt(_))) {
                2
            } else {
                1
            };
            xss(
                "Tainted data sent as text/html via framework send helper.",
                SinkArgScope::Index(body_idx),
            )
        }
        // Hono `c.html`, Elysia bare `html(body)`, jQuery / Cheerio `$(...).html`.
        "html" if c.bare() || c.root_in(&["c", "ctx", "context", "$", "jQuery", "cheerio"]) => {
            let first = arg_text(raw, 0).unwrap_or_default();
            if is_tagged_template(&first) || first.starts_with('<') {
                return None;
            }
            xss("Tainted HTML rendered unescaped.", SinkArgScope::Index(0))
        }
        // jQuery / Cheerio DOM HTML insertion helpers (`$(...).append/prepend/after/before/replaceWith`).
        "append" | "prepend" | "after" | "before" | "replaceWith"
            if c.root_in(&["$", "jQuery", "cheerio"]) =>
        {
            xss(
                "Tainted HTML inserted into DOM via jQuery/Cheerio.",
                SinkArgScope::Index(0),
            )
        }
        "parseHTML" if c.root_in(&["$", "jQuery"]) => xss(
            "Tainted HTML parsed via jQuery.parseHTML.",
            SinkArgScope::Index(0),
        ),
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
            let first = arg_text(raw, 0).unwrap_or_default();
            if is_object_or_array_literal(&first) {
                return None;
            }
            xss(
                "Tainted string payload returned via Hapi h.response.",
                SinkArgScope::Index(0),
            )
        }
        "Response" | "NextResponse" if c.n() <= 2 && html_typed() => xss(
            "Tainted body returned as text/html Response.",
            SinkArgScope::Index(0),
        ),
        // Playwright / Puppeteer `page.setContent(html)` / `frame.setContent(html)`.
        "setContent" if c.n() >= 2 && is_browser_page_receiver(recv_l) => xss(
            "Tainted HTML loaded into Playwright/Puppeteer page.setContent.",
            SinkArgScope::Index(0),
        ),
        // `@angular/ssr` `commonEngine.render({ document: html })`.
        "render"
            if recv_l.contains("commonengine")
                && squash_ws(raw).to_ascii_lowercase().contains("document:") =>
        {
            xss(
                "Tainted HTML document passed to Angular SSR CommonEngine.render.",
                SinkArgScope::Index(0),
            )
        }
        // `serialize-javascript` explicitly disables XSS escaping when `{ unsafe: true }`.
        "serialize" if squash_ws(raw).to_ascii_lowercase().contains("unsafe:true") => xss(
            "Tainted value serialized with serialize-javascript unsafe: true.",
            SinkArgScope::Index(0),
        ),
        _ => dom_and_template_xss(c, m, args, raw, xss),
    }
}

fn dom_and_template_xss(
    c: &Callee,
    m: &str,
    args: &[AbstractValue],
    raw: &str,
    xss: impl Fn(&'static str, SinkArgScope) -> Option<FrameworkSinkHit>,
) -> Option<FrameworkSinkHit> {
    match m {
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

/// `{ to: '/$owner', params }`, without an `href` for other sites.
fn names_route(arg: &str) -> bool {
    arg.starts_with('{') && arg.contains("to:") && !arg.contains("href")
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

/// CWE-601: Express `res.redirect`/`location`/`Location` header, Next.js / SvelteKit / Remix /
/// SolidStart / TanStack Router / Elysia `redirect`, `NextResponse.redirect`, Fastify, Koa, Hono,
/// Hapi, Restify, Sails, Astro, Qwik, h3 `sendRedirect`, Nuxt `navigateTo(..., { external: true })`,
/// Angular `navigateByUrl`, AdonisJS `redirect().toPath`, DOM `location.assign`.
pub(super) fn redirect_sink(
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
        // `redirect({ to: '/x', params })` of a router names one of its own routes.
        "redirect" if arg_text(raw, 0).is_some_and(|to| names_route(&to)) => None,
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

/// Returns true when the URL argument begins with a hardcoded `http(s)://host/` or `ws(s)://host/`
/// origin literal (e.g. `"https://api.x/users/" + id`), so path-only suffix interpolation does not
/// cause false-positive SSRF augmentations. Dynamic hosts (`"https://" + host`, `` `https://${host}/a` ``,
/// `` `https://api.x${s}` ``) return false.
pub(crate) fn is_fixed_host_url_expr(arg: &str) -> bool {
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
    // Same-origin relative paths (`/api/...`, `./...`, `../...`, NEVER protocol-relative `//host`)
    // cannot hijack the destination host.
    if (lower.starts_with('/') && !lower.starts_with("//"))
        || lower.starts_with("./")
        || lower.starts_with("../")
    {
        return true;
    }
    let after_scheme = ["https://", "http://", "wss://", "ws://"]
        .iter()
        .find_map(|prefix| lower.strip_prefix(prefix));
    let Some(after_scheme) = after_scheme else {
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

/// CWE-918: server-side HTTP clients, `ws` (`new WebSocket(url)`), Playwright/Puppeteer
/// (`page.goto(url)`), `@angular/common/http` SSR `httpClient.*`.
/// Angular browser `this.http.get` is explicitly exempted (not server-side SSRF).
pub(super) fn ssrf_sink(c: &Callee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    let recv_l = c.recv_lower();
    let bare_client = c.bare()
        && matches!(
            m,
            "fetch"
                | "nodeFetch"
                | "crossFetch"
                | "axios"
                | "got"
                | "request"
                | "ky"
                | "ofetch"
                | "$fetch"
                | "needle"
                | "phin"
                | "wretch"
                | "bent"
        );
    let bent_method_first = c.bare()
        && m == "bent"
        && arg_text(raw, 0).is_some_and(|a| {
            HTTP_METHODS.contains(&a.trim_matches(['\'', '"']).to_ascii_uppercase().as_str())
        });
    let method_first =
        (c.bare() && m == "needle") || (c.root() == "HTTP" && m == "call") || bent_method_first;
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
                | "del"
                | "head"
                | "options"
                | "request"
                | "stream"
                | "fetch"
                | "call"
                | "raw"
        );
    let headless_goto = m == "goto" && c.n() >= 2 && is_browser_page_receiver(recv_l);
    let ws_client = m == "WebSocket" && c.n() <= 2;
    if !(bare_client || member_client || headless_goto || ws_client) {
        return None;
    }
    let url_idx = usize::from(method_first);
    if arg_text(raw, url_idx)
        .is_some_and(|a| is_object_or_array_literal(&a) || is_fixed_host_url_expr(&a))
    {
        return None;
    }
    hit(
        "CWE-918",
        MASK_NONE,
        "otto.verifier.js.ssrf",
        "Tainted URL reaches a server-side HTTP/WebSocket/browser request.",
        SinkArgScope::Index(url_idx),
    )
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

/// `row.__proto__ = model` gives one object another prototype. `row.__proto__.x = 1` changes the
/// prototype that other objects share.
pub(crate) fn sets_one_prototype(lhs_txt: &str) -> bool {
    let lhs = squash_ws(lhs_txt);
    [
        "__proto__",
        "constructor.prototype",
        "['__proto__']",
        "[\"__proto__\"]",
        "['prototype']",
        "[\"prototype\"]",
    ]
    .iter()
    .any(|end| lhs.ends_with(end))
}

/// Assignment sinks (`target = rhs`): DOM / Angular `nativeElement.innerHTML`, `outerHTML`,
/// iframe `srcdoc`, Koa `ctx.body` HTML bodies (plain strings are served as `text/plain`),
/// Elysia `set.redirect`, and `window.location[.href]` navigation. Scope `Index(0)` denotes the
/// assigned right-hand value.
pub(crate) fn match_jsts_assignment_sink(lhs_txt: &str, rhs_txt: &str) -> Option<FrameworkSinkHit> {
    let lhs_compact = squash_ws(lhs_txt);
    if lhs_compact.contains("__proto__")
        || lhs_compact.contains("constructor.prototype")
        || lhs_compact.contains("['prototype']")
        || lhs_compact.contains("[\"prototype\"]")
    {
        return hit(
            "CWE-1321",
            MASK_NONE,
            "otto.verifier.js.prototype-pollution",
            "Assignment modifies Object prototype via __proto__ or constructor.prototype.",
            SinkArgScope::Index(0),
        );
    }
    let c = Callee::parse(lhs_txt);
    // A custom element sets `this.innerHTML`.
    let own_html = c.had_this && matches!(c.method(), "innerHTML" | "outerHTML");
    if c.n() < 2 && !own_html {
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
        "set.redirect"
            | "ctx.set.redirect"
            | "window.location"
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
            "Tainted URL assigned to redirect/location target.",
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
