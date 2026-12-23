"""Asks FastAPI for its OpenAPI documents and its route table."""
import json
import re
import subprocess
import sys

import fastapi
from fastapi.routing import APIRoute
from fastapi.testclient import TestClient
from starlette.routing import Mount, Route

from shop.main import app

HOW = "app.openapi() of the application and of every mounted application, plus the route table for routes left out of the schema; every route called"


def table(routes, prefix=""):
    for r in routes:
        if isinstance(r, Mount):
            if hasattr(r.app, "openapi"):
                yield from table(r.app.routes, prefix + r.path)
            else:
                yield {"method": "GET", "path": prefix + r.path + "/{path}", "kind": "static",
                       "parameters": [{"name": "path", "in": "path", "required": True, "wildcard": True, "unnamed": True}]}
        elif isinstance(r, Route) or hasattr(r, "methods"):
            path = re.sub(r":\w+}", "}", prefix + r.path)
            for m in sorted(r.methods):
                yield {"method": m, "path": path, "raw_path": prefix + r.path, "own": not isinstance(r, APIRoute)}
        elif hasattr(r, "effective_route_contexts"):
            for c in r.effective_route_contexts():
                if not isinstance(c.original_route, APIRoute):
                    continue
                for m in sorted(c.methods):
                    yield {"method": m, "path": re.sub(r":\w+}", "}", prefix + c.path), "raw_path": prefix + c.path}


doc = app.openapi()
sub = next(r for r in app.routes if isinstance(r, Mount) and hasattr(r.app, "openapi"))
inner = sub.app.openapi()
for path, item in inner["paths"].items():
    doc["paths"][sub.path + path] = item
doc["components"]["schemas"].update(inner["components"]["schemas"])
extra = {"operations": [], "implicit": []}
for row in table(app.routes):
    extra["implicit" if row.pop("own", False) else "operations"].append(row)
with TestClient(app, raise_server_exceptions=False, follow_redirects=False) as client:
    for row in extra["operations"] + extra["implicit"]:
        path = re.sub(r"\{\w+\}", "7", row["path"])
        body = {"json": {}} if row["method"] in ("POST", "PUT", "PATCH") else {}
        first = client.request(row["method"], path, **body)
        login = client.request(row["method"], path, headers={"authorization": "Bearer letmein", "x-garden-key": "letmein"}, **body)
        row["status_without_login"], row["status_with_login"] = first.status_code, login.status_code
        row["content_type"] = login.headers.get("content-type")
json.dump(doc, open("openapi.json", "w"))
json.dump(extra, open("extra.json", "w"))
subprocess.check_call([sys.executable, "openapi_to_truth.py", "openapi.json", "truth.json", "FastAPI", fastapi.__version__, HOW, "--extra", "extra.json"])
