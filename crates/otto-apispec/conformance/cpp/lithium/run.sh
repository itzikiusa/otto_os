#!/bin/sh
# Regenerates truth.json. Builds in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cp "$here/../../tools/routes_to_truth.py" "$here/../../tools/openapi_to_truth.py" "$work/"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook LOGIN="Bearer letmein" PROVE=1 ASSETS="$here/www"
: "${CPP_PREFIX:=${TMPDIR:-/tmp}/truth-cpp}"; export CPP_PREFIX
CPP_HEADERS=single_headers "$here/../../tools/cpp_dep.sh" lithium https://github.com/matt-42/lithium.git master
cp truth/routes.tsv .
cmake -S . -B build -DCMAKE_BUILD_TYPE=Debug -DCMAKE_PREFIX_PATH="$CPP_PREFIX" -DTRUTH=ON -DOPENSSL_ROOT_DIR="${OPENSSL_ROOT_DIR:-/opt/homebrew/opt/openssl@3}" >cmake.log 2>&1 || { tail -30 cmake.log; exit 1; }
cmake --build build -j 4 >build.log 2>&1 || { grep -m 30 -A3 'error' build.log; exit 1; }
python3 "$here/../../tools/serve.py" ./build/pottery routes.tsv truth.json "Lithium" "master 2026-12" "hand-written list, confirmed by the running application (Lithium has no listing): every route answers, all other methods are refused" --style brace
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
