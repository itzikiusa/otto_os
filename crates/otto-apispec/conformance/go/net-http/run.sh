#!/bin/sh
# Regenerates truth.json (and go.mod/go.sum on the first run). Builds outside this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'chmod -R u+w "$work"; rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cd "$work"
go mod tidy
python3 "$here/../../tools/nethttp_overlay.py"
APP_HOOK_PATH=/from-env/hook TRUTH_OUT="$work/truth.json" OBSERVE="$here/../../tools/observe.py" go test -overlay overlay.json -count=1 -run '^TestTruth$' ./...
python3 "$here/../../tools/finish.py" truth.json "$here"
cp go.mod truth.json "$here/"
