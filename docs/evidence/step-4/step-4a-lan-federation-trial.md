# Step 4a — Two-Node LAN Federation Trial

This record captures the live two-node LAN federation acceptance run between a
multi-user Stratum node (`<host-a>`, 8 × 10 GiB workspace slots) and a
single-user Stratum node (`<host-b>`, 1 × 10 GiB workspace slot) over a direct
point-to-point LAN link (`<lan-ip-a>` ↔ `<lan-ip-b>`). Both nodes kept their
administrator API (`127.0.0.1:7460`) and member gate (`127.0.0.1:7461`) bound
strictly to loopback with no Cloudflare or public ingress.

Hostnames, IP addresses, node DIDs, rumor IDs, and local paths have been
replaced with placeholders.

## Topology and Security Boundary

| Component | Host | Bind / Network | Notes |
|---|---|---|---|
| `stratum-relay` (TLS 1.3 Nostr relay) | `<host-a>` | `<lan-ip-a>:7469` | Systemd unit running unprivileged; host firewall allows TCP `7469` strictly from `<lan-ip-b>` to `<lan-ip-a>` |
| `stratum-node-1` (multi-user) | `<host-a>` | `127.0.0.1:7460` + opt-in `federation` bridge | Uses `deploy/compose.federation.yml` with read-only LAN CA cert at `/run/federation/ca.pem` |
| `stratum-node-1` (single-user) | `<host-b>` | `127.0.0.1:7460` + opt-in `federation` bridge | Uses `deploy/compose.federation.yml` with read-only LAN CA cert at `/run/federation/ca.pem` |
| `stratum-signer-1` | Both | `network_mode: none` | Performs all NIP-44 v2 + NIP-59 seal/gift-wrap cryptography over `signer-admin.sock`; controller never holds private keys |
| `stratum-gate-1`, `stratum-pod-1`, `stratum-proxy-1`, `stratum-runner` | Both | Unchanged Step 3b-3 isolated networks | No federation network access |

## Acceptance Matrix Results

| # | Check | Observed Result | Status |
|---|---|---|---|
| 1 | Schema v4 → v5 migration | Both running nodes upgraded cleanly in place (`status: ready`) with existing members, pods, and workspace slots preserved; `federation.egress_enabled` defaulted to `false` until live-applied to `true` via `stratum config apply --set federation.egress_enabled=true --yes` | Pass |
| 2 | TLS 1.3 + Post-Quantum Hybrid KX (ADR D14) | `rustls` + `aws-lc-rs` negotiated `protocol=TLSv1_3 kx_group=X25519MLKEM768` on every outbound publish and inbound subscription, confirmed in `stratum-relay` logs and both nodes' controller logs | Pass |
| 3 | Mutual peer introduction | Administrator-signed `stratum federation peer add` binding both node DIDs succeeded on `<host-a>` and `<host-b>` (`relay=wss://<lan-ip-a>:7469`, `directions=both`, `kinds=[14]`) | Pass |
| 4 | Two-way NIP-59 delivery | `<host-b>` → `<host-a>` (`<rumor-id-1>`) and `<host-a>` → `<host-b>` (`<rumor-id-2>`) both reached `state=published`, `attempts=1`, `relay_ok=true` (NIP-20 `OK`) and committed in each recipient's SQLite inbox with cryptographically verified seal signer (`sender=<peer-did>`) | Pass |
| 5 | Operation-ID and inbox replay deduplication | Repeating `stratum federation send` with the same `--operation-id` returned the stored response without queueing a duplicate outbox row; restarting `stratum-node-1` on `<host-b>` triggered a full `REQ` replay from `stratum-relay` and produced zero duplicate inbox rows (primary key `(sender, recipient, rumor_id)`) | Pass |
| 6 | Relay outage recovery | Stopped `stratum-relay.service` on `<host-a>`, queued `<rumor-id-3>` on `<host-b>` (remained `state=queued` with retry backoff), restarted `stratum-relay.service` → automatic retry published (`state=published`, `attempts=3`, `relay_ok=true`) and `<host-a>` committed `<rumor-id-3>` to its inbox | Pass |
| 7 | Inbound rejection after trust withdrawal | Withdrew `<node-b-did>` on `<host-a>`; `<host-b>` sent `<rumor-id-4>` → `<host-a>` unwrapped the seal, authenticated `<node-b-did>`, logged `rejected inbound federation message ... reason=peer_withdrawn`, recorded `federation.message_rejected` in the hash-chained audit log, and wrote zero inbox rows | Pass |
| 8 | Outbound refusal after trust withdrawal | Withdrew `<node-a-did>` on `<host-b>` → `stratum federation send` immediately refused with `error: forbidden: peer is not trusted for outbound delivery of this kind` (exit `12`) | Pass |
| 9 | Re-introduction & live state | Re-introduced mutual trust on both nodes and delivered final two-way pings (`<rumor-id-5>`, `<rumor-id-6>`); both nodes left live, ready, and mutually federated | Pass |
| 10 | Network boundary verification | `ss -tlnp` confirmed `127.0.0.1:7460` and `127.0.0.1:7461` only on both hosts, plus `<lan-ip-a>:7469` on `<host-a>` only; zero public listeners or tunnels | Pass |

## Automated Verification

Before host deployment, the workspace passed:

- `cargo clippy --workspace --all-targets -- -D warnings` (zero warnings, `unsafe_code = "deny"`)
- `cargo test -p stratum-node-core -p stratum-signer -p stratum-store -p stratum-federation` (including pure-Rust NIP-44 v2 / NIP-59 wrap+unwrap round-trip, SQLite schema v5 migration + peer/outbox/inbox/withdrawal tests, and in-process TLS 1.3 `X25519MLKEM768` relay round-trip)
- `cargo test -p stratum-e2e --test e2e compose` (56/56 compose contract tests pass with `deploy/compose.yml` unchanged)
