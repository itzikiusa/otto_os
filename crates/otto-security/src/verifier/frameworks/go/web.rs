//! Go web framework, HTTP response, template engine, and outbound HTTP/RPC/browser sinks.
//!
//! Safe exemptions:
//! - `c.JSON`, `c.XML`, `c.YAML`, `c.JSONBlob`, `render.JSON`, `json.NewEncoder(w).Encode`
//! - `c.String` / `c.SendString` / `c.Send` / `ctx.SetBodyString` without HTML content type
//! - Gin `c.HTML(code, name, data)` checks only arg 1 (template name), never auto-escaped `data`
//! - `html/template` `Execute` is auto-escaped (only `text/template` is flagged)
//! - `go-redis` `client.Get(ctx, key)` (context first) and `sqlx` `db.Get(&u, q)` (`&` first)

use crate::verifier::frameworks::{contains_any, FrameworkSinkHit, SinkArgScope};

use super::{
    code, is_int_literal, is_literal_arg, is_response_writer, is_status_const, looks_like_context,
    path, redirect, root_ident, segments, split_callee, ssrf, xss, CTX_ROOTS,
};

const HTTP_VERBS: &[&str] = &["Get", "Head", "Post", "PostForm", "Put", "Patch", "Delete"];

/// `text/template` performs NO HTML escaping: `tmpl.Execute(w, data)` to an HTTP writer is XSS
/// when the file imports `text/template` (and not `html/template` under the same name).
pub(crate) fn go_imports_text_template(src: &str) -> bool {
    src.contains("\"text/template\"") && !src.contains("\"html/template\"")
}

/// Text-template execution sink; callers pass `imports_text_template` from
/// [`go_imports_text_template`] (a `html/template` file is auto-escaped and never matches).
pub(crate) fn match_go_text_template_exec(
    mname: &str,
    args_txt: &[&str],
    imports_text_template: bool,
) -> Option<FrameworkSinkHit> {
    if !imports_text_template {
        return None;
    }
    let scope = match mname {
        "Execute" => SinkArgScope::Index(1),
        "ExecuteTemplate" => SinkArgScope::All,
        _ => return None,
    };
    if !args_txt.first().is_some_and(|w| is_response_writer(w)) {
        return None;
    }
    Some(xss(
        scope,
        "Tainted data rendered by text/template (no HTML auto-escaping) to HTTP output.",
    ))
}

/// Dispatches Go web, template, output-writer, context-response, and outbound-client sinks.
pub(super) fn match_go_web_sink(
    f: &str,
    mname: &str,
    args_txt: &[&str],
) -> Option<FrameworkSinkHit> {
    match_go_template_sink(f, mname, args_txt)
        .or_else(|| match_go_client_sink(f, mname, args_txt))
        .or_else(|| match_go_output_sink(f, mname, args_txt))
        .or_else(|| match_go_ctx_sink(f, mname, args_txt))
}

/// Template & HTML rendering engines: `html/template`, `text/template`, `a-h/templ`,
/// `flosch/pongo2`, `CloudyKit/jet`, `aymerick/raymond`, `valyala/quicktemplate`,
/// `cbroglie/mustache`, `yuin/goldmark`, `golang.org/x/net/html`, `go-chi/render`.
fn match_go_template_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{Index, Unconditional};
    let ssti = "Tainted template source parsed by Go template engine.";
    let h = match f {
        "template.HTML" | "template.JS" | "template.HTMLAttr" | "template.CSS"
        | "template.JSStr" | "template.Srcset" | "template.URL" => xss(
            Index(0),
            "Tainted data marked trusted via html/template type conversion.",
        ),
        "templ.Raw" | "templ.URL" | "templ.UnsafeScript" => xss(
            Index(0),
            "Tainted data marked raw/unsafe via a-h/templ helper.",
        ),
        "pongo2.FromString" | "pongo2.FromBytes" => code(Index(0), ssti),
        "pongo2.FromFile" => path(Index(0), "Tainted path reaches pongo2.FromFile."),
        "raymond.Render" | "raymond.Parse" | "raymond.MustParse" => code(Index(0), ssti),
        "raymond.SafeString" => xss(
            Index(0),
            "Tainted HTML wrapped in raymond.SafeString (unescaped).",
        ),
        "mustache.Render" | "mustache.ParseString" | "mustache.RenderInLayout" => {
            code(Index(0), ssti)
        }
        "mustache.RenderFile" | "mustache.ParseFile" => {
            path(Index(0), "Tainted path reaches mustache file loader.")
        }
        "html.WithUnsafe" => xss(
            Unconditional,
            "goldmark html.WithUnsafe enables raw HTML passthrough.",
        ),
        "html.Render" if args_txt.first().is_some_and(|w| is_response_writer(w)) => xss(
            Index(1),
            "Tainted HTML node tree rendered via x/net/html.Render.",
        ),
        "render.HTML" => xss(Index(2), "Tainted HTML written via go-chi/render.HTML."),
        // Explicit safe exemptions for go-chi/render structured responders.
        "render.JSON" | "render.PlainText" | "render.XML" => return None,
        _ => {
            let (recv, _) = split_callee(f);
            // `template.New("x").Parse(src)` / `template.Must(...Parse(src))`
            if mname == "Parse" && (f.contains("template.New(") || f.contains("template.Must(")) {
                return Some(code(Index(0), ssti));
            }
            // CloudyKit/jet `views.Parse(name, text)` / `views.GetTemplate(path)`
            let lower_recv = recv.to_ascii_lowercase();
            let is_jet_recv = lower_recv == "jet"
                || lower_recv.starts_with("jet")
                || lower_recv == "views"
                || lower_recv.ends_with("views");
            if mname == "Parse" && is_jet_recv {
                return Some(code(Index(1), ssti));
            }
            if mname == "GetTemplate" && is_jet_recv {
                return Some(path(
                    Index(0),
                    "Tainted path reaches CloudyKit/jet GetTemplate.",
                ));
            }
            // valyala/quicktemplate unescaped output `qw.N().S(x)` / `qw.N().Z(x)`.
            if recv.ends_with(".N()") && matches!(mname, "S" | "Z" | "B" | "Q") {
                return Some(xss(
                    Index(0),
                    "Tainted data written unescaped via quicktemplate qw.N().",
                ));
            }
            return None;
        }
    };
    Some(h)
}

/// True when the raw Go URL expression starts with a fixed `http://host/` or `https://host/`
/// prefix (or `fmt.Sprintf("https://host/...", ...)`), so dynamic path/query segments on a
/// compile-time-constant host cannot redirect the target host (not SSRF).
fn is_fixed_host_go_url(raw: Option<&&str>) -> bool {
    let Some(r) = raw else {
        return false;
    };
    let mut t = r.trim();
    if let Some(inner) = t.strip_prefix("fmt.Sprintf(") {
        t = inner.trim_start();
    }
    let Some(after_quote) = t.strip_prefix('"').or_else(|| t.strip_prefix('`')) else {
        return false;
    };
    let rest = after_quote
        .strip_prefix("https://")
        .or_else(|| after_quote.strip_prefix("http://"));
    let Some(rest) = rest else {
        return false;
    };
    let Some(slash) = rest.find('/') else {
        return false;
    };
    let host = &rest[..slash];
    !host.is_empty() && !host.contains(['%', '"', '`', '+', '@', ' ', '\t', '{', '}'])
}

/// Outbound HTTP clients, crawlers, WebSockets & RPC dials (CWE-918), plus `http.Redirect` /
/// `http.ServeFile` / `fasthttp.ServeFile`.
fn match_go_client_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    let hit = match_go_client_sink_raw(f, mname, args_txt)?;
    if hit.cwe == "CWE-918" {
        if let SinkArgScope::Index(i) = hit.scope {
            if is_fixed_host_go_url(args_txt.get(i)) {
                return None;
            }
        }
    }
    Some(hit)
}

fn match_go_client_sink_raw(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    match f {
        "http.Get" | "http.Head" | "http.Post" | "http.PostForm" => return Some(ssrf(Index(0))),
        "http.NewRequest" => return Some(ssrf(Index(1))),
        "http.NewRequestWithContext" => return Some(ssrf(Index(2))),
        "http.Redirect" => return Some(redirect(Index(2), "Tainted URL reaches http.Redirect.")),
        "http.ServeFile" => return Some(path(Index(2), "Tainted path reaches http.ServeFile.")),
        "fasthttp.Get" | "fasthttp.GetTimeout" | "fasthttp.Post" => return Some(ssrf(Index(1))),
        "fasthttp.ServeFile" => {
            return Some(path(Index(1), "Tainted path reaches fasthttp.ServeFile."))
        }
        "retryablehttp.Get"
        | "retryablehttp.Head"
        | "retryablehttp.Post"
        | "retryablehttp.PostForm" => return Some(ssrf(Index(0))),
        "retryablehttp.NewRequest" => return Some(ssrf(Index(1))),
        "retryablehttp.NewRequestWithContext" => return Some(ssrf(Index(2))),
        "requests.URL" | "chromedp.Navigate" | "grpc.Dial" | "grpc.NewClient" => {
            return Some(ssrf(Index(0)))
        }
        // golang.org/x/net takes the URL first, nhooyr.io a context.
        "websocket.Dial" | "ws.Dial" => {
            let first = args_txt.first().copied().unwrap_or("");
            return Some(ssrf(Index(usize::from(looks_like_context(first)))));
        }
        "websocket.NewConfig" | "gowebsocket.New" | "gowebsocket.BuildProxy" => {
            return Some(ssrf(Index(0)))
        }
        "grpc.DialContext" | "httptransport.NewClient" => return Some(ssrf(Index(1))),
        "websocket.DefaultDialer.Dial" => return Some(ssrf(Index(0))),
        "websocket.DefaultDialer.DialContext" => return Some(ssrf(Index(1))),
        _ => {}
    }
    let (recv, _) = split_callee(f);
    let first = args_txt.first().copied().unwrap_or("");
    // Explicit safe exemption: tidwall/gjson & tidwall/sjson are read/write JSON path libs.
    if matches!(recv, "gjson" | "sjson") {
        return None;
    }
    // Resty & imroc/req fluent request builders (`client.R().Get(url)`, `req.R().Get(url)`).
    if recv.ends_with(".R()") || recv.contains(".R().") {
        if HTTP_VERBS.contains(&mname) || mname == "Options" {
            return Some(ssrf(Index(0)));
        }
        if mname == "Execute" {
            return Some(ssrf(Index(1)));
        }
        return None;
    }
    // imroc/req package-level calls (`req.Get(url)`, `req.MustGet(url)`).
    if recv == "req"
        && (HTTP_VERBS.contains(&mname)
            || matches!(mname, "MustGet" | "MustPost" | "MustPut" | "MustDelete"))
        && !first.starts_with('&')
        && !looks_like_context(first)
    {
        return Some(ssrf(Index(0)));
    }
    // cleanhttp, sling, gorequest, gentleman fluent HTTP builders.
    if (f.contains("cleanhttp.")
        || f.contains("sling.New(")
        || f.contains("gorequest.New(")
        || f.contains("gentleman.New("))
        && (HTTP_VERBS.contains(&mname) || matches!(mname, "URL" | "Base" | "Path"))
    {
        return Some(ssrf(Index(0)));
    }
    // gocolly/colly crawler (`collector.Visit(url)`).
    let lower_recv = recv.to_ascii_lowercase();
    if (f.contains("colly.")
        || contains_any(&lower_recv, &["colly", "collector", "crawler", "scraper"]))
        && matches!(mname, "Visit" | "Post" | "PostRaw" | "Request")
    {
        return Some(ssrf(Index(usize::from(mname == "Request"))));
    }
    // go-rod/rod headless browser (`page.Navigate(url)`, `browser.MustPage(url)`).
    let is_rod_recv = lower_recv == "rod"
        || lower_recv.starts_with("rod.")
        || lower_recv.contains("rod_")
        || lower_recv.contains("page")
        || lower_recv.contains("browser");
    if matches!(mname, "Navigate" | "MustPage") && is_rod_recv {
        return Some(ssrf(Index(0)));
    }
    // gorilla/websocket custom dialer (`wsDialer.Dial(url, hdr)`).
    if contains_any(&lower_recv, &["dialer", "wsdialer"]) && matches!(mname, "Dial" | "DialContext")
    {
        let context_first = mname == "DialContext" || looks_like_context(first);
        return Some(ssrf(Index(usize::from(context_first))));
    }
    // `w.Header().Set("Location", url)` with a 3xx status.
    if matches!(mname, "Set" | "Add")
        && recv.ends_with(".Header()")
        && first.trim_matches('"').eq_ignore_ascii_case("location")
    {
        return Some(redirect(Index(1), "Tainted URL set as Location header."));
    }
    // gojek/heimdall HTTP client.
    if lower_recv.contains("heimdall") && HTTP_VERBS.contains(&mname) {
        return Some(ssrf(Index(0)));
    }
    // net/http `*http.Client` & `http.DefaultClient`.
    let http_client = recv == "http.DefaultClient"
        || matches!(
            recv,
            "client" | "httpClient" | "hc" | "cli" | "c.client" | "s.client"
        );
    // Other clients with these names take other arguments: `client.Get(env, body, length)`.
    let arity = match mname {
        "Get" | "Head" => 1,
        "PostForm" => 2,
        _ => 3,
    };
    if http_client
        && args_txt.len() == arity
        && matches!(mname, "Get" | "Head" | "Post" | "PostForm")
        && !first.starts_with('&')
        && !looks_like_context(first)
    {
        return Some(ssrf(Index(0)));
    }
    None
}

/// `fmt.Fprint*` / `io.WriteString` / `w.Write` / `resp.WriteErrorString` ONLY on HTTP writers.
fn match_go_output_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{From, Index};
    let to_http = args_txt.first().is_some_and(|w| is_response_writer(w));
    if to_http && matches!(f, "fmt.Fprintf" | "fmt.Fprint" | "fmt.Fprintln") {
        return Some(xss(
            From(1),
            "Tainted data written unescaped to the HTTP response writer.",
        ));
    }
    if to_http && f == "io.WriteString" {
        return Some(xss(
            Index(1),
            "Tainted data written unescaped to the HTTP response writer.",
        ));
    }
    let (recv, _) = split_callee(f);
    if mname == "Write" && !writes_bytes(args_txt) {
        return None;
    }
    if matches!(mname, "Write" | "WriteString") && is_response_writer(recv) {
        return Some(xss(
            Index(0),
            "Tainted data written unescaped to the HTTP response writer.",
        ));
    }
    // go-restful `resp.WriteErrorString(status, msg)`.
    if mname == "WriteErrorString" && is_response_writer(recv) {
        return Some(xss(
            Index(1),
            "Tainted error text written unescaped to go-restful response.",
        ));
    }
    None
}

/// `Write(b)` of a response takes one byte slice. `csv.Writer` takes `[]string` and a zap log
/// entry takes `zap.String(…)` fields.
fn writes_bytes(args_txt: &[&str]) -> bool {
    matches!(args_txt, [only] if !only.starts_with("[]string") && !only.starts_with("zap."))
}

/// True ONLY when `arg` is a pure HTTP status literal or status constant (`200`, `http.StatusOK`),
/// never a concatenated or arithmetic expression.
fn looks_like_status(arg: &str) -> bool {
    let a = arg.trim();
    is_int_literal(a) || is_status_const(a)
}

/// Context-bound response sinks for Gin, Echo, Fiber, Beego, Iris, Revel, Buffalo, Hertz,
/// Kratos, Fuego, and fasthttp.
fn match_go_ctx_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    let (recv, _) = split_callee(f);
    let root = root_ident(recv);
    if !CTX_ROOTS.contains(&root) {
        return None;
    }
    let last = segments(recv).last().unwrap_or("");
    let bare = recv == root;
    // Beego `c.Ctx.WriteString`, `c.Ctx.Output.Body`, `c.Ctx.Output.Download`.
    if last == "Ctx" && mname == "WriteString" {
        return Some(xss(Index(0), "Tainted data written to Beego Ctx output."));
    }
    if last == "Output" {
        return match mname {
            "Body" => Some(xss(Index(0), "Tainted data written to Beego Output body.")),
            "Download" => Some(path(
                Index(0),
                "Tainted path reaches Beego Output.Download.",
            )),
            _ => None,
        };
    }
    // Gin/Echo `c.String`, Fiber `c.Send*`, fasthttp `ctx.SetBody*` default to
    // `text/plain; charset=utf-8`: XSS only when the chain declares HTML (`c.Type("html")`).
    if matches!(
        mname,
        "String" | "SendString" | "Send" | "SetBodyString" | "SetBody" | "SetBodyRaw"
    ) {
        if !(f.contains("text/html") || f.contains("Type(\"html\")")) {
            return None;
        }
        let scope = if mname == "String" { All } else { Index(0) };
        return Some(xss(
            scope,
            "Tainted data written to an HTML-typed framework response.",
        ));
    }
    if !bare {
        return None;
    }
    let status_first = args_txt.first().is_some_and(|a| looks_like_status(a));
    let h = match mname {
        // Gin/Echo/Buffalo/Hertz/Fuego `(code, url)` and Fiber/Beego/Iris/Revel `(url, code)`:
        // default to `All` so a constant status variable at arg 0 can never refute a tainted URL.
        "Redirect" => redirect(All, "Tainted URL reaches framework context Redirect."),
        // Echo `c.HTML(code, html)` raw HTML. Gin `c.HTML(code, name, data)` arg 1 is the template
        // NAME; data at arg 2 is rendered by auto-escaping html/template and is never checked.
        "HTML" | "HTMLBlob" if status_first => xss(Index(1), "Tainted HTML reaches Echo c.HTML."),
        // Iris `ctx.HTML(format, args...)` / `ctx.Writef` (variadic -> `All`).
        "HTML" | "Writef" => xss(All, "Tainted HTML reaches Iris context writer."),
        "Data" => {
            if args_txt.get(1).is_some_and(|a| {
                matches!(a.trim(), "gin.MIMEJSON" | "gin.MIMEPlain" | "gin.MIMEYAML")
                    || is_literal_arg(a)
                        && contains_any(
                            &a.to_ascii_lowercase(),
                            &["json", "octet-stream", "image/", "protobuf", "plain"],
                        )
            }) {
                return None;
            }
            xss(Index(2), "Tainted bytes written raw via Gin c.Data.")
        }
        "Write" if !writes_bytes(args_txt) => return None,
        "WriteString" | "Write" | "RenderHTML" | "RenderHtml" => xss(
            Index(0),
            "Tainted data written raw to the framework response.",
        ),
        "File" | "FileAttachment" | "Attachment" | "SendFile" | "Download" | "ServeFile"
        | "RenderFileName" | "Inline" => {
            path(Index(0), "Tainted path reaches framework file response.")
        }
        _ => return None,
    };
    Some(h)
}
