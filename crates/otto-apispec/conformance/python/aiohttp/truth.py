"""Prints the resources and serves the application."""
import os

from aiohttp import hdrs, web
from aiohttp.web_urldispatcher import PrefixedSubAppResource, StaticResource

from ferry.app import make_app


def rows(app, host=""):
    for resource in app.router.resources():
        if isinstance(resource, PrefixedSubAppResource):
            info = resource.get_info()
            yield from rows(info["app"], info["rule"].canonical if "rule" in info else host)
        elif isinstance(resource, StaticResource):
            yield "GET", resource.canonical + "/{path:.*}", "static", host
        else:
            routes = list(resource)
            for route in routes:
                if isinstance(route.handler, type) and issubclass(route.handler, web.View):
                    methods = [m for m in sorted(hdrs.METH_ALL) if hasattr(route.handler, m.lower())]
                else:
                    methods = ["ANY" if route.method == "*" else route.method]
                for method in methods:
                    twin = method == "HEAD" and any(r.method == "GET" and r.handler is route.handler for r in routes)
                    kind = "websocket" if route.handler.__name__ == "live" else "implicit" if twin else ""
                    yield method, resource.canonical, kind, host


async def app():
    made = make_app()
    with open("routes.tsv", "w") as out:
        for row in rows(made):
            out.write("\t".join(row) + "\n")
    return made


web.run_app(app(), host="127.0.0.1", port=int(os.environ["PORT"]), print=None)
