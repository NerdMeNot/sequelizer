#!/bin/sh
# Starts the MySQL and MariaDB servers the tests use, in Docker, each on
# this Mac alone; `stop` removes them and what is in them.
#
#   scripts/test-mysql.sh            every version below
#   SEQUELIZER_MYSQL_VERSIONS="mysql:8.4" scripts/test-mysql.sh
#   scripts/test-mysql.sh stop
#
# The login is root, the password sqz. Each has a certificate for localhost
# whose CA is written to target/test-mysql-tls/ca.crt.
set -eu

ALL="mysql:8.0 mysql:8.4 mysql:9 mariadb:10.6 mariadb:11.8 mariadb:12"
VERSIONS=${SEQUELIZER_MYSQL_VERSIONS:-$ALL}

port() {
    case $1 in
        mysql:8.0) echo 5580 ;;
        mysql:8.4) echo 5584 ;;
        mysql:9) echo 5590 ;;
        mariadb:10.6) echo 5606 ;;
        mariadb:11.8) echo 5618 ;;
        mariadb:12) echo 5612 ;;
        *) echo "no port for $1" >&2; exit 1 ;;
    esac
}

name() { echo "sequelizer-$(echo "$1" | tr ':' '-')"; }

if [ "${1:-}" = stop ]; then
    for version in $ALL; do docker rm -fv "$(name "$version")" >/dev/null 2>&1 || true; done
    exit 0
fi

certs=target/test-mysql-tls
mkdir -p "$certs"
if [ ! -f "$certs/server.crt" ]; then
    openssl req -new -x509 -days 3650 -nodes -subj "/CN=Sequelizer test CA" \
        -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign \
        -out "$certs/ca.crt" -keyout "$certs/ca.key" >/dev/null 2>&1
    openssl req -new -nodes -subj /CN=localhost \
        -out "$certs/server.csr" -keyout "$certs/server.key" >/dev/null 2>&1
    printf 'subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' >"$certs/ext"
    openssl x509 -req -days 800 -in "$certs/server.csr" -CA "$certs/ca.crt" -CAkey "$certs/ca.key" \
        -CAcreateserial -extfile "$certs/ext" -out "$certs/server.crt" >/dev/null 2>&1
    # Read by the server's own user in its container.
    chmod 644 "$certs/server.key"
fi

for version in $VERSIONS; do
    docker rm -fv "$(name "$version")" >/dev/null 2>&1 || true
    # Small: six of them run side by side on a Mac.
    docker create --name "$(name "$version")" -p "127.0.0.1:$(port "$version"):3306" \
        -e MYSQL_ROOT_PASSWORD=sqz -e MARIADB_ROOT_PASSWORD=sqz "$version" \
        --innodb-buffer-pool-size=64M --performance-schema=ON --local-infile=ON \
        --ssl-ca=/etc/sqz/ca.crt --ssl-cert=/etc/sqz/server.crt --ssl-key=/etc/sqz/server.key >/dev/null
    docker cp -q "$certs" "$(name "$version"):/etc/sqz"
    docker start "$(name "$version")" >/dev/null
done

for version in $VERSIONS; do
    client=mysql
    case $version in mariadb:*) client=mariadb ;; esac
    tries=0
    until docker exec "$(name "$version")" "$client" -h127.0.0.1 -uroot -psqz -e 'SELECT 1' >/dev/null 2>&1; do
        tries=$((tries + 1))
        [ "$tries" -lt 90 ] || { echo "$version never answered" >&2; exit 1; }
        sleep 1
    done
    echo "$version on 127.0.0.1:$(port "$version")"
done
