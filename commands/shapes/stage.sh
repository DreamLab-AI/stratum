#!/bin/sh
# Build Sculta from its pinned source and, when asked, fetch and verify Bob.
#
#   ./stage.sh OUT [--with-bob]
#
# Writes OUT/bin/sculta and OUT/share/doc/sculta/{LICENSE,SOURCE,
# sculta-source.tar.gz}: the archive is the source tree at the pinned commit
# with every locked dependency, the corresponding source GPL-3.0 asks for.
# With --with-bob, also OUT/libexec/stratum-shapes/bob (kept off PATH on
# purpose: only stratum-shape-render starts it) and
# OUT/share/doc/bob/{LICENSE,SOURCE}.
# Needs git, cargo, tar and sha256sum; --with-bob also needs curl. Contacts
# github.com and crates.io, and for Bob also GitHub's release download host
# and raw.githubusercontent.com.
set -eu

[ $# -ge 1 ] || { echo "usage: $0 OUT [--with-bob]" >&2; exit 2; }
case $1 in -*) echo "usage: $0 OUT [--with-bob]" >&2; exit 2 ;; esac
out=$1
with_bob=no
[ "${2:-}" = "--with-bob" ] && with_bob=yes
[ $# -le 2 ] && { [ $# -eq 1 ] || [ "$with_bob" = yes ]; } || { echo "usage: $0 OUT [--with-bob]" >&2; exit 2; }

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
pin() { # pin SECTION KEY
  awk -v section="[$1]" -v key="$2" '
    $0 == section { on = 1; next }
    /^\[/ { on = 0 }
    on && $1 == key { gsub(/"/, "", $3); print $3; exit }
  ' "$here/pins.toml"
}

mkdir -p "$out/bin" "$out/share/doc/sculta"
out=$(CDPATH= cd -- "$out" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

repo=$(pin sculta repository)
commit=$(pin sculta commit)
git init -q "$work/sculta"
git -C "$work/sculta" fetch -q --depth 1 "$repo" "$commit"
git -C "$work/sculta" checkout -q FETCH_HEAD
[ "$(git -C "$work/sculta" rev-parse HEAD)" = "$commit" ] || { echo "stage: Sculta is not at $commit" >&2; exit 1; }
CARGO_TARGET_DIR="$work/target" cargo build --release --locked -p sculta-cli --manifest-path "$work/sculta/Cargo.toml"
install -m 0755 "$work/target/release/sculta" "$out/bin/sculta"
install -m 0644 "$work/sculta/LICENSE" "$out/share/doc/sculta/LICENSE"
cargo vendor --locked --manifest-path "$work/sculta/Cargo.toml" "$work/sculta/vendor" > "$work/sculta/vendor-config.toml"
tar -czf "$out/share/doc/sculta/sculta-source.tar.gz" --exclude=.git -C "$work" sculta
printf 'Sculta %s, %s\nBuilt from %s at commit %s with cargo build --release --locked -p sculta-cli.\nsculta-source.tar.gz beside this note is the corresponding source of bin/sculta:\nthat tree, with every locked dependency under vendor/. To build from it offline,\nappend vendor-config.toml to .cargo/config.toml in the tree.\n' \
  "$(pin sculta version)" "$(pin sculta licence)" "$repo" "$commit" > "$out/share/doc/sculta/SOURCE"
chmod 0644 "$out/share/doc/sculta/SOURCE" "$out/share/doc/sculta/sculta-source.tar.gz"

if [ "$with_bob" = yes ]; then
  mkdir -p "$out/share/doc/bob"
  repo=$(pin bob repository)
  version=$(pin bob version)
  commit=$(pin bob commit)
  want=$(pin bob sha256)
  curl -fsSL -o "$work/bob" "$repo/releases/download/v$version/$(pin bob asset)"
  got=$(sha256sum "$work/bob" | cut -d' ' -f1)
  [ "$got" = "$want" ] || { echo "stage: Bob has SHA-256 $got, not the pinned $want" >&2; exit 1; }
  curl -fsSL -o "$work/bob-licence" "https://raw.githubusercontent.com/${repo#https://github.com/}/$commit/LICENSE"
  mkdir -p "$out/libexec/stratum-shapes"
  install -m 0755 "$work/bob" "$out/libexec/stratum-shapes/bob"
  install -m 0644 "$work/bob-licence" "$out/share/doc/bob/LICENSE"
  printf 'Bob %s, %s\nThe release binary of %s (tag v%s, commit %s), SHA-256 %s.\nIt was not rebuilt from source. Never run it directly, even for its help:\nonly stratum-shape-render starts it, in a sandbox.\n' \
    "$version" "$(pin bob licence)" "$repo" "$version" "$commit" "$want" > "$out/share/doc/bob/SOURCE"
  chmod 0644 "$out/share/doc/bob/SOURCE"
fi
echo "staged in $out"
