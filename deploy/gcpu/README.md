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
`routes = ["house", "loom", "loom-tools"]` to the intended members (the third
needs alpha.30 or later). The third
route carries the Loom's ontology tools (see [below](#the-looms-tools-for-members-agents)),
and a member needs its grant separately from `loom`'s. Keep their budgets,
socket settings, consent file and ledger. Check the complete file with
`sudo stratum-gateway check --config /etc/stratum/gateway.toml` before restarting
`stratum-gateway`. A restart interrupts outstanding requests.

| Gateway model | Local upstream | Use |
|---|---|---|
| `default` | llama.cpp on 8085 | OpenCode and streaming tool calls |
| `loom` | Loom on 8084 | Ontology scaffolding, whole JSON replies |

Both serve the same GGUF: Muse Glimmer 1.5 30B Uncensored since 21 December 2026,
served by the [Loom sidecar](#the-loom-sidecar) on GPU 1. Qwen4 served them from 16 to
21 December, and DeepSeek V4.1 Flash from 15 to 16 December (see
[below](#deepseek-v41-flash-on-the-hp)). The context on the HP is 262,144 tokens
(DeepSeek's was 131,072), and either takes OpenCode's
32,000-token request at a 32,768 output limit. The gateway refuses a request whose `max_tokens`
exceeds the route's limit, so the limit cannot be cut below what a client asks
for. Loom's scaffold mode returned whole JSON even
with `stream: true`. To stream through the façade, include
`"loom_options":{"scaffold":false}` in the chat request. This bypasses grounding.
Switching either backend requires updating the corresponding upstream alias.

**If Loom caller tokens are turned on.** The fragment's `loom` and `loom-tools`
routes have no `key_file`, which is right while the Loom on the HP runs without
`LOOM_AUTH_TOKENS_FILE` (its default, and the state these routes were tested in).
With that variable set, the Loom asks for a bearer token on every route except
`GET /health`, so both routes answer `502 upstream_auth_failed` until they carry
one. Give each route its own token, so the Loom's log can tell chat from tool
traffic: add two lines to the Loom's token file, each with scope `read` (the tools
endpoint, `POST /mcp`, needs nothing more, and neither route needs `attest`).
Put each token in a root-owned file of mode 0600 and name it in its route as
`key_file = "/etc/stratum/gateway/loom.key"` and
`key_file = "/etc/stratum/gateway/loom-tools.key"` (the paths are examples).
Do it in this order, key first and tokens after: add the lines to the Loom's
token file, add both `key_file`s, restart the gateway (it reads keys at start),
then turn the Loom's tokens on. Until that last step the Loom ignores the
header, so nothing breaks in between. The `house` route goes to llama.cpp on 8085
and is not affected. Not run on the HP.

GCPU executes tools independently. Its documented [Qwen4 setup](https://github.com/Generated-Computers/GCPU/blob/ef6cfbfdf996985dfa1f06dc0793df7989f6329b/docs/QWEN4_SETUP.md)
uses a 60 GB FP8 checkpoint. The HP has two 48 GiB RTX 6000 Ada cards (two 24 GiB Quadro
RTX 6000 cards until 21 December 2026) and serves GGUF with llama.cpp.

## The Loom's tools for members' agents

**The route needs a gateway at `0.1.0-alpha.30` or later.** An alpha.29 or older gateway refuses the whole configuration file
for `api = "mcp"` and `tools`, so leave the `loom-tools` table out of the file
until the gateway is upgraded, and remove it before any downgrade.

The `loom-tools` route (`api = "mcp"`) lets a member's agents call the Loom's
corpus tools (`loom.manifest`, `loom.browse`, `loom.resolve`,
`loom.neighbours`, `loom.paths`) through the member's gateway socket, at
`POST /mcp/loom-tools`. The gateway holds the route's key and counts each call
in its usage ledger. The Loom sees one caller for every member, so that ledger is
the only per-member record of tool use. The behaviour, limits and charges are on
the [gateway page](../../docs/crates/stratum-gateway.md#tool-routes) and in
[D27](../../docs/design/gateway-tools.md).

**`loom.sparql` is not in the allowlist, on purpose.** The memory a query can use
is not bounded. Since its commit `6888e14` the Loom answers each query by a
deadline (5 seconds by default), on a thread of its own and two at a time, so an
expensive query no longer stalls the Loom for everyone. A sort already under way
cannot be stopped, though: the Loom's own measurement had one sorted query peak at
10 GB with a 10 second deadline and still hold its slot a minute later. A deadline
alone is therefore not the condition for adding the tool. To add it, put
`"loom.sparql"` in the route's `tools` list and restart the gateway; do that only
once the Loom evaluates queries in a child process with a memory limit, killed at
the deadline. That is not built. A Loom older than `6888e14` has no deadline either.

**Run the Loom on loopback.** Its default bind is all interfaces. On the HP set
`LOOM_FACADE_BIND=127.0.0.1`, or turn caller tokens on, so that the gateway's grants
and budgets cannot be bypassed from elsewhere on the network. The HP's
[Loom sidecar](#the-loom-sidecar) is an exception that rests on the firewall alone.

**Budget the tool calls.** `initialize`, `ping` and `tools/list` are not charged,
and a member with no budget covering `loom-tools` has unlimited tool calls. Give
each member who has the route a budget such as:

```toml
[[member.budget]]
name = "tools"
period = "day"
requests = 500
routes = ["loom-tools"]
```

To point a member's harnesses at it, add the opt-in fragment
[loom-tools.profile.inc.toml](loom-tools.profile.inc.toml) to that member's
private profile. It is not part of the default workhorse profile:

```sh
cat deploy/workhorse/profile.toml deploy/gcpu/loom-tools.profile.inc.toml > "$owner/profile.toml"
```

Then reattach. With the gateway socket mounted, each of Claude Code, Codex,
OpenCode and Antigravity gets one HTTP MCP server named `loom` at
`http://127.0.0.1:8119/mcp/loom-tools`. The feature checks that the socket
exists and nothing more: a member who has not been granted `loom-tools` gets a
server that fails at `initialize` with a 404. To cap a member's use, add
`requests = <n>` to one of their `[[member.budget]]` tables; it counts calls and
also chat requests on the routes that budget covers.

Not run on the HP. The projection is tested for all four harnesses, and the
gateway against a stand-in tool server. No stock client has been pointed at
the route, and the Loom itself has not answered through it.

## DeepSeek V4.1 Flash on the HP

Verified 15 and 16 December 2026. It served from the 15th to the 16th and is now
kept on disk only; Qwen4 replaced it (see [Back to Qwen4](#back-to-qwen4) below).
The model is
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
4.4 to 2.6 GHz, and it read 86 to 87 °C at 97 % idle. At 6 threads with
`--poll 0` the first agentic task reached 95 °C within 20 seconds and a guard
stopped the run, twice. After a power-off and reboot on 16 December the machine
idled at 47 to 62 °C, so the idle heat had cleared. Zen 4 boosts towards its
limit under load by design, so a 95 °C peak is not by itself a fault. Capping the
clock through sysfs `scaling_max_freq`, with a governor that stepped it up while
Tctl stayed below 80 °C, settled at 3.6 to 3.8 GHz with Tctl at 83 to 85 °C under
DeepSeek load and no guard stop. The cap resets on reboot (the original limit is
5.36 GHz). The cooler has still not been inspected, so do not run sustained
CPU-bound loads without a guard on Tctl. Qwen4 runs on the GPUs, which stayed at
46 to 47 °C.

### Evaluation, 15 to 16 December 2026

All single runs at temperature 0.7, graded by executing the answers. The recorded
Qwen3.8 numbers come from the Loom evidence directory; Qwen4 and DeepSeek were run
on this HP.

| Suite | Qwen3.8 (record) | Qwen4 | DeepSeek, thinking on | DeepSeek, thinking off |
|---|---|---|---|---|
| Agentic uplift, in-domain (8 tasks) | raw 30.0, scaffold 80.0 | not run | raw 27.5, scaffold 70.0 | not run |
| Agentic uplift, general control | 100 to 100 | not run | 100 to 100 | not run |
| Easy coding, HC1 to HC5 | 4/5 (HC3 failed) | not run | HC1 to HC4 pass (HC5 not run) | 4/5 (HC1 failed) |
| Hard coding, H1 to H5 | not run | 2/5 (H4, H5) | 4/5 (H1, H2, H4, H5) plus H3 out of budget | 3/5 (H3, H4, H5) |
| Time for H1 to H5 | | about 7 minutes | about 73 minutes | about 8 minutes |

The hard set is five tasks written for this comparison: a regular-expression
matcher that must not backtrack, the median of two 2-million-element sorted
lists, a strict JSON parser, a distinct-substring count for 100,000 characters,
and an O(1) least-frequently-used cache. Each test is fuzzed against a reference
and has a time or memory limit; the reference solutions pass them on the HP and
naive solutions fail. DeepSeek's thinking-on H3 spent its whole 24,000-token
budget reasoning and wrote no code, so it is reported as out of budget rather than
wrong, and it took 44 minutes. With thinking off, the same server answered in
seconds to minutes; the switch is the per-request
`chat_template_kwargs {"enable_thinking": false}`, confirmed by empty reasoning
text. Caveats: one run per cell, five tasks per suite, so differences of one task
are within noise; the agentic baseline is Qwen3.8, not Qwen4; the graph-question
and nonsense-pushback suites were not run.

Qwen4 filled both cards, so each swap is an outage of the shared door. The first
DeepSeek attempt failed (out of memory on GPU 1), and a restart loop then raced
the rollback for VRAM until the container was stopped and started clean. Trial
profiles should set `restart: "no"`.

### Back to Qwen4

A desktop session on the HP (Xorg, a window manager and Firefox) holds about 320
MiB of GPU 0, and Qwen4's standard profile leaves only about 600 MiB there. Its
first request failed with a cuBLAS allocation error (`CUDA error: the resource
allocation failed`) and `model-swap.sh` rolled back to DeepSeek. A trial with
`-ts 20,20` loaded but ran out of memory under a real request. The working
profile is an untracked copy of `compose.model-qwen4-uncensored.yml` named
`compose.model-qwen4-uncensored-c256.yml`, differing only in
`LOOM_MODEL_PROFILE: qwen4-uncensored-c256` and `CTX_SIZE: "262144"` (instead of
409,600). It leaves about 2.8 GiB free on GPU 0 and 5 GiB on GPU 1 and ran the
full hard set with no restart. Closing the desktop session should allow the
standard profile again. Both gateway upstreams named Qwen4's
alias until 21 December.

To bring DeepSeek back: take the [Loom sidecar](#the-loom-sidecar) down as its rollback
describes, run `deploy/model-swap.sh dsv41-flash` from the Loom
checkout (the profile file is untracked and stays on the HP beside the 223 GB of
weights), set both upstreams in the gateway file to
`dsv41-flash-iq2xxs-engram-q3k`, check it and restart `stratum-gateway`. The
gateway file as it stood with DeepSeek live is saved on the HP at
`/var/lib/stratum-rollback/gateway-dsv41-live-20261216.toml`, and the Qwen4
version at `/var/lib/stratum-rollback/gateway-pre-dsv41-20261215.toml`. Gateway
requests fail while the model and the upstream name disagree.

## The Loom sidecar

Since 21 December 2026, the HP's model and Loom façade run in the node user's rootless
Docker, as the Compose project `stratum-loom` ([loom-sidecar.compose.yml](loom-sidecar.compose.yml),
installed as `~stratum/sidecars/loom/compose.yml`). The operator's own Docker no longer runs
them. Each service runs as 65532 with a read-only root, every capability dropped and
`no-new-privileges`. The model and the façade share a private network. The façade reaches the
model at `http://model:8085/v1`.

| Service | What | Port |
|---|---|---|
| `model` | llama.cpp (`loom-model:llamacpp-muse-5617839-sm89`) serving Muse Glimmer 1.5 30B Uncensored Q8_0, with the vision projector and the DFlash-2 drafter (`--spec-draft-n-max 8`), 262,144 tokens of f16 KV and one slot. Alias `muse-glimmer-1.5-30b-uncensored-q8_0` | 8085 |
| `facade` | The Loom (`loom:rust`), profile `a`, its ledger in the volume `loom-ledger` | 8084 |

**One GPU.** The model gets one card through CDI. `STRATUM_LOOM_GPU`, in a `.env` beside the
Compose file, names it by UUID: `nvidia.com/gpu=GPU-<uuid>` (list the UUIDs with
`nvidia-smi -L`). On the HP that is GPU 1 (C1:00.0), which keeps GPU 0 for the desktop and a VR
headset. The model takes 38.4 GiB, the GCPU sandbox (same card) about 0.7 GiB per connection,
and about 9 GiB is left. Weights, data and retained bundles are read-only binds from
`/srv/stratum-loom/{models,data,bundles}`. The weights are btrfs reflinks of the operator's
downloads. `/srv/stratum-loom` itself must be `root:root` and mode `0755`: root copies into it,
and a node user who could write there could point that copy at a system directory. The reload
script refuses to run otherwise, and the same holds for `data` and `bundles` inside it.

To move an installation whose `data` and `bundles` belong to the node user (not yet done on the HP
with this script), as root, in bash, from the root of a checkout containing this version:
1. `systemctl disable --now stratum-loom-reload.timer`, and wait for a running reload to end.
2. `chown root:root /srv/stratum-loom && chmod 0755 /srv/stratum-loom`.
3. Add `LOOM_SOURCE_USER=<operator>` to `/etc/stratum/loom-sidecar.env`: without it the new script
   stops before it copies anything. Install the new script, then move the old directories aside and create empty ones. Go straight on
   to step 4: a façade restarted in between would find no data.

   ```bash
   install -o root -g root -m 0755 deploy/gcpu/stratum-loom-reload.sh /usr/local/sbin/ &&
     cd /srv/stratum-loom &&
     mv -T data data.old && mv -T bundles bundles.old &&
     install -d -o root -g root -m 0755 data bundles
   ```
4. `systemctl start stratum-loom-reload.service`. **If it fails, do not go on to step 5.** Read
   `journalctl -u stratum-loom-reload.service`, then repeat this step only, or roll back as below.
5. Recreate the façade, whose mounts still point at the old directories:

   ```bash
   uid=$(id -u stratum)
   runuser -u stratum -- env XDG_RUNTIME_DIR=/run/user/$uid \
     DOCKER_HOST=unix:///run/user/$uid/docker.sock \
     docker compose -f /home/stratum/sidecars/loom/compose.yml up -d --no-deps --force-recreate facade
   ```

   When it is healthy, start the service once more; its journal must say `current`. If the façade does
   not come up, roll back as below.
6. `systemctl enable --now stratum-loom-reload.timer`. Delete `data.old` and `bundles.old` once the
   sidecar has served a new generation.

To roll back from step 4 or 5, put the old directories back, then run step 5's command to
recreate the façade on them, even if it still seems to be running:

```bash
cd /srv/stratum-loom &&
  mv -T data data.failed && mv -T bundles bundles.failed &&
  mv -T data.old data && mv -T bundles.old bundles
```

Leave the timer off: the new script refuses directories that belong to the node user, so no new
generation arrives until the migration succeeds. Remove `data.failed` and `bundles.failed`
before trying again from step 3. If step 3 itself stops partway, look at which directories have
moved before continuing: the rollback assumes that all of step 3 completed.

**Who reaches it.** Both ports are published on all addresses. The host firewall decides who
gets through: loopback (the model gateway's `house` and `loom` routes), the federation peer on
the direct link (`ufw allow in on <link> from <peer> to <host> port 8084,8085 proto tcp`), and the
bridge of a local Open WebUI on 8085. A narrower bind would fail at boot if its address were not
up yet. Neither port asks for a key. Whoever the firewall admits, and every local account on the
host, therefore reaches the model and every Loom route, `loom.sparql` and `POST /loom/attest`
included, without the gateway's grants, budgets or metering. The Compose file sets neither caller
tokens nor a memory limit.

**New Loom generations.** The nightly promotion still builds in the operator's Loom checkout.
[stratum-loom-reload.sh](stratum-loom-reload.sh), run as root every five minutes by
[stratum-loom-reload.timer](stratum-loom-reload.timer), does three things. When the
new `data` verifies complete, it copies `data` and the retained bundles into `/srv/stratum-loom`
(the bundles themselves are not verified). It hands the result to the Loom's
`reload_published_generation` (installed as `/usr/local/bin/loom-reload-published-generation`).
That binary recreates the `facade` service, through the node user's daemon, when the generation
changed. Its settings live in `/etc/stratum/loom-sidecar.env`; see
[loom-sidecar.example.env](loom-sidecar.example.env). Disable the operator's own
`loom-generation-reload.timer`, or it will start a second façade on 8084.

**What the copy takes.** Only ordinary files and directories arrive. Links, devices, FIFOs and
sockets in the source are skipped (the journal names each), and any left in the destination by
an earlier run are removed. Hard-linked files arrive as separate files. The script verifies and
reads both source directories as `LOOM_SOURCE_USER`, and root only writes the copy. That setting
must name an unprivileged user with a passwd entry who can read everything in them, or the run
fails. The owner of the directories does not decide it, because a source replaced by a link would
then choose whose files are read. A change to the script takes effect once it is
installed again in `/usr/local/sbin/`. Test it without root, on throwaway directories, with
`bash deploy/gcpu/tests/stratum-loom-reload-test.sh`. The test stands in for `runuser`, so the
change of user itself has not been run on the HP.

**Measured on the HP** (2026-12-21, Loom repository
`docs/research/evidence/muse-glimmer-1.5-ada-2026-12-21/`):
- **Generation:** 120 to 148 tokens/s on code, tool calls and image requests, and about 60 on
  prose. Without the drafter it was 29.
- **Prefill:** 1,875 tokens/s at 64K.
- **Function:** tool calls, thinking off, images and a 64K-token recall all answered correctly
  through the raw port. Both gateway routes answered through a member socket, metered.
- **Untested:** a request from the federation peer itself.

**Rollback.**
- Run `systemctl disable --now stratum-loom-reload.timer`. Left on, it can start the façade again.
- Run `docker compose down` on the sidecar as the node user.
- Restore `/var/lib/stratum-rollback/gateway-pre-muse-20261221.toml`, check it and restart
  `stratum-gateway`.
- Re-enable the operator's reload timer and Loom containers.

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
NVCC_PREPEND_FLAGS="-ccbin /usr/bin/g++-15" make -j6 ARCH=sm_89 sandbox-gpu   # sm_75 for the old Turing cards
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

The two RTX 6000 Ada cards lack MIG and hardware confidential computing.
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
