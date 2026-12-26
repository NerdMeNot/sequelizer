#!/usr/bin/env bash
# A libSQL server for trying Turso without Turso: the one Turso publishes, in Docker, on 5530.
# `stop` removes it and what is in it.
#
#   scripts/test-turso.sh && cargo test -p sequelizer-turso --features server-tests
#
# It takes two auth tokens, printed at the end. They open this server and no other, and the key
# that signed them was thrown away.
set -euo pipefail

name=sequelizer-libsql
key=F_GA1ddmdMk_zNMYZCKVSNudxwOePn39PZZ7f1c5YNA
full=eyJhbGciOiJFZERTQSIsInR5cCI6IkpXVCJ9.eyJhIjoicncifQ.s_C6DVZ1Pwh6WS0IccSUXpdaSC9PRydWwYTrNtJCnfEbF_9uPHuVYgU0CwotKHHs3lur-iV_HNq_sA29tYf6Bg
reads=eyJhbGciOiJFZERTQSIsInR5cCI6IkpXVCJ9.eyJhIjoicm8ifQ.pH7kzK-6kHmlbP78ksla6OhCaz5dqbTlpsBFRxIvcrM8FcHzTAXZBYjS27mT7IkP_v9wrg3vSAV9pqpQ-SXbDg

if [[ "${1:-}" == stop ]]; then
    docker rm -fv "$name" >/dev/null 2>&1 || true
    exit 0
fi

if [[ -z "$(docker ps -q --filter "name=^$name$")" ]]; then
    docker run -d --name "$name" -p 127.0.0.1:5530:8080 -e SQLD_AUTH_JWT_KEY="$key" \
        ghcr.io/tursodatabase/libsql-server@sha256:df2fc3d8753aa096b0df0d1f2a16d6009442992f62b2bc6292d96b8a3f5f6de9 >/dev/null
fi

for _ in $(seq 60); do
    if curl -sf -o /dev/null http://127.0.0.1:5530/health; then
        echo "libSQL on http://127.0.0.1:5530"
        echo "token that changes things: $full"
        echo "token that only reads:     $reads"
        exit 0
    fi
    sleep 0.5
done
echo "the server didn't start" >&2
exit 1
