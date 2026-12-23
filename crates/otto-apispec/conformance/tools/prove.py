#!/usr/bin/env python3
"""usage: prove.py TRUTH.json BASEURL

For frameworks that cannot list their routes: the list was written by hand, so the running program has to
confirm it. Every listed route must answer, and a method that is not listed for a path must be refused."""
import http.client
import json
import os
import re
import sys
import urllib.parse

METHODS = ["GET", "POST", "PUT", "PATCH", "DELETE"]
truth = json.load(open(sys.argv[1]))
base = urllib.parse.urlsplit(sys.argv[2])
calls = json.load(open("truth_calls.json")) if os.path.exists("truth_calls.json") else {}
login = {"Authorization": os.environ["LOGIN"]} if os.environ.get("LOGIN") else {}
if os.environ.get("ACCEPT"):
    login["Accept"] = os.environ["ACCEPT"]
known = truth["operations"] + truth["runtime_only"] + truth["implicit"]


def status(method, path):
    conn = http.client.HTTPConnection(base.hostname, base.port, timeout=15)
    try:
        conn.request(method, path, headers=login)
        return conn.getresponse().status
    finally:
        conn.close()


def fits(path, concrete):
    """Another listed path may answer for this one: /a/{x} also takes /a/b."""
    wild = {p["name"] for o in known if o["path"] == path for p in o["parameters"] if p.get("wildcard")}
    parts = re.split(r"\{([^{}]+)\}", path)
    pattern = "".join(re.escape(p) if i % 2 == 0 else (".*" if p in wild else "[^/]+") for i, p in enumerate(parts))
    return re.fullmatch(pattern, concrete)


wrong = []
for path in sorted({o["path"] for o in truth["operations"]}):
    values = {}
    for key, call in calls.items():
        if key.split(" ", 1)[1] == path:
            values.update(call.get("path", {}))
    concrete = re.sub(r"\{([^{}]+)\}", lambda m: str(values.get(m[1], "7")), path)
    own = {o["method"] for o in known if o["path"] == path}
    listed = {o["method"] for o in known if fits(o["path"], concrete)}
    for method in METHODS:
        got = status(method, concrete)
        refused = got in (404, 405, 501)
        if refused and own & {method, "ANY"} or not refused and not listed & {method, "ANY"}:
            wrong.append(f"{method} {path} answers {got}")
if wrong:
    sys.exit("the hand-written list is wrong:\n" + "\n".join(wrong))
print(f"{len(truth['operations'])} routes confirmed, all other methods refused")
