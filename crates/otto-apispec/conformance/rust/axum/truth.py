"""Reads the router that axum printed (router.txt) into routes.tsv, then calls every route."""
import re
import subprocess
import sys

text = open("router.txt").read().split("fallback_router")[0]
table, paths = text.split("node: Node", 1)
paths = dict(re.findall(r'RouteId\((\d+)\): "([^"]*)"', paths))
rows = []
for number, body in re.findall(r"RouteId\((\d+)\): (Route\(|MethodRouter\(.*?allow_header: \w+)", table):
    path = paths[number]
    if body.startswith("Route("):
        # nest_service("/assets") also takes "/assets" and "/assets/".
        kind = "implicit" if path in ("/assets", "/assets/") else "static"
        rows.append(("GET", path, kind))
        continue
    methods = [m.upper() for m, v in re.findall(r"(\w+): (BoxedHandler|Route|None)", body.split("fallback:")[0]) if v != "None"]
    for m in methods or ["ANY"]:
        rows.append((m, path, "websocket" if path == "/live" else ""))
open("routes.tsv", "w").writelines("\t".join(r) + "\n" for r in rows)
version = re.search(r'name = "axum"\nversion = "([^"]+)"', open("Cargo.lock").read())[1]
sys.exit(subprocess.call([sys.executable, "routes_to_truth.py", "routes.tsv", "truth.json", "Axum", version,
                          "Debug output of the finished axum::Router (its path table with methods); every route called",
                          "--base", "http://127.0.0.1:" + sys.argv[1]]))
