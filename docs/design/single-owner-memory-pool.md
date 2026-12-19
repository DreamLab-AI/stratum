# One memory pool for a single-owner node

[Decision register](ADR.md) · [Agentbox retirement](agentbox-retirement.md) · [`stratum-recall`](../crates/stratum-recall.md) · [`stratum-skills` profiles](../crates/stratum-skills.md#the-workspace-profile)

## D16 amendment · On a single-owner node the governed server may be the only memory

**Recorded 19 December 2026 at the operator's choice; applied by hand on one single-owner node the same day, before the include below existed.** It amends [D16](ADR.md) (shared memory has one writer implementation) and applies only to single-owner nodes. A node with more than one member keeps each member's own store and must not use it.

### The problem

A single-owner node can end up with two memories. One is the member's own `stratum-memory` store, which the base workhorse profile projects. The other is the operator's governed corpus, which [`owner-memory.profile.inc.toml`](../../deploy/examples/owner-memory.profile.inc.toml) adds through the hub (D15, tier 3). It may also have a third: a read-only copy of history carried over from an earlier deployment.

Agents then have to choose where to write. A fact can be saved to one memory and searched for in another, and each recall reaches only part of what is remembered. The operator chose one pool with one writer.

### Decision

On a single-owner node the governed server may be the workspace's only memory:

- **Not started.** The member's `stratum-memory` server is not started for that member.
- **No server offered.** The workhorse profile's `member-memory` feature declares the `stratum-memory` MCP server; the registry, which has no requirements and is projected on every attach, does not list it. Replacing `member-memory` therefore takes the server away from every harness, with no edit to the registry baked into the image.
- **No history store.** No separate history socket is mounted. Anything carried over is in the pool.
- **The include.** The private profile appends [`owner-single-pool.profile.inc.toml`](../../deploy/examples/owner-single-pool.profile.inc.toml), not `owner-memory.profile.inc.toml`. Appending both is refused, because both declare `shared-memory`.
- **What the include projects.**
  - Its `shared-memory` feature replaces the base `member-memory` feature, using the profile field `replaces`. It is essential. It carries the memory instruction written for one pool, the MCP bridge and the three recall hooks.
  - Its `pool-floor-recorder` feature replaces `floor-recorder`, with the same three hooks storing declines in the pool.
  - Both features name the pool's socket on their hook command lines.

**D16 still holds.** The governed server is the only process that writes the corpus. The workspace reaches it only through the hub's per-connection server, holds no database credential and has no route to the database. `stratum-memory` does not run, so it writes nothing anywhere. One writer implementation, as D16 requires.

### Orchestration tools through the same server

A governed server may also proxy tools that are not memory, for example swarm or agent orchestration, on one condition: none of the tools it proxies is named `memory_*`. That keeps the pool the only memory. A proxied memory tool would be a second writer behind the first one's name, and the projector could not tell the two apart. The operator checks the condition against the server's `tools/list` whenever the proxied set changes.

This repository ships no orchestration package and no script to pin one.

### What the projector does

- **Replaced features.** `member-memory` (with its `stratum-memory` server) and `floor-recorder` are reported as `omitted`, with the reason "replaced by `shared-memory`" or "replaced by `pool-floor-recorder`". Neither is written. A replaced feature never raises the essential-feature warning, so the absent member store does not warn on every attach.
- **Pool down.** If the pool's socket does not answer at attach, `shared-memory` is omitted and warned about, and agents are told memory is missing ([essential features](../crates/stratum-skills.md#essential-features-and-missing-tools)). The floor recorder is still projected and keeps declines in its spool.
- **Loud failures.** A replacement that names a feature the profile does not declare is refused when the profile is read, as is a feature that two others both replace.

### Why the hooks carry the socket

The attach script sets `STRATUM_MEMORY_SOCKET` to the member store's socket in every terminal pane, and harnesses inherit it. An option on the hook's command line wins over that whichever harness runs the hook, and needs no new projector feature. Setting the variable in one harness's own settings would cover that harness only.

`stratum-recall` is also given `--legacy-socket=`, meaning no history store, and `--memory-server shared-memory`, so that each recall answer names the tool agents should save with.

### Known limits

- **Recall in three harnesses, decline recording in two.** The include projects the recall hooks for Claude Code, Codex and Antigravity, and the decline recorder for Claude Code and Codex. Antigravity has no recorder, because `stratum-floor` does not read its payloads. OpenCode has no hook file, so it gets the instruction and the `shared-memory` tools only.
- **Codex hooks need review once.** Codex runs a projected hook only after the member has reviewed it in Codex, and again after it changes or moves. The projector does not approve hooks on the member's behalf ([why](../crates/stratum-skills.md#hooks-for-codex-and-antigravity)).
- **`stratum-floor list` in a pane.** Run in a terminal pane, the command reads the pane's variable, which still names the member store. Pass `--socket /run/sidecars/shared-memory.sock` to it.
- **Older notes name older servers.** Notes in the pool, and a member's own instruction files, may name the same tools under an earlier server's name. The projector's stale-tool check reports such names in instruction files whenever that server is absent from the node. That is intended: the member should rename them.
- **Different response shapes.** The pool's server does not answer exactly as `stratum-memory` does:
  - search rows carry `value`, possibly cut short, not `snippet`;
  - list rows come under `entries`;
  - it refuses tool calls before the MCP `initialize` handshake.

  `stratum-recall` and `stratum-floor` handle each of these.
