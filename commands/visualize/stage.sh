#!/bin/sh
# Stage the pinned Visualize release: fetch its source archive, check the
# digest, unpack it without the gallery (but for the two pictures a tool
# reads), install its locked packages, and check the result file for file.
#
#   ./stage.sh OUT [ARCHIVE]
#
# Writes OUT/lib/visualize (the tool, with node_modules) and
# OUT/share/doc/visualize/{LICENSE,SOURCE,MANIFEST,third-party/}. ARCHIVE is
# a copy of the source archive fetched earlier; without it the script
# downloads one.
#
# Needs curl, tar, sha256sum, awk, find, sort, node and npm, and Node of the
# pinned major version or newer (VISUALIZE_UNSUPPORTED_NODE=1 lets an older
# one through, as it does for the launcher). Contacts codeload.github.com for
# the archive and registry.npmjs.org for the packages in the tool's own
# package-lock.json, each checked by npm against the hash recorded there. No
# package's install script runs. Nothing else is fetched: no browser, no
# voice model and no development package.
#
# Everything is built in a folder inside OUT, npm's cache included, and moved
# into place only when the tree matches `tree_sha256` in pins.toml. A run
# that fails removes that folder and leaves OUT as it found it, except that
# a tree with the wrong digest leaves its manifest as OUT/MANIFEST.refused
# for comparison. Nothing is written outside OUT.
#
# MANIFEST has one `SHA-256  ./path` line for each regular file of the tree in
# byte order of path, then one `link TARGET  ./path` line for each symbolic
# link. A name with a backslash, a line feed or a carriage return, and a
# link whose target has two spaces together, would make a line ambiguous and
# stop the run; the launcher refuses the same. Its own SHA-256 is `tree_sha256`; the launcher recomputes it before
# every run. The digest is of the tree npm makes on Linux x86-64: another
# platform installs other packages and is refused here.
set -eu
umask 022

if [ $# -lt 1 ] || [ $# -gt 2 ]; then echo "usage: $0 OUT [ARCHIVE]" >&2; exit 2; fi
case $1 in -*) echo "usage: $0 OUT [ARCHIVE]" >&2; exit 2 ;; esac
out=$1
archive=${2:-}

here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
pin() { # pin KEY
  awk -v key="$1" '
    $0 == "[visualize]" { on = 1; next }
    /^\[/ { on = 0 }
    on && $1 == key { gsub(/"/, "", $3); print $3; exit }
  ' "$here/pins.toml"
}
repo=$(pin repository)
commit=$(pin commit)
version=$(pin version)
want=$(pin archive_sha256)
want_lock=$(pin lock_sha256)
want_tree=$(pin tree_sha256)
node_major=$(pin node_major)

for tool in curl tar sha256sum awk find sort node npm; do
  command -v "$tool" >/dev/null || { echo "stage: $tool is not on PATH" >&2; exit 1; }
done
have=$(node --version)
major=${have#v}
major=${major%%.*}
case $major in '' | *[!0-9]*) echo "stage: cannot read the Node version from: $have" >&2; exit 1 ;; esac
if [ "$major" -lt "$node_major" ]; then
  if [ "${VISUALIZE_UNSUPPORTED_NODE:-}" = 1 ]; then
    echo "stage: Node $have is older than the $node_major that Visualize $version asks for; going on because VISUALIZE_UNSUPPORTED_NODE=1" >&2
  else
    echo "stage: Visualize $version needs Node $node_major or newer; this is $have. Nothing was written. Set VISUALIZE_UNSUPPORTED_NODE=1 to stage with it anyway" >&2
    exit 1
  fi
fi

made_out=
[ -d "$out" ] || { mkdir -p "$out"; made_out=1; }
out=$(CDPATH='' cd -- "$out" && pwd)
tree=$out/lib/visualize
doc=$out/share/doc/visualize
work=
finish() {
  [ -z "$work" ] || rm -rf "$work"
  [ -z "$made_out" ] || rmdir "$out" 2>/dev/null || :
}
trap finish EXIT
trap 'exit 1' HUP INT TERM
for taken in "$tree" "$doc"; do
  [ ! -e "$taken" ] || { echo "stage: $taken exists; use a fresh OUT" >&2; exit 1; }
done
work=$(mktemp -d "$out/.stage.XXXXXX")
chmod 0755 "$work"

if [ -z "$archive" ]; then
  archive=$work/visualize.tar.gz
  curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
    --output "$archive" "https://codeload.github.com/${repo#https://github.com/}/tar.gz/$commit"
fi
got=$(sha256sum "$archive" | cut -d' ' -f1)
[ "$got" = "$want" ] || { echo "stage: the archive has SHA-256 $got, not the pinned $want. Nothing was written" >&2; exit 1; }

# The gallery (published lessons, films and the site) and .github (pictures
# for the README) are about 83 MB. The offered tools read two files of
# them: `critique look` sets one of these two pictures of a published lesson
# on its sheets as the standard to compare with, and stops without it.
mkdir "$work/visualize" "$work/doc"
tar -xzf "$archive" --strip-components=1 -C "$work/visualize" --anchored \
  --exclude="Visualize-$commit/gallery" --exclude="Visualize-$commit/.github"
tar -xzf "$archive" --strip-components=1 -C "$work/visualize" \
  "Visualize-$commit/gallery/previews/turbofan-studio.webp" \
  "Visualize-$commit/gallery/previews/multiagent-orchestration.webp"
[ -f "$work/visualize/package-lock.json" ] || { echo "stage: the archive did not unpack as expected" >&2; exit 1; }
got=$(sha256sum "$work/visualize/package-lock.json" | cut -d' ' -f1)
[ "$got" = "$want_lock" ] || { echo "stage: package-lock.json has SHA-256 $got, not the pinned $want_lock" >&2; exit 1; }

# The same command the tool's own setup script runs, here and never in a
# workspace: locked versions, hashes checked, no install scripts, no
# development packages (which are the narrator's). The cache is this run's
# own, so every package is fetched and checked afresh.
(cd "$work/visualize" && npm ci --ignore-scripts --no-audit --no-fund --omit=dev --cache "$work/npm-cache")
# npm's own record of what it installed; it repeats package-lock.json, no
# tool reads it, and leaving it out keeps the tree the same across npm versions.
rm -f "$work/visualize/node_modules/.package-lock.json"

cr=$(printf '\r')
odd=$(cd "$work/visualize" && {
  find . -name '*\\*' -o -name "*$cr*" -o -name '*
*'
  find . -type l \( -lname '*  *' -o -lname '*\\*' -o -lname "*$cr*" -o -lname '*
*' \)
} | head -n 1)
[ -z "$odd" ] || { echo "stage: the manifest cannot hold the name or link target of $odd" >&2; exit 1; }
(
  cd "$work/visualize"
  find . -type f | LC_ALL=C sort | tr '\n' '\0' | xargs -0 sha256sum
  find . -type l -printf 'link %l  %p\n' | LC_ALL=C sort
) > "$work/doc/MANIFEST"
other=$(cd "$work/visualize" && find . ! -type f ! -type d ! -type l | head -n 1)
[ -z "$other" ] || { echo "stage: $other is neither a file, a folder nor a link" >&2; exit 1; }
got=$(sha256sum "$work/doc/MANIFEST" | cut -d' ' -f1)
if [ "$got" != "$want_tree" ]; then
  kept=$out/MANIFEST.refused
  cp "$work/doc/MANIFEST" "$kept"
  echo "stage: the staged tree has the manifest SHA-256 $got, not the pinned $want_tree." >&2
  echo "stage: the pin is of the tree npm makes on Linux x86-64; this is $(uname -sm) with npm $(npm --version)." >&2
  echo "stage: npm leaves out an optional package it could not fetch (the esbuild program is one) and reports no error; if lines are missing, run again." >&2
  echo "stage: no tree was written. Its manifest is kept as $kept to compare with a good one" >&2
  made_out=
  exit 1
fi

install -m 0644 "$work/visualize/LICENSE" "$work/doc/LICENSE"
mkdir "$work/doc/third-party"
for text in "$here"/third-party/*; do
  install -m 0644 "$text" "$work/doc/third-party/"
done
cat > "$work/doc/SOURCE" <<EOF
Visualize $version, $(pin licence)
The source archive of $repo at commit $commit
(SHA-256 $want), unpacked without gallery/ and .github/
except gallery/previews/turbofan-studio.webp and
gallery/previews/multiagent-orchestration.webp, which a tool reads,
with the packages of its package-lock.json (SHA-256 $want_lock)
installed by npm ci --ignore-scripts --omit=dev, and without npm's own
node_modules/.package-lock.json. No other file of it is changed or removed.
MANIFEST (SHA-256 $want_tree) lists every file of
lib/visualize with its SHA-256.

Licences. Each of the 32 packages under lib/visualize/node_modules holds its
own licence file except three: puppeteer-core and @puppeteer/browsers
(Apache-2.0) and @esbuild/linux-x64 (MIT; the esbuild package beside it holds
the text). puppeteer-core also contains rxjs, mitt, parsel-js and
urlpattern-polyfill in lib/third_party; each of those files begins with its
own licence and copyright lines. The esbuild program is built with Go and
contains Go's runtime and library (BSD-3-Clause). third-party/ here holds
the texts the packages lack, Go's among them, as their projects publish them; third-party/README.md says
where each was taken from. Pass third-party/ and LICENSE on with the tree.
EOF
chmod 0644 "$work/doc/MANIFEST" "$work/doc/SOURCE"

mkdir -p "$out/lib" "$out/share/doc"
mv "$work/visualize" "$tree"
mv "$work/doc" "$doc"
rm -f "$out/MANIFEST.refused"
made_out=
echo "staged in $out"
