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

# The password travels as SQL text, so before any statement that carries it the
# same session turns off every server-log path for statement text (issue #110):
# log_statement (default none, but a server may set ddl or all), the failing-
# statement log (log_min_error_statement defaults to ERROR), the duration logs
# (log_min_duration_statement and log_min_duration_sample, which print the text
# of a slow statement), and the QUERY and CONTEXT lines of an error message
# (log_error_verbosity), the sampled-transaction log (log_transaction_sample_rate),
# the statistics views (pg_stat_statements keeps utility text, and
# pg_stat_activity shows the running statement to superusers). All are
# superuser-settable per session; pg_stat_statements.track is accepted as a
# placeholder when that module is not loaded. ON_ERROR_STOP makes a refused SET
# end the session before the next line is sent to the server, so the password
# statement is never sent with logging on. -X skips any psqlrc; ECHO none keeps
# psql from echoing what it sends, and VERBOSITY terse with SHOW_CONTEXT never
# keep the server's CONTEXT line (which quotes a failed EXECUTE) off psql's own
# standard error.
docker exec -i "$PG_CONTAINER" psql -X -U stratum_admin -d postgres -v ON_ERROR_STOP=1 << SQL
\set ECHO none
\set VERBOSITY terse
\set SHOW_CONTEXT never
SET log_statement = 'none';
SET log_min_error_statement = 'panic';
SET log_min_duration_statement = -1;
SET log_min_duration_sample = -1;
SET log_error_verbosity = 'terse';
SET log_transaction_sample_rate = 0;
SET pg_stat_statements.track = 'none';
SET track_activities = off;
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

# Captured, not piped to `grep -q`: under pipefail that exit code can race.
db_exists=$(docker exec "$PG_CONTAINER" psql -U stratum_admin -d postgres -tAc "SELECT 1 FROM pg_database WHERE datname='${DB}'" || true)
if [ "$db_exists" != 1 ]; then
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
