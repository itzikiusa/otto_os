use super::super::super::eval::CWE_MASK_CRLF;
use super::*;

fn san(func_txt: &str, mname: &str) -> Option<u32> {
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

// ---- Catalog invariant -----------------------------------------------------------------

#[test]
fn catalog_frameworks_has_at_least_78_unique_entries() {
    assert!(
        CATALOG_FRAMEWORKS.len() >= 78,
        "expected >= 78 frameworks, got {}",
        CATALOG_FRAMEWORKS.len()
    );
    let unique: HashSet<&str> = CATALOG_FRAMEWORKS.iter().copied().collect();
    assert_eq!(
        unique.len(),
        CATALOG_FRAMEWORKS.len(),
        "CATALOG_FRAMEWORKS must not contain duplicates"
    );
    assert!(CATALOG_FRAMEWORKS
        .iter()
        .all(|name| !name.trim().is_empty()));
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
        assert!(!fires(h, &args), "{f}");
        assert!(fires(h, &[t()]), "{f}");
    }
    assert!(sink("executor.execute", vec![t()]).is_none());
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
    assert!(sink("self.write", vec![t()]).is_none());
    assert_eq!(cwe(sink("self.redirect", vec![t()])), Some("CWE-601"));
    assert!(is_py_safe_response_call("self.render"));
    assert_eq!(
        san("tornado.escape.xhtml_escape", "xhtml_escape"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        san("tornado.escape.url_escape", "url_escape"),
        Some(CWE_MASK_CRLF | CWE_MASK_XSS)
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
        "cloudpickle.loads",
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
    assert!(sink_full("xmltodict.parse", vec![t()], &[], &["import xmltodict"]).is_none());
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
    assert_eq!(san("nh3.clean_text", "clean_text"), Some(CWE_MASK_XSS));
    assert_eq!(san("html.escape", "escape"), Some(CWE_MASK_XSS));
    assert_eq!(
        san("markupsafe.escape_silent", "escape_silent"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(san("escape", "escape"), None);
    assert_eq!(san("re.escape", "escape"), None);
    assert_eq!(san("my_html.escape", "escape"), None);
    assert_eq!(san("form.clean", "clean"), None);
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
    let xss = sink("HttpResponse", vec![html_escaped.clone()]);
    assert!(!fires(xss, std::slice::from_ref(&html_escaped)));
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
    assert_eq!(
        cwe(sink_full("cur.copy", vec![t()], &[], &["import psycopg"])),
        Some("CWE-89")
    );
    assert!(sink("headers.copy", vec![]).is_none());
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
    assert_eq!(cwe(w), Some("CWE-943"));
    assert_eq!(w.map(|h| h.mask), Some(0));
    let pos = sink_full(
        "db.users.find",
        vec![t()],
        &[("#0", t(), "{'$where': \"this.n == '\" + n + \"'\"}")],
        &mongo,
    );
    assert_eq!(pos.map(|h| h.scope), Some(SinkArgScope::Index(0)));
    assert_eq!(cwe(pos), Some("CWE-943"));
    assert_eq!(pos.map(|h| h.mask), Some(0));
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
        Some("CWE-943")
    );
    assert_eq!(
        cwe(sink_full("coll.find().where", vec![t()], &[], &mongo)),
        Some("CWE-943")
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
    assert_eq!(san("werkzeug.security.safe_join", "safe_join"), None);
    assert_eq!(san("safe_join", "safe_join"), None);
}

#[test]
fn round3_catalog_soundness_and_fp_fixes() {
    let sub_args = vec![c("sh"), c("-c"), t()];
    let sub_hit = sink("asyncio.create_subprocess_exec", sub_args.clone());
    assert_eq!(sub_hit.map(|h| h.scope), Some(SinkArgScope::All));
    assert!(fires(sub_hit, &sub_args));

    let px_args = vec![c("bash"), t()];
    let px_hit = sink("pexpect.spawn", px_args.clone());
    assert_eq!(px_hit.map(|h| h.scope), Some(SinkArgScope::All));
    assert!(fires(px_hit, &px_args));

    let l3 = ["from ldap3 import Connection"];
    let unknown_filter = sink_full(
        "conn.search",
        vec![c("dc=example,dc=com")],
        &[("search_filter", AbstractValue::Unknown, "f")],
        &l3,
    );
    assert!(unknown_filter.is_none());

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
    // The app's own classes, next to a real connection in the same file.
    let orm = ["from django.db import transaction"];
    for own in [
        "self.client.execute",
        "client.execute",
        "import_service.execute",
    ] {
        assert!(sink_full(own, vec![t()], &[], &orm).is_none(), "{own}");
    }
    for real in ["cursor.execute", "db_client.execute", "c.execute"] {
        assert_eq!(cwe(sink_full(real, vec![t()], &[], &orm)), Some("CWE-89"));
    }
    assert_eq!(cwe(sink("cursor.execute", vec![t()])), Some("CWE-89"));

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

// ---- Expanded Web / ASGI / GraphQL / RPC / UI / Serverless -------------------------------

#[test]
fn expanded_web_asgi_rpc_graphql_frameworks() {
    // Django Ninja
    assert!(is_py_route_decorator("@api.get('/users')"));
    assert!(is_py_annotated_source_param("f: UploadedFile"));
    assert!(is_py_annotated_source_param("q: Query[FilterSchema]"));

    // BlackSheep
    assert!(is_py_route_decorator("@get('/items')"));
    assert!(is_py_annotated_source_param("q: FromQuery[str]"));
    assert!(is_py_annotated_source_param("hdr: FromHeader"));
    assert!(src("request.get_first_header"));
    let bs = ["import blacksheep"];
    assert_eq!(
        cwe(sink_full("blacksheep.html", vec![t()], &[], &bs)),
        Some("CWE-79")
    );
    assert_eq!(cwe(sink_full("html", vec![t()], &[], &bs)), Some("CWE-79"));
    assert_eq!(
        cwe(sink_full("moved_permanently", vec![t()], &[], &bs)),
        Some("CWE-601")
    );
    assert_eq!(
        cwe(sink_full("blacksheep.file", vec![t()], &[], &bs)),
        Some("CWE-22")
    );
    assert!(is_py_safe_response_call("blacksheep.json"));
    assert!(is_py_safe_response_call("blacksheep.pretty_json"));
    assert!(is_py_safe_response_call("blacksheep.text"));

    // Robyn & Starlite
    assert!(is_py_framework_source_attr("request.form_data"));
    let robyn = ["from robyn import Robyn, serve_file"];
    assert_eq!(
        cwe(sink_full("serve_file", vec![t()], &[], &robyn)),
        Some("CWE-22")
    );
    assert_eq!(
        cwe(sink_full("serve_html", vec![t()], &[], &robyn)),
        Some("CWE-22")
    );
    let starlite = ["from starlite import get, Redirect, File"];
    assert_eq!(
        cwe(sink_full("Redirect", vec![t()], &[], &starlite)),
        Some("CWE-601")
    );
    assert_eq!(
        cwe(sink_full("File", vec![t()], &[], &starlite)),
        Some("CWE-22")
    );

    // Masonite, Responder, Vibora
    assert!(src("request.input"));
    assert!(src("request.header"));
    assert_eq!(
        cwe(sink_full(
            "response.download",
            vec![t()],
            &[],
            &["from masonite.response import Response"]
        )),
        Some("CWE-22")
    );
    assert!(is_py_safe_response_call("view.render"));
    assert_eq!(cwe(sink("HtmlResponse", vec![t()])), Some("CWE-79"));
    assert!(is_py_safe_response_call("JsonResponse"));

    // Web2py, py4web, TurboGears, Pylons
    assert!(is_py_framework_source_attr("request.vars"));
    assert!(is_py_framework_source_attr("request.post_vars"));
    assert_eq!(cwe(sink("db.executesql", vec![t()])), Some("CWE-89"));
    let w2p = ["from gluon.html import XML"];
    assert_eq!(cwe(sink_full("XML", vec![t()], &[], &w2p)), Some("CWE-79"));
    assert!(sink_full(
        "XML",
        vec![t()],
        &[("sanitize", AbstractValue::ConstBool(true), "True")],
        &w2p
    )
    .is_none());
    assert!(is_py_safe_response_call("SQLFORM"));
    assert!(is_py_route_decorator("@expose('json')"));
    assert_eq!(
        cwe(sink_full(
            "redirect_to",
            vec![t()],
            &[],
            &["from pylons.controllers.util import redirect_to"]
        )),
        Some("CWE-601")
    );

    // Twisted Web
    assert!(is_py_framework_source_attr("request.postpath"));
    assert!(src("request.getHeader"));
    assert!(src("request.getCookie"));
    let tw = ["from twisted.web.util import redirectTo"];
    assert_eq!(
        cwe(sink_full("request.write", vec![t()], &[], &tw)),
        Some("CWE-79")
    );
    assert_eq!(
        cwe(sink_full("redirectTo", vec![t()], &[], &tw)),
        Some("CWE-601")
    );
    assert_eq!(
        cwe(sink_full("twisted.web.static.File", vec![t()], &[], &tw)),
        Some("CWE-22")
    );

    // gRPC, Strawberry, Ariadne, Nameko, AWS Chalice
    assert!(src("context.invocation_metadata"));
    assert!(src("servicer_context.invocation_metadata"));
    assert!(is_py_route_decorator("@strawberry.field"));
    assert!(is_py_route_decorator("@strawberry.mutation"));
    assert!(is_py_route_decorator("@query.field('user')"));
    assert!(is_py_route_decorator("@http('GET', '/health')"));
    assert!(is_py_framework_source_attr(
        "app.current_request.query_params"
    ));
    assert!(is_py_framework_source_attr(
        "app.current_request.uri_params"
    ));
    assert!(src("app.current_request.to_dict"));
}

#[test]
fn python_web_ui_frameworks_tp_and_safe_defaults() {
    // Gradio
    assert_eq!(cwe(sink("gr.HTML", vec![t()])), Some("CWE-79"));
    assert!(!fires(
        sink("gr.HTML", vec![c("<b>ok</b>")]),
        &[c("<b>ok</b>")]
    ));

    // Streamlit: safe default vs unsafe_allow_html=True
    assert!(sink("st.markdown", vec![t()]).is_none());
    assert!(sink_full(
        "st.markdown",
        vec![t()],
        &[(
            "unsafe_allow_html",
            AbstractValue::ConstBool(false),
            "False"
        )],
        &["import streamlit as st"]
    )
    .is_none());
    assert_eq!(
        cwe(sink_full(
            "st.markdown",
            vec![t()],
            &[("unsafe_allow_html", AbstractValue::ConstBool(true), "True")],
            &["import streamlit as st"]
        )),
        Some("CWE-79")
    );
    assert_eq!(cwe(sink("st.html", vec![t()])), Some("CWE-79"));
    assert_eq!(
        cwe(sink("st.components.v1.html", vec![t()])),
        Some("CWE-79")
    );

    // Plotly Dash: safe default vs DangerouslySetInnerHTML / dangerously_allow_html=True
    assert_eq!(
        cwe(sink(
            "dash_dangerously_set_inner_html.DangerouslySetInnerHTML",
            vec![t()]
        )),
        Some("CWE-79")
    );
    assert!(sink("dcc.Markdown", vec![t()]).is_none());
    assert_eq!(
        cwe(sink_full(
            "dcc.Markdown",
            vec![t()],
            &[(
                "dangerously_allow_html",
                AbstractValue::ConstBool(true),
                "True"
            )],
            &["from dash import dcc"]
        )),
        Some("CWE-79")
    );

    // NiceGUI & Reflex
    assert!(is_py_route_decorator("@ui.page('/home')"));
    assert_eq!(cwe(sink("ui.html", vec![t()])), Some("CWE-79"));
    assert_eq!(cwe(sink("ui.add_head_html", vec![t()])), Some("CWE-79"));
    assert_eq!(cwe(sink("ui.run_javascript", vec![t()])), Some("CWE-94"));
    assert_eq!(cwe(sink("ui.navigate.to", vec![t()])), Some("CWE-601"));
    assert!(is_py_route_decorator("@rx.page(route='/home')"));
    assert_eq!(cwe(sink("rx.html", vec![t()])), Some("CWE-79"));
    assert_eq!(cwe(sink("rx.call_script", vec![t()])), Some("CWE-94"));
    assert_eq!(cwe(sink("rx.redirect", vec![t()])), Some("CWE-601"));
}

// ---- Expanded SQL ORMs, Drivers & Analytics ----------------------------------------------

#[test]
fn expanded_sql_analytics_and_orms() {
    // DuckDB, Polars, PySpark
    assert_eq!(cwe(sink("duckdb.sql", vec![t()])), Some("CWE-89"));
    assert_eq!(
        cwe(sink_full("con.execute", vec![t()], &[], &["import duckdb"])),
        Some("CWE-89")
    );
    let duck_param = vec![c("SELECT * FROM t WHERE id = ?"), t()];
    assert!(!fires(
        sink_full("con.execute", duck_param.clone(), &[], &["import duckdb"]),
        &duck_param
    ));
    assert_eq!(
        cwe(sink("pl.read_database", vec![t(), AbstractValue::Unknown])),
        Some("CWE-89")
    );
    assert_eq!(
        cwe(sink(
            "polars.read_database_uri",
            vec![t(), c("sqlite:///a")]
        )),
        Some("CWE-89")
    );
    assert_eq!(cwe(sink("spark.sql", vec![t()])), Some("CWE-89"));

    // Snowflake, BigQuery, Trino, PyHive, asyncmy, aiopg, pymssql, cx_Oracle
    let sf = ["import snowflake.connector"];
    assert_eq!(
        cwe(sink_full("cur.execute_async", vec![t()], &[], &sf)),
        Some("CWE-89")
    );
    assert_eq!(
        cwe(sink_full("cur.execute_string", vec![t()], &[], &sf)),
        Some("CWE-89")
    );
    let bq = ["from google.cloud import bigquery"];
    assert_eq!(
        cwe(sink_full("client.query", vec![t()], &[], &bq)),
        Some("CWE-89")
    );
    assert_eq!(
        cwe(sink_full("client.query_and_wait", vec![t()], &[], &bq)),
        Some("CWE-89")
    );
    for imp in [
        "import trino",
        "from pyhive import hive",
        "import asyncmy",
        "import aiopg",
        "import pymssql",
        "import cx_Oracle",
        "from clickhouse_driver import Client",
    ] {
        let h = sink_full("client.execute", vec![t()], &[], &[imp]);
        assert_eq!(cwe(h), Some("CWE-89"), "{imp}");
        let safe_args = vec![c("SELECT * FROM t WHERE id = %s"), t()];
        assert!(!fires(
            sink_full("client.execute", safe_args.clone(), &[], &[imp]),
            &safe_args
        ));
    }

    // Piccolo, Orator / Masonite ORM, SQLObject, Records, Dataset
    assert_eq!(
        cwe(sink_full(
            "Band.raw",
            vec![t()],
            &[],
            &["from piccolo.table import Table"]
        )),
        Some("CWE-89")
    );
    assert_eq!(
        cwe(sink_full(
            "db.statement",
            vec![t()],
            &[],
            &["import orator"]
        )),
        Some("CWE-89")
    );
    assert_eq!(
        cwe(sink_full(
            "db.select_one",
            vec![t()],
            &[],
            &["from masoniteorm.connections import ConnectionResolver"]
        )),
        Some("CWE-89")
    );
    assert_eq!(
        cwe(sink_full(
            "sqlhub.processConnection.queryAll",
            vec![t()],
            &[],
            &["from sqlobject import sqlhub"]
        )),
        Some("CWE-89")
    );
    assert_eq!(
        cwe(sink_full(
            "db.bulk_query",
            vec![t()],
            &[],
            &["import records"]
        )),
        Some("CWE-89")
    );
    assert_eq!(
        cwe(sink_full("db.query", vec![t()], &[], &["import dataset"])),
        Some("CWE-89")
    );
}

// ---- Expanded NoSQL, Graph, Cloud, Cache & Task Queues -----------------------------------

#[test]
fn expanded_nosql_graph_cloud_cache_queues() {
    // Neo4j (CWE-943, mask == 0, parameterized safe)
    let neo = ["from neo4j import GraphDatabase"];
    let n_hit = sink_full("session.run", vec![t()], &[], &neo);
    assert_eq!(cwe(n_hit), Some("CWE-943"));
    assert_eq!(n_hit.map(|h| h.mask), Some(0));
    assert!(fires(n_hit, &[AbstractValue::Sanitized(CWE_MASK_XSS)]));
    let n_safe = vec![c("MATCH (n {id: $id}) RETURN n"), t()];
    assert!(!fires(
        sink_full("session.run", n_safe.clone(), &[], &neo),
        &n_safe
    ));
    assert_eq!(
        cwe(sink_full("driver.execute_query", vec![t()], &[], &neo)),
        Some("CWE-943")
    );

    // ArangoDB python-arango (CWE-943, never routed to SQLi)
    let arango = ["from arango import ArangoClient", "import sqlalchemy"];
    let a_hit = sink_full("db.aql.execute", vec![t()], &[], &arango);
    assert_eq!(cwe(a_hit), Some("CWE-943"));
    assert!(!fires(
        sink_full(
            "db.aql.execute",
            vec![c("FOR u IN users FILTER u.id == @id RETURN u")],
            &[("bind_vars", t(), "{'id': uid}")],
            &arango
        ),
        &[c("FOR u IN users FILTER u.id == @id RETURN u")]
    ));

    // Couchbase N1QL
    let cb = ["from couchbase.cluster import Cluster"];
    assert_eq!(
        cwe(sink_full("cluster.query", vec![t()], &[], &cb)),
        Some("CWE-943")
    );

    // boto3 DynamoDB PartiQL + S3 path traversal
    let boto = ["import boto3"];
    assert_eq!(
        cwe(sink_full(
            "ddb.execute_statement",
            vec![],
            &[("Statement", t(), "stmt")],
            &boto
        )),
        Some("CWE-943")
    );
    assert!(sink_full(
        "ddb.execute_statement",
        vec![],
        &[
            ("Statement", c("SELECT * FROM t WHERE id=?"), "'SELECT ...'"),
            ("Parameters", t(), "[{'S': uid}]")
        ],
        &boto
    )
    .is_none());
    assert_eq!(
        cwe(sink_full(
            "s3.download_file",
            vec![c("bucket"), c("key"), t()],
            &[],
            &boto
        )),
        Some("CWE-22")
    );
    assert!(!fires(
        sink_full(
            "s3.download_file",
            vec![c("bucket"), c("key"), c("/tmp/out.txt")],
            &[],
            &boto
        ),
        &[c("bucket"), c("key"), c("/tmp/out.txt")]
    ));
    assert_eq!(
        cwe(sink_full(
            "s3.get_object",
            vec![],
            &[("Bucket", c("b"), "'b'"), ("Key", t(), "k")],
            &boto
        )),
        Some("CWE-22")
    );
    assert!(sink_full(
        "s3.get_object",
        vec![],
        &[
            ("Bucket", c("b"), "'b'"),
            ("Key", AbstractValue::Sanitized(CWE_MASK_PATH), "safe_k")
        ],
        &boto
    )
    .is_none());

    // aioredis, valkey, Beanie, ODMantic
    for imp in ["import aioredis", "import valkey"] {
        assert_eq!(
            cwe(sink_full("client.eval", vec![t()], &[], &[imp])),
            Some("CWE-94")
        );
        assert_eq!(
            cwe(sink_full("client.execute_command", vec![t()], &[], &[imp])),
            Some("CWE-943")
        );
        assert!(sink_full("client.get", vec![t()], &[], &[imp, "import requests"]).is_none());
    }
    for imp in [
        "from beanie import Document",
        "from odmantic import AIOEngine",
    ] {
        assert_eq!(
            cwe(sink_full(
                "User.find",
                vec![t()],
                &[("#0", t(), "{'$where': expr}")],
                &[imp]
            )),
            Some("CWE-943")
        );
        assert!(sink_full(
            "User.find",
            vec![t()],
            &[("#0", t(), "{'name': n}")],
            &[imp]
        )
        .is_none());
    }

    // RQ & Dramatiq pickle serializers
    assert_eq!(
        cwe(sink_full(
            "Queue",
            vec![],
            &[("serializer", AbstractValue::Unknown, "pickle")],
            &["from rq import Queue"]
        )),
        Some("CWE-502")
    );
    assert!(sink_full(
        "Queue",
        vec![],
        &[("serializer", AbstractValue::Unknown, "json")],
        &["from rq import Queue"]
    )
    .is_none());
    assert_eq!(
        cwe(sink_full(
            "dramatiq.encoder.PickleEncoder",
            vec![],
            &[],
            &["import dramatiq"]
        )),
        Some("CWE-502")
    );
}

// ---- Expanded Templates, HTTP, Browsers, Shell, Deser & Crypto ---------------------------

#[test]
fn expanded_templates_http_browsers_and_shell() {
    // Templates: Tornado, Cheetah3, Airspeed, Bottle SimpleTemplate, Pystache, Chevron
    assert_eq!(
        cwe(sink("tornado.template.Template", vec![t()])),
        Some("CWE-94")
    );
    assert_eq!(
        cwe(sink("Cheetah.Template.Template", vec![t()])),
        Some("CWE-94")
    );
    assert_eq!(
        cwe(sink_full(
            "Template.compile",
            vec![t()],
            &[],
            &["from Cheetah.Template import Template"]
        )),
        Some("CWE-94")
    );
    assert_eq!(cwe(sink("airspeed.Template", vec![t()])), Some("CWE-94"));
    assert_eq!(
        cwe(sink("bottle.SimpleTemplate", vec![t()])),
        Some("CWE-94")
    );
    let ps = sink("pystache.render", vec![c("Hello {{name}}"), t()]);
    assert_eq!(cwe(ps), Some("CWE-79"));
    assert!(!fires(ps, &[c("Hello {{name}}"), t()]));
    assert!(fires(
        sink("chevron.render", vec![t(), c("{}")]),
        &[t(), c("{}")]
    ));

    // HTTP clients & browsers (SSRF + JS eval + XSS)
    assert_eq!(
        cwe(sink("AsyncHTTPClient().fetch", vec![t()])),
        Some("CWE-918")
    );
    assert_eq!(
        cwe(sink_full(
            "h.request",
            vec![t(), c("GET")],
            &[],
            &["import httplib2"]
        )),
        Some("CWE-918")
    );
    assert_eq!(
        cwe(sink_full(
            "c.setopt",
            vec![AbstractValue::Unknown, t()],
            &[("#0", AbstractValue::Unknown, "pycurl.URL")],
            &["import pycurl"]
        )),
        Some("CWE-918")
    );
    assert!(sink_full(
        "c.setopt",
        vec![AbstractValue::Unknown, t()],
        &[("#0", AbstractValue::Unknown, "pycurl.TIMEOUT")],
        &["import pycurl"]
    )
    .is_none());
    assert_eq!(
        cwe(sink_full("br.open", vec![t()], &[], &["import mechanize"])),
        Some("CWE-918")
    );
    let pw = ["from playwright.sync_api import sync_playwright"];
    assert_eq!(
        cwe(sink_full("page.goto", vec![t()], &[], &pw)),
        Some("CWE-918")
    );
    assert_eq!(
        cwe(sink_full("page.set_content", vec![t()], &[], &pw)),
        Some("CWE-79")
    );
    assert_eq!(
        cwe(sink_full("page.evaluate", vec![t()], &[], &pw)),
        Some("CWE-94")
    );
    let sel = ["from selenium import webdriver"];
    assert_eq!(
        cwe(sink_full("driver.get", vec![t()], &[], &sel)),
        Some("CWE-918")
    );
    assert_eq!(
        cwe(sink_full("driver.execute_script", vec![t()], &[], &sel)),
        Some("CWE-94")
    );

    // Shell / SSH: Invoke, AsyncSSH, Sarge, sh, Plumbum
    assert_eq!(
        cwe(sink_full("ctx.run", vec![t()], &[], &["import invoke"])),
        Some("CWE-78")
    );
    assert_eq!(
        cwe(sink_full("conn.run", vec![t()], &[], &["import asyncssh"])),
        Some("CWE-78")
    );
    assert_eq!(cwe(sink("sarge.capture_stdout", vec![t()])), Some("CWE-78"));
    assert_eq!(cwe(sink("sh.Command", vec![t()])), Some("CWE-78"));
    assert_eq!(
        cwe(sink_full(
            "sh.bash",
            vec![c("-c"), t()],
            &[],
            &["import sh"]
        )),
        Some("CWE-78")
    );
    assert_eq!(
        cwe(sink_full(
            "local.cmd",
            vec![t()],
            &[],
            &["from plumbum import local"]
        )),
        Some("CWE-78")
    );
    let cmd_safe = AbstractValue::Sanitized(CWE_MASK_CMDI);
    assert!(!fires(
        sink_full(
            "conn.run",
            vec![cmd_safe.clone()],
            &[],
            &["import asyncssh"]
        ),
        &[cmd_safe]
    ));
    let xss_only = AbstractValue::Sanitized(CWE_MASK_XSS);
    assert!(fires(
        sink_full(
            "conn.run",
            vec![xss_only.clone()],
            &[],
            &["import asyncssh"]
        ),
        &[xss_only]
    ));
}

#[test]
fn expanded_deser_exemptions_and_weak_crypto() {
    // ruamel.yaml unsafe vs safe default
    assert_eq!(
        cwe(sink("YAML(typ='unsafe').load", vec![t()])),
        Some("CWE-502")
    );
    assert_eq!(
        cwe(sink("ruamel.yaml.unsafe_load", vec![t()])),
        Some("CWE-502")
    );
    assert!(sink("YAML(typ='safe').load", vec![t()]).is_none());
    assert!(sink("YAML().load", vec![t()]).is_none());
    assert!(sink_full(
        "yaml.load",
        vec![t()],
        &[],
        &["from ruamel.yaml import YAML"]
    )
    .is_none());

    // Safe structured deserializers: Pydantic, cattrs, msgpack
    assert!(sink("msgpack.unpackb", vec![t()]).is_none());
    assert!(sink("cattrs.structure", vec![t(), AbstractValue::Unknown]).is_none());
    assert!(sink_full(
        "User.model_validate_json",
        vec![t()],
        &[],
        &["from pydantic import BaseModel"]
    )
    .is_none());
    assert!(is_py_safe_response_call("user.model_dump_json"));

    // PyCryptodome weak hashes (CWE-328) & ciphers (CWE-327) with mask == 0
    let pyc = [
        "from Crypto.Hash import MD5, SHA1, SHA256",
        "from Crypto.Cipher import DES, ARC4, AES",
    ];
    for weak_h in ["Crypto.Hash.MD5.new", "MD5.new", "SHA1.new"] {
        let h = sink_full(weak_h, vec![t()], &[], &pyc);
        assert_eq!(cwe(h), Some("CWE-328"), "{weak_h}");
        assert_eq!(h.map(|x| x.mask), Some(0));
    }
    for weak_c in [
        "Crypto.Cipher.DES.new",
        "DES.new",
        "ARC4.new",
        "Blowfish.new",
    ] {
        let h = sink_full(weak_c, vec![c("key")], &[], &pyc);
        assert_eq!(cwe(h), Some("CWE-327"), "{weak_c}");
        assert_eq!(h.map(|x| x.mask), Some(0));
    }
    assert_eq!(
        cwe(sink_full(
            "AES.new",
            vec![c("k"), AbstractValue::Unknown],
            &[("#1", AbstractValue::Unknown, "AES.MODE_ECB")],
            &pyc
        )),
        Some("CWE-327")
    );
    assert!(sink_full("SHA256.new", vec![t()], &[], &pyc).is_none());
    assert!(sink_full(
        "AES.new",
        vec![c("k"), AbstractValue::Unknown],
        &[("#1", AbstractValue::Unknown, "AES.MODE_GCM")],
        &pyc
    )
    .is_none());

    // cryptography weak hashes (CWE-328) & ciphers/modes (CWE-327) with mask == 0
    let cg = ["from cryptography.hazmat.primitives import hashes"];
    assert_eq!(
        cwe(sink_full("hashes.MD5", vec![], &[], &cg)),
        Some("CWE-328")
    );
    assert_eq!(
        cwe(sink_full("hashes.SHA1", vec![], &[], &cg)),
        Some("CWE-328")
    );
    assert_eq!(
        cwe(sink_full("algorithms.TripleDES", vec![c("k")], &[], &cg)),
        Some("CWE-327")
    );
    assert_eq!(
        cwe(sink_full("modes.ECB", vec![], &[], &cg)),
        Some("CWE-327")
    );
    assert!(sink_full("hashes.SHA256", vec![], &[], &cg).is_none());
    assert!(sink_full("modes.GCM", vec![c("iv")], &[], &cg).is_none());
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
    assert!(might_contain_py_framework_sink("spark.sql(user_q)"));
    assert!(might_contain_py_framework_sink(
        "st.markdown(body, unsafe_allow_html=True)"
    ));
    assert!(might_contain_py_framework_sink("hashes.MD5()"));
    assert!(might_contain_py_framework_sink(
        "session.run(cypher) # neo4j"
    ));
    assert!(might_contain_py_framework_sink("page.goto(url)"));
    assert!(might_contain_py_framework_sink("page.set_content(html)"));
    assert!(might_contain_py_framework_sink("driver.execute_script(js)"));
    assert!(might_contain_py_framework_sink("dill.loads(blob)"));
    assert!(!might_contain_py_framework_sink(
        "def add(a, b):\n    return a + b\n"
    ));
}

#[test]
fn flask_and_sqlalchemy_session_get_do_not_false_positive_as_ssrf() {
    let flask_and_requests = ["from flask import session", "import requests"];
    assert!(sink_full("session.get", vec![t()], &[], &flask_and_requests).is_none());
    let sa_and_requests = ["from sqlalchemy.orm import Session", "import requests"];
    assert!(sink_full(
        "db_session.get",
        vec![c("User"), t()],
        &[],
        &sa_and_requests
    )
    .is_none());
    assert!(sink_full("session.get", vec![c("User"), t()], &[], &sa_and_requests).is_none());
    // Explicit HTTP session variables / constructors STILL fire CWE-918 SSRF.
    assert_eq!(
        cwe(sink_full(
            "http_session.get",
            vec![t()],
            &[],
            &flask_and_requests
        )),
        Some("CWE-918")
    );
    assert_eq!(
        cwe(sink_full(
            "requests.Session().get",
            vec![t()],
            &[],
            &flask_and_requests
        )),
        Some("CWE-918")
    );
}

#[test]
fn round4_adversarial_wrong_cwe_sanitizers_and_collisions() {
    let imps: HashSet<String> = [
        "import bleach",
        "import nh3",
        "import shlex",
        "from psycopg import sql",
        "import ldap.filter",
        "import html",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();

    let xss_m = py_framework_sanitizer_mask("bleach.clean", "clean", &imps).unwrap();
    assert_eq!(xss_m, CWE_MASK_XSS);
    assert_eq!(xss_m & CWE_MASK_SQLI, 0);
    assert_eq!(xss_m & CWE_MASK_CMDI, 0);
    assert_eq!(xss_m & CWE_MASK_PATH, 0);
    assert_eq!(
        py_framework_sanitizer_mask("nh3.clean", "clean", &imps),
        Some(CWE_MASK_XSS)
    );

    let cmd_m = py_framework_sanitizer_mask("shlex.quote", "quote", &imps).unwrap();
    assert_eq!(cmd_m, CWE_MASK_CMDI);
    assert_eq!(cmd_m & CWE_MASK_XSS, 0);
    assert_eq!(cmd_m & CWE_MASK_SQLI, 0);
    assert_eq!(cmd_m & CWE_MASK_PATH, 0);

    let sql_m = py_framework_sanitizer_mask("sql.Identifier", "Identifier", &imps).unwrap();
    assert_eq!(sql_m, CWE_MASK_SQLI);
    assert_eq!(sql_m & CWE_MASK_XSS, 0);
    assert_eq!(sql_m & CWE_MASK_CMDI, 0);

    let ldap_m = py_framework_sanitizer_mask(
        "ldap.filter.escape_filter_chars",
        "escape_filter_chars",
        &imps,
    )
    .unwrap();
    assert_eq!(ldap_m, CWE_MASK_LDAPI);
    assert_eq!(ldap_m & CWE_MASK_XSS, 0);
    assert_eq!(ldap_m & CWE_MASK_SQLI, 0);

    // DN escapers, path normalizers, unimported bare names, and arbitrary receivers MUST return None.
    assert!(
        py_framework_sanitizer_mask("ldap.dn.escape_dn_chars", "escape_dn_chars", &imps).is_none()
    );
    assert!(py_framework_sanitizer_mask("os.path.basename", "basename", &imps).is_none());
    assert!(py_framework_sanitizer_mask("os.path.realpath", "realpath", &imps).is_none());
    assert!(py_framework_sanitizer_mask("clean", "clean", &HashSet::new()).is_none());
    assert!(py_framework_sanitizer_mask("quote", "quote", &HashSet::new()).is_none());
    assert!(py_framework_sanitizer_mask("my_obj.escape", "escape", &imps).is_none());

    // Safe exemptions & non-HTTP client collision guards:
    assert!(sink_full("yaml.safe_load", vec![t()], &[], &["import yaml"]).is_none());
    assert!(sink_full(
        "defusedxml.ElementTree.fromstring",
        vec![t()],
        &[],
        &["import defusedxml.ElementTree"]
    )
    .is_none());
    assert!(sink_full(
        "xml.etree.ElementTree.fromstring",
        vec![t()],
        &[],
        &["import xml.etree.ElementTree"]
    )
    .is_none());
    assert!(sink_full(
        "client.get",
        vec![t()],
        &[],
        &["import boto3", "import requests"]
    )
    .is_none());
    assert!(sink_full(
        "client.get",
        vec![t()],
        &[],
        &["from google.cloud import bigquery", "import requests"]
    )
    .is_none());
}

#[test]
fn round5_prefilter_completeness_and_catalog_integrity() {
    // 1. Catalog integrity: >= 150 unique, trimmed, generic entries.
    assert!(CATALOG_FRAMEWORKS.len() >= 150);
    let mut seen = HashSet::new();
    for &entry in CATALOG_FRAMEWORKS {
        let trimmed = entry.trim();
        assert!(
            !trimmed.is_empty() && trimmed == entry,
            "bad entry: {entry:?}"
        );
        assert!(
            seen.insert(entry),
            "duplicate Python catalog entry: {entry}"
        );
        let lower = entry.to_ascii_lowercase();
        assert!(
            !lower.contains("otto_")
                && !lower.contains("juiceshop")
                && !lower.contains("benchmarktest"),
            "repo-specific entry forbidden: {entry}"
        );
    }

    // 2. Programmatic matcher <-> prefilter parity across all modeled Python CWE categories.
    let cases: &[(&str, &str, &[&str], &str, &str)] = &[
        (
            "cursor.execute",
            "cursor.execute(q)",
            &["import psycopg2"],
            "CWE-89",
            "",
        ),
        (
            "spark.sql",
            "spark.sql(q)",
            &["import pyspark"],
            "CWE-89",
            "",
        ),
        (
            "db.users.find",
            "db.users.find({'$where': expr})",
            &["from pymongo import MongoClient"],
            "CWE-943",
            "{'$where': expr}",
        ),
        (
            "session.run",
            "session.run(cypher) # neo4j",
            &["from neo4j import GraphDatabase"],
            "CWE-943",
            "",
        ),
        (
            "render_template_string",
            "return render_template_string(tpl)",
            &["from flask import render_template_string"],
            "CWE-94",
            "",
        ),
        (
            "Markup",
            "return Markup(body)",
            &["from markupsafe import Markup"],
            "CWE-79",
            "",
        ),
        (
            "redirect",
            "return redirect(next_url)",
            &["from flask import redirect"],
            "CWE-601",
            "",
        ),
        (
            "send_file",
            "return send_file(user_path)",
            &["from flask import send_file"],
            "CWE-22",
            "",
        ),
        (
            "requests.get",
            "r = requests.get(url)",
            &["import requests"],
            "CWE-918",
            "",
        ),
        (
            "page.goto",
            "page.goto(url)",
            &["from playwright.sync_api import sync_playwright"],
            "CWE-918",
            "",
        ),
        (
            "ssh.exec_command",
            "ssh.exec_command(cmd)",
            &["import paramiko"],
            "CWE-78",
            "",
        ),
        (
            "pickle.loads",
            "pickle.loads(blob)",
            &["import pickle"],
            "CWE-502",
            "",
        ),
        (
            "dill.loads",
            "dill.loads(blob)",
            &["import dill"],
            "CWE-502",
            "",
        ),
        (
            "etree.fromstring",
            "etree.fromstring(xml) # lxml",
            &["from lxml import etree"],
            "CWE-611",
            "",
        ),
        (
            "conn.search",
            "conn.search('dc=x', flt) # ldap3",
            &["import ldap3"],
            "CWE-90",
            "",
        ),
        (
            "hashes.MD5",
            "hashes.MD5()",
            &["from cryptography.hazmat.primitives import hashes"],
            "CWE-328",
            "",
        ),
        (
            "DES.new",
            "DES.new(key)",
            &["from Crypto.Cipher import DES"],
            "CWE-327",
            "",
        ),
    ];
    for &(func_txt, snippet, imps, expected_cwe, raw0) in cases {
        let kw_raw: Vec<(&str, AbstractValue, &str)> = if raw0.is_empty() {
            vec![]
        } else {
            vec![("#0", t(), raw0)]
        };
        let pos = if matches!(func_txt, "hashes.MD5") {
            vec![]
        } else if func_txt == "conn.search" {
            vec![c("dc=x"), t()]
        } else {
            vec![t()]
        };
        let hit = sink_full(func_txt, pos, &kw_raw, imps)
            .unwrap_or_else(|| panic!("expected Python sink for {func_txt}"));
        assert_eq!(hit.cwe, expected_cwe, "CWE mismatch for {func_txt}");
        if matches!(expected_cwe, "CWE-918" | "CWE-943" | "CWE-327" | "CWE-328") {
            assert_eq!(
                hit.mask, 0,
                "{expected_cwe} must keep mask == 0 for {func_txt}"
            );
        }
        assert!(
            might_contain_py_framework_sink(snippet),
            "prefilter missed Python sink snippet: {snippet}"
        );
    }

    // 3. Clean non-sink code is rejected by prefilter.
    assert!(!might_contain_py_framework_sink(
        "def total(xs):\n    return sum(xs)\n"
    ));
}
