# `stratum-cyber-response` (D21 sidecar package — contract scaffold)

Status: **not proceeding; parked contract scaffold** (owner decision, 2 January 2027; `D35`, VisionFlow `ADR-2028`, `cyber-response/1`). No Rust crate or OCI image is built yet.

![Animated overview of the stratum-cyber-response sidecar HUD and dual-signature containment flow.](cyber-response-hud.svg)

This directory follows Stratum [D20 and D21](../../docs/design/extensions.md): an independently built, digest-pinned sidecar plugin (`profile = "sidecar"`, `workspace = "none"`) with its own `Cargo.lock` and `deny.toml` once implementation opens, keeping Stratum core untouched on nodes that do not install it.

## Files in this scaffold

- [`manifest.json`](manifest.json) — Stratum application manifest declaring 14 tools (9 local no-net triage/forensic/sealing tools + 5 `shared_` operator-brokered federation/target tools), three scoped pod containers (`cyber-response/credentials/`, `cyber-response/snapshots/`, `cyber-response/missions/`), zero egress, zero schedule, and resource limits.
- [`probe.json`](probe.json) — Deterministic read-only probe fixture for `STRATUM_TEST_SIDECAR_DIR` (`cargo test -p stratum-e2e --test e2e external_sidecar_contract -- --ignored`).

## Security invariants

1. **No network, no workspace, no member keys.** The sidecar runs rootless with read-only rootfs and talks only to `stratum-pod-proxy` over `LeaseClient::exchange`.
2. **All network I/O stays in the operator shared broker.** `shared_board_poll`, `shared_lease_claim`, `shared_snapshot_pull`, `shared_t2_propose` and `shared_t2_status` use Stratum's `shared_` provider-broker path (`--provider-socket /run/provider/broker.sock`), giving the sidecar a local policy veto (`{"dispatch":true}`) while forwarding original signed member arguments directly to the broker.
3. **Human-signed Tier-2 containment.** Because `stratum app mcp` currently exposes all installation tools to a workspace assistant until D20 Tier-2 EdDSA skill delegation lands, `shared_t2_propose` requires a fresh out-of-band human responder signature over the RFC 8785 proposal digest, verified independently by both sidecar veto and broker.
4. **Member-private MCP binding.** Expose to a responder's workspace only through a member-private `stratum-hub` socket (`/run/member-apps/pod-<installation-id>.sock`, mode `0600`) in `STRATUM_WORKSPACE_BINDINGS_ROOT`, never on a shared node volume:

```toml
socket_dir = "/run/member-apps"
socket_mode = "600"

[[server]]
name = "pod-<installation-id>"
kind = "per_connection"
command = "/usr/local/bin/stratum"
args = ["app", "mcp", "<installation-id>", "--origin", "https://node.example.org", "--key-file", "/etc/member/stratum.nsec"]
max_connections = 4
```

## References

- Stratum design record: [D35 — Federated cyber-response sidecar](../../docs/design/cyber-response-sidecar.md)
- VisionFlow canon ADR: `VisionFlow/docs/adr/ADR-2028-federated-cyber-response-platform.md`
- Cross-estate wire contract: `VisionFlow/docs/protocol/cyber-response/README.md`
