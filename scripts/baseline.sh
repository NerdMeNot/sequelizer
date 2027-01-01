#!/bin/sh
# Measures what the product promises to keep small, and fails when a number
# goes over its budget. Run before merging anything that could move them.
#
#   scripts/baseline.sh            binary size, start-up, idle memory and CPU
#   scripts/baseline.sh --grid     also the 1M-row grid bench; needs
#                                  scripts/test-servers.sh running
#
# The app opens a window, so this runs on a Mac with a logged-in session,
# not on CI. A budget is raised only on purpose, in its own commit, saying
# what bought the extra.
set -eu

# Budgets. Measured 2026-12-08 on an M-series Mac: 8.0 MB (6.3 before
# bundled SQLite for history), ~130 ms,
# ~92 MB, ~0 s; grid 117 MB, layout p95 0.45 ms. 2026-12-25: DuckDB 2.0 is
# linked in for DuckLake, 28 MB became 88. 2026-12-26: 94 with SQLite's engine,
# DuckDB's Azure and AWS profiles.
BINARY_KB=102400
FIRST_FRAME_MS=250
IDLE_RSS_KB=110000
# What Activity Monitor shows: with the window's own pictures, which the line above leaves out.
# About 60 where a still window gives its spare ones back; macOS now and then keeps one, 20 more.
IDLE_FOOTPRINT_MB=85
IDLE_CPU_CS=5         # CPU time, in hundredths of a second, over 5 s idle
GRID_RSS_KB=150000
GRID_P95_US=2000

cd "$(dirname "$0")/.."
cargo build --release -p sequelizer --locked >/dev/null 2>&1
app=target/release/sequelizer
failed=0
# A store of its own: a new build would move the person's to its version.
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
export SEQUELIZER_STORE="$scratch/store.db"

check() { # name value budget unit
    if [ "$2" -le "$3" ]; then verdict=ok; else verdict=OVER; failed=1; fi
    printf '%-22s %10s %-3s budget %10s  %s\n' "$1" "$2" "$4" "$3" "$verdict"
}

size_kb=$(( $(stat -f %z "$app") / 1024 ))
check "binary size" "$size_kb" "$BINARY_KB" KB

# Median of five launches to the first frame.
times=""
for _ in 1 2 3 4 5; do
    t=$(SEQUELIZER_BENCH_START=1 "$app" 2>/dev/null | sed -n 's/^start: first frame \([0-9]*\) ms.*/\1/p')
    times="$times $t"
done
median=$(echo "$times" | tr ' ' '\n' | grep . | sort -n | sed -n 3p)
check "first frame (median)" "$median" "$FIRST_FRAME_MS" ms

# Idle: memory after settling, and CPU used while doing nothing.
"$app" >/dev/null 2>&1 &
pid=$!
sleep 5
cpu_cs() { ps -o time= -p "$pid" | awk -F'[:.]' '{ print ($1 * 60 + $2) * 100 + $3 }'; }
before=$(cpu_cs)
sleep 5
after=$(cpu_cs)
rss=$(ps -o rss= -p "$pid" | tr -d ' ')
shown=$(footprint "$pid" | sed -n 's/.*Footprint: \([0-9]*\) MB.*/\1/p')
kill "$pid"
check "idle memory" "$rss" "$IDLE_RSS_KB" KB
check "as Activity Monitor says" "$shown" "$IDLE_FOOTPRINT_MB" MB
check "idle CPU over 5 s" "$((after - before))" "$IDLE_CPU_CS" cs

if [ "${1:-}" = "--grid" ]; then
    # What drives the bench is in no app given out.
    cargo build --release -p sequelizer --locked --features sequelizer/dev-switches >/dev/null 2>&1
    sql="SELECT * FROM bench_1m"
    docker exec sequelizer-pg17 psql -U postgres -qAt -c "SELECT to_regclass('bench_1m') IS NOT NULL" | grep -q t || {
        cols="g AS id"
        for i in $(seq 1 49); do cols="$cols, md5((g + $i)::text) AS c$i"; done
        docker exec sequelizer-pg17 psql -U postgres -qAt -c "CREATE TABLE bench_1m AS SELECT $cols FROM generate_series(1, 1000000) g; ANALYZE bench_1m" >/dev/null
    }
    out=$(SEQUELIZER_DEV_PG=127.0.0.1:5517:postgres:postgres:require SEQUELIZER_DEV_PASSWORD=sqz \
        SEQUELIZER_DEV_RUN="$sql" SEQUELIZER_BENCH_GRID=1 "$app" 2>/dev/null | grep '^bench:')
    echo "$out"
    # "p95 797µs" or "p95 1.2ms", in microseconds.
    p95=$(echo "$out" | grep -o 'p95 [0-9.]*[µm]s' | awk '{ v = $2; ms = (v ~ /ms$/); gsub(/[^0-9.]/, "", v); print ms ? int(v * 1000) : int(v) }')
    grid_rss=$(echo "$out" | sed -n 's/.*rss \([0-9]*\) KiB.*/\1/p')
    check "grid layout p95" "$p95" "$GRID_P95_US" us
    check "grid memory" "$grid_rss" "$GRID_RSS_KB" KB
fi

exit "$failed"
