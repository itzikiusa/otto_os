import os
import re
from pathlib import Path

import falcon
import falcon.asgi

from .converters import SeasonConverter
from .pickers import PickerResource, add_picker_routes
from .resources import (
    BatchResource,
    CompareResource,
    EchoResource,
    HealthResource,
    HookResource,
    LiveResource,
    PressResource,
    SessionResource,
    TreeResource,
)

API = "/api"
V1 = f"{API}/v1"
PUBLIC = Path(__file__).resolve().parent.parent / "public"


class TraceMiddleware:
    async def process_response(self, req, resp, resource, req_succeeded):
        resp.set_header("X-App", "orchardist")


async def forward(req, resp, service):
    resp.media = {"service": service, "method": req.method}


async def on_value_error(req, resp, ex, params):
    raise falcon.HTTPBadRequest(title="bad value")


def create_app():
    app = falcon.asgi.App(middleware=[TraceMiddleware()])
    app.router_options.converters["season"] = SeasonConverter
    app.add_error_handler(ValueError, on_value_error)

    trees = TreeResource()
    app.add_route("/", HealthResource("Orchard"))
    app.add_route("/healthz", HealthResource())
    app.add_route(V1 + "/trees", trees)
    app.add_route(V1 + "/trees/{tree_id:int}", trees, suffix="item")
    app.add_route(f"{V1}/trees/{{tree_id:int}}/photo", trees, suffix="photo")
    app.add_route("/batches/{batch_id:uuid}", BatchResource())
    app.add_route("/repos/{org}/{repo}/compare/{usr0}:{branch0}...{usr1}:{branch1}", CompareResource())
    app.add_route("/teams/{team:int(8)}", EchoResource())
    app.add_route('/logs/{day:dt("%Y-%m-%d")}', EchoResource())
    app.add_route("/weights/{kilos:float(min=0.5)}", EchoResource())
    app.add_route('/rows/{row:re("[a-z]+")}', EchoResource())
    app.add_route("/documents/{rest:path}", EchoResource())
    app.add_route("/seasons/{season:season}", EchoResource())
    app.add_route("/session", SessionResource())
    app.add_route("/press", PressResource())
    app.add_route("/live", LiveResource())
    app.add_route(os.environ["APP_HOOK_PATH"], HookResource())
    app.add_route(os.getenv("FEED_PATH", "/feed.xml"), HealthResource())
    for name in ("apples", "pears"):
        app.add_route(f"/fruits/{name}", HealthResource(name))
    add_picker_routes(app, prefix="/pickers")
    app.add_sink(forward, prefix=re.compile(r"/forward/(?P<service>[a-z0-9]+)"))
    app.add_static_route("/downloads", str(PUBLIC))
    return app


app = create_app()
