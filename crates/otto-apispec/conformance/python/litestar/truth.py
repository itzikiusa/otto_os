"""Writes the OpenAPI document and the routes and serves the application."""
import json
import os

import uvicorn
from litestar.routes import ASGIRoute, HTTPRoute, WebSocketRoute

from aquarium.app import app

json.dump(json.loads(json.dumps(app.openapi_schema.to_schema(), default=str)), open("openapi.json", "w"))
docs = app.openapi_config.get_path() if hasattr(app.openapi_config, "get_path") else "/schema"
with open("routes.tsv", "w") as out:
    for route in app.routes:
        path = route.path_format if "{" in route.path_format else route.path
        path = route.path
        own = path == docs or path.startswith(docs + "/")
        if isinstance(route, WebSocketRoute):
            out.write(f"GET\t{path}\twebsocket\n")
        elif isinstance(route, ASGIRoute):
            out.write(f"ANY\t{path}\t\n")
        elif isinstance(route, HTTPRoute):
            by_method = {}
            for handler in route.route_handlers:
                for method in handler.http_methods:
                    by_method[str(getattr(method, "value", method))] = handler
            for method, handler in sorted(by_method.items()):
                static = "static_files" in (handler.handler_name or "") or "file_path" in path and "create_static" in repr(handler.fn)
                auto = method == "OPTIONS" and handler.handler_name.startswith("options_handler") or method == "HEAD" and "GET" in by_method
                kind = "implicit" if own or auto else "static" if static else ""
                out.write(f"{method}\t{path}\t{kind}\n")
uvicorn.run(app, host="127.0.0.1", port=int(os.environ["PORT"]), log_level="warning")
