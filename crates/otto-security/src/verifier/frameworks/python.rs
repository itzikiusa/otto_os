//! Python framework catalog for the Stage-2 static verifier (pure, deterministic, zero I/O).
//!
//! Frameworks and libraries are modeled from most used to niche:
//!
//! Web frameworks
//! 1. Django (request dicts, `HttpResponse` / `mark_safe`, redirects, `FileResponse`, `render` /
//!    `JsonResponse`, view decorators)
//! 2. Flask / Werkzeug (`@app.route`, `request.*`, `render_template_string`, `Markup`,
//!    `make_response`, `send_file` / `send_from_directory`, `redirect`, `secure_filename`)
//! 3. FastAPI (route decorators, `Query` / `Path` / `Header` / `Cookie` / `Form` / `Body` /
//!    `File` markers, `HTMLResponse`, `RedirectResponse`, `FileResponse`)
//! 4. Django REST Framework (`@api_view`, `@action`, `request.query_params` / `data`, JSON
//!    `Response`)
//! 5. Starlette (`request.query_params` / `path_params`, `Response(media_type=...)`)
//! 6. Tornado (`get_argument` family, `self.request.*`, `self.write` / `finish`, `self.redirect`)
//! 7. aiohttp server (`request.query` / `match_info` / `json()`, HTML-only `web.Response`,
//!    `web.HTTPFound`, `web.FileResponse`)
//! 8. Quart (Flask API), 9. Sanic (`response.html` / `redirect` / `file`), 10. Bottle (`@route`,
//!    `request.forms`, `template` SSTI, `static_file`), 11. Pyramid (`@view_config`,
//!    `request.matchdict`, `HTTPFound`), 12. Falcon (`req.get_param` / `media`, `HTTPFound`),
//!    13. CherryPy (`@cherrypy.expose`, `HTTPRedirect`), 14. Litestar (`@get`, `Parameter`,
//!    `Redirect`, `File`), 15. Hug / Connexion / webapp2 (decorators, `connexion.request`,
//!    `self.request.get`)
//!
//! SQL ORMs and drivers (only the SQL template is ever checked)
//! 16. SQLAlchemy / SQLModel (`text`, `literal_column`, `DDL`, `execute`, `exec`)
//! 17. Django ORM (`RawSQL`, `objects.raw`, `extra`)
//! 18. Peewee / Tortoise ORM / PonyORM (`raw`, `SQL`, `execute_sql`, `execute_query`,
//!     `select_by_sql`, Pony string `select` compiled as Python)
//! 19. psycopg2 / psycopg3 (`sql.SQL`, `execute_values`, `mogrify`, `copy_expert`), PyMySQL /
//!     MySQLdb / mysql-connector (`query`, `cmd_query`), sqlite3 / aiosqlite / aiomysql / pyodbc /
//!     oracledb (`execute` family), asyncpg (`fetch*`), encode/databases (`fetch_all`), Cassandra
//!     (`SimpleStatement`), ClickHouse (`query` / `command`), pandas (`read_sql`)
//!
//! NoSQL / search
//! 20. PyMongo / Motor / MongoEngine (`$where` / `$function` filters, `Code`, `where`, `__raw__`)
//! 21. redis-py (`eval`, `register_script`, `execute_command`)
//! 22. Elasticsearch / OpenSearch (`q=` Lucene strings, inline `script`, SQL endpoint)
//!
//! Templates, tasks and ecosystem
//! 23. Jinja2 / Mako / Django templates / Chameleon / Genshi (`Template(src)`, `from_string`)
//! 24. Celery / Kombu (pickle serializer configuration)
//! 25. HTTP clients: requests / httpx / urllib / urllib3 / aiohttp `ClientSession` (SSRF)
//! 26. paramiko / asyncio / pexpect / fabric (CMDi); pickle / dill / marshal / shelve /
//!     jsonpickle / joblib / PyYAML / numpy / torch (deserialization); lxml (XXE, never stdlib
//!     `xml.etree`); python-ldap / ldap3; CWE-typed sanitizers (bleach, nh3, shlex, ldap escapes,
//!     psycopg `sql.Identifier`, `escape_string`).
//!
//! Soundness rules:
//! - Process configuration (`os.environ`, `os.getenv`, `sys.argv`, Django `settings`) is never a
//!   taint source.
//! - Parameterized SQL APIs check only the SQL template, never the bound parameters.
//! - Auto-escaping template renderers and JSON / plain-text / redirect response builders are
//!   safe for XSS (`is_py_safe_response_call`); Django middleware `self.get_response(request)`
//!   is a pass-through and never a reflected-XSS sink.
//! - Sanitizers carry an exact CWE mask: an HTML escaper never refutes SQLi, CMDi or path
//!   traversal.
//! - Ambiguous or unmodeled calls return `None` so the caller keeps its conservative default.

// The catalog is consumed by the Python evaluator once it is wired in; until then the exports
// are only exercised by the unit tests below.

use std::collections::{HashMap, HashSet};

use super::super::eval::{
    AbstractValue, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_CRLF, CWE_MASK_DESER, CWE_MASK_LDAPI,
    CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XSS, CWE_MASK_XXE,
};
use super::{contains_any, FrameworkSinkHit, SinkArgScope};

/// CWE-918 has no dedicated sanitizer bit (`cwe_to_mask("CWE-918") == 0`): any taint reaches the
/// sink, and a zero mask never lets `all_sink_args_on_line_safe` refute a finding.
const CWE_MASK_SSRF: u16 = 0;
/// CWE-943 (NoSQL / query-language injection) likewise has no sanitizer bit.
const CWE_MASK_NOSQL: u16 = 0;

/// Static description of a sink category; `at` binds the checked-argument scope.
#[derive(Clone, Copy)]
struct Sink {
    cwe: &'static str,
    mask: u16,
    rule_id: &'static str,
    message: &'static str,
}

impl Sink {
    const fn at(self, scope: SinkArgScope) -> FrameworkSinkHit {
        FrameworkSinkHit {
            cwe: self.cwe,
            mask: self.mask,
            rule_id: self.rule_id,
            message: self.message,
            scope,
        }
    }
}

const SQLI: Sink = Sink {
    cwe: "CWE-89",
    mask: CWE_MASK_SQLI,
    rule_id: "otto.verifier.python.sql-injection",
    message: "Tainted SQL text reaches a framework/ORM raw query API.",
};
const XSS: Sink = Sink {
    cwe: "CWE-79",
    mask: CWE_MASK_XSS,
    rule_id: "otto.verifier.python.reflected-xss",
    message: "Tainted content reaches an unescaped HTML response or safe-string marker.",
};
const SSTI: Sink = Sink {
    cwe: "CWE-94",
    mask: CWE_MASK_CODE,
    rule_id: "otto.verifier.python.template-injection",
    message: "Tainted input is compiled as a server-side template (SSTI).",
};
const REDIRECT: Sink = Sink {
    cwe: "CWE-601",
    mask: CWE_MASK_REDIRECT,
    rule_id: "otto.verifier.python.open-redirect",
    message: "Tainted URL reaches a framework HTTP redirect.",
};
const PATH: Sink = Sink {
    cwe: "CWE-22",
    mask: CWE_MASK_PATH,
    rule_id: "otto.verifier.python.path-traversal",
    message: "Tainted path reaches a framework file-serving API.",
};
const SSRF: Sink = Sink {
    cwe: "CWE-918",
    mask: CWE_MASK_SSRF,
    rule_id: "otto.verifier.python.ssrf",
    message: "Tainted URL reaches an outbound HTTP client request.",
};
const CMDI: Sink = Sink {
    cwe: "CWE-78",
    mask: CWE_MASK_CMDI,
    rule_id: "otto.verifier.python.command-injection",
    message: "Tainted command reaches a shell/remote command execution API.",
};
const DESER: Sink = Sink {
    cwe: "CWE-502",
    mask: CWE_MASK_DESER,
    rule_id: "otto.verifier.python.unsafe-deserialization",
    message: "Untrusted data reaches an unsafe deserializer.",
};
const XXE: Sink = Sink {
    cwe: "CWE-611",
    mask: CWE_MASK_XXE,
    rule_id: "otto.verifier.python.xxe",
    message: "Untrusted XML reaches an lxml parser with default entity handling.",
};
const NOSQL: Sink = Sink {
    cwe: "CWE-943",
    mask: CWE_MASK_NOSQL,
    rule_id: "otto.verifier.python.nosql-injection",
    message:
        "Tainted input reaches a NoSQL/search query or raw command (server-side JS, Lucene, Redis).",
};
const MONGO_JS: Sink = Sink {
    cwe: "CWE-94",
    mask: CWE_MASK_CODE,
    rule_id: "otto.verifier.python.nosql-js-injection",
    message: "Tainted input reaches MongoDB server-side JavaScript ($where / $function / Code).",
};
const SCRIPT: Sink = Sink {
    cwe: "CWE-94",
    mask: CWE_MASK_CODE,
    rule_id: "otto.verifier.python.code-injection",
    message: "Tainted script reaches a Redis Lua / search-engine script evaluator.",
};
const PONY_CODE: Sink = Sink {
    cwe: "CWE-94",
    mask: CWE_MASK_CODE,
    rule_id: "otto.verifier.python.code-injection",
    message: "Tainted string query is compiled as Python source by PonyORM.",
};
const CELERY_PICKLE: Sink = Sink {
    cwe: "CWE-502",
    mask: CWE_MASK_DESER,
    rule_id: "otto.verifier.python.unsafe-deserialization",
    message: "Celery/Kombu is configured to accept pickle-serialized messages.",
};
const LDAPI: Sink = Sink {
    cwe: "CWE-90",
    mask: CWE_MASK_LDAPI,
    rule_id: "otto.verifier.python.ldap-injection",
    message: "Tainted filter reaches an LDAP directory search.",
};

// ---------------------------------------------------------------------------------------------
// Small text helpers
// ---------------------------------------------------------------------------------------------

/// `func == name` or `func` ends with `.name` (so `flask.redirect` matches `redirect`, while
/// `my_redirect` does not).
fn ends_with_name(func: &str, name: &str) -> bool {
    if func == name {
        return true;
    }
    func.len() > name.len()
        && func.ends_with(name)
        && func.as_bytes()[func.len() - name.len() - 1] == b'.'
}

/// Last dotted segment of a callee (`django.shortcuts.redirect` -> `redirect`).
fn last_name(func: &str) -> &str {
    func.rsplit('.').next().unwrap_or(func)
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Byte offsets just past every whole-word occurrence of `word` in `hay` (a dotted prefix such as
/// `fastapi.Query` still counts, `BigQuery` does not).
fn word_ends(hay: &str, word: &str) -> Vec<usize> {
    let bytes = hay.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(off) = hay[from..].find(word) {
        let start = from + off;
        let end = start + word.len();
        let left_ok = start == 0 || !is_ident_byte(bytes[start - 1]);
        let right_ok = end == bytes.len() || !is_ident_byte(bytes[end]);
        if left_ok && right_ok {
            out.push(end);
        }
        from = end;
    }
    out
}

/// Roots that are process configuration, never attacker input.
fn is_never_tainted_root(obj: &str) -> bool {
    let root = obj.split('.').next().unwrap_or(obj);
    matches!(root, "os" | "sys" | "environ" | "settings")
}

/// Receivers that denote the inbound HTTP request object of a modeled framework.
fn is_request_receiver(obj: &str) -> bool {
    if obj.contains("urllib") || obj.contains("six.moves") {
        return false;
    }
    matches!(obj, "request" | "req" | "self.req") || obj.ends_with(".request")
}

// ---------------------------------------------------------------------------------------------
// Route handlers
// ---------------------------------------------------------------------------------------------

const ROUTE_VERBS: &[&str] = &[
    "route",
    "get",
    "post",
    "put",
    "delete",
    "patch",
    "head",
    "options",
    "api_route",
];

/// Decorators that only ever wrap request handlers (Django, DRF, Pyramid, CherryPy, Flask-WTF).
const ROUTE_MARKERS: &[&str] = &[
    "api_view",
    "view_config",
    "csrf_exempt",
    "require_http_methods",
    "require_GET",
    "require_POST",
    "require_safe",
    "login_required",
    "permission_required",
    "expose",
];

/// Returns true when the decorator list (a single decorator, or the full `decorated_definition`
/// text including the function body) marks a web request handler of a modeled framework.
pub(crate) fn is_py_route_decorator(dec_txt: &str) -> bool {
    for line in dec_txt.lines() {
        let l = line.trim();
        if l.starts_with("def ") || l.starts_with("async def ") || l.starts_with("class ") {
            break;
        }
        if let Some(d) = l.strip_prefix('@') {
            if is_route_decorator_expr(d.trim()) {
                return true;
            }
        }
    }
    false
}

fn is_route_decorator_expr(d: &str) -> bool {
    let (name, args) = match d.find('(') {
        Some(i) => (d[..i].trim(), &d[i..]),
        None => (d, ""),
    };
    match name.rsplit_once('.') {
        Some((recv, last)) => {
            // `@mock.patch(...)`, `@pytest.mark.get`, `@admin.action` are not routes.
            if matches!(
                recv,
                "mock" | "unittest.mock" | "patch" | "pytest.mark" | "functools"
            ) {
                return false;
            }
            ROUTE_VERBS.contains(&last) || ROUTE_MARKERS.contains(&last) || last == "exempt"
        }
        None => {
            if name == "route" || name == "action" || ROUTE_MARKERS.contains(&name) {
                return true;
            }
            // Bottle / Litestar bare verbs: require a route path so `@patch("pkg.mod.attr")`
            // (unittest.mock) is never mistaken for a handler.
            ROUTE_VERBS.contains(&name) && has_route_path_args(args)
        }
    }
}

fn has_route_path_args(args: &str) -> bool {
    let inner = args
        .trim()
        .trim_start_matches('(')
        .trim_end_matches(')')
        .trim();
    inner.is_empty()
        || inner.starts_with("\"/")
        || inner.starts_with("'/")
        || inner.starts_with("path=")
        || inner.starts_with("path =")
        || inner.starts_with('[')
}

// ---------------------------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------------------------

const PARAM_MARKERS: &[&str] = &[
    "Query",
    "Header",
    "Cookie",
    "Form",
    "Body",
    "File",
    "Parameter",
];

/// Returns true for a handler parameter whose annotation/default injects request data
/// (FastAPI / Starlette / Litestar / django-ninja markers, `UploadFile`). `param_txt` is the full
/// parameter text, e.g. `q: str = Query(None)` or `ua: Annotated[str, Header()]`.
pub(crate) fn is_py_annotated_source_param(param_txt: &str) -> bool {
    let txt = param_txt.trim().trim_start_matches('*');
    let name_end = txt
        .find(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
        .unwrap_or(txt.len());
    let (name, spec) = txt.split_at(name_end);
    if name.is_empty() || spec.is_empty() || matches!(name, "self" | "cls") {
        return false;
    }
    let bytes = spec.as_bytes();
    let marker_used = PARAM_MARKERS.iter().chain(["Path"].iter()).any(|m| {
        word_ends(spec, m)
            .into_iter()
            .any(|end| match bytes.get(end) {
                Some(b'(') => *m != "Path" || is_fastapi_path_call(&spec[end + 1..]),
                // django-ninja generic markers: `Query[int]`, `Form[Schema]`.
                Some(b'[') => true,
                _ => false,
            })
    });
    marker_used || !word_ends(spec, "UploadFile").is_empty()
}

/// Distinguishes FastAPI `Path(...)` / `Path(title="x")` / `Path()` from pathlib
/// `Path("/srv")` / `Path(BASE_DIR)`.
fn is_fastapi_path_call(after_paren: &str) -> bool {
    let a = after_paren.trim_start();
    if a.starts_with(')') || a.starts_with("...") {
        return true;
    }
    let ident_len = a
        .find(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
        .unwrap_or(a.len());
    ident_len > 0
        && a[ident_len..].trim_start().starts_with('=')
        && !a[ident_len..].trim_start().starts_with("==")
}

/// Request attributes carrying client-controlled data across all modeled frameworks.
fn is_request_input_attr(attr: &str) -> bool {
    matches!(
        attr,
        // Flask / Werkzeug / Quart / Sanic
        "args" | "form" | "values" | "cookies" | "headers" | "json" | "data" | "files" | "stream"
            | "query_string" | "full_path" | "path" | "url" | "base_url" | "host" | "referrer"
            | "user_agent" | "authorization" | "view_args" | "environ" | "query_args"
            // Django
            | "GET" | "POST" | "COOKIES" | "META" | "FILES" | "body" | "path_info"
            // DRF / Starlette / FastAPI / Litestar
            | "query_params" | "path_params"
            // aiohttp
            | "query" | "match_info" | "rel_url" | "raw_path" | "content"
            // Bottle
            | "forms" | "params" | "fullpath" | "urlparts"
            // Pyramid
            | "matchdict" | "json_body" | "text" | "path_qs" | "subpath"
            // Falcon
            | "media" | "bounded_stream" | "uri" | "relative_uri" | "forwarded_uri"
            // Tornado (`self.request.*`)
            | "arguments" | "query_arguments" | "body_arguments"
            // CherryPy
            | "cookie"
    )
}

/// Returns true when the attribute expression text (e.g. `request.args`, `self.request.body`,
/// `cherrypy.request.params`) reads client-controlled request data. `os.environ` / `sys.argv`
/// are never sources.
pub(crate) fn is_py_framework_source_attr(attr_txt: &str) -> bool {
    let Some((obj, attr)) = attr_txt.trim().rsplit_once('.') else {
        return false;
    };
    !is_never_tainted_root(obj) && is_request_receiver(obj) && is_request_input_attr(attr)
}

/// Accessors on an already-tainted request container (`request.args.get`, `request.GET.getlist`,
/// `request.query.getunicode`, `request.stream.read`).
fn is_container_getter(m: &str) -> bool {
    matches!(
        m,
        "get"
            | "getlist"
            | "getall"
            | "getone"
            | "get_all"
            | "get_list"
            | "getunicode"
            | "items"
            | "values"
            | "keys"
            | "to_dict"
            | "dict"
            | "copy"
            | "lists"
            | "pop"
            | "decode"
            | "read"
            | "readline"
            | "readlines"
            | "getvalue"
    )
}

/// Methods on the request object returning client data (Flask, Quart, Starlette, aiohttp,
/// Falcon, Django, webapp2, Bottle).
fn is_request_input_method(m: &str) -> bool {
    matches!(
        m,
        "get_json"
            | "get_data"
            | "json"
            | "text"
            | "post"
            | "read"
            | "form"
            | "body"
            | "stream"
            | "multipart"
            | "get"
            | "get_all"
            | "get_param"
            | "get_param_as_list"
            | "get_param_as_json"
            | "get_header"
            | "get_cookie"
            | "get_cookie_values"
            | "get_media"
            | "get_full_path"
            | "get_full_path_info"
            | "build_absolute_uri"
            | "get_host"
    )
}

/// Tornado `RequestHandler` input accessors (any receiver, typically `self`).
fn is_tornado_input_method(m: &str) -> bool {
    matches!(
        m,
        "get_argument"
            | "get_arguments"
            | "get_query_argument"
            | "get_query_arguments"
            | "get_body_argument"
            | "get_body_arguments"
            | "decode_argument"
    )
}

/// Returns true when the call returns client-controlled request data.
pub(crate) fn is_py_framework_source_call(func_txt: &str, obj_txt: &str, mname: &str) -> bool {
    if obj_txt.is_empty() || is_never_tainted_root(obj_txt) || is_never_tainted_root(func_txt) {
        return false;
    }
    if is_py_framework_source_attr(obj_txt) && is_container_getter(mname) {
        return true;
    }
    if is_request_receiver(obj_txt) && is_request_input_method(mname) {
        return true;
    }
    is_tornado_input_method(mname) || (obj_txt == "self" && mname == "get_cookie")
}

// ---------------------------------------------------------------------------------------------
// Safe response builders & sanitizers
// ---------------------------------------------------------------------------------------------

/// Response builders whose result is never raw attacker-controlled HTML: auto-escaping template
/// renderers, JSON / plain-text responses, redirect responses and Django middleware pass-through.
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
        "HttpResponseRedirect",
        "HttpResponsePermanentRedirect",
        "RedirectResponse",
        "redirect",
        "get_response",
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
            | "Response"
            | "rest_framework.response.Response"
            | "response.Response"
            | "response.json"
            | "sanic.response.json"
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

// ---------------------------------------------------------------------------------------------
// Sinks
// ---------------------------------------------------------------------------------------------

/// One call site, as seen by the sink matchers.
struct Call<'a> {
    func: &'a str,
    obj: &'a str,
    m: &'a str,
    pos: &'a [AbstractValue],
    kw: &'a HashMap<String, AbstractValue>,
    kw_raw: &'a HashMap<String, String>,
    imports: &'a HashSet<String>,
}

impl Call<'_> {
    fn named(&self, name: &str) -> bool {
        ends_with_name(self.func, name)
    }

    fn imported(&self, needle: &str) -> bool {
        self.imports.iter().any(|i| i.contains(needle))
    }

    fn kw_raw_has(&self, key: &str, needle_lower: &str) -> bool {
        self.kw_raw
            .get(key)
            .is_some_and(|r| r.to_ascii_lowercase().contains(needle_lower))
    }

    fn kw_tainted(&self, keys: &[&str], mask: u16) -> bool {
        keys.iter()
            .any(|k| self.kw.get(*k).is_some_and(|v| v.is_tainted_for(mask)))
    }

    /// `true` / `false` keyword flag from either the evaluated value or the raw source text.
    fn kw_flag(&self, key: &str) -> Option<bool> {
        if let Some(AbstractValue::ConstBool(b)) = self.kw.get(key) {
            return Some(*b);
        }
        match self.kw_raw.get(key).map(|s| s.trim()) {
            Some("True") => Some(true),
            Some("False") => Some(false),
            _ => None,
        }
    }

    /// Checks positional `idx`; otherwise the first present keyword alias in `kws`. A tainted
    /// keyword-only payload fires `Unconditional` (positional scopes cannot address keywords),
    /// and an untainted one yields `None` (nothing recordable, so nothing is refuted either).
    fn arg_or_kw(&self, sink: Sink, idx: usize, kws: &[&str]) -> Option<FrameworkSinkHit> {
        if self.pos.len() > idx {
            return Some(sink.at(SinkArgScope::Index(idx)));
        }
        let v = kws.iter().find_map(|k| self.kw.get(*k))?;
        v.is_tainted_for(sink.mask)
            .then(|| sink.at(SinkArgScope::Unconditional))
    }

    /// Same as `arg_or_kw` for multi-argument scopes (LDAP base + filter).
    ///
    /// Never refutes based solely on positional arguments when a relevant keyword argument (e.g.
    /// `search_filter=unknown`) is present and not provably safe.
    fn first_n_or_kw(&self, sink: Sink, n: usize, kws: &[&str]) -> Option<FrameworkSinkHit> {
        if self.kw_tainted(kws, sink.mask) {
            return Some(sink.at(SinkArgScope::Unconditional));
        }
        if kws.iter().any(|k| {
            self.kw
                .get(*k)
                .is_some_and(|v| !v.is_provably_safe_for(sink.mask))
        }) {
            return None;
        }
        (!self.pos.is_empty()).then(|| sink.at(SinkArgScope::FirstN(n)))
    }

    /// Checks ALL positional arguments plus any keyword aliases in `kws`.
    fn all_or_kw(&self, sink: Sink, kws: &[&str]) -> Option<FrameworkSinkHit> {
        if self.kw_tainted(kws, sink.mask) {
            return Some(sink.at(SinkArgScope::Unconditional));
        }
        if kws.iter().any(|k| {
            self.kw
                .get(*k)
                .is_some_and(|v| !v.is_provably_safe_for(sink.mask))
        }) {
            return None;
        }
        (!self.pos.is_empty()).then(|| sink.at(SinkArgScope::All))
    }
}

/// Matches a modeled framework/library security sink and returns its CWE metadata plus the exact
/// argument scope to check. `None` means "not a modeled framework sink" (never "safe").
pub(crate) fn match_py_framework_sink(
    func_txt: &str,
    obj_txt: &str,
    mname: &str,
    pos_args: &[AbstractValue],
    kw_args: &HashMap<String, AbstractValue>,
    kw_raw: &HashMap<String, String>,
    imports: &HashSet<String>,
) -> Option<FrameworkSinkHit> {
    let c = Call {
        func: func_txt,
        obj: obj_txt,
        m: mname,
        pos: pos_args,
        kw: kw_args,
        kw_raw,
        imports,
    };
    match_sqli(&c)
        .or_else(|| match_ssti(&c))
        .or_else(|| match_xss(&c))
        .or_else(|| match_redirect(&c))
        .or_else(|| match_path(&c))
        .or_else(|| match_ssrf(&c))
        .or_else(|| match_cmdi(&c))
        .or_else(|| match_deser(&c))
        .or_else(|| match_xxe(&c))
        .or_else(|| match_nosql(&c))
        .or_else(|| match_redis(&c))
        .or_else(|| match_search_engine(&c))
        .or_else(|| match_ldap(&c))
        .or_else(|| match_celery_pickle(&c))
}

/// Raw SQL across ORMs and drivers. Only the SQL template is checked:
/// `session.execute(text("... :id"), {"id": x})` never reaches the bound values.
fn match_sqli(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    match_sql_orm(c).or_else(|| match_sql_driver(c))
}

/// SQLAlchemy / SQLModel, Django ORM, Peewee, Tortoise ORM, PonyORM.
fn match_sql_orm(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if matches!(
        c.func,
        "text"
            | "sqlalchemy.text"
            | "sa.text"
            | "sql.text"
            | "sqlmodel.text"
            | "sqlalchemy.sql.text"
            | "expression.text"
            | "sqlalchemy.sql.expression.text"
    ) || c.named("literal_column")
    {
        return c.arg_or_kw(SQLI, 0, &["text"]);
    }
    if c.named("DDL") && (c.imported("sqlalchemy") || c.func.contains("sqlalchemy")) {
        return c.arg_or_kw(SQLI, 0, &["statement"]);
    }
    if c.named("RawSQL") {
        return c.arg_or_kw(SQLI, 0, &["sql"]);
    }
    // psycopg `sql.SQL(...)` and peewee `SQL(...)` splice their argument verbatim.
    if c.func.ends_with("sql.SQL")
        || (c.func == "SQL" && (c.imported("psycopg") || c.imported("peewee")))
    {
        return c.arg_or_kw(SQLI, 0, &["obj", "sql"]);
    }
    // PonyORM compiles a string query as Python source (`select("p for p in P if ...")`).
    if c.func == "select" && c.imported("pony") {
        return c.arg_or_kw(PONY_CODE, 0, &[]);
    }
    if c.obj.is_empty() {
        return None;
    }
    match c.m {
        "raw" if c.obj.ends_with("objects") || c.imported("peewee") || c.imported("tortoise") => {
            c.arg_or_kw(SQLI, 0, &["raw_query", "sql"])
        }
        "extra" if c.obj.contains("objects") || c.imported("django") => {
            const KWS: &[&str] = &["where", "select", "tables", "order_by"];
            if c.kw_tainted(KWS, CWE_MASK_SQLI) {
                return Some(SQLI.at(SinkArgScope::Unconditional));
            }
            if KWS.iter().any(|k| {
                c.kw.get(*k)
                    .is_some_and(|v| !v.is_provably_safe_for(CWE_MASK_SQLI))
            }) {
                return None;
            }
            if c.pos.is_empty() {
                return None;
            }
            if c.pos.len() <= 2 {
                return Some(SQLI.at(SinkArgScope::All));
            }
            // Positional args: 0=select, 1=where, 2=params (bound), 3=tables, 4=order_by.
            let sql_slots = [0usize, 1, 3, 4];
            if sql_slots
                .iter()
                .filter_map(|&i| c.pos.get(i))
                .any(|v| v.is_tainted_for(CWE_MASK_SQLI))
            {
                return Some(SQLI.at(SinkArgScope::Unconditional));
            }
            if sql_slots
                .iter()
                .filter_map(|&i| c.pos.get(i))
                .any(|v| !v.is_provably_safe_for(CWE_MASK_SQLI))
            {
                return None;
            }
            Some(SQLI.at(SinkArgScope::Index(0)))
        }
        "execute_sql" | "execute_query" | "execute_query_dict" | "execute_script" => {
            c.arg_or_kw(SQLI, 0, &["sql", "query"])
        }
        "select_by_sql" | "get_by_sql" => c.arg_or_kw(SQLI, 0, &["sql"]),
        "select" | "get" | "exists" if c.imported("pony") && is_db_receiver(c.obj) => {
            c.arg_or_kw(SQLI, 0, &["sql"])
        }
        "exec" if c.imported("sqlmodel") => c.arg_or_kw(SQLI, 0, &["statement"]),
        _ => None,
    }
}

/// DB-API drivers (psycopg2/3, PyMySQL, MySQLdb, mysql-connector, sqlite3, aiosqlite, aiomysql,
/// pyodbc, oracledb, Cassandra), asyncpg, encode/databases, ClickHouse, pandas.
fn match_sql_driver(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if matches!(
        c.func,
        "execute_values"
            | "execute_batch"
            | "extras.execute_values"
            | "extras.execute_batch"
            | "psycopg2.extras.execute_values"
            | "psycopg2.extras.execute_batch"
    ) {
        // `execute_values(cur, sql, argslist)`: the SQL template is argument 1.
        return c.arg_or_kw(SQLI, 1, &["sql"]);
    }
    if c.named("SimpleStatement") && c.imported("cassandra") {
        return c.arg_or_kw(SQLI, 0, &["query_string"]);
    }
    if c.obj.is_empty() {
        return None;
    }
    if c.imported("clickhouse")
        && (is_db_receiver(c.obj) || c.obj.to_ascii_lowercase().contains("client"))
    {
        if let Some(hit) = match_clickhouse(c) {
            return Some(hit);
        }
    }
    match c.m {
        "exec_driver_sql" | "executescript" if !is_non_sql_execute_receiver(c.obj) => {
            c.arg_or_kw(SQLI, 0, &["statement", "sql", "query", "operation"])
        }
        "execute" | "executemany"
            if !is_non_sql_execute_receiver(c.obj)
                && (is_sql_execute_receiver(c.obj) || has_sql_db_import(c)) =>
        {
            c.arg_or_kw(SQLI, 0, &["statement", "sql", "query", "operation"])
        }
        "mogrify" | "copy_expert" | "callproc" | "cmd_query" => {
            c.arg_or_kw(SQLI, 0, &["sql", "query", "procname", "operation"])
        }
        "copy" if c.imported("psycopg") && is_db_receiver(c.obj) => {
            c.arg_or_kw(SQLI, 0, &["statement"])
        }
        "query"
            if is_db_receiver(c.obj)
                && contains_any_import(
                    c,
                    &["MySQLdb", "pymysql", "records", "dataset", "_mysql"],
                ) =>
        {
            c.arg_or_kw(SQLI, 0, &["sql", "query"])
        }
        "read_sql" | "read_sql_query" if matches!(c.obj, "pd" | "pandas") => {
            c.arg_or_kw(SQLI, 0, &["sql"])
        }
        "fetch" | "fetchrow" | "fetchval" if c.imported("asyncpg") && is_db_receiver(c.obj) => {
            c.arg_or_kw(SQLI, 0, &["query"])
        }
        "fetch_all" | "fetch_one" | "fetch_val" | "iterate" | "execute_many"
            if c.imported("databases") =>
        {
            c.arg_or_kw(SQLI, 0, &["query"])
        }
        _ => None,
    }
}

/// clickhouse-connect (`query` / `command` / `query_df` ...) and clickhouse-driver.
fn match_clickhouse(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    matches!(
        c.m,
        "query"
            | "command"
            | "query_df"
            | "query_np"
            | "query_arrow"
            | "query_rows"
            | "raw_query"
            | "raw_stream"
            | "query_dataframe"
            | "execute_iter"
    )
    .then(|| c.arg_or_kw(SQLI, 0, &["query", "cmd"]))
    .flatten()
}

fn contains_any_import(c: &Call<'_>, needles: &[&str]) -> bool {
    needles.iter().any(|n| c.imported(n))
}

fn is_db_receiver(obj: &str) -> bool {
    let lower = obj.to_ascii_lowercase();
    contains_any(
        &lower,
        &["conn", "pool", "db", "database", "cur", "session", "engine"],
    )
}

/// Receivers that own a non-SQL `.execute()` (GraphQL schemas, thread/process executors, pools,
/// futures, HTTP/API/cloud clients).
fn is_non_sql_execute_receiver(obj: &str) -> bool {
    let lower = obj.to_ascii_lowercase();
    contains_any(
        &lower,
        &[
            "schema", "graphql", "gql", "executor", "pool", "thread", "future", "worker", "http",
            "request", "api", "s3", "boto", "command", "cmd", "action", "task", "job", "workflow",
            "pipeline",
        ],
    )
}

fn is_sql_execute_receiver(obj: &str) -> bool {
    let lower = obj.to_ascii_lowercase();
    let last = lower.rsplit('.').next().unwrap_or(&lower);
    matches!(last, "cur" | "con" | "tx")
        || last.ends_with("_cur")
        || contains_any(
            &lower,
            &[
                "conn", "db", "database", "cursor", "session", "engine", "sql", "cnx", "txn",
            ],
        )
}

fn has_sql_db_import(c: &Call<'_>) -> bool {
    contains_any_import(
        c,
        &[
            "sqlalchemy",
            "sqlmodel",
            "sqlite3",
            "aiosqlite",
            "psycopg",
            "pymysql",
            "MySQLdb",
            "mysql",
            "aiomysql",
            "asyncpg",
            "pyodbc",
            "oracledb",
            "cx_Oracle",
            "django.db",
            "peewee",
            "tortoise",
            "pony",
            "databases",
            "clickhouse",
            "cassandra",
        ],
    )
}

/// PyMongo / Motor / MongoEngine server-side JavaScript (CWE-94, matching the Stage-2 dataflow
/// CWE set) and MongoEngine `__raw__` operator injection (CWE-943). Filters are only flagged
/// when they carry a JS operator (`$where` / `$function` / `$accumulator`), read from the raw
/// `filter=` / `pipeline=` keyword text or, when the caller supplies it, the raw text of
/// positional argument 0 under the reserved key `"#0"` (never a valid Python keyword).
fn match_nosql(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if !contains_any_import(c, &["pymongo", "motor", "mongoengine", "bson"]) {
        return None;
    }
    if c.named("Code") {
        return c.arg_or_kw(MONGO_JS, 0, &["code"]);
    }
    if c.kw_tainted(&["__raw__"], CWE_MASK_NOSQL) {
        return Some(NOSQL.at(SinkArgScope::Unconditional));
    }
    if c.obj.is_empty() {
        return None;
    }
    match c.m {
        "where" | "exec_js"
            if !contains_any_import(c, &["sqlalchemy", "peewee", "sqlmodel", "pony"]) =>
        {
            c.arg_or_kw(MONGO_JS, 0, &["code"])
        }
        "find"
        | "find_one"
        | "find_one_and_update"
        | "find_one_and_delete"
        | "find_one_and_replace"
        | "count_documents"
        | "delete_one"
        | "delete_many"
        | "update_one"
        | "update_many"
        | "aggregate" => {
            let js = ["filter", "pipeline", "#0"].iter().any(|k| {
                c.kw_raw
                    .get(*k)
                    .is_some_and(|r| contains_any(r, &["$where", "$function", "$accumulator"]))
            });
            js.then(|| c.arg_or_kw(MONGO_JS, 0, &["filter", "pipeline"]))
                .flatten()
        }
        _ => None,
    }
}

/// redis-py: Lua `eval` / `register_script` (CWE-94) and raw `execute_command` (CWE-943).
fn match_redis(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if c.obj.is_empty() || !c.imported("redis") {
        return None;
    }
    match c.m {
        "eval" | "register_script" => c.arg_or_kw(SCRIPT, 0, &["script"]),
        "execute_command" => c.arg_or_kw(NOSQL, 0, &[]),
        _ => None,
    }
}

/// Elasticsearch / OpenSearch: Lucene `q=` query strings (CWE-943), inline scripts (CWE-94)
/// and the SQL endpoint (CWE-89). Structured DSL bodies are not flagged.
fn match_search_engine(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if c.obj.is_empty() || !contains_any_import(c, &["elasticsearch", "opensearch"]) {
        return None;
    }
    if c.obj.ends_with(".sql") && matches!(c.m, "query" | "translate") {
        return c
            .kw_tainted(&["query", "body"], CWE_MASK_SQLI)
            .then(|| SQLI.at(SinkArgScope::Unconditional));
    }
    if !matches!(
        c.m,
        "search" | "count" | "delete_by_query" | "update_by_query" | "msearch" | "update"
    ) {
        return None;
    }
    if c.kw_tainted(&["q"], CWE_MASK_NOSQL) {
        return Some(NOSQL.at(SinkArgScope::Unconditional));
    }
    c.kw_tainted(&["script"], CWE_MASK_CODE)
        .then(|| SCRIPT.at(SinkArgScope::Unconditional))
}

/// Celery / Kombu configured to accept pickle (CWE-502): any broker message becomes code.
fn match_celery_pickle(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if !c.imported("celery") && !c.imported("kombu") {
        return None;
    }
    let pickle = [
        "task_serializer",
        "result_serializer",
        "accept_content",
        "serializer",
        "CELERY_TASK_SERIALIZER",
        "CELERY_ACCEPT_CONTENT",
    ]
    .iter()
    .any(|k| c.kw_raw_has(k, "pickle"));
    pickle.then(|| CELERY_PICKLE.at(SinkArgScope::Unconditional))
}

/// Jinja2 / Mako / Django / Bottle templates compiled from attacker-controlled source.
fn match_ssti(c: &Call<'_>) -> Option<FrameworkSinkHit> {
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
        return c.arg_or_kw(SSTI, 0, &["source", "text", "template_string"]);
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

/// Raw HTML responses and safe-string markers (Django, Flask, Starlette, aiohttp, Sanic, Tornado).
fn match_xss(c: &Call<'_>) -> Option<FrameworkSinkHit> {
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
    if last == "HTMLResponse" {
        return c.arg_or_kw(XSS, 0, &["content"]);
    }
    if last == "Response" {
        return match_generic_response(c);
    }
    if matches!(c.func, "response.html" | "sanic.response.html")
        || (c.func == "html" && c.imported("sanic"))
    {
        return c.arg_or_kw(XSS, 0, &["body"]);
    }
    if c.obj == "self" && matches!(c.m, "write" | "finish") && c.imported("tornado") {
        return (!c.pos.is_empty()).then(|| XSS.at(SinkArgScope::Index(0)));
    }
    None
}

/// `true` when a content-type keyword is present and is not HTML (JSON, text/plain, ...).
fn declares_non_html(c: &Call<'_>, keys: &[&str]) -> bool {
    keys.iter().any(|k| c.kw_raw.contains_key(*k)) && !keys.iter().any(|k| c.kw_raw_has(k, "html"))
}

/// `Response(...)`: aiohttp `web.Response` is XSS only with an HTML content type; DRF `Response`
/// is JSON; Flask / Werkzeug / Starlette / Pyramid / Litestar default to an HTML-capable body.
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
    c.arg_or_kw(XSS, 0, &["response", "content", "body"])
}

/// Framework redirect builders (CWE-601).
fn match_redirect(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    match last_name(c.func) {
        "redirect" => c.arg_or_kw(REDIRECT, 0, &["to", "url", "location"]),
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
        "Redirect" if c.imported("litestar") || c.func.contains("litestar") => {
            c.arg_or_kw(REDIRECT, 0, &["path"])
        }
        _ => None,
    }
}

/// Framework file-serving APIs (CWE-22).
///
/// Flask `send_from_directory(directory, path)` and Bottle `static_file(filename, root)` confine
/// the file name to the directory internally, so only the directory/root argument is checked.
fn match_path(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    match last_name(c.func) {
        "send_file" => c.arg_or_kw(PATH, 0, &["path_or_file", "filename_or_fp"]),
        "send_from_directory" => c.arg_or_kw(PATH, 0, &["directory"]),
        "FileResponse" => c.arg_or_kw(PATH, 0, &["path"]),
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
                || (c.obj.is_empty() && c.imported("sanic")) =>
        {
            c.arg_or_kw(PATH, 0, &["location"])
        }
        "open" if c.obj == "aiofiles" => c.arg_or_kw(PATH, 0, &["file"]),
        "File" if c.imported("litestar") => c.arg_or_kw(PATH, 0, &["path"]),
        _ => None,
    }
}

/// Outbound HTTP clients (CWE-918). Suppresses fixed-host URLs (`"https://api.x/users/" + id`)
/// to avoid augmentation FPs (SSRF has mask 0, so suppression never refutes Stage-1 findings).
fn ssrf_arg_or_kw(c: &Call<'_>, idx: usize, kws: &[&str]) -> Option<FrameworkSinkHit> {
    if c.pos.len() > idx {
        let (raw_key, fixed_key) = match idx {
            0 => ("#0", "#fixed_host_0"),
            1 => ("#1", "#fixed_host_1"),
            _ => ("", ""),
        };
        if !fixed_key.is_empty() && c.kw_raw.contains_key(fixed_key) {
            return None;
        }
        if !raw_key.is_empty()
            && c.kw_raw
                .get(raw_key)
                .is_some_and(|r| is_fixed_host_url_expr(r))
        {
            return None;
        }
        return Some(SSRF.at(SinkArgScope::Index(idx)));
    }
    if c.kw_raw.contains_key("#fixed_host_url")
        || kws
            .iter()
            .any(|k| c.kw_raw.get(*k).is_some_and(|r| is_fixed_host_url_expr(r)))
    {
        return None;
    }
    let v = kws.iter().find_map(|k| c.kw.get(*k))?;
    v.is_tainted_for(SSRF.mask)
        .then(|| SSRF.at(SinkArgScope::Unconditional))
}

/// Outbound HTTP clients (CWE-918).
fn match_ssrf(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    let verb = matches!(
        c.m,
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options"
    );
    let generic = matches!(c.m, "request" | "stream");
    if c.obj.contains("PoolManager") || (c.obj == "http" && c.imported("urllib3")) {
        return matches!(c.m, "request" | "urlopen" | "request_encode_url")
            .then(|| ssrf_arg_or_kw(c, 1, &["url"]))
            .flatten();
    }
    if matches!(c.obj, "requests" | "httpx" | "aiohttp" | "requests.api") || is_http_client_obj(c) {
        if verb {
            return ssrf_arg_or_kw(c, 0, &["url"]);
        }
        if generic {
            return ssrf_arg_or_kw(c, 1, &["url"]);
        }
        return None;
    }
    if c.named("urlopen") {
        return ssrf_arg_or_kw(c, 0, &["url"]);
    }
    if matches!(
        c.func,
        "urllib.request.Request" | "urllib2.Request" | "request.Request"
    ) {
        return ssrf_arg_or_kw(c, 0, &["url"]);
    }
    None
}

/// `aiohttp.ClientSession()`, `httpx.AsyncClient()`, `requests.Session()` receivers, or a
/// `session` / `client` variable in a module importing an HTTP client library.
fn is_http_client_obj(c: &Call<'_>) -> bool {
    if contains_any(
        c.obj,
        &[
            "ClientSession",
            "AsyncClient",
            "httpx.Client",
            "requests.Session",
            "requests.session",
        ],
    ) {
        return true;
    }
    let lower = c.obj.to_ascii_lowercase();
    let named = lower.ends_with("session")
        || matches!(
            lower.as_str(),
            "client" | "http_client" | "async_client" | "httpx_client"
        );
    // A bare `client` in a module that also talks to a datastore is that datastore's client.
    if lower == "client"
        && contains_any_import(c, &["redis", "pymongo", "elasticsearch", "clickhouse"])
    {
        return false;
    }
    named && contains_any_import(c, &["requests", "httpx", "aiohttp"])
}

/// Remote / async / pty command execution (CWE-78).
fn match_cmdi(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if c.m == "exec_command" && !c.obj.is_empty() {
        return c.arg_or_kw(CMDI, 0, &["command"]);
    }
    if matches!(
        c.func,
        "asyncio.create_subprocess_exec"
            | "create_subprocess_exec"
            | "pexpect.spawn"
            | "pexpect.spawnu"
            | "pexpect.run"
            | "pexpect.runu"
            | "popen_spawn.PopenSpawn"
            | "pexpect.popen_spawn.PopenSpawn"
    ) {
        return c.all_or_kw(CMDI, &["program", "cmd", "command", "args"]);
    }
    if matches!(
        c.func,
        "asyncio.create_subprocess_shell"
            | "create_subprocess_shell"
            | "subprocess.getstatusoutput"
            | "commands.getoutput"
            | "commands.getstatusoutput"
    ) {
        return c.all_or_kw(CMDI, &["cmd", "command"]);
    }
    if c.m == "subprocess_exec" && !c.obj.is_empty() {
        return c.all_or_kw(CMDI, &["program", "cmd", "args"]);
    }
    if c.m == "subprocess_shell" && !c.obj.is_empty() {
        return c.arg_or_kw(CMDI, 1, &["cmd"]);
    }
    if matches!(c.m, "run" | "sudo" | "local")
        && !c.obj.is_empty()
        && !matches!(c.obj, "subprocess" | "asyncio" | "loop" | "app" | "uvicorn")
        && c.imported("fabric")
    {
        return c.arg_or_kw(CMDI, 0, &["command"]);
    }
    None
}

/// Unsafe deserializers (CWE-502).
fn match_deser(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    const DATA_KWS: &[&str] = &[
        "data",
        "file",
        "filename",
        "s",
        "string",
        "stream",
        "filepath_or_buffer",
    ];
    match c.func {
        "pickle.loads"
        | "pickle.load"
        | "pickle.Unpickler"
        | "_pickle.loads"
        | "_pickle.load"
        | "cPickle.loads"
        | "cPickle.load"
        | "dill.loads"
        | "dill.load"
        | "cloudpickle.loads"
        | "cloudpickle.load"
        | "marshal.loads"
        | "marshal.load"
        | "jsonpickle.decode"
        | "shelve.open"
        | "joblib.load"
        | "pd.read_pickle"
        | "pandas.read_pickle"
        | "yaml.unsafe_load"
        | "yaml.unsafe_load_all" => c.arg_or_kw(DESER, 0, DATA_KWS),
        "yaml.load" | "yaml.load_all" => {
            if let Some(raw) = c.kw_raw.get("Loader") {
                if contains_any(raw, &["SafeLoader", "BaseLoader"]) {
                    return None;
                }
                return c.arg_or_kw(DESER, 0, &["stream"]);
            }
            // A positional loader cannot be resolved from evaluated values; stay unmodeled.
            if c.pos.len() >= 2 {
                return None;
            }
            c.arg_or_kw(DESER, 0, &["stream"])
        }
        "np.load" | "numpy.load" if c.kw_flag("allow_pickle") == Some(true) => {
            c.arg_or_kw(DESER, 0, &["file"])
        }
        "torch.load" if c.kw_flag("weights_only") == Some(false) => c.arg_or_kw(DESER, 0, &["f"]),
        _ => None,
    }
}

/// lxml parsers (CWE-611). Stdlib `xml.etree` / `ElementTree` and `defusedxml` never match, and
/// an explicit parser argument is left to the caller's hardened-parser tracking.
fn match_xxe(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if !matches!(
        c.m,
        "fromstring" | "parse" | "XML" | "iterparse" | "XMLID" | "fromstringlist"
    ) {
        return None;
    }
    if c.obj.starts_with("xml.")
        || contains_any(c.obj, &["ElementTree", "defused", "cElementTree"])
        || c.obj == "ET"
    {
        return None;
    }
    let seg = last_name(c.obj);
    let lxml = c.obj.contains("lxml")
        || (matches!(seg, "etree" | "objectify")
            && c.imports
                .iter()
                .any(|i| i.contains("lxml") && i.contains(seg)));
    if !lxml || c.pos.len() >= 2 || c.kw.contains_key("parser") {
        return None;
    }
    (!c.pos.is_empty()).then(|| XXE.at(SinkArgScope::Index(0)))
}

/// python-ldap (`search_s` family: base, scope, filter) and ldap3 (`search`: base, filter).
fn match_ldap(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if c.obj.is_empty() || matches!(c.obj, "re" | "regex") {
        return None;
    }
    match c.m {
        "search_s" | "search_st" | "search_ext_s" | "search_ext" => {
            c.first_n_or_kw(LDAPI, 3, &["filterstr", "base"])
        }
        "search" => {
            let lower = c.obj.to_ascii_lowercase();
            if !(lower.contains("conn") || lower.contains("ldap")) {
                return None;
            }
            if c.imported("ldap3") {
                c.first_n_or_kw(LDAPI, 2, &["search_filter", "search_base"])
            } else if c.imported("ldap") {
                c.first_n_or_kw(LDAPI, 3, &["filterstr", "base"])
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Fast prefilter: true when `src` may contain any modeled framework sink.
pub(crate) fn might_contain_py_framework_sink(src: &str) -> bool {
    const TOKENS: &[&str] = &[
        "execute",
        "text(",
        "literal_column",
        "RawSQL",
        ".raw(",
        ".extra(",
        "read_sql",
        "fetch",
        "HttpResponse",
        "mark_safe",
        "format_html",
        "SafeString",
        "Markup",
        "make_response",
        "Response(",
        "render_template_string",
        "Template",
        "from_string",
        "template(",
        "redirect",
        "Redirect",
        "HTTPFound",
        "HTTPMoved",
        "HTTPSeeOther",
        "send_file",
        "send_from_directory",
        "static_file",
        "file(",
        "File(",
        "aiofiles",
        "html(",
        "self.write",
        "self.finish",
        "requests",
        "httpx",
        "urlopen",
        "urllib",
        "aiohttp",
        "ClientSession",
        "PoolManager",
        "exec_command",
        "create_subprocess",
        "subprocess_shell",
        "pexpect",
        "fabric",
        "getstatusoutput",
        "getoutput",
        "pickle",
        "marshal",
        "shelve",
        "jsonpickle",
        "joblib",
        "yaml.",
        "np.load",
        "numpy.load",
        "torch.load",
        "lxml",
        "ldap",
        "SQL(",
        "execute_values",
        "execute_batch",
        "mogrify",
        "copy_expert",
        "callproc",
        "cmd_query",
        "_by_sql",
        "select(",
        ".exec(",
        ".query(",
        ".command(",
        "query_df",
        "DDL(",
        "SimpleStatement",
        "$where",
        "$function",
        "$accumulator",
        ".where(",
        "exec_js",
        "Code(",
        "__raw__",
        "redis",
        ".eval(",
        "register_script",
        "elasticsearch",
        "opensearch",
        "serializer",
        "accept_content",
    ];
    contains_any(src, TOKENS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn san(func_txt: &str, mname: &str) -> Option<u16> {
        py_framework_sanitizer_mask(func_txt, mname, &HashSet::new())
    }

    fn t() -> AbstractValue {
        AbstractValue::Tainted
    }

    fn c(s: &str) -> AbstractValue {
        AbstractValue::ConstStr(s.to_owned())
    }

    /// Splits `func` into receiver + method like the evaluator does for attribute callees.
    fn split(func: &str) -> (&str, &str) {
        match func.rsplit_once('.') {
            Some((o, m)) => (o, m),
            None => ("", func),
        }
    }

    fn sink_full(
        func: &str,
        pos: Vec<AbstractValue>,
        kws: &[(&str, AbstractValue, &str)],
        imports: &[&str],
    ) -> Option<FrameworkSinkHit> {
        let (obj, m) = split(func);
        let kw: HashMap<String, AbstractValue> = kws
            .iter()
            .map(|(k, v, _)| ((*k).to_owned(), v.clone()))
            .collect();
        let raw: HashMap<String, String> = kws
            .iter()
            .map(|(k, _, r)| ((*k).to_owned(), (*r).to_owned()))
            .collect();
        let imp: HashSet<String> = imports.iter().map(|s| (*s).to_owned()).collect();
        match_py_framework_sink(func, obj, m, &pos, &kw, &raw, &imp)
    }

    fn sink(func: &str, pos: Vec<AbstractValue>) -> Option<FrameworkSinkHit> {
        sink_full(func, pos, &[], &[])
    }

    fn cwe(h: Option<FrameworkSinkHit>) -> Option<&'static str> {
        h.map(|h| h.cwe)
    }

    /// Mirrors the evaluator: the hit fires iff a relevant argument is tainted for the mask.
    fn fires(h: Option<FrameworkSinkHit>, pos: &[AbstractValue]) -> bool {
        h.is_some_and(|h| {
            h.scope == SinkArgScope::Unconditional
                || h.relevant_args(None, pos)
                    .iter()
                    .any(|v| v.is_tainted_for(h.mask))
        })
    }

    fn src(func: &str) -> bool {
        let (obj, m) = split(func);
        is_py_framework_source_call(func, obj, m)
    }

    // ---- Route decorators ------------------------------------------------------------------

    #[test]
    fn route_decorators_cover_all_frameworks() {
        for d in [
            "@app.route('/x', methods=['GET'])",
            "@bp.route(\"/y\")",
            "@app.get('/items/{id}')",
            "@router.post('/')",
            "@router.patch('/p')",
            "@app.api_route('/a', methods=['GET'])",
            "@api_view(['GET', 'POST'])",
            "@csrf_exempt",
            "@require_http_methods(['GET'])",
            "@login_required",
            "@routes.get('/aio')",
            "@route('/hello')",
            "@get('/bottle')",
            "@post(path='/litestar')",
            "@view_config(route_name='home', renderer='json')",
            "@cherrypy.expose",
            "@action(detail=True, methods=['post'])",
            "@csrf.exempt",
        ] {
            assert!(is_py_route_decorator(d), "{d}");
        }
    }

    #[test]
    fn non_route_decorators_are_rejected() {
        for d in [
            "@property",
            "@staticmethod",
            "@functools.lru_cache(maxsize=None)",
            "@patch('pkg.mod.attr')",
            "@mock.patch('pkg.mod.attr')",
            "@patch.object(Foo, 'bar')",
            "@pytest.mark.parametrize('a', [1])",
            "@app.task",
            "@celery.task(bind=True)",
            "@dataclass",
        ] {
            assert!(!is_py_route_decorator(d), "{d}");
        }
    }

    #[test]
    fn route_decorator_scan_stops_at_def_and_handles_multiline_args() {
        let full = "@app.route(\n    '/x',\n    methods=['POST'],\n)\ndef view():\n    return 1\n";
        assert!(is_py_route_decorator(full));
        let nested = "@dataclass\nclass A:\n    @app.get('/inner')\n    def f(self): pass\n";
        assert!(!is_py_route_decorator(nested));
    }

    // ---- Annotated params ------------------------------------------------------------------

    #[test]
    fn fastapi_litestar_ninja_param_markers_are_sources() {
        for p in [
            "q: str = Query(None)",
            "q: Optional[str] = fastapi.Query(default=None, max_length=50)",
            "item_id: int = Path(..., title='The ID')",
            "item_id: Annotated[int, Path(title='id')]",
            "user_agent: Annotated[str | None, Header()] = None",
            "session: str = Cookie(None)",
            "username: str = Form(...)",
            "item: Item = Body(embed=True)",
            "upload: UploadFile = File(...)",
            "upload: UploadFile",
            "q: Query[int]",
            "limit: int = Parameter(query='limit')",
            "*args: str = Query(None)",
        ] {
            assert!(is_py_annotated_source_param(p), "{p}");
        }
    }

    #[test]
    fn plain_and_pathlib_params_are_not_sources() {
        for p in [
            "self",
            "request",
            "request: Request",
            "x: int",
            "x: int = 5",
            "base: Path = Path('/srv/data')",
            "base: Path = Path(BASE_DIR)",
            "db: Session = Depends(get_db)",
            "q: MyQuery = MyQuery()",
            "client: BigQueryClient",
        ] {
            assert!(!is_py_annotated_source_param(p), "{p}");
        }
    }

    // ---- Sources ---------------------------------------------------------------------------

    #[test]
    fn request_attributes_across_frameworks_are_sources() {
        for a in [
            "request.GET",
            "request.POST",
            "request.COOKIES",
            "request.META",
            "request.FILES",
            "request.body",
            "request.headers",
            "request.args",
            "request.form",
            "request.values",
            "request.json",
            "request.data",
            "request.files",
            "flask.request.args",
            "request.query_params",
            "request.path_params",
            "self.request.arguments",
            "self.request.body",
            "request.query",
            "request.match_info",
            "request.forms",
            "request.params",
            "bottle.request.query",
            "request.matchdict",
            "request.json_body",
            "req.media",
            "req.params",
            "cherrypy.request.params",
        ] {
            assert!(is_py_framework_source_attr(a), "{a}");
        }
    }

    #[test]
    fn environment_argv_and_server_state_are_never_sources() {
        for a in [
            "os.environ",
            "sys.argv",
            "settings.SECRET_KEY",
            "request.user",
            "request.method",
            "request.session",
            "request.app",
            "urllib.request.urlopen",
            "args",
        ] {
            assert!(!is_py_framework_source_attr(a), "{a}");
        }
        for f in ["os.environ.get", "os.getenv", "sys.argv.pop", "environ.get"] {
            assert!(!src(f), "{f}");
        }
    }

    #[test]
    fn request_accessor_calls_are_sources() {
        for f in [
            "request.args.get",
            "request.GET.get",
            "request.POST.getlist",
            "request.headers.get",
            "request.META.get",
            "request.query_params.get",
            "request.get_json",
            "request.get_data",
            "request.json",
            "request.text",
            "request.post",
            "request.form",
            "request.body",
            "request.get_full_path",
            "self.get_argument",
            "self.get_query_argument",
            "self.get_body_argument",
            "self.get_arguments",
            "self.get_cookie",
            "request.query.getunicode",
            "request.forms.get",
            "request.params.get",
            "request.matchdict.get",
            "req.get_param",
            "req.get_header",
            "self.request.get",
        ] {
            assert!(src(f), "{f}");
        }
        assert!(!src("requests.get"));
        assert!(!src("cache.get"));
        assert!(!src("request.user.get_username"));
    }

    // ---- 1. Django ---------------------------------------------------------------------------

    #[test]
    fn django_sinks() {
        assert_eq!(cwe(sink("RawSQL", vec![t(), t()])), Some("CWE-89"));
        let raw = sink(
            "User.objects.raw",
            vec![c("SELECT * FROM u WHERE id=%s"), t()],
        );
        assert_eq!(cwe(raw), Some("CWE-89"));
        assert!(!fires(raw, &[c("SELECT * FROM u WHERE id=%s"), t()]));
        assert!(fires(raw, &[t()]));
        let extra = sink_full(
            "User.objects.extra",
            vec![],
            &[("where", t(), "[\"name='%s'\" % q]")],
            &[],
        );
        assert_eq!(extra.map(|h| h.scope), Some(SinkArgScope::Unconditional));
        let extra_safe = sink_full(
            "qs.extra",
            vec![],
            &[("where", c("a=1"), "['a=1']")],
            &["from django.db import models"],
        );
        assert!(extra_safe.is_none());
        assert_eq!(cwe(sink("HttpResponse", vec![t()])), Some("CWE-79"));
        assert_eq!(
            cwe(sink("django.http.HttpResponse", vec![t()])),
            Some("CWE-79")
        );
        assert_eq!(cwe(sink("mark_safe", vec![t()])), Some("CWE-79"));
        let json_resp = sink_full(
            "HttpResponse",
            vec![t()],
            &[(
                "content_type",
                c("application/json"),
                "\"application/json\"",
            )],
            &[],
        );
        assert!(json_resp.is_none());
        assert_eq!(
            cwe(sink("HttpResponseRedirect", vec![t()])),
            Some("CWE-601")
        );
        assert_eq!(
            cwe(sink("django.shortcuts.redirect", vec![t()])),
            Some("CWE-601")
        );
        assert_eq!(cwe(sink("FileResponse", vec![t()])), Some("CWE-22"));
        assert!(sink("render", vec![t(), c("t.html"), t()]).is_none());
        assert!(sink("JsonResponse", vec![t()]).is_none());
        assert!(is_py_safe_response_call("render"));
        assert!(is_py_safe_response_call("django.shortcuts.render"));
        assert!(is_py_safe_response_call("JsonResponse"));
        assert!(!is_py_safe_response_call("HttpResponse"));
        assert_eq!(
            san("django.utils.html.escape", "escape"),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(san("conditional_escape", "conditional_escape"), None);
        let dj_imp: HashSet<String> = ["from django.utils.html import conditional_escape".into()]
            .into_iter()
            .collect();
        assert_eq!(
            py_framework_sanitizer_mask("conditional_escape", "conditional_escape", &dj_imp),
            Some(CWE_MASK_XSS)
        );
    }

    #[test]
    fn django_middleware_pass_through_is_never_xss() {
        assert!(is_py_safe_response_call("self.get_response"));
        assert!(sink("self.get_response", vec![t()]).is_none());
    }

    // ---- 2. Flask / Werkzeug -----------------------------------------------------------------

    #[test]
    fn flask_sinks() {
        assert_eq!(
            cwe(sink("render_template_string", vec![t()])),
            Some("CWE-94")
        );
        assert_eq!(
            cwe(sink("flask.render_template_string", vec![t()])),
            Some("CWE-94")
        );
        assert_eq!(cwe(sink("make_response", vec![t()])), Some("CWE-79"));
        assert_eq!(cwe(sink("Markup", vec![t()])), Some("CWE-79"));
        assert_eq!(cwe(sink("markupsafe.Markup", vec![t()])), Some("CWE-79"));
        assert_eq!(
            cwe(sink_full(
                "Response",
                vec![t()],
                &[],
                &["from flask import Flask, Response"]
            )),
            Some("CWE-79")
        );
        let flask_json = sink_full(
            "Response",
            vec![t()],
            &[("mimetype", c("application/json"), "'application/json'")],
            &["from flask import Response"],
        );
        assert!(flask_json.is_none());
        assert_eq!(cwe(sink("send_file", vec![t()])), Some("CWE-22"));
        let sfd = sink("send_from_directory", vec![c("/srv/uploads"), t()]);
        assert_eq!(cwe(sfd), Some("CWE-22"));
        // The file name is confined by Flask's internal safe_join; only the directory is checked.
        assert!(!fires(sfd, &[c("/srv/uploads"), t()]));
        assert!(fires(sfd, &[t(), c("a.txt")]));
        assert_eq!(cwe(sink("redirect", vec![t()])), Some("CWE-601"));
        assert_eq!(cwe(sink("flask.redirect", vec![t()])), Some("CWE-601"));
        assert!(sink("render_template", vec![c("a.html"), t()]).is_none());
        assert!(sink("jsonify", vec![t()]).is_none());
        assert!(is_py_safe_response_call("render_template"));
        assert!(is_py_safe_response_call("flask.jsonify"));
        assert!(!is_py_safe_response_call("render_template_string"));
        assert!(!is_py_safe_response_call("make_response"));
        assert_eq!(san("secure_filename", "secure_filename"), None);
        let flask_imp: HashSet<String> = [
            "from werkzeug.utils import secure_filename".into(),
            "from flask import url_for".into(),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            py_framework_sanitizer_mask("secure_filename", "secure_filename", &flask_imp),
            Some(CWE_MASK_PATH)
        );
        assert_eq!(
            san("werkzeug.utils.secure_filename", "secure_filename"),
            Some(CWE_MASK_PATH)
        );
        assert_eq!(san("markupsafe.escape", "escape"), Some(CWE_MASK_XSS));
        assert_eq!(san("url_for", "url_for"), None);
        assert_eq!(
            py_framework_sanitizer_mask("url_for", "url_for", &flask_imp),
            Some(CWE_MASK_REDIRECT)
        );
    }

    // ---- 3. FastAPI / Starlette --------------------------------------------------------------

    #[test]
    fn fastapi_starlette_sinks() {
        assert_eq!(cwe(sink("HTMLResponse", vec![t()])), Some("CWE-79"));
        let kw_html = sink_full("HTMLResponse", vec![], &[("content", t(), "body")], &[]);
        assert_eq!(kw_html.map(|h| h.scope), Some(SinkArgScope::Unconditional));
        assert!(sink_full(
            "HTMLResponse",
            vec![],
            &[("content", c("<p>hi</p>"), "'<p>hi</p>'")],
            &[]
        )
        .is_none());
        assert_eq!(cwe(sink("RedirectResponse", vec![t()])), Some("CWE-601"));
        assert_eq!(
            cwe(sink_full(
                "RedirectResponse",
                vec![],
                &[("url", t(), "next_url")],
                &[]
            )),
            Some("CWE-601")
        );
        assert_eq!(
            cwe(sink("starlette.responses.FileResponse", vec![t()])),
            Some("CWE-22")
        );
        assert!(sink("JSONResponse", vec![t()]).is_none());
        assert!(sink("PlainTextResponse", vec![t()]).is_none());
        assert!(is_py_safe_response_call("JSONResponse"));
        assert!(is_py_safe_response_call("PlainTextResponse"));
        assert!(is_py_safe_response_call("templates.TemplateResponse"));
        let starlette_json = sink_full(
            "Response",
            vec![t()],
            &[("media_type", c("application/json"), "\"application/json\"")],
            &["from starlette.responses import Response"],
        );
        assert!(starlette_json.is_none());
        let starlette_html = sink_full(
            "Response",
            vec![t()],
            &[("media_type", c("text/html"), "\"text/html\"")],
            &["from fastapi import Response"],
        );
        assert_eq!(cwe(starlette_html), Some("CWE-79"));
    }

    // ---- 4. SQLAlchemy -----------------------------------------------------------------------

    #[test]
    fn sqlalchemy_text_and_execute_check_only_sql_template() {
        assert_eq!(cwe(sink("text", vec![t()])), Some("CWE-89"));
        assert_eq!(cwe(sink("sqlalchemy.text", vec![t()])), Some("CWE-89"));
        assert_eq!(cwe(sink("sa.literal_column", vec![t()])), Some("CWE-89"));
        assert!(!fires(sink("text", vec![c("SELECT 1")]), &[c("SELECT 1")]));
        for f in [
            "session.execute",
            "engine.execute",
            "conn.execute",
            "db.session.execute",
        ] {
            let args = vec![c("SELECT * FROM u WHERE id=:id"), t()];
            let h = sink(f, args.clone());
            assert_eq!(cwe(h), Some("CWE-89"), "{f}");
            assert_eq!(h.map(|h| h.scope), Some(SinkArgScope::Index(0)));
            // Parameterized `session.execute(text("... :id"), {"id": x})` never fires.
            assert!(!fires(h, &args), "{f}");
            assert!(fires(h, &[t()]), "{f}");
        }
        assert!(sink("executor.execute", vec![t()]).is_none());
        // aiohttp `await request.text()` is a source, never `sqlalchemy.text`.
        assert!(sink("request.text", vec![]).is_none());
        assert_eq!(san("sql.Identifier", "Identifier"), Some(CWE_MASK_SQLI));
    }

    #[test]
    fn other_sql_drivers() {
        assert_eq!(cwe(sink("db.execute_sql", vec![t()])), Some("CWE-89"));
        assert_eq!(cwe(sink("pd.read_sql", vec![t(), t()])), Some("CWE-89"));
        assert_eq!(
            cwe(sink_full("conn.fetch", vec![t()], &[], &["import asyncpg"])),
            Some("CWE-89")
        );
        assert!(sink("api.fetch", vec![t()]).is_none());
        assert_eq!(
            cwe(sink_full(
                "Person.raw",
                vec![t()],
                &[],
                &["from peewee import *"]
            )),
            Some("CWE-89")
        );
    }

    // ---- 5. Django REST Framework ------------------------------------------------------------

    #[test]
    fn drf_response_is_json_safe() {
        let drf = ["from rest_framework.response import Response"];
        assert!(sink_full("Response", vec![t()], &[], &drf).is_none());
        assert!(sink("rest_framework.response.Response", vec![t()]).is_none());
        assert!(is_py_safe_response_call("Response"));
        assert!(src("request.query_params.get"));
        assert!(is_py_framework_source_attr("request.data"));
        assert!(is_py_route_decorator("@api_view(['GET'])"));
    }

    // ---- 6. Tornado --------------------------------------------------------------------------

    #[test]
    fn tornado_sinks_and_sanitizer() {
        let tornado = ["import tornado.web"];
        assert_eq!(
            cwe(sink_full("self.write", vec![t()], &[], &tornado)),
            Some("CWE-79")
        );
        assert_eq!(
            cwe(sink_full("self.finish", vec![t()], &[], &tornado)),
            Some("CWE-79")
        );
        // A non-Tornado `self.write` (file wrapper) is not modeled.
        assert!(sink("self.write", vec![t()]).is_none());
        assert_eq!(cwe(sink("self.redirect", vec![t()])), Some("CWE-601"));
        assert!(is_py_safe_response_call("self.render"));
        assert_eq!(
            san("tornado.escape.xhtml_escape", "xhtml_escape"),
            Some(CWE_MASK_XSS)
        );
    }

    // ---- 7. aiohttp --------------------------------------------------------------------------

    #[test]
    fn aiohttp_response_is_xss_only_for_html() {
        let plain = sink_full(
            "web.Response",
            vec![],
            &[("text", t(), "name")],
            &["from aiohttp import web"],
        );
        assert!(plain.is_none());
        let html = sink_full(
            "web.Response",
            vec![],
            &[
                ("text", t(), "body"),
                ("content_type", c("text/html"), "'text/html'"),
            ],
            &["from aiohttp import web"],
        );
        assert_eq!(cwe(html), Some("CWE-79"));
        assert_eq!(html.map(|h| h.scope), Some(SinkArgScope::Unconditional));
        let html_safe = sink_full(
            "web.Response",
            vec![],
            &[
                ("text", c("<p>ok</p>"), "'<p>ok</p>'"),
                ("content_type", c("text/html"), "'text/html'"),
            ],
            &[],
        );
        assert!(html_safe.is_none());
        assert_eq!(cwe(sink("web.HTTPFound", vec![t()])), Some("CWE-601"));
        assert_eq!(
            cwe(sink("web.HTTPMovedPermanently", vec![t()])),
            Some("CWE-601")
        );
        assert_eq!(cwe(sink("web.FileResponse", vec![t()])), Some("CWE-22"));
        assert!(sink("web.json_response", vec![t()]).is_none());
        assert!(is_py_safe_response_call("web.json_response"));
    }

    #[test]
    fn aiohttp_and_http_clients_ssrf() {
        let aio = ["import aiohttp"];
        assert_eq!(
            cwe(sink_full("session.get", vec![t()], &[], &aio)),
            Some("CWE-918")
        );
        assert_eq!(
            cwe(sink_full("session.post", vec![t()], &[], &aio)),
            Some("CWE-918")
        );
        let req = sink_full("session.request", vec![c("GET"), t()], &[], &aio);
        assert_eq!(req.map(|h| h.scope), Some(SinkArgScope::Index(1)));
        assert_eq!(
            cwe(sink("aiohttp.ClientSession().get", vec![t()])),
            Some("CWE-918")
        );
        // A Flask `session.get(key)` without any HTTP client import is not SSRF.
        assert!(sink_full(
            "session.get",
            vec![t()],
            &[],
            &["from flask import session"]
        )
        .is_none());
        assert!(sink("cache.get", vec![t()]).is_none());
    }

    // ---- 8. Bottle ---------------------------------------------------------------------------

    #[test]
    fn bottle_sinks() {
        let bottle = ["from bottle import route, template, static_file, redirect"];
        assert_eq!(
            cwe(sink_full("template", vec![t()], &[], &bottle)),
            Some("CWE-94")
        );
        // Keyword context values are auto-escaped; only the template source is checked.
        let ctx = sink_full(
            "template",
            vec![c("hello {{name}}")],
            &[("name", t(), "n")],
            &bottle,
        );
        assert!(!fires(ctx, &[c("hello {{name}}")]));
        assert!(sink("template", vec![t()]).is_none());
        assert_eq!(
            cwe(sink_full("redirect", vec![t()], &[], &bottle)),
            Some("CWE-601")
        );
        let sf = sink_full(
            "static_file",
            vec![t()],
            &[("root", c("/srv/static"), "'/srv/static'")],
            &bottle,
        );
        assert!(sf.is_none());
        let sf_root = sink_full(
            "static_file",
            vec![c("a.css")],
            &[("root", t(), "user_root")],
            &bottle,
        );
        assert_eq!(cwe(sf_root), Some("CWE-22"));
        assert!(is_py_route_decorator("@get('/hello/<name>')"));
        assert!(is_py_framework_source_attr("request.forms"));
    }

    // ---- 9. Pyramid --------------------------------------------------------------------------

    #[test]
    fn pyramid_sinks() {
        assert!(is_py_route_decorator("@view_config(route_name='home')"));
        assert!(is_py_framework_source_attr("request.matchdict"));
        assert_eq!(cwe(sink("HTTPFound", vec![t()])), Some("CWE-601"));
        let kw = sink_full("HTTPFound", vec![], &[("location", t(), "came_from")], &[]);
        assert_eq!(kw.map(|h| h.scope), Some(SinkArgScope::Unconditional));
        assert!(sink_full(
            "HTTPFound",
            vec![],
            &[("location", c("/home"), "'/home'")],
            &[]
        )
        .is_none());
        assert!(is_py_safe_response_call("render_to_response"));
    }

    // ---- 10. Sanic / Quart / Falcon / CherryPy / Litestar ------------------------------------

    #[test]
    fn sanic_quart_falcon_cherrypy_litestar() {
        let sanic = ["from sanic import response"];
        assert_eq!(
            cwe(sink_full("response.html", vec![t()], &[], &sanic)),
            Some("CWE-79")
        );
        assert_eq!(
            cwe(sink_full(
                "html",
                vec![t()],
                &[],
                &["from sanic.response import html"]
            )),
            Some("CWE-79")
        );
        assert!(sink("html", vec![t()]).is_none());
        assert_eq!(
            cwe(sink_full("response.redirect", vec![t()], &[], &sanic)),
            Some("CWE-601")
        );
        assert_eq!(
            cwe(sink_full("response.file", vec![t()], &[], &sanic)),
            Some("CWE-22")
        );
        assert!(sink_full("response.json", vec![t()], &[], &sanic).is_none());
        assert!(is_py_safe_response_call("sanic.response.json"));
        // Quart shares Flask's API.
        assert_eq!(cwe(sink("quart.redirect", vec![t()])), Some("CWE-601"));
        assert!(src("req.get_param"));
        assert!(is_py_framework_source_attr("req.media"));
        assert_eq!(cwe(sink("falcon.HTTPFound", vec![t()])), Some("CWE-601"));
        assert!(is_py_route_decorator("@cherrypy.expose"));
        assert_eq!(
            cwe(sink("cherrypy.HTTPRedirect", vec![t()])),
            Some("CWE-601")
        );
        let lit = ["from litestar import get, Redirect"];
        assert_eq!(
            cwe(sink_full("Redirect", vec![], &[("path", t(), "nxt")], &lit)),
            Some("CWE-601")
        );
        assert_eq!(
            cwe(sink_full("File", vec![], &[("path", t(), "p")], &lit)),
            Some("CWE-22")
        );
        assert!(sink("File", vec![t()]).is_none());
        let lit_html = sink_full(
            "Response",
            vec![t()],
            &[("media_type", AbstractValue::Unknown, "MediaType.HTML")],
            &lit,
        );
        assert_eq!(cwe(lit_html), Some("CWE-79"));
    }

    // ---- 11. Template engines ----------------------------------------------------------------

    #[test]
    fn template_engines_ssti() {
        assert_eq!(cwe(sink("jinja2.Template", vec![t()])), Some("CWE-94"));
        assert_eq!(cwe(sink("Template", vec![t()])), Some("CWE-94"));
        assert_eq!(
            cwe(sink("mako.template.Template", vec![t()])),
            Some("CWE-94")
        );
        let mako_kw = sink_full(
            "Template",
            vec![],
            &[("text", t(), "src")],
            &["from mako.template import Template"],
        );
        assert_eq!(mako_kw.map(|h| h.scope), Some(SinkArgScope::Unconditional));
        assert_eq!(cwe(sink("env.from_string", vec![t()])), Some("CWE-94"));
        assert_eq!(
            cwe(sink("jinja_env.from_string", vec![t()])),
            Some("CWE-94")
        );
        assert!(sink("Address.from_string", vec![t()]).is_none());
        assert!(sink("string.Template", vec![t()]).is_none());
        assert!(sink_full("Template", vec![t()], &[], &["from string import Template"]).is_none());
        // SSTI is CWE-94: an HTML escaper does not make template source safe.
        let h = sink(
            "jinja2.Template",
            vec![AbstractValue::Sanitized(CWE_MASK_XSS)],
        );
        assert!(fires(h, &[AbstractValue::Sanitized(CWE_MASK_XSS)]));
    }

    // ---- 12. Ecosystem libraries -------------------------------------------------------------

    #[test]
    fn ssrf_clients() {
        for f in [
            "requests.get",
            "requests.post",
            "httpx.get",
            "httpx.delete",
            "urllib.request.urlopen",
            "urlopen",
        ] {
            assert_eq!(cwe(sink(f, vec![t()])), Some("CWE-918"), "{f}");
        }
        let r = sink("requests.request", vec![c("GET"), t()]);
        assert_eq!(r.map(|h| h.scope), Some(SinkArgScope::Index(1)));
        assert!(!fires(r, &[t(), c("https://api.internal")]));
        assert_eq!(
            cwe(sink_full("requests.get", vec![], &[("url", t(), "u")], &[])),
            Some("CWE-918")
        );
        assert_eq!(
            cwe(sink("httpx.AsyncClient().get", vec![t()])),
            Some("CWE-918")
        );
        assert_eq!(
            cwe(sink("urllib3.PoolManager().request", vec![c("GET"), t()])),
            Some("CWE-918")
        );
        assert_eq!(
            cwe(sink("urllib.request.Request", vec![t()])),
            Some("CWE-918")
        );
        assert!(sink("requests.Session", vec![]).is_none());
        // SSRF has no sanitizer bit: any sanitized taint still reaches the sink.
        let h = sink("requests.get", vec![AbstractValue::Sanitized(CWE_MASK_XSS)]);
        assert!(fires(h, &[AbstractValue::Sanitized(CWE_MASK_XSS)]));
    }

    #[test]
    fn command_execution() {
        assert_eq!(cwe(sink("ssh.exec_command", vec![t()])), Some("CWE-78"));
        assert_eq!(cwe(sink("client.exec_command", vec![t()])), Some("CWE-78"));
        assert_eq!(
            cwe(sink("asyncio.create_subprocess_shell", vec![t()])),
            Some("CWE-78")
        );
        assert_eq!(
            cwe(sink("asyncio.create_subprocess_exec", vec![t(), c("-l")])),
            Some("CWE-78")
        );
        assert_eq!(cwe(sink("pexpect.spawn", vec![t()])), Some("CWE-78"));
        assert_eq!(
            cwe(sink("subprocess.getstatusoutput", vec![t()])),
            Some("CWE-78")
        );
        let shell = sink("loop.subprocess_shell", vec![c("factory"), t()]);
        assert_eq!(shell.map(|h| h.scope), Some(SinkArgScope::Index(1)));
        assert_eq!(
            cwe(sink_full(
                "c.run",
                vec![t()],
                &[],
                &["from fabric import Connection"]
            )),
            Some("CWE-78")
        );
        assert!(sink_full("asyncio.run", vec![t()], &[], &["import fabric"]).is_none());
        assert!(sink("c.run", vec![t()]).is_none());
        assert_eq!(san("shlex.quote", "quote"), Some(CWE_MASK_CMDI));
        assert_eq!(san("shlex.join", "join"), Some(CWE_MASK_CMDI));
        let quoted = AbstractValue::Sanitized(CWE_MASK_CMDI);
        assert!(!fires(
            sink("ssh.exec_command", vec![quoted.clone()]),
            &[quoted]
        ));
    }

    #[test]
    fn deserialization() {
        for f in [
            "pickle.loads",
            "pickle.load",
            "marshal.loads",
            "dill.loads",
            "jsonpickle.decode",
            "shelve.open",
            "joblib.load",
            "pd.read_pickle",
            "yaml.unsafe_load",
        ] {
            assert_eq!(cwe(sink(f, vec![t()])), Some("CWE-502"), "{f}");
        }
        assert_eq!(cwe(sink("yaml.load", vec![t()])), Some("CWE-502"));
        let unsafe_loader = sink_full(
            "yaml.load",
            vec![t()],
            &[("Loader", AbstractValue::Unknown, "yaml.Loader")],
            &[],
        );
        assert_eq!(cwe(unsafe_loader), Some("CWE-502"));
        for safe in [
            "yaml.SafeLoader",
            "SafeLoader",
            "yaml.CSafeLoader",
            "yaml.BaseLoader",
        ] {
            let h = sink_full(
                "yaml.load",
                vec![t()],
                &[("Loader", AbstractValue::Unknown, safe)],
                &[],
            );
            assert!(h.is_none(), "{safe}");
        }
        assert!(sink("yaml.safe_load", vec![t()]).is_none());
        assert!(sink("json.loads", vec![t()]).is_none());
        assert!(sink("np.load", vec![t()]).is_none());
        let np = sink_full(
            "np.load",
            vec![t()],
            &[("allow_pickle", AbstractValue::ConstBool(true), "True")],
            &[],
        );
        assert_eq!(cwe(np), Some("CWE-502"));
        assert!(sink("torch.load", vec![t()]).is_none());
        let torch = sink_full(
            "torch.load",
            vec![t()],
            &[("weights_only", AbstractValue::Unknown, "False")],
            &[],
        );
        assert_eq!(cwe(torch), Some("CWE-502"));
    }

    #[test]
    fn xxe_only_for_lxml() {
        let lxml = ["from lxml import etree"];
        assert_eq!(
            cwe(sink_full("etree.fromstring", vec![t()], &[], &lxml)),
            Some("CWE-611")
        );
        assert_eq!(
            cwe(sink_full("etree.parse", vec![t()], &[], &lxml)),
            Some("CWE-611")
        );
        assert_eq!(cwe(sink("lxml.etree.XML", vec![t()])), Some("CWE-611"));
        // Stdlib xml.etree does not resolve external entities.
        let stdlib = ["import xml.etree.ElementTree as ET"];
        assert!(sink_full("ET.fromstring", vec![t()], &[], &stdlib).is_none());
        assert!(sink_full("xml.etree.ElementTree.parse", vec![t()], &[], &stdlib).is_none());
        assert!(sink_full(
            "etree.fromstring",
            vec![t()],
            &[],
            &["from xml import etree"]
        )
        .is_none());
        assert!(sink_full("defusedxml.lxml.fromstring", vec![t()], &[], &[]).is_none());
        // An explicit (possibly hardened) parser is left to the caller's parser tracking.
        assert!(sink_full(
            "etree.fromstring",
            vec![t(), AbstractValue::Unknown],
            &[],
            &lxml
        )
        .is_none());
    }

    #[test]
    fn ldap_search() {
        let l3 = ["from ldap3 import Server, Connection"];
        let h = sink_full("conn.search", vec![c("dc=x"), t()], &[], &l3);
        assert_eq!(cwe(h), Some("CWE-90"));
        assert_eq!(h.map(|h| h.scope), Some(SinkArgScope::FirstN(2)));
        let kw = sink_full(
            "conn.search",
            vec![c("dc=x")],
            &[("search_filter", t(), "f")],
            &l3,
        );
        assert_eq!(kw.map(|h| h.scope), Some(SinkArgScope::Unconditional));
        assert!(sink_full("re.search", vec![c("a"), t()], &[], &l3).is_none());
        assert!(sink_full("pattern.search", vec![t()], &[], &l3).is_none());
        let pl = sink("l.search_s", vec![c("dc=x"), c("2"), t()]);
        assert_eq!(pl.map(|h| h.scope), Some(SinkArgScope::FirstN(3)));
        assert_eq!(
            san(
                "ldap3.utils.conv.escape_filter_chars",
                "escape_filter_chars"
            ),
            Some(CWE_MASK_LDAPI)
        );
        let esc = AbstractValue::Sanitized(CWE_MASK_LDAPI);
        assert!(!fires(
            sink_full("conn.search", vec![c("dc=x"), esc.clone()], &[], &l3),
            &[c("dc=x"), esc]
        ));
    }

    // ---- Sanitizer CWE isolation -------------------------------------------------------------

    #[test]
    fn sanitizers_are_cwe_typed() {
        assert_eq!(san("bleach.clean", "clean"), Some(CWE_MASK_XSS));
        assert_eq!(san("nh3.clean", "clean"), Some(CWE_MASK_XSS));
        assert_eq!(san("html.escape", "escape"), Some(CWE_MASK_XSS));
        // Bare names require a verified library import (`from re import escape` never qualifies!).
        assert_eq!(san("escape", "escape"), None);
        assert_eq!(san("re.escape", "escape"), None);
        assert_eq!(san("my_html.escape", "escape"), None);
        assert_eq!(san("form.clean", "clean"), None);
        // `basename` returns `..` on `..`; `escape_string` doesn't add quotes.
        assert_eq!(san("os.path.basename", "basename"), None);
        assert_eq!(
            san("pymysql.converters.escape_string", "escape_string"),
            None
        );
        assert_eq!(san("quote", "quote"), None);
        assert_eq!(
            san("urllib.parse.quote", "quote"),
            Some(CWE_MASK_CRLF | CWE_MASK_XSS)
        );

        let html_escaped = AbstractValue::Sanitized(CWE_MASK_XSS);
        // HTML escaping refutes XSS ...
        let xss = sink("HttpResponse", vec![html_escaped.clone()]);
        assert!(!fires(xss, std::slice::from_ref(&html_escaped)));
        // ... but never SQLi, CMDi, path traversal or redirects.
        for (f, args) in [
            ("sqlalchemy.text", vec![html_escaped.clone()]),
            ("RawSQL", vec![html_escaped.clone()]),
            ("ssh.exec_command", vec![html_escaped.clone()]),
            ("send_file", vec![html_escaped.clone()]),
            ("redirect", vec![html_escaped.clone()]),
        ] {
            assert!(fires(sink(f, args.clone()), &args), "{f}");
        }
        let shell_quoted = AbstractValue::Sanitized(CWE_MASK_CMDI);
        assert!(fires(
            sink("HttpResponse", vec![shell_quoted.clone()]),
            &[shell_quoted]
        ));
        let file_named = AbstractValue::Sanitized(CWE_MASK_PATH);
        assert!(!fires(
            sink("send_file", vec![file_named.clone()]),
            std::slice::from_ref(&file_named)
        ));
        assert!(fires(sink("text", vec![file_named.clone()]), &[file_named]));
    }

    // ---- 20+ expansion: SQL ORMs & drivers --------------------------------------------------

    #[test]
    fn psycopg_mysql_sqlite_drivers() {
        let pg = ["from psycopg2 import sql", "import psycopg2.extras"];
        assert_eq!(
            cwe(sink_full("sql.SQL", vec![t()], &[], &pg)),
            Some("CWE-89")
        );
        assert_eq!(
            cwe(sink_full("psycopg.sql.SQL", vec![t()], &[], &[])),
            Some("CWE-89")
        );
        // `sql.Identifier` is the psycopg sanitizer, never a sink.
        assert!(sink_full("sql.Identifier", vec![t()], &[], &pg).is_none());
        let ev = sink_full(
            "psycopg2.extras.execute_values",
            vec![AbstractValue::Unknown, c("INSERT INTO t VALUES %s"), t()],
            &[],
            &pg,
        );
        assert_eq!(ev.map(|h| h.scope), Some(SinkArgScope::Index(1)));
        assert!(!fires(
            ev,
            &[AbstractValue::Unknown, c("INSERT INTO t VALUES %s"), t()]
        ));
        for f in [
            "cur.mogrify",
            "cur.copy_expert",
            "cursor.callproc",
            "cnx.cmd_query",
            "conn.executescript",
            "cur.executemany",
        ] {
            assert_eq!(cwe(sink(f, vec![t()])), Some("CWE-89"), "{f}");
        }
        let my = ["import MySQLdb"];
        assert_eq!(
            cwe(sink_full("db.query", vec![t()], &[], &my)),
            Some("CWE-89")
        );
        assert!(sink("db.query", vec![t()]).is_none());
        // psycopg3 `cursor.copy(statement)` only with a psycopg import (never `dict.copy()`).
        assert_eq!(
            cwe(sink_full("cur.copy", vec![t()], &[], &["import psycopg"])),
            Some("CWE-89")
        );
        assert!(sink("headers.copy", vec![]).is_none());
        // aiomysql / aiosqlite parameterized execute.
        let args = vec![c("SELECT * FROM u WHERE id=%s"), t()];
        assert!(!fires(sink("cur.execute", args.clone()), &args));
    }

    #[test]
    fn orm_raw_sql_peewee_tortoise_pony_sqlmodel() {
        assert_eq!(
            cwe(sink_full(
                "SQL",
                vec![t()],
                &[],
                &["from peewee import SQL"]
            )),
            Some("CWE-89")
        );
        assert!(sink("SQL", vec![t()]).is_none());
        let tor = ["from tortoise import Tortoise"];
        assert_eq!(
            cwe(sink_full("conn.execute_query", vec![t(), t()], &[], &tor)),
            Some("CWE-89")
        );
        assert!(!fires(
            sink_full("conn.execute_query", vec![c("SELECT ?"), t()], &[], &tor),
            &[c("SELECT ?"), t()]
        ));
        assert_eq!(
            cwe(sink_full("conn.execute_script", vec![t()], &[], &tor)),
            Some("CWE-89")
        );
        assert_eq!(
            cwe(sink_full("User.raw", vec![t()], &[], &tor)),
            Some("CWE-89")
        );
        let pony = ["from pony.orm import *"];
        assert_eq!(
            cwe(sink_full("select", vec![t()], &[], &pony)),
            Some("CWE-94")
        );
        assert!(!fires(
            sink_full("select", vec![AbstractValue::Unknown], &[], &pony),
            &[AbstractValue::Unknown]
        ));
        assert_eq!(
            cwe(sink_full("Person.select_by_sql", vec![t()], &[], &pony)),
            Some("CWE-89")
        );
        assert_eq!(
            cwe(sink_full("db.select", vec![t()], &[], &pony)),
            Some("CWE-89")
        );
        let sm = ["from sqlmodel import Session, select"];
        let ex = sink_full("session.exec", vec![AbstractValue::Unknown], &[], &sm);
        assert_eq!(cwe(ex), Some("CWE-89"));
        assert!(!fires(ex, &[AbstractValue::Unknown]));
        assert_eq!(
            cwe(sink_full(
                "DDL",
                vec![t()],
                &[],
                &["from sqlalchemy import DDL"]
            )),
            Some("CWE-89")
        );
    }

    #[test]
    fn async_and_columnar_drivers() {
        let dbs = ["from databases import Database"];
        assert_eq!(
            cwe(sink_full("database.fetch_all", vec![t()], &[], &dbs)),
            Some("CWE-89")
        );
        let kw = sink_full("database.fetch_all", vec![], &[("query", t(), "q")], &dbs);
        assert_eq!(kw.map(|h| h.scope), Some(SinkArgScope::Unconditional));
        assert!(sink_full(
            "database.fetch_all",
            vec![],
            &[("query", c("SELECT 1"), "'SELECT 1'"), ("values", t(), "v")],
            &dbs
        )
        .is_none());
        let ch = ["import clickhouse_connect"];
        assert_eq!(
            cwe(sink_full("client.query", vec![t()], &[], &ch)),
            Some("CWE-89")
        );
        assert_eq!(
            cwe(sink_full("client.command", vec![t()], &[], &ch)),
            Some("CWE-89")
        );
        let p = vec![c("SELECT * FROM t WHERE id = {id:UInt32}"), t()];
        assert!(!fires(sink_full("client.query", p.clone(), &[], &ch), &p));
        assert_eq!(
            cwe(sink_full(
                "SimpleStatement",
                vec![t()],
                &[],
                &["from cassandra.query import SimpleStatement"]
            )),
            Some("CWE-89")
        );
    }

    // ---- 20+ expansion: NoSQL / search -------------------------------------------------------

    #[test]
    fn mongo_js_operators_only() {
        let mongo = ["from pymongo import MongoClient"];
        let w = sink_full(
            "db.users.find",
            vec![],
            &[("filter", t(), "{\"$where\": expr}")],
            &mongo,
        );
        assert_eq!(cwe(w), Some("CWE-94"));
        let pos = sink_full(
            "db.users.find",
            vec![t()],
            &[("#0", t(), "{'$where': \"this.n == '\" + n + \"'\"}")],
            &mongo,
        );
        assert_eq!(pos.map(|h| h.scope), Some(SinkArgScope::Index(0)));
        // Plain equality filters are not flagged.
        assert!(sink_full(
            "db.users.find",
            vec![t()],
            &[("#0", t(), "{'name': n}")],
            &mongo
        )
        .is_none());
        assert!(sink_full("db.users.find_one", vec![t()], &[], &mongo).is_none());
        assert_eq!(
            cwe(sink_full(
                "Code",
                vec![t()],
                &[],
                &["from bson.code import Code"]
            )),
            Some("CWE-94")
        );
        assert_eq!(
            cwe(sink_full("coll.find().where", vec![t()], &[], &mongo)),
            Some("CWE-94")
        );
        assert!(sink_full(
            "stmt.where",
            vec![t()],
            &[],
            &["from pymongo import MongoClient", "import sqlalchemy"]
        )
        .is_none());
        let me = sink_full(
            "User.objects",
            vec![],
            &[("__raw__", t(), "q")],
            &["import mongoengine"],
        );
        assert_eq!(cwe(me), Some("CWE-943"));
        assert!(sink_full(
            "db.users.find",
            vec![],
            &[("filter", t(), "{\"$where\": expr}")],
            &[]
        )
        .is_none());
    }

    #[test]
    fn redis_and_search_engines() {
        let r = ["import redis"];
        assert_eq!(
            cwe(sink_full(
                "r.eval",
                vec![t(), AbstractValue::ConstInt(0)],
                &[],
                &r
            )),
            Some("CWE-94")
        );
        assert_eq!(
            cwe(sink_full("r.execute_command", vec![t()], &[], &r)),
            Some("CWE-943")
        );
        assert!(sink_full("model.eval", vec![], &[], &r).is_none());
        assert!(sink_full("r.get", vec![t()], &[], &r).is_none());
        // A redis `client.get(key)` is never SSRF even next to an HTTP client import.
        assert!(sink_full(
            "client.get",
            vec![t()],
            &[],
            &["import redis", "import requests"]
        )
        .is_none());
        let es = ["from elasticsearch import Elasticsearch"];
        assert_eq!(
            cwe(sink_full("es.search", vec![], &[("q", t(), "user_q")], &es)),
            Some("CWE-943")
        );
        assert_eq!(
            cwe(sink_full(
                "es.update_by_query",
                vec![],
                &[("script", t(), "s")],
                &es
            )),
            Some("CWE-94")
        );
        assert!(sink_full(
            "es.search",
            vec![],
            &[
                ("index", c("logs"), "'logs'"),
                ("body", t(), "{\"query\": {\"match\": {\"m\": x}}}")
            ],
            &es
        )
        .is_none());
        assert_eq!(
            cwe(sink_full(
                "es.sql.query",
                vec![],
                &[("body", t(), "{\"query\": q}")],
                &es
            )),
            Some("CWE-89")
        );
        assert_eq!(
            cwe(sink_full(
                "client.search",
                vec![],
                &[("q", t(), "q")],
                &["from opensearchpy import OpenSearch"]
            )),
            Some("CWE-943")
        );
    }

    // ---- 20+ expansion: templates, tasks, micro-frameworks -----------------------------------

    #[test]
    fn chameleon_genshi_celery_hug_connexion() {
        assert_eq!(
            cwe(sink("chameleon.PageTemplate", vec![t()])),
            Some("CWE-94")
        );
        assert_eq!(cwe(sink("PageTemplate", vec![t()])), Some("CWE-94"));
        assert_eq!(cwe(sink("MarkupTemplate", vec![t()])), Some("CWE-94"));
        let celery = ["from celery import Celery"];
        let conf = sink_full(
            "app.conf.update",
            vec![],
            &[(
                "accept_content",
                AbstractValue::Unknown,
                "['pickle', 'json']",
            )],
            &celery,
        );
        assert_eq!(cwe(conf), Some("CWE-502"));
        assert_eq!(conf.map(|h| h.scope), Some(SinkArgScope::Unconditional));
        let task = sink_full(
            "add.apply_async",
            vec![],
            &[("serializer", c("pickle"), "'pickle'")],
            &celery,
        );
        assert_eq!(cwe(task), Some("CWE-502"));
        assert!(sink_full(
            "app.conf.update",
            vec![],
            &[("task_serializer", c("json"), "'json'")],
            &celery
        )
        .is_none());
        assert!(is_py_route_decorator("@hug.get('/echo')"));
        assert!(is_py_route_decorator("@hug.post()"));
        assert!(!is_py_route_decorator("@hug.cli()"));
        assert!(is_py_framework_source_attr("connexion.request.json"));
        assert!(src("connexion.request.args.get"));
    }

    #[test]
    fn format_html_template_is_raw_and_safe_join_base_is_not_sanitized() {
        // Only the arguments of `format_html` are escaped; the format string is raw HTML.
        assert_eq!(san("format_html", "format_html"), None);
        let fh = sink("format_html", vec![t()]);
        assert_eq!(cwe(fh), Some("CWE-79"));
        let args = vec![c("<b>{}</b>"), t()];
        assert!(!fires(
            sink("django.utils.html.format_html", args.clone()),
            &args
        ));
        let join = vec![c(", "), t(), AbstractValue::Unknown];
        let fhj = sink("format_html_join", join.clone());
        assert_eq!(fhj.map(|h| h.scope), Some(SinkArgScope::Index(1)));
        assert!(fires(fhj, &join));
        // `safe_join(directory, *paths)` never sanitizes its base directory (arg 0).
        assert_eq!(san("werkzeug.security.safe_join", "safe_join"), None);
        assert_eq!(san("safe_join", "safe_join"), None);
    }

    #[test]
    fn round3_catalog_soundness_and_fp_fixes() {
        // B2: `create_subprocess_exec` and `pexpect.spawn` check ALL args (non-zero tainted arg!).
        let sub_args = vec![c("sh"), c("-c"), t()];
        let sub_hit = sink("asyncio.create_subprocess_exec", sub_args.clone());
        assert_eq!(sub_hit.map(|h| h.scope), Some(SinkArgScope::All));
        assert!(fires(sub_hit, &sub_args));

        let px_args = vec![c("bash"), t()];
        let px_hit = sink("pexpect.spawn", px_args.clone());
        assert_eq!(px_hit.map(|h| h.scope), Some(SinkArgScope::All));
        assert!(fires(px_hit, &px_args));

        // `first_n_or_kw`: never refute positional BASE when `search_filter` kwarg is Unknown.
        let l3 = ["from ldap3 import Connection"];
        let unknown_filter = sink_full(
            "conn.search",
            vec![c("dc=example,dc=com")],
            &[("search_filter", AbstractValue::Unknown, "f")],
            &l3,
        );
        assert!(unknown_filter.is_none());

        // Django `extra`: never refute positional arg 0 when `where=` is Unknown or arg 1 is tainted.
        let extra_unk = sink_full(
            "User.objects.extra",
            vec![c("a=1")],
            &[("where", AbstractValue::Unknown, "[cond]")],
            &[],
        );
        assert!(extra_unk.is_none());
        let extra_pos = sink("User.objects.extra", vec![c("a=1"), t()]);
        assert_eq!(extra_pos.map(|h| h.scope), Some(SinkArgScope::All));
        assert!(fires(extra_pos, &[c("a=1"), t()]));

        // Sanitizers: DN escapers, `escape_string`, `basename`, and bare unimported names -> None.
        for (f, m) in [
            ("ldap3.utils.conv.escape_dn_chars", "escape_dn_chars"),
            ("ldap3.utils.dn.escape_rdn", "escape_rdn"),
            ("escape_dn_chars", "escape_dn_chars"),
            ("escape_rdn", "escape_rdn"),
            ("escape_string", "escape_string"),
            ("pymysql.escape_string", "escape_string"),
            ("conn.escape", "escape"),
            ("basename", "basename"),
            ("os.path.basename", "basename"),
            ("escape", "escape"),
            ("escape_html", "escape_html"),
            ("escape_literal", "escape_literal"),
            ("sanitize_filename", "sanitize_filename"),
            ("url_for", "url_for"),
            ("reverse", "reverse"),
        ] {
            assert_eq!(san(f, m), None, "{f}");
        }
        // `from re import escape` never counts as HTML escaper (even alongside `from html import *`).
        let re_and_html: HashSet<String> =
            ["from html import *".into(), "from re import escape".into()]
                .into_iter()
                .collect();
        assert_eq!(
            py_framework_sanitizer_mask("escape", "escape", &re_and_html),
            None
        );
        let html_imp: HashSet<String> = [
            "from html import escape".into(),
            "from pathvalidate import sanitize_filename".into(),
            "from psycopg2.sql import escape_literal".into(),
            "from bottle import html_escape".into(),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            py_framework_sanitizer_mask("escape", "escape", &html_imp),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(
            py_framework_sanitizer_mask("sanitize_filename", "sanitize_filename", &html_imp),
            Some(CWE_MASK_PATH)
        );
        assert_eq!(
            py_framework_sanitizer_mask("escape_literal", "escape_literal", &html_imp),
            Some(CWE_MASK_SQLI)
        );
        assert_eq!(
            py_framework_sanitizer_mask("html_escape", "html_escape", &html_imp),
            Some(CWE_MASK_XSS)
        );

        // Non-SQL `.execute()` receivers excluded even when SQLAlchemy is imported.
        let sa = ["from sqlalchemy import text"];
        for non_sql in [
            "schema.execute",
            "graphql_schema.execute",
            "executor.execute",
            "pool.execute",
            "thread_pool.execute",
            "future.execute",
        ] {
            assert!(
                sink_full(non_sql, vec![t()], &[], &sa).is_none(),
                "{non_sql}"
            );
        }
        assert!(sink("custom_obj.execute", vec![t()]).is_none());
        assert_eq!(cwe(sink("cursor.execute", vec![t()])), Some("CWE-89"));

        // Fixed-host URLs do not trigger SSRF augmentation; dynamic hosts still do.
        for fixed in [
            "\"https://api.x/users/\" + user_id",
            "f\"https://api.x/users/{user_id}\"",
            "\"https://api.x/users/%s\" % user_id",
            "\"https://api.x/users/{}\".format(user_id)",
            "('http://10.0.0.5:8080/items/' + item_id)",
        ] {
            assert!(
                is_fixed_host_url_expr(fixed),
                "expected fixed host: {fixed}"
            );
            assert!(
                sink_full("requests.get", vec![t()], &[("#0", t(), fixed)], &[]).is_none(),
                "fixed host should not augment SSRF: {fixed}"
            );
        }
        assert!(sink_full(
            "requests.request",
            vec![c("GET"), t()],
            &[("#1", t(), "\"https://api.x/users/\" + user_id")],
            &[],
        )
        .is_none());
        for dynamic in [
            "\"https://\" + host + \"/users\"",
            "f\"http://{h}/x\"",
            "\"https://api.x\" + suffix",
            "\"https://user@\" + host + \"/x\"",
            "user_url",
        ] {
            assert!(
                !is_fixed_host_url_expr(dynamic),
                "expected dynamic host: {dynamic}"
            );
            assert_eq!(
                cwe(sink_full(
                    "requests.get",
                    vec![t()],
                    &[("#0", t(), dynamic)],
                    &[]
                )),
                Some("CWE-918"),
                "dynamic host must still fire SSRF: {dynamic}"
            );
        }
    }

    #[test]
    fn prefilter() {
        assert!(might_contain_py_framework_sink(
            "return render_template_string(t)"
        ));
        assert!(might_contain_py_framework_sink("r = requests.get(url)"));
        assert!(might_contain_py_framework_sink("from lxml import etree"));
        assert!(might_contain_py_framework_sink(
            "conn.search('dc=x', f)  # ldap3"
        ));
        assert!(!might_contain_py_framework_sink(
            "def add(a, b):\n    return a + b\n"
        ));
    }
}
