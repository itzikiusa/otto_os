//! Route modules that a program finds by itself: in the folders of a package,
//! by the names of files, or among the members of a module.

use super::cases::check;

#[test]
fn fastapi_routers_found_with_pkgutil() {
    check(
        &[
            ("requirements.txt", r#"fastapi"#),
            ("app/__init__.py", r#""#),
            (
                "app/main.py",
                r#"from fastapi import FastAPI
from fastapi.routing import APIRoute
from app.api import *
from app.reg import load_all, CONFIG
async def x(): return 1
app = FastAPI(routes=[APIRoute("/first", x, methods=["GET"])])
app.include_router(api, **CONFIG)
app.router.include_router(extra)
load_all(app)
extra.add_api_route("/after", x)
v2 = FastAPI()
v2.include_router(api)
app.mount("/v2", v2)
@app.exception_handler(404)
def e(r, x): ...
"#,
            ),
            (
                "app/api.py",
                r#"from fastapi import APIRouter
api = APIRouter()
extra = APIRouter()
__all__ = ["api", "extra"]
class Ctl:
    @staticmethod
    @api.get("/ctl")
    def g(): return 1
@extra.delete("/ex")
def d(): return 1
"#,
            ),
            (
                "app/reg.py",
                r#"import pkgutil, importlib
import app.features as pkg
CONFIG = dict(prefix="/v1", tags=["x"])
def load_all(app):
    for m in pkgutil.walk_packages(pkg.__path__, pkg.__name__ + "."):
        mod = importlib.import_module(m.name)
        for v in vars(mod).values():
            if type(v).__name__ == "APIRouter":
                app.include_router(v)
"#,
            ),
            ("app/features/__init__.py", r#""#),
            (
                "app/features/f.py",
                r#"from fastapi import APIRouter
r = APIRouter(prefix="/f")
@r.patch("/{a}/{b}")
def p(a, b): return 1
"#,
            ),
        ],
        &[
            "DELETE /ex",
            "GET /first",
            "GET /v1/ctl",
            "GET /v2/ctl",
            "PATCH /f/{a}/{b}",
        ],
    );
}

#[test]
fn flask_blueprints_in_packages_of_a_package() {
    check(
        &[
            ("requirements.txt", r#"flask"#),
            (
                "app/__init__.py",
                r#"from flask import Flask, Blueprint
import pkgutil, importlib
from app import bps
app = Flask(__name__, static_folder=None)
for info in pkgutil.walk_packages(bps.__path__, prefix="app.bps."):
    if info.ispkg: continue
    mod = importlib.import_module(info.name)
    for attr in dir(mod):
        obj = getattr(mod, attr)
        if isinstance(obj, Blueprint):
            app.register_blueprint(obj)
"#,
            ),
            ("app/bps/__init__.py", r#""#),
            ("app/bps/deep/__init__.py", r#""#),
            (
                "app/bps/deep/x.py",
                r#"from flask import Blueprint
b = Blueprint("x", __name__, url_prefix="/x")
@b.get("/")
def i(): return ""
"#,
            ),
            (
                "app/bps/y.py",
                r#"from flask import Blueprint
b = Blueprint("y", __name__)
@b.get("/y")
def i(): return ""
"#,
            ),
        ],
        &["GET /x/", "GET /y"],
    );
}

#[test]
fn flask_blueprints_listed_with_os() {
    check(
        &[
            ("requirements.txt", r#"flask"#),
            (
                "app/__init__.py",
                r#"import os, glob, importlib, sys
from pathlib import Path
from flask import Flask
def create_app():
    app = Flask(__name__, static_folder=None)
    for f in os.listdir(os.path.join(os.path.dirname(__file__), "routes")):
        if f.endswith(".py") and not f.startswith("_"):
            app.register_blueprint(importlib.import_module("app.routes." + f[:-3]).bp)
    return app
"#,
            ),
            (
                "wsgi.py",
                r#"from app import create_app
app = create_app()
"#,
            ),
            ("app/routes/__init__.py", r#""#),
            (
                "app/routes/a.py",
                r#"from flask import Blueprint
bp = Blueprint("a", __name__)
@bp.route("/a")
def i(): return ""
"#,
            ),
            (
                "app/routes/b.py",
                r#"from flask import Blueprint
bp = Blueprint("b", __name__)
@bp.route("/b")
def i(): return ""
"#,
            ),
        ],
        &["GET /a", "GET /b"],
    );
}

#[test]
fn flask_blueprints_found_with_glob() {
    check(
        &[
            ("requirements.txt", r#"flask"#),
            (
                "app/__init__.py",
                r#"import os, glob, importlib, sys
from pathlib import Path
from flask import Flask
def create_app():
    app = Flask(__name__, static_folder=None)
    for p in glob.glob(os.path.dirname(__file__) + "/routes/*.py"):
        name = os.path.basename(p)[:-3]
        if name == "__init__": continue
        m = importlib.import_module(f"app.routes.{name}")
        app.register_blueprint(m.bp)
    return app
"#,
            ),
            (
                "wsgi.py",
                r#"from app import create_app
app = create_app()
"#,
            ),
            ("app/routes/__init__.py", r#""#),
            (
                "app/routes/a.py",
                r#"from flask import Blueprint
bp = Blueprint("a", __name__)
@bp.route("/a")
def i(): return ""
"#,
            ),
            (
                "app/routes/b.py",
                r#"from flask import Blueprint
bp = Blueprint("b", __name__)
@bp.route("/b")
def i(): return ""
"#,
            ),
        ],
        &["GET /a", "GET /b"],
    );
}

#[test]
fn flask_blueprints_found_with_pathlib() {
    check(
        &[
            ("requirements.txt", r#"flask"#),
            (
                "app/__init__.py",
                r#"import os, glob, importlib, sys
from pathlib import Path
from flask import Flask
def create_app():
    app = Flask(__name__, static_folder=None)
    for p in sorted((Path(__file__).parent / "routes").glob("*.py")):
        if p.stem.startswith("__"): continue
        m = importlib.import_module(f".routes.{p.stem}", __package__)
        app.register_blueprint(getattr(m, "bp"))
    return app
"#,
            ),
            (
                "wsgi.py",
                r#"from app import create_app
app = create_app()
"#,
            ),
            ("app/routes/__init__.py", r#""#),
            (
                "app/routes/a.py",
                r#"from flask import Blueprint
bp = Blueprint("a", __name__)
@bp.route("/a")
def i(): return ""
"#,
            ),
            (
                "app/routes/b.py",
                r#"from flask import Blueprint
bp = Blueprint("b", __name__)
@bp.route("/b")
def i(): return ""
"#,
            ),
        ],
        &["GET /a", "GET /b"],
    );
}

#[test]
fn flask_blueprints_loaded_from_their_files() {
    check(
        &[
            ("requirements.txt", r#"flask"#),
            (
                "app/__init__.py",
                r#"import os, glob, importlib, sys
from pathlib import Path
from flask import Flask
def create_app():
    app = Flask(__name__, static_folder=None)
    for p in Path(__file__).resolve().parent.joinpath("routes").iterdir():
        if p.suffix == ".py" and p.name != "__init__.py":
            spec = importlib.util.spec_from_file_location(p.stem, p)
            m = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(m)
            app.register_blueprint(m.bp)
    return app
"#,
            ),
            (
                "wsgi.py",
                r#"from app import create_app
app = create_app()
"#,
            ),
            ("app/routes/__init__.py", r#""#),
            (
                "app/routes/a.py",
                r#"from flask import Blueprint
bp = Blueprint("a", __name__)
@bp.route("/a")
def i(): return ""
"#,
            ),
            (
                "app/routes/b.py",
                r#"from flask import Blueprint
bp = Blueprint("b", __name__)
@bp.route("/b")
def i(): return ""
"#,
            ),
        ],
        &["GET /a", "GET /b"],
    );
}

#[test]
fn flask_blueprints_found_by_a_walk() {
    check(
        &[
            ("requirements.txt", r#"flask"#),
            (
                "app/__init__.py",
                r#"import os, glob, importlib, sys
from pathlib import Path
from flask import Flask
def create_app():
    app = Flask(__name__, static_folder=None)
    base = os.path.join(app.root_path, "routes")
    for root, dirs, files in os.walk(base):
        for f in files:
            if f.endswith(".py") and "__" not in f:
                rel = os.path.relpath(os.path.join(root, f), app.root_path)
                mod = rel.replace(os.sep, ".")[:-3]
                app.register_blueprint(importlib.import_module("app." + mod).bp)
    return app
"#,
            ),
            (
                "wsgi.py",
                r#"from app import create_app
app = create_app()
"#,
            ),
            ("app/routes/__init__.py", r#""#),
            (
                "app/routes/a.py",
                r#"from flask import Blueprint
bp = Blueprint("a", __name__)
@bp.route("/a")
def i(): return ""
"#,
            ),
            (
                "app/routes/b.py",
                r#"from flask import Blueprint
bp = Blueprint("b", __name__)
@bp.route("/b")
def i(): return ""
"#,
            ),
        ],
        &["GET /a", "GET /b"],
    );
}

#[test]
fn fastapi_two_services_with_the_same_names() {
    check(
        &[
            (
                "pyproject.toml",
                r#"[tool.poetry.dependencies]
fastapi="*"
"#,
            ),
            (
                "services/a/main.py",
                r#"from fastapi import FastAPI
from routers import r
app = FastAPI()
app.include_router(r.router, prefix="/a")
"#,
            ),
            ("services/a/routers/__init__.py", r#""#),
            (
                "services/a/routers/r.py",
                r#"from fastapi import APIRouter
router = APIRouter()
@router.get("/x")
def x(): return 1
"#,
            ),
            (
                "services/b/main.py",
                r#"from fastapi import FastAPI
from routers import r
app = FastAPI()
app.include_router(r.router, prefix="/b")
"#,
            ),
            ("services/b/routers/__init__.py", r#""#),
            (
                "services/b/routers/r.py",
                r#"from fastapi import APIRouter
router = APIRouter()
@router.get("/y")
def y(): return 1
"#,
            ),
        ],
        &["GET /a/x", "GET /b/y"],
    );
}

#[test]
fn fastapi_methods_with_a_mark() {
    check(
        &[
            ("requirements.txt", r#"fastapi"#),
            (
                "main.py",
                r#"from fastapi import FastAPI
from typing import Callable
class Api:
    def __init__(self, app: FastAPI):
        self.app = app
        self.bind("/one", self.one, ["GET"])
        for name in dir(self):
            fn = getattr(self, name)
            if hasattr(fn, "_route"):
                path, method = fn._route
                app.add_api_route(path, fn, methods=[method])
    def bind(self, path: str, fn: Callable, methods: list[str], **kw):
        return self.app.add_api_route(path, fn, methods=methods, **kw)
    def one(self): return 1
    def two(self): return 1
    two._route = ("/two", "POST")
app = FastAPI()
Api(app)
"#,
            ),
        ],
        &["GET /one", "POST /two"],
    );
}

#[test]
fn sanic_groups_below_a_prefix() {
    check(
        &[
            ("requirements.txt", r#"sanic"#),
            (
                "server.py",
                r#"from sanic import Sanic, Blueprint
from sanic.response import json
from bps import group
from textwrap import dedent
def make():
    app = Sanic("x")
    app.config.FALLBACK_ERROR_FORMAT = "json"
    app.blueprint(group, url_prefix="/top")
    app.blueprint([b1])
    app.add_websocket_route(ws, "/ws")
    return app
b1 = Blueprint("b1", url_prefix="b1")
@b1.route("/r", methods={"POST", "PUT"}, name="r")
async def r(q): return json({})
@b1.get("/f/<n:str>/<p:path>", strict_slashes=False)
async def f(q, n, p): return json({})
async def ws(q, w): ...
if __name__ == "__main__":
    make().run(port=1)
"#,
            ),
            (
                "bps/__init__.py",
                r#"from sanic import Blueprint
from .i import bp as i
group = Blueprint.group(i, version=2)
"#,
            ),
            (
                "bps/i.py",
                r#"from sanic import Blueprint
bp = Blueprint("i")
@bp.delete("/i")
async def d(q): ...
"#,
            ),
        ],
        &[
            "DELETE /v2/top/i",
            "GET /b1/f/{n}/{p}",
            "POST /b1/r",
            "PUT /b1/r",
        ],
    );
}
