#!/usr/bin/env bash
# Exercise the Linux bind semantics used by workspace socket directories.
# Everything runs in a disposable mount namespace with synthetic endpoints.
set -euo pipefail
umask 077
base=$(mktemp -d /tmp/stratum-mount.XXXXXXXX)
trap 'rm -rf -- "$base"' EXIT
mkdir "$base"/{host,worker}
flags=(--mount --propagation private)
if (( EUID != 0 )); then flags+=(--user --map-root-user); fi
unshare "${flags[@]}" bash -eu -s -- "$base" <<'INNER'
cd "$1"
mount --bind host worker
mount -o remount,bind,ro host worker
python3 -I - <<'PY'
import errno
from pathlib import Path
import socket

def readonly(op):
    try:
        op()
    except OSError as err:
        if err.errno == errno.EROFS:
            return
        raise
    raise RuntimeError("worker modified a host endpoint")

readonly(lambda: Path("worker/file").touch())
for name in ("memory.sock", "egress.sock", "shared-docs-8080.sock"):
    host = Path("host") / name
    worker = Path("worker") / name
    for nonce in (b"first", b"restarted"):
        with socket.socket(socket.AF_UNIX) as server:
            server.settimeout(2)
            server.bind(str(host))
            server.listen(1)
            readonly(lambda: worker.chmod(0o777))
            readonly(worker.unlink)
            with socket.socket(socket.AF_UNIX) as client:
                client.settimeout(2)
                client.connect(str(worker))
                with server.accept()[0] as peer:
                    peer.settimeout(2)
                    peer.sendall(nonce)
                    if client.recv(len(nonce), socket.MSG_WAITALL) != nonce:
                        raise RuntimeError("incorrect listener")
        host.unlink()
    print(name, "read-only, connected and reconnected")
PY
INNER
