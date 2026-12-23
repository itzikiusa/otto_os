//! Small programs with invented routes, one per framework.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde_json::json;

use super::read_sources;
use crate::langs::script::Sources;
use crate::langs::Found;
use crate::model::{Auth, Op, Place, Request, Scheme};

fn read(files: &[(&str, &str)]) -> Found {
    let texts: BTreeMap<String, String> = files
        .iter()
        .map(|(rel, text)| ((*rel).to_owned(), (*text).to_owned()))
        .collect();
    let paths: BTreeSet<String> = texts.keys().cloned().collect();
    let found = read_sources(
        Sources {
            texts: texts.clone(),
            paths,
        },
        Arc::new(AtomicBool::new(false)),
    );
    // The second look must not see anything the reader has no word about.
    for (rel, text) in &texts {
        for seen in super::lines::extract_routes(text, rel) {
            let known = found
                .ops
                .iter()
                .any(|o| o.file == *rel && o.line == seen.line)
                || found
                    .needs_look
                    .iter()
                    .any(|n| n.file == *rel && n.line == seen.line);
            assert!(
                known,
                "{rel}:{} {} {} is not explained",
                seen.line, seen.method, seen.path
            );
        }
    }
    found
}

fn routes(found: &Found) -> Vec<String> {
    let mut out: Vec<String> = found
        .ops
        .iter()
        .map(|o| format!("{} {}", o.method, o.path))
        .collect();
    out.sort();
    out
}

fn op<'a>(found: &'a Found, method: &str, path: &str) -> &'a Op {
    found
        .ops
        .iter()
        .find(|o| o.method == method && o.path == path)
        .unwrap_or_else(|| panic!("{method} {path} is not in {:?}", routes(found)))
}

fn names(op: &Op, place: Place) -> Vec<&str> {
    op.params
        .iter()
        .filter(|p| p.place == place)
        .map(|p| p.name.as_str())
        .collect()
}

fn statuses(op: &Op) -> Vec<Option<i64>> {
    let mut out: Vec<Option<i64>> = op.replies.iter().map(|r| r.status).collect();
    out.sort();
    out
}

fn schemes(op: &Op) -> Vec<Vec<Scheme>> {
    match &op.auth {
        Auth::Schemes { any_of, .. } => any_of.clone(),
        other => panic!("{other:?}"),
    }
}

fn reasons(found: &Found) -> Vec<&str> {
    found.needs_look.iter().map(|n| n.reason.as_str()).collect()
}

/// The schema of a component, by its name.
fn component<'a>(found: &'a Found, name: &str) -> &'a serde_json::Value {
    found
        .components
        .schemas
        .get(name)
        .unwrap_or_else(|| panic!("no component {name}"))
}

#[test]
fn fastapi_routers_models_and_dependencies() {
    let found = read(&[
        (
            "garden/main.py",
            r#"
from fastapi import FastAPI, Depends
from garden.beds import router as beds
from garden.guard import need_key

app = FastAPI()
app.include_router(beds, prefix="/api", dependencies=[Depends(need_key)])


@app.get("/health")
async def health() -> dict[str, bool]:
    return {"ok": True}
"#,
        ),
        (
            "garden/guard.py",
            r#"
from fastapi import HTTPException, Security
from fastapi.security import APIKeyHeader

key = APIKeyHeader(name="X-Garden-Key")


def need_key(value: str = Security(key)):
    if value != "sesame":
        raise HTTPException(status_code=403, detail="wrong key")
"#,
        ),
        (
            "garden/beds.py",
            r#"
from typing import Annotated, Optional
from fastapi import APIRouter, HTTPException, Query
from pydantic import BaseModel, Field

router = APIRouter(prefix="/beds", tags=["beds"])


class Bed(BaseModel):
    name: str = Field(min_length=2)
    width: int = 3
    note: Optional[str] = None


@router.get("/{bed_id}", response_model=Bed)
def one_bed(bed_id: int, season: Annotated[str | None, Query(max_length=9)] = None):
    """Show one bed."""
    if bed_id == 0:
        raise HTTPException(404, "no such bed")
    return Bed(name="north")


@router.post("", status_code=201)
def add_bed(bed: Bed) -> Bed:
    return bed
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        ["GET /api/beds/{bed_id}", "GET /health", "POST /api/beds"]
    );
    let get = op(&found, "GET", "/api/beds/{bed_id}");
    assert_eq!(names(get, Place::Path), ["bed_id"]);
    assert_eq!(get.params[0].schema["type"], "integer");
    assert_eq!(names(get, Place::Query), ["season"]);
    assert_eq!(get.tags, ["beds"]);
    assert_eq!(get.summary.as_deref(), Some("Show one bed."));
    assert_eq!(schemes(get), [[Scheme::Header("X-Garden-Key".to_owned())]]);
    for status in [200, 404, 422] {
        assert!(
            statuses(get).contains(&Some(status)),
            "{status}: {:?}",
            get.replies
        );
    }
    let post = op(&found, "POST", "/api/beds");
    assert!(statuses(post).contains(&Some(201)));
    let Request::Bodies { bodies, required } = &post.request else {
        panic!("{:?}", post.request);
    };
    assert!(*required);
    assert_eq!(bodies[0].mime, "application/json");
    let bed = component(&found, "Bed");
    assert_eq!(bed["required"], json!(["name"]));
    assert_eq!(bed["properties"]["width"]["default"], 3);
    assert!(matches!(op(&found, "GET", "/health").auth, Auth::None));
}

#[test]
fn flask_blueprints_and_a_factory() {
    let found = read(&[
        (
            "shop/__init__.py",
            r#"
from flask import Flask


def create_app():
    app = Flask(__name__)
    from .orders import orders
    app.register_blueprint(orders, url_prefix="/orders")
    return app
"#,
        ),
        (
            "shop/orders.py",
            r#"
from functools import wraps
from flask import Blueprint, abort, jsonify, request

orders = Blueprint("orders", __name__)


def token_required(view):
    @wraps(view)
    def inner(*args, **kwargs):
        header = request.headers.get("Authorization", "")
        if not header.startswith("Bearer "):
            abort(401)
        return view(*args, **kwargs)
    return inner


@orders.route("/<int:order_id>", methods=["GET"])
def show(order_id):
    verbose = request.args.get("verbose", type=bool)
    return jsonify(id=order_id, verbose=verbose)


@orders.post("/")
@token_required
def create():
    data = request.get_json()
    return {"item": data["item"], "count": 2}, 201
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "GET /orders/{order_id}",
            "GET /static/{path}",
            "POST /orders/"
        ]
    );
    let get = op(&found, "GET", "/orders/{order_id}");
    assert_eq!(get.params[0].schema["type"], "integer");
    assert_eq!(names(get, Place::Query), ["verbose"]);
    assert!(matches!(get.auth, Auth::None));
    let post = op(&found, "POST", "/orders/");
    assert_eq!(schemes(post), [[Scheme::Bearer]]);
    assert!(statuses(post).contains(&Some(201)));
    assert!(statuses(post).contains(&Some(401)));
    let Request::Bodies { bodies, .. } = &post.request else {
        panic!("{:?}", post.request);
    };
    assert!(bodies[0].schema["properties"].get("item").is_some());
}

#[test]
fn flask_restful_and_smorest() {
    let found = read(&[
        (
            "rest.py",
            r#"
from flask import Flask
from flask_restful import Api, Resource, reqparse

app = Flask(__name__)
api = Api(app, prefix="/v1")
parser = reqparse.RequestParser()
parser.add_argument("limit", type=int, location="args", required=True)


class Lamp(Resource):
    def get(self, lamp_id):
        args = parser.parse_args()
        return {"id": lamp_id, "limit": args["limit"]}

    def delete(self, lamp_id):
        return "", 204


api.add_resource(Lamp, "/lamps/<lamp_id>")
"#,
        ),
        (
            "smore.py",
            r#"
import marshmallow as ma
from flask import Flask
from flask.views import MethodView
from flask_smorest import Api, Blueprint

app = Flask(__name__)
api = Api(app)
blp = Blueprint("kites", "kites", url_prefix="/kites")


class KiteSchema(ma.Schema):
    id = ma.fields.Int(dump_only=True)
    colour = ma.fields.String(required=True)


@blp.route("/")
class Kites(MethodView):
    @blp.arguments(KiteSchema)
    @blp.response(201, KiteSchema)
    def post(self, data):
        return data


api.register_blueprint(blp)
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /v1/lamps/{lamp_id}",
            "GET /static/{path}",
            "GET /static/{path}",
            "GET /v1/lamps/{lamp_id}",
            "POST /kites/"
        ]
    );
    let get = op(&found, "GET", "/v1/lamps/{lamp_id}");
    let limit = get
        .params
        .iter()
        .find(|p| p.name == "limit")
        .expect("limit");
    assert!(limit.required && limit.place == Place::Query);
    assert_eq!(limit.schema["type"], "integer");
    assert_eq!(
        statuses(op(&found, "DELETE", "/v1/lamps/{lamp_id}")),
        [Some(204)]
    );
    let post = op(&found, "POST", "/kites/");
    assert!(statuses(post).contains(&Some(201)));
    assert!(matches!(post.request, Request::Bodies { .. }));
}

#[test]
fn django_urls_and_rest_framework() {
    let found = read(&[
        (
            "site/settings.py",
            r#"
ROOT_URLCONF = "site.urls"
REST_FRAMEWORK = {
    "DEFAULT_AUTHENTICATION_CLASSES": ["rest_framework.authentication.TokenAuthentication"],
    "DEFAULT_PERMISSION_CLASSES": ["rest_framework.permissions.IsAuthenticated"],
}
"#,
        ),
        (
            "site/urls.py",
            r#"
from django.urls import include, path

urlpatterns = [
    path("library/", include("books.urls")),
]
"#,
        ),
        (
            "books/urls.py",
            r#"
from django.urls import include, path
from rest_framework.routers import DefaultRouter
from . import views

router = DefaultRouter()
router.register("books", views.BookViewSet)

urlpatterns = [
    path("ping/<int:times>/", views.ping),
    path("", include(router.urls)),
]
"#,
        ),
        (
            "books/models.py",
            r#"
from django.db import models


class Book(models.Model):
    title = models.CharField(max_length=80)
    pages = models.IntegerField(null=True)
"#,
        ),
        (
            "books/views.py",
            r#"
from django.http import JsonResponse
from rest_framework import serializers, viewsets
from rest_framework.decorators import action
from rest_framework.response import Response
from .models import Book


def ping(request, times):
    return JsonResponse({"times": times, "loud": request.GET.get("loud")})


class BookSerializer(serializers.ModelSerializer):
    class Meta:
        model = Book
        fields = ["id", "title", "pages"]


class BookViewSet(viewsets.ModelViewSet):
    queryset = Book.objects.all()
    serializer_class = BookSerializer

    @action(detail=True, methods=["post"])
    def lend(self, request, pk=None):
        return Response({"lent": True})
"#,
        ),
    ]);
    let all = routes(&found);
    for route in [
        "ANY /library/ping/{times}/",
        "GET /library/books/",
        "POST /library/books/",
        "GET /library/books/{id}/",
        "PUT /library/books/{id}/",
        "PATCH /library/books/{id}/",
        "DELETE /library/books/{id}/",
        "POST /library/books/{id}/lend/",
    ] {
        // The name of the last part depends on the lookup field.
        let plain = route.replace("{id}", "{pk}");
        assert!(
            all.iter().any(|r| r == route || *r == plain),
            "{route} is not in {all:?}"
        );
    }
    let ping = op(&found, "ANY", "/library/ping/{times}/");
    assert_eq!(names(ping, Place::Query), ["loud"]);
    let create = op(&found, "POST", "/library/books/");
    assert!(statuses(create).contains(&Some(201)));
    assert!(matches!(create.request, Request::Bodies { .. }));
    assert_eq!(schemes(create).len(), 1);
}

#[test]
fn django_ninja_api() {
    let found = read(&[
        ("conf/settings.py", "ROOT_URLCONF = 'conf.urls'\n"),
        (
            "conf/urls.py",
            r#"
from django.urls import path
from ninja import NinjaAPI, Router, Schema
from ninja.security import HttpBearer


class Token(HttpBearer):
    def authenticate(self, request, token):
        return token


class Boat(Schema):
    name: str
    length: float = 1.5


api = NinjaAPI()
boats = Router()


@boats.get("/{boat_id}", response={200: Boat, 404: None})
def boat(request, boat_id: int, deep: bool = False):
    return 200, Boat(name="a")


@boats.post("/", response={201: Boat}, auth=None)
def build(request, boat: Boat):
    return 201, boat


api.add_router("/boats", boats, auth=Token())
urlpatterns = [path("api/", api.urls)]
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        ["GET /api/boats/{boat_id}", "POST /api/boats/"]
    );
    let get = op(&found, "GET", "/api/boats/{boat_id}");
    assert_eq!(
        get.params
            .iter()
            .find(|p| p.place == Place::Path)
            .expect("path")
            .schema["type"],
        "integer"
    );
    assert_eq!(names(get, Place::Query), ["deep"]);
    assert_eq!(schemes(get), [[Scheme::Bearer]]);
    assert_eq!(statuses(get), [Some(200), Some(404)]);
    let post = op(&found, "POST", "/api/boats/");
    assert!(matches!(post.auth, Auth::None));
    assert!(matches!(post.request, Request::Bodies { .. }));
}

#[test]
fn starlette_and_aiohttp() {
    let found = read(&[
        (
            "stars.py",
            r#"
from starlette.applications import Starlette
from starlette.responses import JSONResponse, PlainTextResponse
from starlette.routing import Mount, Route


async def star(request):
    size = request.query_params.get("size")
    return JSONResponse({"name": request.path_params["name"], "size": size})


async def light(request):
    await request.json()
    return PlainTextResponse("on", status_code=202)


app = Starlette(routes=[
    Mount("/sky", routes=[
        Route("/stars/{name}", star),
        Route("/light", light, methods=["POST"]),
    ]),
])
"#,
        ),
        (
            "loop.py",
            r#"
from aiohttp import web

routes = web.RouteTableDef()


@routes.get("/trains/{number:\\d+}")
async def train(request):
    return web.json_response({"number": request.match_info["number"]})


async def stop(request):
    data = await request.json()
    if "at" not in data:
        raise web.HTTPBadRequest()
    return web.Response(text="stopped")


def make():
    app = web.Application()
    app.add_routes(routes)
    app.router.add_post("/trains/stop", stop)
    return app
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "GET /sky/stars/{name}",
            "GET /trains/{number}",
            "POST /sky/light",
            "POST /trains/stop",
        ]
    );
    let star = op(&found, "GET", "/sky/stars/{name}");
    assert_eq!(names(star, Place::Query), ["size"]);
    assert_eq!(statuses(op(&found, "POST", "/sky/light")), [Some(202)]);
    let stop = op(&found, "POST", "/trains/stop");
    assert!(statuses(stop).contains(&Some(400)));
    assert!(statuses(stop).contains(&Some(200)));
}

#[test]
fn tornado_falcon_and_bottle() {
    let found = read(&[
        (
            "wind.py",
            r#"
import tornado.web


class Mill(tornado.web.RequestHandler):
    def get(self, mill_id):
        speed = self.get_query_argument("speed", None)
        self.write({"id": mill_id, "speed": speed})

    def post(self, mill_id):
        self.set_status(201)
        self.write({"id": mill_id})


def make_app():
    return tornado.web.Application([(r"/mills/([0-9]+)", Mill)])
"#,
        ),
        (
            "bird.py",
            r#"
import falcon


class Nest:
    def on_get(self, req, resp, nest_id):
        resp.media = {"id": nest_id, "eggs": req.get_param_as_int("eggs")}

    def on_delete(self, req, resp, nest_id):
        resp.status = falcon.HTTP_204


app = falcon.App()
app.add_route("/nests/{nest_id:int}", Nest())
"#,
        ),
        (
            "wine.py",
            r#"
from bottle import Bottle, request

cellar = Bottle()


@cellar.get("/bottles/<year:int>")
def bottles(year):
    return {"year": year, "red": request.query.red}


root = Bottle()
root.mount("/cellar", cellar)
"#,
        ),
    ]);
    let all = routes(&found);
    assert_eq!(all.len(), 5, "{all:?}");
    let mill = found
        .ops
        .iter()
        .find(|o| o.framework == "tornado" && o.method == "GET")
        .expect("mill");
    assert_eq!(names(mill, Place::Query), ["speed"]);
    assert_eq!(names(mill, Place::Path).len(), 1);
    let post = found
        .ops
        .iter()
        .find(|o| o.framework == "tornado" && o.method == "POST")
        .expect("post");
    assert_eq!(statuses(post), [Some(201)]);
    let nest = op(&found, "GET", "/nests/{nest_id}");
    assert_eq!(
        nest.params
            .iter()
            .find(|p| p.place == Place::Path)
            .expect("path")
            .schema["type"],
        "integer"
    );
    assert_eq!(names(nest, Place::Query), ["eggs"]);
    assert_eq!(
        statuses(op(&found, "DELETE", "/nests/{nest_id}")),
        [Some(204)]
    );
    let wine = op(&found, "GET", "/cellar/bottles/{year}");
    assert_eq!(names(wine, Place::Query), ["red"]);
}

#[test]
fn sanic_versions_and_groups() {
    let found = read(&[(
        "fast.py",
        r#"
from sanic import Blueprint, Sanic
from sanic.response import json

app = Sanic("fast")
shoes = Blueprint("shoes", url_prefix="/shoes", version=2)


@shoes.get("/<size:int>")
async def shoe(request, size):
    return json({"size": size, "side": request.args.get("side")})


app.blueprint(Blueprint.group(shoes, url_prefix="/shop"))
"#,
    )]);
    assert_eq!(routes(&found), ["GET /v2/shop/shoes/{size}"]);
    let get = op(&found, "GET", "/v2/shop/shoes/{size}");
    assert_eq!(names(get, Place::Query), ["side"]);
}

#[test]
fn litestar_controllers() {
    let found = read(&[(
        "lite.py",
        r#"
from dataclasses import dataclass
from litestar import Controller, Litestar, Router, delete, get, post
from litestar.di import Provide


@dataclass
class Tent:
    name: str
    beds: int = 2


async def paging(page: int = 1) -> int:
    return page


class Tents(Controller):
    path = "/tents"
    dependencies = {"paging": Provide(paging)}

    @get("/{tent_id:int}")
    async def one(self, tent_id: int, paging: int) -> Tent:
        return Tent(name="a")

    @post()
    async def add(self, data: Tent) -> Tent:
        return data

    @delete("/{tent_id:int}")
    async def drop(self, tent_id: int) -> None:
        return None


app = Litestar(route_handlers=[Router(path="/camp", route_handlers=[Tents])])
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /camp/tents/{tent_id}",
            "GET /camp/tents/{tent_id}",
            "POST /camp/tents",
        ]
    );
    let get = op(&found, "GET", "/camp/tents/{tent_id}");
    assert_eq!(names(get, Place::Query), ["page"]);
    assert_eq!(statuses(get), [Some(200), Some(400)]);
    assert!(statuses(op(&found, "POST", "/camp/tents")).contains(&Some(201)));
    assert!(statuses(op(&found, "DELETE", "/camp/tents/{tent_id}")).contains(&Some(204)));
}

#[test]
fn pyramid_routes_and_views() {
    let found = read(&[
        (
            "zoo/__init__.py",
            r#"
from pyramid.authentication import BasicAuthAuthenticationPolicy
from pyramid.config import Configurator


def check(name, password, request):
    return []


def main(global_config, **settings):
    with Configurator(settings=settings) as config:
        config.set_authentication_policy(BasicAuthAuthenticationPolicy(check))
        config.include(".routes", route_prefix="/zoo")
        config.scan()
    return config.make_wsgi_app()
"#,
        ),
        (
            "zoo/routes.py",
            r#"
def includeme(config):
    config.add_route("animal", "/animals/{name}")
    config.add_route("lost", "/lost")
"#,
        ),
        (
            "zoo/views.py",
            r#"
from pyramid.httpexceptions import HTTPNotFound
from pyramid.view import view_config, view_defaults


@view_defaults(route_name="animal", renderer="json")
class AnimalViews:
    def __init__(self, request):
        self.request = request

    @view_config(request_method="GET")
    def show(self):
        if self.request.params.get("wild"):
            raise HTTPNotFound()
        return {"name": self.request.matchdict["name"]}

    @view_config(request_method="PUT", permission="edit")
    def change(self):
        body = self.request.json_body
        return {"name": body["name"]}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        ["GET /zoo/animals/{name}", "PUT /zoo/animals/{name}"]
    );
    let get = op(&found, "GET", "/zoo/animals/{name}");
    assert_eq!(names(get, Place::Query), ["wild"]);
    assert_eq!(statuses(get), [Some(200), Some(404)]);
    assert!(matches!(get.auth, Auth::None));
    let put = op(&found, "PUT", "/zoo/animals/{name}");
    assert_eq!(schemes(put), [[Scheme::Basic]]);
    assert!(matches!(put.request, Request::Bodies { .. }));
    assert!(reasons(&found).contains(&"No view for this route was found."));
}

#[test]
fn unlisted_libraries_and_tables() {
    let found = read(&[
        (
            "robot.py",
            r#"
from robyn import Robyn

app = Robyn(__file__)


@app.get("/gears/:gear")
def gear(request):
    return "ok"
"#,
        ),
        (
            "table.py",
            r#"
from homemade import serve


def bolts(request):
    return "bolts"


ROUTES = [("GET", "/bolts", bolts)]
serve(ROUTES)  # .route(
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /bolts", "GET /gears/{gear}"]);
    assert!(found.ops.iter().all(|o| o.framework == "generic"));
}

#[test]
fn what_is_not_known_is_reported() {
    let found = read(&[(
        "late.py",
        r#"
import os
from fastapi import APIRouter, FastAPI

app = FastAPI()
loose = APIRouter()


@loose.get("/loose")
def alone():
    return {}


@app.get(os.environ["WHERE"])
def moving():
    return {}


@app.get(os.getenv("PLACE", "/here"))
def fixed():
    return {}
"#,
    )]);
    assert_eq!(routes(&found), ["GET /here"]);
    assert!(op(&found, "GET", "/here")
        .notes
        .iter()
        .any(|n| n.contains("PLACE")));
    let reasons = reasons(&found);
    assert!(
        reasons.contains(&"The path is only known at run time."),
        "{reasons:?}"
    );
    assert!(reasons
        .iter()
        .any(|r| r.starts_with("No application that uses this router")));
}

fn schema_of<'a>(op: &'a Op, name: &str) -> &'a serde_json::Value {
    let found = op.params.iter().find(|p| p.name == name);
    &found
        .unwrap_or_else(|| panic!("no parameter {name}"))
        .schema
}

#[test]
fn converters_made_for_flask() {
    let found = read(&[(
        "shop/app.py",
        r#"
import uuid
from flask import Flask, Blueprint
from werkzeug.routing import BaseConverter, IntegerConverter, PathConverter
from .elsewhere import LostConverter


class ColourConverter(BaseConverter):
    regex = "red|green|blue"


class PlateConverter(BaseConverter):
    regex = r"[A-Z]{2}-\d{4}"


class RowConverter(BaseConverter):
    regex = r"\d+"

    def to_python(self, value):
        return int(value)


class TokenConverter(BaseConverter):
    def to_python(self, value) -> uuid.UUID:
        return uuid.UUID(value)


class EvenConverter(IntegerConverter):
    pass


class RegexConverter(BaseConverter):
    def __init__(self, url_map, *items):
        super().__init__(url_map)
        self.regex = items[0]


bp = Blueprint("things", __name__, url_prefix="/things/<colour:shade>")


@bp.get("/<plate:plate>")
def by_plate(shade, plate):
    return {"plate": plate}


def create_app():
    app = Flask(__name__)
    app.url_map.converters["colour"] = ColourConverter
    app.url_map.converters["plate"] = PlateConverter
    app.url_map.converters["row"] = RowConverter
    app.url_map.converters.update(token=TokenConverter, even=EvenConverter)
    app.url_map.converters["regex"] = RegexConverter
    app.url_map.converters["lost"] = LostConverter

    @app.get("/rows/<row:row>/<token:token>/<even:even>")
    def rows(row, token, even):
        return "ok"

    @app.get("/codes/<regex('[a-z]{3}'):code>")
    def codes(code):
        return "ok"

    @app.get("/lost/<lost:where>/<nowhere:other>")
    def lost(where, other):
        return "ok"

    app.register_blueprint(bp)
    return app
"#,
    )]);
    let rows = op(&found, "GET", "/rows/{row}/{token}/{even}");
    assert_eq!(schema_of(rows, "row"), &json!({"type": "integer"}));
    assert_eq!(
        schema_of(rows, "token"),
        &json!({"type": "string", "format": "uuid"})
    );
    assert_eq!(schema_of(rows, "even"), &json!({"type": "integer"}));
    assert!(rows.notes.is_empty(), "{:?}", rows.notes);
    let plate = op(&found, "GET", "/things/{shade}/{plate}");
    assert_eq!(
        schema_of(plate, "shade"),
        &json!({"type": "string", "enum": ["red", "green", "blue"]})
    );
    assert_eq!(
        schema_of(plate, "plate"),
        &json!({"type": "string", "pattern": "^[A-Z]{2}-\\d{4}$"})
    );
    let code = op(&found, "GET", "/codes/{code}");
    assert_eq!(
        schema_of(code, "code"),
        &json!({"type": "string", "pattern": "^[a-z]{3}$"})
    );
    let lost = op(&found, "GET", "/lost/{where}/{other}");
    assert_eq!(schema_of(lost, "where"), &json!({"type": "string"}));
    assert_eq!(lost.notes.len(), 2, "{:?}", lost.notes);
}

#[test]
fn converters_made_for_other_frameworks() {
    let falcon = read(&[(
        "app.py",
        r#"
import falcon
from falcon.routing import BaseConverter


class BoxConverter(BaseConverter):
    def convert(self, value: str) -> int:
        return int(value, 36)


class Boxes:
    def on_get(self, req, resp, box, at):
        resp.media = {"box": box}


app = falcon.App()
app.router_options.converters["box"] = BoxConverter
app.add_route("/boxes/{box:box}/{at:dt('%Y')}", Boxes())
"#,
    )]);
    let box_op = op(&falcon, "GET", "/boxes/{box}/{at}");
    assert_eq!(schema_of(box_op, "box"), &json!({"type": "integer"}));
    assert_eq!(
        schema_of(box_op, "at"),
        &json!({"type": "string", "format": "date-time"})
    );

    let starlette = read(&[(
        "app.py",
        r#"
from datetime import datetime
from starlette.applications import Starlette
from starlette.convertors import Convertor, register_url_convertor
from starlette.responses import JSONResponse
from starlette.routing import Route


class DayConvertor(Convertor):
    regex = "[0-9]{4}-[0-9]{2}-[0-9]{2}"

    def convert(self, value: str) -> datetime:
        return datetime.strptime(value, "%Y-%m-%d")

    def to_string(self, value: datetime) -> str:
        return value.isoformat()


register_url_convertor("day", DayConvertor())


async def show(request):
    return JSONResponse({"day": str(request.path_params["day"])})


app = Starlette(routes=[Route("/days/{day:day}", show)])
"#,
    )]);
    let day = op(&starlette, "GET", "/days/{day}");
    assert_eq!(
        schema_of(day, "day"),
        &json!({"type": "string", "format": "date-time", "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$"})
    );

    let sanic = read(&[(
        "app.py",
        r#"
from ipaddress import ip_address
from sanic import Sanic, json

app = Sanic("nets")
app.router.register_pattern("ipv4", ip_address, r"^\d+\.\d+\.\d+\.\d+$")


@app.get("/hosts/<ip:ipv4>")
async def host(request, ip):
    return json({"ip": str(ip)})
"#,
    )]);
    assert_eq!(
        schema_of(op(&sanic, "GET", "/hosts/{ip}"), "ip"),
        &json!({"type": "string", "pattern": "^\\d+\\.\\d+\\.\\d+\\.\\d+$"})
    );

    let bottle = read(&[(
        "app.py",
        r#"
from bottle import Bottle

app = Bottle()


def list_filter(config):
    delimiter = config or ","
    regexp = r"\d+(,\d+)*"

    def to_python(match):
        return [int(x) for x in match.split(delimiter)]

    def to_url(numbers):
        return delimiter.join(map(str, numbers))

    return regexp, to_python, to_url


app.router.add_filter("list", list_filter)


@app.get("/sum/<numbers:list>")
def total(numbers):
    return {"sum": sum(numbers)}
"#,
    )]);
    assert_eq!(
        schema_of(op(&bottle, "GET", "/sum/{numbers}"), "numbers"),
        &json!({"type": "string", "pattern": "^\\d+(,\\d+)*$"})
    );
}

fn on_disk(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp folder");
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("folders");
        std::fs::write(path, text).expect("a file");
    }
    dir
}

#[test]
fn a_missed_route_next_to_a_known_one_is_listed() {
    let urls = "from django.urls import path\nfrom . import views\n\nurlpatterns = [\n    path(\"a/\", views.a),\n    path(\"b/\", views.b),\n]\n";
    let dir = on_disk(&[("zoo/urls.py", urls)]);
    let repo = crate::langs::RepoFiles::open(dir.path(), &crate::ReadControl::default());
    let known = Found {
        needs_look: vec![crate::NeedsLook {
            file: "zoo/urls.py".to_owned(),
            line: 5,
            text: "a/".to_owned(),
            reason: "known".to_owned(),
        }],
        ..Found::default()
    };
    let missed = crate::langs::missed_routes(&repo, &[known]);
    let lines: Vec<u32> = missed.iter().map(|n| n.line).collect();
    assert_eq!(lines, [6]);
}

#[test]
fn a_list_that_was_read_leaves_nothing_over() {
    let dir = on_disk(&[
        ("zoo/__init__.py", ""),
        ("zoo/settings.py", "ROOT_URLCONF = \"zoo.urls\"\n"),
        (
            "zoo/urls.py",
            "from django.urls import path\nfrom . import views\n\nurlpatterns = [\n    path(\"a/\", views.a),\n    path(\n        \"b/\",\n        views.b,\n    ),\n]\n",
        ),
        (
            "zoo/views.py",
            "from django.http import JsonResponse\n\ndef a(request):\n    return JsonResponse({})\n\ndef b(request):\n    return JsonResponse({})\n",
        ),
    ]);
    let repo = crate::langs::RepoFiles::open(dir.path(), &crate::ReadControl::default());
    let found = crate::langs::read_all(&repo);
    assert_eq!(found.iter().map(|f| f.ops.len()).sum::<usize>(), 2);
    assert!(found.iter().all(|f| f.needs_look.is_empty()));
}

fn body<'a>(op: &'a Op, mime: &str) -> &'a serde_json::Value {
    match &op.request {
        Request::Bodies { bodies, .. } => {
            let found = bodies.iter().find(|b| b.mime == mime);
            &found
                .unwrap_or_else(|| panic!("no {mime} in {bodies:?}"))
                .schema
        }
        other => panic!("{other:?}"),
    }
}

fn answer(op: &Op, status: i64) -> &serde_json::Value {
    let found = op.replies.iter().find(|r| r.status == Some(status));
    let schema = found.and_then(|r| r.schema.as_ref());
    schema.unwrap_or_else(|| panic!("no body for {status} in {:?}", op.replies))
}

#[test]
fn flask_restx_models_parsers_and_logins() {
    let found = read(&[(
        "app.py",
        r#"
from flask import Flask, Blueprint
from flask_restx import Api, Resource, Namespace, fields, reqparse, inputs, abort

authorizations = {"apikey": {"type": "apiKey", "in": "header", "name": "X-Key"}}
ns = Namespace("boats", description="Boats", path="/boats", authorizations=authorizations)

port = ns.model("Port", {"name": fields.String(required=True)})
boat = ns.model("Boat", {
    "id": fields.Integer(readonly=True, description="Number"),
    "name": fields.String(required=True, max_length=40),
    "kind": fields.String(enum=["sail", "motor"]),
    "port": fields.Nested(port),
    "crew": fields.List(fields.String),
})
big = ns.inherit("BigBoat", boat, {"decks": fields.Integer(min=1)})

parser = reqparse.RequestParser()
parser.add_argument("page", type=int, default=1, location="args", help="Page")
parser.add_argument("sort", choices=("name", "id"), location="args")
parser.add_argument("X-Trace", location="headers")
parser.add_argument("tag", type=str, action="append", location="args")

@ns.route("/", "/all")
class Boats(Resource):
    @ns.expect(parser)
    @ns.marshal_list_with(boat)
    def get(self):
        """List boats"""
        args = parser.parse_args()
        return []

    @ns.expect(boat, validate=True)
    @ns.marshal_with(boat, code=201)
    @ns.response(409, "Exists already")
    @ns.doc(security="apikey")
    def post(self):
        return ns.payload, 201

@ns.route("/<int:number>")
@ns.param("number", "The boat's number")
class Boat(Resource):
    @ns.marshal_with(big)
    @ns.response(404, "No boat")
    def get(self, number):
        ns.abort(404)

    @ns.response(204, "Gone")
    def delete(self, number):
        return "", 204

bp = Blueprint("api", __name__, url_prefix="/api/v1")
api = Api(bp, title="Harbour", version="1.0")
api.add_namespace(ns)
api.add_namespace(Namespace("other"), path="/other")
app = Flask(__name__)
app.register_blueprint(bp)
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /api/v1/boats/{number}",
            "GET /api/v1/boats/",
            "GET /api/v1/boats/all",
            "GET /api/v1/boats/{number}",
            "GET /static/{path}",
            "POST /api/v1/boats/",
            "POST /api/v1/boats/all",
        ]
    );
    let list = op(&found, "GET", "/api/v1/boats/all");
    assert_eq!(names(list, Place::Query), ["page", "sort", "tag"]);
    assert_eq!(names(list, Place::Header), ["X-Trace"]);
    assert_eq!(
        schema_of(list, "page"),
        &json!({"type": "integer", "default": 1})
    );
    assert_eq!(
        answer(list, 200),
        &json!({"type": "array", "items": {"$ref": "#/components/schemas/Boat"}})
    );
    let post = op(&found, "POST", "/api/v1/boats/");
    assert_eq!(
        body(post, "application/json"),
        &json!({"$ref": "#/components/schemas/Boat"})
    );
    assert_eq!(statuses(post), [Some(201), Some(409)]);
    assert_eq!(schemes(post), [[Scheme::Header("X-Key".to_owned())]]);
    let one = op(&found, "GET", "/api/v1/boats/{number}");
    assert!(names(one, Place::Query).is_empty());
    assert_eq!(
        one.params[0].description.as_deref(),
        Some("The boat's number")
    );
    assert_eq!(answer(one, 404)["required"], json!(["message"]));
    let big = component(&found, "BigBoat");
    assert_eq!(
        big["properties"]["decks"],
        json!({"type": "integer", "minimum": 1})
    );
    assert_eq!(big["properties"]["kind"]["enum"], json!(["sail", "motor"]));
}

#[test]
fn apiflask_input_output_and_errors() {
    let found = read(&[(
        "app.py",
        r#"
from apiflask import APIFlask, APIBlueprint, Schema, HTTPTokenAuth, abort
from apiflask.fields import Integer, String
from apiflask.validators import Length, OneOf

app = APIFlask(__name__)
auth = HTTPTokenAuth()
bp = APIBlueprint("pets", __name__, url_prefix="/pets", tag="Pets")

class PetIn(Schema):
    name = String(required=True, validate=Length(1, 10))
    kind = String(required=True, validate=OneOf(["dog", "cat"]))

class PetOut(Schema):
    id = Integer()
    name = String()

class PageQuery(Schema):
    page = Integer(load_default=1)

@bp.get("/")
@bp.input(PageQuery, location="query")
@bp.output(PetOut(many=True))
def list_pets(query_data):
    return []

@bp.post("/")
@bp.auth_required(auth)
@bp.input(PetIn, location="json")
@bp.output(PetOut, status_code=201)
@bp.doc(summary="Add a pet", tags=["New"], responses=[409])
def add_pet(json_data):
    return json_data

@bp.delete("/<int:pet_id>")
@bp.output({}, status_code=204)
def drop(pet_id):
    if pet_id > 9:
        abort(404)
    return ""

app.register_blueprint(bp)
"#,
    )]);
    let list = op(&found, "GET", "/pets/");
    assert_eq!(
        schema_of(list, "page"),
        &json!({"type": "integer", "default": 1})
    );
    assert_eq!(
        answer(list, 200)["items"],
        json!({"$ref": "#/components/schemas/PetOut"})
    );
    let post = op(&found, "POST", "/pets/");
    assert_eq!(
        body(post, "application/json"),
        &json!({"$ref": "#/components/schemas/PetIn"})
    );
    assert_eq!(statuses(post), [Some(201), Some(409), Some(422)]);
    assert_eq!(
        answer(post, 422)["properties"]["message"],
        json!({"type": "string"})
    );
    assert_eq!(schemes(post), [[Scheme::Bearer]]);
    assert_eq!(post.tags, ["New"]);
    let gone = op(&found, "DELETE", "/pets/{pet_id}");
    assert_eq!(statuses(gone), [Some(204), Some(404)]);
    assert_eq!(
        answer(gone, 404)["properties"]["detail"],
        json!({"type": "object"})
    );
    let pet = component(&found, "PetIn");
    assert_eq!(
        pet["properties"]["name"],
        json!({"type": "string", "minLength": 1, "maxLength": 10})
    );
}

#[test]
fn cornice_services_and_colander() {
    let found = read(&[
        (
            "svc/__init__.py",
            r#"
from pyramid.config import Configurator

def main(global_config, **settings):
    config = Configurator(settings=settings)
    config.include("cornice")
    config.route_prefix = "v2"
    config.scan("svc.views")
    return config.make_wsgi_app()
"#,
        ),
        (
            "svc/views.py",
            r#"
import colander
from cornice import Service
from cornice.resource import resource, view
from cornice.validators import colander_body_validator, colander_validator

class Song(colander.MappingSchema):
    title = colander.SchemaNode(colander.String(), validator=colander.Length(1, 80))
    length = colander.SchemaNode(colander.Integer(), missing=colander.drop)

class Paging(colander.MappingSchema):
    page = colander.SchemaNode(colander.Int(), missing=1)

class Search(colander.MappingSchema):
    querystring = Paging()

songs = Service(name="songs", path="/songs", description="Songs")

@songs.get(schema=Search(), validators=(colander_validator,))
def list_songs(request):
    page = request.validated["querystring"]["page"]
    return {"songs": [], "page": page}

@songs.post(schema=Song(), validators=(colander_body_validator,))
def add_song(request):
    request.response.status = 201
    return request.validated

@resource(collection_path="/albums", path="/albums/{id}")
class Album:
    def __init__(self, request, context=None):
        self.request = request

    def collection_get(self):
        return {"albums": []}

    def get(self):
        return {"id": self.request.matchdict["id"]}

    @view(schema=Song(), validators=(colander_body_validator,))
    def put(self):
        if not self.request.validated:
            self.request.errors.add("body", "title", "missing")
            self.request.errors.status = 422
            return
        return {"ok": True}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "GET /v2/albums",
            "GET /v2/albums/{id}",
            "GET /v2/songs",
            "POST /v2/songs",
            "PUT /v2/albums/{id}"
        ]
    );
    let list = op(&found, "GET", "/v2/songs");
    assert!(matches!(list.request, Request::None));
    assert_eq!(
        schema_of(list, "page"),
        &json!({"type": "integer", "default": 1})
    );
    let post = op(&found, "POST", "/v2/songs");
    assert_eq!(
        body(post, "application/json"),
        &json!({"$ref": "#/components/schemas/Song"})
    );
    assert_eq!(statuses(post), [Some(201)]);
    let song = component(&found, "Song");
    assert_eq!(song["required"], json!(["title"]));
    assert_eq!(
        song["properties"]["title"],
        json!({"type": "string", "minLength": 1, "maxLength": 80})
    );
    let put = op(&found, "PUT", "/v2/albums/{id}");
    assert_eq!(statuses(put), [Some(200), Some(422)]);
    assert_eq!(answer(put, 422)["required"], json!(["status", "errors"]));
    let one = op(&found, "GET", "/v2/albums/{id}");
    assert_eq!(
        answer(one, 200)["properties"]["id"],
        json!({"type": "string"})
    );
}

#[test]
fn webargs_by_decorator_and_parser() {
    let found = read(&[(
        "app.py",
        r#"
from flask import Flask, jsonify
from webargs import fields, validate
from webargs.flaskparser import use_args, use_kwargs, parser

app = Flask(__name__)

@app.get("/search")
@use_args({"q": fields.Str(required=True), "size": fields.Int(load_default=10, validate=validate.Range(min=1, max=50))}, location="query")
def search(args):
    return jsonify(q=args["q"])

@app.post("/notes")
@use_kwargs({"text": fields.Str(required=True), "tags": fields.List(fields.Str())})
@use_kwargs({"x_from": fields.Str(data_key="X-From")}, location="headers")
def add_note(text, tags, x_from):
    return {"text": text}, 201

@app.put("/notes/<int:nid>")
def change(nid):
    args = parser.parse({"text": fields.Str()}, location="form")
    return {"id": nid}
"#,
    )]);
    let search = op(&found, "GET", "/search");
    assert_eq!(names(search, Place::Query), ["q", "size"]);
    assert_eq!(
        schema_of(search, "size"),
        &json!({"type": "integer", "default": 10, "minimum": 1, "maximum": 50})
    );
    assert!(search.params[0].required);
    let add = op(&found, "POST", "/notes");
    assert_eq!(names(add, Place::Header), ["X-From"]);
    assert_eq!(body(add, "application/json")["required"], json!(["text"]));
    assert_eq!(
        answer(add, 201)["properties"]["text"],
        json!({"type": "string"})
    );
    let change = op(&found, "PUT", "/notes/{nid}");
    let form = body(change, "application/x-www-form-urlencoded");
    assert_eq!(form["properties"], json!({"text": {"type": "string"}}));
}

#[test]
fn drf_spectacular_and_drf_yasg() {
    let found = read(&[
        (
            "site1/settings.py",
            r#"
ROOT_URLCONF = "site1.urls"
REST_FRAMEWORK = {"DEFAULT_SCHEMA_CLASS": "drf_spectacular.openapi.AutoSchema"}
"#,
        ),
        ("site1/__init__.py", r#""#),
        (
            "site1/urls.py",
            r#"
from django.urls import path, include
from rest_framework.routers import SimpleRouter
from drf_spectacular.views import SpectacularAPIView, SpectacularSwaggerView
from .views import TrainView, Trains, old_train

router = SimpleRouter()
router.register("trains", Trains, basename="train")
urlpatterns = [
    path("schema/", SpectacularAPIView.as_view(), name="schema"),
    path("docs/", SpectacularSwaggerView.as_view(url_name="schema")),
    path("one/<int:pk>/", TrainView.as_view()),
    path("old/", old_train),
    path("", include(router.urls)),
]
"#,
        ),
        (
            "site1/views.py",
            r#"
from drf_spectacular.types import OpenApiTypes
from drf_spectacular.utils import extend_schema, extend_schema_view, OpenApiParameter, OpenApiResponse, inline_serializer
from drf_yasg import openapi
from drf_yasg.utils import swagger_auto_schema
from rest_framework import serializers, viewsets, mixins
from rest_framework.decorators import api_view, action
from rest_framework.response import Response
from rest_framework.views import APIView

class TrainSerializer(serializers.Serializer):
    id = serializers.IntegerField(read_only=True)
    name = serializers.CharField(max_length=20)

class TrainView(APIView):
    @extend_schema(
        summary="One train", tags=["rail"], operation_id="one_train",
        parameters=[
            OpenApiParameter("wagons", OpenApiTypes.INT, OpenApiParameter.QUERY, required=True, description="How many"),
            OpenApiParameter(name="X-Line", type=str, location=OpenApiParameter.HEADER),
        ],
        responses={200: TrainSerializer, 404: OpenApiResponse(description="No train")},
    )
    def get(self, request, pk):
        return Response({})

    @extend_schema(request=TrainSerializer, responses={201: inline_serializer("Made", {"at": serializers.DateTimeField()})})
    def post(self, request, pk):
        return Response({}, status=201)

@extend_schema_view(list=extend_schema(summary="All trains"))
class Trains(mixins.ListModelMixin, viewsets.GenericViewSet):
    serializer_class = TrainSerializer

    @extend_schema(responses=TrainSerializer(many=True))
    @action(detail=False, methods=["get"])
    def late(self, request):
        return Response([])

@swagger_auto_schema(
    method="post",
    operation_description="Old way",
    manual_parameters=[openapi.Parameter("dry", openapi.IN_QUERY, description="Try only", type=openapi.TYPE_BOOLEAN)],
    request_body=TrainSerializer,
    responses={200: openapi.Response("fine", TrainSerializer), 400: "Bad"},
)
@api_view(["POST"])
def old_train(request):
    return Response({})
"#,
        ),
    ]);
    let one = op(&found, "GET", "/one/{pk}/");
    assert_eq!(one.operation_id.as_deref(), Some("one_train"));
    assert_eq!(one.tags, ["rail"]);
    assert_eq!(names(one, Place::Query), ["wagons"]);
    assert_eq!(schema_of(one, "wagons"), &json!({"type": "integer"}));
    assert_eq!(names(one, Place::Header), ["X-Line"]);
    assert_eq!(statuses(one), [Some(200), Some(404)]);
    assert_eq!(
        answer(one, 200),
        &json!({"$ref": "#/components/schemas/TrainSerializer"})
    );
    let made = op(&found, "POST", "/one/{pk}/");
    assert_eq!(
        answer(made, 201),
        &json!({"$ref": "#/components/schemas/Made"})
    );
    assert_eq!(
        component(&found, "Made")["properties"]["at"]["format"],
        json!("date-time")
    );
    assert_eq!(
        op(&found, "GET", "/trains/").summary.as_deref(),
        Some("All trains")
    );
    let late = op(&found, "GET", "/trains/late/");
    assert_eq!(answer(late, 200)["type"], json!("array"));
    // drf-yasg
    let old = op(&found, "POST", "/old/");
    assert_eq!(old.description.as_deref(), Some("Old way"));
    assert_eq!(schema_of(old, "dry"), &json!({"type": "boolean"}));
    // The id is only in what is answered.
    assert_eq!(
        body(old, "application/json"),
        &json!({"$ref": "#/components/schemas/TrainSerializerRequest"})
    );
    assert_eq!(
        answer(old, 200),
        &json!({"$ref": "#/components/schemas/TrainSerializer"})
    );
    assert_eq!(statuses(old), [Some(200), Some(400)]);
}

#[test]
fn aiohttp_apispec_schemas() {
    let found = read(&[(
        "app.py",
        r#"
from aiohttp import web
from aiohttp_apispec import docs, request_schema, response_schema, querystring_schema, json_schema, headers_schema, match_info_schema, setup_aiohttp_apispec, validation_middleware
from marshmallow import Schema, fields

class Q(Schema):
    limit = fields.Int()

class Kite(Schema):
    colour = fields.Str(required=True, metadata={"description": "Colour"})

class Made(Schema):
    id = fields.Int()

@docs(tags=["kites"], summary="Fly", parameters=[{"in": "header", "name": "X-Wind", "schema": {"type": "string"}, "required": True}])
@querystring_schema(Q())
@response_schema(Made(many=True), 200, description="All")
async def fly(request):
    return web.json_response([])

@json_schema(Kite)
@response_schema(Made(), 201)
async def make(request):
    data = request["json"]
    return web.json_response({"id": 1}, status=201)

class KiteView(web.View):
    @request_schema(Kite(strict=True))
    async def put(self):
        return web.json_response({})

app = web.Application(middlewares=[validation_middleware])
app.add_routes([web.get("/kites", fly), web.post("/kites", make), web.view("/kites/{id:\\d+}", KiteView)])
setup_aiohttp_apispec(app=app, title="Kites", version="v1", url="/api/docs/swagger.json", swagger_path="/api/docs")
web.run_app(app)
"#,
    )]);
    assert_eq!(
        routes(&found),
        ["GET /kites", "POST /kites", "PUT /kites/{id}"]
    );
    let fly = op(&found, "GET", "/kites");
    assert_eq!(fly.summary.as_deref(), Some("Fly"));
    assert_eq!(names(fly, Place::Query), ["limit"]);
    assert_eq!(names(fly, Place::Header), ["X-Wind"]);
    assert_eq!(
        answer(fly, 200)["items"],
        json!({"$ref": "#/components/schemas/Made"})
    );
    let make = op(&found, "POST", "/kites");
    assert_eq!(
        body(make, "application/json"),
        &json!({"$ref": "#/components/schemas/Kite"})
    );
    assert_eq!(
        answer(make, 201),
        &json!({"$ref": "#/components/schemas/Made"})
    );
    let put = op(&found, "PUT", "/kites/{id}");
    assert_eq!(schema_of(put, "id"), &json!({"type": "integer"}));
    assert_eq!(
        body(put, "application/json"),
        &json!({"$ref": "#/components/schemas/Kite"})
    );
}

#[test]
fn sanic_ext_validation_and_openapi() {
    let found = read(&[(
        "app.py",
        r#"
from dataclasses import dataclass
from typing import Optional
from sanic import Sanic, json
from sanic_ext import validate, openapi
from pydantic import BaseModel

app = Sanic("tea")

@dataclass
class Page:
    size: int = 10
    word: Optional[str] = None

class Tea(BaseModel):
    name: str
    grams: float

@app.get("/teas")
@validate(query=Page)
@openapi.summary("All teas")
@openapi.tag("tea")
@openapi.parameter("X-Shop", str, "header")
@openapi.response(200, {"application/json": Tea}, "The teas")
async def teas(request, query: Page):
    return json([])

@app.post("/teas")
@openapi.definition(body={"application/json": Tea.model_json_schema()}, summary="Brew", response=[openapi.definitions.Response({"application/json": Tea}, status=201)])
@validate(json=Tea)
async def brew(request, body: Tea):
    return json(body.model_dump(), status=201)

@app.get("/secret")
@openapi.secured("token")
@openapi.exclude()
async def secret(request):
    return json({})
"#,
    )]);
    let list = op(&found, "GET", "/teas");
    assert_eq!(names(list, Place::Query), ["size", "word"]);
    assert_eq!(names(list, Place::Header), ["X-Shop"]);
    assert_eq!(list.summary.as_deref(), Some("All teas"));
    assert_eq!(
        answer(list, 200),
        &json!({"$ref": "#/components/schemas/Tea"})
    );
    let brew = op(&found, "POST", "/teas");
    assert_eq!(
        body(brew, "application/json"),
        &json!({"$ref": "#/components/schemas/Tea"})
    );
    assert_eq!(statuses(brew), [Some(201)]);
    assert_eq!(schemes(op(&found, "GET", "/secret")), [[Scheme::Bearer]]);
}

#[test]
fn ninja_extra_controllers() {
    let found = read(&[(
        "app/urls.py",
        r#"
from django.urls import path
from ninja_extra import NinjaExtraAPI, api_controller, http_get, http_post, http_delete, route, ControllerBase, status
from ninja_extra.permissions import IsAuthenticated
from ninja import Schema, Query
from ninja_jwt.authentication import JWTAuth

class Cat(Schema):
    name: str
    age: int = 1

class CatOut(Cat):
    id: int

@api_controller("/cats", tags=["Cats"], permissions=[])
class Cats(ControllerBase):
    @http_get("", response=list[CatOut])
    def every(self, limit: int = 5):
        return []

    @http_post("", response={201: CatOut}, auth=JWTAuth())
    def add(self, cat: Cat):
        return 201, cat

    @route.delete("/{int:cat_id}", response={204: None})
    def drop(self, cat_id: int):
        return 204, None

api = NinjaExtraAPI(title="Cats")
api.register_controllers(Cats)
urlpatterns = [path("api/", api.urls)]
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /api/cats/{cat_id}",
            "GET /api/cats",
            "POST /api/cats"
        ]
    );
    let list = op(&found, "GET", "/api/cats");
    assert_eq!(
        schema_of(list, "limit"),
        &json!({"type": "integer", "default": 5})
    );
    assert_eq!(
        answer(list, 200)["items"],
        json!({"$ref": "#/components/schemas/CatOut"})
    );
    let add = op(&found, "POST", "/api/cats");
    assert_eq!(
        body(add, "application/json"),
        &json!({"$ref": "#/components/schemas/Cat"})
    );
    assert_eq!(statuses(add), [Some(201)]);
    assert_eq!(schemes(add), [[Scheme::Bearer]]);
    let gone = op(&found, "DELETE", "/api/cats/{cat_id}");
    assert_eq!(schema_of(gone, "cat_id"), &json!({"type": "integer"}));
    assert_eq!(statuses(gone), [Some(204)]);
}

#[test]
fn flask_answers() {
    let found = read(&[(
        "app.py",
        r#"
from http import HTTPStatus
from flask import Flask, Response, make_response, jsonify, redirect, send_file, render_template, stream_with_context, url_for
app = Flask(__name__)

@app.route("/text")
def text():
    return "hi", "202 Accepted", {"Content-Type": "text/plain"}

@app.route("/list")
def lists():
    return [1, 2], {"X-A": "b"}

@app.route("/enum")
def enum():
    return {"ok": True}, HTTPStatus.CREATED

@app.route("/none")
def none():
    return "", 204

@app.route("/made")
def made():
    r = make_response({"a": 1}, 206)
    r.headers["X-Total"] = "1"
    return r

@app.route("/resp")
def resp():
    return Response("a,b", status=200, mimetype="text/csv")

@app.route("/go")
def go():
    return redirect(url_for("text"), code=303)

@app.route("/gen")
def gen():
    def rows():
        yield "a"
    return app.response_class(rows(), mimetype="application/x-ndjson")

@app.route("/bytes")
def raw():
    return b"abc"

@app.route("/file")
def file():
    return send_file("x.pdf", mimetype="application/pdf")

@app.route("/multi", methods=["GET", "POST"], strict_slashes=False)
def multi():
    r = jsonify(a=1)
    r.status_code = 201
    return r

@app.route("/opt/", defaults={"page": 1})
@app.route("/opt/<int(min=1):page>")
def opt(page):
    return {"page": page}
"#,
    )]);
    let mime = |path: &str, status: i64| {
        let found = op(&found, "GET", path)
            .replies
            .iter()
            .find(|r| r.status == Some(status));
        found
            .unwrap_or_else(|| panic!("{path}"))
            .mime
            .clone()
            .unwrap_or_default()
    };
    assert_eq!(mime("/text", 202), "text/plain");
    assert_eq!(mime("/list", 200), "application/json");
    assert_eq!(
        answer(op(&found, "GET", "/list"), 200)["items"],
        json!({"type": "integer"})
    );
    assert_eq!(
        answer(op(&found, "GET", "/enum"), 201)["properties"]["ok"],
        json!({"type": "boolean"})
    );
    assert!(op(&found, "GET", "/none").replies[0].schema.is_none());
    assert_eq!(mime("/made", 206), "application/json");
    assert_eq!(mime("/resp", 200), "text/csv");
    assert_eq!(statuses(op(&found, "GET", "/go")), [Some(303)]);
    assert_eq!(mime("/gen", 200), "application/x-ndjson");
    assert_eq!(mime("/bytes", 200), "text/html");
    assert_eq!(mime("/file", 200), "application/pdf");
    assert_eq!(statuses(op(&found, "POST", "/multi")), [Some(201)]);
    let one = op(&found, "GET", "/opt/{page}");
    assert_eq!(
        schema_of(one, "page"),
        &json!({"type": "integer", "minimum": 1})
    );
    let without = op(&found, "GET", "/opt/");
    assert!(without.params.is_empty());
    assert_eq!(
        answer(without, 200)["properties"]["page"],
        json!({"type": "integer"})
    );
}

#[test]
fn aiohttp_resources_views_and_streams() {
    let found = read(&[(
        "app.py",
        r#"
from aiohttp import web
routes = web.RouteTableDef()

@routes.get("/a/{name:[a-z]+}/{rest:.*}")
async def a(request):
    return web.Response(text=request.match_info["name"])

@routes.view("/v")
class V(web.View):
    async def get(self):
        return web.Response(body=b"x")
    async def post(self):
        data = await self.request.post()
        name = data["name"]
        raise web.HTTPCreated(text="made")

async def b(request):
    raise web.HTTPNotFound(reason="no")

async def c(request):
    if request.method == "PUT":
        return web.FileResponse("x")
    q = request.rel_url.query.get("q")
    return web.Response(status=201, text="<b>", content_type="text/html")

async def d(request):
    resp = web.StreamResponse(status=200, headers={"Content-Type": "text/event-stream"})
    await resp.prepare(request)
    return resp

async def e(request):
    raise web.HTTPFound("/a")

app = web.Application()
app.router.add_routes(routes)
app.router.add_get("/b", b, allow_head=False)
res = app.router.add_resource("/c", name="c")
res.add_route("*", c)
res2 = app.router.add_resource("/d")
res2.add_route("GET", d)
app.router.add_static("/static/", "static", show_index=True)
app.router.add_route("POST", "/e", e)
sub = web.Application()
sub.router.add_view("/v2", V)
app.add_subapp("/sub/", sub)
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "ANY /c",
            "GET /a/{name}/{rest}",
            "GET /b",
            "GET /d",
            "GET /static/{path}",
            "GET /sub/v2",
            "GET /v",
            "POST /e",
            "POST /sub/v2",
            "POST /v",
        ]
    );
    let a = op(&found, "GET", "/a/{name}/{rest}");
    assert_eq!(
        schema_of(a, "name"),
        &json!({"type": "string", "pattern": "^[a-z]+$"})
    );
    assert_eq!(statuses(op(&found, "GET", "/b")), [Some(404)]);
    let c = op(&found, "ANY", "/c");
    assert_eq!(statuses(c), [Some(200), Some(201)]);
    assert_eq!(c.replies[1].mime.as_deref(), Some("text/html"));
    assert_eq!(
        op(&found, "GET", "/d").replies[0].mime.as_deref(),
        Some("text/event-stream")
    );
    assert_eq!(statuses(op(&found, "POST", "/e")), [Some(302)]);
    let form = body(
        op(&found, "POST", "/sub/v2"),
        "application/x-www-form-urlencoded",
    );
    assert_eq!(form["required"], json!(["name"]));
}

#[test]
fn falcon_answers_sinks_and_converters() {
    let found = read(&[(
        "app.py",
        r#"
import falcon
import falcon.asgi
from falcon import HTTP_201

class A:
    def on_get(self, req, resp, a_id):
        resp.text = "hi"

    def on_post(self, req, resp, a_id):
        doc = req.get_media()
        resp.media = {"id": a_id, "n": doc["n"]}
        resp.status = HTTP_201

    def on_delete(self, req, resp, a_id):
        resp.status = falcon.HTTP_204

    def on_put(self, req, resp, a_id):
        resp.data = b"x"
        resp.content_type = falcon.MEDIA_XML
        resp.status = 202

    def on_get_list(self, req, resp):
        lim = req.get_param_as_int("limit", min_value=1, max_value=50, default=10)
        tags = req.get_param_as_list("tags")
        on = req.get_param_as_bool("on", required=True)
        when = req.get_param_as_datetime("when")
        resp.media = []

    def on_patch(self, req, resp, a_id):
        raise falcon.HTTPNotFound(title="x", description="y")

class B:
    def on_get(self, req, resp):
        resp.body = "old"
        resp.content_type = "text/plain"
        raise falcon.HTTPStatus(falcon.HTTP_200)

    def on_post(self, req, resp):
        raise falcon.HTTPMovedPermanently("/x")

    def on_put(self, req, resp):
        form = req.get_media()
        resp.stream = open("x")
        resp.set_header("Content-Type", "image/png")

def sink(req, resp, **kw):
    resp.media = {}

app = falcon.App()
a = A()
app.add_route("/a/{a_id:int(min=1)}", a)
app.add_route("/a", a, suffix="list")
app.add_route("/b/{p:path}/{u:uuid}/{f:float}", A())
app.add_route("/b2", B())
app.add_sink(sink, prefix="/proxy")
app.add_static_route("/files", "/srv/files")
"#,
    )]);
    let get = op(&found, "GET", "/a/{a_id}");
    assert_eq!(
        schema_of(get, "a_id"),
        &json!({"type": "integer", "minimum": 1})
    );
    // Falcon says JSON unless it is told otherwise.
    assert_eq!(get.replies[0].mime.as_deref(), Some("application/json"));
    let put = op(&found, "PUT", "/a/{a_id}");
    assert_eq!(statuses(put), [Some(202)]);
    assert_eq!(put.replies[0].mime.as_deref(), Some("application/xml"));
    assert_eq!(statuses(op(&found, "PATCH", "/a/{a_id}")), [Some(404)]);
    assert_eq!(statuses(op(&found, "DELETE", "/a/{a_id}")), [Some(204)]);
    let list = op(&found, "GET", "/a");
    let limit = json!({"type": "integer", "minimum": 1, "maximum": 50, "default": 10});
    assert_eq!(schema_of(list, "limit"), &limit);
    assert_eq!(schema_of(list, "tags")["type"], json!("array"));
    let old = op(&found, "GET", "/b2");
    assert_eq!(old.replies[0].mime.as_deref(), Some("text/plain"));
    assert_eq!(statuses(op(&found, "POST", "/b2")), [Some(301)]);
    assert_eq!(
        op(&found, "PUT", "/b2").replies[0].mime.as_deref(),
        Some("image/png")
    );
    assert_eq!(
        answer(op(&found, "ANY", "/proxy/{path}"), 200)["type"],
        json!("object")
    );
    op(&found, "GET", "/files/{path}");
    let many = op(&found, "GET", "/b/{p}/{u}/{f}");
    assert_eq!(
        schema_of(many, "u"),
        &json!({"type": "string", "format": "uuid"})
    );
    assert_eq!(schema_of(many, "f"), &json!({"type": "number"}));
}

#[test]
fn litestar_transfer_objects() {
    let found = read(&[(
        "app.py",
        r#"
from dataclasses import dataclass, field
from typing import Annotated, List, Optional
from litestar import Litestar, get, post, put, patch
from litestar.dto import DataclassDTO, DTOConfig, DTOData, dto_field

@dataclass
class Street:
    street_name: str
    house_no: int

@dataclass
class Owner:
    full_name: str
    street: Street
    secret_word: str = field(metadata=dto_field("private"))

@dataclass
class Tag:
    tag_id: int
    label: str

@dataclass
class Shed:
    shed_id: Annotated[int, dto_field("read-only")]
    shed_name: str
    owner: Owner
    tags: List[Tag]
    note: Optional[str] = None

class WriteDTO(DataclassDTO[Shed]):
    config = DTOConfig(exclude={"tags.0.tag_id", "owner.full_name"}, rename_strategy="camel", rename_fields={"note": "remark"})

ReadDTO = DataclassDTO[Annotated[Shed, DTOConfig(max_nested_depth=2)]]

class PatchDTO(DataclassDTO[Shed]):
    config = DTOConfig(include={"shed_name", "note"}, partial=True, rename_strategy=lambda name: name.replace("_", "."))

@post("/sheds", dto=WriteDTO, return_dto=ReadDTO)
async def add(data: Shed) -> Shed:
    return data

@get("/sheds", return_dto=ReadDTO)
async def all_sheds() -> list[Shed]:
    return []

@patch("/sheds/{shed_id:int}", dto=PatchDTO, return_dto=None)
async def change(shed_id: int, data: DTOData[Shed]) -> Shed:
    return data.create_instance()

app = Litestar([add, all_sheds, change])
"#,
    )]);
    let add = op(&found, "POST", "/sheds");
    let sent = body(add, "application/json");
    let names = |v: &serde_json::Value| -> Vec<String> {
        v["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    };
    // The key is read-only and note has a name of its own.
    assert_eq!(names(sent), ["owner", "remark", "shedName", "tags"]);
    assert_eq!(names(&sent["properties"]["tags"]["items"]), ["label"]);
    assert!(names(&sent["properties"]["owner"]).is_empty());
    let made = answer(add, 201);
    assert_eq!(
        names(made),
        ["note", "owner", "shed_id", "shed_name", "tags"]
    );
    // Two levels deep, and never the private field.
    assert_eq!(names(&made["properties"]["owner"]), ["full_name", "street"]);
    assert_eq!(answer(op(&found, "GET", "/sheds"), 200)["items"], *made);
    let change = op(&found, "PATCH", "/sheds/{shed_id}");
    let sent = body(change, "application/json");
    assert_eq!(names(sent), ["note", "shed.name"]);
    assert!(sent.get("required").is_none());
    assert_eq!(
        answer(change, 200),
        &json!({"$ref": "#/components/schemas/Shed"})
    );
}

#[test]
fn rows_of_django_models() {
    let found = read(&[
        (
            "shop/models.py",
            r#"
from django.db import models

class Maker(models.Model):
    name = models.CharField(max_length=30)

class Lamp(models.Model):
    title = models.CharField(max_length=80)
    watts = models.PositiveIntegerField()
    price = models.DecimalField(max_digits=6, decimal_places=2)
    made = models.DateField(null=True)
    lit = models.BooleanField(default=False)
    maker = models.ForeignKey(Maker, on_delete=models.CASCADE)
"#,
        ),
        (
            "shop/views.py",
            r#"
from django.http import JsonResponse
from django.shortcuts import get_object_or_404
from django.db.models import Count, Sum
from .models import Lamp

def lamps(request):
    found = Lamp.objects.filter(lit=True).order_by("title")
    return JsonResponse({"lamps": [{"id": l.id, "title": l.title, "watts": l.watts, "maker": l.maker.name, "made": l.made} for l in found], "count": found.count()})

def lamp(request, pk):
    l = get_object_or_404(Lamp, pk=pk)
    return JsonResponse({"title": l.title, "maker_id": l.maker_id, "price": l.price})

def rows(request):
    return JsonResponse(list(Lamp.objects.values("title", "lit")), safe=False)

def titles(request):
    return JsonResponse({"titles": list(Lamp.objects.values_list("title", flat=True)), "sum": Lamp.objects.aggregate(all=Sum("watts"))["all"]})
"#,
        ),
        (
            "shop/urls.py",
            r#"
from django.urls import path
from . import views
urlpatterns = [path("lamps/", views.lamps), path("lamps/<int:pk>/", views.lamp), path("rows/", views.rows), path("titles/", views.titles)]
"#,
        ),
    ]);
    let lamps = answer(op(&found, "ANY", "/lamps/"), 200);
    assert_eq!(lamps["properties"]["count"], json!({"type": "integer"}));
    let one = &lamps["properties"]["lamps"]["items"]["properties"];
    assert_eq!(one["id"], json!({"type": "integer"}));
    assert_eq!(
        one["made"],
        json!({"type": "string", "format": "date", "nullable": true})
    );
    assert_eq!(one["maker"], json!({"type": "string", "maxLength": 30}));
    let lamp = op(&found, "ANY", "/lamps/{pk}/");
    assert_eq!(statuses(lamp), [Some(200), Some(404)]);
    assert_eq!(
        answer(lamp, 200)["properties"]["maker_id"],
        json!({"type": "integer"})
    );
    let rows = answer(op(&found, "ANY", "/rows/"), 200);
    assert_eq!(rows["items"]["properties"]["lit"]["type"], json!("boolean"));
    assert!(rows["items"]["properties"].get("watts").is_none());
    let titles = answer(op(&found, "ANY", "/titles/"), 200);
    assert_eq!(
        titles["properties"]["titles"]["items"]["type"],
        json!("string")
    );
    assert!(crate::model::is_unknown_schema(
        &titles["properties"]["sum"]
    ));
}

#[test]
fn rows_of_sqlalchemy_models() {
    let found = read(&[(
        "app.py",
        r#"
from datetime import datetime
from typing import Optional, List
from flask import Flask, jsonify, abort
from sqlalchemy import Column, Integer, String, Boolean, DateTime, ForeignKey, select, func
from sqlalchemy.orm import DeclarativeBase, Mapped, mapped_column, relationship, declarative_base, sessionmaker
from flask_sqlalchemy import SQLAlchemy

Old = declarative_base()
app = Flask(__name__)
db = SQLAlchemy(app)
Session = sessionmaker()

class Base(DeclarativeBase):
    pass

class Room(Base):
    __tablename__ = "rooms"
    id: Mapped[int] = mapped_column(primary_key=True)
    name: Mapped[str] = mapped_column(String(30))
    since: Mapped[Optional[datetime]]
    beds: Mapped[List["Bed"]] = relationship(back_populates="room")

class Bed(Base):
    __tablename__ = "beds"
    id: Mapped[int] = mapped_column(primary_key=True)
    wide: Mapped[bool]
    room_id: Mapped[int] = mapped_column(ForeignKey("rooms.id"))
    room: Mapped["Room"] = relationship(back_populates="beds")

class Guest(db.Model):
    id = db.Column(db.Integer, primary_key=True)
    mail = db.Column(db.String(50), nullable=False)
    vip = db.Column(db.Boolean)

    def to_dict(self):
        return {"id": self.id, "mail": self.mail, "vip": self.vip}

@app.get("/rooms")
def rooms():
    with Session() as session:
        all = session.scalars(select(Room).where(Room.name == "a")).all()
        return jsonify([{"id": r.id, "name": r.name, "since": r.since, "beds": [b.wide for b in r.beds]} for r in all])

@app.get("/rooms/<int:rid>")
def room(rid):
    with Session() as session:
        r = session.get(Room, rid)
        if r is None:
            abort(404)
        return {"name": r.name, "beds": len(r.beds)}

@app.get("/old")
def old():
    session = Session()
    found = session.query(Room).filter_by(name="x").first()
    n = session.query(func.count(Room.id)).scalar()
    return {"name": found.name, "n": n}

@app.get("/guests")
def guests():
    return jsonify([g.to_dict() for g in Guest.query.filter_by(vip=True).all()])

@app.get("/guests/<int:gid>")
def guest(gid):
    return jsonify(Guest.query.get_or_404(gid).to_dict())

@app.get("/pairs")
def pairs():
    with Session() as session:
        out = []
        for name, wide in session.execute(select(Room.name, Bed.wide).join(Bed)):
            out.append({"name": name, "wide": wide})
        one = session.execute(select(Room)).scalar_one_or_none()
        return {"pairs": out, "one": one.name}
"#,
    )]);
    let rooms = answer(op(&found, "GET", "/rooms"), 200);
    let one = &rooms["items"]["properties"];
    assert_eq!(
        one["since"],
        json!({"type": "string", "format": "date-time", "nullable": true})
    );
    assert_eq!(
        one["beds"],
        json!({"type": "array", "items": {"type": "boolean"}})
    );
    assert_eq!(
        answer(op(&found, "GET", "/rooms/{rid}"), 200)["properties"]["beds"],
        json!({"type": "integer"})
    );
    let old = answer(op(&found, "GET", "/old"), 200);
    assert_eq!(old["properties"]["n"], json!({"type": "integer"}));
    let guests = answer(op(&found, "GET", "/guests"), 200);
    assert_eq!(
        guests["items"]["properties"]["mail"],
        json!({"type": "string", "maxLength": 50})
    );
    assert_eq!(
        statuses(op(&found, "GET", "/guests/{gid}")),
        [Some(200), Some(404)]
    );
    let pairs = answer(op(&found, "GET", "/pairs"), 200);
    let pair = &pairs["properties"]["pairs"]["items"]["properties"];
    assert_eq!(
        pair,
        &json!({"name": {"type": "string"}, "wide": {"type": "boolean"}})
    );
}

#[test]
fn rows_of_tortoise_and_peewee_models() {
    let found = read(&[(
        "app.py",
        r#"
from fastapi import FastAPI
from tortoise import fields, models
from tortoise.contrib.pydantic import pydantic_model_creator
import peewee as pw

class Ship(models.Model):
    id = fields.IntField(pk=True)
    name = fields.CharField(max_length=20)
    built = fields.DatetimeField(auto_now_add=True)
    fast = fields.BooleanField(default=True)

ShipOut = pydantic_model_creator(Ship, name="ShipOut")

class Dock(pw.Model):
    title = pw.CharField()
    size = pw.IntegerField(null=True)

app = FastAPI()

@app.get("/ships")
async def ships():
    all = await Ship.all().order_by("name")
    return [{"id": s.id, "name": s.name, "fast": s.fast, "built": s.built} for s in all]

@app.get("/ships/{sid}")
async def ship(sid: int):
    s = await Ship.get(id=sid)
    return {"name": s.name}

@app.get("/out", response_model=ShipOut)
async def out():
    return await ShipOut.from_queryset_single(Ship.get(id=1))

@app.get("/docks")
def docks():
    return [{"title": d.title, "size": d.size} for d in Dock.select().where(Dock.size > 1)]

@app.get("/dock")
def dock():
    d = Dock.get_by_id(1)
    return {"id": d.id, "title": d.title}
"#,
    )]);
    let ships = answer(op(&found, "GET", "/ships"), 200);
    let ship = &ships["items"]["properties"];
    assert_eq!(ship["id"], json!({"type": "integer"}));
    assert_eq!(
        ship["built"],
        json!({"type": "string", "format": "date-time"})
    );
    // The model is made at run time.
    assert!(crate::model::is_unknown_schema(answer(
        op(&found, "GET", "/out"),
        200
    )));
    let docks = answer(op(&found, "GET", "/docks"), 200);
    assert_eq!(
        docks["items"]["properties"]["size"],
        json!({"type": "integer", "nullable": true})
    );
    assert_eq!(
        answer(op(&found, "GET", "/dock"), 200)["properties"]["id"],
        json!({"type": "integer"})
    );
}

/// Two routes on one line: the one that was read does not answer for the other.
#[test]
fn an_unknown_path_beside_a_known_one() {
    let found = read(&[
        ("requirements.txt", "django"),
        (
            "garden/urls.py",
            r#"
import os
from django.http import JsonResponse
from django.urls import path
def beds(request): return JsonResponse({})
urlpatterns = [path(os.environ["P"], beds), path("ok/", beds)]
"#,
        ),
        ("garden/settings.py", "ROOT_URLCONF = 'garden.urls'\n"),
    ]);
    assert!(found.ops.iter().any(|o| o.path == "/ok/"));
    assert_eq!(reasons(&found), ["The path is only known at run time."]);
}

/// Plugins given with a route, wrapped handlers that answer nothing, and an
/// error page that is written as JSON by hand.
#[test]
fn bottle_wrappers_and_written_json() {
    let found = read(&[(
        "mill.py",
        r#"
from functools import wraps
from bottle import Bottle, HTTPError, request, response

app = Bottle()

def signed(run):
    @wraps(run)
    def inner(*args, **kwargs):
        if request.get_header("Authorization") != "Bearer x":
            return HTTPError(401, "no")
        return run(*args, **kwargs)
    return inner

def grind():
    response.status = 201
    return {"kilos": 2}

def stop(sid):
    response.status = 204

def look(sid):
    if sid == 0:
        raise HTTPError(404)
    return {"id": sid}

@app.error(404)
def lost(error):
    response.content_type = "application/json"
    return '{"why": "lost", "code": 4}'

def fill(app, root):
    app.post(root, callback=grind, apply=[signed])
    app.get(root + "/<sid:int>", callback=look)
    app.delete(root + "/<sid:int>")(signed(stop))

fill(app, "/flour")
"#,
    )]);
    assert!(!matches!(op(&found, "POST", "/flour").auth, Auth::None));
    let stop = op(&found, "DELETE", "/flour/{sid}");
    assert!(!matches!(stop.auth, Auth::None));
    assert_eq!(statuses(stop), [Some(204), Some(401)]);
    assert_eq!(
        answer(op(&found, "GET", "/flour/{sid}"), 404)["properties"],
        json!({"why": {"type": "string"}, "code": {"type": "integer"}})
    );
}

/// A hook on a class of Falcon counts for the methods of that class only.
#[test]
fn falcon_hooks_of_a_class_above() {
    let found = read(&[(
        "yard.py",
        r#"
import falcon

def keyed(req, resp, resource, params):
    if req.get_header("X-Key") != "x":
        raise falcon.HTTPUnauthorized()

@falcon.before(keyed)
class Barrel:
    def on_get(self, req, resp, bid):
        resp.media = {"id": bid}

class Lid(Barrel):
    def on_post(self, req, resp, bid):
        form = req.get_media()
        resp.media = {"size": form["size"]}

app = falcon.App()
app.add_route("/barrels/{bid}", Barrel())
app.add_route("/barrels/{bid}/lid", Lid())
"#,
    )]);
    assert!(!matches!(
        op(&found, "GET", "/barrels/{bid}/lid").auth,
        Auth::None
    ));
    let lid = op(&found, "POST", "/barrels/{bid}/lid");
    assert!(matches!(lid.auth, Auth::None));
    let Request::Bodies { bodies, .. } = &lid.request else {
        panic!("no body: {:?}", lid.request);
    };
    let kinds: Vec<&str> = bodies.iter().map(|b| b.mime.as_str()).collect();
    assert_eq!(
        kinds,
        ["application/json", "application/x-www-form-urlencoded"]
    );
}

/// Limits of a decimal belong to the number, not to its text.
#[test]
fn limits_of_a_decimal() {
    let found = read(&[(
        "till.py",
        r#"
from decimal import Decimal
from fastapi import FastAPI
from pydantic import BaseModel, Field

class Coin(BaseModel):
    worth: Decimal = Field(gt=0, description="In cents")

app = FastAPI()

@app.post("/coins")
def add(coin: Coin) -> None: ...
"#,
    )]);
    let coin = component(&found, "Coin");
    assert_eq!(
        coin["properties"]["worth"],
        json!({
            "anyOf": [
                {"type": "number", "minimum": 0, "exclusiveMinimum": true},
                {"type": "string"}
            ],
            "description": "In cents"
        })
    );
}

/// Views that are imported late, and views a rule names by their endpoint.
#[test]
fn flask_views_by_name() {
    let found = read(&[
        ("barn/__init__.py", ""),
        (
            "barn/lofts.py",
            r#"
from flask import request

def all_lofts():
    return [{"id": 1}]

def add_loft(loft_id):
    body = request.get_json()
    return {"id": loft_id, "size": body["size"], "marks": body.get("marks", [])}, 201
"#,
        ),
        (
            "barn/app.py",
            r#"
from flask import Flask
from werkzeug.utils import cached_property, import_string

class Later:
    def __init__(self, name):
        self.__module__, self.__name__ = name.rsplit(".", 1)
        self.name = name

    @cached_property
    def run(self):
        return import_string(self.name)

    def __call__(self, *args, **kwargs):
        return self.run(*args, **kwargs)

app = Flask(__name__)
for rule, name, methods in [("/lofts", "all_lofts", ["GET"]), ("/lofts/<int:loft_id>", "add_loft", ["POST"])]:
    app.add_url_rule(rule, view_func=Later(f"barn.lofts.{name}"), methods=methods)

app.add_url_rule("/wind", endpoint="wind")
app.add_url_rule("/rain", endpoint="rain")

@app.endpoint("wind")
def wind():
    return {"knots": 3}

def rain():
    return {"mm": 1.5}

app.view_functions["rain"] = rain
"#,
        ),
    ]);
    let all = op(&found, "GET", "/lofts");
    assert_eq!(statuses(all), [Some(200)]);
    assert_eq!(all.handler, "all_lofts");
    let add = op(&found, "POST", "/lofts/{loft_id}");
    assert_eq!(statuses(add), [Some(201)]);
    assert!(matches!(add.request, Request::Bodies { .. }));
    assert_eq!(answer(add, 201)["properties"]["marks"]["type"], "array");
    assert_eq!(
        answer(op(&found, "GET", "/wind"), 200)["properties"]["knots"],
        json!({"type": "integer"})
    );
    assert_eq!(
        answer(op(&found, "GET", "/rain"), 200)["properties"]["mm"],
        json!({"type": "number"})
    );
}

/// What add_resource() hands to the class.
#[test]
fn flask_restful_arguments_of_the_class() {
    let found = read(&[(
        "app.py",
        r#"
from flask import Flask
from flask_restful import Api, Resource

class Shelf(Resource):
    def __init__(self, room, **more):
        self.room = room
        self.side = more["side"]

    def get(self):
        return {"room": self.room, "side": self.side}

app = Flask(__name__)
api = Api(app)
api.add_resource(Shelf, "/shelf", resource_class_args=("hall",), resource_class_kwargs={"side": 2})
"#,
    )]);
    assert_eq!(
        answer(op(&found, "GET", "/shelf"), 200)["properties"],
        json!({"room": {"type": "string"}, "side": {"type": "integer"}})
    );
}

/// The document of Litestar shows its own answer for raises=[...], and the
/// status of the decorator.
#[test]
fn litestar_documents_what_is_raised() {
    let found = read(&[(
        "app.py",
        r#"
from litestar import Litestar, Request, Response, get, post
from litestar.exceptions import NotFoundException
from litestar.response import Redirect

@post("/nests", raises=[NotFoundException])
async def add() -> dict[str, int]:
    return {"id": 1}

@get("/before", status_code=301)
async def before() -> Redirect:
    return Redirect(path="/")

def lost(_: Request, exc: NotFoundException) -> Response[dict[str, str]]:
    return Response({"why": "lost"}, status_code=404)

app = Litestar([add, before], exception_handlers={NotFoundException: lost})
"#,
    )]);
    let fields = &answer(op(&found, "POST", "/nests"), 404)["properties"];
    assert_eq!(fields["detail"], json!({"type": "string"}));
    assert!(fields.get("why").is_none());
    assert!(statuses(op(&found, "GET", "/before")).contains(&Some(301)));
}

/// An untyped part of the request has the type of the field that takes it.
#[test]
fn fields_of_a_dataclass_have_their_type() {
    let found = read(&[(
        "server.py",
        r#"
from dataclasses import dataclass
from sanic import Sanic, json

app = Sanic("kites")

@dataclass
class Kite:
    id: int
    name: str
    span: float = 1.0

@app.post("/kites")
async def add(request):
    body = request.json
    kite = Kite(2, body["name"], span=body["span"])
    return json({"id": kite.id, "name": kite.name, "span": kite.span}, status=201)
"#,
    )]);
    assert_eq!(
        answer(op(&found, "POST", "/kites"), 201)["properties"],
        json!({"id": {"type": "integer"}, "name": {"type": "string"}, "span": {"type": "number"}})
    );
}
