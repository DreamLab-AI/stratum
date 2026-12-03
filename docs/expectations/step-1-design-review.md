# Step 1 design review

Cross-vendor review of revision 1 of the [Step 1 expectations](step-1.md), run on 3 December 2026 before any code was written.

- **Producer:** Anthropic Claude (drafted the contract).
- **Reviewer:** OpenAI Codex consultant, model `gpt-6-astra`, a different model family.
- **Consultation record:** `urn:agentbox:activity:11ed64225dd5e2c5e18f61ad43d5ad9272d08739d3a20dd25886197b0738663c:sha256-12-42cab349baa3`

The reviewer saw an abridged contract, not the full file. Its findings are hypotheses about a design, not demonstrated vulnerabilities; each is recorded with what was done about it. A clean item here is not proof of correctness.

| # | Finding (reviewer's severity) | Disposition | Where it landed |
|---|---|---|---|
| 1 | Bootstrap authenticates a key, not the intended owner: any local process can claim (critical) | Accepted | Bootstrap token in a `0600` file, never served over HTTP; E1.7 |
| 2 | First configuration not covered by the claim signature (critical) | Accepted | One immutable claim body binding nonce, node, claimant, expiry, base revision and config digest; E1.7, E1.8 |
| 3 | NIP-98 alone gives no payload binding, replay admission or retry semantics (high) | Accepted | Signed-request profile; durable event-ID table; `node` and `operation_id` in every mutating body; E1.8, E1.10 |
| 4 | No browser or URL trust policy on loopback (high) | Accepted | Loopback `Host` literal rule, `Origin` check, no CORS, CSP, size and challenge caps; pure preview; E1.1, E1.3 |
| 5 | "Atomic apply" spans SQLite, the file and the runtime (high) | Accepted | SQLite authoritative, file is a projection reconciled at boot; E1.4, E1.5 |
| 6 | Unkeyed hash chain has no trust anchor (high) | Accepted, with the limit stated | Record encoding fixed; external checkpoint via signed manifest and `stratum audit checkpoint`; the contract says what the chain does not prove; E1.14 |
| 7 | Backup checksums give consistency, not provenance or freshness (high) | Accepted for provenance; freshness partly | Manifest signed by the node key; `--expect-node-did` required. Replay of an authentic old backup is not prevented in Step 1 and is the operator's call |
| 8 | No cross-resource snapshot boundary (high) | Accepted | Config and bindings live in the store, so one `VACUUM INTO` is the boundary; staged, renamed output; wording changed to "creates no backup artefacts"; E1.15 |
| 9 | Restore can resurrect credentials and duplicate node identity (high) | Accepted in part | Staging validation, challenges expired, replay table kept; E1.16. Fencing the original node after a restore is not solved in Step 1: restored nodes start with federation egress disabled (ADR D08) and cloning remains an operator responsibility |
| 10 | Key custody and administrator lifecycle need failure semantics (high) | Accepted | Exclusive creation, fail-closed on mismatch, narrow signer interface; no rebind path in Step 1; E1.11 |
| 11 | Invariants must survive public constructors and deserialisation (high before publication) | Accepted | E1.17; the verifier is pure and durable single-use lives in the store |
| 12 | Versioning and publication policy underspecified (medium to high) | Accepted | Per-format version constants, `rust-version`, exact sibling pins, clarified crates.io consumption; E1.17, E1.18. `no_std` is not promised |
| 13 | Several assertions lack an observable oracle (medium) | Accepted | Diff, apply-class precedence, public hash, readiness status codes, secret-leak search and the route authentication matrix are now defined; E1.3, E1.9, E1.12, E1.13 |

## Not adopted

- **Independent freshness for backups.** Detecting that a restored backup is stale needs a checkpoint service outside the node. Deferred; the operator's retained `audit checkpoint` value is the manual substitute.
- **Administrator rotation and lost-key recovery.** Reserved, not built. The contract forbids reusing the bootstrap route for it.
