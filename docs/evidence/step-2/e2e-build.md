# Step 2 end-to-end suite

The crate `stratum-e2e` holds one test target, `e2e`. Each test builds and
starts the real `stratumd`, `stratum-gate`, `stratum-pod-launch` and the
unmodified upstream `solid-pod-rs-server` on loopback ports and temporary
directories of its own, and drives them with the real `stratum` client. The
target fails, and does not skip, when `STRATUM_TEST_POD_SERVER` does not name
the pod server binary.

## Result

```
STRATUM_TEST_POD_SERVER=<solid-pod-rs-server 0.5.0-alpha.26> \
  cargo test -p stratum-e2e --no-fail-fast
test result: ok. 12 passed; 0 failed; 0 ignored  (98 s)
```

Run on 4 December 2026 with rustc 1.99.1, on the working tree that became the
commit carrying this file.

## Scenarios and the expectations they exercise

| File | Test | Expectations |
|---|---|---|
| `lifecycle.rs` | A fresh node to two active tenants, through bootstrap, claim, `config apply` of the canonical origin, restart, invite and join | E2.1, E2.2, E2.6, E2.8, E2.27 |
| `isolation.rs` | Each tenant refused on the other's pod; a non-member refused everywhere; a read grant given and withdrawn | E2.9, E2.27 |
| `admission.rs` | Another key presenting an invitation, a revoked one, an expired one, a full node, invitations disabled; a rerun `join` is harmless | E2.1, E2.3, E2.4, E2.5 |
| `export.rs` | The owner's export holds every byte and ACL they wrote, matching hashes, and nothing of another tenant's | E2.21 |
| `restart.rs` | With the controller stopped, existing tenants read and write and admission answers 503; restarted, a new tenant joins through the same gate process | E2.14 |
| `backup.rs` | Backup under a write loop pauses writes, archives the pods and restores into fresh directories; backup with no gate fails and leaves writes open | E2.22, E2.23, E2.24 |
| `repair.rs` | A root ACL removed on disk locks the owner out and `member repair` restores it; a member that cannot be provisioned is cancelled and the slot reused | E2.6, E2.25 |
| `refusals.rs` | The gate's refusal table as raw bytes on a socket; the pod data directory gains nothing | E2.9, E2.10, E2.12 |
| `launcher.rs` | Started with registration-opening variables in its environment, the pod server still has exactly the eight variables, refuses `POST /.pods`, and `/readyz` reports the pod and build | E2.17, E2.19 |
| `nonce.rs` | The nonce experiment, below | (none: evidence for a design choice) |

Not exercised here, because they need containers: E2.18 (mounts), the network
split and E2.28 (the deployment). Those are for the trial on the test host.

## Faults the suite found in the client

Both were disagreements between the client and the real controller that the
client's fake node had hidden. Both are fixed, with a unit or integration test
beside each.

1. **Backup manifest of a node with pods was refused.** The controller writes
   manifest format 2 (the Step 1 files, `pods.tar.zst.age`, and a
   `pod_archive` member with entry and byte counts). The client read only
   format 1 and refused the manifest after the backup had been taken. The
   client now reads both, requires format 2 to list and describe the archive,
   and refuses a format 1 manifest that describes one.
2. **Backup timed out while the node was still working.** The node may wait
   90 seconds for the gate to drain before answering `gate_unavailable`
   (E2.23); the client's 30 second request limit reported it unreachable. The
   backup request now allows 15 minutes.

## The nonce experiment

A signed request's event ID covers the whole-second time, the URL, the method
and the payload, not the signature. Two identical requests signed in one
second are therefore one event, and a verifier that keeps event IDs refuses
the second. The client avoids this by waiting for a fresh second.

The test pins one `created_at` and sends, to each verifier, an identical pair
and a pair that differs only in a `["nonce", "<32 hex>"]` tag.

| Verifier | Identical pair | Nonce pair | Nonce event replayed |
|---|---|---|---|
| Gate to pod server, GET | 200 then 401 | 200, 200 | 401 |
| Pod server directly, GET | 200 then 401 | 200, 200 | 401 |
| Gate to pod server, PUT | 201 then 401 | 201, 201 | 401 |
| Gate to tenant socket, GET operation | 200, 200 | 200, 200 | 200 |
| Gate to tenant socket, POST confirm | 200, 200 | 200, 200 | 200 |
| Loopback administrator API, GET | 200, 200 | 200, 200 | 200 |

Every verifier, including the unmodified pod server, accepts the extra tag,
and a nonce event is single-use exactly where any event is. A nonce tag is
therefore safe to add to the client's signed requests in place of the wait.
