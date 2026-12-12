#!/usr/bin/env bash
# Regenerate Otto's macOS and web app icons from the browser SVG.
# Run on macOS with librsvg installed (brew install librsvg).
set -euo pipefail
cd "$(dirname "$0")/.."
for tool in iconutil rsvg-convert; do
  command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 1; }
done
web=ui/public
desktop=apps/desktop/src-tauri/icons
source_svg="$web/favicon.svg"
temp="$(mktemp -d)"
trap 'rm -rf -- "$temp"' EXIT
set_dir="$temp/Otto.iconset"
mkdir "$set_dir"

# The OS applies its own mask on Apple touch and maskable PWA icons.
sed 's/ clip-path="url(#corners)"//' "$source_svg" > "$temp/full.svg"
rsvg-convert -w 180 "$temp/full.svg" -o "$web/icons/apple-touch-icon-180.png"
rsvg-convert -w 512 "$temp/full.svg" -o "$web/icons/icon-512-maskable.png"
rsvg-convert -w 192 "$source_svg" -o "$web/icons/icon-192.png"
rsvg-convert -w 512 "$source_svg" -o "$web/icons/icon-512.png"
rsvg-convert -w 64 "$source_svg" -o "$web/otto-mark-64.png"
rsvg-convert -w 1024 "$source_svg" -o "$web/otto-mark.png"

# Render each Dock representation directly from vectors. At 1024 px the
# visible tile is 824 px wide. Keep the inset on whole pixels at small sizes.
for size in 16 32 128 256 512; do
  for scale in 1 2; do
    px=$((size * scale))
    inset=$(((100 * px + 512) / 1024))
    suffix=''
    if [[ $scale == 2 ]]; then suffix=@2x; fi
    rsvg-convert -w "$((px - inset * 2))" --page-width "$px" --page-height "$px" \
      --left "$inset" --top "$inset" "$source_svg" -o "$set_dir/icon_${size}x${size}${suffix}.png"
  done
done
iconutil -c icns "$set_dir" -o "$desktop/icon.icns"
cp "$set_dir/icon_32x32.png" "$desktop/32x32.png"
cp "$set_dir/icon_32x32@2x.png" "$desktop/64x64.png"
cp "$set_dir/icon_128x128.png" "$desktop/128x128.png"
cp "$set_dir/icon_128x128@2x.png" "$desktop/128x128@2x.png"
cp "$set_dir/icon_512x512.png" "$desktop/icon.png"
cp "$set_dir/icon_512x512@2x.png" "$desktop/icon-1024.png"
