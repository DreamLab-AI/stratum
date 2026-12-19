# Step 4b slice 2 expectations: workspace profile, MCP hub, shared memory

Source decisions: D15 and D16 in [ADR](../design/ADR.md), extending D05, D09 and D13. Roadmap: [Step 4b and Step 4c](../design/roadmap.md).

## Status of this contract

Revision 3 (8 December 2026): the member skill store section gains S4 to S12, for `check` and `project` reading the member store and for the limit on its size. Revision 2 (8 December 2026): the decline recorder section (D1 to D17) is added and its row leaves the "left out" table. Revision 1 (7 December 2026) was written with the build of `0.1.0-alpha.9`. Cases marked **tests** are checked by `cargo test` in the named crate. Cases marked **host** need a run on a node with a real workspace; each says in its own cell how far it has been run. The step is ticked on the roadmap only after the host cases pass.

## What this slice delivers, and what it leaves out

A workspace's agent environment is declared in one profile document. On every attach one projector writes it into each harness and records what it wrote. Services the workspace needs run outside it, behind Unix sockets, started by one host daemon. A node whose operator already has a governed memory corpus reaches it through that daemon, and `stratum-memory` stops writing to it.

Left out, with where it goes:

| Left out | Goes to |
|---|---|
| `stratum-sessions` and declarative tabs (D09) | Its own slice of Step 4b, since built: [declared workspace tabs](step-4b-sessions.md). |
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
| P8 | Each of the four harnesses starts and lists the projected servers after an attach. | host: `claude`, `codex` and `opencode` passed at alpha.20; **`agy` failed** (it reads `~/.gemini/config/mcp_config.json`, not the `settings.json` the projector writes), [record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance). Built in alpha.21 (the projector writes `agy`'s own file in the shape `agy mcp add` writes, and removes the servers it wrote to `settings.json`; unit cases `p8_*`); the host run has not been done, so `agy` stays open. It must list the registry's SSE entry as well, which the fixture does not cover |
| P9 | A workspace on a minimal profile shows none of another profile's features. | host: passed at alpha.17, [record](../evidence/step-4b/alpha17-host-run.md) |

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
| H8 | From inside a workspace, every server the profile names answers a tool listing, and no projected entry points at a service outside the node's own hub and relay. | second half: **tests** (`h8_nothing_shipped_for_a_workspace_names_a_host_outside_the_node`, `cargo test -p stratum-runner`: every URL in the shipped registry is loopback, a Unix socket or a bare relay name; the one external entry, `context7`, was removed from `deploy/workhorse/mcp.json`). First half: host, passed; [record of the alpha.10 run](../evidence/step-4b/alpha10-host-run.md) found the external entry. At alpha.17 the host run failed the second half on the entry again ([record](../evidence/step-4b/alpha17-host-run.md)); the removal is in PR #15, after the tag, and has not been re-run on a host. |

## Floor tier (`stratum-runner`)

| # | Expectation | Checked by |
|---|---|---|
| F1 | With a floor file set, every workspace container has it read-only at the managed-policy path and the neutral path; a job container has neither; nothing else about the container changes. | tests |
| F2 | The runner refuses to start on a floor file that is missing, empty, over 64 KiB, not a regular file, or writable by group or others, and never prints its content. | tests |
| F3 | In a real workspace the harness loads the floor in a session and a subagent, and the member cannot change or unmount it. | host: mount and immutability shown (alpha.10, alpha.17 and alpha.20), harness loading not checked, [record](../evidence/step-4b/alpha17-host-run.md), [alpha.20](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance) |

## Decline recorder (`stratum-floor`)

The floor file tells every agent that a report beginning `DECLINED:`, or a follow-up beginning `FLOOR:`, is recorded verbatim and shown to the member at their next turn. `stratum-floor` is what makes that true in a workspace. It is a Claude Code hook (`Stop`, `SubagentStop`, `UserPromptSubmit`) and a command the member runs (`list`, `flush`).

A record is kept in two places, both the member's own. The **spool** is a directory of private files in the member's credential directory (`/workspace/.stratum-auth/floor`), written and synced before anything else is tried. The **store** is the member's own `stratum-memory` socket (`/run/memory/memory.sock`), namespace `floor-records`. The recorder never writes to the node's shared memory, the hub or any other socket.

| # | Expectation | Checked by |
|---|---|---|
| D1 | A final message that begins `DECLINED:` or `FLOOR:` is a record. Leading whitespace and the Markdown an agent may wrap the first word in (`*`, `_`, `#`, `>`, a backtick) are skipped, and letter case is ignored. A message that only mentions either word later is not a record. | tests |
| D2 | The message read is the payload's `last_assistant_message`; when that is absent or blank, the last assistant text of the transcript the payload names (a subagent's own transcript on `SubagentStop`). | tests |
| D3 | The words are kept byte for byte, with nothing trimmed or rewritten, beside the time, hook event, session, agent and working directory. Words over 262,144 bytes are cut at a character boundary at or below that limit, and the record and every listing say that it was cut and how many bytes the message had. | tests |
| D4 | The record is written to the spool, in a file of mode 0600 inside a directory of mode 0700, and synced, before the store is tried. A store that hangs, or a hook killed while it waits, loses nothing. | tests |
| D5 | A store counts as done only when `memory_store` answers `success: true` and `memory_retrieve` then returns the same value. A refusal, `success: false`, an answer without `success`, a JSON-RPC error, a missing socket, a closed connection, a timeout and a read-back that differs each count as a failure. | tests |
| D6 | After a failure the record stays in the spool, the failure is written to the recorder's log and standard error with its reason, and the member is told at their next turn and by `list` that the record is not in their store. | tests |
| D7 | A record the store did not take is tried again on every later `Stop` or `SubagentStop`, on `list` and on `flush`. `flush` exits 1 while any record is still not stored. A retry writes the same key, so a record is never stored twice. After the store has failed to answer at all, a turn with nothing new to record leaves it alone for one minute, so a store that hangs does not cost every turn a wait; a new record, `list` and `flush` always try. | tests |
| D8 | On the member's own next prompt, the hook answers with one line that counts the unread records by kind, quotes the start of the oldest, counts those not yet stored and names the command that shows them. The line is given both as a message for the member and as context for the agent. A subagent's turn and a turn the harness wrote get nothing. | tests |
| D9 | `list` prints every unread record in full. It marks them read when its output is a terminal or `--clear` is given, and otherwise says that it has cleared nothing. A record leaves the spool only when it is both read and stored. | tests |
| D10 | Printed to a terminal, a control character in the words other than a newline or a tab is shown as an escape, and the listing says so. The spool and the store keep the original bytes. | tests |
| D11 | A hook invocation always exits 0, whatever fails: an unknown event, bad arguments, a payload that is not JSON, a spool that cannot be written, a store that fails. `Stop` and `SubagentStop` never write to standard output. | tests |
| D12 | A spool file that cannot be parsed is left where it is, counted and named by `list`, and never deleted by the recorder. | tests |
| D13 | The log holds times, keys, sizes and reasons, and none of the words. | tests |
| D14 | The shipped workhorse profile projects the three hooks into Claude Code's settings, the ledger records them under the feature `floor-recorder`, and removing the feature from the profile removes exactly those three. The feature requires no service, so it is projected when the store is down. | tests |
| D15 | In a real workspace, a session and a subagent that end on `DECLINED:` each leave a record that the member retrieves from their own `stratum-memory`, and the member sees the line at their next prompt. | host |
| D16 | With the member's store forced to fail (case M8), the hook still exits 0, the record is in the spool, the next prompt says it is not stored, and `flush` stores it once the store answers again. | host: passed at alpha.17, [record](../evidence/step-4b/alpha17-host-run.md) |
| D17 | Another member's workspace, and a job granted the same slot on a node that sets `--workspace-auth-root`, can read neither the spool nor the store. A slot handed to another member holds no spool. | host: spool, store and socket directory passed at alpha.17 ([record](../evidence/step-4b/alpha17-host-run.md)); the job half passed at alpha.20, and the handed-on slot passed on the wipe check and the slot's reassignment alone, because the receiver-side search was faulty ([record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)) |

What the recorder does not do, stated so that nobody relies on it:

- **Other harnesses.** The projector writes the recorder's hooks for Claude Code and, since the hooks were extended to other harnesses, for Codex, whose hook payloads match. A decline made in Antigravity or OpenCode is not recorded. No case here covers Codex yet.
- **The agent itself.** The agent runs as the member's own user, so it can read, change or delete the spool and the store, and it can run `list --clear`. The recorder keeps an honest agent's words; it is not a tamper-proof log.
- **A node without `--workspace-auth-root`.** There the credential directory lies inside the slot, so a job granted that slot can read the spool, as it can the harness logins.
- **The administrator.** The recorder gives the administrator no way to read a member's records. Whoever is root on the host can read any file on it; that is outside this contract.
- **A message over the limit.** Only the first 262,144 bytes are kept (D3). The whole message is still in the harness's own transcript.

## Member skill store (`stratum-runner`, `stratum-skills`)

| # | Expectation | Checked by |
|---|---|---|
| S1 | With a member skill root set, each workspace container has its own slot's directory read-write at the member store path and the variable naming it; no other member's directory is mounted there; a job container has neither; nothing else about the container changes. | tests |
| S2 | A member skill that takes a reviewed skill's name is refused by `add`, and one written into the store directly is hidden and reported: the reviewed skill is the one served. | tests |
| S3 | In a real workspace, a skill added with `stratum-skills add` is found by `skills_search` there within a minute, and is still found after the workspace is restarted. | host: passed at alpha.17 (found, and found again after a worker restart), [record](../evidence/step-4b/alpha17-host-run.md) |
| S4 | Where there is a member store, `check` judges member skills by the same probes as reviewed ones, and every skill in its JSON and Markdown reports carries its origin, decided by the store it was read from and never by what an index claims. A member skill that takes a reviewed skill's name is left out and listed as a clash. A member index that cannot be read is noted and the reviewed skills are still checked. | tests |
| S5 | A member index entry that names a requirement which is not a plain name is left out and noted by every reader (`serve`, `check`, `project`), so nothing a member wrote reaches a probe or a report as anything but a plain name. | tests |
| S6 | With no member store named, or nothing at the path named (an empty directory, as in a workspace image with nothing mounted there), `check` and `project` write what they wrote before: the same report keys, the same Markdown, and the same harness files, ledger and projection report, byte for byte. | tests |
| S7 | `project` links no member skill into a harness's skill folder unless the profile says `[skills] member = "link"`. Without it, and without a profile, no member skill is linked, a link into the member store found in a skill folder is removed, and the instruction block says that member-made skills are unreviewed and found by search. | tests |
| S8 | With `[skills] member = "link"`, each member skill that can work here is linked in every harness's skill folder as a link into the member store. It is never counted among the pinned or approved skills; the instruction block and the report name it as member-made and unreviewed. A member skill hidden by a reviewed name is not linked and is reported. A real directory of the same name is the owner's and stays. A skill that is removed, or an opt-in that is withdrawn, takes the link away on the next run. A second run changes nothing. | tests |
| S9 | `add` refuses when it would leave the member store larger than before and over a limit: 268,435,456 bytes of skill trees or 256 skills by default, set by `--member-max-bytes` and `--member-max-skills`, or by `STRATUM_SKILLS_MEMBER_MAX_BYTES` and `STRATUM_SKILLS_MEMBER_MAX_SKILLS` when the flag is absent. The refusal exits 3, names the limit, what the store holds and what it would hold, and writes no tree, link or index: a store that existed is byte for byte as it was. A limit that is not a number is an error (exit 1), never the default. | tests |
| S10 | The store is measured under the lock `add` already holds: of two `add`s started together that each fit and do not fit together, exactly one succeeds. | tests |
| S11 | Where there is a member store, `skills_list` and the `check` reports say what it holds (skills and bytes). Without one they carry no such field. | tests |
| S12 | In a real workspace on a node with a member skill root: the attach-time `check` report lists an added skill as member-made; under a profile with `[skills] member = "link"` the skill is in each harness's skill folder after the next attach and the harness lists it; under the shipped profile it is in none; and an `add` past a lowered limit exits 3 and changes nothing. | host: link, shipped and limit passed at alpha.17; "the harness lists it" not run (no harness; the link profile also needs `meta`, which the alpha.20 image lacks), [record](../evidence/step-4b/alpha17-host-run.md) |

## Shared memory

| # | Expectation | Checked by |
|---|---|---|
| M1 | In `agentbox` mode `memory_store` and `memory_delete` are refused before any SQL runs, with `success: false`. | tests |
| M2 | Every failed tool call returns `success: false` and every successful one `success: true`, in both modes. | tests |
| M3 | In `agentbox` mode an expired row is not returned, and `"*"` means every namespace except the protected ones. | tests |
| M4 | With an embedder configured, a store whose embedding fails writes nothing. | tests |
| M5 | From inside a workspace, a key written by the governed server elsewhere is retrieved with its metadata intact. | host: value retrieved, metadata not inspected, [record](../evidence/step-4b/alpha10-host-run.md) |
| M6 | A key written from the workspace through the hub is found by semantic search from the governed server's other clients. | host: passed, [record](../evidence/step-4b/alpha10-host-run.md) |
| M7 | A write to a protected namespace from the workspace is refused. | host |
| M8 | A forced store failure reaches the decline recorder as a failure. The recorder's half is D5 and D6 (tests) and D16 (host). | host: passed at alpha.17, [record](../evidence/step-4b/alpha17-host-run.md) |
| M9 | The workspace holds no database password and has no route to the database. | host: passed, [record](../evidence/step-4b/alpha10-host-run.md) |
