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
export NUXT_TELEMETRY_DISABLED=1 NITRO_PRESET=node-server
mkdir -p modules && cp truth_module.mjs modules/truth.mjs
npx nuxt build
node truth.mjs
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
