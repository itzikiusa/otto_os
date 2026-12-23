"""Fetches the document of the running application and mends two things that its generator loses:
headers (Generator.cpp fills a list that it never prints) and the open end of "/files/*"."""
import json
import os
import urllib.request

doc = json.load(urllib.request.urlopen(f"http://127.0.0.1:{os.environ['PORT']}/api-docs/oas-3.0.0.json"))
doc["paths"] = {path: item for path, item in doc["paths"].items() if "*" not in path}
for line in open("headers.tsv"):
    method, path, name, required = line.rstrip("\n").split("\t")
    params = doc["paths"][path][method.lower()].setdefault("parameters", [])
    params.append({"name": name, "in": "header", "required": required == "1", "schema": {"type": "string"}})
json.dump(doc, open("openapi.json", "w"))
