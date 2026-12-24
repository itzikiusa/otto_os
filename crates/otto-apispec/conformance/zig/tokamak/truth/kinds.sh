#!/bin/sh
# Called while the server runs, with the port. The document of tokamak says "string" for an enum
# (src/schema.zig), so the names are taken from the calls: a value the program refuses is not in the list.
set -eu
for kind in hand power paper; do
  status=$(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'Authorization: Bearer letmein' -H 'Content-Type: application/json' \
    -d "{\"id\": 7, \"name\": \"x\", \"kind\": \"$kind\", \"threads\": []}" "http://127.0.0.1:$1/api/v1/looms")
  echo "$kind $status"
done > kinds.txt
python3 - <<'E'
import json
status = dict(line.split() for line in open("kinds.txt"))
names = [name for name, code in status.items() if code < "300"]
assert names == ["hand", "power"] and status["paper"] == "400", status
document = json.load(open("openapi.json"))
def walk(node):
    if isinstance(node, dict):
        kind = (node.get("properties") or {}).get("kind")
        if kind == {"type": "string"}:
            kind["enum"] = names
        node = list(node.values())
    if isinstance(node, list):
        for part in node:
            walk(part)
walk(document)
json.dump(document, open("openapi.json", "w"))
E
