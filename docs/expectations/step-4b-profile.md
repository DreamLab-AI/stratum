# Step 4b slice 2 expectations: workspace profile, MCP hub, shared memory

Source decisions: D15 and D16 in [ADR](../design/ADR.md), extending D05, D09 and D13. Roadmap: [Step 4b and Step 4c](../design/roadmap.md).

## Status of this contract

Revision 1 (7 December 2026). Written with the build of `0.1.0-alpha.9`. Cases marked **tests** are checked by `cargo test` in the named crate. Cases marked **host** need a run on a node with a real workspace and are not yet run. The step is ticked on the roadmap only after the host cases pass.

## What this slice delivers, and what it leaves out

A workspace's agent environment is declared in one profile document. On every attach one projector writes it into each harness and records what it wrote. Services the workspace needs run outside it, behind Unix sockets, started by one host daemon. A node whose operator already has a governed memory corpus reaches it through that daemon, and `stratum-memory` stops writing to it.

Left out, with where it goes:

| Left out | Goes to |
|---|---|
| Recording a decline in the tenant's store (D13) | Next slice of Step 4b. The floor tier itself is delivered: see F1 to F3. |
| `stratum-sessions` and declarative tabs (D09) | Its own slice of Step 4b. |
| A hub per member with that member's credentials | With the D05 package contract. The alpha.9 hub is node-shared, for a single-operator node. |
| Harness plugins installed from the skill store | Open under D15. |
| A Rust writer for a shared memory corpus | Gated on the conformance suite (D16 item 6). |
| Semantic search in tenant memory | Step 4c. |
| Trajectory capture and learned patterns | A later opt-in package (D13). |
| Scheduled autonomous work | Step 4f, as a job. |

## Terms

- **Profile**: the TOML document that lists features. It holds names of secrets, never values.
- **Feature**: a named set of MCP servers, hooks, instruction text and harness settings, with the services it requires.
- **Ledger**: the projector's record of every entry it wrote and which feature asked for it.
- **Owner entry**: anything in a harness configuration that the projector did not write.
- **Resident server**: a stateless stdio MCP server the hub runs once and shares between callers.
- **Per-connection server**: a stdio MCP server the hub starts for each connection and stops when it closes.
- **Shared memory**: an operator's existing memory corpus, written by its own governed server.

## Projector (`stratum-skills`)

| # | Expectation | Checked by |
|---|---|---|
| P1 | Two runs with the same profile, harness files and reachable services leave every written file and the ledger byte-identical. | tests |
| P2 | Removing a feature from the profile removes exactly the entries the ledger records for it. Owner entries and other features' entries are unchanged byte for byte. | tests |
| P3 | Two features claiming one single slot with no resolution is an error that names both, and nothing is written to that slot. A named owner or chain resolves it. | tests |
| P4 | A feature whose required service does not answer is omitted whole and listed in the report with the reason. It is applied on the first run after the service answers. | tests |
| P5 | The projector does not overwrite an owner-set settings key or an owner-defined server of the same name. It reports the refusal. | tests |
| P6 | A profile with an unknown key or a malformed name is rejected before anything is written. | tests |
| P7 | A registry-only deployment (no profile) behaves as before, and its earlier state file is migrated without losing ownership. | tests |
| P8 | Each of the four harnesses starts and lists the projected servers after an attach. | host |
| P9 | A workspace on a minimal profile shows none of another profile's features. | host |

## Hub (`stratum-hub`)

| # | Expectation | Checked by |
|---|---|---|
| H1 | A request selects a configured server name and nothing else. An unknown name is refused. No request field reaches a command line, an environment or a path. | tests |
| H2 | A child starts with a cleared environment plus the configured entries. A credentials file readable by group or others stops the daemon at start. | tests |
| H3 | Two callers of one resident server that use the same request id each get their own answer. | tests |
| H4 | A resident server that dies is restarted and the next call succeeds. One that never answers produces a timeout, not a hung caller. | tests |
| H5 | Closing a per-connection socket ends its child. Two connections get two processes. A connection over the configured limit is closed at once. | tests |
| H6 | An oversized request is refused. Logs carry names, sizes and durations and no request or response content. | tests |
| H7 | Only the configured uid can connect to a hub socket. | host: passed, [record](../evidence/step-4b/hub-host-run.md) |
| H8 | From inside a workspace, every server the profile names answers a tool listing, and no projected entry points at a service outside the node's own hub and relay. | host |

## Floor tier (`stratum-runner`)

| # | Expectation | Checked by |
|---|---|---|
| F1 | With a floor file set, every workspace container has it read-only at the managed-policy path and the neutral path; a job container has neither; nothing else about the container changes. | tests |
| F2 | The runner refuses to start on a floor file that is missing, empty, over 64 KiB, not a regular file, or writable by group or others, and never prints its content. | tests |
| F3 | In a real workspace the harness loads the floor in a session and a subagent, and the member cannot change or unmount it. | host |

## Member skill store (`stratum-runner`, `stratum-skills`)

| # | Expectation | Checked by |
|---|---|---|
| S1 | With a member skill root set, each workspace container has its own slot's directory read-write at the member store path and the variable naming it; no other member's directory is mounted there; a job container has neither; nothing else about the container changes. | tests |
| S2 | A member skill that takes a reviewed skill's name is refused by `add`, and one written into the store directly is hidden and reported: the reviewed skill is the one served. | tests |
| S3 | In a real workspace, a skill added with `stratum-skills add` is found by `skills_search` there within a minute, and is still found after the workspace is restarted. | host |

## Shared memory

| # | Expectation | Checked by |
|---|---|---|
| M1 | In `agentbox` mode `memory_store` and `memory_delete` are refused before any SQL runs, with `success: false`. | tests |
| M2 | Every failed tool call returns `success: false` and every successful one `success: true`, in both modes. | tests |
| M3 | In `agentbox` mode an expired row is not returned, and `"*"` means every namespace except the protected ones. | tests |
| M4 | With an embedder configured, a store whose embedding fails writes nothing. | tests |
| M5 | From inside a workspace, a key written by the governed server elsewhere is retrieved with its metadata intact. | host |
| M6 | A key written from the workspace through the hub is found by semantic search from the governed server's other clients. | host |
| M7 | A write to a protected namespace from the workspace is refused. | host |
| M8 | A forced store failure reaches the decline recorder as a failure. | host |
| M9 | The workspace holds no database password and has no route to the database. | host |
