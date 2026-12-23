#!/bin/sh
# usage: cpp_dep.sh NAME GIT_URL TAG [cmake options]
# CPP_HEADERS=folder copies the headers only (to include/$CPP_INTO), CPP_SUBDIR=/folder builds from a sub-folder, CPP_FLAGS adds compiler flags.
# Builds a C++ library from its official repository into $CPP_PREFIX, once.
set -eu
name=$1; url=$2; tag=$3; shift 3
stamp=$name-$(echo "$tag" | tr / _)
: "${CPP_PREFIX:?a folder outside the repository}"
[ -f "$CPP_PREFIX/.$stamp" ] && exit 0
mkdir -p "$CPP_PREFIX"
src=$(mktemp -d "${TMPDIR:-/tmp}/dep.XXXXXX")
trap 'rm -rf "$src"' EXIT
git clone -q -c advice.detachedHead=false --depth 1 --recurse-submodules --shallow-submodules -b "$tag" "$url" "$src/src"
if [ -n "${CPP_HEADERS:-}" ]; then # a library of headers without a build
  mkdir -p "$CPP_PREFIX/include/${CPP_INTO:-}"
  cp -R "$src/src/$CPP_HEADERS/." "$CPP_PREFIX/include/${CPP_INTO:-}"
  touch "$CPP_PREFIX/.$stamp"
  exit 0
fi
# A warning of a newer compiler must not stop the build of a library.
find "$src/src" -name CMakeLists.txt -exec sed -i.bak -e 's/-Werror//g' {} +
cmake -S "$src/src${CPP_SUBDIR:-}" -B "$src/build" -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$CPP_PREFIX" -DCMAKE_PREFIX_PATH="$CPP_PREFIX" \
  -DCMAKE_CXX_FLAGS="-I$CPP_PREFIX/include ${CPP_FLAGS:-}" -DBUILD_SHARED_LIBS=OFF -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCMAKE_FIND_USE_CMAKE_SYSTEM_PATH=ON "$@" >"$src/log" 2>&1 || { tail -40 "$src/log" >&2; exit 1; }
cmake --build "$src/build" -j 4 >"$src/log" 2>&1 || { grep -m 20 -E 'error|Error' "$src/log" >&2; exit 1; }
cmake --install "$src/build" >/dev/null
touch "$CPP_PREFIX/.$stamp"
