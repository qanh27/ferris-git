#!/usr/bin/env bash
# Rebuild packaging/macos/AppIcon.icns from AppIcon.svg.
# Needs rsvg-convert (brew install librsvg) and iconutil (Xcode tools).
set -euo pipefail
cd "$(dirname "$0")/.."

SVG=packaging/macos/AppIcon.svg
SET=$(mktemp -d)/AppIcon.iconset
mkdir -p "$SET"
for s in 16 32 128 256 512; do
    rsvg-convert -w "$s" -h "$s" "$SVG" -o "$SET/icon_${s}x${s}.png"
    rsvg-convert -w $((s * 2)) -h $((s * 2)) "$SVG" -o "$SET/icon_${s}x${s}@2x.png"
done
iconutil -c icns "$SET" -o packaging/macos/AppIcon.icns
echo "Wrote packaging/macos/AppIcon.icns"
