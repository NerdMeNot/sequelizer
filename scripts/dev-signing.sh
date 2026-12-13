#!/bin/sh
# Signs development builds with your Apple Development certificate, so the
# Keychain stops asking after every build.
#
# Why: macOS ties a Keychain item to the app that may read it by a
# "partition". An app signed with an Apple-issued certificate is known by
# its Team ID, which stays the same across builds. Any other app (ad hoc,
# or self-signed, which has no Team ID) is known by its build's hash, so
# every rebuild is a stranger and each item asks for your Mac's password
# again.
#
# The certificate: Xcode › Settings › Accounts, add your Apple ID (a free
# one works: its "Personal Team"), then Manage Certificates… › + › Apple
# Development. Once, on this Mac.
#
#   scripts/dev-signing.sh sign <binary>  sign a build with it
#   scripts/dev-signing.sh run <binary> [args…]
#                                         sign, then run (cargo's runner on
#                                         macOS: see .cargo/config.toml)
#   scripts/dev-signing.sh which          the identity it would use
#
# Without one, builds run as built (ad hoc) and nothing is signed.
set -eu

IDENTIFIER="dev.sequelizer.app"

identity() {
    # The first valid Apple Development identity's hash, if any.
    security find-identity -v -p codesigning 2>/dev/null \
        | awk '/"Apple Development: / { print $2; exit }'
}

sign() {
    binary=$1
    id=$(identity)
    if [ -z "$id" ]; then
        return
    fi
    codesign --force --identifier "$IDENTIFIER" -s "$id" "$binary" 2>/dev/null \
        || echo "dev-signing: could not sign $binary; left as built" >&2
}

case "${1:-}" in
    sign) sign "$2" ;;
    which)
        id=$(identity)
        if [ -n "$id" ]; then
            security find-identity -v -p codesigning | grep "$id"
        else
            echo "No Apple Development certificate: builds run as built, and the Keychain asks after each one." >&2
            exit 1
        fi
        ;;
    run)
        shift
        # Only the app reads the Keychain; tests and examples run as built.
        case "$(basename "$1")" in
            sequelizer) sign "$1" ;;
        esac
        exec "$@"
        ;;
    *)
        echo "usage: $0 sign <binary> | run <binary> [args…] | which" >&2
        exit 2
        ;;
esac
