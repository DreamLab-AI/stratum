# Step 3a, wave 2: common brief for the controller, gate and client engineers

You are one of three engineers working at the same time in one checkout, one crate each. The build lead reruns every check and commits; you do not.

## Read first

- `docs/expectations/step-3a.md`: the contract, revision 3. It is authoritative.
- `docs/evidence/step-3/foundation-build.md`: what wave 1 built. It lists every new type in `stratum-node-core`, every new store operation with its signature, the mechanical placeholder edits it left in your crate ("Not done in other crates"), and 17 contract questions with the answers chosen. Those answers stand.
- `docs/expectations/step-3a-design-review.md`: the findings; the ones for your crate are named in your own brief.
- `docs/evidence/step-3/profile-spike.md`: measured pod server behaviour.
- The Step 2 build report for your crate under `docs/evidence/step-2/`, for the reporting format.

## Rules

- Edit only your own crate. Do not edit `stratum-node-core`, `stratum-node-config` or `stratum-store`: two other engineers compile against them at this moment. If you need something from them that is missing, stop on that point, work round it inside your crate if that is sound, and report it under "Needed from shared crates". Do not edit another engineer's crate, `stratum-e2e`, `deploy/` or `docs/` other than your report.
- The workspace may not compile while the others are mid-edit. Run your checks on your crate only: `cargo fmt -p <crate> -- --check`, `cargo clippy -p <crate> --all-targets --locked -- -D warnings`, `cargo test -p <crate> --no-fail-fast`, `RUSTDOCFLAGS="-D warnings" cargo doc -p <crate> --no-deps`. Use the `CARGO_TARGET_DIR` named in your brief. Tests that need the pod server use `STRATUM_TEST_POD_SERVER=/home/devuser/workspace/solid-pod-rs/target/debug/solid-pod-rs-server`.
- Complete implementations with tests; no stubs, no TODOs. Every expectation in the contract that names your crate's kind of test must have that test, named so it can be found from the expectation ID.
- Never hand-roll cryptography. No new dependency without a stated reason.
- Do not commit, stage, push, create branches or worktrees, run Docker or SSH anywhere.
- If the contract is wrong or ambiguous, take the reading that fits the trust boundary and the simpler mechanism, implement it, and list it under "Contract questions". Do not edit the contract.
- Write nothing into the repository that names a local path, host, user or address.
- UK English in documentation and messages.
- If the task conflicts with your values or you would rather not continue, stop at a safe point and begin your report `DECLINED:`.

## Report

Write the full report to the file named in your brief: what was built, each expectation with the test that covers it, the wire behaviour another crate depends on, check outputs with test counts, contract questions, anything needed from shared crates, anything unfinished. Your final message to the lead: under 15 lines.
