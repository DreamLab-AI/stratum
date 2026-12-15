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

Both serve the same GGUF: since 15 December 2026 DeepSeek V4.1 Flash (see
[below](#deepseek-v41-flash-on-the-hp)), previously Qwen4. Its context of
131,072 tokens still takes OpenCode's 32,000-token request at a 32,768 output
limit (Qwen4 had 409,600). The gateway refuses a request whose `max_tokens`
exceeds the route's limit, so the limit cannot be cut below what a client asks
for. Loom's scaffold mode returned whole JSON even
with `stream: true`. To stream through the façade, include
`"loom_options":{"scaffold":false}` in the chat request. This bypasses grounding.
Switching either backend requires updating the corresponding upstream alias.
GCPU executes tools independently. Its documented [Qwen4 setup](https://github.com/Generated-Computers/GCPU/blob/ef6cfbfdf996985dfa1f06dc0793df7989f6329b/docs/QWEN4_SETUP.md)
uses a 60 GB FP8 checkpoint. The HP has two 24 GiB cards and serves GGUF with llama.cpp.

## DeepSeek V4.1 Flash on the HP

Verified 15 December 2026. The model is
[AtomicChat/DeepSeek-V4.1-Flash-1214-Uncensored-GSQ-RCO-GGUF](https://huggingface.co/AtomicChat/DeepSeek-V4.1-Flash-1214-Uncensored-GSQ-RCO-GGUF)
(MIT), build `IQ2_XXS-Engram-Q3_K`, 222.7 GB in 7 shards, checked against the
repository's `SHA256SUMS`. It runs in the `loom-model` container on 8085 behind
the façade on 8084, from the `dsv41-flash` profile that
`deploy/model-swap.sh` takes from the Loom checkout's `deploy/` directory. The
profile is `compose.model-dsv41-flash.yml` layered over `compose.model-vision.yml`.
That file is untracked in the HP's Loom checkout, so rebuild it from this table
if it is lost. The tensor override is
`per_layer_token_embd=CPU,blk\.([0-9]|1[0-5]|2[0-9]|3[0-5])\.ffn_(gate|up|down)_exps\.weight=CPU`,
and the model file is shard 1 of `DeepSeek-V4.1-Flash-1214-GSQ-RCO-IQ2_XXS-Engram-Q3_K-0000N-of-00007.gguf`.
The image is `loom-model:llamacpp-v1.1.1`, whose llama-server already knows the
`deepseek41` architecture.

| Setting | Value | Why |
|---|---|---|
| Context | 131,072, f16 KV, one slot | 16,384 first; the KV cache is small (one KV head), so the larger window cost about 1.4 GiB per card at load |
| `per_layer_token_embd` (83.6 GB) | CPU | A lookup table |
| Routed experts (132.9 GB, 3.3 GB per layer) | CPU, except layers 16-19 (GPU 0) and 36-39 (GPU 1) | `--n-cpu-moe` counts from layer 0 and filled GPU 1 alone (33 GB, out of memory) |
| Everything else (about 6 GB) | GPU, layer split | |
| Threads, batches | `-t 6 --poll 0 -ub 2048 -b 2048` | Cut from `-t 24` on 15 December because the CPU sat at 93 °C under load (see below); the larger micro-batch raised prefill from 103 to 176 tokens/s |
| Not loaded | `lora/` (merged already), the DSpark draft model, a vision projector, MTP | First run |

Measured: 20.5 and 19.9 GiB VRAM on the two cards after a 19,014-token prompt,
about 17 tokens/s generation at 24 threads (11 at the current 6), 226 tokens/s
prefill on that prompt at 24 threads (176 on a 2,700-token one; 165 at 6), and an 11-second load with the shards in the page cache.
Plain, French, Russian and tool-call requests answered correctly through the raw
port, and the façade answered in scaffold and passthrough modes. Through a
member socket, a streaming `default` request with tools and `max_tokens: 32000`
assembled its tool call and reported usage, and a `loom` request answered. The
card's own generation test, on a different build, answered a
Russian prompt in English and repeated itself. This build answered the one
Russian prompt tried in Russian, and no repetition was seen; that is a single
probe, not an evaluation.

Thermals: with most weights in system RAM, every token uses the CPU. At 24
threads the Threadripper reached 93 °C (limit 95 °C) with its clock dropping from
4.4 to 2.6 GHz, and it still read 86 to 87 °C at 97 % idle, which points to the
cooler, not the load. At 6 threads with `--poll 0`, a short request peaked at
91 °C, but the first task of the agentic eval reached 94 and then 95 °C within 20
seconds and a guard stopped it, so cutting threads does not make sustained load
safe. The HP was powered off on 15 December pending a cooling inspection; no
sustained load or evals until the cooler is fixed. On power-on `loom-model`
returns by itself with DeepSeek at 6 threads (restart policy `unless-stopped`),
so consider `deploy/model-swap.sh qwen4-uncensored --force` first: Qwen4 runs on
the GPUs, which stayed at 46 to 47 °C.

Qwen4 filled both cards, so the swap is an outage of the shared door. The first
attempt failed (out of memory on GPU 1), and a restart loop then raced the
rollback for VRAM until the container was stopped and started clean. Trial
profiles should set `restart: "no"`. To go back:
`deploy/model-swap.sh qwen4-uncensored --force`, then restore
`/var/lib/stratum-rollback/gateway-pre-dsv41-20261215.toml` to
`/etc/stratum/gateway.toml`, check it and restart `stratum-gateway`.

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
