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
CPP_HEADERS=include "$here/../../tools/cpp_dep.sh" expected-lite https://github.com/martinmoene/expected-lite.git v0.8.0
CPP_HEADERS=include "$here/../../tools/cpp_dep.sh" fmt https://github.com/fmtlib/fmt.git 12.0.0
CPP_HEADERS=dev/restinio CPP_INTO=restinio "$here/../../tools/cpp_dep.sh" restinio https://github.com/Stiffstream/restinio.git v0.7.10
"$here/../../tools/cpp_dep.sh" llhttp https://github.com/nodejs/llhttp.git release/v9.3.0 -DBUILD_STATIC_LIBS=ON
"$here/../../tools/cpp_dep.sh" nlohmann https://github.com/nlohmann/json.git v3.12.0 -DJSON_BuildTests=OFF
cp truth/routes.tsv .
cmake -S . -B build -DCMAKE_BUILD_TYPE=Debug -DCMAKE_PREFIX_PATH="$CPP_PREFIX" -DTRUTH=ON >cmake.log 2>&1 || { tail -30 cmake.log; exit 1; }
cmake --build build -j 4 >build.log 2>&1 || { grep -m 30 -A3 'error' build.log; exit 1; }
python3 "$here/../../tools/serve.py" ./build/observatory routes.tsv truth.json "RESTinio" "v0.7.10" "hand-written list, confirmed by the running application (RESTinio has no listing): every route answers, all other methods are refused" --style brace
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
