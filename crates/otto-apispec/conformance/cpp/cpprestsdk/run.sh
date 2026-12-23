#!/bin/sh
# Regenerates truth.json. Builds in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cp "$here/../../tools/routes_to_truth.py" "$here/../../tools/openapi_to_truth.py" "$work/"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook LOGIN="Bearer letmein" PROVE=1
: "${CPP_PREFIX:=${TMPDIR:-/tmp}/truth-cpp}"; export CPP_PREFIX
"$here/../../tools/cpp_boost.sh"
export OPENSSL_ROOT_DIR="${OPENSSL_ROOT_DIR:-/opt/homebrew/opt/openssl@3}"
CPP_FLAGS="-I$OPENSSL_ROOT_DIR/include -Wno-everything" CPP_SUBDIR=/Release "$here/../../tools/cpp_dep.sh" cpprestsdk https://github.com/microsoft/cpprestsdk.git v2.10.19 -DBUILD_TESTS=OFF -DBUILD_SAMPLES=OFF -DWERROR=OFF -DCPPREST_EXCLUDE_WEBSOCKETS=ON -DCPPREST_EXCLUDE_COMPRESSION=ON -DBoost_USE_STATIC_LIBS=ON
cp truth/routes.tsv .
cmake -S . -B build -DCMAKE_BUILD_TYPE=Debug -DCMAKE_PREFIX_PATH="$CPP_PREFIX" -DTRUTH=ON >cmake.log 2>&1 || { tail -30 cmake.log; exit 1; }
cmake --build build -j 4 >build.log 2>&1 || { grep -m 30 -A3 'error' build.log; exit 1; }
python3 "$here/../../tools/serve.py" ./build/stampclub routes.tsv truth.json "cpprestsdk" "v2.10.19" "hand-written list, confirmed by the running application (cpprestsdk has no listing): every route answers, all other methods are refused" --style brace
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
