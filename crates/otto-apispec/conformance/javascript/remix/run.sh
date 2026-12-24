#!/bin/sh
# Regenerates truth.json. Dependencies are installed in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cp "$here/../../tools/truth.mjs" "$work/truth_tool.mjs"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook
npm install --no-package-lock --ignore-scripts --loglevel=error
npx remix vite:build
npx remix routes --json > routes.json
node truth.mjs
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
