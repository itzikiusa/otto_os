"""Fetches the OpenAPI document of the running application and lists its routes for routes_to_truth.py."""
import json
import os
import urllib.request

doc = json.load(urllib.request.urlopen(f"http://127.0.0.1:{os.environ['PORT']}/openapi?format=json"))
rows = [(m.upper(), p) for p, item in doc["paths"].items() for m in item if m != "parameters"]
json.dump(doc, open("openapi.json", "w"))
open("routes.tsv", "w").writelines("\t".join(r) + "\n" for r in rows)
