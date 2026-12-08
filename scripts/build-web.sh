#!/usr/bin/env bash
# Builds the web front page and writes it into crates/stratum-gate/web-dist/,
# which the gate embeds. Run it after changing crates/stratum-web or
# crates/stratum-web-core, and commit the result.
#
# Needs: the wasm32-unknown-unknown target, the wasm-bindgen command-line
# tool at exactly the version the workspace pins, and wasm-opt (binaryen) at
# exactly the version recorded below. Uses no JavaScript tooling.
#
# The committed bundle is checked against this script's output (the web-dist
# job in .github/workflows/ci.yml), so the same source must give the same
# bytes. Both tools are refused at any other version for that reason. The
# compiler is not refused: its version is printed, and a bundle built with
# another one than CI uses will differ there.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
static="$root/crates/stratum-web/static"
dist="$root/crates/stratum-gate/web-dist"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
work="$target_dir/web-build"

# The largest stratum_web_bg.wasm, after wasm-opt, that may be committed.
budget=$((500 * 1024))

# The binaryen release whose wasm-opt optimises the module. Another release
# optimises differently, so its output would not match the committed bundle.
# Changing this means rebuilding and committing the bundle, and installing
# the same release in the web-dist job.
wasm_opt_pin=132

fail() {
    echo "build-web: $*" >&2
    exit 1
}

for tool in cargo rustc wasm-bindgen wasm-opt; do
    command -v "$tool" >/dev/null || fail "$tool is not installed"
done

# The glue wasm-bindgen writes must come from the same version as the crate
# the page was compiled against.
pin="$(sed -n 's/^wasm-bindgen = "=\([0-9.]*\)"$/\1/p' "$root/Cargo.toml")"
[ -n "$pin" ] || fail "no exact wasm-bindgen pin found in Cargo.toml"
cli="$(wasm-bindgen --version | awk '{print $2}')"
[ "$cli" = "$pin" ] ||
    fail "the wasm-bindgen tool is $cli but the crate is pinned to $pin; install wasm-bindgen-cli $pin"

# The tool prints "wasm-opt version 132", sometimes followed by a build tag.
optimiser="$(wasm-opt --version | awk '{print $3}')"
[ "$optimiser" = "$wasm_opt_pin" ] ||
    fail "wasm-opt is version $optimiser but the bundle is built with $wasm_opt_pin; install binaryen version_$wasm_opt_pin"

compiler="$(rustc --version)"

# Paths on the build machine would otherwise be compiled into panic
# messages: the bundle is committed, so it must not differ by who built it.
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
sysroot="$(rustc --print sysroot)"
# Where the rust-src component is installed the compiler names standard
# library files by their place under the sysroot; without it, by
# /rustc/<commit>/. The last rule maps the first form onto the second, so
# the bundle is the same either way (a later rule wins over an earlier one).
commit="$(rustc -vV | sed -n 's/^commit-hash: //p')"
[ -n "$commit" ] || fail "rustc did not report its commit hash"
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$root=/stratum --remap-path-prefix=$cargo_home=/cargo --remap-path-prefix=$sysroot=/rustc --remap-path-prefix=$sysroot/lib/rustlib/src/rust=/rustc/$commit"

(cd "$root" && cargo build --locked -p stratum-web --target wasm32-unknown-unknown --profile web)
built="$target_dir/wasm32-unknown-unknown/web/stratum_web.wasm"
[ -f "$built" ] || fail "cargo did not write $built"

rm -rf "$work"
mkdir -p "$work"
wasm-bindgen --target web --no-typescript --out-name stratum_web --out-dir "$work" "$built"

# The features rustc's wasm32-unknown-unknown target turns on by default;
# wasm-opt refuses a module that uses one it has not been told about.
wasm-opt -Oz \
    --enable-bulk-memory --enable-mutable-globals --enable-nontrapping-float-to-int \
    --enable-sign-ext --enable-reference-types --enable-multivalue \
    -o "$work/optimised.wasm" "$work/stratum_web_bg.wasm"

for leaked in "$root" "$cargo_home" "$sysroot"; do
    if grep -a -q -F "$leaked" "$work/optimised.wasm" "$work/stratum_web.js"; then
        fail "the bundle contains the build path $leaked"
    fi
done

size() {
    wc -c <"$1" | tr -d ' '
}

raw="$(size "$built")"
bound="$(size "$work/stratum_web_bg.wasm")"
optimised="$(size "$work/optimised.wasm")"

# Exactly five files, replaced as a set.
rm -rf "$dist"
mkdir -p "$dist"
cp "$static/index.html" "$static/app.css" "$static/boot.js" "$dist/"
cp "$work/stratum_web.js" "$dist/stratum_web.js"
cp "$work/optimised.wasm" "$dist/stratum_web_bg.wasm"

grep -q -F '{{assets}}' "$dist/index.html" || fail "index.html has lost its {{assets}} token"

echo "built with $compiler, wasm-bindgen $cli, wasm-opt $optimiser"
echo "stratum_web.wasm        as compiled          $raw bytes"
echo "stratum_web_bg.wasm     after wasm-bindgen   $bound bytes"
echo "stratum_web_bg.wasm     after wasm-opt -Oz   $optimised bytes (budget $budget)"
for name in index.html app.css boot.js stratum_web.js; do
    printf '%-23s %-20s %s bytes\n' "$name" "" "$(size "$dist/$name")"
done

# Brotli sizes are for the record only: the gate serves the files as they
# are, and whatever is in front of it may compress them.
if command -v brotli >/dev/null; then
    for name in stratum_web_bg.wasm stratum_web.js app.css; do
        printf '%-23s %-20s %s bytes\n' "$name" "Brotli -q 11" "$(brotli -q 11 -c "$dist/$name" | wc -c | tr -d ' ')"
    done
elif command -v python3 >/dev/null && python3 -c 'import brotli' 2>/dev/null; then
    for name in stratum_web_bg.wasm stratum_web.js app.css; do
        printf '%-23s %-20s %s bytes\n' "$name" "Brotli -q 11" \
            "$(python3 -c 'import brotli, sys; print(len(brotli.compress(open(sys.argv[1], "rb").read(), quality=11)))' "$dist/$name")"
    done
else
    echo "Brotli sizes not measured: no brotli tool found"
fi

[ "$optimised" -le "$budget" ] ||
    fail "stratum_web_bg.wasm is $optimised bytes, over the $budget byte budget"
echo "wrote $dist"
