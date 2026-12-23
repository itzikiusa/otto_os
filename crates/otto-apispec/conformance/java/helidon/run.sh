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
[ -z "${JAVA27_HOME:-}" ] || export JAVA_HOME="$JAVA27_HOME" PATH="$JAVA27_HOME/bin:$PATH"
mvn test-compile dependency:build-classpath -Dmdep.outputFile=cp.txt -Dmdep.includeScope=test
java -cp "target/test-classes:target/classes:$(cat cp.txt)" test.reading.Truth
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
