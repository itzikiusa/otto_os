"""Joins the views the application was put together from with the place of their context in the tree, and serves it."""
import os
import re
from socketserver import ThreadingMixIn
from wsgiref.simple_server import WSGIServer, make_server

from pyramid.traversal import traverse

from archive import main
from archive import resources as r


class Server(ThreadingMixIn, WSGIServer):
    daemon_threads = True


# Where each kind of resource stands. The lookup below confirms it, one step at a time.
TREE = {
    r.Root: "", r.People: "/people", r.Boxes: "/boxes", r.Box: "/boxes/{box_id}",
    r.Letters: "/boxes/{box_id}/letters", r.Letter: "/boxes/{box_id}/letters/{letter_id}",
}
SHELF = {r.Shelf: "", r.Slot: "/{slot}"}
for kind, path in TREE.items():
    found = traverse(r.Root(None), re.sub(r"\{\w+\}", "7", path) or "/")
    assert type(found["context"]) is kind and not found["view_name"], (kind, found)

app = main({})
inside = app.registry.introspector
routes = {i["introspectable"]["name"]: i["introspectable"]["pattern"] for i in inside.get_category("routes")}
with open("routes.tsv", "w") as out:
    for item in inside.get_category("views"):
        view = item["introspectable"]
        context, route = view["context"], view["route_name"]
        if view["exception_only"] or isinstance(context, type) and issubclass(context, Exception):
            continue
        name = "/" + view["name"] if view["name"] else ""
        if not route:
            path = TREE.get(context)
        elif "*traverse" in routes[route]:
            below = SHELF[context] + name
            path, name = routes[route].replace("/*traverse", below or "/"), ""
        else:
            path = routes[route]
        if path is None:
            continue
        methods = view["request_methods"] or ("ANY",)
        for method in [methods] if isinstance(methods, str) else methods:
            kind = "implicit" if method == "HEAD" and "GET" in methods else ""
            out.write(f"{method}\t{path + name or '/'}\t{kind}\n")
make_server("127.0.0.1", int(os.environ["PORT"]), app, server_class=Server).serve_forever()
