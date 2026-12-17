#!/bin/sh
# Regenerates deploy/Cargo.lock and deploy/stratum-node-cli.sha256 after the
# workspace version has been bumped and the three published crates
# (stratum-node-core, stratum-node-config, stratum-node-cli) have been
# published to crates.io at that version. Publish them in that order: the CLI
# depends on the other two.
#
# Usage, from anywhere:   sh deploy/refresh-lock.sh
# Needs: cargo, curl, sha256sum, and network access to crates.io.
#
# What it does:
#   1. Reads the version from the STRATUM_VERSION argument in
#      deploy/Dockerfile and checks the root manifest carries the same one.
#   2. Builds the deployment workspace with registry-workspace.sh in a
#      temporary directory, seeded with the repository's own Cargo.lock.
#      Cargo then changes only what it must (the two published libraries
#      move from path to registry entries, crates that are not members drop
#      out), so the image compiles the same dependency versions the tests ran
#      against. `cargo generate-lockfile` would instead re-resolve everything
#      to whatever is newest on the day.
#   3. Proves the result is complete with a `--locked` resolution, and that
#      both libraries are registry entries with checksums at that version.
#   4. Downloads the client's archive, checks its SHA-256 against the
#      checksum in the crates.io index, and records it.
# Both outputs are written only when every step has succeeded.
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
deploy=$repo/deploy

version=$(sed -n 's/^ARG STRATUM_VERSION=\(.*\)$/\1/p' "$deploy/Dockerfile" | sort -u)
case $version in
    '' | *[!0-9A-Za-z.+-]*)
        echo "refresh-lock.sh: no single STRATUM_VERSION in deploy/Dockerfile" >&2
        exit 1
        ;;
esac
grep -qx "version = \"$version\"" "$repo/Cargo.toml" || {
    echo "refresh-lock.sh: the root Cargo.toml version is not $version" >&2
    exit 1
}
# Every place that repeats the version must already name it: all the Compose
# files' image tags, the quick start's image builds, the README's install line,
# the instance example's release directory, and the RVF sidecar's own crate
# version (the sidecar is a workspace of its own, so it is bumped by hand).
# The lines below are printed as they are, with their file names.
stale=''
# add_stale LINES: append non-empty LINES (one per line) to $stale.
add_stale() { [ -z "$1" ] || stale=$stale${stale:+
}$1; }
add_stale "$(grep -n 'image: stratum-' "$deploy"/compose*.yml "$deploy"/tenant-compose*.yml | grep -v ":$version\$" || true)"
# Only the first mention: the later ones are the upgrade notes of older releases.
add_stale "$(grep -n 'stratum-node-cli --version' "$deploy/README.md" | head -n 1 | grep -v -- "--version $version " || true)"
cli_readme=$repo/crates/stratum-node-cli/README.md
if [ -f "$cli_readme" ]; then
    add_stale "$(grep -n 'stratum-node-cli --version' "$cli_readme" | head -n 1 | sed "s|^|$cli_readme:|" | grep -v -- "--version $version " || true)"
fi
host_readme=$deploy/host/README.md
if [ -f "$host_readme" ]; then
    # Only the first one: the tenant release directory further down is deliberately older.
    add_stale "$(grep -n '^STRATUM_RELEASE_DIR=' "$host_readme" | head -n 1 | sed "s|^|$host_readme:|" | grep -v "/v$version\$" || true)"
fi
quick=$repo/docs/guides/quick-start.md
if [ -f "$quick" ]; then
    add_stale "$(grep -no 'stratum-\(runner\|report\|node\):[0-9][0-9A-Za-z.+-]*' "$quick" | sed "s|^|$quick:|" | grep -v ":$version\$" || true)"
fi
example=$deploy/examples/instance.env.example
if [ -f "$example" ]; then
    add_stale "$(grep -n '^STRATUM_RELEASE_DIR=' "$example" | sed "s|^|$example:|" | grep -v "/v$version\$" || true)"
fi
rvf=$repo/sidecars/stratum-rvf/Cargo.toml
if [ -f "$rvf" ]; then
    add_stale "$(grep -n '^version = ' "$rvf" | head -n 1 | sed "s|^|$rvf:|" | grep -v "version = \"$version\"\$" || true)"
fi
if [ -n "$stale" ]; then
    printf 'refresh-lock.sh: these lines do not name %s:\n%s\n' "$version" "$stale" >&2
    exit 1
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM

sh "$deploy/registry-workspace.sh" "$repo" "$tmp/ws"
cp "$repo/Cargo.lock" "$tmp/ws/Cargo.lock"
(
    cd "$tmp/ws"
    CARGO_TARGET_DIR=$tmp/target cargo metadata --format-version 1 >/dev/null
    CARGO_TARGET_DIR=$tmp/target cargo metadata --format-version 1 --locked >/dev/null
)

for lib in stratum-node-core stratum-node-config; do
    entry=$(grep -A3 "^name = \"$lib\"\$" "$tmp/ws/Cargo.lock")
    printf '%s\n' "$entry" | grep -qx "version = \"$version\"" &&
        printf '%s\n' "$entry" | grep -qx 'source = "registry+https://github.com/rust-lang/crates.io-index"' &&
        printf '%s\n' "$entry" | grep -q '^checksum = "[0-9a-f]\{64\}"$' || {
        echo "refresh-lock.sh: $lib $version is not a registry entry with a checksum" >&2
        exit 1
    }
done

crate=stratum-node-cli
curl -sSfL -o "$tmp/$crate.crate" "https://static.crates.io/crates/$crate/$crate-$version.crate"
archive_sha=$(sha256sum "$tmp/$crate.crate" | cut -d' ' -f1)
# Sparse index path for a name of four or more characters: first two, next
# two. One JSON object per line, one line per version.
index_sha=$(curl -sSf "https://index.crates.io/st/ra/$crate" |
    grep -F "\"vers\":\"$version\"" |
    sed -n 's/.*"cksum":"\([0-9a-f]\{64\}\)".*/\1/p')
if [ -z "$index_sha" ] || [ "$archive_sha" != "$index_sha" ]; then
    echo "refresh-lock.sh: $crate $version archive does not match the index checksum" >&2
    exit 1
fi

cp "$tmp/ws/Cargo.lock" "$deploy/Cargo.lock"
echo "$archive_sha" >"$deploy/$crate.sha256"
echo "deploy/Cargo.lock: $(sha256sum "$deploy/Cargo.lock" | cut -d' ' -f1)"
echo "deploy/$crate.sha256: $archive_sha"
