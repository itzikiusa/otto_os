"""Prints what the application gave its router and serves it."""
import os
from socketserver import ThreadingMixIn
from wsgiref.simple_server import WSGIServer, make_server

from ferry.routing import TableRouter


class Server(ThreadingMixIn, WSGIServer):
    daemon_threads = True


seen = []
add_route = TableRouter.add_route


def remember(self, uri_template, resource, **kwargs):
    add_route(self, uri_template, resource, **kwargs)
    seen.extend((method, uri_template) for method in self._rows[-1][3])


TableRouter.add_route = remember

from ferry.app import application  # noqa: E402

with open("routes.tsv", "w") as out:
    for method, path in seen:
        out.write(f"{method}\t{path}\n")
make_server("127.0.0.1", int(os.environ["PORT"]), application, server_class=Server).serve_forever()
