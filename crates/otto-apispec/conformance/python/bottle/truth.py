"""Prints the routes and serves the application."""
import os
import re
from socketserver import ThreadingMixIn
from wsgiref.simple_server import WSGIServer, make_server

from kiosk import app


class Server(ThreadingMixIn, WSGIServer):
    daemon_threads = True


def plain(rule):
    """:name of the old syntax, and patterns inside a placeholder."""
    rule = re.sub(r"(?<![<\w]):(\w+)(?:#.*?#)?", r"<\1>", rule)
    out, at = "", 0
    for found in re.finditer(r"<(\w*)(?::(\w+)(:(?:\\.|[^\\>])+)?)?>", rule):
        name, kind, more = found.groups()
        out += rule[at:found.start()] + (f"<{name}:{kind}>" if kind in ("int", "float", "path") else f"<{name}>")
        at = found.end()
    return out + rule[at:]


with open("routes.tsv", "w") as out:
    for route in app.routes:
        path = plain(route.rule)
        static = route.callback.__name__ in ("downloads", "public_file")
        out.write(f"{route.method}\t{path}\t{'static' if static else ''}\n")
make_server("127.0.0.1", int(os.environ["PORT"]), app, server_class=Server).serve_forever()
