#!/bin/sh
# Regenerates truth.json. Builds in a throwaway copy of this folder. ZIG_0_17 names the compiler.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cp "$here/../../tools/routes_to_truth.py" "$here/../../tools/openapi_to_truth.py" "$work/"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook LOGIN="Bearer letmein"
zig=${ZIG_0_17:-zig}
export TRUTH_PATH_ONLY=1
cp truth/main.zig src/main.zig
"$zig" build -j4 >build.log 2>&1 || { head -40 build.log; exit 1; }
# The document spells the rest of a path "*".
export SERVE_LIST='curl -sf "http://127.0.0.1:$PORT/openapi.json" | sed "s#/notes/\*#/notes/{path}#g" > openapi.json; sh truth/kinds.sh "$PORT"'
python3 "$here/../../tools/serve.py" zig-out/bin/weaving routes.tsv truth.json "Tokamak" "2.0.0" "the route tree given to the running server, plus its own OpenAPI document (tk.swagger.json); every route called" --style colon --openapi openapi.json
python3 "$here/../../tools/finish.py" truth.json "$here"
# The star has no name in the program (Params.match in src/route.zig keeps ":name" only).
python3 - <<'E'
import json
truth = json.load(open("truth.json"))
for operation in truth["operations"]:
    if operation["raw_path"].endswith("/*"):
        operation["parameters"][-1].update(wildcard=True, unnamed=True)
with open("truth.json", "w") as out:
    out.write(json.dumps(truth, indent=1) + "\n")
E
cp truth.json "$here/"
