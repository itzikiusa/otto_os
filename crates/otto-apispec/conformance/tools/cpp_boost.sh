#!/bin/sh
# Builds the few Boost libraries that some frameworks need into $CPP_PREFIX, once.
set -eu
: "${CPP_PREFIX:?a folder outside the repository}"
[ -f "$CPP_PREFIX/.boost-1.86.0" ] && exit 0
src=$(mktemp -d "${TMPDIR:-/tmp}/dep.XXXXXX")
trap 'rm -rf "$src"' EXIT
curl -sfL -o "$src/boost.tar.xz" https://github.com/boostorg/boost/releases/download/boost-1.86.0/boost-1.86.0-cmake.tar.xz
echo "2c5ec5edcdff47ff55e27ed9560b0a0b94b07bd07ed9928b476150e16b0efc57  $src/boost.tar.xz" | shasum -a 256 -c - >/dev/null
tar xJf "$src/boost.tar.xz" -C "$src"
cmake -S "$src/boost-1.86.0" -B "$src/build" -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$CPP_PREFIX" -DBUILD_SHARED_LIBS=OFF -DBOOST_INSTALL_LAYOUT=system \
  -DBOOST_INCLUDE_LIBRARIES="algorithm;asio;atomic;bind;chrono;context;date_time;filesystem;foreach;interprocess;iostreams;lexical_cast;locale;random;regex;system;thread;uuid" \
  -DBOOST_IOSTREAMS_ENABLE_ZSTD=OFF -DBOOST_IOSTREAMS_ENABLE_LZMA=OFF -DBOOST_LOCALE_ENABLE_ICU=OFF >"$src/log" 2>&1 || { tail -40 "$src/log" >&2; exit 1; }
cmake --build "$src/build" -j 4 >"$src/log" 2>&1 || { grep -m 20 error "$src/log" >&2; exit 1; }
cmake --install "$src/build" >/dev/null
touch "$CPP_PREFIX/.boost-1.86.0"
