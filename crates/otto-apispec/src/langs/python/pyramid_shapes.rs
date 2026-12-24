//! Small programs for the ways Pyramid projects register routes and views
//! through their own helpers, decorators, plugins and the deployment file.

use super::django_shapes::{lines, read};

#[test]
fn views_named_by_text_and_includes_in_a_loop() {
    let found = read(&[
        (
            "app/__init__.py",
            r##"from pyramid.config import Configurator

def load_all(config):
    for name in ['app.boats', 'app.piers']:
        config.include(name)

def main(global_config, **settings):
    config = Configurator(settings=settings)
    config = configure(config)
    return config.make_wsgi_app()

def configure(config):
    load_all(config)
    config.include('.wharf', route_prefix='/w')
    return config
"##,
        ),
        (
            "app/boats/__init__.py",
            r##"
def includeme(config, extra=None):
    from .views import BoatView
    config.add_route(name='boats', pattern='/boats')
    config.add_view(BoatView, attr='boats', route_name='boats', request_method='GET', renderer='json')
    config.add_view(BoatView, attr='boats_add', route_name='boats', request_method='POST', renderer='json')
    config.add_route(name='boat', pattern='/boats/{id:.*?[^/]}', boat_route=True)
    config.add_view('app.boats.views:BoatView', attr='boat', route_name='boat', renderer='json')
"##,
        ),
        (
            "app/boats/views.py",
            r##"
class BoatView(object):
    def __init__(self, context, request):
        self.request = request
    def boats(self):
        return {'a': 1}
    def boats_add(self):
        return {'a': 1}
    def boat(self):
        return {'a': self.request.matchdict['id']}
"##,
        ),
        (
            "app/piers.py",
            r##"
def includeme(config):
    config.add_route('piers', '/piers')
    config.add_view(piers, route_name='piers', renderer='json')
def piers(request):
    return {}
"##,
        ),
        (
            "app/wharf/__init__.py",
            r##"
def includeme(config):
    config.include('.api', route_prefix='api')
"##,
        ),
        (
            "app/wharf/api.py",
            r##"from pyramid.view import view_config, view_defaults
from pyramid.response import Response

def includeme(config):
    config.add_route('w', '/w')
    config.scan(__name__)
@view_config(route_name='w', renderer='json')
def w(request):
    return {}
"##,
        ),
    ]);
    assert_eq!(
        lines(&found),
        [
            "/boats GET,POST",
            "/boats/{id} ANY",
            "/piers ANY",
            "/w/api/w ANY",
        ]
    );
}

#[test]
fn callbacks_of_an_action() {
    let found = read(&[(
        "app/__init__.py",
        r##"from pyramid.config import Configurator

def add_auto(config, name, view):
    def register():
        config.add_route(name, '/' + name)
        config.add_view(route_name=name, view=view)
    config.action(('auto', name), register, order=-30)
def ok(request):
    return {}
def main(global_config, **settings):
    with Configurator(settings=settings) as config:
        config.add_directive('add_auto', add_auto)
        config.add_auto('foo', ok)
        config.action(None, add_auto, args=(config, 'bar', ok))
        return config.make_wsgi_app()
"##,
    )]);
    assert_eq!(lines(&found), ["/bar ANY", "/foo ANY",]);
}

#[test]
fn routes_from_lists_and_tables() {
    let found = read(&[(
        "app/__init__.py",
        r##"from pyramid.config import Configurator
from pyramid.view import view_config, view_defaults
from pyramid.response import Response

ROUTES = [('home', '/'), ('ship', '/ships/{id}')]
MORE = {'dock': '/dock', 'crane': '/crane'}
class Setup:
    def __init__(self, config):
        self.config = config
    def routes(self):
        for name, pattern in ROUTES:
            self.config.add_route(name, pattern)
        for name in MORE:
            self.config.add_route(name, MORE[name])
        for n, p in sorted(MORE.items()):
            self.config.add_route(n + '2', p + '2')
        self.config.scan()
class App(object):
    def __init__(self, settings):
        self.config = Configurator(settings=settings)
        Setup(self.config).routes()
    def make(self):
        return self.config.make_wsgi_app()
def main(global_config, **settings):
    return App(settings).make()
@view_config(route_name='home', renderer='x.mako')
def home(request): return {}
@view_config(route_name='ship', renderer='json', request_method=('GET', 'DELETE'))
def ship(request): return {}
@view_config(route_name='dock', renderer='json')
@view_config(route_name='dock2', renderer='json')
@view_config(route_name='crane', renderer='json')
def dock(request): return {}
"##,
    )]);
    assert_eq!(
        lines(&found),
        [
            "/ ANY",
            "/crane ANY",
            "/dock ANY",
            "/dock2 ANY",
            "/ships/{id} DELETE,GET",
            "look app/__init__.py:16 /crane2",
        ]
    );
}

#[test]
fn decorators_made_from_view_config() {
    let found = read(&[
        (
            "app/__init__.py",
            r##"from pyramid.config import Configurator

def main(global_config, **settings):
    config = Configurator(settings=settings)
    config.add_route('a', '/a')
    config.add_route('b', '/b')
    config.add_route('c', '/c')
    config.scan()
    return config.make_wsgi_app()
"##,
        ),
        (
            "app/util.py",
            r##"from pyramid.view import view_config, view_defaults
from pyramid.response import Response

class json_view(view_config):
    def __init__(self, **kw):
        kw.setdefault('renderer', 'json')
        super().__init__(**kw)
def api(**kw):
    kw['renderer'] = 'json'
    return view_config(**kw)
import functools
post_view = functools.partial(view_config, request_method='POST', renderer='json')
"##,
        ),
        (
            "app/views.py",
            r##"
from app.util import json_view, api, post_view
@json_view(route_name='a', request_method='GET')
def a(request): return {}
@api(route_name='b')
def b(request): return {}
@post_view(route_name='c')
def c(request): return {}
"##,
        ),
    ]);
    assert_eq!(lines(&found), ["/a GET", "/b ANY", "/c POST",]);
}

#[test]
fn handlers_with_actions() {
    let found = read(&[
        (
            "app/__init__.py",
            r##"from pyramid.config import Configurator

def main(global_config, **settings):
    config = Configurator(settings=settings)
    config.include('pyramid_handlers')
    config.add_handler('hello', '/hello/{action}', handler='app.handlers:Hello')
    config.add_handler('one', '/one', handler='app.handlers.Hello', action='index')
    return config.make_wsgi_app()
"##,
        ),
        (
            "app/handlers.py",
            r##"
from pyramid_handlers import action
class Hello(object):
    __autoexpose__ = None
    def __init__(self, request): self.request = request
    @action(renderer='json')
    def index(self): return {}
    @action(renderer='json', name='bye', request_method='POST')
    def goodbye(self): return {}
"##,
        ),
    ]);
    assert_eq!(
        lines(&found),
        ["/hello/bye POST", "/hello/index ANY", "/one ANY",]
    );
}

#[test]
fn the_deployment_file_gives_settings_and_includes() {
    let found = read(&[
        (
            "production.ini",
            r##"[app:main]
use = egg:app
pyramid.includes =
    pyramid_tm
    app.extra
app.prefix = /pre
app.modules = app.one app.two
"##,
        ),
        (
            "setup.py",
            r##"
from setuptools import setup
setup(name='app', entry_points="""\
[paste.app_factory]
main = app:main
""")
"##,
        ),
        (
            "app/__init__.py",
            r##"from pyramid.config import Configurator
from pyramid.view import view_config, view_defaults
from pyramid.response import Response

class MyConfig(Configurator):
    def add_page(self, name, path, view):
        self.add_route(name, path)
        self.add_view(view, route_name=name)
def page(request): return Response('x')
def main(global_config, **settings):
    config = MyConfig(settings=settings)
    config.add_page('p', '/page', page)
    prefix = settings.get('app.prefix', '')
    config.add_route('q', prefix + '/q')
    config.add_view(page, route_name='q')
    for mod in settings['app.modules'].split():
        config.include(mod)
    if settings.get('app.debug'):
        config.include('app.dbg')
    return config.make_wsgi_app()
"##,
        ),
        (
            "app/extra.py",
            r##"
def includeme(config):
    config.add_route('extra', '/extra')
    config.add_view(lambda request: {}, route_name='extra', renderer='json')
"##,
        ),
        (
            "app/one.py",
            r##"
def includeme(config):
    config.add_route('one', '/one')
    config.add_view(lambda request: {}, route_name='one', renderer='json')
"##,
        ),
        (
            "app/two.py",
            r##"
def includeme(config):
    config.add_route('two', '/two')
    config.add_view(lambda request: {}, route_name='two', renderer='json')
"##,
        ),
        (
            "app/dbg.py",
            r##"
def includeme(config):
    config.add_route('dbg', '/dbg')
    config.add_view(lambda request: {}, route_name='dbg', renderer='json')
"##,
        ),
    ]);
    assert_eq!(
        lines(&found),
        [
            "/extra ANY",
            "/one ANY",
            "/page ANY",
            "/pre/q ANY",
            "/two ANY",
            "look app/dbg.py:3 config.add_route('dbg', '/dbg')",
            "look app/dbg.py:4 config.add_view(lambda request: {}, route_name='dbg', renderer='json')",
        ]
    );
}

#[test]
fn a_helper_adds_the_same_views_for_several_classes() {
    let found = read(&[
        (
            "app/__init__.py",
            r##"from pyramid.config import Configurator

from app import views
def crud(config, name, cls, prefix='/api'):
    config.add_route(name + '_list', '%s/%s' % (prefix, name))
    config.add_route(name + '_item', '{}/{}/{{id}}'.format(prefix, name))
    config.add_route(f'{name}_x', f'{prefix}/{name}/x/{{id}}')
    for method in ('GET', 'POST'):
        config.add_view(cls, attr='list_' + method.lower(), route_name=name + '_list', request_method=method, renderer='json')
    config.add_view(cls, attr='item', route_name=name + '_item', request_method='GET', renderer='json')
    config.add_view(cls, attr='item', route_name=f'{name}_x', request_method='GET', renderer='json')
def main(global_config, **settings):
    config = Configurator(settings=settings)
    for name, cls in (('pens', views.Pens), ('inks', views.Inks)):
        crud(config, name, cls)
    for n in dir(views):
        pass
    return config.make_wsgi_app()
"##,
        ),
        (
            "app/views.py",
            r##"
class Base:
    def __init__(self, request): self.request = request
    def list_get(self): return {}
    def list_post(self): return {}
    def item(self): return {}
class Pens(Base): pass
class Inks(Base): pass
"##,
        ),
    ]);
    assert_eq!(
        lines(&found),
        [
            "/api/inks GET,POST",
            "/api/inks/x/{id} GET",
            "/api/inks/{id} GET",
            "/api/pens GET,POST",
            "/api/pens/x/{id} GET",
            "/api/pens/{id} GET",
        ]
    );
}

#[test]
fn routes_from_the_names_of_a_class() {
    let found = read(&[
        (
            "app/__init__.py",
            r##"from pyramid.config import Configurator

from .routing import make_routes
from . import handlers
def make_app(global_conf, **app_conf):
    config = Configurator(settings=app_conf)
    make_routes(config)
    config.scan(handlers)
    config.scan('app', ignore=['app.tests'])
    app = config.make_wsgi_app()
    return app
"##,
        ),
        (
            "app/routing.py",
            r##"
class Routes(object):
    a = '/a'
    b = '/b/{id}'
def make_routes(config):
    for name in ('a', 'b'):
        config.add_route(name, getattr(Routes, name))
    for name, value in vars(Routes).items():
        if not name.startswith('_'):
            config.add_route('z_' + name, '/z' + value)
"##,
        ),
        (
            "app/handlers.py",
            r##"from pyramid.view import view_config, view_defaults
from pyramid.response import Response

@view_config(route_name='a', renderer='json')
@view_config(route_name='z_a', renderer='json')
def a(request): return {}
@view_config(route_name='b', renderer='json')
@view_config(route_name='z_b', renderer='json')
def b(request): return {}
"##,
        ),
    ]);
    assert_eq!(
        lines(&found),
        ["/a ANY", "/b/{id} ANY", "/z/a ANY", "/z/b/{id} ANY",]
    );
}

#[test]
fn resources_with_a_decorator_of_its_own_and_plugins() {
    let found = read(&[
        (
            "setup.py",
            r##"
from setuptools import setup
entry_points = {
    'paste.app_factory': [
        'main = api:main'
    ],
    'api.plugins': [
        'ships = ships.includeme:includeme',
        'cranes = cranes:includeme',
    ],
}
setup(name='api', entry_points=entry_points)
"##,
        ),
        (
            "api/__init__.py",
            r##"from pyramid.config import Configurator

from pkg_resources import iter_entry_points
from .utils import ROUTE_PREFIX
def main(global_config, **settings):
    config = Configurator(settings=settings, route_prefix=ROUTE_PREFIX)
    config.include('cornice')
    config.scan('api.views')
    plugins = settings.get('plugins') and settings['plugins'].split(',')
    for entry_point in iter_entry_points('api.plugins'):
        if not plugins or entry_point.name in plugins:
            plugin = entry_point.load()
            plugin(config)
    return config.make_wsgi_app()
"##,
        ),
        (
            "api/utils.py",
            r##"
from functools import partial
from cornice.resource import resource
from os import environ
VERSION = '{}.{}'.format(2, 4)
ROUTE_PREFIX = '/api/{}'.format(environ.get('API_VERSION', VERSION))
def factory(request): return {}
def on_error(request): return {}
opresource = partial(resource, error_handler=on_error, factory=factory)
def json_view(**kw):
    kw['renderer'] = 'simplejson'
    from cornice.resource import view
    return view(**kw)
class APIResource(object):
    def __init__(self, request, context): self.request = request
"##,
        ),
        ("api/views/__init__.py", r##""##),
        (
            "api/views/a.py",
            r##"
from api.utils import opresource, json_view, APIResource
@opresource(name='Tubs', path='/tubs/{tub_id}', description='x')
class Tubs(APIResource):
    @json_view(permission='view')
    def get(self): return {'data': 1}
    @json_view(permission='edit')
    def patch(self): return {'data': 1}
"##,
        ),
        ("ships/__init__.py", r##""##),
        (
            "ships/includeme.py",
            r##"
def includeme(config):
    config.scan('ships.views')
"##,
        ),
        (
            "ships/views.py",
            r##"
from api.utils import opresource, json_view, APIResource
@opresource(name='Ships', collection_path='/ships', path='/ships/{id}', kind='a')
class Ships(APIResource):
    @json_view()
    def collection_get(self): return {}
    @json_view()
    def get(self): return {}
class Bases(APIResource):
    @json_view()
    def get(self): return {}
@opresource(name='Ships B', path='/ships/{id}/bows', kind='b')
class B(Bases):
    pass
"##,
        ),
        (
            "cranes/__init__.py",
            r##"
def includeme(config):
    config.add_route('cranes', '/cranes')
    config.add_view(lambda r: {}, route_name='cranes', renderer='json')
"##,
        ),
    ]);
    assert_eq!(
        lines(&found),
        [
            "/api/2.4/cranes ANY",
            "/api/2.4/ships GET",
            "/api/2.4/ships/{id} GET",
            "/api/2.4/ships/{id}/bows GET",
            "/api/2.4/tubs/{tub_id} GET,PATCH",
        ]
    );
}
#[test]
fn a_front_kept_by_setdefault() {
    let found = read(&[
        (
            "app/__init__.py",
            r##"from importlib.metadata import version
from pyramid.config import Configurator
from pyramid.settings import aslist
from app.start import initialize
__version__ = version(__package__)
DEFAULTS = {"api": "1.23"}
def main(g, config=None, **settings):
    if not config:
        config = Configurator(settings=settings)
    config.add_settings({"app.settings_prefix": "app"})
    initialize(config, version=__version__, default_settings=DEFAULTS)
    settings = config.get_settings()
    config.scan("app.part")
    return config.make_wsgi_app()
"##,
        ),
        (
            "app/part.py",
            r##"from pyramid.view import view_config
from cornice import Service
boats = Service(name="boats", path="/boats")
@boats.get()
def all(request):
    return {"a": 1}
"##,
        ),
        (
            "app/start.py",
            r##"class ConfigurationError(Exception):
    pass
def load(config, defaults):
    settings = config.get_settings()
    for k, v in defaults.items():
        settings.setdefault(k, v)
    config.add_settings(settings)
def initialize(config, version=None, settings_prefix="", default_settings=None):
    settings = config.get_settings()
    load(config, default_settings)
    api = settings.get("api")
    config.route_prefix = f"v{api.split('.')[0]}"
"##,
        ),
    ]);
    assert_eq!(lines(&found), ["/v1/boats GET",]);
}
#[test]
fn a_front_worked_out_at_run_time() {
    let found = read(&[
        (
            "app/__init__.py",
            r##"from importlib.metadata import version
from pyramid.config import Configurator
from pyramid.settings import aslist
from app.start import initialize
__version__ = version(__package__)
DEFAULTS = {"api": "1.23"}
def main(g, config=None, **settings):
    if not config:
        config = Configurator(settings=settings)
    config.add_settings({"app.settings_prefix": "app"})
    initialize(config, version=__version__, default_settings=DEFAULTS)
    settings = config.get_settings()
    config.scan("app.part")
    return config.make_wsgi_app()
"##,
        ),
        (
            "app/part.py",
            r##"from pyramid.view import view_config
from cornice import Service
boats = Service(name="boats", path="/boats")
@boats.get()
def all(request):
    return {"a": 1}
"##,
        ),
        (
            "app/start.py",
            r##"class ConfigurationError(Exception):
    pass
def load(config, defaults):
    settings = config.get_settings()
    for k, v in defaults.items():
        settings.setdefault(k, v)
    config.add_settings(settings)
def initialize(config, version=None, settings_prefix="", default_settings=None):
    settings = config.get_settings()
    config.route_prefix = f"v{version}"
"##,
        ),
    ]);
    assert!(found.ops.is_empty());
    assert_eq!(found.needs_look.len(), 1);
}
#[test]
fn a_front_from_settings_kept_as_json() {
    let found = read(&[
        (
            "app/__init__.py",
            r##"from importlib.metadata import version
from pyramid.config import Configurator
from pyramid.settings import aslist
from app.start import initialize
__version__ = version(__package__)
DEFAULTS = {"http_api_version": "1.23", "project_name": "x"}
def main(g, config=None, **settings):
    if not config:
        config = Configurator(settings=settings)
    config.add_settings({"app.settings_prefix": "app"})
    initialize(config, version=__version__, default_settings=DEFAULTS)
    settings = config.get_settings()
    config.scan("app.part")
    return config.make_wsgi_app()
"##,
        ),
        (
            "app/part.py",
            r##"from pyramid.view import view_config
from cornice import Service
boats = Service(name="boats", path="/boats")
@boats.get()
def all(request):
    return {"a": 1}
"##,
        ),
        (
            "app/start.py",
            r##"import os
import rapidjson
class ConfigurationError(Exception):
    pass
class json:
    @staticmethod
    def loads(v, **kw):
        kw.setdefault("number_mode", rapidjson.NM_NATIVE)
        return rapidjson.loads(v, **kw)
def native_value(value):
    if isinstance(value, str):
        try:
            value = json.loads(value)
        except ValueError:
            return value
    return value
def read_env(key, value):
    envkey = key.replace(".", "_").replace("-", "_").upper()
    if envkey in os.environ:
        return native_value(os.environ[envkey])
    return value
CORE = {"project_version": "", "http_scheme": None}
def load_default_settings(config, default_settings):
    settings = config.get_settings()
    settings_prefix = settings["settings_prefix"]
    def _prefixed_keys(key):
        unprefixed = key
        if key.startswith(settings_prefix + "."):
            unprefixed = key.split(".", 1)[1]
        project_prefix = f"{settings_prefix}.{unprefixed}"
        return unprefixed, project_prefix
    for key, default_value in sorted(default_settings.items()):
        unprefixed, project_prefix = keys = _prefixed_keys(key)
        is_defined = len(set(settings.keys()).intersection(set(keys))) > 0
        if not is_defined:
            settings[unprefixed] = default_value
    for key, value in sorted(settings.items()):
        value = native_value(value)
        unprefixed, project_prefix = keys = _prefixed_keys(key)
        defined = set(settings.keys()).intersection(set(keys))
        distinct_values = set([str(settings[d]) for d in defined])
        if len(defined) > 1 and len(distinct_values) > 1:
            raise ValueError("x")
        from_env = read_env(unprefixed, value)
        from_env = read_env(project_prefix, from_env)
        settings[unprefixed] = from_env
    config.add_settings(settings)
def initialize(config, version=None, settings_prefix="", default_settings=None):
    settings = config.get_settings()
    settings_prefix = settings.pop("app.settings_prefix", settings.get("settings_prefix")) or settings_prefix
    settings["settings_prefix"] = settings_prefix
    defaults = {**CORE}
    if default_settings:
        defaults.update(default_settings)
    load_default_settings(config, defaults)
    http_api_version = settings.get("http_api_version")
    if http_api_version is None:
        http_api_version = ".".join(str(version).split(".")[0:2])
    settings["http_api_version"] = http_api_version = str(http_api_version)
    api_version = f"v{http_api_version.split('.')[0]}"
    config.route_prefix = api_version
"##,
        ),
    ]);
    assert_eq!(lines(&found), ["/v1/boats GET",]);
}
