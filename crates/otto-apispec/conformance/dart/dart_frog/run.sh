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
v=$(version dart_frog)
# The generator and the build command of the framework, kept out of the project's own dependencies.
mkdir -p gen/bin && cp truth/paths.dart truth/build.dart gen/bin/
printf 'name: gen\nenvironment:\n  sdk: ^3.5.0\ndependencies:\n  dart_frog_cli: ^1.2.16\n' > gen/pubspec.yaml
(cd gen && dart pub get >/dev/null)
packages="--packages=$work/gen/.dart_tool/package_config.json"
dart run "$packages" gen/bin/paths.dart
dart run "$packages" gen/bin/build.dart build >build.log 2>&1 || { tail -30 build.log; exit 1; }
SERVE_LIST="python3 truth/list.py" python3 "$here/../../tools/serve.py" "dart build/bin/server.dart" routes.tsv truth.json "Dart Frog" "$v" "endpoints of the framework's own generator (dart_frog_gen), methods from the running application; every route called"
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
