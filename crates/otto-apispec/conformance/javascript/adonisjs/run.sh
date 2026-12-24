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
export NODE_ENV=development HOST=127.0.0.1 LOG_LEVEL=silent APP_KEY=only-for-this-example-0123456789abcdef APP_URL=http://127.0.0.1
PORT=3333 node ace.js list:routes --json > routes.json
node truth.mjs
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
