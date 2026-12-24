"""Prints what falcon.inspect lists and serves the application."""
import os
import re

import uvicorn
from falcon import inspect

from orchardist.app import app

with open("routes.tsv", "w") as out:
    for route in inspect.inspect_routes(app):
        for method in route.methods:
            if method.internal and method.method != "OPTIONS":
                continue  # an answer 405
            kind = "implicit" if method.internal else "websocket" if method.method == "WEBSOCKET" else ""
            out.write(f"{'GET' if kind == 'websocket' else method.method}\t{route.path}\t{kind}\n")
    for sink in inspect.inspect_sinks(app):
        out.write("ANY\t" + re.sub(r"\(\?P<(\w+)>[^)]*\)", r"{\1}", sink.prefix) + "\t\n")
    for static in inspect.inspect_static_routes(app):
        out.write(f"GET\t{static.prefix.rstrip('/')}/{{path:path}}\tstatic\n")
uvicorn.run(app, host="127.0.0.1", port=int(os.environ["PORT"]), log_level="warning")
