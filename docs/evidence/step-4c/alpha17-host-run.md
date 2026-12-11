# Step 4c: `0.1.0-alpha.17` host run, memory sidecar, egress proxy and model gateway (11 December 2026)

Run on **node B**, a fresh README-based install of `0.1.0-alpha.17` with eight slots, from inside two members' workspaces (`<member-1>`, `<member-2>`) and from the host. The workspace image was the release image plus a labelled overlay (floor, skills and sessions binaries at alpha.17, `python3`; no harness binaries), because the release image alone lacks them. Companion record for profile, skills and recorder cases: [Step 4b](../step-4b/alpha17-host-run.md). It was run in the same session, with the same correction of probe faults (listed there); this is the third run.

**The model upstream was a stub.** The gateway was pointed at a local process that returns canned text and reports fixed usage. **G35 is not claimed.** What the stub does show is stated against each case.

## Case ids

Step 4c's memory sidecar and egress proxy have no contract ids yet. **XM1 to XM8 and XE1 to XE6 are ids proposed by this run**, not contract cases; they are here so the checks can be named and re-run. G33 to G36, G40 to G42 are contract ids ([contract](../../expectations/step-4c-gateway.md)).

The sidecars here are a fresh Postgres in the `stratum` table layout (its own table, full-text search, no embedder), not the shared-corpus layout of the earlier runs.

## Memory sidecar (proposed ids)

| Case | Result | Observed |
|---|---|---|
| XM1 | passed | Tool list: `memory_delete`, `memory_health`, `memory_list`, `memory_retrieve`, `memory_search`, `memory_store`. |
| XM2 | passed | Store, then retrieve: `success` true, `found` true. |
| XM2b | info | Paraphrase search did not find the key (mode `fulltext`). Expected with no embedder; not a failure here. |
| XM2c | passed | `memory_list` shows the key. |
| XM2d | passed | Delete: `deleted` true; retrieve after: `success` true, `found` false (a miss is a success). |
| XM3 | passed | After the sidecar was restarted the key was still there. |
| XM4 | passed | A second member's own socket answers; the first member's marker is not visible from it; its own write succeeds; the directory beside the socket cannot be listed (mode 0711); the host store directory is not visible. |
| XM5, XM5b | passed | No database password variable in the worker; no interface but loopback. |
| XM6 | passed | Sidecar container: user 65532, read-only root, all capabilities dropped, `no-new-privileges`. |
| XM7 | passed | A write to the member's own database succeeded. |
| XM8 | passed | The two members' sidecars use different databases, each with a role of the same name (`stratum_t_<hex16>`). |

`memory_health` reports `own_database: false` on these sidecars. That field is the `--own-database` flag, an assertion about a table in the shared-corpus layout; on the `stratum` layout writes are always on and the separation between members is the database and role per member (XM8).

## Egress proxy (proposed ids)

Proxy variables were read from the tmux server's environment (a `docker exec` shell has none); the egress socket was mounted and one bridge process ran.

| Case | Result | Observed |
|---|---|---|
| XE1 | passed | Through the proxy: four public hosts answered (200) and one answered 403. |
| XE2 | passed | `example.org` refused: `CONNECT tunnel failed, response 403`. |
| XE3 | passed | Loopback, LAN, link-local and `::1` refused at CONNECT. |
| XE4 | passed | Plain-HTTP proxying refused (405). |
| XE5 | passed | No direct route from the worker. |
| XE6 | passed | No resolver answer. |

## Model gateway ([contract](../../expectations/step-4c-gateway.md))

Pre-flight: gateway unit active with `CAP_CHOWN`; sockets mode 600 owned by the workspace uid; consent file read (no records), route usable, a daily token budget on one member and none on the other; `{"consent":true,"ledger":true,"ready":true}`.

| Case | Result | Observed |
|---|---|---|
| **G33** | passed | One bridge process; `/healthz` through `127.0.0.1:8119` answered 200; `STRATUM_MODEL_GATEWAY` set (read from the tmux server's environment). |
| **G34** | passed | The member's own socket answers; `/run/gateway` holds only that socket; no other member's directory exists in the worker. From the host, an unrelated uid is refused on a member's socket. (Every socket has the one owner uid, so the mount is the separation, as the contract says.) |
| **G35** | **not claimed** | The upstream was a stub. A streamed request direct to the socket reached `[DONE]` and usage rose by 12 in and 6 out, none estimated (gateway mechanics only). No harness completed a turn; none was present. |
| **G36** | passed (stub upstream) | The gateway was stopped mid-stream: the stream was cut (curl exit 18), the gateway was started, answered 200, and usage was intact (12 in, 6 out before; 440 in, 2,848 out afterwards, nothing lost). |
| **G42** | passed | The socket answers (200) through the read-only mount; create, rename and remove in `/run/gateway` all failed. |
| **G40** | **failed** | As shipped (`CAP_CHOWN` alone), a second start did not exit "already served": it ran until timed out, rebound the member sockets and removed them on exit (sockets 2, then 0; the first gateway's health check 000). The main unit was restarted and answered 200. The usage directory's mode was 755. |
| **G41** | **inconclusive, refused without a reason** | A workspace for a member the gateway does not list was refused by the runner (`runner_unavailable`) with no message saying why. No worker was created. The contract requires a refusal that says why. |

## Product findings, and their state

Three findings from this run (and the H8 one in [the Step 4b record](../step-4b/alpha17-host-run.md)) were fixed after the tag in [PR #15](https://github.com/DreamLab-AI/stratum/pull/15) (squash `a889d8a` on `main`):

| Finding | Fix in #15 |
|---|---|
| **G40**: a second gateway start was not refused and removed the live sockets. Cause: a root process without `CAP_DAC_OVERRIDE` could not connect to another user's 0600 socket and read that as "stale". | Non-blocking `flock`s on a lock in the socket directory and one in the state directory, taken before any socket or the database is touched. |
| **G41**: a member the gateway does not list was refused with no reason. | The runner now matches the daemon's "bind source path does not exist" refusal against the worker's own mounts and tells the member the node's gateway has no socket directory for them (409 `workspace_unavailable`). |
| **H8**, second half: `context7` in the shipped registry. | Removed from the registry. |

**None of these has been re-run on a host on the fixed code.** G40 (the `CAP_CHOWN` half and the usage directory's mode) and G41 (the daemon's real answer) remain host cases; the fixes are checked by `cargo test` only. *Update:* G40 and G41 were re-run once on the fixed code at alpha.18 and passed ([record](../step-4f/alpha18-host-run.md)).

## Not run

G35 (needs a real upstream and a harness), P8, F3 (harness), D15, M5, M7 and T30 (a logged-in harness, or the governed shared memory, or an image without the sessions binary), the manual cases S12 (harness lists the skill), D17 (job, slot handed on) and T31, and the clock cases MG35 and the second half of SJ39.
