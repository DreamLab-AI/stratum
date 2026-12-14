#!/usr/bin/env bash
# Back up and restore the members' memory databases held by the node's internal
# RuVector Postgres container (deploy/compose.memory.yml).
#
#   dump    one encrypted pg_dump per member database, beside the node backup
#   restore one member's database, from one encrypted dump, onto a fresh volume
#   count   the number of rows in one member's memory_entries table (no values)
#
# Usage:
#   stratum-memory-backup.sh dump    <pg_container> <recipients_file> <dest_dir>
#   stratum-memory-backup.sh restore <pg_container> <identity_file> <secrets_dir> <owner_hex> <dump_file>
#   stratum-memory-backup.sh count   <pg_container> <owner_hex>
#
# What it does and does not do:
#   * Every command runs `pg_dump`, `pg_restore` or `psql` inside the container
#     as the container's administrator role (POSTGRES_USER, `stratum_admin`) over
#     the container's local Unix socket, the same arrangement
#     stratum-memory-provision.sh uses. No password is read, passed or exported;
#     `-w` makes a server that asks for one fail instead of waiting.
#   * The plaintext dump is a pipe from `pg_dump` (custom format, on standard
#     output) into `age`. It is never written to a file, and never to a terminal.
#   * `age` reads recipients from a file (-R) and the identity from a file (-i),
#     so no key is an argument value. The identity file must be mode 0600 or 0400.
#   * An encrypted dump is written to `<name>.partial` with umask 077 and renamed
#     only when the whole pipeline succeeded, so a failed dump leaves no file that
#     looks complete.
#   * A restore provisions the member's role and database first (the sibling
#     stratum-memory-provision.sh), then loads the dump in one transaction.
set -euo pipefail
umask 077

ADMIN_ROLE="stratum_admin"
HERE="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"

die() { echo "error: $*" >&2; exit 1; }

usage() {
  sed -n '/^# Usage:/,/^#   stratum-memory-backup.sh count/p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2
  exit 2
}

# The database a member's key maps to, exactly as stratum-memory-provision.sh
# names it: stratum_t_ and the first 16 hex characters of the 64-hex key.
db_for_owner() {
  local owner="$1"
  [[ "$owner" =~ ^[0-9a-f]{64}$ ]] || die "owner_hex must be 64 lowercase hex characters"
  printf 'stratum_t_%s' "${owner:0:16}"
}

# Row count of public.memory_entries. Prints "unavailable" when the table does
# not exist yet (a member whose memory server never started). Two statements,
# because Postgres resolves every relation a statement names before it runs
# any of it: one statement that both tests for the table and counts its rows
# fails with "relation does not exist" when the table is absent.
rows_in() {
  local pg="$1" db="$2" present n
  present="$(docker exec "$pg" psql -U "$ADMIN_ROLE" -w -d "$db" -v ON_ERROR_STOP=1 -tAc \
    "SELECT to_regclass('public.memory_entries') IS NOT NULL")" || return 1
  case "$present" in
    f) printf 'unavailable'; return 0 ;;
    t) ;;
    *) return 1 ;;
  esac
  n="$(docker exec "$pg" psql -U "$ADMIN_ROLE" -w -d "$db" -v ON_ERROR_STOP=1 -tAc \
    "SELECT count(*) FROM public.memory_entries")" || return 1
  [[ "$n" =~ ^[0-9]+$ ]] || return 1
  printf '%s' "$n"
}

cmd_dump() {
  local pg="${1:?missing pg_container}" recipients="${2:?missing recipients_file}" dest="${3:?missing dest_dir}"
  [ -f "$recipients" ] && [ -r "$recipients" ] || die "recipients file not readable: $recipients"
  grep -qE '^[^#[:space:]]' "$recipients" || die "recipients file holds no recipient: $recipients"
  [ -d "$dest" ] || die "destination directory does not exist: $dest"

  local dbs db out rows count=0
  dbs="$(docker exec "$pg" psql -U "$ADMIN_ROLE" -w -d postgres -v ON_ERROR_STOP=1 -tAc \
    "SELECT datname FROM pg_database WHERE datname ~ '^stratum_t_[0-9a-f]{16}\$' ORDER BY datname")"
  while IFS= read -r db; do
    [ -n "$db" ] || continue
    out="${dest}/memory-${db}.dump.age"
    rm -f -- "${out}.partial"
    # No -t and no -i: a terminal would corrupt the binary stream, and pg_dump
    # reads nothing from standard input.
    if ! docker exec "$pg" pg_dump -U "$ADMIN_ROLE" -w --format=custom --dbname="$db" \
      | age --encrypt --recipients-file "$recipients" > "${out}.partial"; then
      rm -f -- "${out}.partial"
      die "dump of ${db} failed; nothing was kept for it"
    fi
    chmod 0600 -- "${out}.partial"
    mv -f -- "${out}.partial" "$out"
    rows="$(rows_in "$pg" "$db")" || rows="unread"
    echo "dumped db=${db} file=${out} rows_after_dump=${rows}"
    count=$((count + 1))
  done <<< "$dbs"
  echo "dumped ${count} member database(s); each dump is its own snapshot, taken at its own time"
}

cmd_restore() {
  local pg="${1:?missing pg_container}" identity="${2:?missing identity_file}" secrets="${3:?missing secrets_dir}"
  local owner="${4:?missing owner_hex}" dump="${5:?missing dump_file}"
  local db mode existing
  db="$(db_for_owner "$owner")"
  [ -f "$dump" ] && [ -r "$dump" ] || die "dump file not readable: $dump"
  [ -f "$identity" ] && [ -r "$identity" ] || die "identity file not readable: $identity"
  mode="$(stat -c '%a' -- "$identity")"
  [ "$mode" = "600" ] || [ "$mode" = "400" ] || die "identity file must be mode 0600 or 0400, found ${mode}"

  # Role, database, isolation (REVOKE from PUBLIC), extension, and the password
  # file: reused if it is already in the secrets directory, made if not.
  "${HERE}/stratum-memory-provision.sh" "$pg" "$owner" "$secrets"

  # A member's memory server creates the table when it starts, so a table that
  # exists means a server ran here, and the archive's CREATE TABLE would fail.
  existing="$(rows_in "$pg" "$db")" || die "could not read ${db}"
  [ "$existing" = "unavailable" ] \
    || die "${db} already has a memory_entries table (${existing} rows); restore only onto a fresh memory volume, before any member's memory server starts"

  # age releases data in authenticated chunks and notices a file cut off at the
  # end only when it reaches the end. Decrypt the whole file once, to nowhere,
  # so a truncated or wrong-identity file is refused before pg_restore commits.
  age --decrypt --identity "$identity" "$dump" >/dev/null \
    || die "could not decrypt ${dump} with the identity given; nothing was restored"

  # `-i` keeps the container's standard input open for the pipe.
  # --single-transaction makes the load all or nothing, and implies
  # --exit-on-error. The archive's CREATE EXTENSION is IF NOT EXISTS, so the
  # extension provisioning made stays. pg_restore reads a pipe only when it is
  # not asked for parallel jobs, so --jobs is not used.
  if ! age --decrypt --identity "$identity" "$dump" \
    | docker exec -i "$pg" pg_restore -U "$ADMIN_ROLE" -w --dbname="$db" \
      --single-transaction; then
    die "restore of ${db} failed; the transaction was rolled back, so ${db} is as provisioned"
  fi
  local rows
  rows="$(rows_in "$pg" "$db")" || die "${db} was restored, but its rows could not be counted"
  echo "restored db=${db} rows=${rows}"
}

cmd_count() {
  local pg="${1:?missing pg_container}" owner="${2:?missing owner_hex}" db
  db="$(db_for_owner "$owner")"
  local rows
  rows="$(rows_in "$pg" "$db")" || die "could not read ${db}"
  echo "db=${db} rows=${rows}"
}

case "${1:-}" in
  dump) shift; [ $# -eq 3 ] || usage; cmd_dump "$@" ;;
  restore) shift; [ $# -eq 5 ] || usage; cmd_restore "$@" ;;
  count) shift; [ $# -eq 2 ] || usage; cmd_count "$@" ;;
  *) usage ;;
esac
