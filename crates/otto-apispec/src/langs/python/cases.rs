//! Shapes of registering routes that real programs use, each as a small invented
//! program with all the routes it has.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use super::read_sources;
use crate::langs::script::{on_large_stack, Sources};

/// The program has exactly these routes. As in the finished collection, a route
/// for every method stands for the five usual ones, and one that is there twice
/// counts once.
pub(super) fn check(files: &[(&str, &str)], expected: &[&str]) {
    let texts: BTreeMap<String, String> = files
        .iter()
        .map(|(rel, text)| ((*rel).to_owned(), (*text).to_owned()))
        .collect();
    let paths: BTreeSet<String> = texts.keys().cloned().collect();
    let found =
        on_large_stack(|| read_sources(Sources { texts, paths }, Arc::new(AtomicBool::new(false))));
    let mut routes: BTreeSet<String> = BTreeSet::new();
    for op in &found.ops {
        let methods = match op.method.as_str() {
            "ANY" => vec!["GET", "POST", "PUT", "PATCH", "DELETE"],
            one => vec![one],
        };
        routes.extend(methods.iter().map(|m| format!("{m} {}", op.path)));
    }
    let routes: Vec<String> = routes.into_iter().collect();
    assert_eq!(routes, expected, "{:?}", found.needs_look);
}

#[test]
fn flask_blueprints_found_in_a_package() {
    check(
        &[
            ("requirements.txt", r#"flask==3.0"#),
            (
                "run.py",
                r#"from myapp import create_app
app = create_app()
if __name__ == '__main__':
    app.run()
"#,
            ),
            (
                "myapp/__init__.py",
                r#"import os, pkgutil, importlib, inspect
from flask import Flask, Blueprint
from .registry import blueprints
from werkzeug.utils import find_modules, import_string
from glob import glob
from pathlib import Path

def create_app(config=None):
    app = Flask(__name__)
    app.config['PREFIX'] = '/api'
    register_blueprints(app)
    from . import errors, plain
    plain.init_app(app)
    for name in find_modules('myapp.views', recursive=True):
        mod = import_string(name)
        if hasattr(mod, 'bp'):
            app.register_blueprint(mod.bp, url_prefix='/fm')
    for _, name, ispkg in pkgutil.iter_modules([os.path.join(os.path.dirname(__file__), 'plug')]):
        module = importlib.import_module(f'myapp.plug.{name}')
        for attr in dir(module):
            obj = getattr(module, attr)
            if isinstance(obj, Blueprint):
                app.register_blueprint(obj)
    for f in Path(__file__).parent.joinpath('globbed').glob('*.py'):
        if f.stem == '__init__':
            continue
        m = importlib.import_module('myapp.globbed.' + f.stem)
        for n, o in inspect.getmembers(m, lambda x: isinstance(x, Blueprint)):
            app.register_blueprint(o, url_prefix='/gl')
    for f in os.listdir(os.path.dirname(__file__) + '/listed'):
        if f.endswith('.py') and not f.startswith('_'):
            m = __import__('myapp.listed.' + f[:-3], fromlist=['bp'])
            app.register_blueprint(m.bp, url_prefix='/ls')
    return app

def register_blueprints(app):
    for bp in blueprints:
        app.register_blueprint(bp, url_prefix=app.config['PREFIX'] + (bp.url_prefix or ''))
"#,
            ),
            (
                "myapp/registry.py",
                r#"from .a import bp as a_bp
from .b import b
blueprints = (a_bp, b)
"#,
            ),
            (
                "myapp/a.py",
                r#"from flask import Blueprint
from functools import partial
bp = Blueprint('a', __name__, url_prefix='/a')

@bp.route('/', methods=['GET', 'POST'])
def idx():
    return {}

@bp.get('/g')
@bp.get('/g2')
def g():
    return {}
route = partial(bp.route, methods=['PUT'])
@route('/part')
def p():
    return {}
child = Blueprint('c', __name__, url_prefix='/c')
child.add_url_rule('/x', view_func=g)
bp.register_blueprint(child)
"#,
            ),
            (
                "myapp/b.py",
                r#"from flask import Blueprint
from flask.views import MethodView, View
b = Blueprint('b', __name__)
class Item(MethodView):
    init_every_request = False
    def get(self, id):
        return {}
    def delete(self, id):
        return {}
def register_api(bp, view, endpoint, url, pk='id'):
    f = view.as_view(endpoint)
    bp.add_url_rule(url, defaults={pk: None}, view_func=f, methods=['GET'])
    bp.add_url_rule(f'{url}/<int:{pk}>', view_func=f, methods=['GET','DELETE'])
register_api(b, Item, 'item', '/items')
for name in ('red','blue'):
    b.add_url_rule('/' + name, name, lambda: {}, methods=('GET',))
"#,
            ),
            ("myapp/errors.py", r#""#),
            (
                "myapp/plain.py",
                r#"def home():
    return 'x'
URLS = {'/h1': home, '/h2': home}
def init_app(app):
    app.add_url_rule('/home', 'home', home)
    for u, v in URLS.items():
        app.add_url_rule(u, view_func=v)
    @app.route('/inner', strict_slashes=False)
    def inner():
        return ''
    app.url_map.add(__import__('werkzeug').routing.Rule('/rule', endpoint='home', methods=['GET']))
"#,
            ),
            ("myapp/views/__init__.py", r#""#),
            (
                "myapp/views/v.py",
                r#"from flask import Blueprint
bp = Blueprint('v', __name__)
@bp.route('/v')
def v():
    return ''
"#,
            ),
            ("myapp/plug/__init__.py", r#""#),
            (
                "myapp/plug/p.py",
                r#"from flask import Blueprint
thing = Blueprint('p', __name__, url_prefix='/plug')
@thing.route('/p')
def v():
    return ''
"#,
            ),
            ("myapp/globbed/__init__.py", r#""#),
            (
                "myapp/globbed/q.py",
                r#"from flask import Blueprint
q = Blueprint('q', __name__)
@q.route('/q')
def v():
    return ''
"#,
            ),
            ("myapp/listed/__init__.py", r#""#),
            (
                "myapp/listed/l.py",
                r#"from flask import Blueprint
bp = Blueprint('l', __name__)
@bp.route('/l')
def v():
    return ''
"#,
            ),
        ],
        &[
            "DELETE /api/items/{id}",
            "GET /api/a/",
            "GET /api/a/c/x",
            "GET /api/a/g",
            "GET /api/a/g2",
            "GET /api/blue",
            "GET /api/items",
            "GET /api/items/{id}",
            "GET /api/red",
            "GET /fm/v",
            "GET /gl/q",
            "GET /h1",
            "GET /h2",
            "GET /home",
            "GET /inner",
            "GET /ls/l",
            "GET /plug/p",
            "GET /rule",
            "GET /static/{path}",
            "POST /api/a/",
            "PUT /api/a/part",
        ],
    );
}

#[test]
fn fastapi_in_a_class() {
    check(
        &[
            ("requirements.txt", r#"fastapi"#),
            (
                "main.py",
                r#"import uvicorn
from app.server import Server
if __name__ == '__main__':
    uvicorn.run(Server().app)
"#,
            ),
            ("app/__init__.py", r#""#),
            (
                "app/server.py",
                r#"from fastapi import FastAPI, APIRouter, Depends
from starlette.routing import Route, Mount
from .api import router as api_router, versions
from .crud import CRUDRouter, UserView
from . import modules
import importlib, pkgutil

class Server:
    def __init__(self):
        self.app = FastAPI(root_path='/ignored')
        self._routes()
    def _routes(self):
        self.app.include_router(api_router, prefix='/api')
        for v, r in versions.items():
            self.app.include_router(r, prefix=f'/{v}')
        self.app.include_router(CRUDRouter('potato'))
        self.app.add_api_route('/added', self.added, methods=['GET', 'POST'])
        self.app.api_route('/apir', methods=['PUT'])(self.added)
        self.app.router.add_api_route('/viarouter', self.added)
        self.app.routes.append(Route('/raw', self.added))
        self.app.mount('/sub', sub)
        for mod in pkgutil.iter_modules(modules.__path__):
            m = importlib.import_module(f'{modules.__name__}.{mod.name}')
            if router := getattr(m, 'router', None):
                self.app.include_router(router, prefix='/mod')
        self.app.include_router(UserView().router)
    async def added(self):
        return {}
sub = FastAPI()
@sub.get('/s')
def s():
    return 1
"#,
            ),
            (
                "app/api/__init__.py",
                r#"from fastapi import APIRouter
from . import users
router = APIRouter(prefix='/v0')
router.include_router(users.router, prefix='/users', tags=['u'])
[router.include_router(r) for r in (users.extra,)]
versions = {'v1': users.router, 'v2': users.extra}
"#,
            ),
            (
                "app/api/users.py",
                r#"from fastapi import APIRouter
router = APIRouter()
extra = APIRouter(prefix='/extra')
@router.get('')
def l():
    return []
@router.get('/{user_id:int}')
def o(user_id: int):
    return []
@extra.websocket('/ws')
async def ws(w):
    pass
@extra.patch(path='/p')
def p():
    return 1
def deco(path):
    def wrap(fn):
        return extra.post(path, response_model=None)(fn)
    return wrap
@deco('/deco')
def d():
    return 1
"#,
            ),
            (
                "app/crud.py",
                r#"from fastapi import APIRouter
class CRUDRouter(APIRouter):
    def __init__(self, name, **kw):
        super().__init__(prefix='/' + name, **kw)
        super().add_api_route('', self.all, methods=['GET'])
        self.add_api_route('/{item_id}', self.one, methods=['GET'])
        @self.delete('/{item_id}')
        def rm(item_id: str):
            return 1
    def all(self):
        return []
    def one(self, item_id: int):
        return {}
class UserView:
    def __init__(self):
        self.router = APIRouter(prefix='/view')
        self.router.get('/me')(self.me)
    def me(self):
        return {}
"#,
            ),
            ("app/modules/__init__.py", r#""#),
            (
                "app/modules/m1.py",
                r#"from fastapi import APIRouter
router = APIRouter()
@router.head('/hd')
@router.get('/hd')
def h():
    return 1
"#,
            ),
        ],
        &[
            "DELETE /potato/{item_id}",
            "GET /added",
            "GET /api/v0/users",
            "GET /api/v0/users/{user_id}",
            "GET /mod/hd",
            "GET /potato",
            "GET /potato/{item_id}",
            "GET /raw",
            "GET /sub/s",
            "GET /v1",
            "GET /v1/{user_id}",
            "GET /viarouter",
            "GET /view/me",
            "HEAD /mod/hd",
            "PATCH /api/v0/extra/p",
            "PATCH /v2/extra/p",
            "POST /added",
            "POST /api/v0/extra/deco",
            "POST /v2/extra/deco",
            "PUT /apir",
        ],
    );
}

#[test]
fn starlette_endpoints_and_mounts() {
    check(
        &[
            ("requirements.txt", r#"starlette"#),
            (
                "a.py",
                r#"from starlette.applications import Starlette
from starlette.routing import Route, Mount, Router, Host, WebSocketRoute
from starlette.endpoints import HTTPEndpoint
from starlette.staticfiles import StaticFiles
from starlette.responses import JSONResponse
async def h(request):
    return JSONResponse({})
class E(HTTPEndpoint):
    async def get(self, request):
        return JSONResponse({})
    async def post(self, request):
        return JSONResponse({})
class C:
    async def __call__(self, scope, receive, send):
        pass
inner = Router()
inner.add_route('/i', h)
inner.routes.append(Route('/j', h, methods=['PUT']))
inner.mount('/deep', app=Router([Route('/k', E)]))
routes = [Route('/', h), Route('/e/{id:int}', E), Mount('/m', routes=[Route('/', h), Route('/n', h, methods=['POST'])]), Mount('/in', inner), Mount('/static', StaticFiles(directory='s'), name='s'), WebSocketRoute('/ws', h)]
routes += [Route(f'/l/{x}', h) for x in ('a', 'b')]
routes.extend([Route('/ext', h)])
app = Starlette(routes=routes)
app.add_route('/late', h, methods=['GET', 'DELETE'])
app.router.routes.append(Route('/rr', h))
app.mount('/mm', Starlette(routes=[Route('/z', h)]))
@app.route('/old')
async def old(request):
    return JSONResponse({})
"#,
            ),
        ],
        &[
            "DELETE /late",
            "GET /",
            "GET /e/{id}",
            "GET /ext",
            "GET /in/deep/k",
            "GET /in/i",
            "GET /l/a",
            "GET /l/b",
            "GET /late",
            "GET /m/",
            "GET /mm/z",
            "GET /old",
            "GET /rr",
            "GET /static/{path}",
            "POST /e/{id}",
            "POST /in/deep/k",
            "POST /m/n",
            "PUT /in/j",
        ],
    );
}

#[test]
fn tornado_decorator_that_collects_handlers() {
    check(
        &[
            ("requirements.txt", r#"tornado"#),
            (
                "a.py",
                r#"import tornado.web, tornado.ioloop
from tornado.web import RequestHandler, url, URLSpec, StaticFileHandler, RedirectHandler
from tornado.routing import RuleRouter, Rule, PathMatches
import handlers
class route:
    _routes = []
    def __init__(self, uri, name=None):
        self._uri = uri
    def __call__(self, _handler):
        self._routes.append(tornado.web.url(self._uri, _handler, name=_handler.__name__))
        return _handler
    @classmethod
    def get_routes(cls):
        return cls._routes
@route(r'/deco/(\d+)')
class D(RequestHandler):
    def get(self, i):
        self.write({})
class Base(RequestHandler):
    def get(self):
        self.write({})
class Kid(Base):
    def post(self):
        self.write({})
class App(tornado.web.Application):
    def __init__(self):
        hs = [(r'/', Base), url(r'/kid/?', Kid, name='k'), URLSpec(r'/spec/(?P<x>[^/]+)', Base), (r'/st/(.*)', StaticFileHandler, dict(path='s')), (r'/old', RedirectHandler, {'url': '/'})]
        hs += route.get_routes()
        hs.extend(handlers.urls)
        super(App, self).__init__(hs, debug=True)
app = App()
app.add_handlers(r'.*$', [(r'/later', Base)])
app.add_handlers(r'api.x.com', [(r'/hosted', Base)])
"#,
            ),
            (
                "handlers/__init__.py",
                r#"from .u import urls as u
from .w import urls as w
urls = u + w
prefix = '/pre'
urls = [(prefix + p[0], ) + p[1:] for p in urls]
"#,
            ),
            (
                "handlers/u.py",
                r#"from tornado.web import RequestHandler
class U(RequestHandler):
    SUPPORTED_METHODS = ('GET', 'POST')
    async def get(self):
        self.write({})
    post = get
urls = [('/u', U)]
"#,
            ),
            (
                "handlers/w.py",
                r#"from tornado.web import RequestHandler
class W(RequestHandler):
    def put(self):
        self.write({})
urls = [('/w', W)]
"#,
            ),
        ],
        &[
            "GET /",
            "GET /deco/{i}",
            "GET /hosted",
            "GET /kid",
            "GET /later",
            "GET /old",
            "GET /pre/u",
            "GET /spec/{x}",
            "GET /st/{path}",
            "POST /kid",
            "POST /pre/u",
            "PUT /pre/w",
        ],
    );
}

#[test]
fn fastapi_modules_of_a_package() {
    check(
        &[
            ("requirements.txt", r#"fastapi"#),
            (
                "main.py",
                r#"from fastapi import FastAPI
import modules, pkgutil, importlib
app = FastAPI()
for mod in pkgutil.iter_modules(modules.__path__):
    m = importlib.import_module(f'{modules.__name__}.{mod.name}')
    app.include_router(m.router)
"#,
            ),
            ("modules/__init__.py", r#""#),
            (
                "modules/m1.py",
                r#"from fastapi import APIRouter
router = APIRouter()
@router.head('/hd')
@router.get('/hd')
def h():
    return 1
"#,
            ),
        ],
        &["GET /hd", "HEAD /hd"],
    );
}

#[test]
fn sanic_groups_and_views() {
    check(
        &[
            ("requirements.txt", r#"sanic"#),
            (
                "server.py",
                r#"from sanic import Sanic, Blueprint
from sanic.views import HTTPMethodView
from sanic.response import json
from blue import api, bps
from sanic.blueprint_group import BlueprintGroup
def create():
    app = Sanic('x')
    app.blueprint(api)
    app.blueprint(bps, url_prefix='/more')
    app.blueprint([b3])
    app.add_route(V.as_view(), '/v/<id:int>')
    app.add_route(h, '/h', methods=['GET', 'POST'])
    app.static('/st', './st')
    app.static('/one.png', './one.png')
    app.router.add('/x', ['GET'], h)
    for m in ('get', 'put'):
        getattr(app, m)('/dyn')(h)
    grp = BlueprintGroup(url_prefix='/g', version=2)
    grp.append(b4)
    grp.extend([b5])
    app.blueprint(grp)
    return app
async def h(request):
    return json({})
class V(HTTPMethodView):
    decorators = []
    async def get(self, request, id):
        return json({})
    async def delete(self, request, id):
        return json({})
b3 = Blueprint('b3', url_prefix='/b3', version=1)
b3.add_route(h, '/a')
@b3.route('/ver', version=3)
async def z(request):
    return json({})
b4 = Blueprint('b4')
b5 = Blueprint('b5', url_prefix='b5')
@b4.get('/four')
async def f(request):
    return json({})
@b5.get('/five', name='q', strict_slashes=True)
async def f5(request):
    return json({})
b6 = b5.copy('b6', url_prefix='/six')
app = create()
app.blueprint(b6)
"#,
            ),
            (
                "blue.py",
                r#"from sanic import Blueprint
from sanic.response import json
a = Blueprint('a', url_prefix='/a')
b = Blueprint('b', url_prefix='/b')
bps = Blueprint.group(b)
api = Blueprint.group(a, Blueprint.group(b, url_prefix='/in'), url_prefix='/api', version=1, version_prefix='/api/v')
@a.get('/<name:str>')
async def x(request, name):
    return json({})
@b.post('/<p:path>')
async def y(request, p):
    return json({})
@b.websocket('/ws')
async def w(request, ws):
    pass
"#,
            ),
        ],
        &[
            "DELETE /v/{id}",
            "GET /api/v1/api/a/{name}",
            "GET /dyn",
            "GET /h",
            "GET /one.png",
            "GET /six/five",
            "GET /st/{path}",
            "GET /v/{id}",
            "GET /v1/b3/a",
            "GET /v2/g/b5/five",
            "GET /v2/g/four",
            "GET /v3/b3/ver",
            "GET /x",
            "POST /api/v1/api/in/b/{p}",
            "POST /h",
            "POST /more/b/{p}",
            "PUT /dyn",
        ],
    );
}

#[test]
fn falcon_suffixes() {
    check(
        &[
            ("requirements.txt", r#"falcon"#),
            (
                "app.py",
                r#"import falcon, falcon.asgi
from res import Things, ROUTES, setup
class Health:
    def on_get(self, req, resp):
        resp.media = {}
    def on_get_deep(self, req, resp, x):
        resp.media = {}
    def on_post_deep(self, req, resp, x):
        resp.media = {}
class Service(falcon.App):
    def __init__(self):
        super().__init__(middleware=[])
        h = Health()
        self.add_route('/health', h)
        self.add_route('/health/{x:int}', h, suffix='deep')
        for path, res in ROUTES:
            self.add_route(path, res)
        self.add_static_route('/files', '/tmp')
        setup(self, prefix='/s')
        self.add_sink(self.sink, prefix='/sink')
        api = self
        for r in [Things()]:
            for u in r.urls:
                api.add_route(u, r)
    def sink(self, req, resp):
        resp.media = {}
application = Service()
"#,
            ),
            (
                "res.py",
                r#"class Things:
    urls = ['/t1', '/t2/{id}']
    def on_get(self, req, resp, id=None):
        resp.media = {}
    def on_delete(self, req, resp, **kw):
        resp.media = {}
class Base:
    def on_get(self, req, resp):
        resp.media = {}
class Kid(Base):
    route = '/kid'
    async def on_put(self, req, resp):
        resp.media = {}
ROUTES = [('/r', Kid()), (Kid.route, Kid())]
def setup(app, prefix=''):
    app.add_route(prefix + '/x', Base())
    app.add_route(f'{prefix}/y/{{name}}', Base())
"#,
            ),
        ],
        &[
            "DELETE /sink/{path}",
            "DELETE /t1",
            "DELETE /t2/{id}",
            "GET /files/{path}",
            "GET /health",
            "GET /health/{x}",
            "GET /kid",
            "GET /r",
            "GET /s/x",
            "GET /s/y/{name}",
            "GET /sink/{path}",
            "GET /t1",
            "GET /t2/{id}",
            "PATCH /sink/{path}",
            "POST /health/{x}",
            "POST /sink/{path}",
            "PUT /kid",
            "PUT /r",
            "PUT /sink/{path}",
        ],
    );
}

#[test]
fn litestar_lists_of_paths_and_methods() {
    check(
        &[
            ("requirements.txt", r#"litestar"#),
            (
                "app.py",
                r#"from litestar import Litestar, Router, Controller, get, post, route, put, delete, HttpMethod
from litestar.static_files import create_static_files_router
from litestar.handlers import HTTPRouteHandler
from ctl import handlers, C, make
import ctl
@get(['/a', '/b'])
async def ab() -> dict:
    return {}
@route('/r', http_method=[HttpMethod.GET, 'POST'])
async def r() -> dict:
    return {}
@HTTPRouteHandler('/hr', http_method='PATCH')
async def hr() -> dict:
    return {}
r1 = Router(path='/one', route_handlers=[ab])
r1.register(C)
r2 = Router('/two', route_handlers=[r1, *handlers])
app = Litestar(route_handlers=[r, hr, r2, create_static_files_router(path='/static', directories=['s']), *make()], path='/root')
app.register(ctl.late)
"#,
            ),
            (
                "ctl.py",
                r#"from litestar import Controller, get, post, delete
class Base(Controller):
    @get()
    async def l(self) -> list[int]:
        return []
class C(Base):
    path = '/c'
    @post('/{i:int}', status_code=202)
    async def m(self, i: int) -> None: ...
class D(Base):
    path = 'd'
@delete('/x/{p:path}')
async def x(p: str) -> None: ...
handlers = [D, x]
@get('/late')
async def late() -> str:
    return ''
def make():
    @get('/made')
    async def made() -> str:
        return ''
    return [made]
"#,
            ),
        ],
        &[
            "DELETE /root/two/x/{p}",
            "GET /root/late",
            "GET /root/made",
            "GET /root/r",
            "GET /root/static/{path}",
            "GET /root/two/d",
            "GET /root/two/one/a",
            "GET /root/two/one/b",
            "GET /root/two/one/c",
            "PATCH /root/hr",
            "POST /root/r",
            "POST /root/two/one/c/{i}",
        ],
    );
}

#[test]
fn bottle_routes_from_a_table_of_classes() {
    check(
        &[
            ("requirements.txt", r#"bottle==0.12.25"#),
            (
                "server.py",
                r#"import bottle
from bottle import Bottle, request, response, abort
class Resource(object):
    resource_type = None
    def __init__(self, server): self.server = server
TYPES = ['network', 'subnet', 'virtual-machine']
class Server(object):
    def __init__(self):
        self.api_bottle = bottle.Bottle()
        self._resource_classes = {}
        self.route('/', 'GET', self.homepage)
        self.route('/fq', 'POST', self.fq)
        for res in TYPES:
            obj = res.replace('-', '_')
            self.route('/%ss' % (res), 'GET', getattr(self, '%s_list' % obj, self.generic))
            self.route('/%ss' % res, 'POST', self.generic)
            self.route('/%s/<id>' % res, 'GET', self.generic)
            self.route('/{}/<id>'.format(res), 'PUT', self.generic)
            self.route(f'/{res}/<id>', 'DELETE', self.generic)
        for act in self._gen_actions():
            uri, method = act
            self.route(uri, method, getattr(self, 'http_' + uri.strip('/')))
    def _gen_actions(self):
        return [('/ref-update', 'POST'), ('/prop-get', 'GET')]
    def route(self, uri, method, handler):
        @self.api_bottle.route(uri, method)
        def handler_trap(*args, **kwargs):
            try:
                return handler(*args, **kwargs)
            except Exception as e:
                abort(500, str(e))
    def homepage(self): return {'a': 1}
    def fq(self): return {'u': request.json['x']}
    def generic(self, id=None): return {}
    def http_ref_update(self): return {}
def main():
    s = Server()
    bottle.run(app=s.api_bottle)
if __name__ == '__main__':
    main()
"#,
            ),
        ],
        &[
            "DELETE /network/{id}",
            "DELETE /subnet/{id}",
            "DELETE /virtual-machine/{id}",
            "GET /",
            "GET /network/{id}",
            "GET /networks",
            "GET /prop-get",
            "GET /subnet/{id}",
            "GET /subnets",
            "GET /virtual-machine/{id}",
            "GET /virtual-machines",
            "POST /fq",
            "POST /networks",
            "POST /ref-update",
            "POST /subnets",
            "POST /virtual-machines",
            "PUT /network/{id}",
            "PUT /subnet/{id}",
            "PUT /virtual-machine/{id}",
        ],
    );
}

#[test]
fn aiohttp_tables_and_sub_applications() {
    check(
        &[
            ("requirements.txt", r#"aiohttp"#),
            (
                "main.py",
                r#"from aiohttp import web
from views import routes, V, setup_routes
import views
async def init():
    app = web.Application()
    app.add_routes(routes)
    app.router.add_get('/a', h, name='a')
    app.router.add_route('*', '/any', h)
    app.router.add_view('/v/{id}', V)
    app.add_routes([web.get('/g', h), web.view('/v2', V), web.static('/st', 's'), web.post(r'/n/{x:\\d+}', h)])
    setup_routes(app)
    res = app.router.add_resource('/res')
    res.add_route('GET', h)
    res.add_route('PUT', h)
    cors = __import__('aiohttp_cors').setup(app)
    r = cors.add(app.router.add_resource('/cors'))
    cors.add(r.add_route('POST', h))
    sub = web.Application()
    sub.router.add_routes(views.more)
    app.add_subapp('/sub/', sub)
    app.router.register_resource(web.StaticResource('/sr', '.'))
    return app
async def h(request):
    return web.json_response({})
web.run_app(init())
"#,
            ),
            (
                "views.py",
                r#"from aiohttp import web
routes = web.RouteTableDef()
more = web.RouteTableDef()
@routes.get('/d')
async def d(request):
    return web.json_response({})
@routes.view('/dv')
class V(web.View):
    async def get(self):
        return web.json_response({})
    async def delete(self):
        return web.json_response({})
@more.patch('/m')
async def m(request):
    return web.json_response({})
routes.static('/rs', 'x')
TABLE = [('GET', '/t1', d), ('PUT', '/t2', d)]
def setup_routes(app):
    for t in TABLE:
        app.router.add_route(*t)
    for name, fn in {'k': d}.items():
        app.router.add_get(f'/x/{name}', fn)
"#,
            ),
        ],
        &[
            "DELETE /any",
            "DELETE /dv",
            "DELETE /v/{id}",
            "DELETE /v2",
            "GET /a",
            "GET /any",
            "GET /d",
            "GET /dv",
            "GET /g",
            "GET /res",
            "GET /rs/{path}",
            "GET /sr/{path}",
            "GET /st/{path}",
            "GET /t1",
            "GET /v/{id}",
            "GET /v2",
            "GET /x/k",
            "PATCH /any",
            "PATCH /sub/m",
            "POST /any",
            "POST /cors",
            "POST /n/{x}",
            "PUT /any",
            "PUT /res",
            "PUT /t2",
        ],
    );
}

#[test]
fn flask_restful_with_two_prefixes() {
    check(
        &[
            (
                "requirements.txt",
                r#"flask
flask-restful
flask-restx"#,
            ),
            (
                "app.py",
                r#"from flask import Flask, Blueprint
from flask_restful import Api, Resource
from flask_restx import Api as XApi, Namespace, Resource as XR
from resources import *
import resources
app = Flask(__name__)
bp = Blueprint('api', __name__, url_prefix='/api')
api = Api(bp, prefix='/v1')
class T(Resource):
    def get(self, id=None):
        return {}
    def put(self, id):
        return {}
api.add_resource(T, '/t', '/t/<int:id>', endpoint='t')
for cls in RES:
    api.add_resource(cls, *cls.urls)
resources.init(api)
app.register_blueprint(bp)
x = XApi(app, prefix='/x', doc='/docs')
ns = Namespace('cats', path='/kitty')
ns2 = x.namespace('dogs')
@ns.route('/', '/all')
class L(XR):
    def get(self):
        return []
@ns2.route('/<id>')
class M(XR):
    def delete(self, id):
        return []
x.add_namespace(ns)
@x.route('/top')
class N(XR):
    def post(self):
        return []
"#,
            ),
            (
                "resources.py",
                r#"from flask_restful import Resource
class A(Resource):
    urls = ('/ra',)
    def get(self):
        return {}
class B(Resource):
    urls = ('/rb', '/rb/<id>')
    def post(self, id=None):
        return {}
RES = [A, B]
class Z(Resource):
    @classmethod
    def reg(cls, api, url):
        api.add_resource(cls, url)
    def get(self):
        return {}
def init(api):
    Z.reg(api, '/z')
"#,
            ),
        ],
        &[
            "DELETE /x/dogs/{id}",
            "GET /api/v1/ra",
            "GET /api/v1/t",
            "GET /api/v1/t/{id}",
            "GET /api/v1/z",
            "GET /static/{path}",
            "GET /x/kitty/",
            "GET /x/kitty/all",
            "POST /api/v1/rb",
            "POST /api/v1/rb/{id}",
            "POST /x/top",
            "PUT /api/v1/t",
            "PUT /api/v1/t/{id}",
        ],
    );
}

#[test]
fn fastapi_utils_and_a_lifespan() {
    check(
        &[
            (
                "pyproject.toml",
                r#"[project]
dependencies=["fastapi","fastapi-utils","fastapi-versioning"]
"#,
            ),
            (
                "src/pkg/main.py",
                r#"from contextlib import asynccontextmanager
from fastapi import FastAPI, APIRouter
from pkg.settings import settings
from pkg.routers import all_routers
from pkg import routers
from fastapi.staticfiles import StaticFiles
@asynccontextmanager
async def lifespan(app):
    app.include_router(late, prefix='/lf')
    yield
late = APIRouter()
@late.get('/x')
def x():
    return 1
def get_app() -> FastAPI:
    application = FastAPI(lifespan=lifespan, docs_url=None)
    for r in all_routers:
        application.include_router(r, prefix=settings.API_V1_STR)
    application.include_router(routers.tagged.router, prefix=f'{settings.api.prefix}/tg')
    application.mount('/static', StaticFiles(directory='s'), name='s')
    if settings.debug:
        application.include_router(dbg)
    @application.exception_handler(ValueError)
    async def eh(r, e): ...
    @application.get('/inner')
    def inner():
        return 1
    return application
dbg = APIRouter(prefix='/dbg')
@dbg.get('/')
def d():
    return 1
app = get_app()
"#,
            ),
            ("src/pkg/__init__.py", r#""#),
            (
                "src/pkg/settings.py",
                r#"from pydantic_settings import BaseSettings
from pydantic import BaseModel, Field
class ApiPrefix(BaseModel):
    prefix: str = '/api'
class Settings(BaseSettings):
    API_V1_STR: str = '/api/v1'
    debug: bool = False
    api: ApiPrefix = ApiPrefix()
    name: str = Field(default='/nm')
settings = Settings()
"#,
            ),
            (
                "src/pkg/routers/__init__.py",
                r#"from .a import router as a
from .b import router as b
from . import tagged
all_routers = [a, b]
__all__ = ['all_routers']
"#,
            ),
            (
                "src/pkg/routers/a.py",
                r#"from fastapi import APIRouter
from pkg.settings import settings
router = APIRouter(prefix=settings.name, tags=['a'])
class Ctl:
    @router.get('/st')
    @staticmethod
    def st():
        return 1
"#,
            ),
            (
                "src/pkg/routers/b.py",
                r#"from fastapi import APIRouter
from fastapi_utils.cbv import cbv
router = APIRouter()
@cbv(router)
class V:
    @router.get('/cbv')
    def g(self):
        return 1
ROUTES = {'/k1': lambda: 1, '/k2': lambda: 2}
for path, fn in ROUTES.items():
    router.add_api_route(path=path, endpoint=fn, methods=['POST'])
"#,
            ),
            (
                "src/pkg/routers/tagged.py",
                r#"from fastapi import APIRouter
router = APIRouter()
sub = APIRouter()
@sub.put('/s/{x:path}')
def s(x: str):
    return 1
router.include_router(sub)
"#,
            ),
        ],
        &[
            "GET /api/v1/cbv",
            "GET /api/v1/nm/st",
            "GET /dbg/",
            "GET /inner",
            "GET /lf/x",
            "GET /static/{path}",
            "POST /api/v1/k1",
            "POST /api/v1/k2",
            "PUT /api/tg/s/{x}",
        ],
    );
}

#[test]
fn fastapi_prefix_from_settings() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
pydantic-settings
"#,
            ),
            (
                "app/core/config.py",
                r#"from pydantic import computed_field, AnyUrl
from pydantic_settings import BaseSettings, SettingsConfigDict
from typing import Literal
class Settings(BaseSettings):
    model_config = SettingsConfigDict(env_file='.env')
    API_V1_STR: str = "/api/v1"
    BASE: str
    ENVIRONMENT: Literal['local','prod'] = 'local'
    @computed_field
    @property
    def pre(self) -> str:
        return f"{self.API_V1_STR}/pre"
def get_settings():
    return Settings()
settings = Settings()  # type: ignore
"#,
            ),
            (
                "app/api/main.py",
                r#"from fastapi import APIRouter
from app.api.routes import items, private
from app.core.config import settings
api_router = APIRouter()
api_router.include_router(items.router)
if settings.ENVIRONMENT == "local":
    api_router.include_router(private.router)
else:
    @api_router.get('/onlyprod')
    def op(): return 1
"#,
            ),
            (
                "app/api/routes/items.py",
                r#"from fastapi import APIRouter
router = APIRouter(prefix='/items')
@router.get('/')
def f(): return 1
"#,
            ),
            (
                "app/api/routes/private.py",
                r#"from fastapi import APIRouter
router = APIRouter(prefix='/private')
@router.post('/users/')
def f(): return 1
"#,
            ),
            (
                "app/main.py",
                r#"from fastapi import FastAPI
from app.api.main import api_router
from app.core.config import settings, get_settings
app = FastAPI(openapi_url=f"{settings.API_V1_STR}/openapi.json")
app.include_router(api_router, prefix=settings.API_V1_STR)
app.include_router(api_router, prefix=get_settings().pre)
"#,
            ),
        ],
        &[
            "GET /api/v1/items/",
            "GET /api/v1/pre/items/",
            "POST /api/v1/pre/private/users/",
            "POST /api/v1/private/users/",
        ],
    );
}

#[test]
fn fastapi_users_and_a_root_path() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
fastapi-users
"#,
            ),
            (
                "main.py",
                r#"from fastapi import FastAPI, APIRouter
from fastapi.routing import APIRoute
from fastapi_users import FastAPIUsers
from fastapi_crudrouter import MemoryCRUDRouter
from pydantic import BaseModel
class Item(BaseModel):
    id: int
    n: str
fastapi_users = FastAPIUsers(None, [])
app = FastAPI(root_path='/rp')
app.include_router(fastapi_users.get_auth_router(be), prefix='/auth/jwt', tags=['auth'])
app.include_router(fastapi_users.get_register_router(Item, Item), prefix='/auth')
app.include_router(MemoryCRUDRouter(schema=Item, prefix='/items'))
class Base:
    def __init__(self, prefix):
        self.router = APIRouter(prefix=prefix)
        self.router.add_api_route('/list', self.list, methods=['GET'])
        self.extra()
    def extra(self): ...
    def list(self): return []
class A(Base):
    def extra(self):
        self.router.post('/ex')(self.ex)
    def ex(self): return 1
for c in (A('/a'), Base(prefix='/b')):
    app.include_router(c.router)
routes = [APIRoute('/r1', lambda: 1, methods=['PUT'])]
app.include_router(APIRouter(routes=routes))
@app.api_route('/multi', methods=['GET','DELETE'])
def m(): return 1
"#,
            ),
        ],
        &[
            "DELETE /items",
            "DELETE /items/{item_id}",
            "DELETE /multi",
            "GET /a/list",
            "GET /b/list",
            "GET /items",
            "GET /items/{item_id}",
            "GET /multi",
            "POST /a/ex",
            "POST /auth/jwt/login",
            "POST /auth/jwt/logout",
            "POST /auth/register",
            "POST /items",
            "PUT /items/{item_id}",
            "PUT /r1",
        ],
    );
}

#[test]
fn flask_restx_namespaces() {
    check(
        &[
            (
                "requirements.txt",
                r#"flask
flask-restx
flask-classful
flask-appbuilder
flask-openapi3
"#,
            ),
            (
                "app.py",
                r#"from flask import Flask, Blueprint
from flask_restx import Api, Resource, Namespace
from flask_classful import FlaskView, route
app = Flask(__name__)
bp = Blueprint('api', __name__, url_prefix='/api/v1')
api = Api(bp, doc='/doc')
ns = Namespace('cats', description='x')
@ns.route('/', '/all')
class Cats(Resource):
    def get(self): return []
    def post(self): return {}, 201
@ns.route('/<int:id>')
class Cat(Resource):
    def delete(self, id): return '', 204
api.add_namespace(ns)
ns2 = api.namespace('dogs', path='/hounds')
@ns2.route('/x')
class X(Resource):
    def get(self): return 1
app.register_blueprint(bp)
class QuotesView(FlaskView):
    route_base = '/quotes'
    def index(self): return ''
    def get(self, id): return ''
    def post(self): return ''
    @route('/special', methods=['PUT'])
    def sp(self): return ''
    def random(self): return ''
QuotesView.register(app)
"#,
            ),
        ],
        &[
            "DELETE /api/v1/cats/{id}",
            "GET /api/v1/cats/",
            "GET /api/v1/cats/all",
            "GET /api/v1/hounds/x",
            "GET /quotes/",
            "GET /quotes/random/",
            "GET /quotes/{id}",
            "GET /static/{path}",
            "POST /api/v1/cats/",
            "POST /api/v1/cats/all",
            "POST /quotes/",
            "PUT /quotes/special",
        ],
    );
}

#[test]
fn flask_admin_views() {
    check(
        &[
            (
                "requirements.txt",
                r#"flask
flask-admin
"#,
            ),
            (
                "app.py",
                r#"from flask import Flask
from flask_admin import Admin, BaseView, expose
app = Flask(__name__)
admin = Admin(app)
class V(BaseView):
    @expose('/q')
    def q(self): return ''
admin.add_view(V(name='v'))
@app.route('/ok')
def ok(): return ''
"#,
            ),
        ],
        &["GET /ok", "GET /static/{path}"],
    );
}

#[test]
fn starlette_table_of_routes() {
    check(
        &[
            (
                "requirements.txt",
                r#"starlette
"#,
            ),
            (
                "app/main.py",
                r#"from starlette.applications import Starlette
from starlette.routing import Route, Mount, Router, WebSocketRoute, Host
from starlette.endpoints import HTTPEndpoint
from starlette.staticfiles import StaticFiles
from . import users, subs
from .urls import get_routes
class Home(HTTPEndpoint):
    async def get(self, r): ...
    async def post(self, r): ...
async def f(r): ...
routes = [Route('/', Home), Route('/f', f, methods=['PUT']), Mount('/users', routes=users.routes), Mount('/s', app=StaticFiles(directory='x'))]
routes += get_routes('/dyn')
routes.append(Mount('/v1', Router([Route('/{n:int}', f)])))
routes.extend([Route(p, f, name=p) for p in ('/l1', '/l2')])
def create():
    app = Starlette(debug=True, routes=[*routes, *subs.api()])
    app.add_route('/add', f, methods=['POST'])
    app.mount('/late', Starlette(routes=[Route('/x', f)]))
    app.router.routes.append(Route('/ap', f))
    return app
app = create()
"#,
            ),
            (
                "app/users.py",
                r#"from starlette.routing import Route, Mount
class Ctl:
    @classmethod
    def routes(cls):
        return [Route('/me', cls.me)]
    async def me(r): ...
routes = Ctl.routes() + [Mount('/{id}', routes=[Route('/posts', Ctl.me)])]
"#,
            ),
            (
                "app/subs.py",
                r#"from starlette.routing import Route
def api():
    yield Route('/y1', lambda r: None)
    yield from [Route('/y2', lambda r: None)]
"#,
            ),
            (
                "app/urls.py",
                r#"from starlette.routing import Route
def get_routes(prefix):
    async def g(r): ...
    return [Route(f'{prefix}/{x}', g) for x in ['a', 'b']]
"#,
            ),
        ],
        &[
            "GET /",
            "GET /ap",
            "GET /dyn/a",
            "GET /dyn/b",
            "GET /l1",
            "GET /l2",
            "GET /late/x",
            "GET /s/{path}",
            "GET /users/me",
            "GET /users/{id}/posts",
            "GET /v1/{n}",
            "GET /y1",
            "GET /y2",
            "POST /",
            "POST /add",
            "PUT /f",
        ],
    );
}

#[test]
fn tornado_url_objects_in_a_decorator() {
    check(
        &[
            (
                "requirements.txt",
                r#"tornado
"#,
            ),
            (
                "srv.py",
                r#"import tornado.web, tornado.ioloop
from tornado.web import url, URLSpec, Application
from handlers import Base, routes as rt
from tornado.routing import RuleRouter, Rule, PathMatches
class route(object):
    _routes = []
    def __init__(self, uri, name=None):
        self._uri = uri
    def __call__(self, h):
        self._routes.append(url(self._uri, h, name=h.__name__))
        return h
    @classmethod
    def get_routes(cls):
        return cls._routes
@route(r'/deco')
class D(Base):
    def get(self): ...
@route(r'/deco/(\d+)')
class D2(Base):
    def delete(self, i): ...
class App(tornado.web.Application):
    def __init__(self, base='/b'):
        handlers = [(r"/", D), URLSpec(r"/u/(?P<name>[^/]+)/?", D2), (r"/r", tornado.web.RedirectHandler, {'url': '/'})]
        handlers.extend(rt)
        handlers = [(base + h[0],) + tuple(h[1:]) if isinstance(h, tuple) else h for h in handlers]
        super(App, self).__init__(handlers + route.get_routes(), debug=True)
def main():
    app = App()
    app.add_handlers(r".*", [(r"/late", D)])
    app.listen(1)
if __name__ == '__main__':
    main()
"#,
            ),
            (
                "handlers.py",
                r#"import tornado.web
class Base(tornado.web.RequestHandler):
    pass
class Crud(Base):
    def initialize(self, m): self.m = m
    async def get(self, i=None): ...
    async def post(self): ...
routes = [(r"/crud", Crud, dict(m=1)), (r"/crud/([0-9]+)", Crud, dict(m=1))]
"#,
            ),
        ],
        &[
            "DELETE /deco/{i}",
            "DELETE /u/{name}",
            "GET /b/",
            "GET /b/crud",
            "GET /b/crud/{i}",
            "GET /b/r",
            "GET /deco",
            "GET /late",
            "POST /b/crud",
            "POST /b/crud/{i}",
        ],
    );
}

#[test]
fn aiohttp_application_of_a_module() {
    check(
        &[
            (
                "requirements.txt",
                r#"aiohttp
"#,
            ),
            (
                "m/__main__.py",
                r#"from aiohttp import web
from .app import init_app
web.run_app(init_app())
"#,
            ),
            (
                "m/app.py",
                r#"from aiohttp import web
from .routes import setup_routes, ROUTES
from . import views
from .api import table
async def init_app(argv=None):
    app = web.Application(middlewares=[])
    setup_routes(app)
    api = web.Application()
    api.add_routes(table)
    app.add_subapp('/api/', api)
    for m, p, h in ROUTES:
        app.router.add_route(m, p, h)
    app.router.add_static('/st/', path='x', name='st')
    res = app.router.add_resource('/res/{id}')
    res.add_route('GET', views.idx)
    res.add_route('*', views.V)
    app.router.add_get('/og{t:/?}', views.idx, allow_head=False)
    return app
"#,
            ),
            (
                "m/routes.py",
                r#"from . import views
ROUTES = [('GET', '/t1', views.idx), ('POST', '/t2', views.idx)]
def setup_routes(app):
    app.router.add_get('/', views.idx)
    app.router.add_view('/v', views.V)
    with app.router as r: pass
"#,
            ),
            (
                "m/views.py",
                r#"from aiohttp import web
async def idx(request): return web.json_response({})
class V(web.View):
    async def get(self): ...
    async def delete(self): ...
"#,
            ),
            (
                "m/api/__init__.py",
                r#"from aiohttp import web
from .a import routes as a
from .b import routes as b
table = [*a, *b]
"#,
            ),
            (
                "m/api/a.py",
                r#"from aiohttp import web
routes = web.RouteTableDef()
@routes.get('/a')
async def a(r): ...
@routes.view('/av')
class AV(web.View):
    async def put(self): ...
"#,
            ),
            (
                "m/api/b.py",
                r#"from aiohttp import web
async def b(r): ...
routes = [web.get('/b/{x:\\d+}', b), web.route('PATCH', '/b', b), web.view('/bv', b)]
"#,
            ),
        ],
        &[
            "DELETE /res/{id}",
            "DELETE /v",
            "GET /",
            "GET /api/a",
            "GET /api/b/{x}",
            "GET /api/bv",
            "GET /og{t}",
            "GET /res/{id}",
            "GET /st/{path}",
            "GET /t1",
            "GET /v",
            "PATCH /api/b",
            "POST /t2",
            "PUT /api/av",
        ],
    );
}

#[test]
fn sanic_view_classes() {
    check(
        &[
            (
                "requirements.txt",
                r#"sanic
"#,
            ),
            (
                "server.py",
                r#"from sanic import Sanic, Blueprint
from sanic.views import HTTPMethodView
from sanic.response import json
from api import api, attach
class V(HTTPMethodView):
    decorators = []
    async def get(self, request, id): return json({})
    def put(self, request, id): return json({})
def create_app(name='x'):
    app = Sanic(name)
    app.blueprint(api)
    attach(app)
    app.add_route(V.as_view(), '/v/<id:int>')
    app.static('/st', './s')
    app.static('/fav.ico', './fav.ico')
    @app.get('/g', version=2, name='q')
    async def g(request): return json({})
    @app.route('/multi/<p:path>', methods=frozenset({'POST','GET'}))
    async def m(request, p): return json({})
    @app.websocket('/ws')
    async def ws(r, w): ...
    return app
app = create_app()
if __name__=='__main__': app.run()
"#,
            ),
            (
                "api/__init__.py",
                r#"from sanic import Blueprint
from .a import bp as a
from .b import bp as b
from importlib import import_module
api = Blueprint.group(a, b, url_prefix='/api', version=1, version_prefix='/x/v')
def attach(app):
    for m in ('c', 'd'):
        mod = import_module(f'api.{m}')
        if hasattr(mod, 'bp'):
            app.blueprint(mod.bp, url_prefix='/att/' + m)
"#,
            ),
            (
                "api/a.py",
                r#"from sanic import Blueprint
bp = Blueprint('a', url_prefix='/a')
@bp.get('/')
async def r(request): ...
@bp.delete('/<name:str>/')
async def d(request, name): ...
"#,
            ),
            (
                "api/b.py",
                r#"from sanic import Blueprint
bp = Blueprint('b', url_prefix='b', version=3)
bp.add_route(lambda r: None, '/z', methods=['PATCH'])
"#,
            ),
            (
                "api/c.py",
                r#"from sanic import Blueprint
bp = Blueprint('c')
@bp.post('/pc')
async def r(request): ...
"#,
            ),
            (
                "api/d.py",
                r#"X = 1
"#,
            ),
        ],
        &[
            "DELETE /x/v1/api/a/{name}",
            "GET /fav.ico",
            "GET /multi/{p}",
            "GET /st/{path}",
            "GET /v/{id}",
            "GET /v2/g",
            "GET /x/v1/api/a",
            "PATCH /x/v3/api/b/z",
            "POST /att/c/pc",
            "POST /multi/{p}",
            "PUT /v/{id}",
        ],
    );
}

#[test]
fn falcon_subclass_of_the_app() {
    check(
        &[
            (
                "requirements.txt",
                r#"falcon
"#,
            ),
            (
                "app.py",
                r#"import falcon, falcon.asgi
from res import Things, Sink
from falcon_auth import x
class API(falcon.App):
    def __init__(self, cfg):
        super().__init__(middleware=[])
        self.cfg = cfg
        self.add_all()
    def add_all(self):
        t = Things()
        for p in ('/things', '/v1/things'):
            self.add_route(p, t)
        self.add_route('/things/{id:int}', t, suffix='one')
        self.add_route('/files/{p:path}', Sink())
        self.add_static_route('/dl', '/tmp')
        self.add_sink(t.sink, prefix='/sk')
        for r in ROUTES: self.add_route(r[0], r[1]())
class Cx:
    @falcon.before(lambda *a: None)
    def on_head(self, q, s): ...
    def on_get(self, q, s): s.media = {}
ROUTES = (('/cx', Cx),)
def main():
    return API({})
application = main()
"#,
            ),
            (
                "res.py",
                r#"class Base:
    def on_get(self, req, resp): resp.media = []
class Things(Base):
    def on_post(self, req, resp): ...
    def on_get_one(self, req, resp, id): ...
    def on_delete_one(self, req, resp, id): ...
    def sink(self, req, resp): resp.media = {}
class Sink(Base): pass
"#,
            ),
        ],
        &[
            "DELETE /sk/{path}",
            "DELETE /things/{id}",
            "GET /cx",
            "GET /dl/{path}",
            "GET /files/{p}",
            "GET /sk/{path}",
            "GET /things",
            "GET /things/{id}",
            "GET /v1/things",
            "HEAD /cx",
            "PATCH /sk/{path}",
            "POST /sk/{path}",
            "POST /things",
            "POST /v1/things",
            "PUT /sk/{path}",
        ],
    );
}

#[test]
fn bottle_default_app_mounts_and_merges() {
    check(
        &[
            ("requirements.txt", r#"bottle"#),
            (
                "app.py",
                r#"from bottle import default_app, Bottle, static_file, run
import views, api.users
from api import items
app = default_app()
app.mount('/v2', items.app)
app.merge(items.extra)
if __name__ == '__main__': run(app)
"#,
            ),
            (
                "views.py",
                r#"from bottle import route, get, post, view, error
@route('/')
@route('/home')
@view('home')
def home(): return dict(a=1)
@route('/form', method=['GET','POST'])
def form(): return 'x'
@route(['/a','/b'])
def ab(): return 'x'
@get('/static/<filename:path>')
def st(filename): return static_file(filename, root='x')
@route('/x/:name')
def old(name): return name
@route('/y/:num#[0-9]+#')
def old2(num): return num
@error(404)
def e(err): return 'no'
"#,
            ),
            ("api/__init__.py", r#""#),
            (
                "api/users.py",
                r#"import bottle
@bottle.get('/users')
def u(): return {}
bottle.route('/users/<id:int>', 'DELETE', lambda id: {})
bottle.route('/users/<id:int>', callback=u)
"#,
            ),
            (
                "api/items.py",
                r#"from bottle import Bottle
app = Bottle()
extra = Bottle()
@app.get('/items')
def l(): return {}
@extra.put('/extra')
def e(): return {}
"#,
            ),
        ],
        &[
            "DELETE /users/{id}",
            "GET /",
            "GET /a",
            "GET /b",
            "GET /form",
            "GET /home",
            "GET /static/{filename}",
            "GET /users",
            "GET /users/{id}",
            "GET /v2/items",
            "GET /x/{name}",
            "GET /y/{num}",
            "POST /form",
            "PUT /extra",
        ],
    );
}

#[test]
fn litestar_factory_with_imports_inside() {
    check(
        &[
            (
                "pyproject.toml",
                r#"[project]
dependencies=["litestar"]
"#,
            ),
            (
                "src/app/asgi.py",
                r#"from litestar import Litestar, Router, get, post, route, Controller, asgi
from litestar.static_files import create_static_files_router
from app.domain import route_handlers, plugins
from app.config import settings
def create_app() -> Litestar:
    from app.late import Late
    v1 = Router(path='/v1', route_handlers=[*route_handlers, Late])
    return Litestar(route_handlers=[v1, health, create_static_files_router(path='/static', directories=['a'])], path='/root', plugins=plugins)
@get(['/health', '/hz'], sync_to_thread=False)
def health() -> str: return ''
app = create_app()
"#,
            ),
            (
                "src/app/config.py",
                r#"settings=None
"#,
            ),
            (
                "src/app/late.py",
                r#"from litestar import Controller, get
class Late(Controller):
    path = '/late'
    @get()
    async def g(self) -> dict: ...
"#,
            ),
            (
                "src/app/domain/__init__.py",
                r#"from .users.controllers import UserController, BaseC
from litestar.plugins import InitPluginProtocol
class P(InitPluginProtocol):
    def on_app_init(self, app_config):
        from app.domain.extra import ex
        app_config.route_handlers.append(ex)
        app_config.route_handlers.extend([UserController])
        return app_config
route_handlers = [UserController]
plugins = [P()]
"#,
            ),
            (
                "src/app/domain/extra.py",
                r#"from litestar import get
@get('/ex')
async def ex() -> dict: ...
"#,
            ),
            (
                "src/app/domain/users/controllers.py",
                r#"from litestar import Controller, get, post, patch, route, HttpMethod
from . import urls
class BaseC(Controller):
    @get('/base')
    async def b(self) -> dict: ...
class UserController(BaseC):
    path = '/users'
    @get(path=urls.LIST)
    async def l(self) -> dict: ...
    @patch('/{user_id:uuid}')
    async def p(self, user_id) -> dict: ...
    @route(path='/r', http_method=[HttpMethod.PUT, HttpMethod.DELETE])
    async def r(self) -> None: ...
"#,
            ),
            (
                "src/app/domain/users/urls.py",
                r#"LIST = '/list'
"#,
            ),
            ("src/app/domain/users/__init__.py", r#""#),
            ("src/app/__init__.py", r#""#),
        ],
        &[
            "DELETE /root/users/r",
            "DELETE /root/v1/users/r",
            "GET /root/ex",
            "GET /root/health",
            "GET /root/hz",
            "GET /root/static/{path}",
            "GET /root/users/base",
            "GET /root/users/list",
            "GET /root/v1/late",
            "GET /root/v1/users/base",
            "GET /root/v1/users/list",
            "PATCH /root/users/{user_id}",
            "PATCH /root/v1/users/{user_id}",
            "PUT /root/users/r",
            "PUT /root/v1/users/r",
        ],
    );
}

#[test]
fn flask_paths_changed_by_expressions() {
    check(
        &[
            (
                "requirements.txt",
                r#"flask
"#,
            ),
            (
                "a.py",
                r#"import re
from flask import Flask
app = Flask(__name__)
P = re.compile(r'{(\w+)}')
def conv(p): return re.sub(r'{(\w+):int}', r'<int:\1>', P.sub(r'<\1>', p))
T = [('GET /boats/{id}', lambda id: ''), ('POST /boats/{id:int}/crew', lambda id: '')]
for spec, h in T:
    m = re.match(r'(\w+) (?P<path>.+)', spec)
    app.add_url_rule(conv(m.group('path')), spec, h, methods=[m.group(1)])
"#,
            ),
        ],
        &[
            "GET /boats/{id}",
            "GET /static/{path}",
            "POST /boats/{id}/crew",
        ],
    );
}

#[test]
fn bottle_decorator_that_marks_functions() {
    check(
        &[
            ("requirements.txt", r#"bottle"#),
            (
                "plug/base.py",
                r#"import inspect
def route(path, method='GET'):
    def dec(f):
        f.route = path; f.http = method
        return f
    return dec
class Api:
    prefix = ''
    def install(self, app):
        for name in dir(self):
            m = getattr(self, name)
            if hasattr(m, 'route'):
                app.route(self.prefix + m.route, m.http, m)
        for name, m in inspect.getmembers(self, predicate=inspect.ismethod):
            if name.startswith('do_'):
                app.route(self.prefix + '/' + name[3:], callback=m)
"#,
            ),
            ("plug/__init__.py", r#""#),
            (
                "plug/dogs.py",
                r#"from .base import Api, route
class Dogs(Api):
    prefix = '/dogs'
    @route('/')
    def all(self): return {}
    @route('/<id>', 'POST')
    def one(self, id): return {}
    def do_bark(self): return {}
"#,
            ),
            (
                "plug/cats.py",
                r#"from .base import Api, route
class Cats(Api):
    prefix = '/cats'
    @route('/meow', method='PUT')
    def m(self): return {}
"#,
            ),
            (
                "main.py",
                r#"from bottle import Bottle
from plug.dogs import Dogs
from plug.cats import Cats
from plug.base import Api
app = Bottle()
for cls in Api.__subclasses__():
    cls().install(app)
app.run(host='x')
"#,
            ),
        ],
        &[
            "GET /dogs/",
            "GET /dogs/bark",
            "POST /dogs/{id}",
            "PUT /cats/meow",
        ],
    );
}

#[test]
fn bottle_subclass_with_callbacks() {
    check(
        &[
            ("requirements.txt", r#"bottle"#),
            (
                "srv.py",
                r#"import bottle
class App(bottle.Bottle):
    def __init__(self, cfg):
        super(App, self).__init__()
        self.cfg = cfg
        self.route('/a', callback=self.a)
        self.get('/b/<x:re:[a-z]+>', callback=self.b)
        self.route(path='/c', method='POST', callback=self.c)
        self.add_route(bottle.Route(self, '/d', 'GET', self.d))
        self.mount('/sub/', Sub())
    def a(self): return 'x'
    def b(self, x): return x
    def c(self): return 'x'
    def d(self): return 'x'
class Sub(bottle.Bottle):
    def __init__(self):
        bottle.Bottle.__init__(self)
        self.setup()
    def setup(self):
        routes = {'/one': ('GET', self.one), '/two': ('POST', self.one)}
        for p, (m, h) in routes.items():
            self.route(p, method=m)(h)
    def one(self): return 'x'
def start(cfg):
    app = App(cfg)
    app.run()
"#,
            ),
        ],
        &[
            "GET /a",
            "GET /b/{x}",
            "GET /d",
            "GET /sub/one",
            "POST /c",
            "POST /sub/two",
        ],
    );
}

#[test]
fn bottle_decorator_inside_a_function() {
    check(
        &[
            ("requirements.txt", r#"bottle"#),
            (
                "w.py",
                r#"import bottle
from bottle import app as bapp
app = bottle.app()
def register():
    from functools import wraps
    def authed(f):
        @wraps(f)
        def w(*a, **k): return f(*a, **k)
        return w
    @app.get('/in')
    @authed
    def inn(): return {}
register()
with bottle.Bottle() as sub:
    @bottle.get('/ctx')
    def ctx(): return {}
app.mount('/m', sub)
@app.route('/multi', ['PUT', 'PATCH'])
def mm(): return {}
bottle.run(app=app)
@app.hook('before_request')
def strip(): pass
"#,
            ),
        ],
        &["GET /in", "GET /m/ctx", "PATCH /multi", "PUT /multi"],
    );
}

#[test]
fn bottle_routes_copied_to_another_prefix() {
    check(
        &[
            ("requirements.txt", r#"bottle"#),
            (
                "app.py",
                r#"from bottle import Bottle
app = Bottle()
@app.get('/api/a')
def a(): return {}
@app.route('/api/b/<x>', method=['GET','POST'])
def b(x): return {}
@app.get('/other')
def o(): return {}
def aliases(app):
    more = []
    for route in list(app.routes):
        path = route.rule
        if not path.startswith('/api/'):
            continue
        more.append(('/api/v1' + path[len('/api'):], route.method, route.callback))
    for p, m, cb in more:
        existing = {r.rule for r in app.routes}
        app.route(p, method=m)(cb)
aliases(app)
app.run()
"#,
            ),
        ],
        &[
            "GET /api/a",
            "GET /api/b/{x}",
            "GET /api/v1/a",
            "GET /api/v1/b/{x}",
            "GET /other",
            "POST /api/b/{x}",
            "POST /api/v1/b/{x}",
        ],
    );
}

#[test]
fn fastapi_routers_from_a_registry() {
    check(
        &[
            ("requirements.txt", r#"fastapi"#),
            (
                "app/main.py",
                r#"from fastapi import FastAPI
from app.core import registry
import app.mods
app_ = FastAPI(root_path='/ignored')
for r in registry.Base.registry:
    app_.include_router(r().router, prefix='/r')
for name, cls in registry.Meta.known.items():
    if name != 'Root':
        cls().add(app_)
"#,
            ),
            ("app/__init__.py", r#""#),
            ("app/core/__init__.py", r#""#),
            (
                "app/core/registry.py",
                r#"class Base:
    registry = []
    def __init_subclass__(cls, **kwargs):
        super().__init_subclass__(**kwargs)
        cls.registry.append(cls)
class Meta(type):
    known = {}
    def __new__(mcs, name, bases, attrs):
        cls = super().__new__(mcs, name, bases, attrs)
        mcs.known[name] = cls
        return cls
class Root(metaclass=Meta):
    def add(self, app):
        app.add_api_route(self.path, self.run, methods=['POST'])
"#,
            ),
            (
                "app/mods.py",
                r#"from fastapi import APIRouter
from app.core.registry import Base, Root
class A(Base):
    def __init__(self):
        self.router = APIRouter()
        self.router.add_api_route('/a', self.get, methods=['GET'])
    async def get(self): return {}
class B(Base):
    router = APIRouter(prefix='/b')
    @staticmethod
    @router.get('')
    def x(): return {}
class C(Root):
    path = '/c'
    def run(self): return {}
"#,
            ),
        ],
        &["GET /r/a", "GET /r/b", "POST /c"],
    );
}

#[test]
fn fastapi_class_based_views() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
fastapi-versioning
fastapi-utils"#,
            ),
            (
                "main.py",
                r#"from fastapi import FastAPI, APIRouter, Depends
from fastapi_utils.cbv import cbv
from fastapi_utils.inferring_router import InferringRouter
from fastapi_versioning import VersionedFastAPI, version
router = InferringRouter()
@cbv(router)
class Items:
    dep = Depends(lambda: 1)
    @router.get('/items/{item_id}')
    def one(self, item_id: int) -> str: return 'x'
    @router.post('/items')
    def add(self) -> str: return 'x'
app = FastAPI()
app.include_router(router)
@app.get('/greet')
@version(1, 0)
def greet(): return 'x'
@app.get('/greet')
@version(1, 1)
def greet2(): return 'x'
app = VersionedFastAPI(app, version_format='{major}', prefix_format='/v{major}')
"#,
            ),
        ],
        &["GET /v1/greet", "GET /v1/items/{item_id}", "POST /v1/items"],
    );
}

#[test]
fn fastapi_server_class_with_a_router() {
    check(
        &[
            ("requirements.txt", r#"fastapi"#),
            (
                "srv/server.py",
                r#"from fastapi import FastAPI, APIRouter
from starlette.routing import Mount, Route
class Server:
    def __init__(self, cfg):
        self.app = FastAPI(lifespan=self.lifespan)
        self.router = APIRouter(prefix='/v1')
        self._routes()
        self.app.include_router(self.router)
        self.sub = FastAPI()
        self.app.mount('/sub', self.sub, name='sub')
        self.app.router.add_api_route('/direct', self.h, methods=['GET', 'DELETE'])
        self.app.add_route('/raw', self.raw, methods=['POST'])
        @self.sub.api_route('/any', methods=['PUT'])
        async def anyr(): return {}
    async def lifespan(self, app): yield
    def _routes(self):
        @self.router.get('/h')
        async def h(): return {}
        self.router.post('/p')(self.h)
        self.router.delete(path='/d/{x}', status_code=204)(self.h)
        routes = [('/t1', self.h, ['GET']), ('/t2', self.h, ['POST'])]
        for path, fn, methods in routes:
            self.router.add_api_route(path=path, endpoint=fn, methods=methods)
    async def h(self): return {}
    async def raw(self, request): return None
def serve(cfg=None):
    import uvicorn
    server = Server(cfg)
    uvicorn.run(server.app)
"#,
            ),
        ],
        &[
            "DELETE /direct",
            "DELETE /v1/d/{x}",
            "GET /direct",
            "GET /v1/h",
            "GET /v1/t1",
            "POST /raw",
            "POST /v1/p",
            "POST /v1/t2",
            "PUT /sub/any",
        ],
    );
}

#[test]
fn fastapi_files_of_a_folder() {
    check(
        &[
            ("requirements.txt", r#"fastapi"#),
            ("pkg/__init__.py", r#""#),
            (
                "pkg/api/__init__.py",
                r#"from importlib import import_module
from pathlib import Path
from fastapi import APIRouter
router = APIRouter()
current = Path(__file__).parent
for f in sorted(current.rglob('*.py')):
    if f.stem.startswith('_'): continue
    rel = f.relative_to(current).with_suffix('')
    mod = import_module('pkg.api.' + '.'.join(rel.parts))
    if hasattr(mod, 'router'):
        router.include_router(mod.router, prefix='/' + rel.parts[0], tags=[f.stem])
"#,
            ),
            (
                "pkg/api/users.py",
                r#"from fastapi import APIRouter
router = APIRouter()
@router.get('/me')
def me(): return {}
"#,
            ),
            (
                "pkg/api/deep/items.py",
                r#"from fastapi import APIRouter
router = APIRouter()
@router.get('/list')
def me(): return {}
"#,
            ),
            ("pkg/api/deep/__init__.py", r#""#),
            (
                "pkg/app.py",
                r#"from fastapi import FastAPI
from pkg.api import router
def create_app() -> FastAPI:
    app = FastAPI()
    app.include_router(router, prefix='/api')
    return app
app = create_app()
"#,
            ),
        ],
        &["GET /api/deep/list", "GET /api/users/me"],
    );
}

#[test]
fn fastapi_subclass_of_the_router() {
    check(
        &[
            ("requirements.txt", r#"fastapi"#),
            (
                "m.py",
                r#"from fastapi import FastAPI, APIRouter
from typing import Annotated
from functools import partial
class CRUD(APIRouter):
    def __init__(self, model, prefix, **kw):
        super().__init__(prefix=prefix, **kw)
        self.model = model
        super().add_api_route('', self._all(), methods=['GET'])
        self.add('/{id}', self._one(), ['GET','DELETE'])
        for m in ('put','patch'):
            getattr(self, m)('/{id}')(self._one())
    def add(self, path, ep, methods): super().add_api_route(path, ep, methods=methods)
    def _all(self):
        async def route(): return []
        return route
    def _one(self):
        async def route(id: int): return {}
        return route
app = FastAPI()
[app.include_router(r) for r in (CRUD(1, '/a'), CRUD(2, prefix='/b'))]
api = partial(app.include_router, prefix='/z')
api(CRUD(3, '/c'))
get = app.get
@get('/alias')
def al(): return {}
"#,
            ),
        ],
        &[
            "DELETE /a/{id}",
            "DELETE /b/{id}",
            "DELETE /z/c/{id}",
            "GET /a",
            "GET /a/{id}",
            "GET /alias",
            "GET /b",
            "GET /b/{id}",
            "GET /z/c",
            "GET /z/c/{id}",
            "PATCH /a/{id}",
            "PATCH /b/{id}",
            "PATCH /z/c/{id}",
            "PUT /a/{id}",
            "PUT /b/{id}",
            "PUT /z/c/{id}",
        ],
    );
}

#[test]
fn fastapi_decorator_for_controllers() {
    check(
        &[
            ("requirements.txt", r#"fastapi"#),
            (
                "main.py",
                r#"from fastapi import FastAPI, APIRouter
import inspect
def controller(router):
    def deco(cls):
        sub = APIRouter()
        found = {r.endpoint: (i, r) for i, r in enumerate(router.routes)}
        keep = []
        for _, func in inspect.getmembers(cls, inspect.isfunction):
            hit = found.get(func)
            if hit is None: continue
            _, route = hit
            route.path = route.path[len(router.prefix):]
            keep.append(hit)
            router.routes.remove(route)
        sub.routes = [r for _, r in keep]
        prefix = router.prefix
        router.prefix = ''
        router.include_router(sub, prefix=prefix)
        return cls
    return deco
router = APIRouter(prefix='/boats')
@controller(router)
class Boats:
    @router.get('')
    def all(self): return {}
    @router.get('/{id}')
    def one(self, id: int): return {}
app = FastAPI()
app.include_router(router, prefix='/api')
"#,
            ),
        ],
        &["GET /api/boats", "GET /api/boats/{id}"],
    );
}

#[test]
fn litestar_package_that_imports_itself() {
    check(
        &[
            ("requirements.txt", r#"litestar"#),
            ("src/app/__init__.py", r#""#),
            (
                "src/app/asgi.py",
                r#"from __future__ import annotations
def create_app():
    from litestar import Litestar
    from app.server import routers
    return Litestar(route_handlers=routers.route_handlers)
app = create_app()
"#,
            ),
            ("src/app/config/__init__.py", r#""#),
            ("src/app/config/app.py", r#"x=1"#),
            ("src/app/server/__init__.py", r#""#),
            (
                "src/app/server/routers.py",
                r#"from app.domain.accounts.controllers import AccessController
route_handlers = [AccessController]
"#,
            ),
            ("src/app/domain/__init__.py", r#""#),
            (
                "src/app/domain/accounts/__init__.py",
                r#"from app.domain.accounts import controllers, urls
__all__ = ["controllers", "urls"]
"#,
            ),
            (
                "src/app/domain/accounts/urls.py",
                r#"ACCOUNT_LOGIN = "/api/access/login"
"#,
            ),
            (
                "src/app/domain/accounts/controllers/__init__.py",
                r#"from .access import AccessController
"#,
            ),
            (
                "src/app/domain/accounts/controllers/access.py",
                r#"from litestar import Controller, post
from app.domain.accounts import urls
class AccessController(Controller):
    @post(path=urls.ACCOUNT_LOGIN)
    async def login(self) -> str: return 'x'
"#,
            ),
        ],
        &["POST /api/access/login"],
    );
}

#[test]
fn bottle_loop_over_its_own_routes() {
    check(
        &[
            ("requirements.txt", r#"bottle"#),
            (
                "app.py",
                r#"from bottle import Bottle
app = Bottle()
@app.get('/api/a')
def a(): return {}
for r in app.routes:
    app.route('/x' + r.rule)(r.callback)
app.run()
"#,
            ),
        ],
        &["GET /api/a", "GET /x/api/a"],
    );
}

#[test]
fn bottle_paths_cut_and_put_together() {
    check(
        &[
            ("requirements.txt", r#"bottle"#),
            (
                "app.py",
                r#"from bottle import Bottle
app = Bottle()
@app.get('/api/a')
def a(): return {}
for r in list(app.routes):
    path = r.rule
    app.route('/x' + path[len('/api'):])(r.callback)
app.run()
"#,
            ),
        ],
        &["GET /api/a", "GET /x/a"],
    );
}

#[test]
fn fastapi_base_class_with_routes() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
flask
sanic
litestar
bottle
tornado
starlette
falcon
"#,
            ),
            (
                "main.py",
                r#"from fastapi import FastAPI, APIRouter
class Base:
    prefix = ''
    def __init__(self, svc):
        self.router = APIRouter(prefix=self.prefix)
        self.router.add_api_route('/', self.ls, methods=['GET'])
        self.router.add_api_route('/{id}', self.one, methods=['GET'])
        self.extra()
    def extra(self): pass
    def ls(self): return []
    def one(self, id: int): return {}
class Ships(Base):
    prefix = '/ships'
    def extra(self):
        self.router.post('/sink')(self.sink)
    def sink(self): return {}
app = FastAPI()
app.include_router(Ships(None).router)
sub = FastAPI()
@sub.get('/s')
def s(): return 1
app.mount('/sub', sub)
app.mount('/x', app=sub, name='x')
"#,
            ),
        ],
        &[
            "GET /ships/",
            "GET /ships/{id}",
            "GET /sub/s",
            "GET /x/s",
            "POST /ships/sink",
        ],
    );
}

#[test]
fn fastapi_register_function_and_routers() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
flask
sanic
litestar
bottle
tornado
starlette
falcon
"#,
            ),
            ("srv/__init__.py", r#""#),
            (
                "srv/app.py",
                r#"from fastapi import FastAPI
from srv import routes
def create(**kw) -> FastAPI:
    app = FastAPI(**kw)
    routes.register(app)
    for r in (routes.a, routes.b):
        app.include_router(r.router, prefix='/api')
    return app
"#,
            ),
            (
                "srv/routes/__init__.py",
                r#"from . import a, b
from fastapi import FastAPI
def register(app: FastAPI):
    @app.get('/health')
    def h(): return {}
    app.add_api_route('/live', endpoint=h)
"#,
            ),
            (
                "srv/routes/a.py",
                r#"from fastapi import APIRouter
from fastapi.routing import APIRoute
class R(APIRoute): pass
router = APIRouter(route_class=R, prefix='/a')
@router.websocket('/ws')
async def ws(w): ...
@router.put('/{p:path}')
def p(p: str): return p
"#,
            ),
            (
                "srv/routes/b.py",
                r#"from fastapi import APIRouter
router = APIRouter(routes=[])
@router.get('/b'
  , status_code=201)
def b(): return 1
"#,
            ),
        ],
        &["GET /api/b", "GET /health", "GET /live", "PUT /api/a/{p}"],
    );
}

#[test]
fn flask_register_api_function() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
flask
sanic
litestar
bottle
tornado
starlette
falcon
"#,
            ),
            (
                "app/__init__.py",
                r#"from flask import Flask
def create_app():
    app = Flask(__name__, static_folder=None)
    from app.views import blueprints
    for bp in blueprints:
        app.register_blueprint(bp, url_prefix='/api' + (bp.url_prefix or ''))
    return app
"#,
            ),
            (
                "app/views/__init__.py",
                r#"from flask import Blueprint
from flask.views import MethodView
a = Blueprint('a', __name__, url_prefix='/a')
b = Blueprint('b', __name__)
a.register_blueprint(b, url_prefix='/nest')
def register_api(view, endpoint, url, pk='id', pk_type='int'):
    f = view.as_view(endpoint)
    a.add_url_rule(url, defaults={pk: None}, view_func=f, methods=['GET'])
    a.add_url_rule(url, view_func=f, methods=['POST'])
    a.add_url_rule(f'{url}<{pk_type}:{pk}>', view_func=f, methods=['GET','PUT','DELETE'])
class U(MethodView):
    def get(self, id): return {}
    def post(self): return {}
    def put(self, id): return {}
    def delete(self, id): return {}
register_api(U, 'u', '/users/')
@b.get('/g')
@b.route('/h', methods=('POST',))
def g(): return {}
blueprints = [a]
"#,
            ),
            (
                "wsgi.py",
                r#"from app import create_app
app = create_app()
"#,
            ),
        ],
        &[
            "DELETE /api/a/users/{id}",
            "GET /api/a/nest/g",
            "GET /api/a/users/",
            "GET /api/a/users/{id}",
            "POST /api/a/nest/h",
            "POST /api/a/users/",
            "PUT /api/a/users/{id}",
        ],
    );
}

#[test]
fn sanic_version_in_front_of_a_group() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
flask
sanic
litestar
bottle
tornado
starlette
falcon
"#,
            ),
            (
                "s.py",
                r#"from sanic import Sanic, Blueprint
from sanic.views import HTTPMethodView
app = Sanic('a')
v1 = Blueprint('v', version=1, url_prefix='/items')
@v1.get('/<id:int>')
async def g(r, id): ...
class V(HTTPMethodView, attach=v1, uri='/v'):
    async def get(self, r): ...
    async def post(self, r): ...
grp = Blueprint.group(v1, url_prefix='/api', version_prefix='/ver')
app.blueprint(grp)
app.add_route(g, '/z/<id>', methods=['GET','POST'])
app.static('/st', './st')
"#,
            ),
        ],
        &[
            "GET /st/{path}",
            "GET /ver1/api/items/v",
            "GET /ver1/api/items/{id}",
            "GET /z/{id}",
            "POST /ver1/api/items/v",
            "POST /z/{id}",
        ],
    );
}

#[test]
fn tornado_handlers_from_functions() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
flask
sanic
litestar
bottle
tornado
starlette
falcon
"#,
            ),
            (
                "t.py",
                r#"import tornado.web, tornado.ioloop
class B(tornado.web.RequestHandler):
    SUPPORTED_METHODS = ('GET','POST')
    def get(self, x=None): self.write({})
class C(B):
    async def post(self): self.write({})
def make(): return tornado.web.Application(handlers(), debug=True)
def handlers():
    h = [(r'/b/?', B), (r'/b/([0-9]+)', B)]
    h += [tornado.web.url(r'/c', C, dict(a=1), name='c')]
    h.extend(more())
    return h
def more(): return [(base + '/m', C) for base in ('/q','/w')]
app = make(); app.add_handlers('.*', [('/late', B)]); app.listen(1)
"#,
            ),
        ],
        &[
            "GET /b",
            "GET /b/{x}",
            "GET /c",
            "GET /late",
            "GET /q/m",
            "GET /w/m",
            "POST /c",
            "POST /q/m",
            "POST /w/m",
        ],
    );
}

#[test]
fn fastapi_page_with_numbers() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
prometheus-fastapi-instrumentator
"#,
            ),
            (
                "main.py",
                r#"from fastapi import FastAPI
from prometheus_fastapi_instrumentator import Instrumentator
app = FastAPI()
Instrumentator().instrument(app).expose(app)
"#,
            ),
        ],
        &["GET /metrics"],
    );
}

#[test]
fn strawberry_router() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
strawberry-graphql
"#,
            ),
            (
                "main.py",
                r#"from fastapi import FastAPI
from strawberry.fastapi import GraphQLRouter
app = FastAPI()
graphql_app = GraphQLRouter(schema)
app.include_router(graphql_app, prefix="/graphql")
"#,
            ),
        ],
        &["GET /graphql", "POST /graphql"],
    );
}

#[test]
fn routers_of_fastapi_users() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
fastapi-users
"#,
            ),
            (
                "main.py",
                r#"from fastapi import FastAPI
from fastapi_users import FastAPIUsers
from fastapi_users.authentication import AuthenticationBackend
app = FastAPI()
fastapi_users = FastAPIUsers(get_user_manager, [backend])
app.include_router(fastapi_users.get_auth_router(backend), prefix="/auth/jwt", tags=["auth"])
app.include_router(fastapi_users.get_register_router(UserRead, UserCreate), prefix="/auth", tags=["auth"])
app.include_router(fastapi_users.get_reset_password_router(), prefix="/auth")
app.include_router(fastapi_users.get_verify_router(UserRead), prefix="/auth")
app.include_router(fastapi_users.get_users_router(UserRead, UserUpdate), prefix="/users")
"#,
            ),
        ],
        &[
            "DELETE /users/{id}",
            "GET /users/me",
            "GET /users/{id}",
            "PATCH /users/me",
            "PATCH /users/{id}",
            "POST /auth/forgot-password",
            "POST /auth/jwt/login",
            "POST /auth/jwt/logout",
            "POST /auth/register",
            "POST /auth/request-verify-token",
            "POST /auth/reset-password",
            "POST /auth/verify",
        ],
    );
}

#[test]
fn flask_numbers_and_graphql() {
    check(
        &[
            (
                "requirements.txt",
                r#"flask
prometheus-flask-exporter
graphene
"#,
            ),
            (
                "main.py",
                r#"from flask import Flask
from prometheus_flask_exporter import PrometheusMetrics
from flask_graphql import GraphQLView
app = Flask(__name__, static_folder=None)
metrics = PrometheusMetrics(app)
app.add_url_rule('/graphql', view_func=GraphQLView.as_view('graphql', schema=schema, graphiql=True))
"#,
            ),
        ],
        &["GET /graphql", "GET /metrics", "POST /graphql"],
    );
}

#[test]
fn mounted_page_with_numbers() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
prometheus-client
"#,
            ),
            (
                "main.py",
                r#"from fastapi import FastAPI
from prometheus_client import make_asgi_app
app = FastAPI()
app.mount("/metrics", make_asgi_app())
"#,
            ),
        ],
        &["GET /metrics"],
    );
}

#[test]
fn starlette_graphql_application() {
    check(
        &[
            (
                "requirements.txt",
                r#"starlette
starlette-prometheus
ariadne
"#,
            ),
            (
                "main.py",
                r#"from starlette.applications import Starlette
from starlette_prometheus import metrics, PrometheusMiddleware
from ariadne.asgi import GraphQL
app = Starlette()
app.add_route("/metrics", metrics)
app.mount("/graphql", GraphQL(schema, debug=True))
"#,
            ),
        ],
        &["GET /graphql", "GET /metrics", "POST /graphql"],
    );
}

#[test]
fn fastapi_crud_router() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
fastapi-crudrouter
"#,
            ),
            (
                "main.py",
                r#"from fastapi import FastAPI
from fastapi_crudrouter import MemoryCRUDRouter
app = FastAPI()
app.include_router(MemoryCRUDRouter(schema=Potato, prefix="potatoes"))
"#,
            ),
        ],
        &[
            "DELETE /potatoes",
            "DELETE /potatoes/{item_id}",
            "GET /potatoes",
            "GET /potatoes/{item_id}",
            "POST /potatoes",
            "PUT /potatoes/{item_id}",
        ],
    );
}

#[test]
fn fastapi_endpoints_of_a_package() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
flask
sanic
litestar
bottle
tornado
starlette
falcon
"#,
            ),
            (
                "app/main.py",
                r#"from fastapi import FastAPI
from app.api import api_router
from app.core import settings
def get_application():
    app = FastAPI(title=settings.NAME, openapi_url=f"{settings.API_V1_STR}/openapi.json")
    app.include_router(api_router, prefix=settings.API_V1_STR)
    return app
app = get_application()
"#,
            ),
            (
                "app/core.py",
                r#"from functools import lru_cache
from pydantic_settings import BaseSettings
class S(BaseSettings):
    NAME: str = 'x'
    API_V1_STR: str = '/api/v1'
@lru_cache
def get_settings(): return S()
settings = get_settings()
"#,
            ),
            (
                "app/api/__init__.py",
                r#"from fastapi import APIRouter
import importlib, pkgutil
from . import endpoints
api_router = APIRouter()
for _, name, _ in pkgutil.iter_modules(endpoints.__path__):
    module = importlib.import_module(f"{endpoints.__name__}.{name}")
    router = getattr(module, "router", None)
    if router is not None:
        api_router.include_router(router, prefix=f"/{name}", tags=[name])
"#,
            ),
            ("app/api/endpoints/__init__.py", r#""#),
            (
                "app/api/endpoints/ships.py",
                r#"from fastapi import APIRouter
router = APIRouter()
@router.get("")
async def ls(): return []
@router.api_route("/{id}", methods=["GET","HEAD"])
async def one(id: int): return {}
"#,
            ),
        ],
        &[
            "GET /api/v1/ships",
            "GET /api/v1/ships/{id}",
            "HEAD /api/v1/ships/{id}",
        ],
    );
}

#[test]
fn flask_package_and_views_that_import_each_other() {
    check(
        &[
            ("requirements.txt", r#"flask"#),
            (
                "api/__init__.py",
                r#"from flask import Blueprint
bp = Blueprint("b", __name__, url_prefix="/b")
from api import views
"#,
            ),
            (
                "api/views.py",
                r#"from api import bp
from zapp import app
@bp.route("/y")
def y(): return {}
"#,
            ),
            (
                "zapp.py",
                r#"from flask import Flask
app = Flask(__name__)
from api import bp
app.register_blueprint(bp)
@app.route("/a")
def a(): return {}
"#,
            ),
        ],
        &["GET /a", "GET /b/y", "GET /static/{path}"],
    );
}

#[test]
fn fastapi_application_and_routes_that_import_each_other() {
    check(
        &[
            ("requirements.txt", r#"fastapi"#),
            (
                "a_items.py",
                r#"from fastapi import APIRouter
import main
router = APIRouter()
@router.get("/x")
def x(): return main.app.title
"#,
            ),
            (
                "main.py",
                r#"from fastapi import FastAPI
app = FastAPI()
from a_items import router
app.include_router(router, prefix="/i")
"#,
            ),
        ],
        &["GET /i/x"],
    );
}

#[test]
fn routers_and_functions_that_go_round_in_circles() {
    check(
        &[
            ("requirements.txt", r#"fastapi"#),
            (
                "a.py",
                r#"from fastapi import APIRouter
import b
router = APIRouter(prefix="/a")
@router.get("/x")
def x(): return b.f(1)
router.include_router(b.router)
"#,
            ),
            (
                "b.py",
                r#"from fastapi import APIRouter
import a
router = APIRouter(prefix="/b")
@router.get("/y")
def y(): return 1
def f(n): return g(n)
def g(n): return f(n)
router.include_router(getattr(a, "router", APIRouter()))
"#,
            ),
            (
                "main.py",
                r#"from fastapi import FastAPI
import a
app = FastAPI()
app.include_router(a.router)
"#,
            ),
        ],
        &["GET /a/b/y", "GET /a/x"],
    );
}

#[test]
fn types_that_contain_themselves() {
    check(
        &[
            (
                "requirements.txt",
                r#"fastapi
pydantic
"#,
            ),
            (
                "app.py",
                r#"from __future__ import annotations
from typing import Optional, List, Union, Dict
from fastapi import FastAPI
from pydantic import BaseModel
J = Union[str, List["J"], Dict[str, "J"]]
class N(BaseModel):
    kids: List[N] = []
    up: Optional[M] = None
    j: J
class M(BaseModel):
    n: N
app = FastAPI()
@app.post("/n", response_model=M)
def n(b: N): return b
"#,
            ),
        ],
        &["POST /n"],
    );
}

#[test]
fn values_and_blueprints_that_contain_themselves() {
    check(
        &[
            (
                "requirements.txt",
                r#"flask
"#,
            ),
            (
                "app.py",
                r#"from flask import Flask, Blueprint
app = Flask(__name__)
a = Blueprint("a", __name__, url_prefix="/a")
b = Blueprint("b", __name__, url_prefix="/b")
a.register_blueprint(b)
b.register_blueprint(a)
l = []
l.append(l)
d = {}
d["d"] = d
@app.get("/x")
def x(): return d
@b.get("/y")
def y(): return {"l": l}
app.register_blueprint(a)
"#,
            ),
        ],
        &["GET /a/b/y", "GET /static/{path}", "GET /x"],
    );
}

#[test]
fn quart_application() {
    check(
        &[
            (
                "requirements.txt",
                r#"quart
"#,
            ),
            (
                "app.py",
                r#"from quart import Quart, Blueprint
app = Quart(__name__)
bp = Blueprint("b", __name__, url_prefix="/b")
@bp.route("/x", methods=["POST"])
async def x(): return {}
@app.get("/a")
async def a(): return {}
app.register_blueprint(bp)
"#,
            ),
        ],
        &["GET /a", "GET /static/{path}", "POST /b/x"],
    );
}

#[test]
fn flask_with_a_login_library() {
    check(
        &[
            (
                "requirements.txt",
                r#"flask
flask-security-too
"#,
            ),
            (
                "app.py",
                r#"from flask import Flask
from flask_security import Security, SQLAlchemyUserDatastore
app = Flask(__name__)
ds = SQLAlchemyUserDatastore(None, None, None)
app.security = Security(app, ds)
@app.get("/a")
def a(): return {}
"#,
            ),
        ],
        &["GET /a", "GET /static/{path}"],
    );
}

#[test]
fn fastapi_modules_in_a_loop_with_a_prefix_from_settings() {
    check(
        &[
            (
                "pyproject.toml",
                r#"[project]
dependencies=["fastapi"]
"#,
            ),
            ("src/shop/__init__.py", r#""#),
            (
                "src/shop/main.py",
                r#"from contextlib import asynccontextmanager
from fastapi import FastAPI, Depends
from shop.routers import users, items as it
from shop.settings import settings
@asynccontextmanager
async def lifespan(app):
    yield
app = FastAPI(lifespan=lifespan, root_path="/r")
for mod in [users, it]:
    app.include_router(mod.router, prefix=settings.prefix, dependencies=[Depends(lambda: 1)])
@app.api_route("/any", methods=["GET", "POST"])
def a(): return 1
"#,
            ),
            (
                "src/shop/settings.py",
                r#"import os
from dataclasses import dataclass
@dataclass(frozen=True)
class S:
    prefix: str = os.getenv("P", "/v1")
settings = S()
"#,
            ),
            ("src/shop/routers/__init__.py", r#""#),
            (
                "src/shop/routers/users.py",
                r#"from fastapi import APIRouter
router = APIRouter(prefix="/users", tags=["u"])
@router.get("/{id}")
async def g(id: int): return 1
"#,
            ),
            (
                "src/shop/routers/items.py",
                r#"from fastapi import APIRouter
router = APIRouter()
R = "/items"
@router.get(R)
@router.get(R + "/all")
async def g(): return 1
@router.delete(f"{R}/{{id}}")
async def d(id: int): return 1
"#,
            ),
        ],
        &[
            "DELETE /v1/items/{id}",
            "GET /any",
            "GET /v1/items",
            "GET /v1/items/all",
            "GET /v1/users/{id}",
            "POST /any",
        ],
    );
}

#[test]
fn fastapi_factory_class_with_a_table_of_routers() {
    check(
        &[
            ("requirements.txt", r#"fastapi"#),
            (
                "main.py",
                r#"import uvicorn
from app.factory import AppFactory
if __name__ == "__main__":
    uvicorn.run(AppFactory().build(), port=1)
"#,
            ),
            ("app/__init__.py", r#""#),
            (
                "app/factory.py",
                r#"from fastapi import FastAPI
from app.routes import ROUTERS
class AppFactory:
    def __init__(self):
        self.app = FastAPI()
    def build(self) -> FastAPI:
        self._routes()
        return self.app
    def _routes(self):
        for prefix, router in ROUTERS.items():
            self.app.include_router(router, prefix=prefix)
"#,
            ),
            (
                "app/routes.py",
                r#"from fastapi import APIRouter
from app import a, b
ROUTERS: dict[str, APIRouter] = {"/a": a.router, "/b": b.make("z")}
"#,
            ),
            (
                "app/a.py",
                r#"from fastapi import APIRouter
router = APIRouter()
@router.get("/")
def x(): return 1
"#,
            ),
            (
                "app/b.py",
                r#"from fastapi import APIRouter
def make(name):
    router = APIRouter(prefix=f"/{name}")
    @router.post("/go")
    def x(): return 1
    return router
"#,
            ),
        ],
        &["GET /a/", "POST /b/z/go"],
    );
}

#[test]
fn bottle_default_app_with_a_mount_and_a_table() {
    check(
        &[
            ("requirements.txt", r#"bottle"#),
            (
                "app.py",
                r#"import bottle
from bottle import route, run, get, post, Bottle, static_file
import handlers
sub = Bottle()
@sub.route("/s/<n:int>", ["GET", "POST"])
def s(n): return {}
app = bottle.default_app()
app.mount("/sub/", sub)
@route("/a")
@route("/a/<x>")
def a(x=None): return ""
@bottle.error(404)
def e(err): return ""
for m, p, h in handlers.TABLE:
    app.route(p, method=m, callback=h)
run(host="0.0.0.0")
"#,
            ),
            (
                "handlers.py",
                r#"from bottle import put, delete
@put("/p/<id:re:[a-z]+>")
def p(id): return ""
class K:
    def __init__(self, app=None): self.x = 1
    @delete("/never")
    def d(): return ""
def q(): return ""
TABLE = [("GET", "/t", q), (["PUT", "PATCH"], "/tt", q)]
"#,
            ),
        ],
        &[
            "DELETE /never",
            "GET /a",
            "GET /a/{x}",
            "GET /sub/s/{n}",
            "GET /t",
            "PATCH /tt",
            "POST /sub/s/{n}",
            "PUT /p/{id}",
            "PUT /tt",
        ],
    );
}

#[test]
fn bottle_application_inside_a_class() {
    check(
        &[
            ("requirements.txt", r#"bottle"#),
            (
                "web.py",
                r#"from bottle import Bottle, request, response
class Web(object):
    def __init__(self, core, prefix="/api"):
        self.core = core
        self._app = Bottle()
        self.prefix = prefix
        self._route()
    def _route(self):
        r = self._app.route
        r("/", method="GET", callback=self.index)
        self._add("/list", self.lst)
        self._add("/set/<k>", self.set, "POST")
        self._app.add_hook("after_request", self.cors)
        self._app.route("/<:re:.*>", method="OPTIONS")(self.opt)
    def _add(self, path, fn, method="GET"):
        self._app.route(self.prefix + path, method, fn)
    def index(self): return ""
    def lst(self): return {}
    def set(self, k): return {}
    def cors(self): pass
    def opt(self): return {}
    def start(self): self._app.run(host="x")
"#,
            ),
            (
                "main.py",
                r#"from web import Web
def main():
    w = Web(None)
    w.start()
if __name__ == "__main__":
    main()
"#,
            ),
        ],
        &["GET /", "GET /api/list", "OPTIONS /{}", "POST /api/set/{k}"],
    );
}

#[test]
fn flask_404_for_every_other_address() {
    check(
        &[
            (
                "requirements.txt",
                r#"flask
"#,
            ),
            (
                "app.py",
                r#"from flask import Flask, abort
app = Flask(__name__, static_folder=None)
@app.route("/", defaults={"p": ""})
@app.route("/<path:p>")
def c(p): abort(404)
@app.get("/a/<x>")
def a(x): return {}
"#,
            ),
        ],
        &["GET /", "GET /a/{x}"],
    );
}

#[test]
fn starlette_methods_by_position() {
    check(
        &[
            (
                "requirements.txt",
                r#"flask
aiohttp
starlette
falcon
litestar
sanic
tornado
"#,
            ),
            (
                "asgi.py",
                r#"from starlette.applications import Starlette
from starlette.routing import Route, Mount, Router
from api import routes as api_routes
from starlette.staticfiles import StaticFiles
async def h(r): ...
routes = [Route("/", h), Mount("/api", routes=api_routes, name="api"), Mount("/st", StaticFiles(directory="s"))]
if True:
    routes += [Route("/dbg", h, methods=["POST"])]
app = Starlette(routes=routes)
app.add_route("/late", h, ["PUT"])
"#,
            ),
            (
                "api/__init__.py",
                r#"from starlette.routing import Route
from .v import V
routes = [Route("/v/{id:int}", V), *[Route(f"/{n}", V) for n in ("k", "l")]]
"#,
            ),
            (
                "api/v.py",
                r#"from starlette.endpoints import HTTPEndpoint
class V(HTTPEndpoint):
    async def get(self, r): ...
    async def delete(self, r): ...
"#,
            ),
        ],
        &[
            "DELETE /api/k",
            "DELETE /api/l",
            "DELETE /api/v/{id}",
            "GET /",
            "GET /api/k",
            "GET /api/l",
            "GET /api/v/{id}",
            "GET /st/{path}",
            "POST /dbg",
            "PUT /late",
        ],
    );
}

#[test]
fn falcon_application_inside_a_class() {
    check(
        &[
            (
                "requirements.txt",
                r#"flask
aiohttp
starlette
falcon
litestar
sanic
tornado
"#,
            ),
            (
                "main.py",
                r#"import falcon
from wsgiref import simple_server
from res import Things, Thing
class Service:
    def __init__(self):
        self.api = falcon.App(middleware=[])
        self._add("/things", Things())
        self._add("/things/{id}", Thing())
        self.api.add_route("/things/{id}/x", Thing(), suffix="x")
    def _add(self, p, r): self.api.add_route("/v1" + p, r)
    def __call__(self, e, s): return self.api(e, s)
application = Service()
"#,
            ),
            (
                "res.py",
                r#"class Base:
    def on_get(self, req, resp, **kw): resp.media = {}
class Things(Base):
    def on_post(self, req, resp): resp.status = 201
class Thing(Base):
    def on_delete_x(self, req, resp, id): pass
"#,
            ),
        ],
        &[
            "DELETE /things/{id}/x",
            "GET /v1/things",
            "GET /v1/things/{id}",
            "POST /v1/things",
        ],
    );
}
