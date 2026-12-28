#!/bin/sh
# What GitHub will say of the last commit, before it is pushed: its own steps,
# read from .github/workflows/ci.yml, on a fresh copy with nothing downloaded,
# an empty home folder, UTC and three threads. A working folder hides what
# was never committed, and crates only this Mac has.
#
#   scripts/check.sh            the last commit (about six minutes)
#   scripts/check.sh <commit>   another
#
# DuckDB alone is taken from here where it is built: it takes twenty minutes.
set -eu
cd "$(dirname "$0")/.."
root=$(pwd)
commit=$(git rev-parse --verify "${1:-HEAD}^{commit}")
[ -z "$(git status --porcelain)" ] || echo "Not checked: what isn't committed yet."

work=$(mktemp -d "${TMPDIR:-/tmp}/sequelizer-check.XXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM
git clone -q --no-local --no-checkout "$root" "$work/copy"
cd "$work/copy"
git checkout -q --detach "$commit"
git log -1 --format='Checking %h %s'
mkdir -p target/duckdb "$work/home" "$work/cargo"
built=$root/target/duckdb/$(uname -m)
if [ -d "$built" ] && cmp -s scripts/duckdb.sh "$root/scripts/duckdb.sh"; then
    cp -Rc "$built" target/duckdb/
fi

grep -E '^ *- run: (cargo|scripts/)' .github/workflows/ci.yml | sed 's/^ *- run: //' >"$work/steps"
[ "$(grep -c '^cargo test' "$work/steps")" -gt 0 ] || { echo "check: no tests found in ci.yml" >&2; exit 1; }

rustup=$(rustup show home)
failed=
while read -r step; do
    began=$(date +%s)
    if env -i PATH="$PATH" TMPDIR="$work" HOME="$work/home" RUSTUP_HOME="$rustup" CARGO_HOME="$work/cargo" \
        TZ=UTC CI=true RUST_TEST_THREADS=3 sh -c "$step" >"$work/log" 2>&1 </dev/null; then
        echo "ok      $step ($(($(date +%s) - began)) s)"
    else
        echo "FAILED  $step"
        grep -E '^(error|warning)|panicked|FAILED' -A 10 "$work/log" | head -80 || tail -40 "$work/log"
        failed=yes
    fi
done <"$work/steps"
[ -z "$failed" ] || { echo "Don't push it: GitHub would fail too."; exit 1; }
echo "Every step passed."
