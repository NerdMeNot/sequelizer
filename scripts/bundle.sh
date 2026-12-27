#!/bin/sh
# Makes Sequelizer.app, in target or <folder>, from the release build, with its icon, so the
# Dock, Finder and ⌘⇥ show it. Nothing is installed or notarised.
#
#   scripts/bundle.sh [<binary> [<folder>]]
#
# SEQUELIZER_SIGN_ID ("Developer ID Application: … (TEAMID)") signs it for
# other Macs, as scripts/release.sh asks; without it, for this Mac alone.
#
# The icon is drawn from assets/brand: the striped swift, and the solid one
# at the sizes where its bars would run together.
set -eu
cd "$(dirname "$0")/.."

binary=${1:-target/release/sequelizer}
[ -x "$binary" ] || {
    echo "No $binary: run cargo build --release --locked -p sequelizer first." >&2
    exit 1
}
brand=crates/sequelizer/assets/brand
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app=${2:-target}/Sequelizer.app
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

mkdir "$work/icon.iconset"
draw() { # <pixels> <name>
    from=$brand/icon.svg
    [ "$1" -gt 64 ] || from=$brand/icon-small.svg
    sips -s format png -z "$1" "$1" "$from" --out "$work/icon.iconset/icon_$2.png" >/dev/null
}
for size in 16 32 128 256 512; do
    draw "$size" "${size}x$size"
    draw "$((size * 2))" "${size}x$size@2x"
done

new=$work/Sequelizer.app/Contents
mkdir -p "$new/MacOS" "$new/Resources"
iconutil -c icns "$work/icon.iconset" -o "$new/Resources/Sequelizer.icns"
cp "$binary" "$new/MacOS/sequelizer"
cat >"$new/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Sequelizer</string>
    <key>CFBundleDisplayName</key><string>Sequelizer</string>
    <key>CFBundleIdentifier</key><string>dev.sequelizer.app</string>
    <key>CFBundleExecutable</key><string>sequelizer</string>
    <key>CFBundleIconFile</key><string>Sequelizer</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
    <key>LSMinimumSystemVersion</key><string>13.0</string>
    <key>NSHumanReadableCopyright</key><string>Copyright © 2026 the Sequelizer authors. Apache License 2.0.</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSLocalNetworkUsageDescription</key><string>To connect to databases on your own network.</string>
</dict>
</plist>
PLIST
plutil -lint "$new/Info.plist" >/dev/null
# The hardened runtime either way, so what it forbids is met here and not
# first on someone else's Mac. It needs no exceptions: DuckDB and its
# extensions are linked in, and nothing is loaded or compiled as it runs.
if [ -n "${SEQUELIZER_SIGN_ID:-}" ]; then
    codesign --force --options runtime --timestamp --sign "$SEQUELIZER_SIGN_ID" "$work/Sequelizer.app"
else
    codesign --force --options runtime --sign - "$work/Sequelizer.app"
fi

# Only ever what this script made before.
rm -rf "$app"
mv "$work/Sequelizer.app" "$app"
echo "$app ($version)"
