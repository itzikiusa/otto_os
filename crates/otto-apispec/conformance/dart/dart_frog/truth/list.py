"""One handler takes every method, so the running program says which ones it answers."""
import http.client
import json
import os
import re

METHODS = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"]
rows = []
for path in json.load(open("endpoints.json")):
    path = re.sub(r"\[\.\.\.(\w+)\]|<(\w+)\|[^>]*>", lambda m: "{%s...}" % (m[1] or m[2]), path)
    path = re.sub(r"\[(\w+)\]|<(\w+)>", lambda m: "{%s}" % (m[1] or m[2]), path)
    if path == "/live":
        rows.append("GET\t/live\twebsocket")
        continue
    answered = []
    for method in METHODS:
        conn = http.client.HTTPConnection("127.0.0.1", int(os.environ["PORT"]), timeout=15)
        conn.request(method, re.sub(r"\{\w+(\.\.\.)?\}", "7", path), headers={"Authorization": os.environ["LOGIN"]})
        if conn.getresponse().status not in (404, 405):
            answered.append(method)
        conn.close()
    if len(answered) == len(METHODS):
        answered = ["ANY"]
    rows += [f"{method}\t{path}" for method in answered]
rows += ["POST\t/from-env/hook", "GET\t/{path...}\timplicit"]
open("routes.tsv", "w").write("\n".join(rows) + "\n")
