#!/bin/bash
# Build a DMG from a signed Otto.app.
# Usage: packaging/dmg.sh <path-to-Otto.app> [out.dmg]
set -euo pipefail

APP="${1:?usage: dmg.sh <Otto.app> [out.dmg]}"
OUT="${2:-Otto.dmg}"

STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
ditto "$APP" "$STAGE/$(basename "$APP")"
ln -s /Applications "$STAGE/Applications"

# ULMO (LZMA UDIF): native since macOS 10.15 (Otto targets macOS 12.0+), ~30% smaller than UDZO.
hdiutil create -volname "Otto" -srcfolder "$STAGE" -ov -format ULMO "$OUT"
echo "created: $OUT"
