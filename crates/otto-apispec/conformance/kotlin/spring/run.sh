#!/bin/sh
# Regenerates truth.json. Builds in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cp "$here/../../tools/routes_to_truth.py" "$here/../../tools/openapi_to_truth.py" "$work/"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook TRUTH_GUESSED_200=1 LOGIN="Basic Ym9zczpsZXRtZWlu"
gradle -q --max-workers=4 --no-daemon --console=plain truth
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
