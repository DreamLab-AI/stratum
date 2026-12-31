# Default Interactive Workspace Environment (Step 4b/4c)

Every interactive Stratum workspace (`stratum attach`) ships with the full
daily-driver coding environment inside the hardened
`workspace/1` tenant container boundary (`--read-only`, `--cap-drop=ALL`,
`no-new-privileges`, `network_mode: none`, private IPC/cgroup namespaces,
UID/GID `65532:65532`, fixed-size ext4 slot mounted at `/workspace`).

This document specifies each default feature as it moves into Stratum.

## Pick a node from one terminal

Run [stratum-fleet](../../deploy/workspace/stratum-fleet) on a trusted login machine with Bash and tmux. Each entry opens that member's real workspace on a different node. The login machine holds the member credentials. Never install the picker or its keys inside a tenant workspace. Use a separate login account per person.

Each node needs an active membership, available workspace capacity and a reachable gate. A trusted federation peer does not automatically grant membership. Create a private directory at `~/.config/stratum/fleet` or set `STRATUM_FLEET_DIR`. Each profile is a trusted executable named for a node, starting with a lowercase letter and containing lowercase letters, digits, underscores or hyphens. Give the directory and profiles mode 0700. For example, a profile named `north` could contain

```bash
#!/usr/bin/env bash
exec stratum --key-file "$HOME/.config/stratum/north.nsec" attach main --origin https://north.example.org
```

Run `stratum-fleet north south` after preparing both profiles. The first name opens initially. The top bar names the node and the lower bar lists its workspace tabs.

* Press **Ctrl-b s** and choose a node by number or with the arrows and Enter.
* **Ctrl-b 0–7** selects a tab on that node. **Ctrl-b w** opens its window list. For other inner commands, press **Ctrl-b Ctrl-b** followed by the command key.
* **Ctrl-b d** disconnects the picker. Press Enter to retry a disconnected profile.

Each login uses a private tmux socket. Switching nodes sends a detach to the previous inner tmux before closing the connection. An interrupted network connection can prevent a clean detach. The workspace persists subject to that node's worker lifetime. Other clients connected to the same inner session share its active tab. The picker does not copy projects, grant access to models or install monitoring tools. Available charts, telemetry feeds and coding assistants depend on each node's image and configuration.

Run `bash deploy/workspace/check-fleet.sh` to test the keyboard flow in an isolated tmux server with synthetic profiles.

---

## 1. Coding Harnesses Included by Default

The workspace image (`deploy/Dockerfile.workspace.harnesses`, assembled from
the Nix runtime closures of the harnesses via `deploy/workspace-bundle.sh`, and
checked at build time by `deploy/workspace/check-binaries-load.sh`) ships the four primary coding
harnesses plus core CLI tooling:

| Command | Package | Role |
|---|---|---|
| `claude` | Claude Code | Interactive Anthropic coding agent |
| `dspb` | Claude Code | Starts Claude in `bypassPermissions` mode for this invocation and forwards arguments such as `--resume`. Use only in an isolated workspace with trusted inputs. Normal `claude` settings stay unchanged. |
| `codex` | OpenAI Codex CLI | Interactive OpenAI coding agent |
| `agy` | Antigravity CLI | Interactive Google Antigravity coding agent |
| `opencode` | OpenCode v2 (`--standalone --auto`) | Multi-LLM coding agent (per-tab `OPENCODE_CONFIG_CONTENT` prevents daemon collisions) |
| `systemscape` | Systemscape TUI | Tenant-scoped live system & activity monitor (`systemscape` and `systemscape --activity`) |
| [`stratum-sessions`](../crates/stratum-sessions.md) | Workspace tabs | Use `list` to inspect windows and `pick` to select one for the session |
| `fish`, `bash`, `tmux`, `git`, `rg`, `jq`, `curl`, `less` | Core shell & dev utilities | Interactive shell environment |

All binaries live on the immutable read-only root filesystem (`/usr/local/bin`
and `/nix/store`). No tenant can modify them, and no `VOLUME` is declared in
the image (preserving the runner's `image_has_volumes` contract).

---

## 2. Default 8-Tab `tmux` Layout

On first `stratum attach` (when the tenant's private tmux server at
`/run/tmux/stratum.sock` has no session yet), `/usr/local/bin/stratum-workspace-attach`
opens eight named tabs inside the tenant's isolated tmux server and focuses
`alpha`.

The tabs are declared, not scripted: the node's default is
`/etc/stratum/sessions.toml` (`deploy/workspace/sessions.toml`), and the attach
script applies it with `stratum-sessions apply`
([`stratum-sessions`](../crates/stratum-sessions.md),
[contract](../expectations/step-4b-sessions.md)). **Run on a host in part:**
`stratum-sessions` applied the declared tabs in a real workspace at `0.1.0-alpha.10`
([record](../evidence/step-4b/alpha10-host-run.md)), and T29 (list) passed at
`0.1.0-alpha.17`; T30 and T31 passed at `0.1.0-alpha.20` ([contract](../expectations/step-4b-sessions.md)). An image
without it (an older one, or the slim `deploy/Dockerfile.workspace`) seeds the
same eight tabs from the script, as before.

### Monitoring Tabs (4)

| Index | Tab | Command | Purpose |
|---|---|---|---|
| `0` | `System` | `systemscape` (falls back to `top` if absent) | Live CPU, memory, and process view scoped strictly to the tenant container |
| `1` | `Sessions` | Workspace tab overview & switcher | Overview and quick switching across workspace tabs |
| `2` | `Activity` | `systemscape --activity` (falls back to live activity tail) | Live agent and workspace event stream scoped strictly to `/workspace` |
| `3` | `Federation` | `systemscape --federation /run/telemetry` | Cross-federation hardware monitor comparing local and federated peer hosts (CPU, RAM, GPU, disk) synced over Stratum's TLS 1.3 `X25519MLKEM768` NIP-59 transport (`Tab` / `1-9` zooms into any host, `v` toggles comparison view) |

The monitor tabs default to `SYSTEMSCAPE_RENDERER=tgk`. Systemscape 0.6.0
probes the terminal on first focus and keeps the ANSI view when the probe
fails. Set `SYSTEMSCAPE_RENDERER=ansi` before launching to opt out.

Both launchers try the image-owned Systemscape binaries in `/usr/local/bin` and `/opt/stratum/bin`. The Federation tab requests `SYSTEMSCAPE_FEDERATION_VIEW=3d`. Older Systemscape builds open in comparison mode. If the heading reads **SYSTEMSCAPE COMPARE**, press `v` for the selected host, then use `Tab` to move between hosts. Press `f` to toggle flat detail. Give the pane at least 80 columns and 20 rows, with three more rows than the number of sensor channels. These workspace tabs are separate from the operator TUI's `9` and `0` panels.

### Default Work Tabs (4)

| Index | Tab | Working Directory | Purpose |
|---|---|---|---|
| `4` | `alpha` | `/workspace` | Default focused shell — ready to launch `claude`, `codex`, `agy`, or `opencode` |
| `5` | `beta` | `/workspace` | Parallel task / second harness shell |
| `6` | `gamma` | `/workspace` | Parallel task / third harness shell |
| `7` | `delta` | `/workspace` | Parallel task / fourth harness shell |

### Changing the Layout

A member keeps their own declaration at `/workspace/.stratum-auth/sessions.toml`.
It can reorder or disable the tabs above by slug (`system`, `sessions`,
`activity`, `federation`, `alpha`, `beta`, `gamma`, `delta`), add tabs, and
choose which tab is focused. It cannot change what one of the node's tabs
runs. For example, to put `alpha` first and add a log tab:

```toml
schema = "stratum-sessions/1"

[[sessions.tabs]]
slug = "alpha"
order = 1

[[sessions.tabs]]
slug = "logs"
command = ["tail", "-F", "/workspace/app.log"]
on_exit = "restart"
```

`stratum-sessions check` validates it; `stratum-sessions apply --reorder`
applies it to the running session. An apply opens what is missing and never
closes a tab or restarts a running command. A declaration that is refused
does not stop an attach: the node's default is used and `stratum-sessions
list` says why. `stratum-sessions list`, `send <slug> <text>` and `pick`
work from any tab.

### Persistence & Non-Destructive Reconnect

- Detaching (`Ctrl-b d`) or losing SSH leaves all eight tabs and running
  processes alive inside the tenant's container.
- Re-running `stratum attach` reattaches to the existing tmux session without
  disturbing any ad-hoc manual tabs or panes the tenant created. The declared
  tabs are applied only when the session does not exist; a default work tab
  the tenant closed stays closed until `stratum-sessions apply --reopen`.
- Each signed attach and stream request is accepted once: the controller
  remembers its event ID for two minutes, so a captured request sent again
  is refused with 401. A member keeps at most four unused attach tickets; a
  further attach discards the oldest. When the node holds too many pending
  tickets or remembered requests, an attach is answered 429 `rate_limited`
  (it was 503 `runner_unavailable`); try again shortly. Clients must sign
  each attach with a fresh nonce, as `stratum attach` does.
- A client that stops reading for 10 seconds while the workspace sends output
  is disconnected (the tmux session keeps running); a suspension or a node
  shutdown closes a stream at once, even one blocked on such a client.
- Suspending the tenant (`stratum member suspend`) stops the workspace
  container immediately, terminating the tmux server and all child processes.

---

## 3. Persistent Per-Tenant Auth (`/workspace/.stratum-auth`)

Because `/home/stratum` is a fresh `tmpfs` per container start, interactive
subscription/OAuth logins for coding harnesses are persisted in a private,
owner-only directory inside the tenant's workspace slot:

```text
/workspace/.stratum-auth/   (mode 0700, owned by 65532:65532)
├── claude/                 -> symlinked from ~/.claude (+ ~/.claude.json)
├── codex/                  -> symlinked from ~/.codex
├── gemini/                 -> symlinked from ~/.gemini (Antigravity CLI;
│                              its MCP servers are in config/mcp_config.json)
├── opencode-config/        -> symlinked from ~/.config/opencode
├── opencode-data/          -> symlinked from ~/.local/share/opencode
└── gh/                     -> symlinked from ~/.config/gh
```

Security properties:
- Stored inside the tenant's own fixed-size ext4 slot — never shared across
  tenants, never included in `stratum backup` (workspaces are excluded from
  backups), and wiped on `stratum member wipe-workspace`.
- Locked out immediately when the tenant is suspended (their workspace
  container is stopped and reattachment is refused).

A job granted the tenant's slot (Step 3b-3) runs as the same 65532, so with
the directory inside the slot such a job can read these logins. A node that
grants jobs workspace access should set the runner's `--workspace-auth-root`
(`STRATUM_WORKSPACE_AUTH_ROOT`): each slot's credentials then live in
`<root>/<slot>` on the host, mounted over `/workspace/.stratum-auth` in the
interactive worker only, and a job sees the slot's empty directory. That
directory is outside the slot; `stratum member wipe-workspace` empties it
with the slot and frees the slot only once it is empty. The directory itself
stays (the operator makes `<root>/<slot>` for every slot and does not remove
it), and credentials written there for one member, such as its `env` file,
go with the wipe.

---

## 4. Allowlist Egress Proxy Over Unix Socket (`stratum-egress-proxy`)

Workspace containers keep **`network_mode: none`** (zero IP interfaces other
than loopback `lo`). Outbound HTTPS for coding harnesses and package/git tools
flows exclusively through `stratum-egress-proxy`:

```text
[workspace container: network_mode=none]
  claude / codex / agy / opencode / git / curl
    │  HTTPS_PROXY=http://127.0.0.1:8118
    ▼
  stratum-ws-bridge egress (in-container loopback -> /run/egress/egress.sock)
    │  Unix domain socket bind-mounted into container
    ▼
[host/node boundary: stratum-egress-proxy]
  - Parses HTTP CONNECT host:port (port 443 only by default)
  - Checks host against strict domain allowlist (exact or *.suffix)
  - Resolves DNS on the proxy side and REFUSES all loopback, RFC 1918
    private, link-local, ULA, and cloud-metadata IP addresses (anti-SSRF)
  - Tunnels opaque TLS bytes to approved destinations only
  - Serves at most 1,024 connections at once (the next is answered
    `503 Service Unavailable`) and closes a tunnel that carries no byte in
    either direction for 900 seconds; a failed `accept` is logged and retried.
  These limits are per proxy instance, not per workspace: one workspace can
  hold every connection of its instance (the next is answered 503 for all of
  them). Names are resolved as absolute names (`host.`), so an `/etc/hosts` or
  `extra_hosts` pin must match that form, and an operator allowlist entry that
  is a single label meant for a search domain no longer resolves; an
  IPv4-mapped IPv6 answer is dropped from a tunnel's addresses, and a scheduled
  job's tunnel refuses a whole answer that includes one.
```

### Default Allowlist Domains

- **Anthropic (Claude Code):** `api.anthropic.com`, `*.anthropic.com`, `claude.ai`, `*.claude.ai`, `claude.com`, `*.claude.com` (including `platform.claude.com`)
- **OpenAI (Codex):** `api.openai.com`, `*.openai.com`, `chatgpt.com`, `*.chatgpt.com`
- **Google (Antigravity / Gemini):** `*.googleapis.com`, `accounts.google.com`, `oauth2.googleapis.com`, `cloudcode-pa.googleapis.com`
- **OpenCode / Multi-LLM:** `openrouter.ai`, `*.openrouter.ai`, `opencode.ai`, `*.opencode.ai`, `models.dev`, `*.models.dev`
- **Code & Package Registries:** `github.com`, `api.github.com`, `raw.githubusercontent.com`, `objects.githubusercontent.com`, `crates.io`, `static.crates.io`, `index.crates.io`, `registry.npmjs.org`, `pypi.org`, `files.pythonhosted.org`

Operators can extend or restrict this list with `--allow <domain>` or
`--allowlist-file <path>` (repeatable). Any disallowed host or private/LAN IP is refused
with `HTTP/1.1 403 Forbidden` and logged by the proxy.

### Open egress for a single-operator node

The allowlist suits a node that hosts other members. A node whose only member
is its operator, used as a daily workstation, usually needs agents to read any
page they find: with the allowlist, `WebSearch` works (the vendor runs the
search) but `WebFetch` and `curl` of a result page are refused. Start the proxy
with `--allow-any-public-host` instead:

- any host name passes the name check;
- IP literals (`https://192.0.2.1/`) are still refused;
- the port list still applies (443 unless `--allow-port` names others);
- DNS answers that are not public are still dropped, so a name pointing at the
  LAN, loopback or a metadata address is refused (`403`, "non-public IP
  addresses");
- plain `http://` is still answered `405`; the proxy tunnels HTTPS only.

This opens egress for every workspace the proxy serves, so do not use it on a
node with other members. The decision is recorded as the ADR amendment of
19 December 2026. With the template unit, set it in the instance env file
([host README](../../deploy/host/README.md#the-egress-proxys-unit)).

---

## 5. Default External Memory Sidecar (RuVector Postgres + Per-Tenant MCP)

External vector memory is enabled by default via `deploy/compose.memory.yml`
and per-tenant MCP bridges:

- **Database engine:** `ruvnet/ruvector-postgres:2.0.5` pinned by digest on an
  internal-only Docker network (`memory-net: internal: true`, zero published
  host ports).
- **Per-tenant isolation (Step 4c / R13):** Each admitted member receives their
  own Postgres database (`stratum_t_<short_pk>`) and least-privilege Postgres
  role (`stratum_t_<short_pk>`) with access only to their own database. No
  cross-tenant queries or shared credentials exist.
- **Per-tenant MCP socket:** A lightweight `stratum-memory` MCP bridge connects
  as that tenant's role and serves JSON-RPC MCP over a per-tenant Unix socket
  bind-mounted into that tenant's workspace container at
  `/run/memory/memory.sock` (mounted only into that owner's container).
- **Zero-config harness wiring:** At attach time,
  `/usr/local/bin/stratum-workspace-attach` writes the local stdio MCP shim
  (`stratum-ws-bridge stdio --socket /run/memory/memory.sock`, which bridges stdio ↔ the socket and exits with status 1 and one line on standard error when the server closes the socket or a write to it fails (what the server had already sent is delivered first, and a failure of the harness's own output is named as such), so a harness sees the server end at once) into
  the tenant's harness MCP configurations (`claude`, `codex`, `agy`,
  `opencode`), exposing:
  - `memory_store(key, value, namespace?, tags?)`
  - `memory_search(query, namespace?, limit?)`
  - `memory_retrieve(key, namespace?)`
  - `memory_list(namespace?, limit?)`
  - `memory_delete(key, namespace?)`
  - `memory_health()`
- **Degraded behavior:** With no `--embed-url`, `memory_store` commits the
  source text with full-text/keyword search and `memory_health` reports
  `embeddings: degraded`. With one configured, `memory_health` asks the
  endpoint (3 seconds at most) and reports `active` only if it answered, or
  `unreachable` with the reason. In `agentbox` mode a store whose embedding
  fails is refused. Tenant databases use full text by default. With
  [optional tenant vectors](../crates/stratum-memory.md#optional-tenant-semantic-search)
  enabled, a failed embedding also refuses the tenant write or search.
- **Shared existing RuVector Postgres & local embeddings:** For single-user
  hosts already running the `ruvector-postgres` sidecar of an older, governed
  memory server (with `public.memory_entries` using `jsonb` values and
  `ruvector(384)` HNSW embeddings), `stratum-memory` auto-detects the schema
  (`--schema auto|agentbox`)
  and accepts `--embed-url <http://.../v1/embeddings>` + `--embed-model <name>`
  (e.g. local Xinference `bge-small-en-v1.5`) to enable live HNSW cosine search
  while keeping the workspace container `network_mode: none`. The governed
  memory service retains responsibility for shared writes.
- **What makes agents use it (workhorse image).** On a workhorse image the
  attach script's own wiring above is off, and the workhorse profile's
  `member-memory` feature projects the `stratum-memory` server into every
  harness, only while `/run/memory/memory.sock` answers. The image refuses
  to build without that profile. The feature also adds the instruction
  that names the tools (namespaces `project-state`
  and `personal-context`; no file-based auto-memory) and hooks run by
  [`stratum-recall`](../crates/stratum-recall.md) for Claude Code, Codex
  and Antigravity. Those hooks bring relevant entries into each session
  and prompt, save `remember: <note>` prompts, and record each session's
  git HEAD. Codex runs them once the member has reviewed them in Codex. Where an
  operator has mounted an earlier deployment's memory at
  `/run/memory/legacy.sock`, the `legacy-memory` feature projects a
  read-only `legacy-memory` server, and the hook searches that history too.
- **Missing memory is never silent.** `member-memory` is marked essential.
  When `/run/memory/memory.sock` does not answer at attach, the projection
  prints a `warning:` line and records it in its report, and agents find a
  "missing in this workspace" notice in `CLAUDE.md` and `AGENTS.md`. The
  projector also warns when the member's own instruction files name
  `mcp__<server>__` tools that no server on the node provides, such as an
  instruction file carried over from an earlier deployment that still names
  `mcp__claude-flow__*`
  ([details](../crates/stratum-skills.md#essential-features-and-missing-tools)).
  The projector doesn't edit the member's text: replace those names with the
  `stratum-memory` tools. It also warns about any hook in Claude Code's,
  Codex's or Antigravity's hook file, the member's own included, whose
  program does not exist, since such a hook fails every time it fires.
- **One pool on a single-owner node.** An operator whose governed memory
  server should be the only memory appends
  `deploy/examples/owner-single-pool.profile.inc.toml` instead of
  `owner-memory.profile.inc.toml`, and does not start the member's
  `stratum-memory` server. The include's `shared-memory` feature replaces
  `member-memory` and points the recall and floor hooks at the pool
  ([decision](../design/single-owner-memory-pool.md)).

---

## 6. Containerised Targets, Socket Resilience & Host Launcher

- **Distroless container targets (`deploy/Dockerfile`):** All 12 Stratum
  runtime images build from the single multi-stage `deploy/Dockerfile` (every
  binary `cargo-auditable`, digest-pinned `distroless/cc-debian12:nonroot`,
  UID `65532`, no `VOLUME` except `node`):
  - Core node & tenant stack: `node`, `signer`, `gate`, `pod`, `pod-proxy`,
    `egress-jobs`, `runner`, `report`, `probe`
  - Step 4 federation & workspace sidecars: `relay` (`stratum-relay`),
    `egress` (`stratum-egress-proxy`), `memory` (`stratum-memory`)
  - Operators can run `egress` and `memory` either as distroless containers
    (e.g. via `deploy/compose.memory.yml`) or as thin host-side systemd
    bridges when sharing an existing host Postgres/Xinference stack.
- **Socket parent-directory bind mounts:** `stratum-runner` bind-mounts the
  **parent directories** read-only (`/var/lib/stratum-egress` → `/run/egress` and
  `/var/lib/stratum-memory/<owner>` → `/run/memory`) rather than individual
  socket files, so restarting `stratum-egress-proxy` or `stratum-memory` on the
  host (which unlinks and re-binds the socket inode) remains transparent to
  long-lived workspace containers. Shared relay and hub sockets at
  `/run/sidecars` also use a read-only directory. See the [upgrade check](../../deploy/README.md#before-switching-to-the-source-built-runner) for existing workers.
- **Host convenience launcher:** Operators can install a one-line wrapper at
  `/usr/local/bin/stratum-shell` (`stratum-shell [session]`) that invokes
  `stratum --key-file <member.nsec> attach "${1:-main}" --origin <origin> --connect 127.0.0.1:7461`
  to jump straight into the 8-tab workspace from any host terminal.

---

## 7. Multi-Repo Workspaces With meta (Opt-In, Off by Default)

**Run on one host, on a labelled overlay image and not the release image;
the harness, network and plugin-in-workspace halves were not run.** A workhorse image built
with `--build-arg WITH_META=1` carries [meta](https://github.com/gitkb/meta)
(`meta`, `meta-mcp`, `meta-git`, `meta-cargo`), built from a pinned commit.
The default image carries none of it, and nothing below applies to it.
Details, limits and what is still unconfirmed:
[multi-repo workspaces](multi-repo-workspaces.md) ·
[contract](../expectations/multi-repo-workspaces.md) ·
[host run record](../evidence/multi-repo-workspaces/alpha19-host-run.md).

- **MCP server, read-only by default:** on an image with meta, the profile
  feature `meta` gives every harness one server, `meta`, started through
  `stratum-skills tool-filter`. The 14 tools that only look are granted.
  Fetching and pulling, committing, pushing, building and running commands
  are five further groups, each granted only by naming it in the profile
  (`--grant <group>` in `[feature.mcp.meta]`). This is what a harness is
  offered through MCP, not a sandbox: a shell can still run `meta` and `git`.
- **Worktree sets:** `META_WORKTREES=/workspace/meta-sets`, so a set is
  `/workspace/meta-sets/<set>/<repository>` and meta reads no other directory
  of the member's as a set.
- **meta's own folder:** `META_DATA_DIR=/workspace/.stratum-auth/meta`, in
  the slot's credential directory: it outlives the container, and what
  `meta plugin install` puts there is run.
- **A cloned `.meta.yaml` is untrusted:** meta runs the `worktree.hooks` a
  configuration names and tries to start the executables in a workspace's
  `.meta/plugins/`, and has no setting that stops either. A hook runs
  (`noexec` does not stop it, and `noexec` is not a security boundary; seen in
  throwaway containers of the image). A plugin under
  `/workspace` cannot start, because the mount is `noexec`, and a
  `.meta/plugins/meta-git` there makes every `meta git` command in that
  workspace fail. Read both before running `meta` in a workspace somebody
  else made.
- **Remotes:** no new egress. `meta` runs `git`, which goes through the same
  allowlist proxy as before; repository URLs must be `https` on an
  allowlisted host.

## 8. Host Project Directories (Operator Opt-In, Off by Default)

**Run on a host in part (alpha.20, [record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)).** The host operator may bind existing checkouts
on the host into a named member's workspace, at their host path, read-only
unless an entry says `rw`, from a root-written file the runner reads at start
(`--project-mounts-file`, `deploy/tenant-compose.projects.yml`). Nothing a
member or the admin API sends can add one. Jobs never get them, nor does any
other member's workspace; `/workspace` stays the slot, and a slot's wipe does
not touch them. A worker whose project binds differ from the file, whether it
holds an entry the file no longer grants or predates one the file now grants,
is removed when the runner restarts (the log says which); any other change
recreates the member's workspace at its next attach. An `rw` entry lets workspace code run on the host as whoever
next uses that checkout there (git hooks and config, build scripts): see the
guide before granting one. Inside the workspace `findmnt` lists them with
their mode. Details,
refusals and the operator's steps: [project mounts](project-mounts.md) ·
[contract](../expectations/project-mounts.md).

## 9. Workspace limits and variables

The workspace worker's ceilings are set on the runner, by flag or, under the shipped Compose file (`deploy/tenant-compose.defaults.yml`), by the variable beside it. A value a flag cannot raise past the runner's own `--max-*` ceiling is capped there.

| Variable | Runner flag | Default | Meaning |
|---|---|---|---|
| `STRATUM_WORKSPACE_CPUS` | `--workspace-cpus` | 4 | Whole CPUs for a workspace worker (capped by `--max-cpus`). |
| `STRATUM_WORKSPACE_MEMORY_BYTES` | `--workspace-memory-bytes` | 4294967296 (4 GiB) | Worker memory (capped by `--max-memory-bytes`). |
| `STRATUM_WORKSPACE_PIDS` | `--workspace-pids` | 512 | Worker process limit (capped by `--max-pids`). |
| `STRATUM_WORKSPACE_TMP_BYTES` | `--workspace-tmp-bytes` | 536870912 (512 MiB) | Size of the worker's `/tmp` (capped by `--max-tmp-bytes`). |
| `STRATUM_WORKSPACE_HOME_BYTES` | `--workspace-home-bytes` | 134217728 (128 MiB) | Size of the `/home/stratum` tmpfs. |
| `STRATUM_WORKSPACE_NOFILE` | `--workspace-nofile` | 0 | Open-file limit; 0 keeps the tenant daemon's. |
| `STRATUM_WORKSPACE_EXTRA_HOSTS` | `--workspace-extra-host` | none | `name:ip` entries for the worker's `/etc/hosts`, comma-separated; the address must be in `127.0.0.0/8` and each name a single DNS label. The sidecar relay's names go here. |
| `STRATUM_WORKSPACE_GPUS` | `--workspace-gpu` | none | Opt-in GPU: fully qualified CDI device names, comma-separated, given to every workspace worker. See [A GPU in the workspace](#a-gpu-in-the-workspace). |

### A GPU in the workspace

A workspace worker has no GPU unless the operator gives it one. To give one, the tenant daemon must already list the device as a Container Device Interface (CDI) device (`docker info` shows it under `Discovered Devices`; for NVIDIA, generate the specification with the NVIDIA Container Toolkit). Then add the names to the runner's env file and recreate the runner:

```sh
STRATUM_WORKSPACE_GPUS=nvidia.com/gpu=0              # one GPU
# STRATUM_WORKSPACE_GPUS=nvidia.com/gpu=0,nvidia.com/gpu=1
```

Each entry must be a fully qualified CDI name, `vendor.tld/class=name`, in a conservative character set; anything else, a repeated name or more than 16 stops the runner at start. `nvidia.com/gpu=all` is accepted, because it is explicit, but it gives every GPU the daemon knows, including any added later, and cannot be combined with another `nvidia.com/gpu` name. Prefer naming the devices.

The runner sends the names as one `HostConfig.DeviceRequests` entry with driver `cdi`, as `docker run --device nvidia.com/gpu=0` does. Nothing else changes: not privileged, no `Devices` path, every capability still dropped, network `none`, read-only root. The profile the runner compares records the device requests, so a worker holding any device other than the configured ones (or any at all when the variable is unset) differs and is recreated at the next ensure. Jobs never get a device, and a job container holding one fails its identity check. Every workspace worker on the node gets the same devices; there is no per-member choice.

CDI mounts the host's driver libraries into the image's `/usr/lib`, which the workspace's Nix-built programs do not search, so on a worker with `/dev/nvidiactl` the attach script links only the libraries CDI mounted (read from `/proc/self/mountinfo`, with the `libcuda.so.1`-style links beside them; `libcuda*`, `libnvidia*`, `libnvoptix*` and `libnvcuvid*` if the mount table names none) into `~/.stratum-gpu-libs` and prepends that to `LD_LIBRARY_PATH` for every tab.

The workhorse image is built without torch, triton and the CUDA Python packages. For a GPU node, build its toolchain or image with `stratum-skills bundle --tools deploy/workhorse/tools.toml --keep-gpu-packages ...`; the shipped tools files and the default build are unchanged.

The trade-off: a GPU device gives workspace code a path to the host's GPU kernel driver, a large attack surface that the rest of the profile does not narrow, and the GPU is shared with anything else on the host that uses it. Use it on single-owner nodes, or where every member with a workspace is trusted with the host. CDI injection and `cuInit` through the linked libraries have been checked in a throwaway read-only, capability-free container of the workhorse image; a full runner-made worker has not yet had a host run.

`STRATUM_WORKSPACE_PROFILE` is set to `workhorse` in the workhorse image's environment (`deploy/Dockerfile.workspace.workhorse`). Nothing in this repository reads it; it labels the image's profile for tools inside the workspace.

The allowlisting proxy takes `--allow <pattern>` (repeatable), `--allowlist-file <path>`, `--allow-port <port>` (repeatable; the default is 443 alone) and `--no-defaults`, which starts from an empty list instead of the built-in one (section 4). `--allow-port` replaces the default port list rather than adding to it, so name 443 again if it should stay.

### Terminal animations

The workhorse bundle can include [stratum-animate](../../deploy/workspace/stratum-animate).
Build it with `cargo build --locked --release -p stratum-animate` and bundle
the resulting binary. The [Rust renderer](../../crates/stratum-animation)
uses a UTF-8 terminal with Braille glyphs. Add a member tab in
`/workspace/.stratum-auth/sessions.toml` with an unused order, then run
`stratum-sessions check` and `stratum-sessions apply --reorder`.

```toml
[[sessions.tabs]]
slug = "animation"
name = "Animation"
order = 95
command = ["/usr/local/bin/stratum-animate"]
on_exit = "restart"
```

Press **1** for the federation, **2** for the capybara, or **3** for
terrain. Space pauses and resumes. The Voice scene changes pose every four seconds.
**V** advances one pose and holds it. The cycle includes idle, listening,
thinking, speaking, delighted, startled, shy and sleepy. Press **2** to
restart automatic playback. There
is no microphone or voice connection. **Q** quits. Run `stratum-sessions apply`
to restart an exited tab.

The federation reads version 1 snapshots from `/run/telemetry` every two
seconds while visible. Opening those files signals demand to the telemetry
service. Remote samples normally arrive every 150 seconds. Samples over 330 seconds old appear amber. Use repeated `--expect HOST` options to label missing peers. Orbits and pulses are
illustrative. CPU and RAM come from the named hosts. Use `--telemetry DIR`
to point at a fixture directory.

Record all eight poses in 32 seconds with
`stratum-animate voice --seconds 32 --cast /workspace/exchange/voice.cast`.
The output is asciicast v2 at 100 columns by 32 rows. Choose a new file
each time. Federation recordings include host aliases and a snapshot of
utilisation. Review them before sharing. Use `--seconds 8 --fps 15` to
change duration and frame rate.

### Working on Stratum from Stratum

Use one checkout for the mounted project and a separate worktree for each
concurrent change. A shell on the host and an assistant in the workspace can
otherwise stage each other's edits through the same Git index.

| Where a change belongs | Examples |
|---|---|
| Stratum repository | A command, an optional setting, its tests, a portable example and documentation |
| Operator deployment outside the checkout | Trusted peers, host paths, ports, socket ownership, credentials and image pins |
| Member storage | Tab order, launcher arguments, personal history and authentication |
| Separate integration repository | Application-specific clients, build wrappers and workload configuration |

From inside the mounted repository, choose an unused branch and create a
private worktree for a change. Run these commands from the workspace where
the worktree will be used.

```sh
git fetch origin
mkdir -p /workspace/changes
git worktree add -b feature/terminal /workspace/changes/terminal origin/main
cd /workspace/changes/terminal
cargo test --locked -p stratum-animation -p stratum-animate
git status --short
```

Keep the worktree on that member's persistent storage. Git stores administrative
paths, so a worktree created under a workspace-only path may appear unavailable
from the host. Never prune it from the host on that basis. For access from
both environments use a dedicated clone or mount the worktree and its Git
administration directory at compatible paths. Remove a finished worktree with
`git worktree remove` from the environment that created it.

Review and merge each feature separately. Bring the primary checkout forward
with `git pull --ff-only` when it is clean. A mounted script can be tried
immediately by running its path. Image changes require a rebuild, and a runner
setting takes effect on runner startup. Keep the previous image and matching
configuration together for rollback.

### Checking a service connection

Check the application protocol from the target workspace. A name resolving to
loopback, a listening port or a registered MCP entry only verifies one step.
For a read-only HTTP service, request its documented health endpoint. For MCP,
initialize the session, list tools, then run a harmless read. Check a second
member independently whenever a service should be private.

A relay exposes every configured socket to every worker with access to its
directory. Several rootless workers can share a mapped UID. Keep private
endpoints out of shared directories and use member grants for private services.
Never put a host Docker socket, SSH key or provider token in a shared bundle.
