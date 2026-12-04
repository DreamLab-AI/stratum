# Step 3a review fixes: `stratum-store` and `stratum-node-core` (R07, R08, R09, R10, R26, R37, R38, R53)

Date: 4 December 2026. Scope: `crates/stratum-store` and `crates/stratum-node-core` only, in the primary checkout. Nothing is staged or committed. The findings are in [step-3a-code-review.md](../../expectations/step-3a-code-review.md), and the contract is [step-3a.md](../../expectations/step-3a.md), revision 4.

## Read first: what changed that other crates see

- **No public signature and no wire format changed.** Every change is additive or internal. `stratum-controller`, `stratum-node-cli` and `stratum-gate` compile against both crates as they stand (`cargo check --all-targets`).
- **Invitation operation fingerprints changed (R07).** `issue_invitation` now binds its operation ID to the subject and to the generation the invitation admits. It uses the member fingerprint tag that the member operations already use.
  - An `invitation.issued` operation recorded before this change (by Step 2, or by Step 3a before this fix) is now a 409 conflict if it is retried, not a replay.
  - A Step 2 cancel retried after the upgrade already behaves this way (`a_step2_operation_retried_after_the_upgrade_is_a_conflict`).
  - A resend under the same event ID is answered as before.
- **New public items, both additive:**
  - `AuditRecord::generation() -> Option<u64>` (R09).
  - Stricter behaviour of `card_names_owner` (R37, R38). Its signature is unchanged. It now refuses some unusual but valid Turtle; see R37/R38.
- **No new dependency.** No `unsafe`. The MSRV stays 1.89. Every new public item has rustdoc and a compiling example.

## Outcome

| Finding | Verdict | Test (fails before, passes after) | Mutation or evidence |
|---|---|---|---|
| R07 | Confirmed, **fixed** | `lifecycle::r07_an_invitation_operation_id_is_bound_to_its_generation` | Before: panicked with "the generation 1 operation ID for generation 2 is a conflict" (the old response came back) |
| R08 | Confirmed, **fixed** | None can fail while `DB_SCHEMA_VERSION` is 3. `e3a_23_step2_database_is_migrated` asserts that the stored version is 3. | The behaviour is identical today. The fix stops the step moving when the constant does |
| R09 | Confirmed (no reader supplied the default), **fixed** | `migration_v3::e3a_23_step2_database_is_migrated` (via `assert_step2_records_read_as_generation_one`); `audit::tests::membership_actions_are_the_reserved_membership_families` | Mutation D: accessor without the default. Fails with "invitation.issued: read as 1, left None, right Some(1)" |
| R10 | Plausible, **needs the lead** | None. No store-only change closes it (see below). | |
| R26 | Confirmed, **fixed** | `lifecycle::r26_a_measurement_beyond_the_column_still_sets_the_flag` | Before: `Database(DatabaseError { kind: OutOfRange })` |
| R37 | Confirmed, **fixed** | `profile::cards_that_hide_a_directive_or_break_the_grammar_are_refused` (case 0); `profile::valid_turtle_around_the_naming_statement_is_still_accepted` (case 1); unit test `a_comment_ends_at_cr_or_lf` | Before: all 17 hostile cards accepted; the CR-ended comment card refused |
| R38 | Confirmed, **fixed** | The same test (cases 1 to 5) | Same run |
| R53 | Confirmed (all three parts), **tests repaired** | `every_membership_record_names_the_generation`; `e3a_23_step2_database_is_migrated`; both `e3a_23_failure_*_rolls_back`; the alpha.2 `stratumd` run | Mutations A, B and C below; the binary run below |

## Per finding

### R07: invitation operation ID not bound to the generation. CONFIRMED, FIXED

- **Claim checked.** `issue_invitation` called `mutation::check` with the plain body digest before it read the generation. `mutation::record` stored no generation.
- **Test.** K is issued an invitation with operation ID `invite-k`, then:
  1. A resend before redemption is answered from the stored response.
  2. After redemption, while generation 1 holds the key, a resend is still answered from the stored response.
  3. After cancellation, the same operation ID and body is `InvitationError::OperationConflict`. No audit record is written and no invitation is created.
  4. A new operation ID issues an invitation that admits generation 2.

  Before the fix, step 3 returned the first invitation's response.
- **Fix.**
  - The member row is read first and the generation the invitation would admit is computed (1 for a new key; current + 1 for a departed key; the current generation otherwise).
  - The mutation is then bound with `bound_to_member(subject, Some(generation))` before the replay check. The bound mutation is also what gets recorded.
  - `AlreadyExpired`, `DuplicateInvitation` and `PodDataPresent` stay after the replay check, so a resend of a committed issue is still answered from the stored response.
  - Rustdoc updated.
- **Controller.** The issue route has no read-only operation pre-check that could disagree (`authenticate_mutation` checks only the event ID). The controller's invitation tests pass against this store (`cargo test -p stratum-controller --test step2 -- invit e3a_20 e3a_25 operation`: 4 passed). The one failure in that filter is `e3a_25_an_archive_resend_is_answered_before_the_work`, a 409 lease refusal from the controller's own in-progress `archive.rs` change, not from the store.

### R08: the migration writes the moving constant. CONFIRMED, FIXED

- `migrate_v2_to_v3` now calls `set_schema_version(conn, 2, 3)`, and `migrate_v1_to_v2` calls `set_schema_version(conn, 1, 2)`. Each has a comment citing the contract.
- No test can tell the old code from the new while the constant is 3, so none was invented. The existing assertion that the stored version is 3 still holds.

### R09: pre-Step-3a audit records have no generation. CONFIRMED, FIXED

- **Checked.** `decode_record` copies `detail` as stored. No non-test reader of a record's generation exists in any crate; the controller reads only `action()` (in `boot.rs`).
- **Fix: additive accessor `AuditRecord::generation()`.**
  - For a membership record the store writes, it returns the `generation` detail, or 1 when there is none.
  - It returns `None` for every other record.
  - "Membership record" is the new `action::MEMBERSHIP`: the 14 reserved `invitation.`, `member.` and `purge.` names. A caller's own action (for example the controller's `invitation.refused`, which is not a membership act) is not counted.
  - `detail()` still returns the record exactly as stored, so nothing is rewritten.
  - A unit test keeps `MEMBERSHIP` equal to the reserved names in those families.
- **Test.** In the byte-preservation test, every Step 2 membership record must have no stored `generation` and must read as `Some(1)`, and every other record reads as `None`. The fixture holds at least 6 such records.
- **Mutation D.** `None => None` in place of `None => Some(1)` fails "invitation.issued: read as 1".
- **Controller.** Nothing is needed today. Any future reader of an audit record's generation should call `generation()`, not `detail()["generation"]`.

### R10: the pod-data test is taken before the transaction. PLAUSIBLE, NEEDS THE LEAD

- **Why no store-only change closes it.** The race is a pod-server write that lands *after* the redemption commits: a provisioning call for the earlier membership that timed out locally but completes later. The reconciler acknowledges this case ("cancelled while the call was in flight").
  - Moving the filesystem probe inside the SQLite transaction does not help, because the late write can land after the commit.
  - The store holds no record of an attempt whose outcome is unknown. `last_error` is cleared on re-admission and does not tell a timeout from a definite refusal. Recording that would need a new column, which is a schema 3 change.
  - A settle window in the store would narrow the race without a schema change and without contradicting E3a.20's text, which says "without a purge", not "immediately". For example, refuse issue and redemption for a `cancelled` key while `now < cancelled_at + MIN_PURGE_GRACE`. It would mean a short wait, not a purge. I did not make it, because it changes behaviour that three tests depend on: they re-invite a cancelled key straight after cancelling. Those are this crate's `lifecycle.rs` "cancelled key … admitted without a purge" block, the controller's `e3a_purge.rs` and the end-to-end `removal.rs`. Like controller rule 3 below, it narrows the window but does not cover a pod server that stalls without bound.
- **Store side today.** Any non-`Absent` `PodData` is refused at both issue (`InvitationError::PodDataPresent`) and redemption (`RedeemError::PodDataPresent`). The controller can close the window without any store API change.
- **What the controller would need (`api/tenant.rs` redeem route and `api/members.rs` issue route):**
  1. Track a provisioning call whose outcome is unknown. That means a call that may have reached the pod server, ended by a timeout or a lost connection after sending, with no later definite answer. Track it per key in the reconciler and in the repair route. `PodError` must tell "not sent" (`Unreachable` at connect) apart from "sent, outcome unknown".
  2. While such a call is outstanding for a key, pass `PodData::Present` in both `NewInvitation::pod_data` and `Admission::pod_data`. Clear it on a definite answer, or once a purge of the key completes.
  3. This in-memory set is lost on restart, so make it restart-safe. For a `cancelled` key, also treat `now < cancelled_at + the pod client's request timeout + a margin` as outstanding. `cancelled_at` is in `Member`.
- **Choice for the lead.** Neither rule 3 nor a store settle window covers a pod server that stalls without bound (as K09 did in Step 2). The options are:
  - (a) the controller change above;
  - (b) the store settle window above. It is enforceable in the store alone; the cost is a short wait before re-inviting a cancelled key, and three tests in three crates need that wait;
  - (c) either of those, and accept the unbounded stall as a limit.
- **Effect if it happens.** The late write is a freshly provisioned, empty pod for the same key, created by the pod server and not by the tenant. The earlier membership's provisioning operation can no longer be marked on the row: `mark_provisioned` is refused with `WrongOperation`, because re-admission set a new operation ID.

### R26: a size of 2^63 or more records nothing. CONFIRMED, FIXED

- The stored `pod_bytes` is now `i64::try_from(..).unwrap_or(i64::MAX)`, as `measurement_ms` already was.
- The flag, time, duration and generation now land. The `member.quota_changed` audit record keeps the measured size in full.
- The rustdoc says the column holds 2^63 − 1 for such a size.

### R37 and R38: the profile check accepted cards that do not name the owner. CONFIRMED, FIXED

**Choice.** I wrote a strict recogniser over a closed subset of the Turtle grammar. I did not add a Turtle parser as a dependency of the published core crate.

- The only safety property needed is one-sided: "true implies the card is Turtle whose `<#me>` has `owl:sameAs <owner>`".
- A recogniser that refuses everything outside a small grammar gives exactly that. It is sound by construction: unknown input means `false`.
- A full parser would add a large dependency to a published crate, to answer a question where a false "no" only costs the owner `--replace`.
- **The change is no longer a scanner that skips what it does not understand:**
  - The whole document must parse. There is no early return at the first naming statement.
  - Every statement must be complete and end with `.`.
  - Every word must be one the grammar knows: a prefixed name with a declared prefix and no escapes, `a`, a number, `true` or `false`, a blank-node label, a language tag or datatype after a literal.
  - Blank-node lists and collections are parsed, with nesting bounded at 32 so the stack is safe.
- **Token boundaries now follow Turtle:**
  - A comment ends at CR or LF (R37).
  - Whitespace is only space, tab, CR and LF. Rust's `is_ascii_whitespace` also accepts form feed.
  - A short string refuses a raw CR as well as LF.
  - Only the escapes Turtle defines are accepted in strings.
  - `\` is refused in IRIs and prefixed names, so a `\#` or a `d` cannot move a comment boundary or disguise a DID.
  - Any `@` keyword other than `@prefix` at the start of a statement is refused, including `@BASE`.
- **Kept:** no `@base`/`BASE`; the naming triple has no brackets; no other `did:` IRI anywhere in the card.
- **Tightened:** a prefix declaration whose IRI begins with `did:` is refused even when it is the owner's own DID. Otherwise `@prefix d: <OWNER> .` with `d:x` would build `<OWNERx>`. The advisor found this at the final review; it is cases 15 and 16.
- **Also widened.** A prefixed name now counts as `owl:sameAs` when its expansion, with the prefixes declared at that point, is exactly the `owl:sameAs` IRI. Before, only the literal `owl:` prefix did. This is still sound because the comparison is on the full expanded IRI. The rustdoc says so.

**Failing first.** With only the tests changed, the unfixed check:

- accepted all 17 cards in `cards_that_hide_a_directive_or_break_the_grammar_are_refused`:
  - 0: R37's CR-ended comment hiding `@base`;
  - 1: R38's `<#me> ; owl:sameAs`;
  - 2 and 3: a final statement with no `.`;
  - 4 and 5: syntax errors after the naming triple;
  - 6: valid Turtle with `foaf:o\#` that makes a later `@base` live;
  - 7: an invalid escape that carries a short string over a line;
  - 8: a raw CR in a short string;
  - 9: a byte-order mark before `@base`;
  - 10: a form feed;
  - 11: `@BASE`;
  - 12: an unknown `@keywords`;
  - 13: a `did:` IRI;
  - 14: an undeclared prefix;
  - 15 and 16: an `@prefix` or `PREFIX` bound to the owner's own DID, used to build `d:x`. These were added at the final review and also shown accepted by the code before that tightening;
- refused case 1 of `valid_turtle_around_the_naming_statement_is_still_accepted`, a valid card whose comment ends at CR.

Case 6 at first passed against the old code for an incidental reason: the hidden text swallowed a statement boundary. I rewrote it as a valid Turtle document so that it tests the real hole.

**Still accepted.** All of these pass:

- the canonical card;
- the 7 customised cards and the 23 refusals in the existing tests;
- every doctest;
- the CLI's own fixtures (`stratum-node-cli/tests/profile.rs`), each read and found inside the subset;
- 9 new valid cards: CRLF line ends, language tags and datatypes, a trailing `;` and `;;`, blank nodes and collections in other statements, `[]` and `_:` subjects, numbers and booleans, and long strings with escapes.

**Property tests added:**

- arbitrary bytes never panic and are never accepted without the owner's IRI in them;
- Turtle-like token soup without the owner never panics and is never accepted.

**Accepted cost.** Valid but unusual Turtle is now a conflict and needs `--replace`. Examples: non-ASCII prefixed names, `%`-escapes in local names, `.5` decimals, a `<#me>` subject written as a prefixed name.

### R53: three tests that could not fail. CONFIRMED, REPAIRED

1. **E3a.1 audit test** (`every_membership_record_names_the_generation`). It now compares the full ordered list of membership records against the 13 acts the test performs, each with its action, actor, target, generation and operation ID. Every record must also decode with `generation() == Some(1)`.
   - **Mutation C:** remove `target` from the `member.activated` detail in `confirm_member`. Fails with "every membership act and its fields". The old test checked only that a `generation` key existed, so it passed under this mutation.
2. **E3a.23 rollback tests.** `assert_migration_rolls_back` now also compares every row of every table: each table read with `SELECT *` and the rows sorted. It asserts that the four members are among the rows compared.
   - **Mutation A:** an autocommit `UPDATE member SET pod_url = 'mutated'` on the connection just before the migration transaction. Both rollback tests fail only at "every table unchanged". Version, schema and audit still matched, so the old test passed.
   - **The migration success test** now compares every carried member column: invitation, operation ID, pod URL, and the reserved, provisioned, activated and cancelled times plus the last error. Before, it compared only operation ID and two times.
   - **Mutation B:** `pod_url || 'x'` in `MIGRATION_V3_COPY`. Fails with "pod URL kept". The test at `HEAD` has no pod URL assertion.
   - **Limit:** no fixture member has a `last_error`, so a mutation of that column alone cannot be caught by any fixture test.
3. **Step 2 refusal against the binary, not the library.**
   - alpha.2 was built from `git archive v0.1.0-alpha.2` in a scratch directory (no worktree, no branch), with its own target directory: `cargo build --offline --locked -p stratum-controller --bin stratumd`.
   - A copy of `tests/fixtures/step2.db` was placed as `stratum.db` (mode 0600) in an empty state directory and migrated by the current store through a throwaway program outside the repository. The result: schema 3, audit tail `19:0da4ce31c0798c34af580c7fe96846f670e9d55a1e844181a7a68f2f62b2c3e2`.
   - Then:

   ```
   $ stratumd --version
   stratumd 0.1.0-alpha.2
   $ stratumd serve --state-dir <state>
   stratumd: error: stratumd refused to start: store could not be opened: database schema version 3 is not supported (this binary supports 2)
   exit=1
   stratum.db SHA-256 before: 9323476205703d96639ef3a62041b028b0fbaf8b7e3efe740a892740c262e517
   stratum.db SHA-256 after:  9323476205703d96639ef3a62041b028b0fbaf8b7e3efe740a892740c262e517
   ```

   No other file was created in the state directory. This exercises the alpha.2 `stratumd` binary, not the container image.

Each mutation was applied from a backup copy and restored afterwards. `git diff` of the mutated files shows only the fixes above.

## Checks

Run with `CARGO_TARGET_DIR` set to this engineer's own target directory. Neither crate's tests use `STRATUM_TEST_POD_SERVER`.

```
== stratum-store
cargo fmt -p stratum-store -- --check                           clean
cargo clippy -p stratum-store --all-targets --locked -- -D warnings   Finished, no warnings
RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-store --no-deps       Finished, no warnings
cargo test -p stratum-store --no-fail-fast
  unittests            10 passed
  acceptance          123 passed
  permissions           1 passed, plus the same test once more in its child process
  doc-tests             5 passed          total 139 distinct (140 results), 0 failed
== stratum-node-core
cargo fmt -p stratum-node-core -- --check                        clean
cargo clippy -p stratum-node-core --all-targets --locked -- -D warnings  Finished, no warnings
RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-node-core --no-deps      Finished, no warnings
cargo test -p stratum-node-core --no-fail-fast
  unittests 22, admission 8, claim 8, error_traits 1, event 10, interop 1,
  member_state 5, members 5, pod_path 11, profile 14, request 39, secrets 3,
  text_forms 15, unverified 10, doc-tests 64          total 216, 0 failed
cargo check -p stratum-controller -p stratum-node-cli -p stratum-gate --all-targets --locked   Finished
```

## Needs the lead

1. **R10.** Choose (a) the controller change, (b) a store settle window for cancelled keys (`cancelled_at + MIN_PURGE_GRACE`; three tests in three crates would need a wait), or (c) accept the unbounded-stall limit as well. No store change was made.
2. **R07, behaviour to note.** An `invitation.issued` operation recorded before this change is a conflict if retried after it, as Step 2 member operations already are after the upgrade.
3. **R37/R38, behaviour to note.** `profile init` now reports a conflict, and needs `--replace`, for valid but unusual Turtle outside the subset listed above.
