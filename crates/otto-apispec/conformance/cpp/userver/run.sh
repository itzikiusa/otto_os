#!/bin/sh
# Regenerates truth.json. userver itself is built in $CPP_PREFIX/userver, where the build is kept.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
: "${CPP_PREFIX:=${TMPDIR:-/tmp}/truth-cpp}"; export CPP_PREFIX
"$here/../../tools/cpp_dep.sh" yaml-cpp https://github.com/jbeder/yaml-cpp.git yaml-cpp-0.9.0 -DYAML_CPP_BUILD_TESTS=OFF -DYAML_CPP_BUILD_TOOLS=OFF
base=$CPP_PREFIX/userver
work=$base/app
mkdir -p "$base"
[ -d "$base/userver" ] || git clone -q -c advice.detachedHead=false --depth 1 -b v3.3 https://github.com/userver-framework/userver.git "$base/userver"
# The old RE2 it brings is C++11, which the headers of a new ICU refuse.
sed -i.orig "s/RE2_USE_ICU ON/RE2_USE_ICU OFF/" "$base/userver/cmake/SetupRe2.cmake"
rm -rf "$work" && cp -R "$here/." "$work"
trap 'rm -rf "$work"' EXIT
cp "$here/../../tools/routes_to_truth.py" "$here/../../tools/openapi_to_truth.py" "$work/"
cd "$work"
cp truth/routes.tsv .
# Homebrew is kept out of PATH, because the build asks it for the versions of packages.
clean=$base/bin; mkdir -p "$clean"
for tool in cmake uv git ninja; do found=$(PATH="$PATH:$CPP_PREFIX/meson/bin" command -v $tool) && ln -sf "$found" "$clean/$tool"; done
# Its code generator needs Python 3.10 or later.
[ -x "$clean/python3" ] || ln -sf "$(uv python find --no-project ">=3.12" 2>/dev/null || { uv python install 3.12 >/dev/null 2>&1; uv python find --no-project 3.12; })" "$clean/python3"
brew=/opt/homebrew/opt
(
  export PATH="$clean:/usr/bin:/bin:/usr/sbin:/sbin"
  cmake -S . -B "$base/build" -G Ninja -DCMAKE_BUILD_TYPE=Release -DUSERVER_DIR="$base/userver" \
    -DUSERVER_FEATURE_UTEST=OFF -DUSERVER_FEATURE_TESTSUITE=OFF -DUSERVER_FEATURE_STACKTRACE=OFF -DUSERVER_FEATURE_JEMALLOC=OFF \
    -DUSERVER_FORCE_DOWNLOAD_PACKAGES=ON -DUSERVER_FORCE_DOWNLOAD_OPENSSL=OFF -DUSERVER_USE_BREW_LIBRARIES=OFF -DUSERVER_USE_CCACHE=OFF -DUSERVER_USE_STATIC_LIBS=OFF \
    -DUSERVER_PIP_USE_UV=ON -DCMAKE_CXX_FLAGS="-isystem $brew/icu4c@78/include" -DUSERVER_CHAOTIC_FORMAT=OFF -DZLIB_LIBRARY="$(xcrun --show-sdk-path)/usr/lib/libz.tbd" \
    -DOPENSSL_ROOT_DIR="$brew/openssl@3" -DCMAKE_PREFIX_PATH="$CPP_PREFIX;$brew/zstd;$brew/libnghttp2;$brew/icu4c@78" >cmake.log 2>&1 || { tail -30 cmake.log; exit 1; }
  ninja -C "$base/build" -j 4 kiteschool >build.log 2>&1 || { grep -m 30 -A12 'error: \|FAILED' build.log; exit 1; }
)
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook LOGIN="Bearer letmein" PROVE=1
python3 "$here/../../tools/serve.py" "$base/build/kiteschool --config configs/static_config.yaml" routes.tsv truth.json "userver" "3.3" "hand-written list, confirmed by the running application (userver has no listing): every route answers, all other methods are refused" --style brace
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
