#!/bin/sh
# Starts the PostgreSQL servers the sequelizer-pg server tests expect:
# PostgreSQL 14 on 127.0.0.1:5514 and 17 on 127.0.0.1:5517, user and
# password as in crates/sequelizer-pg/tests/server.rs, TLS on with a
# throwaway self-signed certificate.
#
#   scripts/test-servers.sh          start (or restart) both
#   scripts/test-servers.sh stop     remove both containers
#
# Then: SEQUELIZER_PG_PORT=5514 cargo test -p sequelizer-pg --features server-tests
set -eu

versions="14 17"

if [ "${1:-}" = "stop" ]; then
    for v in $versions; do docker rm -f "sequelizer-pg$v" >/dev/null 2>&1 || true; done
    exit 0
fi

certs=$(mktemp -d)
trap 'rm -rf "$certs"' EXIT
# A v3 certificate: rustls refuses v1, which plain `req -x509` can make.
openssl req -new -x509 -days 30 -nodes -subj /CN=localhost \
    -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
    -out "$certs/server.crt" -keyout "$certs/server.key" >/dev/null 2>&1

for v in $versions; do
    name="sequelizer-pg$v"
    docker rm -f "$name" >/dev/null 2>&1 || true
    docker run -d --name "$name" -e POSTGRES_PASSWORD=sqz -p "127.0.0.1:55$v:5432" \
        "postgres:$v-alpine" >/dev/null
done

for v in $versions; do
    name="sequelizer-pg$v"
    tries=0
    until docker exec "$name" pg_isready -U postgres -q 2>/dev/null; do
        tries=$((tries + 1))
        [ "$tries" -lt 60 ] || { echo "$name did not start" >&2; exit 1; }
        sleep 1
    done
    # The image restarts once after initdb; wait for the final server.
    sleep 2
    until docker exec "$name" pg_isready -U postgres -q 2>/dev/null; do sleep 1; done
    data=/var/lib/postgresql/data
    docker cp "$certs/server.crt" "$name:$data/server.crt"
    docker cp "$certs/server.key" "$name:$data/server.key"
    docker exec -u 0 "$name" sh -c "chown postgres $data/server.crt $data/server.key && chmod 600 $data/server.key"
    docker exec "$name" psql -U postgres -qAt \
        -c "ALTER SYSTEM SET ssl = on" -c "SELECT pg_reload_conf()" >/dev/null
    echo "$name: $(docker exec "$name" psql -U postgres -qAt -c 'SHOW server_version') on 127.0.0.1:55$v, ssl $(docker exec "$name" psql -U postgres -qAt -c 'SHOW ssl')"
done
