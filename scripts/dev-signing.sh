#!/bin/sh
# Signs development builds with one identity that stays the same across
# builds, so the Keychain's "Always Allow" lasts.
#
# Without it every build is signed ad hoc: macOS knows the binary only by
# its hash, a rebuild is a new app to it, and each Keychain item Sequelizer
# reads (a connection's password, an AI key) asks again after every build.
#
#   scripts/dev-signing.sh setup          make the identity, once (asks for
#                                         your Mac's password to add it to
#                                         the login keychain)
#   scripts/dev-signing.sh sign <binary>  sign a build with it
#   scripts/dev-signing.sh run <binary> [args…]
#                                         sign, then run (cargo's runner on
#                                         macOS: see .cargo/config.toml)
#
# The identity is a self-signed certificate in your login keychain that
# only codesign may use. Nothing is trusted system-wide: no trust setting
# changes, and Gatekeeper still treats the build as unsigned. Release
# builds are signed with the Developer ID instead.
set -eu

NAME="Sequelizer Development"
IDENTIFIER="dev.sequelizer.app"
LOGIN="$HOME/Library/Keychains/login.keychain-db"

have_identity() {
    security find-certificate -c "$NAME" "$LOGIN" >/dev/null 2>&1
}

setup() {
    if have_identity; then
        echo "\"$NAME\" is already in the login keychain."
        return
    fi
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    cat >"$work/cert.cnf" <<EOF
[req]
distinguished_name = dn
prompt = no
x509_extensions = ext
[dn]
CN = $NAME
[ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
EOF
    openssl req -x509 -newkey rsa:2048 -nodes -days 3650 \
        -config "$work/cert.cnf" -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
    # A throwaway password for the moment the file exists; it is deleted.
    pass=$(openssl rand -hex 16)
    openssl pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" \
        -name "$NAME" -passout "pass:$pass" -out "$work/identity.p12"
    # -T: only codesign may use the private key without asking.
    security import "$work/identity.p12" -k "$LOGIN" -P "$pass" -T /usr/bin/codesign
    echo "Added \"$NAME\" to the login keychain."
    probe="$work/probe"
    cp /usr/bin/true "$probe"
    if codesign --force -s "$NAME" "$probe" 2>"$work/err"; then
        echo "It signs. Builds run through cargo are signed with it from now on."
    else
        echo "codesign could not use it:" >&2
        cat "$work/err" >&2
        exit 1
    fi
}

sign() {
    binary=$1
    if ! have_identity; then
        echo "dev-signing: no \"$NAME\" identity; left ad hoc (run scripts/dev-signing.sh setup)" >&2
        return
    fi
    codesign --force --identifier "$IDENTIFIER" -s "$NAME" "$binary" 2>/dev/null \
        || echo "dev-signing: could not sign $binary; left ad hoc" >&2
}

case "${1:-}" in
    setup) setup ;;
    sign) sign "$2" ;;
    run)
        shift
        # Only the app reads the Keychain; tests and examples run as built.
        case "$(basename "$1")" in
            sequelizer) sign "$1" ;;
        esac
        exec "$@"
        ;;
    *)
        echo "usage: $0 setup | sign <binary> | run <binary> [args…]" >&2
        exit 2
        ;;
esac
