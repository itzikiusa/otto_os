//! Small programs for Django, its REST framework, Django Ninja and Pyramid:
//! one for every kind of mistake the readers of these made.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde_json::Value;

use super::read_sources;
use crate::langs::script::Sources;
use crate::langs::Found;
use crate::model::{Auth, Op, Request};

fn read(files: &[(&str, &str)]) -> Found {
    let texts: BTreeMap<String, String> = files
        .iter()
        .map(|(rel, text)| ((*rel).to_owned(), (*text).to_owned()))
        .collect();
    let paths: BTreeSet<String> = texts.keys().cloned().collect();
    read_sources(Sources { texts, paths }, Arc::new(AtomicBool::new(false)))
}

/// A schema in a few words: {name!: string(date), more: [integer]|null}
fn brief(found: &Found, schema: &Value, depth: usize) -> String {
    if depth > 8 {
        return "...".to_owned();
    }
    if let Some(name) = schema.get("$ref").and_then(Value::as_str) {
        let name = name.rsplit('/').next().unwrap_or("");
        return brief(found, &found.components.schemas[name], depth + 1);
    }
    let many = |key: &str, sep: &str| -> Option<String> {
        let parts = schema.get(key)?.as_array()?;
        Some(
            parts
                .iter()
                .map(|p| brief(found, p, depth + 1))
                .collect::<Vec<_>>()
                .join(sep),
        )
    };
    let mut out = if let Some(vals) = schema.get("enum").and_then(Value::as_array) {
        vals.iter()
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
            .collect::<Vec<_>>()
            .join("/")
    } else if let Some(parts) = many("anyOf", " or ")
        .or_else(|| many("oneOf", " or "))
        .or_else(|| many("allOf", " & "))
    {
        parts
    } else if let Some(items) = schema.get("items") {
        format!("[{}]", brief(found, items, depth + 1))
    } else if let Some(props) = schema.get("properties").and_then(Value::as_object) {
        let needed: Vec<&str> = schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let parts: Vec<String> = props
            .iter()
            .map(|(k, v)| {
                let mark = if needed.contains(&k.as_str()) {
                    "!"
                } else {
                    ""
                };
                format!("{k}{mark}: {}", brief(found, v, depth + 1))
            })
            .collect();
        format!("{{{}}}", parts.join(", "))
    } else if let Some(more) = schema.get("additionalProperties").filter(|m| m.is_object()) {
        format!("{{*: {}}}", brief(found, more, depth + 1))
    } else {
        schema
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_owned()
    };
    if let Some(more) = schema
        .get("format")
        .or_else(|| schema.get("pattern"))
        .and_then(Value::as_str)
    {
        out = format!("{out}({more})");
    }
    if schema.get("nullable") == Some(&Value::Bool(true)) {
        out.push_str("|null");
    }
    out
}

/// An operation in one line, with everything it says.
fn told(found: &Found, op: &Op) -> String {
    let mut out = format!("{} {}", op.method, op.path);
    for p in &op.params {
        let mark = if p.required { "!" } else { "" };
        out.push_str(&format!(
            " {:?}:{}{mark}={}",
            p.place,
            p.name,
            brief(found, &p.schema, 0)
        ));
    }
    match &op.request {
        Request::None => {}
        Request::Unknown => out.push_str(" < ?"),
        Request::Bodies { bodies, required } => {
            for b in bodies {
                let mark = if *required { "" } else { "?" };
                let mime = b
                    .mime
                    .trim_start_matches("application/")
                    .trim_start_matches("x-www-form-");
                out.push_str(&format!(" <{mark} {mime} {}", brief(found, &b.schema, 0)));
            }
        }
    }
    for r in &op.replies {
        let status = r.status.map_or_else(|| "?".to_owned(), |s| s.to_string());
        out.push_str(&format!(" > {status}"));
        if let Some(mime) = &r.mime {
            out.push_str(&format!(" {}", mime.trim_start_matches("application/")));
        }
        if let Some(schema) = &r.schema {
            out.push_str(&format!(" {}", brief(found, schema, 0)));
        }
    }
    if !matches!(op.auth, Auth::None) {
        out.push_str(" login");
    }
    out
}

/// Every operation, then what a person has to look at.
fn all(found: &Found) -> Vec<String> {
    let mut out: Vec<String> = found.ops.iter().map(|o| told(found, o)).collect();
    out.sort();
    out.extend(
        found
            .needs_look
            .iter()
            .map(|n| format!("look {}:{} {}", n.file, n.line, n.text)),
    );
    out
}

const SETTINGS: &str = "ROOT_URLCONF = \"port.urls\"\n";

#[test]
fn drf_two_sides_of_a_serializer() {
    let found = read(&[
        ("port/settings.py", SETTINGS),
        (
            "port/urls.py",
            r##"
from django.urls import path
from . import views
urlpatterns = [
    path("ships/", views.Ships.as_view()),
    path("ships/<int:pk>/", views.Ship.as_view()),
    path("manifest/", views.Manifest.as_view()),
    path("crew/", views.Crew.as_view()),
]
"##,
        ),
        (
            "port/models.py",
            r##"
from django.contrib.auth import get_user_model
from django.conf import settings
from django.db import models

class Ship(models.Model):
    name = models.CharField(max_length=40)
    captain = models.ForeignKey(get_user_model(), on_delete=models.CASCADE)
    mate = models.ForeignKey(settings.AUTH_USER_MODEL, null=True, on_delete=models.SET_NULL, related_name="mated")
    berth = models.IntegerField(default=3)

class Cargo(models.Model):
    ship = models.ForeignKey(Ship, related_name="cargo", on_delete=models.CASCADE)
    tons = models.FloatField()
"##,
        ),
        (
            "port/views.py",
            r##"
from rest_framework import generics, parsers, serializers, status
from rest_framework.response import Response
from rest_framework.views import APIView
from drf_spectacular.utils import extend_schema_field
from .models import Cargo, Ship as ShipModel

class CargoSerializer(serializers.ModelSerializer):
    class Meta:
        model = Cargo
        fields = ["id", "tons"]

class ShipSerializer(serializers.ModelSerializer):
    secret = serializers.CharField(write_only=True)
    cargo = CargoSerializer(many=True, read_only=True)
    age = serializers.SerializerMethodField()
    flag = serializers.SerializerMethodField()
    weight = serializers.SerializerMethodField()
    captain_name = serializers.ReadOnlyField(source="captain.username")

    class Meta:
        model = ShipModel
        fields = ["id", "name", "captain", "mate", "berth", "secret", "cargo", "age", "flag", "weight", "captain_name"]

    def get_age(self, ship) -> int:
        return 4

    @extend_schema_field(serializers.BooleanField())
    def get_flag(self, ship):
        return ship.anything

    def get_weight(self, ship):
        return "%d tons" % ship.berth

class Ships(generics.ListCreateAPIView):
    queryset = ShipModel.objects.all()
    serializer_class = ShipSerializer

class Ship(generics.RetrieveUpdateAPIView):
    queryset = ShipModel.objects.all()
    serializer_class = ShipSerializer

class ManifestSerializer(serializers.Serializer):
    sheet = serializers.FileField()
    title = serializers.CharField(required=False)

class Manifest(APIView):
    parser_classes = [parsers.MultiPartParser]

    def put(self, request):
        checked = ManifestSerializer(data=request.data)
        checked.is_valid(raise_exception=True)
        return Response(status=status.HTTP_204_NO_CONTENT)

class CrewSerializer(serializers.Serializer):
    name = serializers.CharField(default="Jo")
    rank = serializers.ChoiceField(choices=["mate", "cook"], required=False)

class Crew(APIView):
    def post(self, request):
        checked = CrewSerializer(data=request.data, many=True)
        checked.is_valid(raise_exception=True)
        return Response(checked.data, status=201)
"##,
        ),
    ]);
    assert_eq!(
        all(&found),
        [
            r##"GET /ships/ > 200 json [{id!: integer, name!: string, captain!: integer, mate: integer|null, berth: integer, cargo!: [{id!: integer, tons!: number}], age!: integer, flag!: boolean, weight!: string, captain_name!: string}]"##,
            r##"GET /ships/{pk}/ Path:pk!=integer > 200 json {id!: integer, name!: string, captain!: integer, mate: integer|null, berth: integer, cargo!: [{id!: integer, tons!: number}], age!: integer, flag!: boolean, weight!: string, captain_name!: string} > 404 json {detail!: string}"##,
            r##"PATCH /ships/{pk}/ Path:pk!=integer <? json {name: string, captain: integer, mate: integer|null, berth: integer, secret: string} <? urlencoded {name: string, captain: integer, mate: integer|null, berth: integer, secret: string} <? multipart/form-data {name: string, captain: integer, mate: integer|null, berth: integer, secret: string} > 200 json {id!: integer, name!: string, captain!: integer, mate: integer|null, berth: integer, cargo!: [{id!: integer, tons!: number}], age!: integer, flag!: boolean, weight!: string, captain_name!: string} > 400 json object > 404 json {detail!: string}"##,
            r##"POST /crew/ < json [{name: string, rank: mate/cook}] < urlencoded [{name: string, rank: mate/cook}] < multipart/form-data [{name: string, rank: mate/cook}] > 201 json [{name: string, rank: mate/cook}] > 400 json [object]"##,
            r##"POST /ships/ < json {name!: string, captain!: integer, mate: integer|null, berth: integer, secret!: string} < urlencoded {name!: string, captain!: integer, mate: integer|null, berth: integer, secret!: string} < multipart/form-data {name!: string, captain!: integer, mate: integer|null, berth: integer, secret!: string} > 201 json {id!: integer, name!: string, captain!: integer, mate: integer|null, berth: integer, cargo!: [{id!: integer, tons!: number}], age!: integer, flag!: boolean, weight!: string, captain_name!: string} > 400 json object"##,
            r##"PUT /manifest/ < multipart/form-data {sheet!: string(binary), title: string} > 204 > 400 json object"##,
            r##"PUT /ships/{pk}/ Path:pk!=integer < json {name!: string, captain!: integer, mate: integer|null, berth: integer, secret!: string} < urlencoded {name!: string, captain!: integer, mate: integer|null, berth: integer, secret!: string} < multipart/form-data {name!: string, captain!: integer, mate: integer|null, berth: integer, secret!: string} > 200 json {id!: integer, name!: string, captain!: integer, mate: integer|null, berth: integer, cargo!: [{id!: integer, tons!: number}], age!: integer, flag!: boolean, weight!: string, captain_name!: string} > 400 json object > 404 json {detail!: string}"##,
        ]
    );
}

#[test]
fn drf_routers_lookups_and_library_urls() {
    let found = read(&[
        ("port/settings.py", SETTINGS),
        (
            "port/urls.py",
            r##"
from django.contrib import admin
from django.urls import include, path, re_path
from rest_framework.routers import DefaultRouter, SimpleRouter
from rest_framework.urlpatterns import format_suffix_patterns
from . import views

docks = SimpleRouter(use_regex_path=False)
docks.register("docks", views.Docks, basename="dock")
buoys = SimpleRouter(trailing_slash=False)
buoys.register("buoys", views.Buoys, basename="buoy")
plain = format_suffix_patterns([path("tide/", views.tide)])

urlpatterns = [
    path("admin/", admin.site.urls),
    path("auth/", include("rest_framework.urls")),
    path("a/", include(docks.urls)),
    re_path(r"^b/(?P<bay>\d+)/", include(buoys.urls)),
] + plain
"##,
        ),
        (
            "port/views.py",
            r##"
from rest_framework import serializers, viewsets
from rest_framework.decorators import action, api_view
from rest_framework.response import Response

class Short(serializers.Serializer):
    code = serializers.CharField()

class Long(serializers.Serializer):
    code = serializers.CharField()
    depth = serializers.FloatField()

class Docks(viewsets.ViewSet):
    lookup_value_converter = "int"

    def retrieve(self, request, pk=None):
        return Response({"pk": pk})

class Buoys(viewsets.GenericViewSet):
    lookup_field = "code"
    lookup_value_regex = "[a-z]{3}"
    serializer_class = Short

    def get_serializer_class(self):
        if self.action == "sink":
            return Long
        return super().get_serializer_class()

    def retrieve(self, request, bay, code):
        return Response({"bay": bay, "code": code})

    @action(detail=True, methods=["post"])
    def sink(self, request, bay, code):
        data = self.get_serializer(data=request.data)
        data.is_valid(raise_exception=True)
        return Response(data.data)

@api_view(["GET"])
def tide(request, format=None):
    return Response({"high": True})
"##,
        ),
    ]);
    assert_eq!(
        all(&found),
        [
            r##"GET /a/docks/{pk}/ Path:pk!=integer > 200 json {pk!: integer}"##,
            r##"GET /auth/login/ > 200 text/html string"##,
            r##"GET /b/{bay}/buoys/{code} Path:bay!=integer Path:code!=string(^[a-z]{3}$) > 200 json {bay!: string, code!: string}"##,
            r##"GET /tide/ > 200 json {high!: boolean}"##,
            r##"POST /auth/login/ < ? > 302"##,
            r##"POST /auth/logout/ < ? > 302"##,
            r##"POST /b/{bay}/buoys/{code}/sink Path:bay!=integer Path:code!=string(^[a-z]{3}$) < json {code!: string, depth!: number} < urlencoded {code!: string, depth!: number} < multipart/form-data {code!: string, depth!: number} > 200 json {code!: string, depth!: number} > 400 json object"##,
            r##"PUT /auth/login/ < ? > 302"##,
        ]
    );
}

#[test]
fn django_url_lists() {
    let found = read(&[
        (
            "port/settings.py",
            r##"
ROOT_URLCONF = "port.urls"
LANGUAGE_CODE = "nl"
LANGUAGES = [("nl", "Dutch"), ("fr", "French")]
"##,
        ),
        (
            "port/urls.py",
            r##"
from django.conf.urls.i18n import i18n_patterns
from django.contrib.auth.decorators import login_required
from django.urls import include, path, re_path
from django.views.decorators.http import require_POST, require_http_methods
from django.views.generic import RedirectView
from . import views

inner = [path("level/", views.level), path("own/", views.level, {"zone": 7})]
urlpatterns = [
    path("quay/<int:nr>/", include(inner), {"zone": "north"}),
    path("mine/", login_required(views.Mine.as_view())),
    path("cut/", require_POST(views.any_way)),
    path("set/", require_http_methods(["PUT", "DELETE"])(views.any_way)),
    path("some/", views.some),
    path("moved/", RedirectView.as_view(url="/new/", permanent=True)),
    path("moving/", RedirectView.as_view(url="/new/")),
    re_path(r"^mast/(?P<height>\d+)$", views.mast),
]
urlpatterns += i18n_patterns(path("hello/", views.hello), prefix_default_language=False)
handler404 = "port.views.lost"
"##,
        ),
        (
            "port/views.py",
            r##"
from django.http import Http404, HttpResponse, HttpResponseNotAllowed, JsonResponse
from django.views import View

def level(request, nr, zone):
    return JsonResponse({"nr": nr, "zone": zone})

class Mine(View):
    def get(self, request):
        return JsonResponse({"mine": [1, 2] * request.user.count})

def any_way(request):
    return HttpResponse(status=204)

def some(request):
    if request.method == "PATCH":
        return JsonResponse({"patched": True})
    if request.method == "GET":
        raise Http404()
    return HttpResponseNotAllowed(["GET", "PATCH"])

def mast(request, height):
    return JsonResponse({"height": height, "double": int(height) * 2})

def hello(request):
    return HttpResponse("hoi", content_type="text/plain")

def lost(request, exception):
    return JsonResponse({"lost": True}, status=404)
"##,
        ),
    ]);
    assert_eq!(
        all(&found),
        [
            r##"ANY /fr/hello/ > 200 text/plain string"##,
            r##"ANY /hello/ > 200 text/plain string"##,
            r##"ANY /mast/{height} Path:height!=integer > 200 json {height!: string, double!: integer}"##,
            r##"ANY /quay/{nr}/level/ Path:nr!=integer > 200 json {nr!: integer, zone!: string}"##,
            r##"ANY /quay/{nr}/own/ Path:nr!=integer > 200 json {nr!: integer, zone!: integer}"##,
            r##"DELETE /moved/ > 301"##,
            r##"DELETE /moving/ > 302"##,
            r##"DELETE /set/ > 204"##,
            r##"GET /mine/ > 200 json {mine!: [integer]} login"##,
            r##"GET /moved/ > 301"##,
            r##"GET /moving/ > 302"##,
            r##"GET /some/ > 404 json {lost!: boolean}"##,
            r##"PATCH /moved/ > 301"##,
            r##"PATCH /moving/ > 302"##,
            r##"PATCH /some/ > 200 json {patched!: boolean}"##,
            r##"POST /cut/ > 204"##,
            r##"POST /moved/ > 301"##,
            r##"POST /moving/ > 302"##,
            r##"PUT /moved/ > 301"##,
            r##"PUT /moving/ > 302"##,
            r##"PUT /set/ > 204"##,
        ]
    );
}

#[test]
fn django_forms() {
    let found = read(&[
        ("port/settings.py", SETTINGS),
        (
            "port/urls.py",
            r##"
from django.urls import path
from . import views
urlpatterns = [
    path("berth/", views.berth),
    path("find/", views.find),
    path("ask/", views.Ask.as_view()),
    path("boats/new/", views.NewBoat.as_view()),
    path("boats/<int:pk>/edit/", views.EditBoat.as_view()),
    path("boats/<int:pk>/gone/", views.GoneBoat.as_view()),
]
"##,
        ),
        (
            "port/models.py",
            r##"
from django.db import models

class Boat(models.Model):
    name = models.CharField(max_length=30)
    sails = models.IntegerField(default=2)
    built = models.DateField(null=True, blank=True)
"##,
        ),
        (
            "port/forms.py",
            r##"
from django import forms
from .models import Boat

class Base(forms.Form):
    who = forms.CharField()
    when = forms.DateField()

class Berth(Base):
    when = None
    metres = forms.DecimalField(max_digits=5, decimal_places=2)
    kind = forms.ChoiceField(choices=[("s", "Sail"), ("m", "Motor")])
    plan = forms.FileField(required=False)
    boat = forms.ModelChoiceField(queryset=Boat.objects.all())
    agree = forms.BooleanField()

class Find(forms.Form):
    q = forms.CharField(required=False)
    page = forms.IntegerField()

class BoatForm(forms.ModelForm):
    code = forms.RegexField(regex="^[A-Z]+$")

    class Meta:
        model = Boat
        fields = ["name", "built"]
"##,
        ),
        (
            "port/views.py",
            r##"
from django.http import JsonResponse
from django.shortcuts import redirect
from django.views.decorators.http import require_GET, require_POST
from django.views.generic import CreateView, DeleteView, FormView, UpdateView
from .forms import Berth, BoatForm, Find
from .models import Boat

@require_POST
def berth(request):
    form = Berth(request.POST, request.FILES)
    if not form.is_valid():
        return JsonResponse(form.errors, status=422)
    return JsonResponse({"who": form.cleaned_data["who"], "agree": form.cleaned_data["agree"]}, status=201)

@require_GET
def find(request):
    form = Find(request.GET or None)
    if form.is_valid():
        return JsonResponse({"page": form.cleaned_data["page"]})
    return JsonResponse({}, status=400)

class Ask(FormView):
    form_class = Find
    template_name = "ask.html"
    success_url = "/"

class NewBoat(CreateView):
    model = Boat
    fields = ["name", "sails"]
    success_url = "/"

class EditBoat(UpdateView):
    model = Boat
    form_class = BoatForm
    success_url = "/"

    def form_valid(self, form):
        boat = form.save()
        return JsonResponse({"id": boat.pk, "name": boat.name})

class GoneBoat(DeleteView):
    model = Boat
    success_url = "/"
"##,
        ),
    ]);
    assert_eq!(
        all(&found),
        [
            r##"DELETE /boats/{pk}/gone/ Path:pk!=integer > 302 > 404 text/html string"##,
            r##"GET /ask/ > 200 text/html string"##,
            r##"GET /boats/new/ > 200 text/html string"##,
            r##"GET /boats/{pk}/edit/ Path:pk!=integer > 200 text/html string > 404 text/html string"##,
            r##"GET /boats/{pk}/gone/ Path:pk!=integer > 200 text/html string > 404 text/html string"##,
            r##"GET /find/ Query:q=string Query:page!=integer > 200 json {page!: integer} > 400 json {}"##,
            r##"POST /ask/ < urlencoded {q: string, page!: integer} > 200 text/html string > 302"##,
            r##"POST /berth/ < multipart/form-data {who!: string, metres!: string(decimal), kind!: s/m, plan: string(binary), boat!: integer, agree!: boolean} > 201 json {who!: string, agree!: boolean} > 422 json {*: [string]}"##,
            r##"POST /boats/new/ < urlencoded {name!: string, sails!: integer} > 200 text/html string > 302"##,
            r##"POST /boats/{pk}/edit/ Path:pk!=integer < urlencoded {name!: string, built: string(date)|null, code!: string(^[A-Z]+$)} > 200 json {id!: integer, name!: string} > 200 text/html string > 404 text/html string"##,
            r##"POST /boats/{pk}/gone/ Path:pk!=integer > 302 > 404 text/html string"##,
            r##"PUT /ask/ < urlencoded {q: string, page!: integer} > 200 text/html string > 302"##,
            r##"PUT /boats/new/ < urlencoded {name!: string, sails!: integer} > 200 text/html string > 302"##,
            r##"PUT /boats/{pk}/edit/ Path:pk!=integer < urlencoded {name!: string, built: string(date)|null, code!: string(^[A-Z]+$)} > 200 json {id!: integer, name!: string} > 200 text/html string > 404 text/html string"##,
        ]
    );
}

#[test]
fn ninja_pages_streams_and_model_schemas() {
    let found = read(&[
        ("port/settings.py", SETTINGS),
        (
            "port/urls.py",
            r##"
from django.urls import path
from .api import api
urlpatterns = [path("n/", api.urls)]
"##,
        ),
        (
            "port/models.py",
            r##"
from django.db import models

class Line(models.Model):
    title = models.CharField(max_length=30, choices=[("a", "A")])
    mail = models.EmailField(blank=True)
    toll = models.DecimalField(max_digits=6, decimal_places=2)
    data = models.JSONField(default=dict)

class Ferry(models.Model):
    line = models.ForeignKey(Line, on_delete=models.CASCADE)
    ports = models.ManyToManyField("Harbour")
    seats = models.IntegerField(default=20)

class Harbour(models.Model):
    code = models.CharField(max_length=5, primary_key=True)
"##,
        ),
        (
            "port/api.py",
            r##"
from typing import Any
from ninja import Cookie, Field, File, Header, ModelSchema, NinjaAPI, P, Schema, UploadedFile
from ninja.orm import create_schema
from ninja.pagination import CursorPagination, PaginationBase, RouterPaginated, paginate
from ninja.responses import codes_5xx
from ninja.security import HttpBearer
from ninja.streaming import JSONL, SSE, StreamFormat
from .models import Ferry, Line

class Token(HttpBearer):
    def authenticate(self, request, token):
        if token == "x":
            return {"name": "Jo", "level": 3}
        return None

api = NinjaAPI(auth=Token())
lines = RouterPaginated(auth=None)

class LineOut(ModelSchema):
    class Meta:
        model = Line
        fields = "__all__"

class FerryOut(ModelSchema):
    extra: bool = False

    class Meta:
        model = Ferry
        exclude = ["seats"]

LineIn = create_schema(Line, name="LineIn", exclude=["id"], optional_fields=["toll"], custom_fields=[("note", str, None), ("rows", int, ...)])
Deep = create_schema(Ferry, name="Deep", depth=1, fields=["id", "line"])

class Problem(Schema):
    why: str

class Csv(StreamFormat):
    media_type = "text/csv"

class Pages(PaginationBase):
    class Input(Schema):
        skip: int = 0

    class Output(Schema):
        rows: list[Any]
        more: bool

    items_attribute = "rows"

@lines.get("/", response=list[LineOut])
def list_lines(request):
    return Line.objects.all()

@lines.post("/", response={201: LineOut, codes_5xx: Problem, frozenset({409, 422}): Problem})
def add_line(request, payload: LineIn):
    return 201, payload

@lines.get("/one", response=LineOut)
def one_line(request):
    return Line.objects.first()

@api.get("/ferries", response=list[FerryOut])
@paginate(Pages)
def ferries(request):
    return Ferry.objects.all()

@api.get("/newest", response=list[int])
@paginate(CursorPagination)
def newest(request):
    return []

@api.get("/deep", response=Deep)
def deep(request):
    return Ferry.objects.first()

@api.get("/log", response=JSONL[Problem])
def log(request):
    yield {"why": "fog"}

@api.get("/live", response=SSE[Problem])
def live(request):
    yield {"why": "fog"}

@api.get("/sheet", response=Csv[Problem])
def sheet(request):
    yield {"why": "fog"}

@api.get("/me/{uuid:ferry}/{int:deck}")
def me(request, ferry: str, deck, trace_id: Header[str], key: Header[int, P(alias="X_Key", ge=1)], theme: Cookie[str] = "dark"):
    return {"me": request.auth, "ferry": ferry}

@api.post("/photo")
def photo(request, one: File[UploadedFile], many: File[list[UploadedFile]]):
    return {"name": one.name, "size": one.size, "names": [m.name for m in many]}

api.add_router("/lines", lines)
"##,
        ),
    ]);
    assert_eq!(
        all(&found),
        [
            r##"GET /n/deep > 200 json {id: integer|null, line!: {id: integer|null, title!: string, mail: string|null, toll!: string, data: object}} login"##,
            r##"GET /n/ferries Query:skip=integer > 200 json {rows!: [{id: integer|null, line_id!: integer, ports!: [string], extra: boolean}], more!: boolean} login"##,
            r##"GET /n/lines/ Query:limit=integer Query:offset=integer > 200 json {items!: [{id: integer|null, title!: string, mail: string|null, toll!: string, data: object}], count!: integer}"##,
            r##"GET /n/lines/one > 200 json {id: integer|null, title!: string, mail: string|null, toll!: string, data: object}"##,
            r##"GET /n/live > 200 text/event-stream {data: {why!: string}} login"##,
            r##"GET /n/log > 200 jsonl {why!: string} login"##,
            r##"GET /n/me/{ferry}/{deck} Path:ferry!=string Path:deck!=integer Header:trace-id!=string Header:X_Key!=integer Cookie:theme=string > 200 json {me!: {name!: string, level!: integer}, ferry!: string} login"##,
            r##"GET /n/newest Query:page_size=integer Query:cursor=string > 200 json {results!: [integer], previous!: string|null, next!: string|null} login"##,
            r##"GET /n/sheet > 200 text/csv {why!: string} login"##,
            r##"POST /n/lines/ < json {title!: string, mail: string|null, toll: number or string|null, data: object, note: string, rows!: integer} > 201 json {id: integer|null, title!: string, mail: string|null, toll!: string, data: object} > 409 json {why!: string} > 422 json {why!: string} > 500 json {why!: string} > 501 json {why!: string} > 502 json {why!: string} > 503 json {why!: string} > 504 json {why!: string}"##,
            r##"POST /n/photo < multipart/form-data {one!: string(binary), many!: [string(binary)]} > 200 json {name!: string, size!: integer, names!: [string]} login"##,
        ]
    );
}

#[test]
fn pyramid_configuration() {
    let found = read(&[
        (
            "quay/__init__.py",
            r##"
import os
from pyramid.config import Configurator

def main(settings):
    config = Configurator(settings=settings)
    config.add_directive("add_page", "quay.words.add_page")
    config.add_page("plan", "/plan/{day}")
    config.include(api, route_prefix="api")
    config.add_static_view("pictures", "quay:pictures")
    config.add_route("out", os.environ["OUT_PATH"])
    config.add_route("left", "/left")
    config.add_route("list", "/list")
    config.add_route("tail", "/tail/{first:\\d+}/*more")
    config.add_route("print", "/print")
    config.scan("quay.views")
    return config.make_wsgi_app()

def api(config):
    config.add_route("root", "", inherit_slash=True)
    config.add_route("slash", "")
"##,
        ),
        (
            "quay/words.py",
            r##"
from pyramid.response import Response

def add_page(config, name, pattern, **more):
    config.add_route(name, pattern)
    config.add_view(show, route_name=name, renderer="json", request_method="GET", **more)

def show(request):
    return dict(request.matchdict)
"##,
        ),
        (
            "quay/views.py",
            r##"
from pyramid.httpexceptions import HTTPFound, HTTPNotFound, HTTPNoContent, HTTPForbidden
from pyramid.view import view_config, notfound_view_config, forbidden_view_config

@view_config(route_name="root", renderer="json", request_method="GET")
@view_config(route_name="slash", renderer="json", request_method="GET")
@view_config(route_name="out", renderer="json", request_method="GET")
def root(request):
    if request.params.get("bad"):
        raise HTTPNotFound()
    return {"cells": [0] * request.registry.width}

@view_config(route_name="left", request_method="GET")
def left(request):
    if request.cookies.get("stay"):
        raise HTTPForbidden()
    raise HTTPFound("/list")

@view_config(route_name="list", request_method="POST", renderer="json")
def add(request):
    return {"added": request.json_body["name"].strip()}

@view_config(route_name="list", request_method="POST", request_param="word=yes", renderer="json")
def add_word(request):
    return {"word": True, "by": request.headers["X-By"]}

@view_config(route_name="tail", request_method="GET", renderer="json")
def tail(request):
    first, more = request.matchdict["first"], request.matchdict["more"]
    return {"first": first, "more": more, "count": len(more), "next": int(first) + 1}

@view_config(route_name="print", request_method="POST", renderer="json")
def printed(request):
    sheet = request.POST["sheet"]
    return {"file": sheet.filename, "copies": int(request.POST["copies"])}

@notfound_view_config(append_slash=True, renderer="json")
def lost(request):
    request.response.status = 404
    return {"lost": request.path}

@forbidden_view_config(renderer="json")
def closed(exc, request):
    request.response.status = 403
    return {"closed": True}
"##,
        ),
    ]);
    assert_eq!(
        all(&found),
        [
            r##"GET /api Query:bad=string > 200 json {cells!: [integer]} > 404 json {lost!: string}"##,
            r##"GET /api/ Query:bad=string > 200 json {cells!: [integer]} > 404 json {lost!: string}"##,
            r##"GET /left Cookie:stay=string > 302 text/plain string > 403 json {closed!: boolean}"##,
            r##"GET /pictures/{path} Path:path!=string > 200 octet-stream string(binary) > 307 text/plain string"##,
            r##"GET /plan/{day} Path:day!=string > 200 json {day!: string}"##,
            r##"GET /tail/{first}/{more} Path:first!=integer Path:more!=string > 200 json {first!: string, more!: [string], count!: integer, next!: integer}"##,
            r##"POST /list Query:word=string Header:X-By=string <? json {name!: string} > 200 json {added!: string} or {word!: boolean, by!: string}"##,
            r##"POST /print < multipart/form-data {sheet!: string(binary), copies!: integer} > 200 json {file!: string, copies!: integer}"##,
            r##"look quay/__init__.py:11 GET OUT_PATH"##,
        ]
    );
}

#[test]
fn pyramid_trees_of_resources() {
    let found = read(&[
        (
            "quay/__init__.py",
            r##"
from pyramid.config import Configurator
from .tree import root_of, Yard

def main(settings):
    config = Configurator(root_factory=root_of)
    config.add_route("yard", "/yards/{yard}*traverse", factory=Yard)
    config.add_route("short", "/s/{who}", traverse="/people/{who}")
    config.scan("quay.views")
    return config.make_wsgi_app()
"##,
        ),
        (
            "quay/tree.py",
            r##"
from pyramid.authorization import Allow, Deny, Everyone, Authenticated
from zope.interface import implementer, Interface

class IPaper(Interface):
    pass

class Resource(dict):
    def __init__(self, name, parent):
        self.__name__ = name
        self.__parent__ = parent

    def add(self, name, child):
        self[name] = child
        return child

class Root(Resource):
    __acl__ = [(Allow, Everyone, "look"), (Allow, Authenticated, "edit")]

class People:
    def __init__(self, name, parent):
        self.__name__ = name
        self.__parent__ = parent

    def __getitem__(self, key):
        match key:
            case "me":
                return Me(self)
            case _:
                return Person(key, self)

class Me:
    def __init__(self, parent):
        self.__parent__ = parent

class Person:
    def __init__(self, key, parent):
        self.key = key
        self.__parent__ = parent

    def __getitem__(self, name):
        parts = {"papers": Papers, "keys": Keys}
        if name not in parts:
            raise KeyError(name)
        return parts[name](self)

class Keys:
    def __init__(self, parent):
        self.__parent__ = parent

@implementer(IPaper)
class Papers:
    def __init__(self, parent):
        self.__parent__ = parent

    def __getitem__(self, key):
        paper = open_store().get(key)
        if paper is None:
            raise KeyError(key)
        return paper

class Folder:
    def __init__(self, name, parent):
        self.name = name

    def __getitem__(self, name):
        return Folder(name, self)

class SpecialFolder(Folder):
    pass

class Yard:
    def __init__(self, request):
        self.yard = request.matchdict["yard"]

    def __getitem__(self, name):
        if name in ("cranes", "carts"):
            return Machines(name)
        raise KeyError(name)

class Machines:
    def __init__(self, kind):
        self.kind = kind

def root_of(request):
    root = Root("", None)
    root.add("people", People("people", root))
    root.add("folders", SpecialFolder("folders", root))
    return root
"##,
        ),
        (
            "quay/views.py",
            r##"
from pyramid.view import view_config, view_defaults
from .tree import Root, People, Person, Me, Papers, IPaper, Folder, SpecialFolder, Yard, Machines, Keys

@view_config(renderer="json", context=Root, request_method="GET", permission="look")
def front(request):
    return {"front": True}

@view_config(renderer="json", context=Person, request_method="GET", permission="look")
def person(context, request):
    return {"key": context.key}

@view_config(renderer="json", context=Person, name="rename", request_method="POST", permission="edit")
def rename(context, request):
    return {"name": request.json_body["name"], "was": context.key}

@view_config(renderer="json", context=Me, request_method="GET")
def me(context, request):
    return {"me": True}

@view_config(renderer="json", context=People, name="me", request_method="GET")
def hidden(context, request):
    return {"never": True}

@view_config(renderer="json", context=IPaper, request_method="GET")
def papers(context, request):
    return []

@view_config(renderer="json", context=Folder, request_method="GET")
def folder(context, request):
    return {"folder": context.name}

@view_config(renderer="json", context=SpecialFolder, request_method="GET")
def special(context, request):
    return {"special": 1}

@view_config(renderer="json", context=int, request_method="GET")
def number(context, request):
    return 1

@view_config(renderer="json", name="ping", context=Keys)
def ping(request):
    return "pong"

@view_config(renderer="json", route_name="yard", context=Yard, request_method="GET")
def yard(context, request):
    return {"yard": context.yard}

@view_config(renderer="json", route_name="yard", context=Machines, name="count", request_method="GET")
def count(context, request):
    return {"kind": context.kind, "count": 3}

@view_config(renderer="json", route_name="short", request_method="GET")
def short(context, request):
    return {"key": context.key, "nr": int(request.matchdict["who"])}
"##,
        ),
    ]);
    assert_eq!(
        all(&found),
        [
            r##"ANY /people/{key}/keys/ping Path:key!=string > 200 json string"##,
            r##"GET / > 200 json {front!: boolean}"##,
            r##"GET /folders > 200 json {special!: integer}"##,
            r##"GET /folders/{name} Path:name!=string > 200 json {folder!: string}"##,
            r##"GET /folders/{name}/{name2} Path:name!=string Path:name2!=string > 200 json {folder!: string}"##,
            r##"GET /people/me > 200 json {me!: boolean}"##,
            r##"GET /people/{key} Path:key!=string > 200 json {key!: string}"##,
            r##"GET /people/{key}/papers Path:key!=string > 200 json [?]"##,
            r##"GET /s/{who} Path:who!=integer > 200 json {key!: string, nr!: integer}"##,
            r##"GET /yards/{yard} Path:yard!=string > 200 json {yard!: string}"##,
            r##"GET /yards/{yard}/carts/count Path:yard!=string > 200 json {kind!: string, count!: integer}"##,
            r##"GET /yards/{yard}/cranes/count Path:yard!=string > 200 json {kind!: string, count!: integer}"##,
            r##"POST /people/{key}/rename Path:key!=string < json {name!: ?} > 200 json {name!: ?, was!: string} login"##,
            r##"look quay/tree.py:56 /people/{key}/papers/..."##,
            r##"look quay/tree.py:66 /folders/{name}/{name2}/..."##,
            r##"look quay/views.py:37 view"##,
        ]
    );
}
