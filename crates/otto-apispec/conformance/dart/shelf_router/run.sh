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
dart pub get >/dev/null
dart run build_runner build --delete-conflicting-outputs >/dev/null
cp pubspec.lock version.txt
python3 truth/patch.py
mkdir -p tool && cp truth/truth.dart tool/truth.dart
dart pub get >/dev/null
dart run tool/truth.dart
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
