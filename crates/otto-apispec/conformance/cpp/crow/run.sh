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
CPP_HEADERS=asio/include "$here/../../tools/cpp_dep.sh" asio https://github.com/chriskohlhoff/asio.git asio-1-30-2
"$here/../../tools/cpp_dep.sh" crow https://github.com/CrowCpp/Crow.git v1.3.5 -DCROW_BUILD_EXAMPLES=OFF -DCROW_BUILD_TESTS=OFF -DCROW_BUILD_DOCS=OFF
cp truth/routes.tsv .
cmake -S . -B build -DCMAKE_BUILD_TYPE=Debug -DCMAKE_PREFIX_PATH="$CPP_PREFIX" -DTRUTH=ON >cmake.log 2>&1 || { tail -30 cmake.log; exit 1; }
cmake --build build -j 4 >build.log 2>&1 || { grep -m 30 -A3 'error' build.log; exit 1; }
python3 "$here/../../tools/serve.py" ./build/orchard routes.tsv truth.json "Crow" "v1.3.5" "hand-written list, confirmed by the running application (Crow has no listing): every route answers, all other methods are refused" --style brace
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
