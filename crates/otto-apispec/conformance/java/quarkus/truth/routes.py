"""Fetches the OpenAPI document of the running application and lists its routes for routes_to_truth.py."""
import json
import os
import urllib.request

doc = json.load(urllib.request.urlopen(f"http://127.0.0.1:{os.environ['PORT']}/q/openapi?format=json"))
# The document writes reactive routes below the REST path. The router (router.txt) has them directly
# below the HTTP root, and only there they answer.
for line in open("router.txt"):
    methods, path, _ = line.rstrip("\n").split("\t")
    path = "/".join("{" + p[1:] + "}" if p.startswith(":") else p for p in path.split("/"))
    if "/tram/api" + path in doc["paths"]:
        doc["paths"]["/tram" + path] = doc["paths"].pop("/tram/api" + path)
rows = [(m.upper(), p) for p, item in doc["paths"].items() for m in item if m != "parameters"]
json.dump(doc, open("openapi.json", "w"))
open("routes.tsv", "w").writelines("\t".join(r) + "\n" for r in rows)
