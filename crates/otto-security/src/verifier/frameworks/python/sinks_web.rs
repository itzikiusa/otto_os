//! Web-layer sinks for Python frameworks: SSTI (CWE-94), reflected XSS / raw HTML (CWE-79),
//! open redirects (CWE-601), and file-serving / S3 path traversal (CWE-22).

use super::super::super::eval::CWE_MASK_PATH;
use super::super::{contains_any, FrameworkSinkHit, SinkArgScope};
use super::sources::is_request_receiver;
use super::{last_name, Call, PATH, REDIRECT, SCRIPT, SSTI, XSS};

/// Jinja2 / Mako / Django / Tornado / Bottle / Chameleon / Genshi / Cheetah3 / Airspeed
/// templates compiled from attacker-controlled source (CWE-94).
pub(super) fn match_ssti(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if c.named("render_template_string") {
        return c.arg_or_kw(SSTI, 0, &["source"]);
    }
    // Chameleon `PageTemplate` / `PageTextTemplate`, Genshi `MarkupTemplate` / `NewTextTemplate`.
    if [
        "PageTemplate",
        "PageTextTemplate",
        "MarkupTemplate",
        "NewTextTemplate",
    ]
    .iter()
    .any(|n| c.named(n))
    {
        return c.arg_or_kw(SSTI, 0, &["body", "source", "text"]);
    }
    if c.named("Template") || c.named("SimpleTemplate") {
        let stdlib_string = c.func == "string.Template"
            || (c.func == "Template"
                && c.imports
                    .iter()
                    .any(|i| i.starts_with("from string import")));
        if stdlib_string {
            return None;
        }
        return c.arg_or_kw(
            SSTI,
            0,
            &["source", "text", "template_string", "template_str"],
        );
    }
    // Cheetah3 `Template.compile(source=...)`.
    if c.m == "compile"
        && (c.obj == "Template" || c.func.contains("Cheetah"))
        && c.imported("Cheetah")
    {
        return c.arg_or_kw(SSTI, 0, &["source", "file"]);
    }
    if c.m == "from_string" {
        let lower = c.obj.to_ascii_lowercase();
        if contains_any(&lower, &["env", "jinja", "engine"]) {
            return c.arg_or_kw(SSTI, 0, &["source"]);
        }
        return None;
    }
    let bottle_tpl = matches!(
        c.func,
        "bottle.template"
            | "jinja2_template"
            | "mako_template"
            | "bottle.jinja2_template"
            | "bottle.mako_template"
    ) || (c.func == "template" && c.imported("bottle"));
    // Keyword context values are auto-escaped by Bottle; only the template source matters.
    (bottle_tpl && !c.pos.is_empty()).then(|| SSTI.at(SinkArgScope::Index(0)))
}

/// Raw HTML responses, safe-string markers, Mustache template strings, and Python web-UI
/// raw-HTML components (Django, Flask, Starlette, aiohttp, Sanic, Tornado, BlackSheep, Vibora,
/// Web2py/py4web, Twisted Web, Gradio, Streamlit, Plotly Dash, NiceGUI, Reflex, Pystache,
/// Chevron, Playwright).
pub(super) fn match_xss(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    let last = last_name(c.func);
    if matches!(
        last,
        "HttpResponse"
            | "HttpResponseBadRequest"
            | "HttpResponseNotFound"
            | "HttpResponseForbidden"
            | "HttpResponseServerError"
    ) {
        if declares_non_html(c, &["content_type"]) {
            return None;
        }
        return c.arg_or_kw(XSS, 0, &["content"]);
    }
    // Django `format_html(format_string, *args)` escapes only the arguments: the format string is
    // raw HTML. `format_html_join(sep, format_string, args)` escapes `sep`.
    if last == "format_html" {
        return c.arg_or_kw(XSS, 0, &["format_string"]);
    }
    if last == "format_html_join" {
        return c.arg_or_kw(XSS, 1, &["format_string"]);
    }
    if matches!(last, "mark_safe" | "SafeString" | "SafeText" | "Markup") {
        return c.arg_or_kw(XSS, 0, &["s", "base", "value"]);
    }
    if last == "make_response" {
        return (!c.pos.is_empty()).then(|| XSS.at(SinkArgScope::Index(0)));
    }
    if matches!(last, "HTMLResponse" | "HtmlResponse") {
        return c.arg_or_kw(XSS, 0, &["content", "body"]);
    }
    if last == "Response" {
        return match_generic_response(c);
    }
    match_xss_extra_frameworks(c, last)
}

fn match_xss_extra_frameworks(c: &Call<'_>, last: &str) -> Option<FrameworkSinkHit> {
    // Sanic / BlackSheep `html(...)`.
    if matches!(
        c.func,
        "response.html"
            | "sanic.response.html"
            | "blacksheep.html"
            | "blacksheep.server.responses.html"
    ) || (c.func == "html" && c.contains_any_import(&["sanic", "blacksheep"]))
    {
        return c.arg_or_kw(XSS, 0, &["body", "data"]);
    }
    // Tornado `self.write` / `self.finish`.
    if c.obj == "self" && matches!(c.m, "write" | "finish") && c.imported("tornado") {
        return (!c.pos.is_empty()).then(|| XSS.at(SinkArgScope::Index(0)));
    }
    // Twisted Web `request.write(body)`.
    if c.m == "write" && is_request_receiver(c.obj) && c.imported("twisted") {
        return (!c.pos.is_empty()).then(|| XSS.at(SinkArgScope::Index(0)));
    }
    // Web2py / py4web `XML(text)` is raw HTML unless `sanitize=True`.
    if last == "XML"
        && !c.obj.contains("lxml")
        && !c.obj.ends_with("etree")
        && c.contains_any_import(&["gluon", "web2py", "py4web", "yatl"])
    {
        if c.kw_flag("sanitize") == Some(true) {
            return None;
        }
        return c.arg_or_kw(XSS, 0, &["text"]);
    }
    // Pystache / Chevron (Mustache): bound `data` is auto-escaped, only template arg 0 is XSS.
    if matches!(c.func, "pystache.render" | "chevron.render")
        || (c.m == "render" && c.contains_any_import(&["pystache", "chevron"]) && c.obj != "self")
    {
        return c.arg_or_kw(XSS, 0, &["template"]);
    }
    // Playwright `page.set_content(html)` / `frame.set_content(html)`.
    if c.m == "set_content" && !c.obj.is_empty() && c.imported("playwright") {
        return c.arg_or_kw(XSS, 0, &["html"]);
    }
    match_xss_python_ui(c, last)
}

/// Python web-UI frameworks: Gradio, Streamlit, Plotly Dash, NiceGUI, Reflex.
fn match_xss_python_ui(c: &Call<'_>, last: &str) -> Option<FrameworkSinkHit> {
    // Gradio `gr.HTML(...)` / `gradio.HTML(...)`.
    if matches!(c.func, "gr.HTML" | "gradio.HTML") || (c.func == "HTML" && c.imported("gradio")) {
        return c.arg_or_kw(XSS, 0, &["value"]);
    }
    // Streamlit: `st.markdown` is safe by default; only `unsafe_allow_html=True` is XSS.
    if matches!(c.func, "st.markdown" | "streamlit.markdown") {
        return (c.kw_flag("unsafe_allow_html") == Some(true))
            .then(|| c.arg_or_kw(XSS, 0, &["body"]))
            .flatten();
    }
    if matches!(c.func, "st.html" | "streamlit.html")
        || matches!(c.func, "st.components.v1.html" | "components.v1.html")
        || (c.func == "components.html" && c.imported("streamlit"))
    {
        return c.arg_or_kw(XSS, 0, &["body", "html"]);
    }
    // Plotly Dash: `DangerouslySetInnerHTML` and `dcc.Markdown(..., dangerously_allow_html=True)`.
    if last == "DangerouslySetInnerHTML" {
        return c.arg_or_kw(XSS, 0, &["children"]);
    }
    if matches!(c.func, "dcc.Markdown" | "dash.dcc.Markdown")
        || (c.func == "Markdown" && c.imported("dash"))
    {
        return (c.kw_flag("dangerously_allow_html") == Some(true))
            .then(|| c.arg_or_kw(XSS, 0, &["children"]))
            .flatten();
    }
    // NiceGUI: `ui.html`, `ui.add_head_html`, `ui.add_body_html`, `ui.run_javascript`.
    if matches!(c.m, "html" | "add_head_html" | "add_body_html")
        && (c.obj == "ui" || c.func.starts_with("nicegui."))
    {
        return c.arg_or_kw(XSS, 0, &["content", "code"]);
    }
    if (c.obj == "ui" || c.func.starts_with("nicegui.") || c.imported("nicegui"))
        && c.m == "run_javascript"
    {
        return c.arg_or_kw(SCRIPT, 0, &["code"]);
    }
    // Reflex: `rx.html`, `reflex.html`, `rx.call_script`, `reflex.call_script`.
    if matches!(c.func, "rx.html" | "reflex.html") {
        return c.arg_or_kw(XSS, 0, &["html"]);
    }
    if matches!(c.func, "rx.call_script" | "reflex.call_script") {
        return c.arg_or_kw(SCRIPT, 0, &["javascript_code"]);
    }
    None
}

/// `true` when a content-type keyword is present and is not HTML (JSON, text/plain, ...).
fn declares_non_html(c: &Call<'_>, keys: &[&str]) -> bool {
    keys.iter().any(|k| c.kw_raw.contains_key(*k)) && !keys.iter().any(|k| c.kw_raw_has(k, "html"))
}

/// `Response(...)`: aiohttp `web.Response` is XSS only with an HTML content type; DRF `Response`
/// is JSON; Flask / Werkzeug / Starlette / Pyramid / Litestar / Starlite / Robyn / Chalice
/// default to an HTML-capable body unless a non-HTML content type is declared.
fn match_generic_response(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    const CTYPE_KEYS: &[&str] = &["content_type", "mimetype", "media_type"];
    let aiohttp = c.obj == "web" || c.func.contains("aiohttp");
    if c.func.contains("rest_framework")
        || (!aiohttp && c.func == "Response" && c.imported("rest_framework"))
    {
        return None;
    }
    let html =
        CTYPE_KEYS.iter().any(|k| c.kw_raw_has(k, "html")) || c.kw_raw_has("headers", "text/html");
    if aiohttp {
        // aiohttp `text=` defaults to text/plain.
        return if html {
            c.arg_or_kw(XSS, 0, &["body", "text"])
        } else {
            None
        };
    }
    if !html && CTYPE_KEYS.iter().any(|k| c.kw_raw.contains_key(*k)) {
        return None;
    }
    c.arg_or_kw(XSS, 0, &["response", "content", "body", "description"])
}

/// Framework redirect builders (CWE-601).
pub(super) fn match_redirect(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if c.func == "ui.navigate.to"
        || (c.m == "to" && c.obj.ends_with(".navigate") && c.imported("nicegui"))
    {
        return c.arg_or_kw(REDIRECT, 0, &["target"]);
    }
    match last_name(c.func) {
        "redirect" => c.arg_or_kw(REDIRECT, 0, &["to", "url", "location", "path"]),
        "redirectTo" => c.arg_or_kw(REDIRECT, 0, &["URL"]),
        "redirect_to" if c.imported("pylons") => c.arg_or_kw(REDIRECT, 0, &[]),
        "HttpResponseRedirect" | "HttpResponsePermanentRedirect" => {
            c.arg_or_kw(REDIRECT, 0, &["redirect_to"])
        }
        "RedirectResponse" => c.arg_or_kw(REDIRECT, 0, &["url"]),
        "HTTPFound"
        | "HTTPMovedPermanently"
        | "HTTPSeeOther"
        | "HTTPTemporaryRedirect"
        | "HTTPPermanentRedirect"
        | "HTTPRedirect" => c.arg_or_kw(REDIRECT, 0, &["location", "urls"]),
        "moved_permanently" | "see_other" | "temporary_redirect" | "permanent_redirect"
            if c.imported("blacksheep") || c.func.contains("blacksheep") =>
        {
            c.arg_or_kw(REDIRECT, 0, &["location"])
        }
        "Redirect"
            if c.contains_any_import(&["litestar", "starlite"])
                || contains_any(c.func, &["litestar", "starlite"]) =>
        {
            c.arg_or_kw(REDIRECT, 0, &["path"])
        }
        _ => None,
    }
}

/// Framework file-serving APIs and boto3 S3 object/file paths (CWE-22).
///
/// Flask `send_from_directory(directory, path)` and Bottle `static_file(filename, root)` confine
/// the file name to the directory internally, so only the directory/root argument is checked.
pub(super) fn match_path(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if let Some(hit) = match_s3_path(c) {
        return Some(hit);
    }
    match last_name(c.func) {
        "send_file" => c.arg_or_kw(PATH, 0, &["path_or_file", "filename_or_fp"]),
        "send_from_directory" => c.arg_or_kw(PATH, 0, &["directory"]),
        "FileResponse" => c.arg_or_kw(PATH, 0, &["path"]),
        "serve_file" | "serve_html" if c.imported("robyn") || c.func.contains("robyn") => {
            c.arg_or_kw(PATH, 0, &["file_path"])
        }
        "download" if c.imported("masonite") && !c.obj.is_empty() => {
            c.arg_or_kw(PATH, 0, &["location"])
        }
        "static_file" => {
            if c.kw_tainted(&["root"], CWE_MASK_PATH) {
                return Some(PATH.at(SinkArgScope::Unconditional));
            }
            if c.kw
                .get("root")
                .is_some_and(|v| !v.is_provably_safe_for(CWE_MASK_PATH))
            {
                return None;
            }
            (c.pos.len() > 1).then(|| PATH.at(SinkArgScope::Index(1)))
        }
        "file" | "file_stream"
            if matches!(c.obj, "response" | "sanic.response")
                || c.func.contains("blacksheep")
                || (c.obj.is_empty() && c.contains_any_import(&["sanic", "blacksheep"])) =>
        {
            c.arg_or_kw(PATH, 0, &["location", "value"])
        }
        "open" if c.obj == "aiofiles" => c.arg_or_kw(PATH, 0, &["file"]),
        "File"
            if c.contains_any_import(&["litestar", "starlite"])
                || c.func == "twisted.web.static.File"
                || (c.obj.ends_with("static") && c.imported("twisted")) =>
        {
            c.arg_or_kw(PATH, 0, &["path"])
        }
        _ => None,
    }
}

/// boto3 S3 `download_file` / `upload_file` / `get_object` path & object-key traversal (CWE-22).
fn match_s3_path(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if c.obj.is_empty() {
        return None;
    }
    let s3_ctx =
        c.contains_any_import(&["boto3", "botocore"]) || c.obj.to_ascii_lowercase().contains("s3");
    if !s3_ctx {
        return None;
    }
    match c.m {
        "download_file" | "upload_file" => c.all_or_kw(PATH, &["Key", "Filename"]),
        "get_object" => c.arg_or_kw(PATH, 1, &["Key"]),
        _ => None,
    }
}
