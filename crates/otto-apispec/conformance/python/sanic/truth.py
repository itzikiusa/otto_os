"""Prints the routes of the router and serves the application."""
import os
import re

from truth_paths import plain

from kennel.server import app


@app.before_server_start
async def listing(app, loop):
    with open("routes.tsv", "w") as out:
        for route in app.router.routes:
            path = plain("/" + route.path)
            hosts = [h for h in [route.requirements.get("host")] if h] or [""]
            for host in hosts:
                for method in sorted(route.methods):
                    kind = "websocket" if route.extra.websocket else ""
                    if route.extra.static:
                        kind = "static" if "<" in path and method == "GET" else "implicit" if method == "HEAD" else ""
                    out.write(f"{method}\t{path}\t{kind}\t{host}\n")


app.run(host="127.0.0.1", port=int(os.environ["PORT"]), single_process=True, access_log=False, motd=False)
