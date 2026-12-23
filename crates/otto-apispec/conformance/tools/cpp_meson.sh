#!/bin/sh
# usage: cpp_meson.sh NAME GIT_URL TAG [meson options]
# Like cpp_dep.sh, for a C++ library that is built with Meson. Meson itself goes to $CPP_PREFIX as well.
set -eu
name=$1; url=$2; tag=$3; shift 3
: "${CPP_PREFIX:?a folder outside the repository}"
[ -f "$CPP_PREFIX/.$name-$tag" ] && exit 0
mkdir -p "$CPP_PREFIX"
[ -x "$CPP_PREFIX/meson/bin/meson" ] || { python3 -m venv "$CPP_PREFIX/meson" && "$CPP_PREFIX/meson/bin/pip" -q install meson==1.9.1 ninja==1.13.0; }
PATH="$CPP_PREFIX/meson/bin:$PATH"; export PATH
src=$(mktemp -d "${TMPDIR:-/tmp}/dep.XXXXXX")
trap 'rm -rf "$src"' EXIT
git clone -q -c advice.detachedHead=false --depth 1 --recurse-submodules --shallow-submodules -b "$tag" "$url" "$src/src"
meson setup "$src/build" "$src/src" --buildtype=release --prefix="$CPP_PREFIX" --libdir=lib --default-library=static "$@" >"$src/log" 2>&1 || { tail -40 "$src/log" >&2; exit 1; }
ninja -C "$src/build" -j 4 >"$src/log" 2>&1 || { grep -m 20 -E 'error|Error' "$src/log" >&2; exit 1; }
meson install -C "$src/build" >/dev/null
touch "$CPP_PREFIX/.$name-$tag"
