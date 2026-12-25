#!/usr/bin/env bash
# Servers for trying a DuckLake with a PostgreSQL catalog and S3 storage: PostgreSQL on 5520 and
# SeaweedFS's S3 on 9100, in Docker. `stop` removes both and what is in them.
#
#   SEQUELIZER_LAKE_PG_PORT=5520 SEQUELIZER_LAKE_S3_PORT=9100 \
#     cargo test -p sequelizer-lake --features server-tests
set -euo pipefail

pg=sequelizer-lake-pg
s3=sequelizer-lake-s3

if [[ "${1:-}" == stop ]]; then
    docker rm -fv "$pg" "$s3" >/dev/null 2>&1 || true
    exit 0
fi

running() { [[ -n "$(docker ps -q --filter "name=^$1$")" ]]; }

if ! running "$pg"; then
    docker run -d --name "$pg" -p 127.0.0.1:5520:5432 \
        -e POSTGRES_PASSWORD=sqz -e POSTGRES_DB=lake postgres:17-alpine >/dev/null
fi

if ! running "$s3"; then
    conf="$(mktemp -d)"
    trap 'rm -rf "$conf"' EXIT
    cat >"$conf/s3.json" <<'JSON'
{"identities":[{"name":"lake","credentials":[{"accessKey":"sqzlake","secretKey":"sqzlakesecret"}],
"actions":["Admin","Read","Write","List","Tagging"]}]}
JSON
    docker create --name "$s3" -p 127.0.0.1:9100:8333 chrislusf/seaweedfs \
        server -s3 -s3.config=/etc/s3.json -dir=/data >/dev/null
    docker cp "$conf/s3.json" "$s3:/etc/s3.json" >/dev/null
    docker start "$s3" >/dev/null
fi

for _ in $(seq 60); do
    if docker exec "$pg" pg_isready -qU postgres -d lake && curl -s -o /dev/null http://127.0.0.1:9100/; then
        for _ in $(seq 30); do
            echo "s3.bucket.create -name lake" | docker exec -i "$s3" weed shell >/dev/null 2>&1 && break
            sleep 1
        done
        echo "PostgreSQL on 5520 (postgres/sqz, database lake), S3 on 9100 (sqzlake/sqzlakesecret, bucket lake)"
        exit 0
    fi
    sleep 1
done
echo "the servers didn't start" >&2
exit 1
