# Handoff after `0.1.0-alpha.6`

Both post-alpha.6 host trials have now passed on `main`:

1. **Step 4b Slice 1 — Local interactive workspace (`stratum attach`):** Verified on both a multi-user host (8 × 10 GiB slots) and a single-user host (1 × 10 GiB slot on dedicated storage). Covers authenticated PTY attach through the gate to a private `tmux` server inside a hardened `workspace/1` container, detach/reconnect persistence across panes and live processes, cross-member isolation, and immediate suspension teardown and refusal. See [interactive workspace trial](../../evidence/step-4/step-4b-slice1-host-trial.md).
2. **Step 4a — Two-node LAN federation (`stratum federation`):** Verified between the single-user and multi-user hosts over a LAN-only TLS 1.3 (`rustls` + `aws-lc-rs`, `X25519MLKEM768`) Nostr relay (`stratum-relay` + `deploy/compose.federation.yml`) with loopback-only admin APIs and gates (no public ingress / no Cloudflare). Covers administrator-signed peer introductions binding both node DIDs, SQLite schema v5 peer/outbox/inbox + hash-chained audit records, NIP-44 v2 + NIP-59 gift-wrapping strictly inside `stratum-signer`, two-way NIP-20 `OK` delivery, operation-ID and inbox replay deduplication, relay outage recovery, and inbound/outbound enforcement on trust withdrawal. See [LAN federation trial](../../evidence/step-4/step-4a-lan-federation-trial.md).

Next up: Step 4b Slice 2 (instructions and skills layers), Step 4c (per-member memory sidecar and model routing), and an optional `0.1.0-alpha.7` crate publish + `deploy/refresh-lock.sh` lock refresh.

## Release and host evidence

- The tag and the three published crates (`stratum-node-core`, `stratum-node-config`, `stratum-node-cli`) are at alpha.6. Two fixes on `main` await release: the setup page’s mobile viewport and the host installer’s ext4 allocation fix. For new slots on btrfs, use the installer from `94ce9b6` or later with the alpha.6 images.
- The single-operator upgrade trial verified claim, configuration, runner restart and the alpha.5 to alpha.6 upgrade. Separate host trials covered [membership, backup and restore](../../evidence/step-3/host-trial.md) and [jobs on two rootless daemons](../../evidence/step-3/step-3b2-host-trial.md). The latter report identifies the timed withdrawal probe and installation-restore scenario omitted from that trial.
- The [workspace trial](../../evidence/step-3/step-3b3-host-trial.md) passed E3b.36a and E3b.37a with three 1 GiB slots, including per-member mounts, disk exhaustion, quarantine after restore and wipe. The main node subsequently passed the installer checks with eight 10 GiB slots. Review the alpha.5 hardening scope before admitting another operational member.

## Pick up here: local interactive workspace (Step 4b)

The operator wants to work from the host terminal in persistent tmux panes inside their own Stratum workspace, as they do in Agentbox. Alpha.6 has batch jobs and workspace storage. The member CLI, runner and workspace worker still need the interactive attach path described in the [session design](../agent-runtime.md#direct-tmux-attach-and-session-plane).

Start with one admitted trial member on the single-operator deployment. Check local readiness and the member’s workspace allocation before changing the deployment. Use the member identity for the workflow. Keep the administrator API on loopback and public ingress disabled.

The first slice is complete when these checks pass on the trial host:

1. From a host terminal the member runs `stratum attach`. It authenticates the member and starts or resumes a private tmux server inside that member’s workspace worker. The shell opens in the member’s mounted `/workspace`.
2. In one pane the member creates a file and starts a long-running command. They open a second pane, detach, and reconnect from a fresh terminal. Both panes, the file and the original process are still there.
3. A different member cannot attach to that workspace or read its panes. Suspending its owner closes the live attachment, stops the workspace worker and refuses reattachment. After resumption the member can open a fresh session and read the saved file.

Record the host-side invocation and observed results so the operator can repeat the workflow. The shell and tmux must run inside the tenant boundary. A host tmux session running the CLI is useful for administration but does not exercise this feature.

## Final deployment test: LAN federation (Step 4a)

After the local workflows, exercise the federation transport against a fixture peer, then run the two-node LAN test with a TLS relay trusted by both peers. Cover delivery, outage, replay and trust withdrawal. Live Agentbox exchange has separate upstream dependencies.

Two design proposals still need a decision: use administrator-signed peer introduction and withdrawal requests that bind both node identities, and keep peer agreements and their audit history in SQLite with global federation settings in node configuration.

An optional alpha.7 can ship the two pending fixes independently of federation. Use the existing release process and refresh the deployment lock and CLI checksum after publishing.

## Open items

| Item | Where | Notes |
|---|---|---|
| Killed runner leaves `runner.sock` | `deploy/host/README.md`, "Order" step 6 | A clean stop removes it; a kill does not, and `undo` refuses the non-empty bridge by design. Remove the one socket by hand once the tenant project is down. Making `undo` remove a lone dead socket is an option, not done. |
| Setup page viewport (fixed on `main`, unreleased) | `crates/stratum-controller/src/api/setup.rs` | `0.1.0-alpha.6` ships the page without `<meta name="viewport">`, so a phone lays it out at about 980px and shrinks it; the narrow-width wrapping only applies once the declaration is there. Found by testing at a mobile viewport on the running node. Ships with the next release. |
| Setup page, pre-claim validation path | acceptance tests only | Once a node is claimed every preview is refused with 401, so the page's field-error handling cannot be exercised in a browser against a claimed node. It is covered by string-matching tests in `crates/stratum-controller/tests/acceptance/setup_page.rs`; a throwaway unclaimed node would test it properly. |
| Loaded-host flake in the end-to-end suite | `crates/stratum-e2e` | At a load average near 50 a few `step3b2_*` tests fail because a signed `application add` is answered `unauthorized` (client exit 11). Run alone the suite passes (146 passed, 0 failed). Not diagnosed; a signed-request freshness window is the first thing to check. |
| Dependency on a pinned pod server | test setup | The tests need `STRATUM_TEST_POD_SERVER` pointing at a built `solid-pod-rs-server` (0.5.0-alpha.26). |
| `shellcheck` | `deploy/host/stratum-host.sh` | Not run in CI or on the trial host; only `bash -n`. Worth adding. |
| Reboot is simulated, not tested | `deploy/host/README.md`, item 5 | The `user.slice` drop-in was proved by restarting the tenant user manager (negative control included), not by rebooting a host. |

## Rules that carry over

- Edit the repository on one machine and build images on the target host from an export of the tag: bind paths in a container started from another container resolve against the host.
- Publish the three crates before building images: the image build takes them from crates.io pinned by `deploy/Cargo.lock`, and `deploy/refresh-lock.sh` regenerates the lock and the client checksum after publishing.
- Consult the review ledgers in `docs/expectations/` before changing anything Step 3b-3 touched.
