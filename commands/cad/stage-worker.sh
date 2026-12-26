#!/usr/bin/env bash
# Stage a separate Nix runtime and checked wheelhouse for one workhorse image.
set -euo pipefail
umask 022
cd "$(dirname "$0")"
out=$1
wheels=$2
sk=$3
py=$(realpath -e "${STRATUM_CAD_PYTHON:?Set the CPython 3.13 executable}")
xvfb=$(realpath -e "${STRATUM_CAD_XVFB:-$(command -v Xvfb)}")
IFS=: read -ra libs <<<"${STRATUM_CAD_LIBS:?Set the colon-separated Nix library directories}"
mesa=
for path in "$py" "$xvfb" "${libs[@]}"; do
    [[ $path =~ ^/nix/store/[a-z0-9]{32}-[a-zA-Z0-9+._-]+/(bin/(python3\.13|Xvfb)|lib)$ ]] || {
        echo "Unexpected CAD runtime path: $path" >&2; exit 1;
    }
done
[[ $py == */bin/python3.13 && $xvfb == */bin/Xvfb && -x $py && -x $xvfb ]]
for lib in "${libs[@]}"; do
    [[ $lib == */lib && -d $lib ]]
    if [[ -d $lib/dri && -f $lib/libGLX_mesa.so.0 ]]; then mesa=$lib; fi
done
[[ -n $mesa ]] || { echo 'Missing Mesa GLX and DRI drivers' >&2; exit 1; }
mkdir -p "$out"/{store,wheels,bin}
"$sk" closure --names-only "$py" "$xvfb" "${libs[@]}" >"$out/closure"
while read -r item; do
    [[ $item =~ ^[a-z0-9]{32}-[a-zA-Z0-9+._?=-]+$ ]]
    cp -a --no-preserve=ownership "/nix/store/$item" "$out/store/"
done <"$out/closure"
jq -er '.wheels[] | [.sha256,.file] | @tsv' wheels.lock.json >"$out/wheels.tsv"
while read -r hash wheel; do
    [[ $hash =~ ^[a-f0-9]{64}$ && $wheel =~ ^[A-Za-z0-9._+-]+\.whl$ ]]
    install -m 0644 "$wheels/$wheel" "$out/wheels/$wheel"
    echo "$hash  $out/wheels/$wheel" | sha256sum --check --quiet
done <"$out/wheels.tsv"
report=$(mktemp)
trap 'rm -f -- "$report"' EXIT
cargo build --locked --release --bins --target x86_64-unknown-linux-musl \
    --message-format=json-render-diagnostics >"$report"
for bin in cad stratum-cad-stage; do
    artifact=$(jq -ers --arg bin "$bin" '[.[] | select(.reason=="compiler-artifact" and .target.name==$bin and .executable) | .executable] | select(length==1) | .[0]' "$report")
    install -m 0755 "$artifact" "$out/bin/$bin"
done
printf '%s\n' "$py" >"$out/python"
{
    echo '#!/bin/sh'
    # Expand PATH in the worker, never on the builder.
    # shellcheck disable=SC2016
    printf 'export PATH="%s:$PATH"\n' "${xvfb%/*}"
    printf 'export LD_LIBRARY_PATH="%s"\n' "$(IFS=:;echo "${libs[*]}")"
    printf 'export LIBGL_DRIVERS_PATH="%s/dri"\n' "$mesa"
    echo 'export __GLX_VENDOR_LIBRARY_NAME=mesa'
    # A CPU quota can leave hundreds of host cores visible to each library.
    echo "export PYTHON_CPU_COUNT=4"
    echo "export OPENBLAS_NUM_THREADS=2 OMP_NUM_THREADS=2 MKL_NUM_THREADS=2"
    echo "export LP_NUM_THREADS=2 VTK_SMP_MAX_THREADS=2 NUMEXPR_NUM_THREADS=2"
    echo 'exec /opt/stratum/cad/bin/cad "$@"'
} >"$out/launch"
chmod 0755 "$out/launch"
