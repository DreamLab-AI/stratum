# Alpha.28 on two nodes and the first operator TUI run

On 15 December 2026 UTC, two of the four nodes in the [alpha.27 run](alpha27-host-run.md) moved to `0.1.0-alpha.28` in place. Both returned ready. The client also opened the read-only TUI over SSH on a real node. This record uses counts and outcomes only.

## Scope and recovery

Both hosts built the node, gate, signer, pod proxy, pod server and runner images from a checksum-checked archive of tag `v0.1.0-alpha.28` (commit `b1f4a898`). The runner image was loaded into each separate tenant daemon. The local Compose override on the first node was copied into its new release directory. Only the node projects and runners were upgraded. Separate host services were left in place. The relay was not reinstalled, and neither `stratum-host.sh check` nor a federated message exchange was run. The peer counts below measure stored trust only.

Before changing either node, the operator client checked the node identity and requested a backup. The signed manifest verified and the backup list went from one entry to two on each node, with no invalid signatures. Each runner was recreated first. With the old controller and signer stopped, the operator also copied the state and keys volumes into a restricted backup directory before starting the new project on the existing volumes.

**The migration is one way.** Recovery requires restoring the pre-upgrade backup. No rollback or restore was attempted in this run.

Two nodes were not upgraded. One shared a host with the first upgraded node and refused a backup because no recipient was configured. It stayed on alpha.27. The fourth node’s host was offline. That node was last seen on alpha.27 with two armed calendar installations, so neither was part of this migration.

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

Both stores and their cold copies passed SQLite `quick_check`. The last audit hash in each copy matched the live row at that sequence. The continuity check compared sequence numbers and links without recomputing hashes. The public configuration hash and the recorded digest of `config show` matched before and after on each node. Neither node reported a restore hold. Both answered `stratum audit tail --limit 1 --json`.

Every old field on the five scheduled rows matched. The comparison required `schedule_floor` to equal `activated_at` for calendar rows and to be null otherwise, with `schedule_hold_noted` null. No new `schedule.cursor_held` or `schedule.cursor_reset` event appeared. All installations were removed or withdrawn. **There was no live next occurrence to count.**

On the second node a running workspace worker kept its container identity, start time and cgroup values for CPU, memory, swap and process count. The check used inspection and host cgroup files. No session was opened. The node and runner logs showed no clock hold, limits mismatch or worker recreation warning during the check. This does not exercise the path that recreates a mismatched worker.

On all three reachable nodes, host loopback answered `/healthz` with 200 before and after. From the pod server's network namespace, connections to the administrator port failed on all three node networks in each case. The probe read health only.

## Operator TUI over SSH

The client from the new node image ran in a 144 by 48 pseudo-terminal. It connected to the first node through SSH with the expected DID and an operator key file. This existing node has no deployment exchange directory. The run omitted `--exchange`.

- The terminal output contained the splash tagline, the pinned DID and the notice that no deployment host check was made.
- The client read `/readyz` successfully at least twice. Pressing `2` opened Members and the signed member list request returned HTTP 200. The debug log redacted the authorisation header.
- Pressing `q` exited successfully and restored the terminal screen. No refusal, mismatch or disconnect appeared.

This was an automated terminal run. It did not assess the appearance of every frame, test every tab, run `stratum connect` or exercise the `--exchange` and `check-node` path. See the [remaining host checks](../../../deploy/README.md#what-has-not-been-run-on-a-host-alpha28).
