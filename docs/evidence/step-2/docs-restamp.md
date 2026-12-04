# Step 2 diagrams re-stamped after the review fixes

This report covers the re-verification of the diagrams-as-code corpus (`docs/diagrams/`) and the crate pages (`docs/crates/`) against the code after the Step 2 review fixes. The corpus was last verified at `9137098`. Since then, `9fecb6b` (signed requests carry a random nonce), `fc19c43` (review fixes in the gate, controller, store and client), `80b2d17` (version 0.1.0-alpha.2) and `a20fbee` (`deploy/` committed) changed cited code or documents.

Every topic re-verified is stamped `verified_commit: ac0750dff26258985cff322e888502238b845356`, HEAD when the gate last ran. The citations were read at `f1f4401`. The one commit after it, `ac0750d` (the Step 3a contract), touches only `README.md`, `docs/expectations/step-3a.md` and `docs/evidence/step-3/design-facts.md`. None of these is in any re-stamped topic's `sources:` or `governing:`, which was checked by intersecting those lists with `git diff --name-only f1f4401 ac0750d` immediately before the final gate run. Every citation therefore reads the same at the stamp.

## Topics re-verified

| Topic | Changed sources under it |
|---|---|
| NODE-04, the gate | `handler.rs`, `lib.rs`, `http.rs`, `directory.rs`, `replay.rs`, `upstream.rs`, `step-2.md` |
| NODE-03, the controller | `admin.rs`, `gate.rs`, `members.rs`, `server.rs`, `directory.rs`, `main.rs`, `step-2.md`, `ADR.md` |
| NODE-01, the store | `mutation.rs`, `membership.rs`, `admin.rs`, `restore.rs`, `step-2.md`, `ADR.md` |
| FLOW-03, Step 2 end to end | the controller's backup, restore, archive, reconcile, directory and route files, the gate's handler and directory, the client's `gate.rs` and `session.rs`, `step-2.md`, `ADR.md`; it now also cites `deploy/compose.yml` and `docs/evidence/step-2/review-fixes-controller.md` |
| PUB-01, node core | `lib.rs`, `secret.rs`, `step-2.md`, `ADR.md` |
| PUB-03, the client | `client.rs`, `redact.rs`, `private_file.rs`, `export.rs`, `gate.rs`, `lib.rs`, `session.rs`, its `README.md`, the controller's `main.rs` and `error.rs`, `step-2.md` |
| NODE-05, the pod server's entrypoint | only `step-2.md` and `ADR.md`; every cited line has the same text at the new stamp |

Not re-verified, so their stamps (`d93cefc`) are unchanged: PUB-02, NODE-02, FLOW-01, FLOW-02 and DEP-01. None of them cites a file that changed between `9137098` and the new stamp, except DEP-01, which cites `deploy/`. DEP-01 is the Step 1 deployment as it was at `d93cefc`; the Step 2 deployment is now drawn from the committed Compose file in FLOW-03.11.

## How citations were re-resolved

1. A copy of the generator was instrumented to list every citation it resolves, with its topic, its line or diagram, its source and its number.
2. Each cited line at `9137098` was mapped to the stamp through a line diff of the source. A citation was renumbered only when the line at its new position is byte-identical to the original. After renumbering, the cited text of every renumbered citation was compared, at the stamp, with its text at `9137098`, and all matched.
3. Every citation whose line changed, and every citation written in this pass, was printed beside the line it names at the stamp and read by hand.
4. Every diff hunk in the changed sources, the client's README included, was read for claims that a byte-identical line no longer supports. Example: the before-start check in the gate kept its text but moved after the body read.
5. Diagram citations in panels frozen in this pass were restored to their `9137098` numbers, because the generator reads them at the frozen revision. Prose citations in those panels that would no longer hold at the stamp were rewritten as references to the file at `9137098`, without a line number, as in the last pass.

## What was wrong and how it was corrected

### Frozen panels, with successors

| Panel | Marker that no longer holds | Successor |
|---|---|---|
| NODE-04.1 | Drift: the 413 came before `Authorization` was read. Drift: the before-start refusal came before the body was read. Debt: the lease was tested once, and the head's clock reading was reused for the replay reservation. | NODE-04.11. It shows the contract's order as the code now runs it: 413 in step 9 after the owner check, the lease tested again after the body, and the replay reservation by a fresh clock reading, with the stale refusal. |
| FLOW-03.10 | Open: the deployment panel was not checked against a deployment file. | FLOW-03.11, drawn from `deploy/compose.yml`. The Compose file matches the contract's deployment paragraph mount for mount and network for network. |

### Corrected in place

Markers that still hold were kept, and their citations were corrected.

- **NODE-04 (gate):**
  - NODE-04.6 shows the lease test under the permit lock, before the pause.
  - NODE-04.7 shows the cache time (the caller's clock reading, raised by at most one second), the purge by that time and the new stale refusal. It adds an invariant that a stale event is never reserved.
  - NODE-04.8 places the 413 after decision 8 and the body in one allocation of its length. It adds an invariant that an upload is held once (`encode_head`, two writes).
  - NODE-04.9 adds the per-write stall bound towards the caller, and an invariant that the gate writes to a connection only through `write_all_within`.
  - NODE-04's "Not covered here" now points at NODE-05 and FLOW-03.11 instead of the Step 1 deployment.
  - New Debt in NODE-04.11: a body may take 300 s, but an event more than 60 s old is refused as stale once the body is in.
- **NODE-03 (controller):**
  - NODE-03.10 shows repair reading the member again under the writer lock (409, no pod call, for a member cancelled meanwhile).
  - NODE-03.11 cites the directory route with its `HEAD` refusal (405, `Allow: GET`).
  - The NODE-03.13 Debt now cites the `backup::create` call, which the review fixes reformatted.
- **NODE-01 (store):** NODE-01.3 adds that an operation ID for a revoke, cancel or repair is bound to its target. The fingerprint is folded into the stored digest. The citations moved from the `check` doc comment to the comparison.
- **FLOW-03 (system):**
  - FLOW-03.4 shows the reconciler reading the member again under the lock and skipping one no longer `reserved`, with a matching invariant.
  - FLOW-03.5 shows the backup's second gate check after the last file is staged and before the rename, with the refusal path (staging removed, nothing published). It adds an invariant, and a Debt for the window the check cannot see (a gate change not yet reported). Citations to the drain refusal, `create` and `record_backup` were re-derived.
  - FLOW-03.7 states the rollback on every failure after the first pod rename. It adds an invariant that a symbolic-link destination is refused before anything is listed or removed through it. The crash Tension still holds and now cites the emptiness refusal. The stale-staging Tension still holds: removal still precedes the emptiness check and validation.
  - FLOW-03.8 adds the bounded, all-zero trailer after the tar.
  - FLOW-03.9 adds the refusal without `--pod-data-dir` when the manifest or the store shows pods, with an invariant.
  - The FLOW-03.2 Open on a replayed `GET` of the operation still holds: the tenant socket answers a replayed event 200, nonce or not.
  - The FLOW-03.6 Drift on the `format_version` doc comment still holds.
- **PUB-01 (core):** `sign_request_with_nonce` was added to PUB-01.1 and to the PUB-01.5 sequence, with the nonce tag last. The file-level references into `secret.rs` left by the last pass (PUB-01.1, PUB-01.5, PUB-01.6) are now line citations.
- **PUB-03 (client):**
  - The introduction now says every request carries a fresh 16-byte nonce and nothing waits for the clock.
  - The file-level references into `client.rs` (intro, PUB-03.7) are now line citations.
  - PUB-03.9 adds the redaction of every signed `Authorization` value, kept as digests and never forgotten, and the temporary-file-then-no-replace placement of key and resume files.
  - PUB-03.13's citation of the accepted limits moved to the row's new line.
  - New panel PUB-03.14: how an export's archive and manifest are put in place (manifest last, no replacement without `--force`, aside and restore with it). It has an invariant and a Debt (no atomic pair, no coordination of concurrent forced exports).
- **README:** "Where to start" now points at FLOW-03.11 for the Step 2 networks and volumes.

### Crate pages

- `stratum-gate.md`: the decision list follows the new order, with new invariants and limits.
- `stratum-controller.md`: the gate socket's `HEAD` refusal, the restore rollback and symbolic-link refusal, `verify-restore` without `--pod-data-dir`, the backup's second gate check, the re-read under the writer lock and operation IDs bound to their target. Known limits gain the unseen gate change, the disconnected backup and the provisioning timeout.
- `stratum-store.md`: operation IDs bound to their target.
- `stratum-node-core.md`: `sign_request_with_nonce`.
- `stratum-e2e.md`: the `nonce` experiment is described as the basis of the client's nonce.
- `stratum-node-cli.md`: the nonce on every signed request, the redaction of signed headers, private files placed only when complete, and `export` never replacing a name without `--force`, with the export's two-file limit.

## Gate

Run from the repository root:

```sh
node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams --check --cite-check --strict-citations
node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams --check --render
node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams
```

Result:

- 12 topic files, 112 diagrams, 255 register markers.
- `cite-check: 0 warning(s)`.
- `rendered 112/112 diagrams via Pele`. One render first failed the 4500 px limit; the long FLOW-03.5 message was split into two.
- The index, `COVERAGE.md` and `REGISTER.md` were written.
- The convention check reports 7 frozen panels and 0 `RESOLVED`.

The register moved from Tension 19, Debt 34, Drift 18, Open 25, Invariant 139 to Tension 19, Debt 37, Drift 18, Open 25, Invariant 156. The two Drifts and the Debt in NODE-04.1, and the Open in FLOW-03.10, remain in `REGISTER.md` as ordinary rows of frozen panels. Read the banner before treating one as current.

## Not verified, or not done

- **Untouched topics.** The five topics left at `d93cefc` were not re-read.
- **Accepted limits not recorded as markers.** The two accepted limits K09 (a provisioning call finishing after the lock is released) and K16 (a backup that outlives a disconnected administrator) are on the controller's crate page but are not new register markers. FLOW-03.5's existing Open on the unbounded pause covers K16 in part.
- **The decisions timeline.** `DECISIONS-TIMELINE.md` was not extended.
- **No tests were run.** Behaviour statements rest on the code at the stamp, the contract and the review-fix reports.
