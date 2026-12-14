# A private GCPU sandbox and local Loom routes

Optional HP deployment, verified 14 December 2026. The node's shared hub keeps
`PrivateDevices=yes`. A second instance of the installed `stratum-hub`
serves one trusted operator over `/run/stratum-gcpu/gcpu.sock`. Each connection
starts an unprivileged GCPU stdio child. The limit is one connection with a
five-minute idle timeout. No TCP listener, workspace mount or pod grant is added.

## Model routes

[loom-routes.toml](loom-routes.toml) is a fragment for the host's
`/etc/stratum/gateway.toml`. Verify the model ID on both loopback
`/v1/models` endpoints before using it or swapping models. Back up the
current configuration. Replace the old test route with the fragment and grant
`routes = ["house", "loom"]` to the intended members. Keep their budgets,
socket settings, consent file and ledger. Check the complete file with
`sudo stratum-gateway check --config /etc/stratum/gateway.toml` before restarting
`stratum-gateway`. A restart interrupts outstanding requests.

| Gateway model | Local upstream | Use |
|---|---|---|
| `default` | llama.cpp on 8085 | OpenCode and streaming tool calls |
| `loom` | Loom on 8084 | Ontology scaffolding, whole JSON replies |

Both serve the same Qwen4 GGUF. The 32,768 output limit accommodates
OpenCode's 32,000-token request. Loom's scaffold mode returned whole JSON even
with `stream: true`. To stream through the façade, include
`"loom_options":{"scaffold":false}` in the chat request. This bypasses grounding.
Switching either backend requires updating the corresponding upstream alias.
GCPU executes tools independently. Its documented [Qwen4 setup](https://github.com/Generated-Computers/GCPU/blob/ef6cfbfdf996985dfa1f06dc0793df7989f6329b/docs/QWEN4_SETUP.md)
uses a 60 GB FP8 checkpoint. The HP has two 24 GiB cards and serves GGUF with llama.cpp.

## Install the sandbox on the HP

These commands assume the HP's CUDA 13.4 toolkit, GCC 15, Python 3, NVIDIA
driver and installed Stratum hub. Build as a regular user. From the Stratum
checkout, set `files` before changing directories.

```bash
set -eu
files=$PWD/deploy/gcpu
git clone https://github.com/Generated-Computers/GCPU.git
cd GCPU
git checkout --detach ef6cfbfdf996985dfa1f06dc0793df7989f6329b
NVCC_PREPEND_FLAGS="-ccbin /usr/bin/g++-15" make -j6 ARCH=sm_75 sandbox-gpu
getent passwd stratum-gcpu || sudo useradd --system --no-create-home \
  --home-dir /nonexistent --shell /usr/bin/nologin stratum-gcpu
for f in LICENSE sandbox/csrc/libsbx_sandbox_gpu.so sandbox/py/{gcpu_mcp_server,cc_attest,gpu_diff,frontend/sandbox_api}.py; do
  sudo install -Dm644 "$f" "/opt/stratum-gcpu/$f"
done
```

Check the operator's UID with `id -u` and edit `socket_owner` in a local
copy of [gcpu.toml](gcpu.toml) if it differs from 1000. Confirm the dedicated
service account has no other duties. The unit permits only physical GPU 1
plus NVIDIA control and UVM devices. CUDA sees that card as device 0 inside
the service. Check the physical GPU with `nvidia-smi` during a connection.

```bash
sudo install -m644 "$files/gcpu.toml" /etc/stratum/
sudo install -m644 "$files/stratum-gcpu.service" /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now stratum-gcpu
bash "$files/probe.sh"
```

The probe uses Bash, socat and jq. It prints `GPU_READY` and exits zero after
destroying the encrypted session. For an operator's stdio MCP client use
`socat - UNIX-CONNECT:/run/stratum-gcpu/gcpu.sock`. The client controls which
tools it calls. No model automatically gains execution rights.

## Boundaries and acceptance

The two Quadro RTX 6000 cards lack MIG and hardware confidential computing.
Use only within one trust domain. The operator and the model service share
GPU memory capacity. An idle connected child used 702 MiB in one observation.
The connection limit does not cap VRAM or sandboxes inside that connection.
Encryption is the MCP default and can be overridden by a client. The MCP
process handles plaintext. GPU Python is disabled. Keep the private socket
out of shared workspace directories.

On the HP both configured member sockets were exercised using synthetic
requests. Direct streaming with a 32,000-token limit, scaffolded Loom and
Loom passthrough streaming each returned `READY` with 29 input and 16 output
tokens, all metered without estimation. A test client accepted one fixed
`sandbox_probe` tool call from Qwen4, ran [probe.sh](probe.sh) and returned
the result to Qwen4, which echoed `GPU_READY`. A separate encrypted fork
test preserved the parent's file. An unrelated OS account could not connect.
The shared hub and both Loom containers stayed up. These checks used the
gateway and MCP sockets directly. They do not test an interactive workspace.

## Rollback

Disable the isolated service with `sudo systemctl disable --now stratum-gcpu`.
The socket disappears. To reverse the HP gateway change, first start the
previous acceptance stub with `sudo systemctl enable --now h17-stub-upstream`.
Restore the saved gateway file from
`/var/lib/stratum-rollback/gateway-pre-loom-20261214.toml` to
`/etc/stratum/gateway.toml`, check it and restart `stratum-gateway`.
This restores synthetic responses. The existing usage ledger remains in place.
