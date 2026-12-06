# Handoff after `0.1.0-alpha.6`

What is released, what has and has not been run on a real host, and what a cold session starts with next: bringing up the multi-tenant node and building Step 4. It holds no addresses, host names, user names or key identifiers; those belong to whoever runs the deployment.

## Where things stand

| | |
|---|---|
| Release | `0.1.0-alpha.6` (`main` is one commit ahead: the setup page's viewport declaration, below): tag `v0.1.0-alpha.6`, three crates on crates.io (`stratum-node-core`, `stratum-node-config`, `stratum-node-cli`), images built from the tag with the lock in `deploy/Cargo.lock`. |
| Built and tested | Steps 1 to 3b-3, against the real binaries with a stand-in container engine. |
| Run on a real host | On a single-operator trial node (one rootless daemon for the node project, one for the tenant project): host preparation (`stratum-host.sh check`, `prepare`, `undo`), node and runner bring-up, the claim through the signed client, one `config apply`, and an in-place upgrade from `0.1.0-alpha.5` to `0.1.0-alpha.6` (`/readyz` reported the new version and build lock; a tenant `down` left the bridge empty, and the node showed the runner unreachable, then reachable after `up`). The trial found two deployment defects, both fixed in this release: the tenant manager's `user.slice` cgroup did not exist on a fresh host, and a clean runner stop left `runner.sock` in the bridge. |
| Not yet run on a real host | **Applications, jobs, backup and restore.** No application was approved, no job ran and no backup or restore was taken on a real host; those paths (and the setup page's pre-claim validation) are covered by the end-to-end tests against the real binaries with a stand-in container engine. **3b-3 workspace slots:** `stratum-host.sh add-slots` and the workspace override have only run against the stand-in; the first host with real ext4 slots is where it first runs. A host reboot has not been run either (see the open items). |
| Not built | Federation (Step 4a), sessions and skills (4b), memory and model routing (4c), and the 4d to 4f items in the [roadmap](../../README.md#roadmap). |

## Next: the multi-tenant node

0. **Choose the release to deploy.** `0.1.0-alpha.6` serves the setup page without a viewport declaration (a phone lays it out at about 980px); `main` has the one-line fix, unreleased. Either deploy `0.1.0-alpha.6` and accept that, or cut `0.1.0-alpha.7` first (bump, publish the three crates, `deploy/refresh-lock.sh`, tag, build) and use its images and archives everywhere below that says `0.1.0-alpha.6`.
1. **Read the host first, change nothing.** Find out whether the target already runs an earlier Stratum (a Step 2 node, say). If it does, the job is an upgrade, not a fresh install: read the upgrade sections of [`deploy/README.md`](../../deploy/README.md) from the step it is on, including the `keymove` step, and take a backup first (`down -v` deletes keys and state).
2. **Prepare the host** with [`deploy/host/stratum-host.sh`](../../deploy/host/README.md): `check`, `prepare --dry-run`, `prepare`, `check`. Pass the `0.1.0-alpha.6` tenant image archive to `prepare`, or item 8 reports an older archive as present. A host prepared with `0.1.0-alpha.5` needs `prepare` run again: it adds the `user.slice` drop-in and changes nothing else.
3. **Slots.** `add-slots --dry-run`, then `add-slots`, then the "After `add-slots`" steps in the host README. This is the first real run of 3b-3: record its output as the evidence E3b.36a asks for, and read [`docs/evidence/step-3/step-3b3-plan.md`](../evidence/step-3/step-3b3-plan.md) before starting.
4. **Choose the canonical origin** for the node before anyone is admitted: it is the HTTPS origin members sign URLs against, and changing it later changes every pod URL.
5. **No second member until the hardening scope has been reviewed** against the multi-tenant case. `0.1.0-alpha.5` fixed four weaknesses (the gate's signature checks and rate limits, job results, administrator requests that did not name their node, and signer stalls; see the README's "Hardened in `0.1.0-alpha.5`" table); the trial node has one member, so none of it has run with two.

## Then: Step 4a, federation

Build `stratum-federation` per the roadmap: node-to-node message exchange on the wire profile Agentbox's `nostr-pod-bridge` uses, tested with a fixture peer for outage, replay and trust withdrawal. The first two real peers are the multi-tenant node and the single-operator trial node. Before starting:

- Decide how a peer is introduced and withdrawn (the administrator's signed request names both nodes, as every administrator request now names the node it is for).
- Decide where the peer list lives (the node's configuration, so it has revisions and an audit trail) and whether it needs a schema change in `stratum-node-config`, which is a published crate.
- Nothing in `0.1.0-alpha.6` listens beyond loopback. Federation is the first thing that needs a reachable origin and TLS in front of it; decide that boundary before writing the transport.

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
