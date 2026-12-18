# Decisions timeline

This file lists Stratum's architecture decisions and their reversals in date order. It records what each decision says and where it lives; it does not argue for or against any of them. It is written by hand and is not read by the diagram generator.

## How the dates were found

- A date in the record's own words is quoted from that record, with its line.
- Where a decision's text has no date, the date is that of the first git commit that added its heading (`git log --reverse -S"Dnn ·" -- <file>`). That is the date the record was committed, not necessarily the date the decision was taken. The first commit of `docs/design/ADR.md` is 2026-12-03, so D01 to D14 share that date.
- A release date is the date of the commit that added its entry to `docs/status.md`, unless the status entry states its own dates.
- "Date not recorded" means neither the record nor git gave one.

Record paths below are relative to the repository root; links in this file are relative to this directory. Topic ids are the corpus topics whose `adrs:` list names the decision.

## The decisions in time order

| Date | Id | Decided | Replaced or reversed | Owning record | Evidenced by |
|---|---|---|---|---|---|
| 2026-12-03 | D01 | A modular Rust workspace on pinned dependencies; publish the contract and client crates under `stratum-node-*` and keep the server crates unpublished; digest-pinned images; Docker Compose with a tunnel as TLS terminator. | None recorded. | `docs/design/ADR.md:21` | ES-01, ES-04, ND-01, OP-05, OP-06 |
| 2026-12-03 | D02 | One versioned TOML owns node policy; setup, CLI and boot call one validator; local bootstrap binds to loopback and needs a signed one-time challenge. | None recorded. | `docs/design/ADR.md:22` | ND-03, OP-01 |
| 2026-12-03 | D03 | Admission begins closed, by single-use, subject-bound invitations from the administrator. | Reworded on 2026-12-09 to add stewards (see below). | `docs/design/ADR.md:23` | ES-02, GT-01, GT-04, GT-05, ND-05, ND-08, OP-01 |
| 2026-12-03 | D04 | Pods sit behind a keyless ingress gate; tenant keys stay with the tenant; the signer holds only node and application keys. | Reworded on 2026-12-04 and 2026-12-09 (see below). | `docs/design/ADR.md:24` | ES-02, ES-03, GT-01, GT-03, ND-05, ND-06, WK-06 |
| 2026-12-03 | D05 | One digest-pinned package and manifest contract for plugins and sidecars; job or supervised lifetime chosen independently of ownership. | Detail moved to D20 on 2026-12-16. | `docs/design/ADR.md:25` | ES-04, OP-07, WK-01, WK-06, WK-07, WK-08 |
| 2026-12-03 | D06 | A local SQLite database for memberships, leases, peer state, outbox and audit; persist intent before external effects and reconcile by operation identifier. | None recorded. | `docs/design/ADR.md:26` | ES-05, ND-01, ND-04, ND-05, ND-08 |
| 2026-12-03 | D07 | Federation node to node only, over NIP-59 gift wrap sealed by the node key. | Amended 2026-12-16: acceptance now uses two Stratum nodes. | `docs/design/ADR.md:27`, `docs/design/ADR.md:15` | ES-04, FD-01, FD-02, FD-03, FD-04 |
| 2026-12-03 | D08 | Digest-pinned releases, redacted health, audit surfaces, quiesced encrypted backup and isolated restore with verification. | Extended by D23 on 2026-12-16. | `docs/design/ADR.md:28` | ES-04, ES-05, ND-07, ND-08, OP-01, OP-02, OP-04, OP-05, OP-06 |
| 2026-12-03 | D09 | Tenant-scoped sessions on a declaratively ordered per-tenant tmux session plane. | Extended by D15 and D22. | `docs/design/ADR.md:32` | WS-01, WS-03 |
| 2026-12-03 | D10 | The estate's `did:nostr` is the principal for every authority relationship; a fresh key is a distinct principal. | None recorded. | `docs/design/ADR.md:34` | ES-02, ES-07, GT-04, ND-02 |
| 2026-12-03 | D11 | Pair the node with VisionClaw; Obsidian leads the pod-backed working vault; a separate governed formal corpus. | None recorded. | `docs/design/ADR.md:36` | OP-03 |
| 2026-12-03 | D12 | The administrator has root on the host and holds backups of every pod; ownership is by policy, custody and audit, not confidentiality against the operator. | None recorded. | `docs/design/ADR.md:38` | ES-03, ND-05, ND-06, WK-07 |
| 2026-12-03 | D13 | Every Agentbox capability that Stratum would drop gets a recorded answer; no parity commitment. | Applied to the running estate by D22. | `docs/design/ADR.md:40` | ES-06, GT-02, WS-07, WS-08 |
| 3 December (year not stated; the file's first commit is 2026-12-03) | D14 | Cryptographic agility: protect confidentiality now against record-now-decrypt-later and make signatures replaceable. | None recorded. | `docs/design/ADR.md:53` | ES-03, ES-07, FD-01, ND-02, ND-06, ND-07 |
| 2026-12-07 | D15 | A workspace's agent environment is one profile document applied in three tiers; Agentbox's boot script is not ported. | Extends D05, D09 and D13 and replaces none (`docs/design/ADR.md:71`). Profile data separated from packages by D20. | `docs/design/ADR.md:71` | WS-01, WS-02, WS-04, WS-05 |
| 2026-12-07 | D16 | Shared memory has one writer implementation; where a governed server already writes a corpus, Stratum reaches it as a tier 3 service and does not write to it. | None recorded. | `docs/design/ADR.md:95` | FD-03, WS-06 |
| 2026-12-09 | D17 | Host project directories may be bound into one member's workspace from a root-written file the runner reads once at start. | None recorded. Amended the same day after the first independent review (`docs/design/ADR.md:117`). | `docs/design/ADR.md:115` | WS-09 |
| 15 December 2026 (committed 2026-12-17, `2d0d3220`) | D18 | Proposed and parked the same day: a member may ask whether a proof checks through a fresh, isolated job per attempt, with an optional stateless workspace sidecar to stage requests. It reopens when a check in an active fixture costs enough that isolation or scheduling matters. | Replaces none. Extends D05 and D09. | `docs/design/ADR.md:131` | None: unimplemented and inactive. |
| 15 December 2026 (committed 2026-12-17, `2d0d3220`) | D19 | Proposed and parked the same day: nodes may exchange bounded requests and independently checked contributions under both peers' policies, a member's release decision and a recipient opt-in. It reopens when D18 passes its local controls and a single-node comparison shows a saving worth distributing. | Replaces none. Depends on D07 and D18. | `docs/design/ADR.md:142` | None: unimplemented and inactive. |
| 2026-12-16 | D20 | A plugin is an independently installable capability: the publisher, the administrator and the member decide separately. | Extends D05, D09 and D15. Applies to every node. | `docs/design/extensions.md:5` | ES-01, WK-01, WS-04 |
| 2026-12-16 | D21 | Extensions are built independently of the node's source tree and consumed by digest. | Extends D01 and D05. Layout proposed, not agreed. | `docs/design/extensions.md:42` | ES-01, OP-05 |
| 2026-12-16 | D22 | Each Agentbox capability is transferred to one owner. Applies only to the Agentbox deployment. | Applies D13. | `docs/design/agentbox-retirement.md:7` | ES-06 |
| 2026-12-16 | D23 | Each Agentbox host is retired as soon as its essential work is safe. | Supersedes Step 4a-live (`docs/design/agentbox-retirement.md:51`, `docs/design/roadmap.md:10`). Extends D07, D08 and D22. | `docs/design/agentbox-retirement.md:49` | ES-06 |
| 2026-12-17 (`ef214834`) | D24 | Proposed and parked the same day: work claims and evidence-gated notes in the optional team memory mode. It reopens when two members' agents on one node are first asked to share a task. | Replaces none. Extends D16 for team memory only. | `docs/design/ADR.md:153` | None: unimplemented and inactive. |
| 2026-12-17 (`bbb768ef`) | D25 | Draft, not agreed and not built: one host command, `member-apply`, brings named members' host services in line with one host file. | Replaces none. Extends D08 and D15; constrained by D12, D16 and D17. | `docs/design/host-reconciler.md:5` | None: a draft with no code. |
| 2026-12-18 (`75298596`) | D26 | Draft, not agreed and not built: `member-retire` removes a purged member's host services, so a returning key starts empty. | Replaces none. Extends D08 and D25; constrained by D10, D12, D16 and D17. | `docs/design/member-retirement.md:5` | None: a draft with no code. |
| 18 December 2026 (committed 2026-12-18, `c7eb65f4`) | D27 | Agreed by the operator and built, not run on a host: the model gateway carries a node's MCP tool routes (`api = "mcp"`), reached at `POST /mcp/<route>`, with an allowlist of tools per route and a `requests` budget. | Replaces none. Extends D09 and D15; constrained by D11 and D12. | `docs/design/gateway-tools.md:5` | WS-07 |

D18 and D19 are proposals, parked on the day they were proposed. Their text gives 15 December 2026; the record was committed on 17 December 2026. Nothing in the code implements either, so no corpus topic lists them.

D24 is a parked proposal and D25 and D26 are drafts awaiting the operator's answer. None has code, so no corpus topic lists them. D27 is agreed and built, so WS-07 lists it.

## Changes to a decision after it was first written

These are text changes to a decision, found with `git log -- docs/design/ADR.md` and `git show`. The commit subject is quoted.

| Date | Id | Commit and subject | What changed in the record |
|---|---|---|---|
| 2026-12-04 | D05 | `e30bdb4a` "Design documents corrected to the Step 3b contract: separate pod proxy and keyless gate, fixed-size workspace images, unpublished SDK, grants without a lifetime" | The D05 row was edited and now mentions the unpublished `stratum-node-sdk`. D01 still lists that crate among those to publish (`docs/design/ADR.md:21`), which is the disagreement recorded in the last section. |
| 2026-12-07 | D15, D16 | `ddf32e52` "docs: D15 workspace profile and D16 shared memory" | Both decisions added; the commit also updated the contract, roadmap and domain model. |
| 2026-12-09 | D03, D04 | `41b419b1` "Forum tier S1" and `06986666` "Forum tier S2: contract revision 2, ADR D03 and D04" | D03 gained the steward rule: a steward listed in `membership.stewards` may invite only within free capacity and can do nothing else (`docs/design/ADR.md:23`). D04 was reworded in the same commits. |
| 2026-12-09 | D03 | `a06454ef` "Forum tier review M1: a steward invites only keys new to the node" | A steward's reach narrowed after review. |
| 2026-12-09 | D17 | `807489bd` added D17; `6cb0ed77` "project mounts after review 1 ... D17 amendment" | Amendment dated 9 December 2026 after the first independent review (`docs/design/ADR.md:117`). |
| 2026-12-10 | D17 | `e5cd82ae` "Release 0.1.0-alpha.17 ..." | D17's status changed from "built, not yet released" to "built and released in `0.1.0-alpha.14`" (`docs/design/ADR.md:115`). |
| 2026-12-16 | D07, D20 to D23 | `8c629f91` "Separate the Stratum plugin contract from Agentbox fleet retirement" | D20 and D21 apply to general Stratum; D22 and D23 apply only to the Agentbox deployment; D07 now uses two Stratum nodes for acceptance (`docs/design/ADR.md:15`). |

## Where each decision was built or run

The record says when a decision was built and where it was run, which is separate from when it was decided.

| Date | Id | Event | Record |
|---|---|---|---|
| Release `0.1.0-alpha.9`, date not recorded in these files | D15, D16 | Built; accepted only on the host run in the Step 4b contract. | `docs/design/ADR.md:71`, `docs/design/ADR.md:95`, `docs/expectations/step-4b-profile.md` |
| Release `0.1.0-alpha.14`, date not recorded in these files | D17 | Built and released; accepted only on the host run in the project-mounts contract (PM22 to PM24 and PM31). | `docs/design/ADR.md:115`, `docs/design/ADR.md:117`, `docs/expectations/project-mounts.md` |
| Not built | D18, D19 | "Unimplemented and inactive" in the record's own words. | `docs/design/ADR.md:131`, `docs/design/ADR.md:142` |
| Not built | D24 | "Unimplemented and inactive" in the record's own words. | `docs/design/ADR.md:153` |
| Not built | D25, D26 | "Not agreed, not built" in each draft's own words. | `docs/design/host-reconciler.md:7`, `docs/design/member-retirement.md:7` |
| After release `0.1.0-alpha.29`, unreleased | D27 | Built and merged; "Not run on a host" in the record's own words, and tested against a stand-in tool server only. | `docs/design/gateway-tools.md:7`, `docs/design/gateway-tools.md:47` |
| 14 December 2026 | | Four nodes upgraded in place from `0.1.0-alpha.25` to `0.1.0-alpha.26`, none rolled back. | `docs/status.md:33` |
| 15 December 2026 | | Four nodes upgraded from `0.1.0-alpha.26` to `0.1.0-alpha.27`, none rolled back. | `docs/status.md:23` |
| 15 and 16 December 2026 | D06 | `0.1.0-alpha.28`: three live nodes each recorded one schema 10 to 11 migration. Marked "Partly". | `docs/status.md:19` |
| 16 December 2026 | D20 to D23 | Roadmap items R19 (general plugin support) and R20 (Agentbox estate only) opened, both unticked. | `docs/design/roadmap.md:7`, `docs/design/roadmap.md:8` |

## Where the record and the code currently disagree

Each line names a decision and the register entry that holds the evidence. The register is [REGISTER.md](REGISTER.md); this section proposes no fix.

| Decision | Register entry | Topic |
|---|---|---|
| D01 | DR-01, DR-02 (published crates) | [ES-01.3](estate/01-repository-composition.md) |
| D02 | T-06 (who calls the validator) | [ND-03.6](node/03-node-configuration.md) |
| D03 | T-11 (closed start against open preview) | [ND-08.4](node/08-controller-http-surface.md) |
| D06 | DR-09 (sessions and `authority_rev`) | [ND-04.7](node/04-durable-state.md) |
| D07 | DR-23, DR-24, DR-25 (peer policy location, delivery, local recipient) | [FD-02](federation/02-federation-in-the-node.md) |
| D07, D14 | T-04, T-18 (hybrid TLS on the relay link) | [ES-07.4](estate/07-keys-and-cryptography-inventory.md), [FD-01.2](federation/01-relay-transport-and-tls.md) |
| D09 | T-12, T-14, T-17, DR-16, DR-17, DR-20 | [WS-01](workspace/01-workspace-anatomy-and-profile.md), [WS-03](workspace/03-the-session-plane.md), [WS-04](workspace/04-the-skill-store.md), [WS-07](workspace/07-the-model-gateway.md) |
| D14 | DR-05, DR-06 (SHA-1 and the symmetric cipher) | [ES-07.6](estate/07-keys-and-cryptography-inventory.md) |
| D15 | T-12, T-13, T-15 | [WS-01](workspace/01-workspace-anatomy-and-profile.md), [WS-05](workspace/05-the-mcp-hub.md) |
| D16 | DR-19 (vector column) | [WS-06](workspace/06-memory.md) |
