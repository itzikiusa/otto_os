#!/bin/bash
# The in-app browser's WebKit side (src/native/browser.m) against a real
# WKWebView and a local server. macOS only. Never starts Otto, its daemon or
# its data: everything lives in a temporary folder. V=1 prints page events.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/otto-browser-page.XXXXXX")"
server=""
trap '[ -n "$server" ] && kill "$server" 2>/dev/null; rm -rf "$work"' EXIT

openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=127.0.0.1 \
  -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
clang -Wall -fobjc-arc -mmacosx-version-min=12.0 -fsyntax-only -Wextra -Werror "$here/../src/native/browser.m"
clang -Wall -fobjc-arc -mmacosx-version-min=12.0 \
  -framework AppKit -framework WebKit -framework CoreServices -framework Security \
  "$here/browser_page.m" "$here/../src/native/browser.m" -o "$work/browser_page"
mkdir "$work/out"
python3 -I "$here/server.py" "$work" > "$work/server.log" 2>&1 &
server=$!
for _ in $(seq 50); do grep -q ready "$work/server.log" && break; sleep 0.1; done
"$work/browser_page" "$work/out"
