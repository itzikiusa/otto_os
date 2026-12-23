#!/bin/sh
# Regenerates truth.json. Dependencies are installed in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cp "$here/../../tools/truth.mjs" "$work/truth_tool.mjs"
cp "$here/../../tools/openapi_to_truth.py" "$work/"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook
npm install --no-package-lock --ignore-scripts --loglevel=error
rm -rf dist && npx tsc -p . && node truth.cjs
python3 openapi_to_truth.py openapi.json truth.json NestJS 12.7.6 "SwaggerModule.createDocument() plus the router table of the running HTTP adapter; every route called" --extra extra.json
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
