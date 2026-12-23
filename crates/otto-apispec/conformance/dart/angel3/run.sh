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
dart pub get >/dev/null
mkdir -p tool && cp truth/truth.dart tool/truth.dart
python3 "$here/../../tools/serve.py" "dart run tool/truth.dart" routes.tsv truth.json Angel3 "$(version angel3_framework)" "app.routes of the running application; every route called" --types int=integer,double=number
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
