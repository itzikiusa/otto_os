//! Python framework taint sources: route decorators, annotated handler parameters,
//! request attributes, and request/RPC input accessors.
//!
//! Process configuration (`os.environ`, `os.getenv`, `sys.argv`, Django `settings`) is
//! strictly excluded and never treated as attacker input.

use super::super::super::eval::AbstractValue;
use super::word_ends;

/// Roots that are process configuration, never attacker input.
fn is_never_tainted_root(obj: &str) -> bool {
    let root = obj.split('.').next().unwrap_or(obj);
    matches!(root, "os" | "sys" | "environ" | "settings")
}

/// Receivers that denote the inbound HTTP request object of a modeled framework.
pub(super) fn is_request_receiver(obj: &str) -> bool {
    if obj.contains("urllib") || obj.contains("six.moves") {
        return false;
    }
    matches!(obj, "request" | "req" | "self.req" | "current_request")
        || obj.ends_with(".request")
        || obj.ends_with(".current_request")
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

/// Decorators that only ever wrap request handlers (Django, DRF, Pyramid, CherryPy,
/// TurboGears, Flask-WTF, py4web).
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
/// text including the function body) marks a web/GraphQL/UI request handler of a modeled
/// framework.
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
            if ROUTE_VERBS.contains(&last) || ROUTE_MARKERS.contains(&last) || last == "exempt" {
                return true;
            }
            // Strawberry GraphQL & Ariadne resolvers (`@strawberry.field`, `@query.field`).
            if matches!(last, "field" | "mutation" | "subscription")
                && matches!(
                    recv,
                    "strawberry" | "query" | "mutation" | "subscription" | "object_type"
                )
            {
                return true;
            }
            // NiceGUI (`@ui.page('/...')`) and Reflex (`@rx.page(...)` / `@reflex.page(...)`).
            last == "page" && matches!(recv, "ui" | "rx" | "reflex" | "nicegui.ui")
        }
        None => {
            if name == "route" || name == "action" || ROUTE_MARKERS.contains(&name) {
                return true;
            }
            // Nameko HTTP entrypoint: `@http('GET', '/...')`.
            if name == "http" && has_http_verb_arg(args) {
                return true;
            }
            // Bottle / Litestar / Starlite / BlackSheep bare verbs: require a route path so
            // `@patch("pkg.mod.attr")` (unittest.mock) is never mistaken for a handler.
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

fn has_http_verb_arg(args: &str) -> bool {
    let inner = args
        .trim()
        .trim_start_matches('(')
        .trim_end_matches(')')
        .trim();
    let trimmed = inner.trim_start_matches(['"', '\'']);
    ["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"]
        .iter()
        .any(|v| {
            trimmed.starts_with(v)
                && trimmed
                    .as_bytes()
                    .get(v.len())
                    .is_some_and(|b| matches!(b, b'"' | b'\''))
        })
}

// ---------------------------------------------------------------------------------------------
// Annotated source parameters
// ---------------------------------------------------------------------------------------------

/// Text of the decorator's first argument when it is one plain string on that line.
fn route_text(line: &str) -> Option<&str> {
    let args = line.split_once('(')?.1.trim_start();
    let quote = args.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let (text, rest) = args[1..].split_once(quote)?;
    rest.trim_start().starts_with([',', ')']).then_some(text)
}

/// True when this Flask handler and every other one in the file has routes without parameters, so
/// `request.path` can only be one of those texts. A blueprint can be mounted below a parameter.
pub(crate) fn has_only_fixed_routes(dec_txt: &str, source: &str) -> bool {
    let is_route = |l: &&str| l.starts_with('@') && is_py_route_decorator(l);
    let fixed = |l: &str| route_text(l).is_some_and(|t| t.starts_with('/') && !t.contains('<'));
    if source.contains("add_url_rule") || !source.lines().map(str::trim).filter(is_route).all(fixed)
    {
        return false;
    }
    dec_txt
        .lines()
        .map(str::trim)
        .take_while(|l| !l.starts_with("def ") && !l.starts_with("async def "))
        .filter(is_route)
        .all(|l| {
            let app = l[1..].split('.').next().unwrap_or("");
            source.contains(&format!("{app} = Flask("))
                || (app == "app" && !source.contains("app = ") && !source.contains("import app"))
        })
}

/// What the client controls in a handler parameter: `<name>` and `{name}` parts of the route, and
/// for FastAPI also query parameters.
pub(crate) fn route_param_value(
    header: &str,
    name: &str,
    param_txt: &str,
    fastapi: bool,
) -> AbstractValue {
    if header.is_empty() {
        return AbstractValue::Unknown;
    }
    let (left, default) = param_txt.split_once('=').unwrap_or((param_txt, ""));
    let typ = left.split_once(':').map_or("", |(_, t)| t.trim());
    let is_text = typ.is_empty()
        || typ
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .all(|t| {
                matches!(
                    t,
                    "str" | "Optional" | "None" | "Union" | "List" | "list" | "bytes" | "typing"
                )
            });
    if !is_text || default.contains('(') {
        return AbstractValue::Unknown;
    }
    let one_part = AbstractValue::Tainted.with_sanitized(crate::verifier::url_safety::ONE_SEGMENT);
    if header.contains(&format!("<{name}>")) || header.contains(&format!("<string:{name}>")) {
        return one_part;
    }
    if header.contains(&format!("<path:{name}>")) || header.contains(&format!("{{{name}:path}}")) {
        return AbstractValue::Tainted;
    }
    if header.contains(&format!("{{{name}}}")) {
        return one_part;
    }
    if fastapi && !typ.is_empty() {
        return AbstractValue::Tainted;
    }
    AbstractValue::Unknown
}

const PARAM_MARKERS: &[&str] = &[
    "Query",
    "Header",
    "Cookie",
    "Form",
    "Body",
    "File",
    "Parameter",
];

/// BlackSheep typed request binders (`FromQuery[str]`, `FromHeader`, `FromJSON[Payload]`, ...).
const BLACKSHEEP_BINDERS: &[&str] = &[
    "FromQuery",
    "FromHeader",
    "FromCookie",
    "FromForm",
    "FromJSON",
    "FromText",
    "FromFiles",
    "FromRoute",
    "FromBytes",
];

/// Returns true for a handler parameter whose annotation/default injects request data
/// (FastAPI / Starlette / Litestar / Starlite / Django Ninja / BlackSheep markers,
/// `UploadFile`, `UploadedFile`). `param_txt` is the full parameter text, e.g.
/// `q: str = Query(None)` or `ua: Annotated[str, Header()]`.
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
                // Django Ninja generic markers: `Query[int]`, `Form[Schema]`.
                Some(b'[') => true,
                _ => false,
            })
    });
    if marker_used {
        return true;
    }
    if !word_ends(spec, "UploadFile").is_empty() || !word_ends(spec, "UploadedFile").is_empty() {
        return true;
    }
    BLACKSHEEP_BINDERS
        .iter()
        .any(|b| !word_ends(spec, b).is_empty())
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

// ---------------------------------------------------------------------------------------------
// Request attributes & accessor calls
// ---------------------------------------------------------------------------------------------

/// Request attributes carrying client-controlled data across all modeled frameworks.
fn is_request_input_attr(attr: &str) -> bool {
    matches!(
        attr,
        // Flask / Werkzeug / Quart / Sanic / Vibora / Nameko
        "args" | "form" | "values" | "cookies" | "headers" | "json" | "data" | "files" | "stream"
            | "query_string" | "full_path" | "path" | "url" | "base_url" | "host" | "referrer"
            | "user_agent" | "authorization" | "view_args" | "environ" | "query_args"
            // Django / Pylons / TurboGears
            | "GET" | "POST" | "COOKIES" | "META" | "FILES" | "body" | "path_info"
            // DRF / Starlette / FastAPI / Litestar / Starlite / Robyn / Chalice
            | "query_params" | "path_params" | "form_data" | "uri_params" | "raw_body"
            // aiohttp / BlackSheep / py4web
            | "query" | "match_info" | "rel_url" | "raw_path" | "content"
            // Bottle
            | "forms" | "params" | "fullpath" | "urlparts"
            // Pyramid / Chalice
            | "matchdict" | "json_body" | "text" | "path_qs" | "subpath"
            // Falcon / Responder
            | "media" | "bounded_stream" | "uri" | "relative_uri" | "forwarded_uri"
            // Tornado (`self.request.*`)
            | "arguments" | "query_arguments" | "body_arguments"
            // CherryPy
            | "cookie"
            // Web2py
            | "vars" | "get_vars" | "post_vars"
            // Twisted Web
            | "postpath" | "prepath" | "received_headers"
    )
}

/// Returns true when the attribute expression text (e.g. `request.args`, `self.request.body`,
/// `cherrypy.request.params`, `app.current_request.query_params`) reads client-controlled
/// request data. `os.environ` / `sys.argv` are never sources.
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
/// Falcon, Django, webapp2, Bottle, BlackSheep, Masonite, Twisted Web, Chalice).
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
            | "get_headers"
            | "get_first_header"
            | "get_cookie"
            | "get_cookie_values"
            | "get_media"
            | "get_full_path"
            | "get_full_path_info"
            | "build_absolute_uri"
            | "get_host"
            // Twisted Web
            | "getHeader"
            | "getCookie"
            // Masonite
            | "input"
            | "param"
            | "header"
            | "cookie"
            | "all"
            | "only"
            // AWS Chalice (`app.current_request.to_dict()`)
            | "to_dict"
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

/// Returns true when the call returns client-controlled request or RPC metadata.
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
    // gRPC Python servicer metadata (`context.invocation_metadata()`).
    if mname == "invocation_metadata" {
        let lower = obj_txt.to_ascii_lowercase();
        if lower.contains("context") || lower == "ctx" || lower.ends_with(".ctx") {
            return true;
        }
    }
    is_tornado_input_method(mname) || (obj_txt == "self" && mname == "get_cookie")
}
