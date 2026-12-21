#!/bin/bash
# stratum-loom-reload.sh: copy a newly published Loom generation into the Loom
# sidecar's data and recreate the sidecar's façade (see README.md, "The Loom
# sidecar"). Run as root by stratum-loom-reload.service. Settings come from
# /etc/stratum/loom-sidecar.env (EnvironmentFile of the unit):
#   LOOM_SOURCE_DATA     the Loom checkout's data/ that the nightly promotion publishes
#   LOOM_SOURCE_BUNDLES  the promotion's retained bundles (…/.local/state/loom/bundles)
#   LOOM_SIDECAR_ROOT    the sidecar's host directory (holds data/ and bundles/)
#   LOOM_SIDECAR_USER    the node user that runs the rootless daemon
#   LOOM_SIDECAR_COMPOSE the sidecar's compose file
# Needs rsync, runuser and loom-reload-published-generation (the Loom's
# reload_published_generation binary) in /usr/local/bin.
set -euo pipefail
: "${LOOM_SOURCE_DATA:?}" "${LOOM_SOURCE_BUNDLES:?}" "${LOOM_SIDECAR_ROOT:?}" \
  "${LOOM_SIDECAR_USER:?}" "${LOOM_SIDECAR_COMPOSE:?}"
uid=$(id -u "$LOOM_SIDECAR_USER")
# Copy only a source generation that verifies complete.
/usr/local/bin/loom-reload-published-generation verify --data-dir "$LOOM_SOURCE_DATA" >/dev/null
sync_dir() {
    rsync -a --delete --delay-updates --chown="$LOOM_SIDECAR_USER:$LOOM_SIDECAR_USER" \
        --chmod=Da+rx,Fa+r "$1/" "$2/"
}
sync_dir "$LOOM_SOURCE_BUNDLES" "$LOOM_SIDECAR_ROOT/bundles"
sync_dir "$LOOM_SOURCE_DATA" "$LOOM_SIDECAR_ROOT/data"
exec /usr/local/bin/loom-reload-published-generation --data-dir "$LOOM_SIDECAR_ROOT/data" \
    --receipt /var/lib/stratum-loom/reload.json --url http://127.0.0.1:8084 -- \
    /usr/sbin/runuser -u "$LOOM_SIDECAR_USER" -- env XDG_RUNTIME_DIR="/run/user/$uid" \
    DOCKER_HOST="unix:///run/user/$uid/docker.sock" \
    docker compose -f "$LOOM_SIDECAR_COMPOSE" up -d --no-deps --force-recreate facade
