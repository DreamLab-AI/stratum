# D35 · Federated cyber-response as a supervised sidecar and shared operator broker

Proposed 23 December 2026. The Stratum implementation record for VisionFlow [ADR-2028](../../../VisionFlow/docs/adr/ADR-2028-federated-cyber-response-platform.md) and its cross-estate contract [`cyber-response/1`](../../../VisionFlow/docs/protocol/cyber-response/README.md). Extends [D05](ADR.md), [D07](ADR.md), [D14](ADR.md), [D20 and D21](extensions.md), and [D28](browser-client.md).

**Status, 23 December 2026.** Decision: proposed. Implementation: manifest and probe contract drafted in [`sidecars/stratum-cyber-response/`](../../sidecars/stratum-cyber-response/); no Rust binary, provider broker or HUD route is built. Activation: inactive; a fresh Stratum node ships with an empty optional catalogue and zero core change.

**Owner decision, 2 January 2027:** not proceeding. The scaffold is kept as a parked contract.

## Problem

VisionFlow ADR-2028 specifies an *Uplink*-inspired, pick-up-and-play, federated, certified-only cyber-response platform built for the modern threat landscape (AI-accelerated intrusions, token/NHI theft, prompt injection embedded in attacker telemetry, log tampering, encrypted C2 and responder impersonation).

Putting cyber-response logic inside `stratum-controller` or a workspace image would violate D20 (sharing controller authority, bloating every node and coupling unrelated upgrades) and expose member keys or host networks to untrusted forensic artefacts. Conversely, a plain no-net sidecar cannot speak to federated Nostr relays or pull snapshots from a target estate on its own.

Stratum already has the exact two-half boundary required:

1. A supervised **no-net pod application (`profile = "sidecar"`, `workspace = "none"`)** isolated under D05/D20, reaching only granted pod folders via `stratum-pod-proxy` and `LeaseClient::exchange`.
2. An operator-reviewed **shared provider broker** (`--provider-socket /run/provider/broker.sock`, [pod-applications.md](../guides/pod-applications.md#shared-tools)), where `shared_` tool calls pass through the sidecar for local policy veto (`{"dispatch":true}`) before the controller forwards the **original signed member arguments** directly to the trusted host broker.

## Decision

Deliver `cyber-response/1` on Stratum as two decoupled, opt-in components with zero impact on nodes that do not install them:

1. **`sidecars/stratum-cyber-response/` (D21 independent package).**
   - Separate Cargo workspace with its own `Cargo.lock`, `deny.toml`, OCI build recipe and pinned image digest.
   - Manifest declares `"profile": "sidecar"`, `"workspace": "none"`, zero `egress`, zero `schedule`, three scoped pod containers (`cyber-response/credentials/` Read-only, `cyber-response/snapshots/` Read+Write, `cyber-response/missions/` Read+Write), and 14 tools (within the 16-tool manifest ceiling and `[a-z][a-z0-9_-]{0,23}` grammar):
     - **9 local no-net tools:** `mission_status`, `cred_verify`, `snapshot_ingest`, `ioc_scan`, `injection_screen`, `timeline_append`, `evidence_seal`, `containment_draft`, `handoff_pack`.
     - **5 `shared_` brokered tools:** `shared_board_poll`, `shared_lease_claim`, `shared_snapshot_pull`, `shared_t2_propose`, `shared_t2_status`.
   - Deterministic rule scanners (`ioc_scan`, `injection_screen`) execute inside the no-net container with zero LLM calls and zero credentials, producing tainted/sanitised slices before any agentic co-pilot reads telemetry.
   - Evidence sealing (`evidence_seal`) packs at most 1,000 records per chunk through `stratum-rvf` semantics with out-of-band pin records alongside `proof-web/1` DSSE digests (VisionFlow ADR-2025).

2. **Operator shared federation & target broker (`stratum-cyber-broker`).**
   - Runs outside the container behind `--provider-socket /run/provider/broker.sock` in a private directory readable only by the broker and `stratum-controller`.
   - Owns all external network I/O for `shared_*` calls: gift-wrapped NIP-59 Nostr federation over hybrid post-quantum TLS 1.3 (D07/D14), issuer credential & revocation list checks (fail-closed), bounded read-only snapshot fetches from opted-in range/live target nodes, and submission/polling of Tier-2 dual-signed containment proposals.
   - Enforces single-use `dispatch` IDs, per-member rate/concurrency budgets, and never falls back to classical/unverified transport or cached-open revocation state.
   - On `shared_t2_propose`, the broker **independently verifies** a fresh secp256k1 signature from the certified human responder over the canonical RFC 8785 proposal digest. A call dispatched by an agent over `stratum app mcp` cannot forge that signature and is rejected by both the sidecar veto and the broker.

3. **Respecting Stratum's wire and timeout limits (no controller wire fork in Phase 1).**
   - Current sidecar invocations cap arguments at 16 KiB, worker frames at 32 KiB, reply wait at 8 seconds, shared-broker wait at 4 seconds / 16 KiB, and one outstanding call per lease ([pod-applications.md](../guides/pod-applications.md#worker-contract-and-limits)).
   - Large telemetry snapshots, `.rvf` archives and full timelines never travel inline in JSON tool arguments. Instead, `shared_snapshot_pull` returns a bounded staging receipt and pod handle; `snapshot_ingest`, `ioc_scan` and `evidence_seal` operate over granted pod paths (`max_body_bytes = 16 MiB` per pod request) and return cursor handles so multi-second scans poll cleanly via `mission_status` within the 8-second exchange bound.
   - `shared_t2_propose` and `shared_t2_status` never auto-retry on timeout: an ambiguous call must be reconciled via `shared_t2_status` with the original `proposal_id` before any new proposal is drafted.

4. **Workspace MCP, Browser HUD and Telemetry surfaces.**
   - **Workspace co-pilot:** Attached strictly through a **member-private `stratum-hub`** socket (`/run/member-apps/pod-<installation-id>.sock`, mode `0600`) built into that member's per-member workhorse store (`STRATUM_WORKSPACE_BINDINGS_ROOT`) with a digest-pinned Tier 0 `SKILL.md`. Never mounted on a node-wide sidecar volume. Once D20's proposed Tier-2 EdDSA skill-delegation token ships, workspace assistants are further restricted to the 9 local tools plus `shared_board_poll` / `shared_t2_status` (excluding `shared_t2_propose` at the token layer too).
   - **Browser HUD (`stratum-web`, extending D28):** Served at the node's canonical origin under strict CSP, zero cookies and NIP-07 / PodKey signing. Calls signed `GET /api/v1/installations/capabilities` and `POST /api/v1/installations/{id}/invoke` to render the Mission Board, Federated Topology/Load Map, and Responder Workbench, and invokes NIP-07 signing explicitly when the human responder signs a `shared_t2_propose` digest.
   - **Terminal & load telemetry:** `stratum tui` and `SystemScape` consume node slot-saturation and peer load frames so overloaded responder nodes stop advertising free slots on `shared_board_poll`.

### Refusal codes

Both the sidecar and broker fail closed with stable, machine-readable refusal codes (zero secret or raw-telemetry leakage in audit records):

| Refusal code | Trigger |
|---|---|
| `cred_missing_or_expired` | No valid issuer-signed credential for `subject_did` covering required scope at current clock. |
| `cred_revoked` | Subject or issuer appears on revocation list; triggers immediate lease suspension. |
| `revocation_feed_unavailable` | Revocation status cannot be verified within freshness bound (fail-closed). |
| `com13_agent_unregistered` | Agent DID missing from authoritative sponsor registry or lacks sponsoring certified human DID. |
| `t2_human_signature_missing` | `shared_t2_propose` lacks valid human responder signature over exact RFC 8785 proposal digest. |
| `t2_policy_downgrade_refused` | Proposal attempts to loosen `ADR-2011` `TaskProperties` below mission-card floor. |
| `injection_quarantined` | Telemetry span flagged by `injection_screen`; returned only as tainted metadata until human review. |
| `pod_path_outside_grant` | Snapshot or mission path escapes granted container or contains traversal (`..`). |
| `lease_expired_or_invalid` | Claim lease expired, yielded or superseded by handoff. |
| `slot_saturated` | Responder node at configured mission-slot or resource ceiling; caller should select peer node. |

### Architecture sequence (Tier-1 triage + Tier-2 dual approval)

![Animated overview of the pick-up-and-play cyber-response sidecar HUD, offline injection quarantine and deterministic IOC triage, COM-13 agent veto, stratum-rvf sealing, and dual-signed Tier-2 containment gate.](../../sidecars/stratum-cyber-response/cyber-response-hud.svg)

```mermaid
sequenceDiagram
    actor H as Certified Human Responder (NIP-07 / CLI)
    participant A as COM-13 Agent Co-Pilot (Member Hub MCP)
    participant C as stratum-controller + pod-proxy
    participant S as stratum-cyber-response Sidecar (no-net)
    participant B as Operator Shared Broker (broker.sock)
    participant T as Target Estate Node (Range / Opted-in Live)

    H->>C: signed invoke shared_lease_claim
    C->>S: LeaseClient::exchange (local policy check)
    S-->>C: {"dispatch": true}
    C->>B: original signed args (single-use dispatch)
    B->>T: PQ-TLS NIP-59 lease claim (after fail-closed cred check)
    T-->>B: lease active + snapshot export token
    B-->>C: lease receipt
    C-->>H: lease active

    A->>C: MCP invoke injection_screen & ioc_scan (pod snapshot handle)
    C->>S: LeaseClient::exchange
    S-->>C: tainted spans quarantined + deterministic IOCs
    C-->>A: sanitised findings (zero signing keys)

    H->>C: signed invoke containment_draft -> proposal_digest
    C->>S: compile deterministic RFC 8785 proposal + ADR-2011 TaskProperties
    S-->>C: proposal_digest
    H->>C: NIP-07 signed invoke shared_t2_propose (with human sig over digest)
    C->>S: verify human sig + non-downgraded TaskProperties
    S-->>C: {"dispatch": true}
    C->>B: original signed args
    B->>T: verify human sig + cred -> await owner kind 31403 approval
    T-->>B: dual-signed execution receipt + hash-chained audit tail
```

## Acceptance cases (pilot contract)

No case below is run yet; all are required before Phase 1 exits pilot.

| ID | Case | Required result |
|---|---|---|
| `CR01` | Manifest validation | `sidecars/stratum-cyber-response/manifest.json` parses cleanly under `stratum-node-core` (`profile=sidecar`, `workspace=none`, 14 valid tools, 0 unknown fields). |
| `CR02` | Local sidecar harness (`STRATUM_TEST_SIDECAR_DIR`) | `external_sidecar_contract` passes `probe.json` over CLI and member-private MCP bridge. |
| `CR03` | No-net & no-workspace isolation | Sidecar container has no network interface, no Docker socket, no `/workspace`, and refuses paths outside granted pod containers (`pod_path_outside_grant`). |
| `CR04` | Fail-closed credential check | Missing, expired or malformed issuer credential returns `cred_missing_or_expired`. |
| `CR05` | Live revocation suspension | Revoking a responder DID denies new claims (`cred_revoked`) and suspends active lease/supervision. |
| `CR06` | Revocation outage fail-closed | Unreachable revocation source returns `revocation_feed_unavailable` and admits nothing. |
| `CR07` | `COM-13` agent disclosure | Unregistered or unsponsored agent DID is rejected (`com13_agent_unregistered`). |
| `CR08` | Prompt-injection quarantine | Seeded HTTP/log prompt injection is flagged by `injection_screen` (`tainted: true`) while `ioc_scan` still emits deterministic IOC hits. |
| `CR09` | Agent-hijack Tier-2 block | Agent calling `shared_t2_propose` via MCP without a fresh human responder signature is vetoed by the sidecar AND rejected by the broker (`t2_human_signature_missing`). |
| `CR10` | `ADR-2011` tightening-only guard | Proposal attempting to downgrade `Irreversible`/`Critical` returns `t2_policy_downgrade_refused`. |
| `CR11` | Dual-signed Tier-2 execution | Human responder signature + target-owner `kind 31403` executes once and writes hash-chained audit record; responder-only stays pending. |
| `CR12` | Timeout reconciliation | Broker timeout on `shared_t2_propose` does not auto-retry; `shared_t2_status` reconciles state by `proposal_id`. |
| `CR13` | `stratum-rvf` tamper controls | Sealed mission `.rvf` fails verification on flipped middle byte (exit 66), truncated tail (exit 68) and epoch rollback (exit 67) against out-of-band pin. |
| `CR14` | `proof-web/1` visibility boundary | Exported DSSE receipt proves finding without disclosing private raw snapshot bytes. |
| `CR15` | Lease expiry & handoff | Dropping responder A expires lease and hands intact timeline + pod artefacts to certified responder B via `handoff_pack`. |
| `CR16` | Load-balanced routing | Saturating node A (`slot_saturated`) routes new mission pickups to healthy peer node B. |
| `CR17` | Member-private hub isolation | Member B cannot see or connect to member A's `/run/member-apps/pod-<id>.sock` or mission pod. |
| `CR18` | Clean disablement & rollback | `stratum application disable` stops installations, disables app DIDs and leaves all other node workloads untouched. |

## Trade-offs and rollback

- **Trade-off:** Staying inside Stratum's existing D20 sidecar + `shared_` provider-broker wire avoids modifying `stratum-controller` for Phase 1, at the cost of explicit handle-passing and cursor polling to respect the 16 KiB / 32 KiB / 8s / 4s caps. Revisit only if measured range-trial latency shows the 1-in-flight-call-per-lease limit bottlenecks multi-tool triage.
- **Operator broker trust:** The shared broker holds federation relay credentials and runs outside the container sandbox; its policy checks and socket permissions must be audited with the same rigour as `stratum-gateway`.
- **Rollback:** Withdraw or disable the catalogue entry (`stratum application disable`) and stop the optional broker unit. No core schema, database table or default workspace profile is modified.
