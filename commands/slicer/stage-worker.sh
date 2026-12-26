#!/usr/bin/env bash
# Build a self-contained filesystem layer from an approved Linux runtime.
set -euo pipefail
umask 022
out=$1
src=$2
skills=$3
loader=$(realpath -e "${STRATUM_ORCA_LOADER:?Set the Nix glibc loader path}")
[[ $loader =~ ^/nix/store/[a-z0-9]{32}-glibc-[0-9.-]+/lib/ld-linux-x86-64.so.2$ && -x $loader ]] ||
    { echo 'Expected a Nix x86-64 glibc loader' >&2; exit 1; }
app=$out/opt/stratum/orca
profiles=$out/opt/stratum/bin/orca-profiles
mkdir -p "$app/lib" "$app/deps" "$profiles" "$out/nix/store" "$out/usr/local/bin"
cp -a --no-preserve=ownership "$src/squashfs-root"/{bin,resources} "$app/"
cp -a --no-preserve=ownership "$src/squashfs-root/lib/orca-runtime" "$app/lib/"
digest=$(
    cd "$app"
    {
        find bin resources lib/orca-runtime -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum
        find bin resources lib/orca-runtime -type l -printf '%p -> %l\n' | LC_ALL=C sort
    } | sha256sum
)
[[ ${digest%% *} == 8bc387620fa6a948804724b6336aec00f85419fa917a2428093a3936f76e4301 ]] ||
    { echo 'Expected the extracted OrcaSlicer 2.5.4 Linux runtime' >&2; exit 1; }
(
    cd "$src/profiles"
    find . -type f -name '*.json' -print0 | xargs -0 -r cp --parents -t "$profiles" --
)
digest=$(cd "$profiles" && find . -type f -name '*.json' -print0 | LC_ALL=C sort -z | xargs -0 sha256sum | sha256sum)
[[ ${digest%% *} == 48f4b343f0c6c005da6e21f27ad260ac811670dde58fdf4fa612010c96188512 ]] ||
    { echo 'Expected the complete OrcaSlicer 2.5.4 JSON profiles' >&2; exit 1; }

roots=("$loader")
for lib in "$src"/lib/*; do
    name=${lib##*/}
    [[ $name =~ ^lib[a-zA-Z0-9+_.-]+\.so(\.[a-zA-Z0-9._-]+)?$ && -f $lib ]] ||
        { echo "Unexpected slicer library: $name" >&2; exit 1; }
    if [[ -L $lib ]]; then
        path=$(realpath -e "$lib")
        [[ $path == /nix/store/*/lib/* ]] || { echo "Non-Nix link: $name" >&2; exit 1; }
        roots+=("$path")
        ln -s "$path" "$app/deps/$name"
    else
        install -m 0644 "$lib" "$app/deps/$name"
    fi
done
closure=$(mktemp)
trap 'rm -f -- "$closure"' EXIT
"$skills" closure --names-only "${roots[@]}" >"$closure"
while read -r item; do
    [[ $item =~ ^[a-z0-9]{32}-[a-zA-Z0-9+._?=-]+$ ]]
    cp -a --no-preserve=ownership "/nix/store/$item" "$out/nix/store/"
done <"$closure"
patchelf --set-interpreter "$loader" "$app/bin/orca-slicer"
chmod -R a+rX "$app" "$profiles"
cat >"$out/usr/local/bin/orca-slicer" <<'LAUNCH'
#!/bin/sh
export LD_LIBRARY_PATH=/opt/stratum/orca/lib/orca-runtime:/opt/stratum/orca/deps
exec /opt/stratum/orca/bin/orca-slicer "$@"
LAUNCH
chmod 0755 "$out/usr/local/bin/orca-slicer"
