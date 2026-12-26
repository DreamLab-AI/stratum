#!/bin/bash
# stratum-loom-reload.sh: copy a newly published Loom generation into the Loom
# sidecar's data and recreate the sidecar's façade (see README.md, "The Loom
# sidecar"). Run as root by stratum-loom-reload.service. Settings come from
# /etc/stratum/loom-sidecar.env (EnvironmentFile of the unit):
#   LOOM_SOURCE_DATA     the Loom checkout's data/ that the nightly promotion publishes
#   LOOM_SOURCE_BUNDLES  the promotion's retained bundles (…/.local/state/loom/bundles)
#   LOOM_SOURCE_USER     the unprivileged user that publishes both; root reads them as this user
#   LOOM_SIDECAR_ROOT    the sidecar's host directory (holds data/ and bundles/);
#                        it and every directory above it belong to root
#   LOOM_SIDECAR_USER    the node user that runs the rootless daemon
#   LOOM_SIDECAR_COMPOSE the sidecar's compose file
# LOOM_SOURCE_USER must be able to read everything in the two source directories.
# Needs rsync, runuser and loom-reload-published-generation (the Loom's
# reload_published_generation binary) in /usr/local/bin.
# Tests: tests/stratum-loom-reload-test.sh.
set -euo pipefail
: "${LOOM_SOURCE_DATA:?}" "${LOOM_SOURCE_BUNDLES:?}" "${LOOM_SOURCE_USER:?}" "${LOOM_SIDECAR_ROOT:?}" \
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
# An unprivileged user may change the source trees at any moment, so root never
# opens a path inside them. Everything that reads them runs as LOOM_SOURCE_USER.
# The settings name that user. The owner of the directories does not decide it: a
# source replaced by a link would then choose whose files are read.
source_uid=$(id -u -- "$LOOM_SOURCE_USER") || refuse "LOOM_SOURCE_USER is not a user here"
[[ $source_uid != 0 ]] || refuse "LOOM_SOURCE_USER must be an unprivileged user"
cd /
# Copy only when the source data verifies complete. The copy belongs to root: the
# sidecar mounts it read-only, so the node user only needs to read it. The modes
# are set outright: a setuid bit kept from the source would become setuid root.
/usr/sbin/runuser -u "$LOOM_SOURCE_USER" -- \
    /usr/local/bin/loom-reload-published-generation verify --data-dir "$LOOM_SOURCE_DATA" >/dev/null
# sync_dir SOURCE DESTINATION. Only ordinary files and directories arrive:
# no -l or -D, so rsync skips links, devices, FIFOs and sockets. rsync's "remote
# shell" starts its sending side as LOOM_SOURCE_USER; root only receives. -s sends
# the path as it is, spaces included. Hard links are not kept (no -H), so each name
# arrives as its own file.
sync_dir() {
    local src=$1 dest=$2 path
    # --delete keeps a destination entry whose name the source still has, even
    # one that is skipped. So first remove anything an earlier run left that is
    # not a file or directory, and whatever sits under a name that is now neither
    # in the source.
    find "$dest" -mindepth 1 ! -type f ! -type d -delete
    /usr/sbin/runuser -u "$LOOM_SOURCE_USER" -- find "$src/" -mindepth 1 ! -type f ! -type d -printf '%P\0' |
        while IFS= read -r -d '' path; do
            [[ /$path/ != */../* ]] || refuse "unexpected path in $src"
            rm -rf -- "${dest:?}/$path"
        done
    READER=$LOOM_SOURCE_USER rsync -s -rtpgo --delete --delay-updates --chown=root:root \
        --chmod=D0755,F0644 \
        -e "sh -c 'shift; exec /usr/sbin/runuser -u \"\$READER\" -- \"\$@\"' sh" \
        "source:$src/" "$dest/"
}
sync_dir "$LOOM_SOURCE_BUNDLES" "$LOOM_SIDECAR_ROOT/bundles"
sync_dir "$LOOM_SOURCE_DATA" "$LOOM_SIDECAR_ROOT/data"
exec /usr/local/bin/loom-reload-published-generation --data-dir "$LOOM_SIDECAR_ROOT/data" \
    --receipt /var/lib/stratum-loom/reload.json --url http://127.0.0.1:8084 -- \
    /usr/sbin/runuser -u "$LOOM_SIDECAR_USER" -- env XDG_RUNTIME_DIR="/run/user/$uid" \
    DOCKER_HOST="unix:///run/user/$uid/docker.sock" \
    docker compose -f "$LOOM_SIDECAR_COMPOSE" up -d --no-deps --force-recreate facade
