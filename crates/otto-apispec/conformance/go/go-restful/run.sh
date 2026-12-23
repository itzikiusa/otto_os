#!/bin/sh
# Regenerates truth.json (and go.mod/go.sum on the first run). Builds outside this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'chmod -R u+w "$work"; rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cd "$work"
go mod tidy
APP_HOOK_PATH=/from-env/hook TRUTH_OUT="$work/truth.json" OBSERVE="$here/../../tools/observe.py" go test -count=1 -run '^TestTruth$' ./...
mv truth.json extra.json
# The generator calls every field without omitempty required and every int an int32. The program accepts
# a body without those fields and an int has 64 bits, so neither is part of the truth.
python3 - <<'PY'
import json
doc = json.load(open("openapi.json"))
for schema in doc["definitions"].values():
    schema.pop("required", None)
    for field in schema["properties"].values():
        if field.get("format") == "int32":
            del field["format"]
# Swagger 2 has no word for null: an empty list is answered as null (see the second call of POST /records).
doc["definitions"]["store.Record"]["properties"]["tracks"]["nullable"] = True
json.dump(doc, open("openapi.json", "w"))
PY
python3 "$here/../../tools/openapi_to_truth.py" openapi.json truth.json go-restful "$(python3 -c 'import json;print(json.load(open("extra.json"))["version"])')" "$(python3 -c 'import json;print(json.load(open("extra.json"))["how_obtained"])')" --extra extra.json
# One schema stands for JSON and XML, but encoding/xml uses the names of the Go fields.
python3 - <<'PY'
import json
truth = json.load(open("truth.json"))
for op in truth["operations"]:
    for content in [(op.get("request_schema") or {}).get("content", {}), *op.get("responses", {}).values()]:
        if "application/xml" in content:
            content["application/xml"] = "unknown"
json.dump(truth, open("truth.json", "w"), indent=1, ensure_ascii=False)
PY
python3 "$here/../../tools/finish.py" truth.json "$here"
cp go.mod go.sum truth.json "$here/"
