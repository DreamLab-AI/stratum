# Step 3b-3: common brief for every engineer

You are one of several engineers working at the same time in one checkout. The build lead reruns every check and commits; you do not.

## Read first

- `docs/evidence/step-3/step-3b3-plan.md`: the build plan. It fixes every interface. **§11 overrides the sections it names.** Your own brief names your part.
- `docs/expectations/step-3b.md`: the contract. Where the plan and the contract differ, the plan's §4.1 and §11 stand; the lead updates the contract.
- `docs/evidence/step-3/step-3b2-plan.md` §9 and the plan's §10: rules for one shared checkout.

## Rules

- Edit only the files your brief gives you. If you need a change in a file you do not own, work round it inside your own files if that is sound, and report it under "Needed from others". Do not edit `Cargo.toml` or `Cargo.lock` unless your brief says so.
- The workspace may not compile while others are mid-edit. Check your own crates only, with the `CARGO_TARGET_DIR` named in your brief: `cargo fmt -p <crate> -- --check`, `cargo clippy -p <crate> --all-targets --locked -- -D warnings`, `cargo test -p <crate> --locked --no-fail-fast`, `RUSTDOCFLAGS="-D warnings" cargo doc -p <crate> --no-deps --locked`. Tests that need the pod server use `STRATUM_TEST_POD_SERVER=/home/devuser/workspace/solid-pod-rs/target/debug/solid-pod-rs-server`.
- Lints that fail under `-D warnings`: `missing_docs`, `missing_debug_implementations`, `exhaustive_enums` (use `#[non_exhaustive]`), `unreachable_pub`, `unwrap_used`, `print_stdout`, `as_conversions`. `unsafe_code` is denied.
- Complete implementations with tests; no stubs, no TODOs (wave 0's named "not built" refusals excepted). Name each test after its expectation (`e3b_28_…`, `e3b_29_…`), using the names in the plan's §7.
- Published crates (`stratum-node-core`, `stratum-node-config`, `stratum-node-cli`): every new public item has rustdoc with a compiling example.
- Never hand-roll cryptography. No new dependency.
- Do not commit, stage, stash, push, create branches or worktrees, run Docker or SSH anywhere.
- If the plan is wrong or ambiguous, take the reading that fits the trust boundary and the simpler mechanism, implement it, and list it under "Plan questions". Do not edit the plan or the contract.
- Write nothing into the repository that names a local path, host, user or address. No test walks, wipes or chmods anything outside its own temporary directory.
- UK English in documentation and messages.
- If the task conflicts with your values or you would rather not continue, stop at a safe point and begin your report `DECLINED:`.

## Report

Write the full report to the file named in your brief. It opens with "What other crates see" (every signature or wire behaviour another engineer depends on, as built), then each expectation with its tests, check outputs with test counts, plan questions, needed from others, anything unfinished. Your final message to the lead: under 15 lines.
