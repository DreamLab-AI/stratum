# stratum-node-config and stratum-node-core: review fixes, round 3

This answers the round-3 review, `docs/reviews/step-1-code-review-round-3.md`, for the two published library crates. It covers:

- C-B1, C-C1, D1 and D2, the checker-confirmed findings for these crates;
- Part C.3 and Part D as a whole.

**What was edited.** Only `crates/stratum-node-config` and `crates/stratum-node-core`.

**What was not done.** Nothing was committed, pushed or published, and no worktree was created. No dependency was added. Formatting used `cargo fmt -p <crate>` only.

**Files:**

- **Modified, config crate:** `Cargo.toml`, `src/edit.rs`, `src/error.rs`, `src/lib.rs`, `src/rules.rs`, `src/schema.rs`, `tests/list_edit_properties.rs`.
- **Modified, core crate:** `Cargo.toml`.
- **New:** `crates/stratum-node-config/tests/review_fixes_3.rs` and `crates/stratum-node-core/tests/error_traits.rs`.
- **Proptest regressions file:** `tests/list_edit_properties.proptest-regressions` is unchanged. The deliberate pre-fix run wrote a seed into it, and that seed was restored from a backup, so `git diff` shows no change.

## Summary

| Finding | Result | Regression test failed before the fix? |
|---|---|---|
| D2 (release blocker) | `ValidationError` and `ValidationErrors` are now `#[non_exhaustive]`. The E1.17 audit of both crates (§1) found nothing else failing. | No test is possible. Both structs already had only private fields, so the attribute cannot be observed from outside the crate. |
| C-B1 (release blocker) | New public `MAX_BACKUP_RECIPIENTS = 32`. Validation refuses longer lists with `must hold at most 32 recipients, found N`. The schema description says "The list holds at most 32 entries." | Yes. The 33-recipient, count-first, preview and description tests failed. The 32-recipient boundary test passed before and after, as it should. |
| C-C1 | Wider than reported. **Every** edit, scalar edits included, turned a CRLF document entirely into LF. Fixed for all edits, not only lists. The rule for mixed documents is documented. | Yes. 12 of the 13 CRLF tests failed; the 13th, the verbatim no-op, documents existing behaviour. The CRLF case added to the property generator also failed against the unfixed code. |
| D1 | `include` allowlists in both manifests. The packages ship sources, README, licence, the integration tests and the data they read, and no proptest regressions file. The tests pass from the unpacked packages. | Not applicable (packaging). Shown with `cargo package --list` and a test run from the unpacked packages. |

## 1. D2 and the E1.17 audit

`crates/stratum-node-config/src/error.rs` now has `#[non_exhaustive]` on `pub struct ValidationError` and on `pub struct ValidationErrors`.

**No regression test.** Both types already had only private fields and `pub(crate)` constructors. Code outside the crate could not build them or match them exhaustively before the change and still cannot. The attribute therefore has no effect a test could observe. It records the E1.17 rule, and it lets the crate add a public field later without a breaking change.

### Audit method

1. **Public items.** I listed every public item in both crates with a grep of `pub enum`, `pub struct`, public fields, `pub const`, `pub type` and `pub trait`, and read each one's attributes.
2. **Dependency types in public signatures.** I grepped the rendered rustdoc (`target/doc/stratum_node_{core,config}`) for `toml_edit`, `k256`, `bech32::`, `sha2::`, `similar::`, `serde_json::`, `base64::`, `hex::`, `zeroize::` and `http::`.
   - **Config crate:** no hits.
   - **Core crate:** one hit, the crate-level prose in `lib.rs:30`, which names the crypto crates it uses. No hit is in a signature.
   - The rendered docs hold no links into any dependency crate's documentation.
3. **`Deserialize` implementations.** I read every custom `Deserialize` and checked that it runs the same check as the validated constructor:
   - `DidNostr` calls `parse`.
   - The id macro, used by `EventId`, `Sha256Digest` and `ChallengeId`, calls `parse`.
   - `OperationId` calls `TryFrom<String>`, which runs `validate`.
   - `SignedEvent` calls `from_raw`, which does the full verification, as `from_json` does.

### Audit result

Verdicts:

- **pass**: meets E1.17.
- **pass (n/a)**: the item carries no invariant, so the private-field rule does not apply.
- **fixed**: failed E1.17 and is fixed in this round.

**stratum-node-core**

| Item | Kind | Verdict |
|---|---|---|
| `DidNostr` | struct, private `[u8; 32]` | pass. Validated `parse` and `from_public_key`; `Deserialize` goes through `parse`. |
| `EventId`, `Sha256Digest`, `ChallengeId` | structs, private bytes | pass. `Deserialize` goes through `parse` (lowercase hex of the exact length). |
| `Revision`, `UnixTime` | structs, private `u64`, derived transparent `Deserialize` | pass (n/a). Every `u64` is a valid value, so there is no invariant to protect. |
| `OperationId` | struct, private `String` | pass. `FromStr`, `TryFrom<String>` and `Deserialize` all run `validate`. |
| `UnsignedEvent` | struct, private fields | pass. |
| `SignedEvent` | struct, private fields | pass. `Deserialize` verifies the ID and signature exactly as `from_json` does. |
| `NostrSecretKey` | struct, private | pass. Re-read this round. It derives nothing. `compile_fail` doctests (`secret.rs:43-51`) prove it has no `Clone` and no `Serialize`. `Debug` is hand-written and redacting (`secret.rs:200`). The key is a `k256` `SigningKey`, which zeroises on drop, and the byte buffers are `Zeroizing`. |
| `ClaimBody` | struct, private bytes | pass. No serde implementations, on purpose; built through `new` or `parse`. |
| `ClaimFields` | struct, **public fields** | pass (n/a). Each field is already a validated type and there is no cross-field invariant. `ClaimBody::new` takes it as plain input. Not made `non_exhaustive`, which would break struct-literal construction in the controller and the CLI. |
| `ExpectedRequest<'a>` | struct, **public fields** | pass (n/a). A parameter bundle (method, URL, body) with no invariant. Same reasoning as `ClaimFields`. |
| `RequestPolicy` | struct, private fields | pass. Validated setter (`with_max_clock_skew` cannot widen past 60 s). |
| `VerifiedRequest` | struct, private fields | pass. |
| `ParseEventError`, `ParseIdError`, `ParseClaimError`, `CheckClaimError`, `ParseDidError`, `ParseKeyError`, `SignError`, `VerifyRequestError`, `RequestPolicyError` | error enums | pass. All `#[non_exhaustive]` and `thiserror`. New test `tests/error_traits.rs` checks at compile time that each is `Error + Send + Sync + 'static`. |
| `REQUEST_PROFILE_VERSION`, `OPERATION_ID_MAX_LEN`, `CLAIM_BODY_VERSION`, `HTTP_AUTH_KIND` | consts | pass. |
| Public signatures | — | pass. No `k256`, `sha2`, `bech32`, `base64`, `hex`, `serde_json` or `zeroize` type appears. |

**stratum-node-config**

| Item | Kind | Verdict |
|---|---|---|
| `ValidationError` | error struct, private fields | **fixed**: `#[non_exhaustive]` added. |
| `ValidationErrors` | error struct, private non-empty `Vec` | **fixed**: `#[non_exhaustive]` added. |
| `PreviewError` | error enum | pass. Already `#[non_exhaustive]`. `public_errors_are_send_sync_static` in `tests/review_fixes_3.rs` checks that it and both error structs are `Error + Send + Sync + 'static`. |
| `ValidationErrorKind` | enum | pass. Already `#[non_exhaustive]`. |
| `ApplyClass`, `ValueType`, `Value` | enums | pass. Already `#[non_exhaustive]`. `Value`'s derived untagged `Deserialize` carries no invariant: any value is representable, and types are checked against the schema. |
| `Change` | struct, private fields, derived `Deserialize` | pass (n/a). It holds no invariant: the path is checked by `preview`, which the type's docs state. |
| `FieldChange`, `Preview`, `ConfigDocument`, `Config`, `SecretRef`, `PublicConfig`, `PublicIter`, `PublicHash`, `FieldDescriptor`, `Schema`, `Fields` | structs, private fields | pass. None implements `Deserialize`; each is built only by the crate. |
| `SCHEMA_VERSION`, `MAX_DOCUMENT_BYTES`, `PUBLIC_HASH_VERSION`, `REDACTED`, **`MAX_BACKUP_RECIPIENTS`** (new) | consts | pass. All documented; the new constant has a compiling example. |
| Public signatures | — | pass. No `toml_edit`, `similar`, `sha2` or `bech32` type appears. `recipient.rs`'s `impl bech32::Checksum` is on a private type in a private module. |

E1.17's other items, checked by the gates in §5:

- `rust-version` is declared through the workspace.
- `cargo doc` runs with `-D warnings` and is clean.
- Doctests pass.
- `cargo package` builds each crate outside the workspace.
- Every public item has a doc comment, which the workspace's `missing_docs` lint enforces.

`cargo public-api` was not run: `cargo public-api --version` answers `error: no such command: \`public-api\``, and the brief allows no new tools. The rendered-doc grep above stands in for it.

## 2. C-B1: recipient count

**Changes:**

- **`src/schema.rs`:** new `pub const MAX_BACKUP_RECIPIENTS: usize = 32`.
  - Its docs say why the limit exists and cross-reference the field description.
  - Its example compiles and runs as a doctest.
  - The constant is re-exported from `lib.rs` and named in the crate docs' paragraph on recipients.
- **`src/rules.rs`:** `age_recipients` checks the count **before** checking entries.
  - A too-long list reports `must hold at most 32 recipients, found 33` at `backup.age_recipients`, with kind `InvalidValue`.
  - The administrator learns of the limit first, and validation does not walk thousands of entries.
- **The field description** now includes "The list holds at most 32 entries."
  - `stratum config schema`, the setup page and `GET /api/v1/config/schema` all serialise this description, so all three show the limit.
  - The `concat!` macro cannot take a `const`, so the number is written in the text literally. The test `c_b1_schema_description_states_the_limit` builds `"at most {MAX_BACKUP_RECIPIENTS} entries"` from the constant and checks both the descriptor and the serialised schema.
- **No `max_items` in `ValueType::StringList`.** That would change the serialised schema shape (`{"kind":"string_list"}`) that the setup page reads.

**Tests** (`tests/review_fixes_3.rs`):

- `c_b1_limit_is_thirty_two`
- `c_b1_exactly_the_limit_is_accepted` (32 copies of a real PQ recipient; the 33-copy document is about 65 KB, under the 256 KiB cap)
- `c_b1_one_over_the_limit_is_refused_naming_the_limit` (33)
- `c_b1_the_count_is_checked_before_the_entries`
- `c_b1_preview_reports_the_limit` (32 valid, 33 invalid, through `preview`)
- `c_b1_schema_description_states_the_limit`

**Pre-fix run.** The constant had been added but validation was unchanged. The 33-recipient, count-first, preview and description tests failed; the 32-recipient test passed.

**For the lead (outside my crates):**

- **The two 32s are tied only by documentation.** The config crate cannot depend on the unpublished signer. I suggest a one-line assertion in the signer or the controller: `const _: () = assert!(stratum_node_config::MAX_BACKUP_RECIPIENTS == MAX_BACKUP_RECIPIENTS);`.
- **Stored oversized revisions.** A revision with more than 32 recipients now fails `ConfigDocument::parse`. Before this change it was accepted. Pre-release, so probably none exist. The review's "define handling for existing oversized configurations" and "preflight export before staging" are controller decisions.

## 3. C-C1: line endings

**The defect was wider than reported.** I probed the unfixed code with a CRLF document:

- **All output was LF.** Every edit came out with **every** line break as LF: a scalar `node.name` change, an appended `[limits]` table and each list edit.
- **The cause** is in `toml_edit`. It writes `\n` after every key, table header and decoration (`writeln!` in its `encode.rs`), whatever the source used, so the round trip dropped every `\r`.
- **The visible effect.** For a one-field edit of a CRLF file, `Preview::diff` marked every line as changed. The pre-fix output of `c_c1_crlf_diff_shows_only_the_edited_line` shows 12 removed lines where 1 was expected.
- **Not mixed endings.** The output did not have the mixed endings the reviewer described: the CRLF lines were lost too.
- **What a fix at the reported sites would have done.** Patching `edit.rs:589/633/685` alone would have left every test failing.

**The fix** is in `src/edit.rs`. A private `LineEnding` is applied once in `preview` to the text `toml_edit` writes, before the size check (CRLF adds bytes), the diff and the reparse:

- `LineEnding::of(base)`: **CRLF when the first line break of the base is CRLF, LF otherwise**, including a base with no line break.
- `apply`: folds `\r\n` to `\n`, then expands to `\r\n` for CRLF. The fold catches CRLF that `toml_edit` keeps inside the raw text of a multi-line string.

**Why the conversion is safe:**

- In valid TOML a carriage return can only appear as part of a CRLF line break. A lone CR in a comment or a basic string is a syntax error.
- No string field's rule accepts a line break inside a value. `node.name`, the paths and the secret reference refuse control characters or whitespace; origins and recipients have structural rules.
- So converting line endings cannot change a valid document's values.
- An LF base is unaffected: the output already has no `\r`, and `apply` returns it unchanged.

**Mixed documents.** The rule is documented in the new "Line endings" section of `preview`'s docs, and `Preview::text`'s docs carry the caveat:

- When an edit takes effect, the whole edited document is written with the ending of the base's first line break.
- This is the one case where unedited lines change. Restoring each line's own ending would need a line diff against the base. Uniform output is simpler, and `toml_edit` already normalises.
- When no change takes effect, the base is returned verbatim, mixed endings included. This is unchanged.

**Tests** (`tests/review_fixes_3.rs`). Every list case compares the exact expected text for the LF base and for its CRLF form, so each also checks that an LF base gains no `\r`.

- **List edits:**
  - `c_c1_insert_keeps_crlf`
  - `c_c1_append_keeps_crlf`
  - `c_c1_delete_keeps_crlf`
  - `c_c1_reorder_keeps_crlf`
  - `c_c1_clear_keeps_crlf`
- **Fill from empty**, three variants:
  - `c_c1_fill_from_empty_multiline_keeps_crlf` (`[\r\n]`)
  - `c_c1_fill_from_empty_single_line_keeps_crlf` (`[]`)
  - `c_c1_fill_an_absent_list_keeps_crlf` (missing key and table)
- **Other edits:**
  - `c_c1_scalar_edit_and_appended_table_keep_crlf`
  - `c_c1_crlf_diff_shows_only_the_edited_line`
  - `c_c1_crlf_document_stays_valid_and_parses_back` (real recipients)
- **Rule and no-op cases:**
  - `c_c1_mixed_document_takes_the_first_line_break` (both directions)
  - `c_c1_unchanged_crlf_document_is_returned_verbatim`

**Pre-fix run:** 16 of the file's 19 tests failed: 4 C-B1 tests and 12 of the 13 C-C1 tests. The three that passed were:

- `c_b1_limit_is_thirty_two`;
- the 32-recipient boundary test;
- the verbatim no-op test, which documents existing behaviour.

**Property test** (`tests/list_edit_properties.rs`):

- **Generator.** `GenArray` gained an `endings` field (`Lf` or `CrLf`, half the cases each). A CRLF case writes the whole document with CRLF.
- **Check.** The new `check_with_endings` asserts that every line break of each result has the base's ending, or that an LF result has no `\r`. It then runs the existing ownership checks on the LF form.
- **Against the unfixed code:** run with `preview` temporarily reverted to `doc.to_string()`, it failed (`minimal failing input: (g, first, second) = (…`).
- **Against the fix:** passes all 2048 cases.
- **The regressions file.** The pre-fix run wrote a seed into `list_edit_properties.proptest-regressions`. I restored the file from a backup taken before the run, so it is unchanged in git.
- **Its seeds no longer replay their recorded cases.** Its two seeds come from the round-2 work (shrunk `GenArray` cases of comment ownership across two edits). Adding a field to the generator tuple changes what the random generator produces from a seed, so those seeds now replay different inputs. C2.1 to C2.5 stay covered by the deterministic tests in `tests/review_fixes.rs`, and the file is excluded from the packages anyway. Regenerating the seeds was not worth a deliberate failure.

## 4. D1: package contents

Both manifests now carry an explicit `include`. Anchored paths keep it inside the crate directory.

| | `stratum-node-core` | `stratum-node-config` |
|---|---|---|
| `include` | `/Cargo.toml`, `/README.md`, `/LICENSE`, `/src/**/*.rs`, `/tests/**/*.rs`, `/tests/fixtures/**`, `/tests/vectors/**` | `/Cargo.toml`, `/README.md`, `/LICENSE`, `/src/**/*.rs`, `/tests/**/*.rs`, `/tests/data/**` |

**Why the fixtures and vectors ship.** The review suggested an allowlist without tests, but the brief asks for the tests that work from an unpacked package:

- `stratum-node-core/src/schnorr.rs` has a unit test that `include_str!`s `tests/vectors/bip340-test-vectors.csv`, the published BIP-340 vectors (E1.7).
- `tests/interop.rs` reads `tests/fixtures/solid-pod-rs-nip98.json`.
- The config tests read `tests/data/age-pq-recipients.txt` through `tests/common/mod.rs`.
- Without these files, `cargo test` from the published crate would not compile.
- They total about 25 KB, and each fixture directory ships its provenance README.

**What is excluded:**

- `*.proptest-regressions`. Proptest simply starts without seeds when the file is absent.
- Anything outside the crate directory. No source, test or `include_str!` in either crate reaches outside it: the only `../` paths are `src/lib.rs` → `README.md` (both crates), `stratum-node-core/src/schnorr.rs` → `tests/vectors/bip340-test-vectors.csv`, and the config crate's `tests/common` → `tests/data`.

**`cargo package --list`:**

```
stratum-node-core (26 entries)
.cargo_vcs_info.json  Cargo.lock  Cargo.toml  Cargo.toml.orig  LICENSE  README.md
src/{claim,did,encoding,event,id,lib,request,schnorr,secret}.rs
tests/{claim,error_traits,event,interop,request,secrets,text_forms}.rs
tests/fixtures/README.md  tests/fixtures/solid-pod-rs-nip98.json
tests/vectors/README.md   tests/vectors/bip340-test-vectors.csv

stratum-node-config (28 entries)
.cargo_vcs_info.json  Cargo.lock  Cargo.toml  Cargo.toml.orig  LICENSE  README.md
src/{config,document,edit,error,lib,public,recipient,rules,schema,seed,value}.rs
tests/common/mod.rs  tests/data/age-pq-recipients.txt
tests/{list_edit_properties,preview,properties,public_hash,review_fixes,review_fixes_3,schema,size_limit,validation}.rs
```

No `.proptest-regressions` file is listed. `Cargo.lock` and `.cargo_vcs_info.json` are added by cargo itself.

## 5. Gates

Every gate was run from the workspace root and its output read. Throwaway target directories and logs are in the session scratchpad.

| Gate | stratum-node-core | stratum-node-config |
|---|---|---|
| `cargo fmt -p <crate> -- --check` | exit 0 | exit 0 |
| `cargo clippy -p <crate> --all-targets -- -D warnings` | exit 0, no diagnostics | exit 0, no diagnostics |
| `cargo test -p <crate>` | exit 0: 105 passed, 0 failed (9 result lines: unit, integration and doc) | exit 0: 154 passed, 0 failed (11 result lines) |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p <crate> --no-deps` | exit 0, 0 warnings | exit 0, 0 warnings |

**`cargo package -p stratum-node-core -p stratum-node-config --allow-dirty`** (with `CARGO_TARGET_DIR` in the scratchpad) exited 0:

- `Packaged 28 files, 280.3KiB (80.1KiB compressed)` (config) and `Packaged 26 files, 212.4KiB (60.9KiB compressed)` (core).
- Both verify builds compiled from `…/package/<crate>-0.1.0-alpha.1` and finished.

**Tests from the unpacked packages.** I ran `cargo test --offline` inside each unpacked package directory, with a separate target directory. Both exited 0, with the same counts as in the workspace (core 105 passed, config 154 passed). No regressions file was created.

**`cargo check --workspace --all-targets`:** exit 0, no errors or warnings, while other engineers were editing `stratum-node-cli`, `stratum-controller` and `stratum-store`. **No downstream breakage:**

- No downstream crate builds a `ValidationError` or `ValidationErrors` literal.
- The new constant is additive.
- I grepped the other crates for the old description text and found no dependency on it.
- They have no test that depends on edited text being LF from a CRLF base.

Two clippy lints in the strict workspace table fired on my first draft of the tests: `fn_params_excessive_bools` on a `bool` parameter and `assert_is_empty`. They were fixed in the tests by an `Endings` enum and `assert_eq!(…, "")`, not by allowing the lints.

## 6. Part C.3 and Part D: everything else

- **C.3: C2.1 to C2.5.** The consultant marks them FIXED. The added CRLF arm of the property test runs the same ownership model over CRLF documents and passes, so they hold for CRLF too.
- **C.3: preview reparses its own output.** Confirmed by the consultant and unchanged. The line-ending step runs before the reparse, so validation sees the exact text returned.
- **Part D's verification limitation** (the consultant could not build docs, doctests or packages). Closed by §5 for these two crates.
- **D1 and the CLI, B3, B5, B7, B8.** These are in `stratum-node-cli`, which I was told not to edit.

Nothing else in C.3 or Part D concerns these two crates.
