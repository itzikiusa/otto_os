"""Prints the routes and views the application was put together from and serves it."""
import os
import re
from socketserver import ThreadingMixIn
from wsgiref.simple_server import WSGIServer, make_server

from pyramid.interfaces import IExceptionResponse

from museum import main


class Server(ThreadingMixIn, WSGIServer):
    daemon_threads = True


def plain(pattern):
    out, at = "", 0
    pattern = "/" + pattern.lstrip("/")
    if "{" not in pattern:
        pattern = re.sub(r":([_a-zA-Z]\w*)", r"{\1}", pattern)  # the older spelling
    while at < len(pattern):
        if pattern[at] == "{":
            depth, end = 0, at
            while True:
                depth += {"{": 1, "}": -1}.get(pattern[end], 0)
                end += 1
                if depth == 0:
                    break
            out += "{" + re.match(r"\w+", pattern[at + 1:end])[0] + "}"
            at = end
        else:
            out += pattern[at]
            at += 1
    return re.sub(r"\*(\w+)$", r"{\1:path}", out)


app = main({})
found = app.registry.introspector
routes = {i["introspectable"]["name"]: i["introspectable"] for i in found.get_category("routes")}
rows = set()
for item in found.get_category("views"):
    view = item["introspectable"]
    route = routes.get(view["route_name"])
    context = view["context"]
    if view["exception_only"] or isinstance(context, type) and issubclass(context, Exception) or context is IExceptionResponse:
        continue
    if route is None and view["route_name"]:
        continue
    pattern = plain(route["pattern"]) if route else "/" + view["name"]
    static = route is not None and "static" in type(view["callable"]).__name__.lower()
    allowed = route and route["request_methods"]
    methods = view["request_methods"] or allowed or ("ANY",)
    methods = [methods] if isinstance(methods, str) else methods
    for method in methods:
        if allowed and method != "ANY" and method not in allowed:
            continue
        rows.add(("GET" if static else method, pattern, "static" if static else "implicit" if method == "HEAD" and "GET" in methods else ""))
with open("routes.tsv", "w") as out:
    for row in sorted(rows):
        out.write("\t".join(row) + "\n")
make_server("127.0.0.1", int(os.environ["PORT"]), app, server_class=Server).serve_forever()
