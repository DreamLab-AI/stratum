#!/bin/sh
# Builds the deployment workspace: the internal crates from this repository,
# with stratum-node-core and stratum-node-config taken from crates.io instead
# of from their directories here. stratum-node-cli is not a member at all:
# the image installs it from crates.io with the lock file it ships.
#
# The image build and the deployment lock file (deploy/Cargo.lock, written by
# deploy/refresh-lock.sh) both use this script, so the lock always describes
# exactly what the image compiles.
#
# Usage: registry-workspace.sh <repository root> <output directory> [registry|source]
# Only an explicit development build takes the two libraries from source.
set -eu

src=$1
out=$2
libraries=${3:-registry}
case "$libraries" in
    registry|source) ;;
    *) echo "expected registry or source for the libraries" >&2; exit 1 ;;
esac

# The unpublished crates, built from this repository. Never test support
# (stratum-fake-docker, stratum-e2e): those stay out of every image.
internal="stratum-store stratum-signer stratum-federation stratum-controller stratum-gate stratum-pod-launch stratum-work-wire stratum-instance-lock stratum-pod-proxy stratum-runner stratum-node-sdk stratum-egress stratum-memory stratum-report stratum-sessions"

if [ "$libraries" = source ]; then
    internal="$internal stratum-node-core stratum-node-config"
fi
members=""
mkdir -p "$out/crates"
for crate in $internal; do
    cp -R "$src/crates/$crate" "$out/crates/$crate"
    members="$members${members:+, }\"crates/$crate\""
done

# stratum-sessions embeds the node's default tab file at build time with
# include_str!("../../../deploy/workspace/sessions.toml"), a path outside its
# own directory: carry the file at the same relative place.
mkdir -p "$out/deploy/workspace"
cp "$src/deploy/workspace/sessions.toml" "$out/deploy/workspace/sessions.toml"

# Unreleased controller changes sometimes need the corresponding local
# libraries. Keep exactly the deployment dependency graph. The two path
# packages have no registry checksum and their test dependencies are unused.
# Cargo's --locked check rejects any change to the remaining graph.
if [ "$libraries" = source ]; then
    sed "s|^members = .*|members = [$members]|" "$src/Cargo.toml" > "$out/Cargo.toml"
    for lib in stratum-node-core stratum-node-config; do
        sed -i '/^\[dev-dependencies\]$/,/^\[/ { /^\[lints\]$/!d; }' "$out/crates/$lib/Cargo.toml"
    done
    sed '/^name = "stratum-node-\(core\|config\)"$/,/^dependencies = / { /^source = /d; /^checksum = /d; }' \
        "$src/deploy/Cargo.lock" > "$out/Cargo.lock"
    exit 0
fi

# Same manifest as the repository's, with two changes: only the internal
# crates are members, and the two published libraries lose their `path`, so
# cargo resolves them from the registry.
sed \
    -e "s|^members = .*|members = [$members]|" \
    -e 's|, path = "crates/stratum-node-core"||' \
    -e 's|, path = "crates/stratum-node-config"||' \
    "$src/Cargo.toml" > "$out/Cargo.toml"

# Fail loudly if the manifest changed shape and a substitution did not apply.
# (stratum-node-sdk keeps its path: it is an internal member.)
if grep -qE 'crates/stratum-node-(core|config)"' "$out/Cargo.toml"; then
    echo "registry-workspace.sh: a published crate is still referenced by path" >&2
    exit 1
fi
grep -qF "members = [$members]" "$out/Cargo.toml" || {
    echo "registry-workspace.sh: the members line was not rewritten" >&2
    exit 1
}
