# Step 4b: `0.1.0-alpha.17` host run, profile, skills, recorder and sessions (11 December 2026)

A second node (**node B**) was installed afresh from the README at `0.1.0-alpha.17`, with eight workspace slots, and two members' workspaces (`<member-1>`, `<member-2>`) were driven from the host and from inside. Memory, egress and the model gateway were run in the same session: see [the Step 4c record](../step-4c/alpha17-host-run.md). One node, two members, one run.

## Setup, and what the image was

The release workspace image alone does not carry the floor recorder, the skills binary or the sessions binary at alpha.17, and has no `python3`. The run used **the release image plus a labelled overlay**: `stratum-floor`, `stratum-skills` and `stratum-sessions` at `0.1.0-alpha.17`, and `python3`. No harness binary (`claude`, `codex`, `opencode`, `agy`) was in it. Every result line below carries that label. A result that depends on a harness is therefore a skip, not a pass.

Pre-flight on node B: tenant daemon, hub and gateway units active; the hub's `socket_owner` equal to the workspace user's mapped uid; two memory sidecars, each on `stratum-memory:0.1.0-alpha.17` with its socket present.

## How the run was corrected

The first two attempts failed on faults in the probes, not in the product, and were discarded: a miss in the memory store was tested as a failure although the server answers `success: true, found: false`; the sidecar-isolation probe opened the member's own socket mount and counted its answering as a leak; proxy variables were read from a `docker exec` shell, which has none, instead of the tmux server's environment; and the skills probes ran against the real home and ledger, not a scratch `--home`, so their first passes were vacuous. All were fixed and the three drivers re-run from the start. The record below is the third run only.

## Cases

| Case | Result | Observed |
|---|---|---|
| P8 | not run | No harness binary in the image. |
| **P9** | passed | `stratum-skills project` with a scratch `--home`: exit 0, 11 files written; none of the profile's ten feature servers appears there. |
| **H8**, second half | **failed** | The shipped `deploy/workhorse/mcp.json` at the tag has one entry outside the node: `context7`, an HTTPS URL on an external domain. Nine other entries name a hub socket or a bare relay name and are not external services (two relay names, for a browser and an email sidecar, have no sidecar on this node). This is the finding already recorded at alpha.10. Fixed after the tag, see below. |
| **F3**, mount | passed | The managed-policy file is mounted read-only; a write was refused. |
| F3, harness | not run | No logged-in harness. |
| **T29**, part | passed in part | tmux 3.3a; `stratum-sessions list` reported the node's tabs (`main` on the sessions socket, the first tabs `system` and `sessions` running). The crate's own tmux scenarios (T16 to T21) were not run on the image. |
| M5, M7 | not run | These need the governed shared memory, which node B does not have. Not stood in for. |
| **S3** | passed | A skill added with `stratum-skills add` was found by `skills_search` as member-made. After the worker was restarted the member's store was intact (the per-slot mount outlives the container) and, after the attach script was run again, the skill was found again. |
| **S12**, link | passed | Under a `member = "link"` profile, three links to the skill under a scratch home; the report lists the skill as member-made and unreviewed. |
| **S12**, shipped | passed | Under the shipped profile, no link; 12 files written. |
| **S12**, limit | passed | An `add` past a lowered limit exited 3 and left the index unchanged. |
| S12, harness lists it | not run (manual) | Needs a harness. |
| **D16** | passed | With the member's sidecar stopped: the hook exited 0; the record is in the spool, file mode 0600 in a 0700 directory; the next prompt says the record is not stored. With the sidecar started again `flush` exited 0 and the record was retrievable from the member's own store. |
| **M8** | passed | The forced store failure reached the recorder as a failure (hook exit 0, spool kept). |
| **D17**, spool and store | passed | From the second member's workspace, no record of the first is in the spool or the store. |
| **D17**, socket directory | passed | `/run/memory` holds only the member's own `memory.sock`; neither the host's memory tree nor its grant tree is visible. |
| D17, job half | not run (manual) | `--workspace-auth-root` is set on the runner; the probe application for a job was not installed. |
| D17, slot handed on | not run (manual) | The slot wipe and re-attach were not done. |
| D15 | not run | No logged-in harness; no real decline. |
| T30 | not run | Needs a workspace image without `stratum-sessions`; none exists here. |
| T31 | not run (manual) | As D17's job half. |

The test record was removed afterwards.

## What the cases above do not show

- **No harness ran.** P8, F3 (harness), D15 and S12 (harness lists) stay open, and so do the two cases that need a job (D17, T31).
- The hook was driven with a hand-written payload labelled as a test, as at alpha.10. D16 and M8 show the recorder's behaviour under a forced failure, not a real decline.
- Two members, on one node.

## Product findings, and their state

| Finding | State |
|---|---|
| **H8, second half**: `context7`, an external URL, in the shipped registry. | Removed from `deploy/workhorse/mcp.json` in [PR #15](https://github.com/DreamLab-AI/stratum/pull/15) (squash `a889d8a` on `main`, after the tag), with a test over every shipped URL (`h8_no_shipped_registry_entry_names_a_host_outside_the_node`). **No host re-run on the fixed code has happened.** |
