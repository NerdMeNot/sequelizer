#!/bin/sh
# Makes what people download: Sequelizer.app signed and notarised by Apple,
# in a disk image, for this Mac's architecture.
#
#   scripts/release.sh            sign, notarise, staple
#   scripts/release.sh --dry-run  the same signed for this Mac alone, to try
#
# What it needs, once:
#   SEQUELIZER_SIGN_ID   "Developer ID Application: … (TEAMID)", a
#                        certificate from the Apple developer account
#   and for Apple's check either NOTARY_PROFILE, a name `xcrun notarytool
#   store-credentials` kept, or NOTARY_KEY_PATH, NOTARY_KEY_ID and
#   NOTARY_ISSUER_ID.
#
# It leaves in target/dist: the image, its sha256, and Sequelizer.dSYM, which
# turns the addresses of a crash report into names. Keep that one: it can't be
# made again. Nothing is uploaded but to Apple.
set -eu
cd "$(dirname "$0")/.."
root=$(pwd)
[ -f "$root/scripts/release.sh" ] || exit 1
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m)
dist=target/dist
dry=
[ "${1:-}" != "--dry-run" ] || dry=yes

die() {
    echo "release: $*" >&2
    exit 1
}
if [ -z "$dry" ]; then
    [ -z "$(git status --porcelain --untracked-files=no)" ] || die "commit first: a release is of a commit"
    [ -n "${SEQUELIZER_SIGN_ID:-}" ] || die "SEQUELIZER_SIGN_ID isn't set (see the top of this script)"
    security find-identity -v -p codesigning | grep -qF "$SEQUELIZER_SIGN_ID" || die "that certificate isn't in this Mac's Keychain"
    [ -n "${NOTARY_PROFILE:-}${NOTARY_KEY_PATH:-}" ] || die "NOTARY_PROFILE isn't set (see the top of this script)"
else
    unset SEQUELIZER_SIGN_ID
fi

# Whose Mac built it is nobody's business: paths are cut to where in the
# source they are.
RUSTFLAGS=
CFLAGS=
for map in "$root=sequelizer" "${CARGO_HOME:-$HOME/.cargo}=cargo" "${RUSTUP_HOME:-$HOME/.rustup}=rustup"; do
    RUSTFLAGS="$RUSTFLAGS --remap-path-prefix=$map"
    CFLAGS="$CFLAGS -ffile-prefix-map=$map"
done
CXXFLAGS=$CFLAGS
export RUSTFLAGS CFLAGS CXXFLAGS
# Names for crash reports, in a file apart; what ships stays stripped.
export CARGO_PROFILE_RELEASE_DEBUG=line-tables-only
export CARGO_PROFILE_RELEASE_SPLIT_DEBUGINFO=packed
# Apple's shader compiler writes down where it worked, and takes no such
# option: it works where nobody's name is in the path.
export CARGO_TARGET_DIR="${SEQUELIZER_BUILD_DIR:-/Users/Shared/sequelizer-build}"
scripts/duckdb.sh
python3 -I scripts/duckdb_paths.py "target/duckdb/$arch/libduckdb_static.a"
cargo build --release --locked -p sequelizer
binary=$CARGO_TARGET_DIR/release/sequelizer

# Read as it is: `strings` leaves out text with no zero after it, as Rust's is.
if LC_ALL=C grep -aoE "($HOME|/private/tmp/)[ -~]{0,80}" "$binary" >&2; then
    die "the program names this Mac's folders (above)"
fi

# What drives the app for our own checks is in no app given out.
if LC_ALL=C grep -aoE "SEQUELIZER_DEV_[ -~]{0,40}" "$binary" >&2; then
    die "the program has development switches (above)"
fi

# Apart from target/Sequelizer.app, which may be running.
mkdir -p target/release-app
scripts/bundle.sh "$binary" target/release-app
app=target/release-app/Sequelizer.app
codesign --verify --deep --strict "$app"
rm -rf "$dist"
mkdir -p "$dist"
ditto "$CARGO_TARGET_DIR/release/sequelizer.dSYM" "$dist/Sequelizer.dSYM"

notarise() {
    if [ -n "${NOTARY_PROFILE:-}" ]; then
        xcrun notarytool submit "$1" --wait --keychain-profile "$NOTARY_PROFILE"
    else
        xcrun notarytool submit "$1" --wait --key "$NOTARY_KEY_PATH" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER_ID"
    fi
}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if [ -z "$dry" ]; then
    # The app itself first, so it opens without a network once dragged out.
    ditto -c -k --keepParent "$app" "$work/app.zip"
    notarise "$work/app.zip"
    xcrun stapler staple "$app"
fi

image=$dist/Sequelizer-$version-$arch.dmg
mkdir "$work/image"
ditto "$app" "$work/image/Sequelizer.app"
ln -s /Applications "$work/image/Applications"
hdiutil create -quiet -volname Sequelizer -srcfolder "$work/image" -fs HFS+ -format ULFO -ov "$image"
if [ -z "$dry" ]; then
    codesign --force --timestamp --sign "$SEQUELIZER_SIGN_ID" "$image"
    notarise "$image"
    xcrun stapler staple "$image"
    # As a Mac that never saw it judges it.
    spctl --assess --type open --context context:primary-signature --verbose "$image"
    spctl --assess --type execute --verbose "$app"
fi
hdiutil verify -quiet "$image"
(cd "$dist" && shasum -a 256 "$(basename "$image")" >"$(basename "$image").sha256")
echo "$image ($(($(stat -f %z "$image") / 1048576)) MB)"
[ -z "$dry" ] || echo "A trial: other Macs refuse it, as Apple hasn't seen it."
