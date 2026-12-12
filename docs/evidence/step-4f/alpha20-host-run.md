# `0.1.0-alpha.20` host run: the upgrade of four nodes and an acceptance run on one rootless host (12 December 2026)

Two runs on 12 December 2026, UTC, one after the other, by one person with scripts written for the day. **Part 1** upgraded four nodes in place from `0.1.0-alpha.19` to `0.1.0-alpha.20`. **Part 2** was an acceptance run of the cases the earlier records left open, on one of those four nodes (rootless Docker, two daemons), with throwaway test members. This file is the record behind the host-status lines in the [Step 4b profile](../../expectations/step-4b-profile.md), [Step 4b sessions](../../expectations/step-4b-sessions.md), [Step 4c gateway](../../expectations/step-4c-gateway.md), [project mounts](../../expectations/project-mounts.md) and [Step 4f](../../expectations/step-4f.md) contracts, the [deployment guide](../../../deploy/README.md) and the [roadmap](../../design/roadmap.md). Earlier records: [alpha.19](alpha19-host-run.md), [alpha.17, Step 4c](../step-4c/alpha17-host-run.md), [alpha.17, Step 4b](../step-4b/alpha17-host-run.md).

The values below are counts, modes, status codes and refusal reasons. The record leaves out host names, user names, addresses, numeric user IDs, host paths, member names and keys, installation, lease and job identifiers, image and container identifiers, backup names and every hash. No secret was printed. The four nodes are named by role: the **forum node**, the **public node**, the **multi-user node** and the **acceptance node** (the one that Part 2 ran on). The test members are numbered.

<a id="alpha20-upgrade"></a>
## Part 1: the upgrade of four nodes from `0.1.0-alpha.19`

**All four nodes were upgraded and checked; none was rolled back.** The order was the forum node, the public node, the multi-user node, then the acceptance node. On each, the runner was recreated first and the node project second, as [the guide](../../../deploy/README.md) orders it. The release tarball's checksum was checked on every host before use. The client crate's checksum in `deploy/stratum-node-cli.sha256` equals the one in the crates.io index and equals the checksum of the `.crate` file downloaded from the registry's storage on the acceptance node.

### What differed from the procedure used at alpha.19

- **The images on the acceptance node were built in the node user's rootless daemon, not by root's Docker.** The alpha.20 `Dockerfile` needs BuildKit (`COPY --chmod`), and root's Docker on that host had no `buildx` plugin, so three build attempts failed at once. The operator's existing `buildx` binary was copied into a scratch Docker configuration directory (deleted afterwards) and the build ran against the node user's daemon. The other hosts built as before.
- **The multi-user node's project carries the egress overlay**, which needs `STRATUM_EGRESS_BRIDGE`. It was not in `node.env`, so the scripts read it from the running container's bind mount and exported it for the compose call. No configuration file was edited, and the value did not change. Every image was checked against `compose config --images` before anything was stopped.
- **The acceptance node's memory server was replaced** by an alpha.20 one. The alpha.19 container was renamed, left stopped and given restart policy `no` (it had `unless-stopped`, so a restart of the daemon would have started it beside the new one on the same volumes). It is removable by the operator. The memory containers on the multi-user node were not touched and stay on an older image.
- **A slip, cleaned up.** While debugging an empty `docker cp … -` on the multi-user node, one `docker cp` copied the node's state directory (0700 contents) to a temporary directory for about 40 seconds. It was never read, never copied off the host and never printed, and it was removed. The cause was a working directory the command could not use; the scripts now change directory first.

### Before and after

| Node | Schema | Members | Installations | Slots assigned | Audit tail, before to after | Continuity breaks | `public_config_hash` | Peers trusted both ways |
|---|---|---|---|---|---|---|---|---|
| Forum node | 10 to 10 | 1 active, same | 0 | 0 | seq 56 to 56, same head | 0 | unchanged | 3 to 3 |
| Public node | 10 to 10 | 8 removed, same | 17, same | 0 | seq 988 to 992 | 0 | unchanged | 3 to 3 |
| Multi-user node | 10 to 10 | 3 active and 6 removed, same | 13, same ids and states | 3, same owners | seq 23185 to 23189 | 0 | unchanged | 3 to 3 |
| Acceptance node | 10 to 10 | 2 active, same | 0 | 2, same owners | seq 1320 to 1324 | 0 | unchanged | 3 to 3 |

- **The audit grew by four records** on three nodes across the restart and by none on the forum node. What the four are was not read.
- **What "the audit chain verifies" means here.** The checkpoint the alpha.20 client prints equals the tail row in the store on every node, and a read-only walk of the whole `audit` table found every `prev_hash` equal to the preceding `hash` and `seq` without gaps, before and after. **That is continuity, not a re-hash.** No node API recomputes the hashes and the client has only `audit checkpoint`.
- **Egress, LAN and `invitations_enabled` were not changed.** `public_config_hash` and the checksum of `config show` were identical before and after on every node.
- **Every container of every node project and every runner was on the alpha.20 image and up** afterwards. The client reports `0.1.0-alpha.20` against all four. The alpha.20 client was also used against each node while it still ran alpha.19, and that worked.
- **Backups** of state and keys (mode 0700) were taken on each node before the upgrade and kept. No image or volume was removed and nothing was pruned.

### The 0700 mount points

**In the images** (a throwaway container made from the image with no volumes and never started, mode read from the archive header; read on the acceptance node's images only):

| Image | alpha.19 | alpha.20 |
|---|---|---|
| node | the volume mount points and `/keys`, `/run/signer-admin`, `/run/signer-app`, `/run/proxy` all `drwxr-xr-x` | the same paths all `drwx------` |
| gate | the run directory 0755 | 0700 |
| signer | `/keys`, `/secrets`, `/run/signer-admin`, `/run/signer-app` 0755 | 0700 |
| pod-proxy | `/run/signer-app`, `/run/proxy` 0755 | 0700 |
| pod | the control and pods directories 0755 | 0700 |
| runner, memory | no mount points of that kind | the same |

The images on the other three nodes come from the same tarball and `Dockerfile`; their mode was not read from the images themselves.

**In running containers, on all four nodes.** A path with no volume behind it shows the image's mode. The node container has no volume at `/keys` or `/run/signer-app` (checked with `docker inspect` on the acceptance node), and both read `drwx------` in the alpha.20 node container on all four nodes. On the multi-user node the same two paths read `drwxr-xr-x` in the alpha.19 node container before. Volume-backed paths show the volume root's mode and read 0755 in the running alpha.20 containers, as they should on volumes made before the fix.

**Existing volumes were left as they were.** The host mode of each volume root was identical before and after on all four nodes: `control`, `keys`, `pods`, `proxy-run`, `run`, `signer-admin`, `signer-app` and `state` (and the multi-user node's `egress-run`) at **0755**, `secrets` at **0700**. No volume was changed with `chmod`: the guide says nothing stops working if they are left, and a running node on 0700 volumes is untested. **No fresh volume was created, so a node started from volumes made at 0700 by the fixed images has not been run on any of these nodes.**

### Stop timings

Every stop was of an alpha.19 daemon, so these say nothing about the alpha.20 claim.

| Node | Runner recreate | Node stop | Signer stop | `egress-jobs` stop | Node project `up -d` |
|---|---|---|---|---|---|
| Forum node | 0.7 s | 0.6 s, exit 0 | 0.1 s, exit 0 | none | 2.9 s |
| Public node | 0.7 s | 0.5 s | 0.1 s | none | 3.4 s |
| Multi-user node | 0.3 s | 0.3 s | 0.1 s | **10.1 s, exit 137** | 1.7 s |
| Acceptance node | 0.8 s | 0.4 s | 0.1 s | none | 2.6 s |

The one slow stop is the alpha.19 `egress-jobs` daemon: it ignored `SIGTERM` and was killed after the ten-second grace period, which is the fault the release says is fixed. **Nothing was stopped at alpha.20**, so the alpha.20 signal handling is not verified; the first alpha.20 stop is the next upgrade.

### Armed schedules (SJ211)

On the multi-user node two calendar installations are armed for the clock changes of March and April 2027 (cron plus an IANA zone, missed policy `skip`, not paused, revision 1). Every column of both rows, except the consent blobs, was identical before and after the upgrade (a comparator that was shown to fail on an altered zone and on a dropped row, and reported no differences). The cursor of each equals its activation time: it marks when the schedule was armed, not a future run, and it did not move. **The node does not print a next-occurrence value**, so none was read; the expected dates (the day of the clock change, in each zone) are the case's expectation, not something the node said. The full list of 13 installations, with ids and states, was identical before and after. Nothing was uninstalled.

### Operator workspaces

On the acceptance node the two operator workspace workers had the same ids, states and start times before and after (one running, one exited). They were not stopped, removed, entered or attached to, and the running one was **not refreshed**: it keeps its alpha.19-era workspace image until the operator next attaches. On the multi-user node the two running member workers kept their ids and start times; a third assigned slot has no running worker and was not looked into.

### Functional checks

- **A signed member read of the member's own pod root** (`stratum pod ls`, alpha.20 client, node on alpha.20) passed on **two nodes**: the acceptance node's operator member (2 entries, exit 0) and a member on the multi-user node (6 entries, exit 0). One key tried on the acceptance node belonged to a member no longer active and got `forbidden: requester is not an active member`; the right key was then used.
- **The public node has no active member** (8 removed), so no member read was possible. A signed request from an old member's key got `forbidden: requester is not an active member`: the node authenticated it and refused it. Its two public origins answered 200.
- **The forum node's one active member's key is not held by the operator**, so no member read was possible. Its public origin answered 200.
- **No job was run on any node in Part 1** (Part 2 then ran jobs on the acceptance node).

### What Part 1 did not verify

- The alpha.20 daemons' handling of stop signals (nothing was stopped at alpha.20).
- A node started on volumes created at 0700 by the fixed images.
- The image mount-point modes on the forum, public and multi-user nodes, read from the images themselves (their running containers show the effect).
- A job after the upgrade (Part 2 ran jobs on the acceptance node), and the two changed egress answers (`not_listed`) on a host.
- A signed member read on the public and forum nodes.
- The audit chain by re-hashing (continuity only).
- The client binary installed from the image was extracted from the alpha.20 image, which was built from the locked crate archive; the published checksum was checked against the archive and not against the binary, because the binary's own checksum is not the archive's.

<a id="alpha20-acceptance"></a>
## Part 2: the acceptance run on one rootless host

**Setup.** The acceptance node, at `0.1.0-alpha.20` from Part 1, one slot added for the run (three slots, then back to two), and **four throwaway test members** (test members 1 and 2, a third that received the slot in the handed-on case, and a fourth, with no slot, for the job after the lease repair). Test member 1 had a login-free workspace: **no harness had a login, so no model turn was made by a harness except through the gateway case below**. The workspace image had no `meta` binary. Probe applications, a model gateway and an egress stack were put up for the cases that needed them and taken down again.

**Harness and upstream.** The harnesses of the P8 cases were `claude`, `codex`, `opencode` and `agy` (version 1.5.20), started in test member 1's workspace and asked to list their servers. The **G35 harness was `opencode`**, configured as a custom OpenAI-compatible provider that points at the gateway. **The upstream was a self-hosted model on a private network that the node was allowed to reach for the test, reached in plaintext over HTTP** (a LAN-class route; the consent file was empty). It was neither a stand-in nor a provider's service.

### How the run was corrected

Nine faults were found in the test scripts and fixed, and the runs they spoiled are not counted; the originals were kept. The ones that matter to a reader: a loop variable was clobbered by a helper, so the first joins ran under the wrong name; a suspend lacked its confirmation flag, so a removal failed and **the first wipe attempt stopped the node for about five minutes for nothing**; the node user's daemon has no `buildx`, so BuildKit builds needed the same scratch configuration as in Part 1; the application manifest's `timeout_secs` of 120 was below the alpha.20 floor of 240; a probe job never reports `succeeded` (it ends `failed` after three attempts by design), so exit 0 plus the outcome files became the success test; opencode's projected servers sit under `mcp.servers`, which the parse missed; and a card fragment cannot be sent with `curl`, so that case was re-probed on a raw socket. None of these is a product fault.

### Cases

PASS, FAIL, INCONCLUSIVE and NOT RUN are as the run printed them; INFO lines are observations that are not a verdict. **No case is PASS on inference except where the row says so.**

| Case | Result | Evidence |
|---|---|---|
| **Members and slot** | | |
| SLOT (one slot of 10 GiB added) | PASS | the node listed 1 free slot of 3; the existing two slots were unchanged |
| MEMBER (test members 1 and 2) | PASS | both joined (second run, after a script fix) |
| **Profile card** | | |
| CARD init idempotent, `GET` 200 with six response fields, `HEAD` 200, still served | PASS | the ETag did not change on a second `init`; an unsigned `GET` answered 200 `application/ld+json` with six headers (`cache-control`, `content-length`, `content-security-policy`, `content-type`, `etag`, `x-content-type-options`) and none beyond the seven the contract permits; there was no `Last-Modified`, which the gate passes on only when the pod server sends one; `HEAD` answered 200 with the same length and no body. The card existed before the run's first `init`, so `init` did not write it on the host |
| CARD, other-key control | INFO | a key that is not a member's was served nothing (404). The run printed this as INFO, and it is not the refusal of a card that names another key |
| CARD, 37 refusal variants (dot segments, `//`, `%2e`, a query, `..`, `%00`, a trailing slash, `.acl`, `.json`, case variants, other methods, `Authorization` variants) | PASS | each was refused (400, 401, 404 or 405, which the contract's "refused as in Step 2" allows); only a 200 or a card body would fail. **INFO:** 3 variants were refused with a code other than 401 |
| CARD fragment (`card.jsonld#me`) | PASS (re-probed; the script's `curl` stripped `#me`) | a raw request with the literal `#me` got `400 Bad Request`; the plain path answered 200 |
| **Sessions** | | |
| T30, with control | PASS | on an image without `stratum-sessions` the attach script still seeded the 8 tabs and no apply log was written; the control, on the unchanged image, had 8 windows and an apply log |
| **RVF sidecar (run from a build on the host; no hub)** | | |
| RVF-pack-verify | PASS | 3 records packed; `verify` of the untouched file exited 0 |
| RVF-tamper | PASS | flipping a byte in the middle, flipping the last byte and truncating each failed with an exit code in 65 to 72; the untouched file exited 0 |
| RVF-serve | PASS | the socket was mode 600; `tools/list` named `rvf_pack` and `rvf_verify`; `verify` succeeded; a path with `..` was refused (`exit_code=64`, `rvf_path_refused`) |
| RVF-in-image, RVF-built-how | INFO | the sidecar is in no image and no compose file; it was built with `cargo` |
| RVF-hub-entry, RVF-workspace-read | NOT RUN | the hub entry restarts the operator's MCP servers, which was not allowed |
| **Project mounts** | | |
| PM31 refusals (owned by the tenant user, owned by a member's subordinate uid, mode 0600) | PASS | the runner refused to start each time, with the owner or the unreadable-file reason in its log |
| PM31 accepts (mode 0640 root with the tenant user's primary group, and 0644 root) | PASS | the runner started and read the file |
| PM31 `DockerRootDir`, image symlinks | PASS | the daemon's root is a host path; `/bin`, `/lib`, `/lib64` and `/sbin` are the only top-level symlinks and all lie under a reserved destination |
| PM22 | PASS | `git status` and a linked worktree worked, a commit was made, an edit and build output in the worktree appeared on the host, both entries bound at their own paths |
| PM22-git-before-safe, PM22-control | INFO | git refused ("dubious ownership", exit 128) until `safe.directory` was set; the host path held no file before the workspace wrote it |
| PM24, workspace half | PASS | a write under the `ro` entry failed with "Read-only file system"; the `rw` control wrote; the mount table shows ro, rw, ro; a filesystem mounted under a source was not carried in (0 entries); no file appeared under the `ro` source |
| PM24-findmnt | INFO | `findmnt` listed the three entries as `rw`, `rw`, `ro` |
| PM24, job half | PASS | a job of test member 1 started afterwards had its `/workspace` (control) and no project mount |
| PM31-unchanged | PASS, **reuse inferred** | with the file unchanged and the runner recreated, the worker (same container id and start time) was neither removed by the start sweep nor replaced by the next attach. **That the ensure answered `reused: true` was inferred from the unchanged container and was not read from the API** |
| PM25, entry added | PASS | the start sweep removed test member 1's worker before anyone attached; the runner's log said the worker predates project mounts the file now grants |
| PM23 | PASS | after the runner was restarted with an entry added and test member 1 attached again, the PM22 edit and build output were at the same paths and `/workspace` still held its sentinel |
| PM31-removed | PASS | with an entry removed and the runner recreated, the worker was gone before any attach |
| PM20-hostcheck | NOT RUN (INFO) | the runner binary was not copied out to run `check-project-mounts` on the host |
| PM14 control (a second member's workspace) | NOT RUN | the script did not produce it: test member 2 had no slot |
| **Jobs and isolation** (the case ids below are the [decline recorder's](../../expectations/step-4b-profile.md#decline-recorder-stratum-floor) D17 and the sessions contract's T31, not the project-mounts decision) | | |
| T31 | PASS | a job granted test member 1's slot read the slot file (positive control) and could not read the member declaration (`ENOENT`); its write did not reach it; the declaration's checksum was unchanged |
| D17, job half | PASS | the job read neither the spool directory nor the credential file and found no sentinel; its mount table names no credential or memory directory; the member's own workspace still read them (control) |
| D17-wipe | PASS | after removal, an offline purge and `wipe-workspace`, the slot, auth, cache and member-skills directories held 3, 12, 10 and 5 entries before and 0, 0, 0 and 0 after; the credential, cache and member-skills directories were kept at mode 700 |
| D17-wipe-sentinel | PASS | no file in the slot or its three directories held test member 1's sentinel |
| D17, handed-on slot | PASS **on three facts, not on a receiver-side search** | (1) the wipe case above: the sentinel was gone and all four directories empty before the handover; (2) the slot was then given to a different member with a new key; (3) after its attach no file of that run exists in its workspace, credential, cache or member-skills directory. **The receiver-side search for a sentinel pattern was broken:** the pattern began with `-`, so `grep` read it as an option and the error went to `/dev/null`, so its four `EMPTY_*` PASS lines prove nothing and are not relied on. The first run's sentinel value was not kept |
| **Cleaning up** | | |
| UNDO-limit | PASS | `max_tenants` back to 2 |
| UNDO-runner | INFO | the runner's description equals the one recorded before the slot was made |
| UNDO-slots01 | **FAIL, a fault in the check** | the script's snapshot also lists the `markers/` directory, and the added slot's marker disappearing is the intended change. The counts for the two original slots equal the ones before (workspace entries 5 and 3, credential entries 9 and 8); counts and owners only, contents were not compared |
| **Meta (multi-repo)** | | |
| MR14, MR16, MR17 | NOT RUN | no `meta` in the image, and building it was not allowed |
| MR13, MR18 | NOT RUN | the image has no `meta` |
| **Harnesses (test member 1's workspace, no login, no model turn)** | | |
| P8, `claude` | PASS | `mcp list` exited 0 and named all 20 projected servers; a control in an empty home listed none |
| P8, `codex` | PASS | it listed all 19 projected (the browser server is not in its file, an INFO line); the control listed none |
| P8, `opencode` | PASS | it listed all 20 (checked separately: 20 of 20, none missing). The empty-home control did not run cleanly (a service port was already in use; INFO) |
| P8, `agy` | **FAIL (product)** | `agy mcp list` said "No MCP servers configured." in a workspace whose `~/.gemini/settings.json` holds 20 servers. In an empty home, `agy mcp add` writes `~/.gemini/config/mcp_config.json` and `list` then shows it. `agy` 1.5.20 does not read the file the projector writes. See [Findings](#alpha20-findings) |
| F3, mount | PASS | `/etc/claude-code/CLAUDE.md` and `/etc/stratum/floor.md` were the same 583 bytes; a write was refused; mounted read-only |
| F3, harness half | NOT RUN | it needs a Claude turn on a login, which test member 1 does not have |
| S12 add / shipped / restored | PASS | a skill was added to the member store; the shipped profile links it nowhere; it was removed and the profile re-projected |
| S12 link, S12 harness lists it | NOT RUN | the link profile cannot be projected without the `meta` feature, and no login-free harness lists skills |
| F3 and S12 through the same harness | NOT RUN | the floor reaches Claude Code only (opencode has no `AGENTS.md` for it, an INFO line); the link profile needs `meta` |
| D15 | NOT RUN | test member 1 has no memory sidecar; the one login-free harness (opencode) has no decline hook, as hooks are Claude Code only; never run in an operator's workspace |
| **Model gateway (test member 1)** | | |
| G33 | PASS | the bridge process was present; `/healthz` answered 200 through the workspace's loopback port; `/v1/models` listed the route's model |
| G35, direct stream | PASS | the gateway recorded exactly the input and output tokens the upstream reported (29 in and 13 out in the run whose harness turn is below; it matched in each of three runs); `estimated_requests` 0 |
| G35, refused-model control | PASS | an unknown model was refused 404 and usage did not change |
| G35, `opencode` through the gateway, streamed, to the LAN model | PASS, **with limits** | a turn in test member 1's workspace added 2 requests, 8,266 input and 113 output tokens, and `estimated_requests` stayed 0; opencode printed "OK". **The meter grew and nothing was estimated, but those counts were not compared with the upstream's per-request figures: only the direct stream was compared exactly** |
| **LAN class and egress** | | |
| SJ173, service network namespace | PASS, **loopback half limited** | from inside the egress service's own network namespace, the metadata address and the host's loopback-only services (by two routes: slirp4netns's host address and the bridge's gateway, on three ports and a control listener) were not reachable; controls (a public address on 443 and the service's own listener) were open. **The loopback half cannot tell the firewall from slirp4netns's `--disable-host-loopback`** |
| SJ173, hostile view | NOT RUN | it needs a controller stub that writes a view allowing those addresses, which was not wanted |
| SJ170 | PASS, **with the owner's reading** | a job reached the operator's self-hosted model through the egress service with a `lan_cidrs` of one `/32`: the tunnel answered 200. The target is on a cabled point-to-point link. **Whether such a link counts as "the operator's LAN" stays the owner's reading** |
| SJ171, host addresses | **INCONCLUSIVE** (printed as INFO) | a `/32` on the node host's own LAN address was accepted and the service dialled it and got `502 connect`. Nothing listens there, so this shows the range was **accepted** for an address the host holds but cannot show reach or closure. See [Findings](#alpha20-findings) |
| SJ174, SJ171-container, SJ171-gateway | NOT RUN | the probe's egress step closes at once (no held-tunnel job rebuilt); no `python3` peer image on the node daemon; the gateway range is host-held (the guard) |
| EGRESS-LAN-OFF | PASS | external, LAN and actuation egress off (the default) and `lan_cidrs` at the empty default, confirmed twice, once per egress cycle |
| NODE-RESTORED, RUNNER-RESTORED, EGRESS-STACK-GONE | PASS | node and runner descriptions equal to before; no egress container, volume, network or bridge directory left |

### Before and after, on the acceptance node

| Item | Before | After |
|---|---|---|
| Operator workers | one running, one exited | same ids, states and start times (checked in every script) |
| `public_config_hash` | recorded | identical |
| `config show` checksum | recorded | **differs, and not shown to be only the revision header.** No before text was kept, only its hash. The settings checked one by one after the run (external, LAN and actuation egress off, `lan_cidrs` empty, `invitations_enabled` true, `max_tenants` 2, removal grace 30 days) match what was found; the revision went to 18 through the run's own applies, which is the likely, unverified, cause |
| Tenant env file | recorded | identical checksum, owner, mode and size |
| Slots | slot0 and slot1 assigned to the operator's two keys | same owners and entry counts; the added slot was removed (image, mount unit, marker, per-slot directories) |
| Members | 2 active | the same 2 active; the 4 test members read `removed` (a removal is permanent) |
| Runner | description recorded | `UNDO-runner`: no keys differ |
| Audit | seq 1324 | seq 1587 and 0 continuity breaks before the job after the repair (continuity only); not read after it |
| Egress, gateway | none | none: no egress container, volume, network or bridge directory; the gateway unit inactive and its binary, configuration and directories removed |

**Outages the run caused on the acceptance node:** the runner was recreated many times (about ten for project mounts, plus the gateway, the restore, two egress cycles and the slot add and remove; each time with its original arguments afterwards). The node project was stopped three times for an offline purge (once for about five minutes for nothing, because of the suspend fault above) and recreated twice for the egress stack. The runner was down about a minute for each of the three refusal starts.

**What is left on the host.** Eight probe or LAN applications and ten installations remain as `withdrawn` or `removed` records, which the node keeps; none is active (the installation count is inferred from nine plus the fourth member's; the run printed no total). The four removed members' rows and their audit records stay. Invitations before the fourth member's join: 5 redeemed, 2 expired, 3 revoked, none live; they were not counted again after it. The fourth member was removed without a purge, so its pod data stays until the node's normal purge. The test members' keys and copies of the env file were shredded and the scratch directory removed. Per-member memory directories made for the test members were removed; no memory sidecar or database was made.

<a id="alpha20-findings"></a>
### Findings

| Finding | State |
|---|---|
| **`agy` reads its MCP servers from a different file from the one the projector writes (P8 fails for `agy`).** The projector writes `mcpServers` into `~/.gemini/settings.json`; `agy` 1.5.20 reads `~/.gemini/config/mcp_config.json` and ignores `settings.json`. In a workspace with 20 projected servers `agy mcp list` printed "No MCP servers configured."; in an empty home, `agy mcp add` wrote the other file and `list` showed it. The other three harnesses list their servers. | Open. |
| **The host script's `undo` is not slot-scoped, and removed a live lease bridge directory.** The sequence on the acceptance node: `stratum-host.sh prepare` once, later `add-slots`, then `undo --project <project>` after the added slot had been wiped, to remove that slot. `undo` reverses everything the script's state file records for the project, not only slots, so it also removed the node's lease bridge directory (recorded as made by `prepare`, and empty), and would remove the runner bridge directory if that were empty. Slots 0 and 1 stayed because they hold data. The proxy keeps the old inode until restarted, and `undo` ends with exit 1 ("some items were left in place"), which reads as a partial failure and not as a removed live directory. A dry run shows the line, but the run's output was cut by `tail`, so it was missed. **It was found by the final read-only check** (`stratum-host.sh check` item 6 failed: "lease bridge … does not exist"). No job was run in that window, but the proxy bind-mounts the path, so job leases through it would not have worked. | **Repaired** by hand, to the host script's own specification (node-mapped 65532 owner, mode 0700, the access and default ACLs of `make_bridge` and `lease_acl_expected`), with only the proxy container restarted. No pre-run record of the directory's attributes existed, so the repair rests on the script's text. The script's state file no longer records the directory, so a later `undo` will not remove it again. **Re-verified afterwards:** `check` item 6 passes; the directory's device and inode are the same on the host and inside the proxy; the node reports ready with runner, signer and proxy reachable; `public_config_hash` is unchanged; operator workers unchanged; the audit walk showed 0 breaks (before the job below). **Re-verified afterwards with a job:** a fourth throwaway member was made and given one probe installation with no workspace; one job ran (exit 0, outcome file read back from the member's pod), and during it the proxy made an entry in the repaired lease directory, seen from the host. The proxy logged one `503 lease_starting` just after binding the socket, then the job's request went through. The job used no workspace slot (a first install asking for one was refused, because the added slot had been removed and the other two are the operator's); the node's state word for it was `pending` (the probe reports no result by design, so exit 0 and the outcome file are the test), and the audit chain was not walked again after it. `stratum-host.sh check` afterwards: items 0 to 4, 6 and 7 pass; item 5's cgroup-slice check passes, and its checksum verification was **not run** (it needs the two SHA-256 arguments the operator holds; the script prints it as FAIL). **Not re-verified:** that the repaired directory is identical in every attribute to the original; the purge of the other two test members (the output was deleted; the members read `removed`). The scope of `undo` is open. |
| **`stratum-host.sh add-slots` makes the slot but not the slot's directories under the auth, cache and member-skills roots**, which the host README lists as the operator's job (item 3). Without them the node reserves the slot, the runner's check container fails (`a bind mount's host path does not exist`) and the member sees only `runner_unavailable: the workspace slot is not prepared yet; try again`, which does not point at the cause. The cause shows only in the runner's log. | Open. |
| **A member without `<memory dir>/<did hex>` cannot attach**: `workspace_unavailable: the node's shared memory has no directory for you` (documented as `409 mount_source_missing`). `member join` and the host script do not make the directory. | Open; a setup step the operator does by hand. |
| **A LAN range that holds the node host's own address is accepted and dialled.** A `/32` on the host's LAN address was accepted into `lan_cidrs` and the service dialled it (`502 connect`, not an address-class refusal). Reach was not shown only because nothing listened. The contract's SJ171 names exactly this address class: it says the service does not exclude the node's own LAN addresses, and that closing them is a host firewall rule, documented only for rootful Docker with the iptables backend, with no rootless form. This run therefore found the behaviour the contract describes, not a defect in a guard. | Open: SJ171's host-address half is inconclusive, and no rootless closure is documented. |
| **alpha.20 refuses an application manifest whose `timeout_secs` is below 240** (`timeout_too_short`); older test manifests at 120 fail. | As designed. |
| **opencode's default `max_tokens` (32000) is refused by a route limit of 4096** with a clear error. | As designed. |

### Not covered

- **D15** (a decline end to end), **F3** with a harness, **S12** with a harness listing the skill, **M5** and **M7**: not run.
- **A rootful host**: none has been run.
- **The LAN class** beyond SJ170: SJ171 (inconclusive), SJ174, SJ171 for a container and for the gateway, and SJ173's hostile-view half were not run.
- **SJ211** (time zones): armed, not run; the real clock changes are in March and April 2027.
- **Project mounts:** PM20's host check, PM14's control (a second member), and the API answer `reused: true` for PM31 (inferred).
- **RVF:** the hub entry and a read from a workspace.
- **The card's core refusal on a host:** no host case served a card that names another key, so that refusal rests on the automated tests (WP-S). The host run showed a key that is not a member's served nothing (INFO). `stratum profile show`'s "names its owner" print was not run, and the response carried six of the seven permitted fields (no `Last-Modified`).
- **The meta cases** (MR13, MR14, MR16 to MR18).
- **G35 with a per-request match** for the harness turn, and any harness other than `opencode` through the gateway.
- **A job after the upgrade on the forum, public and multi-user nodes.** On the acceptance node, jobs ran at alpha.20 in Part 2 (T31, D17, PM24, SJ170), and one ran after the lease repair with no workspace slot.
- **`stratum-host.sh check` item 5's checksum verification** (it needs the operator's two SHA-256 arguments), and the audit chain after the last job.
- **A stop at alpha.20, and fresh 0700 volumes**, on any node (Part 1).
- **A rerun of the cases**: each was run once, by one person, on one host, with test members.
