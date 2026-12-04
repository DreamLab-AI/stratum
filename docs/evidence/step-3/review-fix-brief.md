# Step 3a: common brief for the code review fixes

Four engineers work at the same time in one checkout, each on their own crates. The build lead reruns every check and commits; you do not.

## Read first

- `docs/expectations/step-3a-code-review.md`: the review. Your findings are named in your own brief. Read each finding's detail section, not just the table row.
- `docs/expectations/step-3a.md`: the contract, revision 4. It is authoritative.
- The Step 3a build report for your crate under `docs/evidence/step-3/`.
- `docs/evidence/step-2/review-fixes-gate.md` for the reporting format used last time.

## How to treat a finding

A finding is a hypothesis. For each one: read the cited code, decide whether it is real, and then either fix it with a test that fails before the fix and passes after, or reject it with the reason and the evidence. For a finding about a test that cannot fail, repair the test and show it failing against a deliberate mutation of the code, then restore the code. Where a fix would change the contract, or the right answer is to accept a limit, do not edit the contract: implement the safer behaviour if there is one, and report it under "Needs the lead".

## Rules

- Edit only the crates named in your brief. If a fix needs a change in another engineer's crate, do not make it: report it under "Needs the lead" with the exact change.
- Do not change a public function signature or a wire format that another crate uses without saying so first in your report's opening lines; prefer additive changes.
- The workspace may not compile while others are mid-edit. Run checks on your crates only: `cargo fmt -p <crate> -- --check`, `cargo clippy -p <crate> --all-targets --locked -- -D warnings`, `cargo test -p <crate> --no-fail-fast`, `RUSTDOCFLAGS="-D warnings" cargo doc -p <crate> --no-deps`, with the `CARGO_TARGET_DIR` named in your brief and `STRATUM_TEST_POD_SERVER` set to a built `solid-pod-rs-server`.
- Complete fixes; no stubs. Never hand-roll cryptography. No new dependency without a stated reason.
- Do not commit, stage, push, create branches or worktrees, run Docker or SSH anywhere. A worktree named `stratum-3b1-signer` belongs to another engineer: leave it alone.
- Write nothing into the repository that names a local path, host, user or address. UK English.
- If the task conflicts with your values or you would rather not continue, stop at a safe point and begin your report `DECLINED:`.

## Report

Write the report file named in your brief: one row per finding (fixed, rejected or needs the lead) with the test that covers it and, for repaired tests, the mutation that made it fail; check outputs with test counts; anything changed that another crate depends on. Final message to the lead: under 12 lines.
