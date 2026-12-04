#!/usr/bin/env bash
# Build a universal (arm64 + x86_64) ferris-git.app, ad-hoc signed, into
# target/release/bundle/. Needs Xcode's command line tools (lipo, codesign).
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
TARGETS=(aarch64-apple-darwin x86_64-apple-darwin)
export MACOSX_DEPLOYMENT_TARGET=13.0

binaries=()
for target in "${TARGETS[@]}"; do
    if ! rustup target list --installed | grep -qx "$target"; then
        rustup target add "$target"
    fi
    cargo build --release --locked -p ferris-app --target "$target"
    binaries+=("target/$target/release/ferris-git")
done

APP=target/release/bundle/ferris-git.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
lipo -create -output "$APP/Contents/MacOS/ferris-git" "${binaries[@]}"
sed "s/@VERSION@/$VERSION/g" packaging/macos/Info.plist >"$APP/Contents/Info.plist"
plutil -lint -s "$APP/Contents/Info.plist"
if [[ -f packaging/macos/AppIcon.icns ]]; then
    cp packaging/macos/AppIcon.icns "$APP/Contents/Resources/"
fi
printf 'APPL????' >"$APP/Contents/PkgInfo"

# lipo drops the linker's ad-hoc signatures, and Apple Silicon won't run an
# unsigned binary: sign the bundle ad hoc (no Developer ID yet).
codesign --force --deep --sign - "$APP"
codesign --verify --strict "$APP"

lipo -info "$APP/Contents/MacOS/ferris-git"
echo "Built $APP ($VERSION)"
