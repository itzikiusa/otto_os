#!/bin/sh
# Regenerates truth.json. Builds in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cp "$here/../../tools/routes_to_truth.py" "$here/../../tools/openapi_to_truth.py" "$work/"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook LOGIN="Bearer letmein"
cat >> Package.swift <<'END'
package.targets.append(.executableTarget(name: "Truth", dependencies: ["Bakery"]))
END
mkdir -p Sources/Truth && cp truth/main.swift Sources/Truth/
swift build --disable-index-store -j 4 --product Truth >build.log 2>&1 || { grep -m 20 -A4 error: build.log; exit 1; }
V=$(python3 -c "import json;print([p['state'].get('version') or p['state']['revision'][:10] for p in json.load(open('Package.resolved'))['pins'] if p['identity'].lower()=='kitura'][0])")
python3 "$here/../../tools/serve.py" .build/debug/Truth routes.tsv truth.json "Kitura" "$V" "the routing elements of the running router and its own Swagger document; every route called" --style colon --openapi swagger.json
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
