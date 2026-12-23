//! Sinks of smaller libraries and of single DOM attributes: rimraf, mkdirp, execa helpers,
//! AngularJS expressions, `$sce`, Electron and URL attributes.

use super::super::super::eval::{
    AbstractValue, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_XSS,
};
use super::super::{FrameworkSinkHit, SinkArgScope};
use super::callee::{arg_text, const_str, hit, is_function_literal, Callee, MASK_NONE};

/// Attributes a browser follows as a URL, `javascript:` included.
fn is_url_attribute(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "href" | "src" | "xlink:href" | "action" | "formaction"
    )
}

pub(super) fn library_sink(
    c: &Callee,
    m: &str,
    args: &[AbstractValue],
    raw: &str,
) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    match c.root() {
        "execa"
            if c.bare() || matches!(m, "sync" | "shell" | "shellSync" | "stdout" | "stderr") =>
        {
            return hit(
                "CWE-78",
                CWE_MASK_CMDI,
                "otto.verifier.js.command-injection",
                "Tainted command reaches execa.",
                All,
            );
        }
        "rimraf" | "mkdirp" => {
            return hit(
                "CWE-22",
                CWE_MASK_PATH,
                "otto.verifier.js.path-traversal",
                "Tainted path is created or deleted.",
                Index(0),
            );
        }
        "$sce" if m.starts_with("trustAs") => {
            return hit(
                "CWE-79",
                CWE_MASK_XSS,
                "otto.verifier.js.xss",
                "Tainted value marked trusted by AngularJS $sce.",
                Index(usize::from(m == "trustAs")),
            );
        }
        "shell" if m == "openExternal" => {
            return hit(
                "CWE-601",
                CWE_MASK_REDIRECT,
                "otto.verifier.js.open-redirect",
                "Tainted URL is opened by Electron shell.openExternal.",
                Index(0),
            );
        }
        "Worker" | "SharedWorker" if c.bare() => {
            return active_url("Tainted URL is loaded as a worker script.", Index(0));
        }
        "importScripts" => {
            return active_url("Tainted URL is loaded as a script.", All);
        }
        "makeDirectory" | "makeDirectorySync" if c.bare() => {
            return hit(
                "CWE-22",
                CWE_MASK_PATH,
                "otto.verifier.js.path-traversal",
                "Tainted path is created.",
                Index(0),
            );
        }
        // express-fileupload: `req.files.photo.mv(path)`
        "req" | "request" if m == "mv" && c.lower.contains(".files") => {
            return hit(
                "CWE-22",
                CWE_MASK_PATH,
                "otto.verifier.js.path-traversal",
                "An upload is moved to a tainted path.",
                Index(0),
            );
        }
        "JSDOM"
            if c.bare()
                && raw.contains("runScripts")
                && (raw.contains("'dangerously'") || raw.contains("\"dangerously\"")) =>
        {
            return hit(
                "CWE-79",
                CWE_MASK_XSS,
                "otto.verifier.js.xss",
                "Tainted HTML is loaded by JSDOM with its scripts enabled.",
                Index(0),
            );
        }
        "JSDOM" if m == "fromURL" => {
            return hit(
                "CWE-918",
                MASK_NONE,
                "otto.verifier.js.ssrf",
                "Tainted URL is loaded by JSDOM.fromURL.",
                Index(0),
            );
        }
        _ => {}
    }
    let html_index = match m {
        "createContextualFragment" => Some(0),
        "SafeString" if c.root() == "Handlebars" => Some(0),
        "setInnerHTMLUnsafe" | "setOuterHTMLUnsafe" => Some(1),
        _ => None,
    };
    if let Some(index) = html_index {
        return hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.js.xss",
            "Tainted HTML is parsed or marked as safe.",
            Index(index),
        );
    }
    // execa: `execa(…).pipeStdout(file)`
    if matches!(m, "pipeStdout" | "pipeStderr" | "pipeAll") {
        return hit(
            "CWE-22",
            CWE_MASK_PATH,
            "otto.verifier.js.path-traversal",
            "Program output is written to a tainted path.",
            Index(0),
        );
    }
    let scope_method = matches!(
        m,
        "$apply"
            | "$applyAsync"
            | "$eval"
            | "$evalAsync"
            | "$watch"
            | "$watchCollection"
            | "$watchGroup"
    );
    let compiles = (c.n() == 2 && scope_method)
        || (c.bare() && matches!(m, "$compile" | "$parse" | "$interpolate"))
        || (c.n() == 2 && m == "_compile");
    if compiles && !arg_text(raw, 0).is_some_and(|a| is_function_literal(&a)) {
        return hit(
            "CWE-94",
            CWE_MASK_CODE,
            "otto.verifier.js.code-injection",
            "Tainted text is compiled as an expression or module.",
            Index(0),
        );
    }
    let sets_attribute = m == "setAttribute" || (m == "attr" && c.root_in(&["$", "jQuery"]));
    if sets_attribute && args.len() == 2 && is_url_attribute(const_str(args.first())?) {
        // Only the start of the URL matters, so the redirect checks apply.
        return active_url("Tainted URL set on an element that follows it.", Index(1));
    }
    None
}

/// `element.property` that loads or opens a URL, by the tag `element` was created with.
pub(crate) fn element_url_sink(tag: &str, property: &str) -> Option<FrameworkSinkHit> {
    let follows = matches!(
        (tag.to_ascii_lowercase().as_str(), property),
        ("a" | "area" | "base", "href")
            | ("iframe" | "frame" | "embed" | "script", "src")
            | ("object", "data")
            | ("form", "action")
            | ("button" | "input", "formaction" | "formAction")
    );
    if !follows {
        return None;
    }
    active_url(
        "Tainted URL assigned to an element that loads or opens it.",
        SinkArgScope::Index(0),
    )
}

/// `<a href={url}>`, `<iframe src={url}>`, `<Link href={url}>`.
pub(crate) fn jsx_url_sink(tag: &str, attribute: &str) -> Option<FrameworkSinkHit> {
    let tag = if tag == "Link" { "a" } else { tag };
    element_url_sink(tag, attribute)
}

/// `{ href: url }` in `$("<a>", {…})` or `$(x).attr({…})`.
pub(crate) fn jquery_url_sink(
    callee: &str,
    first: &str,
    attribute: &str,
) -> Option<FrameworkSinkHit> {
    let c = Callee::parse(callee);
    let creates = c.bare() && first.starts_with('<') && !first.starts_with("<img");
    let applies = (creates || c.method() == "attr") && c.root_in(&["$", "jQuery"]);
    (applies && is_url_attribute(attribute))
        .then(|| {
            active_url(
                "Tainted URL set on an element that follows it.",
                SinkArgScope::Index(0),
            )
        })
        .flatten()
}

fn active_url(why: &'static str, scope: SinkArgScope) -> Option<FrameworkSinkHit> {
    hit(
        "CWE-79",
        CWE_MASK_REDIRECT,
        "otto.verifier.js.active-url",
        why,
        scope,
    )
}
