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
python3 "$here/../../tools/openapi_to_truth.py" openapi.json truth.json Huma "$(python3 -c 'import json;print(json.load(open("extra.json"))["version"])')" "$(python3 -c 'import json;print(json.load(open("extra.json"))["how_obtained"])')" --extra extra.json
python3 "$here/../../tools/finish.py" truth.json "$here"
cp go.mod go.sum truth.json "$here/"
