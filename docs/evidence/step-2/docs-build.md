# Step 2 diagrams and crate pages

This report covers the update of the diagrams-as-code corpus (`docs/diagrams/`) and the crate pages (`docs/crates/`) for Step 2. Every topic added or re-verified is stamped `verified_commit: 91370983711a2f299d7aaa5bf51dbfde85fde99d`. The sources of truth were the code at that commit, `docs/expectations/step-2.md` and the committed `docs/evidence/step-2/*.md` reports.

## Files

Added:

| File | Content |
|---|---|
| `docs/diagrams/node/04-gate.md` | NODE-04, `stratum-gate`, 10 panels. Covers the pod decision order as the code runs it, the grammar, the admission path, the directory long poll, the lease and epoch, write permits with pause and taint, the replay cache, the body budget, upstream building with header filtering, and the request log. |
| `docs/diagrams/node/05-pod-launch.md` | NODE-05, `stratum-pod-launch`, 6 panels. Covers start to exec, the eight variables and their sources, the refusal of unknown arguments, control-file reading, the origin and key grammar, and errors and exit codes. |
| `docs/diagrams/flows/03-step2-system.md` | FLOW-03, Step 2 end to end, 10 panels. Covers invitation and membership states, admission across client, gate, tenant socket, store, reconciler and pod server, the redemption order, the reconciler with cancel and repair, the quiesced backup, manifest format 2, offline restore, hostile archive refusals, `verify-restore` with pods, and the deployment as the contract specifies it. |
| `docs/crates/stratum-gate.md`, `docs/crates/stratum-pod-launch.md`, `docs/crates/stratum-e2e.md` | Crate pages, in the shape of the existing ones. |
| `docs/evidence/step-2/docs-build.md` | This report. |

Changed:

| File | Change |
|---|---|
| `docs/diagrams/node/03-controller.md` | Re-stamped. All existing citations re-resolved. NODE-03.5 and NODE-03.8 are frozen; their successors are NODE-03.12 and NODE-03.13. New panels: NODE-03.9 (start-up with pods: control directory, admin key, sockets), NODE-03.10 (invitation and member routes) and NODE-03.11 (the directory on `gate.sock`). NODE-03.6 now covers `/readyz` `pod` and `build`. |
| `docs/diagrams/node/01-store.md` | Re-stamped. NODE-01.1 and NODE-01.2 are frozen; their successors are NODE-01.9 (tables including `invitation` and `member`) and NODE-01.10. New panels: NODE-01.11 (a redemption in one transaction) and NODE-01.12 (member transitions). NODE-01.7 now shows the migration from schema 1 to schema 2. |
| `docs/diagrams/published/01-node-core.md` | Re-stamped. Citations into the restructured `request.rs` and `event.rs` were re-derived. New panels: PUB-01.9 (`UnverifiedRequest`, verification in two halves), PUB-01.10 (`PodPath`) and PUB-01.11 (the admission notice and claim). |
| `docs/diagrams/published/03-node-cli.md` | Re-stamped. PUB-03.2 is frozen; its successor is PUB-03.10, which lists the Step 2 commands and exit codes. New panels: PUB-03.11 (`--origin` and `--connect`), PUB-03.12 (what `join` checks before signing) and PUB-03.13 (which listed children `export` follows). PUB-03.6 now covers manifest format 2. |
| `docs/crates/stratum-controller.md`, `stratum-node-core.md`, `stratum-node-cli.md`, `stratum-node-config.md`, `stratum-store.md`, `stratum-signer.md` | Updated for Step 2: sockets, routes, flags, readiness, tables, migration, types, commands, exit codes, the six new settings, and the streaming archive. |
| `docs/diagrams/README.md` | Hand-written parts updated: title, Step 2 entries under "Where to start", the Step 2 contract and evidence under "Sources of intent", and the freeze convention. The index block was regenerated. |
| `docs/diagrams/diagrams.config.json` | Added the gate, pod-launch and e2e `src` directories to `coverageRoots`. |
| `docs/diagrams/COVERAGE.md`, `docs/diagrams/REGISTER.md` | Regenerated. |

Not re-verified, so their stamps (`d93cefc`) are unchanged: PUB-02 (node config), NODE-02 (signer), FLOW-01 (bootstrap claim), FLOW-02 (backup and restore) and DEP-01 (container deployment). The config and signer crates changed in Step 2, and both crate pages were updated, but their topics describe them as they were at `d93cefc`. DEP-01 cites `deploy/`, which is not committed in its Step 2 form, so it was left alone.

## How existing citations were re-resolved

For each re-stamped topic, every cited line at `d93cefc` was mapped to `9137098` through the git diff hunks. A citation was renumbered only when the line at its new position was byte-identical to the original. As a cross-check, the generator's own resolved citation list was taken before and after and compared pairwise against file contents at both revisions. Every citation whose text changed was re-derived by hand from the symbol at `9137098`. New citations were read at `9137098` with `git show`.

`--cite-check` only proves that a cited line exists and is not blank. The new topics were drafted by three sub-agents. I checked their citations by printing each one beside the text at the stamp, and I corrected one: NODE-05's "Open" on how the controller writes `canonical-origin` is now an Invariant, citing the controller's atomic write.

## Gate

Run from the repository root:

```sh
node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams --check --cite-check --strict-citations
node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams --check --render
node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams
```

Result:

- 12 topic files, 109 diagrams, 235 register markers.
- `cite-check: 0 warning(s)`.
- `rendered 109/109 diagrams via Pele`.
- Index, `COVERAGE.md` and `REGISTER.md` were written.
- The convention check reports 5 frozen panels and 0 `RESOLVED`.

The register moved from Tension 12, Debt 22, Drift 8, Open 16, Invariant 71 to Tension 19, Debt 34, Drift 18, Open 25, Invariant 139.

## Register entries added

The full text of each entry is in `REGISTER.md`. Main entries by topic:

- **NODE-04 (gate):**
  - Drift: the 413 for body size comes before `Authorization` is read. The refusal of an event dated before the gate's start comes before the body is read. The grammar refuses more cases than the contract lists.
  - Tension: the poller says every answer renews the lease, but it is renewed only when a directory is applied. A head that closes or times out gets no log line (E2.16).
  - Debt: the lease is tested once, before a body of up to 300 s. The admission body has no whole-body deadline. The rate limit is a fixed window. An event stays spent after a 502 or 504. The log records the upstream status even if the relay fails.
- **NODE-05 (pod launch):**
  - Debt: values are tied to variable names only by position. The refusal of unknown arguments rests on clap's default. The admin-key file's owner is not checked.
  - Tension: the contract gives no grammar for `canonical-origin`.
  - Open: open registration is observed only end to end.
- **FLOW-03 (system):**
  - Tension: `active` is accepted on the owner's statement alone. ACL repair belongs to the pod server. A crash between restore's two renames breaks "all or none". Restore deletes its own stale pod staging before it checks the destination.
  - Drift: `join` also deletes the probe. A missing canonical origin is logged, not shown as a last error (E2.6). ADR D03 still names a challenge. E2.2 lists effects the code folds into the member row. The `backup.rs` doc comment says format version 1 "always".
  - Open: a replayed `GET` of the operation. Nothing bounds the write pause. Taint in the gate's first minute. Restore does not check that services are stopped. No mount-point check. The ACL check proves existence only. The deployment panel is unchecked against a Compose file.
  - Debt: a symbolic link in pod data fails every backup. A crashed restore leaves state-side staging.
- **NODE-03 (controller):**
  - Open: an invitation issued with no canonical origin carries an empty `origin`.
  - Debt (successor of the old tension): on a node without pods, a backup holds the core lock throughout.
  - New invariants on sockets, the admin key and the directory.
- **NODE-01 (store):**
  - Drift: E2.2's "records the provisioning operation" is the member row's `operation_id`. This is also recorded in FLOW-03.
  - New invariants on migration atomicity, one membership per identity, the capacity race and `cancelled` being terminal.
- **PUB-03 (CLI):**
  - Drift: the `backup` rustdoc still says manifest version 1 with three files.
- **PUB-01 (core):** new invariants on `UnverifiedRequest`, `PodPath` and `AdmissionClaim`.

## Frozen panels and why

These markers recorded facts that no longer hold at `9137098`. Each one is frozen at `d93cefc` with a successor; none was edited in place.

| Panel | Former marker | Why it no longer holds |
|---|---|---|
| NODE-03.5 | Tension: the claim "activates revision 1 at once" | The contract's E1.8 and its activation rule now say activation is a separate step straight after the commit. |
| NODE-03.8 | Tension: ADR D08's "brief write pause" against the backup holding the core lock | ADR D08 no longer says that, and with pods the lock is held only for the snapshot and the record. The no-pods behaviour is kept as a Debt in NODE-03.13. |
| NODE-01.1 | Drift: the contract's "replay and operation tables" | The contract now names one request table. |
| NODE-01.2 | Tension: claim activation | Same as NODE-03.5. |
| PUB-03.2 | Tension: `request_timeout` exits 21 | The client now maps it to exit 22. |

`REGISTER.md` still lists the markers of these frozen panels as ordinary rows, with no frozen mark. Before treating one as current, follow its link to the panel and read the banner.

In frozen panels, the generator reads diagram citations at the `frozen at` revision but prose citations at the topic stamp. Prose citations to text that has since changed were therefore rewritten as references to the file at `d93cefc`, without a line number.

## Not verified, or not done

- **A commit landed during this work.** `9fecb6b` ("Signed requests carry a random nonce") arrived on `main` and touches `stratum-node-core` (`lib.rs`, `secret.rs`) and `stratum-node-cli` (`client.rs`, `gate.rs`, `lib.rs`, `session.rs`). As instructed, every re-stamped topic and crate page describes `9137098`. PUB-01, PUB-03 and FLOW-03 citations into those crates were checked at `9137098`, not at the new HEAD. Before they are re-stamped at `9fecb6b`, those three topics need re-reading.
- **No line citations into `secret.rs` or `client.rs`.** In PUB-01 and PUB-03, every line citation into these two files was removed and replaced with a file-level reference or a citation to a neighbouring file:
  - **PUB-01.1:** `NostrSecretKey` members and its invariant.
  - **PUB-01.4:** the signing-side character check, now cited to `event.rs:103`.
  - **PUB-01.5:** the participants and messages of the signing sequence, now cited to `event.rs:108`, `event.rs:114` and `schnorr.rs:52`; its rustdoc references are file-level.
  - **PUB-01.6:** the Debt on best-effort zeroising.
  - **PUB-03 intro, PUB-03.1 and PUB-03.7:** the HTTP client's signing, agent settings, `Host` and same-origin check, and the no-proxy and no-redirect invariant.

  Those statements now rest on the files as wholes, not on checked lines.
- **The deployment is drawn from the contract only.** FLOW-03.10 draws the deployment's four networks and volumes from `docs/expectations/step-2.md` alone. The Compose file and `docs/evidence/step-2/deploy-build.md` are not committed and were not cited.
- **The decisions timeline was not extended.** `DECISIONS-TIMELINE.md` has no Step 2 rows yet.
- **No tests were run.** Claims about the e2e suite on its crate page come from the code and `docs/evidence/step-2/e2e-build.md`.
