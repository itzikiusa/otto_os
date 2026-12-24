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
version() { python3 -c "import re,sys;print(re.search(r'\n  $1:\n(?:    .*\n)*?    version: \"(.*?)\"', open('pubspec.lock').read())[1])"; }
# The generator of the framework writes lib/src/generated, which such projects keep in the repository.
mkdir -p parcels_client/lib gen/bin
printf 'name: parcels_client\nenvironment:\n  sdk: ^3.12.2\ndependencies:\n  serverpod_client: 4.2.0\n' > parcels_client/pubspec.yaml
printf 'name: gen\nenvironment:\n  sdk: ^3.12.2\ndependencies:\n  serverpod_cli: 4.2.0\n' > gen/pubspec.yaml
for part in parcels_client parcels_server gen; do (cd $part && dart pub get >/dev/null); done
(cd gen && CI=true dart run serverpod_cli:serverpod_cli --no-analytics generate -d ../parcels_server) >build.log 2>&1 || { tail -30 build.log; exit 1; }
mkdir -p "$here/parcels_server/lib/src/generated" && cp -R parcels_server/lib/src/generated/. "$here/parcels_server/lib/src/generated/"
cd parcels_server && mkdir -p tool && cp ../truth/truth.dart tool/ && cp ../truth_calls.json .
port() { python3 -c "import socket;s=socket.socket();s.bind(('127.0.0.1',0));print(s.getsockname()[1])"; }
export SERVERPOD_API_SERVER_PORT=$(port) SERVERPOD_WEB_SERVER_PORT=$(port)
python3 "$here/../../tools/serve.py" "dart run tool/truth.dart" routes.tsv truth.json Serverpod "$(version serverpod)" "endpoint dispatcher of the running server (endpoints.connectors); web routes listed by hand; every route called. Each method is a POST, as the framework's own client sends it"
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
