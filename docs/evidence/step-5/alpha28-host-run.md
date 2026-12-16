# Alpha.28 on three nodes and the first operator TUI run

On 15 December 2026 UTC, two of the four nodes in the [alpha.27 run](alpha27-host-run.md) moved to `0.1.0-alpha.28` in place. Both returned ready. A [third node](#16-december-egress-node) followed on 16 December with two active calendar schedules. The client also opened the read-only TUI over SSH on a real node. This record uses counts and outcomes only.

## Scope and recovery

On 15 December both hosts built the node, gate, signer, pod proxy, pod server and runner images from a checksum-checked archive of tag `v0.1.0-alpha.28` (commit `b1f4a898`). The runner image was loaded into each separate tenant daemon. The local Compose override on the first node was copied into its new release directory. Only the node projects and runners were upgraded. Separate host services were left in place. The relay was not reinstalled, and neither `stratum-host.sh check` nor a federated message exchange was run. The peer counts below measure stored trust only.

Before changing either node, the operator client checked the node identity and requested a backup. The signed manifest verified and the backup list went from one entry to two on each node, with no invalid signatures. Each runner was recreated first. With the old controller and signer stopped, the operator also copied the state and keys volumes into a restricted backup directory before starting the new project on the existing volumes.

**The migration is one way.** Recovery requires restoring the pre-upgrade backup. No rollback or restore was attempted in this run.

Two nodes stayed on alpha.27 that day. One shared a host with the first upgraded node and refused a backup because no recipient was configured. It stayed on alpha.27. The fourth node’s host was offline. That node was last seen on alpha.27 with two armed calendar installations, so neither was part of this migration.

## Store and runtime checks

| Check | First node | Second node |
| --- | --- | --- |
| Store schema, cold copy to live store | 10 to 11 | 10 to 11 |
| Audit rows immediately before and after migration | 1,060 to 1,061 | 1,636 to 1,637 |
| New `store.migrated` records | 1 | 1 |
| Gaps or broken previous-hash links | 0 | 0 |
| Historical installations with a schedule | 5 | 0 |
| Active installations | 0 | 0 |
| Trusted peers in both directions, before and after | 3 | 3 |

The first two stores and their cold copies passed SQLite `quick_check`. The last audit hash in each copy matched the live row at that sequence. The continuity check compared sequence numbers and links without recomputing hashes. The public configuration hash and the recorded digest of `config show` matched before and after on each node. Neither node reported a restore hold. Both answered `stratum audit tail --limit 1 --json`.

On those two nodes every old field on the five scheduled rows matched. The comparison required `schedule_floor` to equal `activated_at` for calendar rows and to be null otherwise, with `schedule_hold_noted` null. No new `schedule.cursor_held` or `schedule.cursor_reset` event appeared. All installations were removed or withdrawn. **There was no live next occurrence to count.**

On the second node a running workspace worker kept its container identity, start time and cgroup values for CPU, memory, swap and process count. The check used inspection and host cgroup files. No session was opened. The node and runner logs showed no clock hold, limits mismatch or worker recreation warning during the check. This does not exercise the path that recreates a mismatched worker.

On all three reachable nodes, host loopback answered `/healthz` with 200 before and after. From the pod server's network namespace, connections to the administrator port failed on all three node networks in each case. The probe read health only.

## Operator TUI over SSH

The client from the new node image ran in a 144 by 48 pseudo-terminal. It connected to the first node through SSH with the expected DID and an operator key file. This existing node has no deployment exchange directory. The run omitted `--exchange`.

- The terminal output contained the splash tagline, the pinned DID and the notice that no deployment host check was made.
- The client read `/readyz` successfully at least twice. Pressing `2` opened Members and the signed member list request returned HTTP 200. The debug log redacted the authorisation header.
- Pressing `q` exited successfully and restored the terminal screen. No refusal, mismatch or disconnect appeared.

This was an automated terminal run. It did not assess the appearance of every frame, test every tab, run `stratum connect` or exercise the `--exchange` and `check-node` path. See the [remaining host checks](../../../deploy/README.md#what-has-not-been-run-on-a-host-alpha28).

## 16 December egress node

The previously offline node returned with two active calendar schedules and two stopped workspace containers. The operator verified the node identity, checked clock synchronisation and took a signed backup. All six backup manifests verified.

The node used the federation and egress overlays. The runner used the workspace, defaults, floor and egress overlays. A separate amd64 host supplied the six images listed above plus `stratum-egress-jobs` from the same alpha.28 tag. The archive checksum and all seven image IDs matched after transfer. The runner image also matched in the tenant daemon.

The runner was upgraded first. With egress jobs, the controller and the signer stopped, the operator copied the state and keys volumes before restarting the node project. The controller returned ready and reported a reachable runner matching its identity.

| Check | Result |
| --- | --- |
| Cold copy and live store | Both passed SQLite `quick_check`. The last audit hash in the copy matched the live row at that sequence. |
| Migration | Schema 10 to 11, one `store.migrated` event. Audit rows rose from 23,248 to 23,249 with no gaps or broken links. |
| Calendar schedules | Both retained all previous fields. Each `schedule_floor` equalled `activated_at` and each `schedule_hold_noted` was null. No cursor hold or reset appeared. |
| Workspaces | Both stayed stopped. Container IDs, start and finish times, and configured CPU, memory, swap and process limits matched. |
| Configuration and trust | Both configuration digests matched, three peers remained trusted both ways and there was no restore hold. |

Neither schedule came due. The workspace checks used container metadata only. No worker was started and no live cgroup limits were measured.

### Hardware telemetry

The host CLI and telemetry daemon came from source revision `d7bc4590`, after the alpha.28 tag. The installed Compose files and telemetry unit matched the repository copies. The operator retained the existing service account and environment file, with activity counts disabled. After restart the daemon created the `.activity` marker and wrote a fresh local v1 hardware frame. This check did not exercise a remote Activity request. See [updating an existing telemetry service](../../../deploy/README.md#updating-an-existing-telemetry-service).
