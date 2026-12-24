#!/bin/sh
# Regenerates truth.json. Dependencies go to a throwaway environment outside this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook PYTHONDONTWRITEBYTECODE=1
cp "$here/../../tools/openapi_to_truth.py" .
uv run --isolated --no-project --python 3.13 --with-requirements requirements.txt python truth.py
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
