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
"$zig" build -j4 >build.log 2>&1 || { head -40 build.log; exit 1; }
cp truth/routes.tsv . && export PROVE=1
python3 "$here/../../tools/serve.py" zig-out/bin/windmills routes.tsv truth.json "http.zig" "f9ee998" "hand-written list, confirmed by the running application (http.zig has no listing): every route answers, all other methods are refused" --style colon
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
