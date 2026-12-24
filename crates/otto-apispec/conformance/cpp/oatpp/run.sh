#!/bin/sh
# Regenerates truth.json. Builds in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cp "$here/../../tools/routes_to_truth.py" "$here/../../tools/openapi_to_truth.py" "$work/"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook LOGIN="Bearer letmein" SERVE_LIST='python3 truth/document.py'
: "${CPP_PREFIX:=${TMPDIR:-/tmp}/truth-cpp}"; export CPP_PREFIX
"$here/../../tools/cpp_dep.sh" oatpp https://github.com/oatpp/oatpp.git 1.3.1 -DOATPP_BUILD_TESTS=OFF
"$here/../../tools/cpp_dep.sh" oatpp-swagger https://github.com/oatpp/oatpp-swagger.git 1.3.1 -DOATPP_BUILD_TESTS=OFF -DOATPP_MODULES_LOCATION=INSTALLED
cmake -S . -B build -DCMAKE_BUILD_TYPE=Debug -DCMAKE_PREFIX_PATH="$CPP_PREFIX" -DTRUTH=ON >cmake.log 2>&1 || { tail -30 cmake.log; exit 1; }
cmake --build build -j 4 >build.log 2>&1 || { grep -m 30 -A3 'error' build.log; exit 1; }
python3 "$here/../../tools/serve.py" ./build/truth routes.tsv truth.json "oat++" "1.3.1" "what the router prints about itself plus the document of oatpp-swagger; every route called" --style brace --openapi openapi.json
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
