//! Safe response builders, CWE-typed sanitizers, and fixed-host URL analysis for Python
//! frameworks and libraries.
//!
//! Every sanitizer returns an exact CWE bitmask (`CWE_MASK_XSS`, `CWE_MASK_CMDI`,
//! `CWE_MASK_PATH`, `CWE_MASK_LDAPI`, `CWE_MASK_SQLI`, `CWE_MASK_REDIRECT`, `CWE_MASK_CRLF`),
//! and bare sanitizer names require a verified library import in `imports`.

use std::collections::HashSet;

use super::super::super::eval::{
    CWE_MASK_CMDI, CWE_MASK_CRLF, CWE_MASK_LDAPI, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI,
    CWE_MASK_XSS,
};
use super::ends_with_name;

/// Response builders whose result is never raw attacker-controlled HTML: auto-escaping template
/// renderers, JSON / plain-text responses, redirect responses, Django middleware pass-through,
/// Web2py `SQLFORM`, BlackSheep JSON/text responders, Masonite `view.render`, and Pydantic
/// `model_dump_json`.
///
/// Bare `Response` is treated as the DRF JSON response here; Flask / Werkzeug / Starlette HTML
/// `Response(body)` bodies are flagged at the call site by `match_py_framework_sink`, which the
/// caller runs (and records) before applying this exemption.
pub(crate) fn is_py_safe_response_call(func_txt: &str) -> bool {
    const SUFFIXES: &[&str] = &[
        "render_template",
        "render_to_response",
        "render_to_string",
        "TemplateResponse",
        "SimpleTemplateResponse",
        "jsonify",
        "JsonResponse",
        "JSONResponse",
        "ORJSONResponse",
        "UJSONResponse",
        "PlainTextResponse",
        "json_response",
        "pretty_json",
        "HttpResponseRedirect",
        "HttpResponsePermanentRedirect",
        "RedirectResponse",
        "redirect",
        "get_response",
        "SQLFORM",
        "model_dump_json",
    ];
    if SUFFIXES.iter().any(|s| ends_with_name(func_txt, s)) {
        return true;
    }
    matches!(
        func_txt,
        "render"
            | "shortcuts.render"
            | "django.shortcuts.render"
            | "renderers.render"
            | "pyramid.renderers.render"
            | "self.render"
            | "view.render"
            | "Response"
            | "rest_framework.response.Response"
            | "response.Response"
            | "response.json"
            | "sanic.response.json"
            | "blacksheep.json"
            | "blacksheep.text"
            | "blacksheep.server.responses.json"
            | "blacksheep.server.responses.text"
    )
}

/// Returns true when `obj` equals one of `prefixes` or is a submodule of one (`p.*`).
fn is_module_prefix(obj: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| {
        obj == *p || (obj.len() > p.len() && obj.starts_with(p) && obj.as_bytes()[p.len()] == b'.')
    })
}

/// Returns true when `imports` binds bare symbol `sym` from one of `allowed_mods` (explicitly or
/// via `from <mod> import *`), and no `from <other> import ...` explicitly binds `sym` to a
/// non-allowed module (e.g. `from re import escape`).
fn has_bare_import(imports: &HashSet<String>, sym: &str, allowed_mods: &[&str]) -> bool {
    let mut matched = false;
    for raw in imports {
        let trimmed = raw.trim();
        let Some(rest) = trimmed.strip_prefix("from ") else {
            continue;
        };
        let Some((mod_part, names_part)) = rest.split_once(" import ") else {
            continue;
        };
        let mod_name = mod_part.trim();
        let allowed = is_module_prefix(mod_name, allowed_mods);
        let names = names_part
            .trim()
            .trim_start_matches('(')
            .trim_end_matches(')');
        for entry in names.split(',') {
            let item = entry.trim();
            if item.is_empty() {
                continue;
            }
            if item == "*" {
                if allowed {
                    matched = true;
                }
                continue;
            }
            let (orig, local) = match item.split_once(" as ") {
                Some((o, a)) => (o.trim(), a.trim()),
                None => (item, item),
            };
            if local == sym {
                if allowed && orig == sym {
                    matched = true;
                } else {
                    return false;
                }
            }
        }
    }
    matched
}

/// CWE-typed sanitizer mask for framework/library helpers (`None` when not a sanitizer).
///
/// Qualified library calls (e.g. `html.escape`, `markupsafe.escape`, `shlex.quote`) match; bare
/// names (e.g. `escape`, `url_for`, `secure_filename`) require a verified library import in
/// `imports`. Escapers that do not protect the target sink context (`basename`, `escape_dn_chars`,
/// `escape_rdn`, `escape_string`, `re.escape`) return `None`.
pub(crate) fn py_framework_sanitizer_mask(
    func_txt: &str,
    mname: &str,
    imports: &HashSet<String>,
) -> Option<u16> {
    const HTML_ESCAPE_MODS: &[&str] = &[
        "html",
        "markupsafe",
        "Markup",
        "flask",
        "jinja2",
        "django.utils.html",
        "tornado.escape",
        "xml.sax.saxutils",
        "saxutils",
        "bleach",
        "cgi",
        "bottle",
        "werkzeug.utils",
        "yatl",
        "gluon.html",
    ];
    let obj = func_txt.rsplit_once('.').map_or("", |(o, _)| o);
    let bare = obj.is_empty();
    let verified = |mods: &[&str]| {
        if bare {
            has_bare_import(imports, mname, mods)
        } else {
            is_module_prefix(obj, mods)
        }
    };
    match mname {
        "escape" => {
            let lower = func_txt.to_ascii_lowercase();
            if obj == "re"
                || obj.starts_with("re.")
                || lower.contains("regex")
                || lower.contains("ldap")
            {
                return None;
            }
            verified(HTML_ESCAPE_MODS).then_some(CWE_MASK_XSS)
        }
        "conditional_escape" => {
            verified(&["django.utils.html", "django.utils"]).then_some(CWE_MASK_XSS)
        }
        "xhtml_escape" => verified(&["tornado.escape", "tornado"]).then_some(CWE_MASK_XSS),
        "url_escape" => {
            verified(&["tornado.escape", "tornado"]).then_some(CWE_MASK_CRLF | CWE_MASK_XSS)
        }
        "escape_html" | "html_escape" => verified(&[
            "html",
            "markupsafe",
            "bottle",
            "mako.filters",
            "django.utils.html",
            "tornado.escape",
        ])
        .then_some(CWE_MASK_XSS),
        "quoteattr" => verified(&["xml.sax.saxutils", "saxutils"]).then_some(CWE_MASK_XSS),
        "escape_silent" => verified(&["markupsafe"]).then_some(CWE_MASK_XSS),
        "clean" => verified(&["bleach", "nh3"]).then_some(CWE_MASK_XSS),
        "clean_text" => verified(&["nh3"]).then_some(CWE_MASK_XSS),
        "quote" => {
            if verified(&["shlex", "pipes"]) {
                Some(CWE_MASK_CMDI)
            } else if verified(&["urllib.parse"])
                || (obj == "parse" && imports.iter().any(|i| i.contains("urllib")))
            {
                Some(CWE_MASK_CRLF | CWE_MASK_XSS)
            } else {
                None
            }
        }
        "quote_plus" => (verified(&["urllib.parse"])
            || (obj == "parse" && imports.iter().any(|i| i.contains("urllib"))))
        .then_some(CWE_MASK_CRLF | CWE_MASK_XSS),
        "join" if obj == "shlex" => Some(CWE_MASK_CMDI),
        "secure_filename" => verified(&["werkzeug.utils", "werkzeug"]).then_some(CWE_MASK_PATH),
        "sanitize_filename" => verified(&["pathvalidate"]).then_some(CWE_MASK_PATH),
        "escape_filter_chars" => verified(&["ldap.filter", "ldap3.utils.conv", "ldap", "ldap3"])
            .then_some(CWE_MASK_LDAPI),
        "Identifier" | "Literal"
            if obj == "sql" || is_module_prefix(obj, &["psycopg.sql", "psycopg2.sql"]) =>
        {
            Some(CWE_MASK_SQLI)
        }
        "escape_literal" => verified(&["psycopg", "psycopg2", "psycopg.sql", "psycopg2.sql"])
            .then_some(CWE_MASK_SQLI),
        // Internal URL builders: the result always targets this application.
        "url_for" => {
            verified(&["flask", "quart", "sanic", "werkzeug"]).then_some(CWE_MASK_REDIRECT)
        }
        "reverse" => (verified(&["django.urls", "django.core.urlresolvers"])
            || (obj == "urls" && imports.iter().any(|i| i.contains("django"))))
        .then_some(CWE_MASK_REDIRECT),
        _ => None,
    }
}

/// Returns true when a raw Python expression starts with a constant `http(s)://host/` literal
/// prefix whose authority is fixed before any interpolation or concatenation (so tainted suffix
/// input can only vary the path/query, never the destination host).
pub(crate) fn is_fixed_host_url_expr(raw: &str) -> bool {
    let mut s = raw.trim();
    while s.starts_with('(') && s.ends_with(')') && s.len() >= 2 {
        s = s[1..s.len() - 1].trim();
    }
    let s = s.trim_start_matches(['f', 'F', 'r', 'R', 'u', 'U']);
    let (quote, rest) = if let Some(r) = s.strip_prefix("\"\"\"") {
        ("\"\"\"", r)
    } else if let Some(r) = s.strip_prefix("'''") {
        ("'''", r)
    } else if let Some(r) = s.strip_prefix('"') {
        ("\"", r)
    } else if let Some(r) = s.strip_prefix('\'') {
        ("'", r)
    } else {
        return false;
    };
    let end = rest.find(quote).unwrap_or(rest.len());
    let lit = &rest[..end];
    // Cut at the first dynamic interpolation marker (`{` for f-string/.format, `%` for printf).
    let cut = lit.find(['{', '%']).unwrap_or(lit.len());
    let prefix = &lit[..cut];
    let after_scheme = if let Some(r) = prefix.strip_prefix("https://") {
        r
    } else if let Some(r) = prefix.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let Some(slash) = after_scheme.find('/') else {
        return false;
    };
    let authority = &after_scheme[..slash];
    !authority.is_empty()
        && !authority.bytes().any(|b| {
            matches!(
                b,
                b'@' | b'?' | b'#' | b'{' | b'}' | b'%' | b' ' | b'\t' | b'\\'
            )
        })
}
