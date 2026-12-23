#!/bin/sh
# Regenerates truth.json. Builds in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cp "$here/../../tools/routes_to_truth.py" "$here/../../tools/openapi_to_truth.py" "$work/"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook
cat >> Package.swift <<'END'
package.targets.append(.executableTarget(name: "Truth", dependencies: ["Ferry"]))
END
mkdir -p Sources/Truth && cp truth/main.swift Sources/Truth/
swift build --disable-index-store -j 4 --product Truth >build.log 2>&1 || { grep -m 20 -A4 error: build.log; exit 1; }
V=$(python3 -c "import json;print([p['state']['version'] for p in json.load(open('Package.resolved'))['pins'] if p['identity']=='vapor'][0])")
python3 "$here/../../tools/serve.py" .build/debug/Truth routes.tsv truth.json Vapor "$V" "app.routes.all of the running application; every route called" --style colon
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
