#!/bin/sh
# Run the relay director's database tests against a fresh, loopback-only PostgreSQL 17.
set -eu
umask 077
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
container=
cleanup() {
    if [ -n "$container" ]; then
        docker rm -f "$container" >/dev/null || :
    fi
    rm -f "$tmp/postgres.env" "$tmp/director.json"
    rmdir "$tmp"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

printf 'POSTGRES_PASSWORD=%s\n' "$(openssl rand -hex 32)" > "$tmp/postgres.env"
container=$(docker run -d --rm --env-file "$tmp/postgres.env" \
    --tmpfs /var/lib/postgresql/data:rw,size=192m -p 127.0.0.1::5432 postgres:17-alpine)
attempts=0
until docker exec "$container" pg_isready -q -h 127.0.0.1 -U postgres; do
    attempts=$((attempts + 1))
    if [ "$attempts" -ge 60 ]; then
        echo 'PostgreSQL did not become ready' >&2
        exit 1
    fi
    sleep 1
done

sql() { docker exec -i "$container" psql -X -Atq -v ON_ERROR_STOP=1 -U postgres -d postgres; }
sql < crates/ruca-relay-edge/sql/director.sql > /dev/null
cluster=$(printf '%s\n' 'SELECT id FROM ruca_relay.cluster WHERE singleton' | sql)
password=$(openssl rand -hex 32)
sql <<SQL
CREATE ROLE director LOGIN PASSWORD '$password';
GRANT USAGE ON SCHEMA ruca_relay TO director;
GRANT SELECT ON ruca_relay.cluster, ruca_relay.placements TO director;
GRANT INSERT ON ruca_relay.placements TO director;
SQL
address=$(docker port "$container" 5432/tcp)
port=${address##*:}
printf '{"clusterId":"%s","port":%s,"database":"postgres","user":"director","password":"%s"}\n' \
    "$cluster" "$port" "$password" > "$tmp/director.json"
RUCA_TEST_DIRECTOR_POSTGRES_FILE="$tmp/director.json" \
    cargo test --locked -p ruca-relay-edge --lib "$@" -- --include-ignored
