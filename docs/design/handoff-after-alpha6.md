# Handoff after `0.1.0-alpha.6`

The target node runs `0.1.0-alpha.6` on loopback. Steps 1 through 3b-3 have shipped. The next trial is a local member working inside a Stratum container on the single-operator host. Run the two-node LAN federation test last. This trial order supersedes the earlier federation-first sequence.

## Release and host evidence

- The tag and the three published crates (`stratum-node-core`, `stratum-node-config`, `stratum-node-cli`) are at alpha.6. Two fixes on `main` await release: the setup page’s mobile viewport and the host installer’s ext4 allocation fix. For new slots on btrfs, use the installer from `94ce9b6` or later with the alpha.6 images.
- The single-operator upgrade trial verified claim, configuration, runner restart and the alpha.5 to alpha.6 upgrade. Separate host trials covered [membership, backup and restore](../evidence/step-3/host-trial.md) and [jobs on two rootless daemons](../evidence/step-3/step-3b2-host-trial.md). The latter report identifies the timed withdrawal probe and installation-restore scenario omitted from that trial.
- The [workspace trial](../evidence/step-3/step-3b3-host-trial.md) passed E3b.36a and E3b.37a with three 1 GiB slots, including per-member mounts, disk exhaustion, quarantine after restore and wipe. The main node subsequently passed the installer checks with eight 10 GiB slots. Review the alpha.5 hardening scope before admitting another operational member.

## Pick up here: local interactive workspace (Step 4b)

The operator wants to work from the host terminal in persistent tmux panes inside their own Stratum workspace, as they do in Agentbox. Alpha.6 has batch jobs and workspace storage. The member CLI, runner and workspace worker still need the interactive attach path described in the [session design](agent-runtime.md#direct-tmux-attach-and-session-plane).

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
