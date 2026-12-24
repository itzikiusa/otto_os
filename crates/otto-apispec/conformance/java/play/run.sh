#!/bin/sh
# Regenerates truth.json. Builds in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cp "$here/../../tools/routes_to_truth.py" "$here/../../tools/openapi_to_truth.py" "$work/"
cd "$work"
export OBSERVE="$here/../../tools/observe.py"
sbt Test/compile "export Test/fullClasspath" > sbt.log || { cat sbt.log; exit 1; }
# sbt puts the public folder on the class path only when it runs the application itself.
mkdir classes && cp -R public classes/
java -cp "classes:$(grep -a "^/" sbt.log | tail -1)" truth.Truth
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
