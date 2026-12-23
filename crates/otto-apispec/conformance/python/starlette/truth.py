"""Prints the routing table and serves the application."""
import os

import uvicorn
from starlette.endpoints import HTTPEndpoint
from starlette.routing import Host, Mount, Route, WebSocketRoute
from starlette.staticfiles import StaticFiles

from balloons.main import app


def rows(routes, prefix="", host=""):
    for r in routes:
        if isinstance(r, Mount):
            if isinstance(getattr(r, "_base_app", r.app), StaticFiles):
                yield "GET", prefix + r.path + "/{path:path}", "static", host
            else:
                yield from rows(r.routes, prefix + r.path, host)
        elif isinstance(r, Host):
            yield from rows(r.routes, prefix, r.host.replace("{region}", "north"))
        elif isinstance(r, WebSocketRoute):
            yield "GET", prefix + r.path, "websocket", host
        elif isinstance(r, Route):
            methods = r.methods
            if methods is None and isinstance(r.endpoint, type) and issubclass(r.endpoint, HTTPEndpoint):
                methods = {m for m in ("GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS") if hasattr(r.endpoint, m.lower())}
            for method in sorted(methods or {"ANY"}):
                yield method, prefix + r.path, "implicit" if method == "HEAD" and "GET" in methods else "", host


with open("routes.tsv", "w") as out:
    for row in rows(app.routes):
        out.write("\t".join(row) + "\n")
uvicorn.run(app, host="127.0.0.1", port=int(os.environ["PORT"]), log_level="warning")
