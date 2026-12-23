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
cp truth/TruthListing.java src/main/java/test/tram/
mvn package
export LOGIN="Basic ZHJpdmVyOmxldG1laW4="
SERVE_LIST="python3 truth/routes.py" python3 "$here/../../tools/serve.py" "java -Dquarkus.http.host=127.0.0.1 -jar target/quarkus-app/quarkus-run.jar" routes.tsv truth.json "Quarkus REST" "$(sed -n 's/.*quarkus-bom.*<version>\(.*\)<\/version>.*/\1/p' pom.xml)" "OpenAPI document (/q/openapi) and Vert.x router of the running application; every route called" --openapi openapi.json
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
