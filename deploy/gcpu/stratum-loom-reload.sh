#!/bin/bash
# stratum-loom-reload.sh: copy a newly published Loom generation into the Loom
# sidecar's data and recreate the sidecar's façade (see README.md, "The Loom
# sidecar"). Run as root by stratum-loom-reload.service. Settings come from
# /etc/stratum/loom-sidecar.env (EnvironmentFile of the unit):
#   LOOM_SOURCE_DATA     the Loom checkout's data/ that the nightly promotion publishes
#   LOOM_SOURCE_BUNDLES  the promotion's retained bundles (…/.local/state/loom/bundles)
#   LOOM_SIDECAR_ROOT    the sidecar's host directory (holds data/ and bundles/);
#                        it and every directory above it belong to root
#   LOOM_SIDECAR_USER    the node user that runs the rootless daemon
#   LOOM_SIDECAR_COMPOSE the sidecar's compose file
# Needs rsync, runuser and loom-reload-published-generation (the Loom's
# reload_published_generation binary) in /usr/local/bin.
set -euo pipefail
: "${LOOM_SOURCE_DATA:?}" "${LOOM_SOURCE_BUNDLES:?}" "${LOOM_SIDECAR_ROOT:?}" \
  "${LOOM_SIDECAR_USER:?}" "${LOOM_SIDECAR_COMPOSE:?}"
uid=$(id -u "$LOOM_SIDECAR_USER")
LOOM_SIDECAR_ROOT=${LOOM_SIDECAR_ROOT%/}
# Root writes and deletes below LOOM_SIDECAR_ROOT, so nobody else may be able to
# put a link there: both destinations, and every directory above them, are real
# directories that belong to root and that only root can write.
refuse() { echo "stratum-loom-reload: refusing: $1" >&2; exit 1; }
check_root() {
    local dir=$1 mode
    [[ $dir == /* && $(realpath -e -- "$dir") == "$dir" ]] ||
        refuse "$dir is missing, or is not an absolute path free of links"
    while :; do
        [[ $(stat -c %u -- "$dir") == 0 ]] || refuse "$dir does not belong to root"
        mode=$(stat -c %a -- "$dir")
        (( (8#$mode & 8#022) == 0 )) || refuse "$dir is writable by others than root"
        [[ $dir == / ]] && break
        dir=$(dirname -- "$dir")
    done
}
for dest in bundles data; do
    [[ -d $LOOM_SIDECAR_ROOT/$dest ]] || refuse "$LOOM_SIDECAR_ROOT/$dest is not a directory"
    check_root "$LOOM_SIDECAR_ROOT/$dest"
done
# Copy only when the source data verifies complete. The copy belongs to root: the
# sidecar mounts it read-only, so the node user only needs to read it. The modes
# are set outright: a setuid bit kept from the source would become setuid root.
/usr/local/bin/loom-reload-published-generation verify --data-dir "$LOOM_SOURCE_DATA" >/dev/null
sync_dir() {
    rsync -a --delete --delay-updates --chown=root:root \
        --chmod=D0755,F0644 "$1/" "$2/"
}
sync_dir "$LOOM_SOURCE_BUNDLES" "$LOOM_SIDECAR_ROOT/bundles"
sync_dir "$LOOM_SOURCE_DATA" "$LOOM_SIDECAR_ROOT/data"
exec /usr/local/bin/loom-reload-published-generation --data-dir "$LOOM_SIDECAR_ROOT/data" \
    --receipt /var/lib/stratum-loom/reload.json --url http://127.0.0.1:8084 -- \
    /usr/sbin/runuser -u "$LOOM_SIDECAR_USER" -- env XDG_RUNTIME_DIR="/run/user/$uid" \
    DOCKER_HOST="unix:///run/user/$uid/docker.sock" \
    docker compose -f "$LOOM_SIDECAR_COMPOSE" up -d --no-deps --force-recreate facade
