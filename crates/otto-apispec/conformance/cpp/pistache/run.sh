#!/bin/sh
# Regenerates truth.json. Builds in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cp "$here/../../tools/routes_to_truth.py" "$here/../../tools/openapi_to_truth.py" "$work/"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook LOGIN="Bearer letmein" PROVE=1 SERVE_LIST='curl -sf "http://127.0.0.1:$PORT/shop-api.json" -o openapi.json'
: "${CPP_PREFIX:=${TMPDIR:-/tmp}/truth-cpp}"; export CPP_PREFIX
export PKG_CONFIG_PATH="${PKG_CONFIG_PATH:-/opt/homebrew/opt/libevent/lib/pkgconfig:/opt/homebrew/opt/openssl@3/lib/pkgconfig}"
"$here/../../tools/cpp_meson.sh" pistache https://github.com/pistacheio/pistache.git v0.4.25
CPP_HEADERS=include "$here/../../tools/cpp_dep.sh" rapidjson https://github.com/Tencent/rapidjson.git master
"$here/../../tools/cpp_dep.sh" nlohmann https://github.com/nlohmann/json.git v3.12.0 -DJSON_BuildTests=OFF
cp truth/routes.tsv .
cmake -S . -B build -DCMAKE_BUILD_TYPE=Debug -DCMAKE_PREFIX_PATH="$CPP_PREFIX" -DTRUTH=ON >cmake.log 2>&1 || { tail -30 cmake.log; exit 1; }
cmake --build build -j 4 >build.log 2>&1 || { grep -m 30 -A3 'error' build.log; exit 1; }
python3 "$here/../../tools/serve.py" ./build/skatepark routes.tsv truth.json "Pistache" "0.4.25" "hand-written list, confirmed by the running application (Pistache has no listing): every route answers, all other methods are refused" --style colon --openapi openapi.json
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
