#!/bin/sh
# Starts the PostgreSQL servers the sequelizer-pg server tests expect:
# every supported major, 14 to 18, on 127.0.0.1:55<major> (5514 … 5518), user and
# password as in crates/sequelizer-pg/tests/server.rs, TLS on with a
# certificate from a throwaway CA (its certificate in target/test-tls/ca.crt). Also an SSH bastion on 127.0.0.1:2222
# (user `tunnel`) that reaches the servers by container name, for the
# tunnel tests; its client key and host key fingerprint are written to
# target/test-ssh/.
#
#   scripts/test-servers.sh          start (or restart) them all
#   scripts/test-servers.sh stop     remove the containers and their data
#
# Then, for each port: SEQUELIZER_PG_PORT=5514 cargo test -p sequelizer-pg --features server-tests
set -eu

versions="${SEQUELIZER_PG_VERSIONS:-14 15 16 17 18}"

if [ "${1:-}" = "stop" ]; then
    for v in $versions; do docker rm -fv "sequelizer-pg$v" >/dev/null 2>&1 || true; done
    docker rm -fv sequelizer-ssh >/dev/null 2>&1 || true
    docker network rm sequelizer-net >/dev/null 2>&1 || true
    exit 0
fi

certs=$(mktemp -d)
trap 'rm -rf "$certs"' EXIT
# A throwaway CA, and the servers' certificate signed by it, so a test can
# trust a chosen CA file (verify-full against localhost). The CA's
# certificate is kept in target/test-tls/ca.crt for the tests; its key is not.
tls_dir="$(cd "$(dirname "$0")/.." && pwd)/target/test-tls"
mkdir -p "$tls_dir"
openssl req -new -x509 -days 30 -nodes -subj "/CN=Sequelizer test CA" \
    -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign \
    -out "$certs/ca.crt" -keyout "$certs/ca.key" >/dev/null 2>&1
openssl req -new -nodes -subj /CN=localhost \
    -out "$certs/server.csr" -keyout "$certs/server.key" >/dev/null 2>&1
printf 'subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' >"$certs/ext"
openssl x509 -req -days 30 -in "$certs/server.csr" -CA "$certs/ca.crt" -CAkey "$certs/ca.key" \
    -CAcreateserial -extfile "$certs/ext" -out "$certs/server.crt" >/dev/null 2>&1
cp "$certs/ca.crt" "$tls_dir/ca.crt"

for v in $versions; do
    name="sequelizer-pg$v"
    docker rm -fv "$name" >/dev/null 2>&1 || true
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
    # Where the server keeps its files: the image moved it in 18.
    data=$(docker exec "$name" psql -U postgres -qAt -c 'SHOW data_directory')
    docker cp "$certs/server.crt" "$name:$data/server.crt"
    docker cp "$certs/server.key" "$name:$data/server.key"
    docker exec -u 0 "$name" sh -c "chown postgres $data/server.crt $data/server.key && chmod 600 $data/server.key"
    docker exec "$name" psql -U postgres -qAt \
        -c "ALTER SYSTEM SET ssl = on" -c "SELECT pg_reload_conf()" >/dev/null
    # Optimise reads pg_stat_statements, which loads only at start.
    docker exec "$name" psql -U postgres -qAt \
        -c "ALTER SYSTEM SET shared_preload_libraries = 'pg_stat_statements'" >/dev/null
    # The tests make dozens of databases: without this their log alone may
    # take a gigabyte a server.
    docker exec "$name" psql -U postgres -qAt \
        -c "ALTER SYSTEM SET max_wal_size = '64MB'" \
        -c "ALTER SYSTEM SET min_wal_size = '32MB'" \
        -c "ALTER SYSTEM SET max_connections = 300" >/dev/null
    docker restart "$name" >/dev/null
    until docker exec "$name" pg_isready -U postgres -q 2>/dev/null; do sleep 1; done
    echo "$name: $(docker exec "$name" psql -U postgres -qAt -c 'SHOW server_version') on 127.0.0.1:55$v, ssl $(docker exec "$name" psql -U postgres -qAt -c 'SHOW ssl')"
done

# The bastion: sshd (`tunnel` signs in with a key, `typed` with a password;
# each server's socket in /run/pg<major>) with forwarding on and one ed25519 host key, so the
# fingerprint the tests trust is the one it presents. Per-source penalties
# are off: a test presents an unknown key on purpose, and the penalty that
# earns would drop the next run's connections for about 20 s.
ssh_dir="$(cd "$(dirname "$0")/.." && pwd)/target/test-ssh"
mkdir -p "$ssh_dir"
rm -f "$ssh_dir/id_ed25519" "$ssh_dir/id_ed25519.pub"
ssh-keygen -q -t ed25519 -N "" -C sequelizer-tests -f "$ssh_dir/id_ed25519"
docker network create sequelizer-net >/dev/null 2>&1 || true
for v in $versions; do docker network connect sequelizer-net "sequelizer-pg$v" 2>/dev/null || true; done
docker rm -fv sequelizer-ssh >/dev/null 2>&1 || true
docker run -d --name sequelizer-ssh --network sequelizer-net -p 127.0.0.1:2222:22 alpine:3 sh -c '
    apk add --no-cache openssh socat >/dev/null &&
    ssh-keygen -q -t ed25519 -N "" -f /etc/ssh/ssh_host_ed25519_key &&
    adduser -D -s /bin/sh tunnel && passwd -u tunnel >/dev/null 2>&1;
    adduser -D -s /bin/sh typed && echo "typed:sqz tunnel" | chpasswd >/dev/null 2>&1;
    for v in 14 15 16 17 18; do
        mkdir -p /run/pg$v &&
        socat "UNIX-LISTEN:/run/pg$v/.s.PGSQL.5432,fork,mode=666" "TCP:sequelizer-pg$v:5432" &
    done;
    mkdir -p /home/tunnel/.ssh && chmod 700 /home/tunnel/.ssh &&
    touch /ready-for-key && while [ ! -s /home/tunnel/.ssh/authorized_keys ]; do sleep 0.2; done;
    printf "%s\n" "HostKey /etc/ssh/ssh_host_ed25519_key" "AllowTcpForwarding yes" \
        "AllowStreamLocalForwarding yes" "PasswordAuthentication no" "PerSourcePenalties no" \
        "MaxStartups 100" "Match User typed" "    PasswordAuthentication yes" > /etc/ssh/tests_config;
    exec /usr/sbin/sshd -D -e -f /etc/ssh/tests_config' >/dev/null
tries=0
until docker exec sequelizer-ssh test -f /ready-for-key 2>/dev/null; do
    tries=$((tries + 1))
    [ "$tries" -lt 120 ] || { echo "sequelizer-ssh did not start" >&2; exit 1; }
    sleep 1
done
docker cp "$ssh_dir/id_ed25519.pub" sequelizer-ssh:/home/tunnel/.ssh/authorized_keys
docker exec sequelizer-ssh sh -c 'chown -R tunnel /home/tunnel/.ssh && chmod 600 /home/tunnel/.ssh/authorized_keys'
docker exec sequelizer-ssh ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub | awk '{ print $2 }' > "$ssh_dir/host-fingerprint"
# Its key, not just the port: Docker answers on the port before sshd does.
tries=0
until ssh-keyscan -T 2 -t ed25519 -p 2222 127.0.0.1 2>/dev/null | grep -q ssh-ed25519; do
    tries=$((tries + 1))
    [ "$tries" -lt 60 ] || { echo "sequelizer-ssh does not answer" >&2; exit 1; }
    sleep 0.5
done
echo "sequelizer-ssh: bastion on 127.0.0.1:2222, host key $(cat "$ssh_dir/host-fingerprint")"
