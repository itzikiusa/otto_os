#!/bin/sh
# Regenerates truth.json. Builds in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cp "$here/../../tools/routes_to_truth.py" "$here/../../tools/openapi_to_truth.py" "$work/"
cd "$work"
export HOOK_PLACE="hook().and(" OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook LOGIN="Bearer letmein"
export PROVE="$here/../../tools/prove.py"
cargo run -q --example truth
rm -rf "${CARGO_TARGET_DIR:-target}"
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
