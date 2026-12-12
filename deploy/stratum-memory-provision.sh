#!/usr/bin/env bash
# Provision a per-tenant database and least-privilege role inside the node's
# internal RuVector Postgres container (deploy/compose.memory.yml) and write
# the tenant's 0600 password file.
#
# Usage:
#   stratum-memory-provision.sh <pg_container_name> <owner_hex> <secrets_dir>
set -euo pipefail

PG_CONTAINER="${1:?usage: $0 <pg_container> <owner_hex> <secrets_dir>}"
OWNER_HEX="${2:?missing owner 64-hex public key}"
SECRETS_DIR="${3:?missing secrets directory}"

if ! [[ "$OWNER_HEX" =~ ^[0-9a-f]{64}$ ]]; then
  echo "error: owner_hex must be 64 lowercase hex characters" >&2
  exit 1
fi

SHORT="${OWNER_HEX:0:16}"
ROLE="stratum_t_${SHORT}"
DB="stratum_t_${SHORT}"

mkdir -p "$SECRETS_DIR"
chmod 700 "$SECRETS_DIR"
PW_FILE="${SECRETS_DIR}/${OWNER_HEX}.pgpass"
if [ ! -f "$PW_FILE" ]; then
  umask 077
  head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$PW_FILE"
  chmod 600 "$PW_FILE"
fi
PW="$(cat "$PW_FILE")"

docker exec -i "$PG_CONTAINER" psql -U stratum_admin -d postgres -v ON_ERROR_STOP=1 << SQL
DO \$\$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '${ROLE}') THEN
    EXECUTE format('CREATE ROLE %I LOGIN PASSWORD %L NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT', '${ROLE}', '${PW}');
  ELSE
    EXECUTE format('ALTER ROLE %I WITH PASSWORD %L', '${ROLE}', '${PW}');
  END IF;
END
\$\$;
SQL

if ! docker exec "$PG_CONTAINER" psql -U stratum_admin -d postgres -tAc "SELECT 1 FROM pg_database WHERE datname='${DB}'" | grep -qx 1; then
  docker exec "$PG_CONTAINER" psql -U stratum_admin -d postgres -v ON_ERROR_STOP=1 \
    -c "CREATE DATABASE \"${DB}\" OWNER \"${ROLE}\";"
fi

# The isolation: nothing but the tenant's role may connect to its database. A
# failure here stops the script (set -e) and is never masked: PostgreSQL grants
# CONNECT and TEMP on a new database to PUBLIC, so a REVOKE that did not run
# leaves the database open to every other role on the server.
docker exec "$PG_CONTAINER" psql -U stratum_admin -d "${DB}" -v ON_ERROR_STOP=1 \
  -c "REVOKE ALL ON DATABASE \"${DB}\" FROM PUBLIC;" \
  -c "GRANT ALL ON DATABASE \"${DB}\" TO \"${ROLE}\";"

# The extension is a separate call: an image without `ruvector` is tolerated
# (the database is still isolated), but said so on stderr rather than hidden.
if ! docker exec "$PG_CONTAINER" psql -U stratum_admin -d "${DB}" -v ON_ERROR_STOP=1 \
  -c "CREATE EXTENSION IF NOT EXISTS ruvector;"; then
  echo "warning: CREATE EXTENSION ruvector failed in ${DB}; the database is provisioned without it" >&2
fi

echo "provisioned db=${DB} role=${ROLE} pw_file=${PW_FILE}"
