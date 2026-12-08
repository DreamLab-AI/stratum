# Step 4b and 4c: `0.1.0-alpha.10` host run (8 December 2026)

A three-node mesh was moved to `0.1.0-alpha.10`, and one node's tenant side (rootless Docker, a runner that had been on `0.1.0-alpha.7`, two slots with credential and cache roots) was cut over to the alpha.10 runner and a new workhorse workspace image. Everything below was observed on that node, from the host and from inside the one running workspace. One node, one member, one run.

## Mesh

| Observed | |
|---|---|
| Version and lock | All three nodes report `0.1.0-alpha.10` and the same `deploy/Cargo.lock` SHA-256 (`a8d03770…`), from images built once and loaded on each. |
| Federation | Each node sent a tagged message to both peers; each node's inbox held both. Six of six. |

## Hub (`stratum-hub`) under its systemd unit

See [the hub record](hub-host-run.md#second-run-under-the-systemd-unit-8-december-2026-010-alpha10). The released alpha.10 hub does not work under the shipped unit. Two faults, both needing `CAP_FOWNER` the unit does not grant, were fixed on `main` after the tag:

1. A socket was given to its owner before its mode was set, so the hub never started.
2. A server's home directory was given to the child's user on the first start and its mode set again on the next, so the first session of a per-connection server started and every later one was refused; resident servers would have failed the same way after a restart.

With both fixes, after a restart over existing home directories: eight resident servers answer, and per-connection sessions start repeatedly.

## Cut-over

| Observed | |
|---|---|
| Compose | The alpha.10 tenant files with the floor override passed `docker compose config` with the node's existing env file plus the new settings; only optional variables were added since alpha.7. |
| Rollback | The first attempt failed at container creation and the node was returned to the alpha.7 runner, its env file and its skill store. |
| Why it failed | **A rootless Docker daemon keeps a private copy of `/etc` and `/run`.** A floor file written under `/etc` after the daemon started does not exist for it (`bind source path does not exist`). Under `/var/lib` it mounts. |
| Second attempt | The runner came up on `0.1.0-alpha.10`, serving both slots. An attach created a workspace on the new image. |
| Slot directories | Every slot already had its directory under the credential and cache roots, so the alpha.10 rule was met; member skill directories were created before the cut-over. |

## Inside the workspace

| Case | Observed | Verdict |
|---|---|---|
| Projection report | `registry`, `floor-recorder`, `hub-services` and `shared-memory` applied; `meta` omitted (`not on PATH`, the image does not carry it); no clashes, nothing refused. On the first attach `shared-memory` was omitted with "accepted and closed the connection (its upstream is probably down)", which was true (hub fault 2), and it was applied on the next attach. | as designed |
| **H7** | Hub sockets `srw-------`, owned by the configured uid. | passed |
| **H8** | Each of the eight hub servers answered `tools/list` from inside, through the bridge. Of the projected entries in the Claude Code configuration, one (`context7`) is an HTTPS URL outside the node, reached through the egress proxy; the rest are local commands, the hub, or relayed sidecars. | first half passed; the second half does not hold as written |
| **M5** | A key written by another client was retrieved through the hub's shared-memory server (`success: true`, 1,043 bytes). Its metadata was not inspected. | value only |
| **M6** | A key stored from the workspace through the hub was the top result of a semantic search from the governed server's other client. | passed |
| **M9** | No interface other than loopback; no database password variable. | passed |
| The member's own store | `stratum-memory` on the member's socket listed its six tools. | answers |
| **F3** | The floor is mounted read-only at both paths; a write to either was refused. Whether a harness loads it in a session and a subagent was not checked. | mount and immutability only |
| **T27** | Eight tabs in the declared order with `alpha` current; the proxy variables and `STRATUM_MEMORY_SOCKET` are in the tmux server's environment; a detach and attach left the tabs as they were. The secrets file's names were not checked (this slot has no such file). | passed except the secrets names |
| Recorder | The three `stratum-floor` hooks are in the Claude Code settings; `stratum-floor list` runs and reports no records. No decline was made. | projected; **D15 to D17 not run** |
| **S3** | A skill added with `stratum-skills add` was found by `skills_search` at once, shown as member-made, and gone after `remove`. Not checked after a workspace restart. | first half passed |

## Things this run found that are not yet fixed

- `stratum-skills add <dir>` names the skill after the directory, not after the `name` in its front matter.
- In the member store, `index.json` was mode 0666 and `sha256/` 0777 (inside a 0700 directory, so not exposed).
- `stratum-skills` has no `--version`.
- The workspace image build needs room for its whole context where the building daemon stores data; here that was the same volume as other work and it ran out.

## Not run

P8 and P9 (each harness lists its servers; a minimal profile), M7 (a protected-namespace write), M8 and D15 to D17 (a real decline, a forced store failure, isolation from a job), S12, T28 to T31, the slot wipe of member directories, the signer under load, the model gateway (not deployed), and meta (not in the image).

## Second pass the same day, and `0.1.0-alpha.11`

More cases were run inside the same workspace, and the faults found were fixed and released as `0.1.0-alpha.11`, which all three nodes then ran (same lock on each, federation six of six again). The tenant runner and the workspace image stayed on alpha.10.

| Case | Observed | Verdict |
|---|---|---|
| **P8**, Claude Code only | `claude mcp list`: 20 projected servers, 18 connected. The external HTTPS entry failed on name resolution (a workspace has no resolver; the harness's MCP client did not use the proxy), and one relayed service refused the request because this slot has no token configured. Codex and `OpenCode` started (`--version`); their listings were not taken. | part |
| **D16** | The recorder was driven with a hook payload written by hand and labelled as a test; no agent declined anything. With the store's socket path wrong: the hook exited 0, the record was in the spool at mode 0600, and the next-prompt line said one record was not yet in the store. | first half passed |
| D16, the store back | `flush` still reported the record as not stored, although a search found it in the store. The store was a `stratum-memory` from before `0.1.0-alpha.9`, whose answers carry no `success`; the recorder does not count such an answer. | version skew, not a recorder fault |
| **S12**, limit | An `add` with the skill limit lowered to 0 exited 3 with a message naming the limit, and the index was unchanged. | that part passed |
| **T29**, part | `stratum-sessions apply` and `list` work on the image's tmux 3.3a. The crate's own tmux tests were not run there. | part |
| **T28**, part | A member declaration adding one tab took effect at once with `stratum-sessions apply` (nine tabs, the new one marked `member`). A malformed member file did not stop an apply (exit 0, the node tabs kept) and the member's running tab was left open and reported as drift. With the file removed the list was the eight node tabs again. Not checked across a worker restart, and `--reorder` was not run. | part |
| **T28**, rest | With the declaration in place the worker was restarted: no tmux server existed until the next attach, the file was still there, and the first attach showed nine tabs with the member's tab at index 8 marked `member`. `stratum-sessions apply --reorder` exited 0 with the same order. The file was then removed and the list was the eight node tabs. | passed |
| Persistence | The workspace and its eight tabs survived the node's restart for alpha.11; a new attach found them as they were. | observed |

What the pass found:

- **A member's private database in the shared table layout.** `stratum-memory` from alpha.9 treats the `agentbox` layout as a corpus another server governs and makes it read-only. The layout does not say who owns the database. `0.1.0-alpha.11` adds `--own-database`.
- **Which process serves a member's socket matters more than which image is installed.** On this node one member's socket was served by an older host-run `stratum-memory` bridged to the shared corpus, not by that member's container. Starting an upgraded container on the same path silently moved the member's memory tool to a different, nearly empty database. It was put back within minutes. An upgrade of memory sidecars has to begin by asking each socket what serves it.
- The test record and its spool file were removed afterwards.

Still not run: a real decline end to end (D15), isolation from a job and another member (D17), M7, M8 against a released sidecar, P9, S12's linking half, T30, T31, the slot wipe of member directories, the gateway and meta.
