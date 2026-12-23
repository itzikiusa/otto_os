//! Small programs for the ways Django and Pyramid projects register routes
//! that go beyond a plain list: prefixes from the settings, languages, views
//! of libraries and directives.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use super::read_sources;
use crate::langs::script::Sources;
use crate::langs::Found;

pub(super) fn read(files: &[(&str, &str)]) -> Found {
    let texts: BTreeMap<String, String> = files
        .iter()
        .map(|(rel, text)| ((*rel).to_owned(), (*text).to_owned()))
        .collect();
    let paths: BTreeSet<String> = texts.keys().cloned().collect();
    read_sources(Sources { texts, paths }, Arc::new(AtomicBool::new(false)))
}

/// Paths with their methods, then what a person has to look at.
pub(super) fn lines(found: &Found) -> Vec<String> {
    let mut by: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for op in &found.ops {
        by.entry(&op.path).or_default().insert(&op.method);
    }
    let methods = |all: BTreeSet<&str>| all.into_iter().collect::<Vec<_>>().join(",");
    let mut out: Vec<String> = by
        .into_iter()
        .map(|(path, all)| format!("{path} {}", methods(all)))
        .collect();
    out.extend(
        found
            .needs_look
            .iter()
            .map(|n| format!("look {}:{} {}", n.file, n.line, n.text)),
    );
    out
}

#[test]
fn a_prefix_worked_out_from_the_settings() {
    let found = read(&[
        (
            "port/settings.py",
            r##"
import os
from environs import Env
env = Env()
ROOT_URLCONF = "port.urls"
SITE = os.getenv("SITE", "https://port.example/quay/").removesuffix("/")
AREA = env.str("AREA", "north")
"##,
        ),
        (
            "port/urls.py",
            r##"
from urllib.parse import urlparse
from django.conf import settings
from django.urls import include, path
from . import views
prefix = ""
if _path := urlparse(settings.SITE).path.lstrip("/"):
    prefix = f"{_path}/"
inner = [path("ships/", views.ships)]
urlpatterns = [
    path(prefix, include(inner)),
    path(f"{settings.AREA}/", include(inner)),
]
"##,
        ),
        (
            "port/views.py",
            r##"
from django.http import JsonResponse
from django.views.decorators.http import require_GET
@require_GET
def ships(request):
    return JsonResponse({"ships": []})
"##,
        ),
    ]);
    assert_eq!(lines(&found), ["/north/ships/ GET", "/quay/ships/ GET"]);
}

#[test]
fn many_languages_are_listed_once() {
    let views = r##"
from django.http import JsonResponse
from django.views.decorators.http import require_GET
@require_GET
def ships(request):
    return JsonResponse({"ships": []})
"##;
    let urls = r##"
from django.conf.urls.i18n import i18n_patterns
from django.urls import path
from . import views
urlpatterns = i18n_patterns(path("ships/", views.ships))
"##;
    let with = |settings: &str| {
        let settings = format!("ROOT_URLCONF = 'port.urls'\n{settings}");
        lines(&read(&[
            ("port/settings.py", &settings),
            ("port/urls.py", urls),
            ("port/views.py", views),
        ]))
    };
    assert_eq!(with("LANGUAGE_CODE = 'nl'"), ["/nl/ships/ GET"]);
    assert_eq!(
        with("LANGUAGE_CODE = 'nl'\nLANGUAGES = [('nl', 'N'), ('fr', 'F')]"),
        ["/fr/ships/ GET", "/nl/ships/ GET"]
    );
    let many = "LANGUAGE_CODE = 'nl'\nLANGUAGES = [('nl', 'N'), ('fr', 'F'), ('de', 'D'), ('it', 'I'), ('es', 'S')]";
    assert_eq!(with(many), ["/nl/ships/ GET"]);
}

#[test]
fn views_that_are_objects_or_built_on_a_library() {
    let found = read(&[
        ("port/settings.py", "ROOT_URLCONF = 'port.urls'\n"),
        (
            "port/urls.py",
            r##"
from django.contrib.auth.decorators import login_required
from django.contrib.sitemaps.views import sitemap
from django.urls import path
from . import views
urlpatterns = [
    path("news/", views.News()),
    path("load/", login_required(views.Load("x"))),
    path("sitemap.xml", sitemap, {"sitemaps": {}}),
    path("token/", views.Token.as_view()),
    path("join/", views.Join.as_view()),
    path("berths/", views.Berths.as_view()),
    path("berths/new/", views.NewBerth.as_view()),
]
"##,
        ),
        (
            "port/views.py",
            r##"
from django.contrib.syndication.views import Feed
from django.http import HttpResponse
from django.views.generic.edit import FormView
from django.views.generic.list import BaseListView
from registration.views import RegistrationView
from rest_framework_simplejwt.views import TokenObtainPairView
class News(Feed):
    title = "News"
class Load:
    def __init__(self, name):
        self.name = name
    def __call__(self, request):
        return HttpResponse(self.name)
class Token(TokenObtainPairView):
    pass
class Join(RegistrationView):
    pass
class Berths(BaseListView):
    def dispatch(self, request, *args, **kwargs):
        return super().dispatch(request, *args, **kwargs)
class NewBerth(FormView):
    pass
"##,
        ),
    ]);
    let mut got = lines(&found);
    // What the feed and the site map answer is not known.
    got.retain(|l| !l.starts_with("look"));
    assert_eq!(
        got,
        [
            "/berths/ GET",
            "/berths/new/ GET,POST,PUT",
            "/join/ GET,POST",
            "/load/ ANY",
            "/news/ ANY",
            "/sitemap.xml ANY",
            "/token/ POST",
        ]
    );
}

#[test]
fn a_configuration_with_words_of_its_own() {
    let found = read(&[
        (
            "quay/__init__.py",
            r##"
from pyramid.config import Configurator
import quay.moves
def main(global_config, **settings):
    config = Configurator(settings=settings)
    config.include("quay.api")
    config.include(".moves")
    config.include("quay.papers", route_prefix="papers")
    config.scan()
    return config.make_wsgi_app()
"##,
        ),
        (
            "quay/moves.py",
            r##"
from pyramid.httpexceptions import HTTPFound
def view_for(target):
    def moved(request):
        return HTTPFound(target)
    return moved
def add_move(config, source, target, **kw):
    name = "moves." + source + str(kw)
    config.add_route(name, source, **kw)
    config.add_view(view_for(target), route_name=name)
def add_old_move(config, source, **kw):
    config.add_move("/old" + source, source, **kw)
def includeme(config):
    config.add_directive("add_move", add_move, action_wrap=False)
    config.add_directive("add_old_move", add_old_move, action_wrap=False)
    config.add_move("/pier", "/berth")
    config.add_old_move("/ships", factory=None)
"##,
        ),
        (
            "quay/api.py",
            r##"
from pyramid.view import view_config
def api_view(**kwargs):
    kwargs.update(renderer="json")
    def wrap(func):
        return view_config(_depth=1, **kwargs)(func)
    return wrap
def includeme(config):
    config.include("pyramid_openapi3")
    config.pyramid_openapi3_spec("quay.yaml", route="/quay.yaml")
    config.include("pyramid_rpc.xmlrpc")
    config.add_xmlrpc_endpoint("rpc", pattern="/rpc")
    config.add_route("ships", "/ships")
@api_view(route_name="ships", request_method="POST")
def new_ship(request):
    return {"id": 1}
"##,
        ),
        (
            "quay/papers.py",
            r##"
def includeme(config):
    config.add_static_view("files", "quay:static")
"##,
        ),
    ]);
    let mut got = lines(&found);
    got.retain(|l| !l.starts_with("look"));
    assert_eq!(
        got,
        [
            "/old/ships ANY",
            "/papers/files/{path} GET",
            "/pier ANY",
            "/quay.json ANY",
            "/quay.yaml ANY",
            "/rpc ANY",
            "/ships POST",
        ]
    );
}

#[test]
fn services_that_a_registry_of_the_project_makes() {
    let found = read(&[
        (
            "bay/__init__.py",
            r##"
from pyramid.config import Configurator
import bay.core
DEFAULTS = {"api_version": "3.1", "steps": "bay.core.set_old bay.core.set_more", "closed": False}
def main(global_config, config=None, **settings):
    if not config:
        config = Configurator(settings=settings)
    bay.core.start(config, DEFAULTS)
    config.scan("bay.views")
    return config.make_wsgi_app()
"##,
        ),
        (
            "bay/core.py",
            r##"
import venusian
from pyramid.settings import asbool, aslist
from .lib.cornice import Service as Plain
class Service(Plain):
    renderer = "simplejson"
def start(config, defaults):
    settings = config.get_settings()
    for key, value in sorted(defaults.items()):
        if key not in settings:
            settings[key] = value
    front = f"v{str(settings.get('api_version')).split('.')[0]}"
    config.include("bay.core", route_prefix=front)
    config.route_prefix = front
def includeme(config):
    config.include("bay.lib.cornice")
    settings = config.get_settings()
    for step in aslist(settings["steps"]):
        config.maybe_dotted(step)(config)
def set_old(config):
    front = config.route_prefix
    config.route_prefix = None
    config.add_route("old", "/old/{path}")
    config.add_view(lambda request: None, route_name="old", request_method="GET")
    config.route_prefix = front
def set_more(config):
    if asbool(config.get_settings()["closed"]):
        config.add_route("closed", "/closed")
class Set:
    many = "/{name}s"
    one = "/{name}s/{{id}}"
    many_methods = ("GET", "POST")
    one_methods = ("GET", "DELETE")
    def __init__(self, **kwargs):
        self.__dict__.update(**kwargs)
    def name_of(self, cls):
        if hasattr(cls, "name") and not callable(cls.name):
            return cls.name
        return cls.__name__.lower()
def register(**kwargs):
    def wrapped(cls):
        attach(cls, **kwargs)
        return cls
    return wrapped
def attach(cls, **kwargs):
    made = Set(**kwargs)
    def service(kind):
        path = getattr(made, kind).format_map({"name": made.name_of(cls)})
        out = Service(kind + made.name_of(cls), path)
        for method in getattr(made, f"{kind}_methods"):
            out.add_view(method, f"{kind}_{method.lower()}", klass=cls)
        return out
    def callback(context, name, ob):
        config = context.config.with_package(info.module)
        config.add_cornice_service(service("many"))
        config.add_cornice_service(service("one"))
    info = venusian.attach(cls, callback, category="pyramid")
"##,
        ),
        ("bay/lib/__init__.py", ""),
        (
            "bay/lib/cornice/__init__.py",
            "from .service import Service\n",
        ),
        ("bay/lib/cornice/service.py", "class Service:\n    pass\n"),
        (
            "bay/lib/cornice/pyramidhook.py",
            "def register(config, service):\n    config.add_route(service.name, service.path)\n",
        ),
        (
            "bay/views.py",
            r##"
from bay.core import Service, register
@register(many="/ships", one="/ships/{{ship}}")
class Ship:
    def many_get(self):
        return []
    def many_post(self):
        return {}
@register(one_methods=("GET",))
class Buoy:
    name = "marker"
tide = Service(name="tide", path="/tide")
@tide.get()
def get_tide(request):
    return {"high": True}
"##,
        ),
    ]);
    let mut got = lines(&found);
    // The step that is switched off was not run.
    got.retain(|l| !l.contains("/closed"));
    assert_eq!(
        got,
        [
            "/old/{path} GET",
            "/v3/markers GET,POST",
            "/v3/markers/{id} GET",
            "/v3/ships GET,POST",
            "/v3/ships/{ship} DELETE,GET",
            "/v3/tide GET",
        ]
    );
}

#[test]
fn a_list_of_urls_inside_another() {
    let found = read(&[
        (
            "manage.py",
            r##"import os
os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'site_.settings')
"##,
        ),
        ("site_/__init__.py", r##""##),
        ("boats/__init__.py", r##""##),
        ("docks/__init__.py", r##""##),
        (
            "site_/settings.py",
            r##"ROOT_URLCONF = 'site_.urls'
INSTALLED_APPS = ['django.contrib.admin', 'boats', 'docks.apps.DocksConfig']
DEBUG = False
"##,
        ),
        (
            "site_/urls.py",
            r##"from django.urls import path, re_path, include
urlpatterns = [path('api/', include('docks.urls')), path('b/', include('boats.urls'))]
"##,
        ),
        (
            "docks/apps.py",
            r##"
from django.apps import AppConfig
from django.urls import path, include
class Base(AppConfig):
    def get_urls(self): return []
    @property
    def urls(self):
        return self.get_urls(), self.label, self.label
class DocksConfig(Base):
    name = 'docks'
    label = 'docks'
    def ready(self):
        from .views import DockList
        self.list_view = DockList
    def get_urls(self):
        urls = super().get_urls()
        urls += [path('list/', self.list_view.as_view(), name='l'), path('sub/', include(self.sub()))]
        return urls
    def sub(self):
        from .views import DockList
        return [path('s/', DockList.as_view())]
"##,
        ),
        (
            "docks/views.py",
            r##"
from django.views import View
from django.http import JsonResponse
class DockList(View):
    def get(self, request): return JsonResponse({})
    def post(self, request): return JsonResponse({})
"##,
        ),
        (
            "docks/urls.py",
            r##"from django.urls import path, re_path, include
from . import views
urlpatterns = [path('v1/', include('docks.v1')), path('k/', views.DockList.as_view())]
"##,
        ),
        (
            "docks/v1.py",
            r##"from django.urls import path, re_path, include
from . import views
urlpatterns = [path('q/', views.DockList.as_view())]
"##,
        ),
        (
            "boats/urls.py",
            r##"from django.urls import path, re_path, include
from docks import views
urlpatterns = [path('x/', include([path('q/', views.DockList.as_view())]))]
"##,
        ),
    ]);
    assert_eq!(
        lines(&found),
        [
            "/api/k/ GET,POST",
            "/api/v1/q/ GET,POST",
            "/b/x/q/ GET,POST",
        ]
    );
}

#[test]
fn urls_next_to_a_part_that_is_not_known() {
    let found = read(&[
        (
            "manage.py",
            r##"import os
os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'site_.settings')
"##,
        ),
        ("site_/__init__.py", r##""##),
        ("boats/__init__.py", r##""##),
        ("docks/__init__.py", r##""##),
        (
            "site_/settings.py",
            r##"ROOT_URLCONF = 'site_.urls'
INSTALLED_APPS = ['django.contrib.admin', 'boats', 'docks.apps.DocksConfig']
DEBUG = False
"##,
        ),
        (
            "site_/urls.py",
            r##"from django.urls import path, re_path, include

from boats import views
from biglib.urls import more
import biglib
from boats.lazy import compute
urlpatterns = [path('a/', views.a)]
urlpatterns += more
urlpatterns += biglib.get_urls()
urlpatterns += [path('b/', views.a)] + biglib.x() + [path('c/', views.a)]
urlpatterns.extend(biglib.y())
urlpatterns += [path('d/', views.a)]
urlpatterns = [path('e/', views.a)] + urlpatterns + compute()
urlpatterns += [path('lib/', include('biglib.urls'))]
urlpatterns += [path('lib2/', include(biglib.urls)), path('z/', biglib.view)]
"##,
        ),
        (
            "boats/lazy.py",
            r##"import biglib
def compute():
    return biglib.z()
"##,
        ),
        (
            "boats/views.py",
            r##"from django.http import JsonResponse, HttpResponse
def a(request): return JsonResponse({})
"##,
        ),
    ]);
    assert_eq!(
        lines(&found),
        [
            "/a/ ANY",
            "/b/ ANY",
            "/c/ ANY",
            "/d/ ANY",
            "/e/ ANY",
            "look site_/urls.py:14 include('biglib.urls')",
            "look site_/urls.py:1 ",
            "look site_/urls.py:11 biglib.y()",
            "look site_/urls.py:1 from django.urls import path, re_path, include from boats import views from biglib.urls import more import biglib from boats.lazy import compute urlpatterns ...",
            "look site_/urls.py:15 /z/ biglib view",
        ]
    );
}

#[test]
fn urls_of_an_app_config() {
    let found = read(&[
        (
            "manage.py",
            r##"import os
os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'site_.settings')
"##,
        ),
        ("site_/__init__.py", r##""##),
        ("boats/__init__.py", r##""##),
        ("docks/__init__.py", r##""##),
        (
            "site_/settings.py",
            r##"ROOT_URLCONF = 'site_.urls'
INSTALLED_APPS = ['django.contrib.admin', 'boats', 'docks.apps.DocksConfig']
DEBUG = False
"##,
        ),
        (
            "site_/urls.py",
            r##"from django.urls import path, re_path, include

from django.apps import apps
urlpatterns = [path('d/', apps.get_app_config('docks').urls)]
"##,
        ),
        (
            "docks/apps.py",
            r##"
from django.apps import AppConfig
from django.urls import path, include
class Base(AppConfig):
    def get_urls(self): return []
    @property
    def urls(self):
        return self.get_urls(), self.label, self.label
class DocksConfig(Base):
    name = 'docks'
    label = 'docks'
    def ready(self):
        from .views import DockList
        self.list_view = DockList
    def get_urls(self):
        urls = super().get_urls()
        urls += [path('list/', self.list_view.as_view(), name='l'), path('sub/', include(self.sub()))]
        return urls
    def sub(self):
        from .views import DockList
        return [path('s/', DockList.as_view())]
"##,
        ),
        (
            "docks/views.py",
            r##"
from django.views import View
from django.http import JsonResponse
class DockList(View):
    def get(self, request): return JsonResponse({})
    def post(self, request): return JsonResponse({})
"##,
        ),
    ]);
    assert_eq!(lines(&found), ["/d/list/ GET,POST", "/d/sub/s/ GET,POST",]);
}

#[test]
fn views_of_rest_framework_in_every_way() {
    let found = read(&[
        (
            "manage.py",
            r##"import os
os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'site_.settings')
"##,
        ),
        ("site_/__init__.py", r##""##),
        ("boats/__init__.py", r##""##),
        ("docks/__init__.py", r##""##),
        (
            "site_/settings.py",
            r##"ROOT_URLCONF = 'site_.urls'
INSTALLED_APPS = ['django.contrib.admin', 'boats', 'docks.apps.DocksConfig']
DEBUG = False
"##,
        ),
        (
            "site_/urls.py",
            r##"from django.urls import path, re_path, include

from rest_framework import routers
from rest_framework.urlpatterns import format_suffix_patterns
from boats import api
class Opt(routers.DefaultRouter):
    def extend(self, other):
        self.registry.extend(other.registry)
    def register_all(self, table):
        for k, v in table.items():
            self.register(k, v, basename=k)
router = Opt(trailing_slash=False)
router.register('boats', api.BoatViewSet)
router.register(r'boats/(?P<boat_pk>[^/.]+)/oars', api.OarViewSet, basename='oar')
other = routers.SimpleRouter()
other.register('caps', api.CapViewSet, 'cap')
router.extend(other)
router.register_all({'tags': api.TagViewSet, 'x': api.XViewSet})
for name, vs in api.REG: router.register(name, vs)
urlpatterns = [
    path('api/', include(router.urls)),
    path('api2/', include((other.urls, 'o'), namespace='v2')),
    path('m/', api.BoatViewSet.as_view({'get': 'list', 'post': 'create'})),
    path('n/', api.fn), path('g/<int:pk>', api.Gen.as_view()),
    path('auth/', include('rest_framework.urls')),
]
urlpatterns += router.get_urls()
"##,
        ),
        (
            "boats/models.py",
            r##"from django.db import models
class Boat(models.Model):
    name = models.CharField(max_length=5)
"##,
        ),
        (
            "boats/api.py",
            r##"
from rest_framework import viewsets, mixins, generics, serializers
from rest_framework.decorators import action, api_view
from rest_framework.response import Response
from .models import Boat
class BS(serializers.ModelSerializer):
    class Meta:
        model = Boat
        fields = '__all__'
class Base(viewsets.ModelViewSet):
    http_method_names = ['get', 'post', 'head']
class BoatViewSet(viewsets.ModelViewSet):
    queryset = Boat.objects.all()
    serializer_class = BS
    @action(detail=True, methods=['post', 'delete'], url_path='sink/(?P<w>\w+)')
    def sink(self, request, pk=None, w=None): return Response({})
    @sink.mapping.put
    def sink_put(self, request, pk=None, w=None): return Response({})
    @action(detail=False)
    def recent_ones(self, request): return Response([])
class Extra:
    @action(detail=False, url_path='xtra')
    def xtra(self, request): return Response([])
class OarViewSet(Extra, mixins.ListModelMixin, viewsets.GenericViewSet):
    queryset = Boat.objects.all()
    serializer_class = BS
class CapViewSet(viewsets.ViewSet):
    def list(self, request): return Response([])
class TagViewSet(Base):
    queryset = Boat.objects.all()
    serializer_class = BS
class XViewSet(viewsets.ReadOnlyModelViewSet):
    queryset = Boat.objects.all()
    serializer_class = BS
    lookup_field = 'name'
    lookup_value_regex = '[a-z]+'
REG = [('r1', XViewSet)]
@api_view(['GET', 'PUT'])
def fn(request): return Response({})
class Gen(generics.RetrieveUpdateDestroyAPIView):
    queryset = Boat.objects.all()
    serializer_class = BS
"##,
        ),
    ]);
    assert_eq!(
        lines(&found),
        [
            "/api/boats GET,POST",
            "/api/boats/recent_ones GET",
            "/api/boats/{boat_pk}/oars GET",
            "/api/boats/{boat_pk}/oars/xtra GET",
            "/api/boats/{pk} DELETE,GET,PATCH,PUT",
            "/api/boats/{pk}/sink/{w} DELETE,POST,PUT",
            "/api/caps GET",
            "/api/r1 GET",
            "/api/r1/{name} GET",
            "/api/tags GET,POST",
            "/api/tags/{pk} GET",
            "/api/x GET",
            "/api/x/{name} GET",
            "/api2/caps/ GET",
            "/auth/login/ GET,POST,PUT",
            "/auth/logout/ POST",
            "/boats GET,POST",
            "/boats/recent_ones GET",
            "/boats/{boat_pk}/oars GET",
            "/boats/{boat_pk}/oars/xtra GET",
            "/boats/{pk} DELETE,GET,PATCH,PUT",
            "/boats/{pk}/sink/{w} DELETE,POST,PUT",
            "/caps GET",
            "/g/{pk} DELETE,GET,PATCH,PUT",
            "/m/ GET,POST",
            "/n/ GET,PUT",
            "/r1 GET",
            "/r1/{name} GET",
            "/tags GET,POST",
            "/tags/{pk} GET",
            "/x GET",
            "/x/{name} GET",
        ]
    );
}

#[test]
fn a_decorator_made_by_a_decorator() {
    let found = read(&[
        (
            "manage.py",
            r##"import os
os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'site_.settings')
"##,
        ),
        ("site_/__init__.py", r##""##),
        ("boats/__init__.py", r##""##),
        ("docks/__init__.py", r##""##),
        (
            "site_/settings.py",
            r##"ROOT_URLCONF = 'site_.urls'
INSTALLED_APPS = ['django.contrib.admin', 'boats', 'docks.apps.DocksConfig']
DEBUG = False
"##,
        ),
        (
            "site_/urls.py",
            r##"from django.urls import path, re_path, include
from docks import views as v
urlpatterns = [path('a', v.A.as_view()), path('b', v.B.as_view()), path('c', v.c), path('d/<int:pk>', v.d), path('e', v.e), path('f', v.f)]
"##,
        ),
        (
            "docks/apps.py",
            r##"
from django.apps import AppConfig
from django.urls import path, include
class Base(AppConfig):
    def get_urls(self): return []
    @property
    def urls(self):
        return self.get_urls(), self.label, self.label
class DocksConfig(Base):
    name = 'docks'
    label = 'docks'
    def ready(self):
        from .views import DockList
        self.list_view = DockList
    def get_urls(self):
        urls = super().get_urls()
        urls += [path('list/', self.list_view.as_view(), name='l'), path('sub/', include(self.sub()))]
        return urls
    def sub(self):
        from .views import DockList
        return [path('s/', DockList.as_view())]
"##,
        ),
        (
            "docks/views.py",
            r##"
from django.http import JsonResponse, HttpResponse
from django.views.generic import TemplateView, FormView
from django.views.decorators.http import require_GET, require_POST
from site_.auth import captain_only, crew_only, optional
@captain_only
class A(TemplateView): pass
@crew_only
class B(FormView): pass
@require_GET
@captain_only
def c(request): return JsonResponse({})
@crew_only
@require_POST
def d(request, pk): return JsonResponse({})
@optional
def e(request): return JsonResponse({})
@optional(key='q')
def f(request): return JsonResponse({})
"##,
        ),
        (
            "site_/auth.py",
            r##"
import inspect
from functools import wraps
from django.core.exceptions import PermissionDenied
from django.utils.decorators import method_decorator
def check(test):
    def on_function(view):
        @wraps(view)
        def inner(request, *args, **kwargs):
            if not test(request.user):
                raise PermissionDenied
            return view(request, *args, **kwargs)
        return inner
    def on_both(thing):
        if inspect.isclass(thing):
            return method_decorator(on_function, name='dispatch')(thing)
        return on_function(thing)
    return on_both
def check2(test):
    def deco(thing):
        if isinstance(thing, type):
            thing.dispatch = method_decorator(deco)(thing.dispatch)
            return thing
        def inner(request, *a, **k):
            return thing(request, *a, **k)
        return inner
    return deco
@check
def captain_only(user):
    return user.is_captain
@check2
def crew_only(user):
    return user.is_crew
def optional(view=None, *, key='x'):
    def deco(view):
        @wraps(view)
        def inner(request, *a, **k): return view(request, *a, **k)
        return inner
    if view is None:
        return deco
    return deco(view)
"##,
        ),
    ]);
    assert_eq!(
        lines(&found),
        [
            "/a GET",
            "/b GET,POST,PUT",
            "/c GET",
            "/d/{pk} POST",
            "/e ANY",
            "/f ANY",
        ]
    );
}

#[test]
fn a_router_among_the_urls() {
    let found = read(&[
        (
            "manage.py",
            r##"import os
os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'site_.settings')
"##,
        ),
        ("site_/__init__.py", r##""##),
        ("boats/__init__.py", r##""##),
        ("docks/__init__.py", r##""##),
        (
            "site_/settings.py",
            r##"ROOT_URLCONF = 'site_.urls'
INSTALLED_APPS = ['django.contrib.admin', 'boats', 'docks.apps.DocksConfig']
DEBUG = False
"##,
        ),
        (
            "site_/urls.py",
            r##"from django.urls import path, re_path, include
from rest_framework import routers
from boats import api
from boats.routes import get_router
router = routers.DefaultRouter()
router.register('boats', api.CapViewSet)
urls = router.urls
urls.append(path('z/', api.fn))
urlpatterns = [path('n/', api.fn), *router.urls]
urlpatterns += get_router().urls
urlpatterns += [path('v1/', include(router.urls + [path('q/', api.fn)])), path('w/', include((urls, 'x')))]
"##,
        ),
        (
            "boats/models.py",
            r##"from django.db import models
class Boat(models.Model):
    name = models.CharField(max_length=5)
"##,
        ),
        (
            "boats/api.py",
            r##"
from rest_framework import viewsets, mixins, generics, serializers
from rest_framework.decorators import action, api_view
from rest_framework.response import Response
from .models import Boat
class BS(serializers.ModelSerializer):
    class Meta:
        model = Boat
        fields = '__all__'
class Base(viewsets.ModelViewSet):
    http_method_names = ['get', 'post', 'head']
class BoatViewSet(viewsets.ModelViewSet):
    queryset = Boat.objects.all()
    serializer_class = BS
    @action(detail=True, methods=['post', 'delete'], url_path='sink/(?P<w>\w+)')
    def sink(self, request, pk=None, w=None): return Response({})
    @sink.mapping.put
    def sink_put(self, request, pk=None, w=None): return Response({})
    @action(detail=False)
    def recent_ones(self, request): return Response([])
class Extra:
    @action(detail=False, url_path='xtra')
    def xtra(self, request): return Response([])
class OarViewSet(Extra, mixins.ListModelMixin, viewsets.GenericViewSet):
    queryset = Boat.objects.all()
    serializer_class = BS
class CapViewSet(viewsets.ViewSet):
    def list(self, request): return Response([])
class TagViewSet(Base):
    queryset = Boat.objects.all()
    serializer_class = BS
class XViewSet(viewsets.ReadOnlyModelViewSet):
    queryset = Boat.objects.all()
    serializer_class = BS
    lookup_field = 'name'
    lookup_value_regex = '[a-z]+'
REG = [('r1', XViewSet)]
@api_view(['GET', 'PUT'])
def fn(request): return Response({})
class Gen(generics.RetrieveUpdateDestroyAPIView):
    queryset = Boat.objects.all()
    serializer_class = BS
"##,
        ),
        (
            "boats/routes.py",
            r##"from rest_framework.routers import SimpleRouter
from . import api
def get_router():
    r = SimpleRouter()
    r.register('x', api.CapViewSet, 'x')
    return r
"##,
        ),
    ]);
    assert_eq!(
        lines(&found),
        [
            "/boats/ GET",
            "/n/ GET,PUT",
            "/v1/boats/ GET",
            "/v1/q/ GET,PUT",
            "/v1/z/ GET,PUT",
            "/w/boats/ GET",
            "/w/z/ GET,PUT",
            "/x/ GET",
            "/z/ GET,PUT",
        ]
    );
}

#[test]
fn a_path_with_a_translation() {
    let found = read(&[
        (
            "manage.py",
            r##"import os
os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'site_.settings')
"##,
        ),
        ("site_/__init__.py", r##""##),
        ("boats/__init__.py", r##""##),
        ("docks/__init__.py", r##""##),
        (
            "site_/settings.py",
            r##"ROOT_URLCONF = 'site_.urls'
INSTALLED_APPS = ['django.contrib.admin', 'boats', 'docks.apps.DocksConfig']
DEBUG = False
"##,
        ),
        (
            "site_/urls.py",
            r##"from django.urls import path, re_path, include
from django.utils.translation import gettext_lazy as _
from django.utils.translation import pgettext_lazy
from docks.views import DockList
urlpatterns = [path(_('boats/'), include([path(pgettext_lazy('url', 'new/'), DockList.as_view())]))]
"##,
        ),
        (
            "docks/apps.py",
            r##"
from django.apps import AppConfig
from django.urls import path, include
class Base(AppConfig):
    def get_urls(self): return []
    @property
    def urls(self):
        return self.get_urls(), self.label, self.label
class DocksConfig(Base):
    name = 'docks'
    label = 'docks'
    def ready(self):
        from .views import DockList
        self.list_view = DockList
    def get_urls(self):
        urls = super().get_urls()
        urls += [path('list/', self.list_view.as_view(), name='l'), path('sub/', include(self.sub()))]
        return urls
    def sub(self):
        from .views import DockList
        return [path('s/', DockList.as_view())]
"##,
        ),
        (
            "docks/views.py",
            r##"
from django.views import View
from django.http import JsonResponse
class DockList(View):
    def get(self, request): return JsonResponse({})
    def post(self, request): return JsonResponse({})
"##,
        ),
    ]);
    assert_eq!(lines(&found), ["/boats/new/ GET,POST",]);
}
#[test]
fn ninja_urls_taken_from_their_tuple() {
    let found = read(&[
        (
            "manage.py",
            r##"import os
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")
"##,
        ),
        ("shop/__init__.py", r##""##),
        ("shop/api/__init__.py", r##""##),
        (
            "shop/settings.py",
            r##"ROOT_URLCONF = "shop.urls"
INSTALLED_APPS = ["shop"]
"##,
        ),
        (
            "shop/urls.py",
            r##"from django.urls import path, include
urlpatterns = [path("api/", include("shop.api.urls"))]
"##,
        ),
        (
            "shop/api/urls.py",
            r##"from django.urls import path, include
urlpatterns = [path("v1/", include("shop.api.first"))]
"##,
        ),
        (
            "shop/api/boats.py",
            r##"from ninja import Router
router = Router(tags=["Boats"])
@router.get("/boats", url_name="boats")
def boats(request):
    return {"a": 1}
"##,
        ),
        (
            "shop/api/first.py",
            r##"from ninja import NinjaAPI, Swagger

def register(api: NinjaAPI) -> NinjaAPI:
    from shop.plugins import found
    for app in found().values():
        routers = getattr(app, "get_api_routers", None)
        for prefix, router in routers(1) if routers is not None else ():
            api.add_router(prefix, router)
    api.add_router("/core/", "shop.api.boats.router")
    return api

api = NinjaAPI(title="x")
api = register(api)
urls = api.urls
urlpatterns = urls[0]
"##,
        ),
    ]);
    assert_eq!(lines(&found), ["/api/v1/core/boats GET",]);
}
#[test]
fn resolvers_made_by_hand() {
    let found = read(&[
        (
            "manage.py",
            r##"import os
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")
"##,
        ),
        ("shop/__init__.py", r##""##),
        ("shop/api/__init__.py", r##""##),
        (
            "shop/settings.py",
            r##"ROOT_URLCONF = "shop.urls"
INSTALLED_APPS = ["shop"]
"##,
        ),
        (
            "shop/urls.py",
            r##"from django.urls import path, include
urlpatterns = [path("api/", include("shop.api.urls"))]
"##,
        ),
        (
            "shop/api/urls.py",
            r##"from django.urls import path
from django.urls.resolvers import RegexPattern, RoutePattern, URLPattern, URLResolver

def plain(request):
    return None
urlpatterns = [URLResolver(RoutePattern("v1/"), "shop.api.first", app_name="ninja"), URLPattern(RoutePattern("plain/"), plain), URLPattern(RegexPattern(r"^old/(?P<no>[0-9]+)$"), plain)]
"##,
        ),
        (
            "shop/api/boats.py",
            r##"from ninja import Router
router = Router(tags=["Boats"])
@router.get("/boats", url_name="boats")
def boats(request):
    return {"a": 1}
"##,
        ),
        (
            "shop/api/first.py",
            r##"from ninja import NinjaAPI, Swagger

def register(api: NinjaAPI) -> NinjaAPI:
    api.add_router("/core/", "shop.api.boats.router")
    return api

api = NinjaAPI(title="x")
api = register(api)
urls = api.urls
urlpatterns = urls[0]
"##,
        ),
    ]);
    assert_eq!(
        lines(&found),
        [
            "/api/old/{no} ANY",
            "/api/plain/ ANY",
            "/api/v1/core/boats GET",
        ]
    );
}
#[test]
fn a_resolver_of_the_project() {
    let found = read(&[
        (
            "manage.py",
            r##"import os
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")
"##,
        ),
        ("shop/__init__.py", r##""##),
        ("shop/api/__init__.py", r##""##),
        (
            "shop/settings.py",
            r##"ROOT_URLCONF = "shop.urls"
INSTALLED_APPS = ["shop"]
"##,
        ),
        (
            "shop/urls.py",
            r##"from django.urls import path, include
urlpatterns = [path("api/", include("shop.api.urls"))]
"##,
        ),
        (
            "shop/api/urls.py",
            r##"from django.urls import path
from django.urls.resolvers import RegexPattern, RoutePattern, URLPattern, URLResolver
class Later(URLResolver):
    def _populate(self):
        super()._populate()

def plain(request):
    return None
urlpatterns = [Later(RoutePattern("v1/"), "shop.api.first", app_name="ninja", namespace="x")]
"##,
        ),
        (
            "shop/api/boats.py",
            r##"from ninja import Router
router = Router(tags=["Boats"])
@router.get("/boats", url_name="boats")
def boats(request):
    return {"a": 1}
"##,
        ),
        (
            "shop/api/first.py",
            r##"from ninja import NinjaAPI, Swagger

def register(api: NinjaAPI) -> NinjaAPI:
    api.add_router("/core/", "shop.api.boats.router")
    return api

api = NinjaAPI(title="x")
api = register(api)
urls = api.urls
urlpatterns = urls[0]
"##,
        ),
    ]);
    assert_eq!(lines(&found), ["/api/v1/core/boats GET",]);
}

/// Lists, types, settings and classes that contain themselves come to an end.
#[test]
fn programs_that_contain_themselves() {
    type Program<'a> = (&'a [&'a str], &'a [(&'a str, &'a str)]);
    let programs: [Program<'_>; 9] = [
        (
            &["/a/ ANY"],
            &[
                (
                    "manage.py",
                    r##"import os
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")
from django.core.management import execute_from_command_line
"##,
                ),
                (
                    "shop/settings.py",
                    r##"ROOT_URLCONF = "shop.urls"
INSTALLED_APPS = ["rest_framework"]
"##,
                ),
                (
                    "shop/urls.py",
                    r##"from django.urls import path, include
from shop import views
urlpatterns = [path("a/", views.boats), path("x/", include("shop.urls"))]
"##,
                ),
                (
                    "shop/views.py",
                    r##"from django.http import JsonResponse
def boats(request):
    return JsonResponse({"a": 1})
"##,
                ),
            ],
        ),
        (
            &["/x/a/ ANY"],
            &[
                (
                    "manage.py",
                    r##"import os
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")
from django.core.management import execute_from_command_line
"##,
                ),
                (
                    "shop/settings.py",
                    r##"ROOT_URLCONF = "shop.urls"
INSTALLED_APPS = ["rest_framework"]
"##,
                ),
                (
                    "shop/urls.py",
                    r##"from django.urls import path, include
urlpatterns = [path("x/", include("shop.b"))]
"##,
                ),
                (
                    "shop/views.py",
                    r##"from django.http import JsonResponse
def boats(request):
    return JsonResponse({"a": 1})
"##,
                ),
                (
                    "shop/b.py",
                    r##"from django.urls import path, include
from shop import views
urlpatterns = [path("a/", views.boats), path("y/", include("shop.urls"))]
"##,
                ),
            ],
        ),
        (
            &["/n/ POST"],
            &[
                (
                    "manage.py",
                    r##"import os
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")
from django.core.management import execute_from_command_line
"##,
                ),
                (
                    "shop/settings.py",
                    r##"ROOT_URLCONF = "shop.urls"
INSTALLED_APPS = ["rest_framework"]
"##,
                ),
                (
                    "shop/urls.py",
                    r##"from django.urls import path
from rest_framework import serializers, generics
class Node(serializers.Serializer):
    name = serializers.CharField()
    def get_fields(self):
        f = super().get_fields()
        f["kids"] = Node(many=True)
        return f
class V(generics.CreateAPIView):
    serializer_class = Node
urlpatterns = [path("n/", V.as_view())]
"##,
                ),
                (
                    "shop/views.py",
                    r##"from django.http import JsonResponse
def boats(request):
    return JsonResponse({"a": 1})
"##,
                ),
            ],
        ),
        (
            &["/n/ GET"],
            &[
                (
                    "manage.py",
                    r##"import os
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")
from django.core.management import execute_from_command_line
"##,
                ),
                (
                    "shop/settings.py",
                    r##"ROOT_URLCONF = "shop.urls"
INSTALLED_APPS = ["rest_framework"]
"##,
                ),
                (
                    "shop/urls.py",
                    r##"from django.urls import path
from rest_framework import serializers, generics
class A(serializers.Serializer):
    b = serializers.SerializerMethodField()
    def get_b(self, o):
        return B(o).data
class B(serializers.Serializer):
    a = A()
class V(generics.RetrieveAPIView):
    serializer_class = B
urlpatterns = [path("n/", V.as_view())]
"##,
                ),
                (
                    "shop/views.py",
                    r##"from django.http import JsonResponse
def boats(request):
    return JsonResponse({"a": 1})
"##,
                ),
            ],
        ),
        (
            &["/api/t POST"],
            &[
                (
                    "manage.py",
                    r##"import os
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")
from django.core.management import execute_from_command_line
"##,
                ),
                (
                    "shop/settings.py",
                    r##"ROOT_URLCONF = "shop.urls"
INSTALLED_APPS = ["rest_framework"]
"##,
                ),
                (
                    "shop/urls.py",
                    r##"from typing import List, Optional
from django.urls import path
from ninja import NinjaAPI, Schema
api = NinjaAPI()
class T(Schema):
    kids: List["T"]
    up: Optional["T"]
@api.post("/t", response=T)
def t(request, body: T):
    return body
urlpatterns = [path("api/", api.urls)]
"##,
                ),
                (
                    "shop/views.py",
                    r##"from django.http import JsonResponse
def boats(request):
    return JsonResponse({"a": 1})
"##,
                ),
            ],
        ),
        (
            &["/b ANY"],
            &[
                (
                    "app/__init__.py",
                    r##"from pyramid.config import Configurator

def main(g, **settings):
    config = Configurator(settings=settings)
    config.include("app.part")
    return config.make_wsgi_app()
"##,
                ),
                (
                    "app/part.py",
                    r##"def includeme(config):
    config.include("app.part")
    config.add_route("b", "/b")
    config.add_view(lambda r: {}, route_name="b", renderer="json")
"##,
                ),
            ],
        ),
        (
            &["/n/ GET"],
            &[
                (
                    "manage.py",
                    r##"import os
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")
from django.core.management import execute_from_command_line
"##,
                ),
                (
                    "shop/settings.py",
                    r##"ROOT_URLCONF = "shop.urls"
INSTALLED_APPS = ["rest_framework"]
"##,
                ),
                (
                    "shop/urls.py",
                    r##"from django.urls import path
from django.views import View
class A(B):
    def get(self, request):
        return self.get(request)
class B(A):
    pass
urlpatterns = [path("n/", A.as_view())]
"##,
                ),
                (
                    "shop/views.py",
                    r##"from django.http import JsonResponse
def boats(request):
    return JsonResponse({"a": 1})
"##,
                ),
            ],
        ),
        (
            &["/a/ ANY"],
            &[
                (
                    "manage.py",
                    r##"import os
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")
from django.core.management import execute_from_command_line
"##,
                ),
                (
                    "shop/settings.py",
                    r##"from shop.settings import *
from shop.base import *
ROOT_URLCONF = "shop.urls"
"##,
                ),
                (
                    "shop/urls.py",
                    r##"from django.urls import path
from shop import views
urlpatterns = [path("a/", views.boats)]
"##,
                ),
                (
                    "shop/views.py",
                    r##"from django.http import JsonResponse
def boats(request):
    return JsonResponse({"a": 1})
"##,
                ),
                (
                    "shop/base.py",
                    r##"from shop.settings import *
"##,
                ),
            ],
        ),
        (
            &["/a/ GET,POST", "/a/{pk}/ DELETE,GET,PATCH,PUT"],
            &[
                (
                    "manage.py",
                    r##"import os
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")
from django.core.management import execute_from_command_line
"##,
                ),
                (
                    "shop/settings.py",
                    r##"ROOT_URLCONF = "shop.urls"
INSTALLED_APPS = ["rest_framework"]
"##,
                ),
                (
                    "shop/urls.py",
                    r##"from django.urls import path
from rest_framework import serializers, viewsets, routers
from shop.models import A
class S(serializers.ModelSerializer):
    class Meta:
        model = A
        fields = "__all__"
        depth = 9
class V(viewsets.ModelViewSet):
    serializer_class = S
    queryset = A.objects.all()
r = routers.SimpleRouter()
r.register("a", V)
urlpatterns = r.urls
"##,
                ),
                (
                    "shop/views.py",
                    r##"from django.http import JsonResponse
def boats(request):
    return JsonResponse({"a": 1})
"##,
                ),
                (
                    "shop/models.py",
                    r##"from django.db import models
class A(models.Model):
    b = models.ForeignKey("B", on_delete=models.CASCADE)
class B(models.Model):
    a = models.ForeignKey(A, on_delete=models.CASCADE)
"##,
                ),
            ],
        ),
    ];
    for (expected, program) in programs {
        let found = read(program);
        let mut routes = lines(&found);
        routes.retain(|line| !line.starts_with("look "));
        assert_eq!(routes, expected, "{program:?}");
    }
}
