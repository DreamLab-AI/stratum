#!/bin/sh
# Fetch ngspice at the pinned release, verify it, and build it for
# stratum-spice.
#
#   ./stage.sh OUT
#
# Writes OUT/libexec/stratum-electronics/ngspice/bin/ngspice and its code
# models in OUT/libexec/stratum-electronics/ngspice/lib/ngspice (kept off PATH
# on purpose: only stratum-spice starts it), and
# OUT/share/doc/ngspice/{COPYING,SOURCE,tmpfile-shim.c,ngspice-VERSION.tar.gz}:
# the archive is the source exactly as fetched.
#
# The build has no X11, no readline and no OpenMP, and links tmpfile-shim.c
# so that the simulator's one temporary file follows $TMPDIR.
# Needs curl, tar, sha256sum, a C and C++ compiler and make. Contacts
# downloads.sourceforge.net and the mirror it redirects to.
set -eu

[ $# -eq 1 ] || { echo "usage: $0 OUT" >&2; exit 2; }
case $1 in -*) echo "usage: $0 OUT" >&2; exit 2 ;; esac
out=$1

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
pin() { # pin KEY
  awk -v key="$1" '$1 == key { sub(/^[^=]*= *"/, ""); sub(/"$/, ""); print; exit }' "$here/pins.toml"
}

version=$(pin version)
want=$(pin sha256)
home=libexec/stratum-electronics/ngspice
mkdir -p "$out/$home/bin" "$out/$home/lib/ngspice" "$out/share/doc/ngspice"
out=$(CDPATH= cd -- "$out" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

archive="$work/ngspice-$version.tar.gz"
curl -fsSL -o "$archive" "$(pin source)"
got=$(sha256sum "$archive" | cut -d' ' -f1)
[ "$got" = "$want" ] || { echo "stage: ngspice-$version has SHA-256 $got, not the pinned $want" >&2; exit 1; }

mkdir "$work/src" "$work/build" "$work/dest"
tar -xzf "$archive" -C "$work/src" --strip-components=1
${CC:-cc} -O2 -fPIC -Wall -Wextra -Werror -c "$here/tmpfile-shim.c" -o "$work/tmpfile-shim.o"
jobs=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)
(
  cd "$work/build"
  ../src/configure --prefix="/usr/local/$home" \
    --without-x --with-readline=no --disable-debug --disable-openmp \
    --enable-xspice --enable-cider \
    LDFLAGS="-Wl,--wrap=tmpfile" LIBS="$work/tmpfile-shim.o" > "$work/configure.log" 2>&1 ||
    { tail -n 40 "$work/configure.log" >&2; exit 1; }
  make -j"$jobs" > "$work/make.log" 2>&1 || { tail -n 40 "$work/make.log" >&2; exit 1; }
  make install DESTDIR="$work/dest" > "$work/install.log" 2>&1 || { tail -n 40 "$work/install.log" >&2; exit 1; }
)
built="$work/dest/usr/local/$home"
install -m 0755 "$built/bin/ngspice" "$out/$home/bin/ngspice"
for model in "$built"/lib/ngspice/*.cm; do
  install -m 0644 "$model" "$out/$home/lib/ngspice/"
done
install -m 0644 "$work/src/COPYING" "$out/share/doc/ngspice/COPYING"
install -m 0644 "$here/tmpfile-shim.c" "$out/share/doc/ngspice/tmpfile-shim.c"
install -m 0644 "$archive" "$out/share/doc/ngspice/ngspice-$version.tar.gz"
printf 'ngspice %s, %s\nBuilt from %s (SHA-256 %s), kept beside this note as fetched.\nConfigured with --without-x --with-readline=no --disable-debug --disable-openmp\n--enable-xspice --enable-cider, and linked with tmpfile-shim.c (beside this\nnote) through the linker option --wrap=tmpfile. The ngspice sources are not\nchanged. Never run it directly: a netlist can run shell commands, and only\nstratum-spice starts it confined.\n' \
  "$version" "$(pin licence)" "$(pin source)" "$want" > "$out/share/doc/ngspice/SOURCE"
chmod 0644 "$out/share/doc/ngspice/SOURCE"
echo "staged in $out"
