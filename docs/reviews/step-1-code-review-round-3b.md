# Cross-vendor confirmation review, round 3b (pre-publish): stratum-node-core, stratum-node-config, stratum-node-cli

Commit reviewed: `6c7f4d2` (HEAD of `main`). Scope: `git diff 99ae789 6c7f4d2 -- crates/stratum-node-core crates/stratum-node-config crates/stratum-node-cli`, plus the public surface and READMEs of the three crates for publication at `0.1.0-alpha.1`.

Consultant: Codex (`mcp__consultant-codex__consult`, model reported as `gpt-6-astra`, family OpenAI). Each call was tagged `producer_family: anthropic`, and the tool recorded `anti_fox_ok: true`. The consultant was available. It reviewed statically from the repository paths; it ran no builds or tests. Four consultations succeeded and one timed out (see "Consultations").

## Consultations

| # | Question | Consultation URN (suffix) | Result |
|---|---|---|---|
| 1 | Are B8, B7, C-B1, D2 fixed? | `sha256-12-11daa2c05388` | answered |
| 2 | Did the fixes introduce a defect (areas a–g)? | `sha256-12-88d417201568` | answered |
| 3 | Public API, READMEs, rustdoc, manifests (one combined call) | none | timed out at 180 s, no output |
| 3a | Public API of core and config | `sha256-12-7a247fc10c97` | answered |
| 3b | Public API, README and manifest of the CLI | `sha256-12-bbfca80d7b3b` | answered |

Consultation 3 was split into 3a and 3b and re-sent with narrower scope. Prompts contained no personal details, host names or addresses.

## Consultant output, verbatim

### Consultation 1: B8, B7, C-B1, D2

> All four are **FIXED for the requested scope** at `6c7f4d2`. No concrete residual defect found. This was a read-only source review; I inspected tests but did not execute them or change files.
>
> | Finding | Verdict | Evidence and test coverage |
> |---|---|---|
> | **B8** | **FIXED** | setup.rs:107 calls `parse_changes` directly, allowing an empty list. setup.rs:329 derives configuration from the seed. The empty-list rejection remains in session.rs:783 for config commands, not setup. round3.rs:48 exercises setup without `--set`, asserts success, revision 1, `"changes":[]`, and a claim request. |
> | **B7** | **FIXED** | url.rs:172 accepts canonical IPv4 literals using `Ipv4Addr::is_loopback()`, covering all `127/8`; `[::1]` and `localhost` remain explicitly accepted. round3.rs:71 connects to `127.0.0.2`, checks `Host`, and parses two additional `127/8` addresses. Line 89 tests malformed and non-loopback rejection. |
> | **C-B1** | **FIXED** | rules.rs:176 rejects `len() > MAX_BACKUP_RECIPIENTS` before validating entries. schema.rs:36 sets **32**, matching signer backup.rs:26 and its check at line 145. review_fixes_3.rs:35 explicitly accepts 32 and rejects 33; line 70 checks both boundaries through preview. No off-by-one error. |
> | **D2** | **FIXED** | Both declarations now carry `#[non_exhaustive]`: error.rs:39 and error.rs:97. review_fixes_3.rs:276 checks error trait bounds, **not** this attribute; the attribute is verified directly in source. |
>
> Relevant edge cases:
>
> - **Non-interactive setup:** the B8 test supplies `--yes` and uses null stdin. Without `--yes`, session.rs:598 refuses confirmation; setup returns `NotConfirmed` before signing/sending the claim. This is expected confirmation behaviour. A literal `--set ""` remains invalid syntax, distinct from omitting `--set`.
> - **URL variants:** `[::ffff:127.0.0.1]`, expanded IPv6 spellings, `localhost.` and `LOCALHOST` are rejected. The contract specifies `127/8`, `[::1]` and `localhost`, so these restrictions do not leave B7 unfixed. `round3.rs` does not test these variants; the existing url.rs:28 test explicitly rejects `LOCALHOST`.
> - **Existing oversized configurations:** they now fail config parsing. Migration and controller preflight were additional concerns in the original C-B1 narrative, outside this question's config-cap requirement and scoped diff. The two constants currently match; the tests do not enforce cross-crate equality.
>
> **Residual defects/severities: none established for these four requirements.**

### Consultation 2: defects introduced by the fixes (areas a–g)

> No concrete defect **introduced by round 3** found in the scoped diff `99ae789..6c7f4d2`.
>
> Examined all seven areas **(a)–(g)**, including fresh/resumed setup, preview and hash checks, redaction and output paths, node-pin handling, descriptor-based file checks, localhost dialling, line endings, and recipient-limit enforcement. **None left unexamined.**
>
> This was a static source review; I read the regression tests but did not execute them. No files were changed.

(The intermediate remarks in the response said: the fresh and resumed setup paths check `--expect-node` before sending the token; `localhost` is dialled as `127.0.0.1` without DNS resolution; the private-file checks use the opened descriptor.)

### Consultation 3a: public API of core and config

> - **Medium — public.rs:39, public.rs:180:** `PublicConfig` and `PublicHash` implement `Serialize` but provide neither `Deserialize` nor a public validated import constructor. A client cannot deserialise the published configuration/hash into these exported types (`Deserialize` bound fails), contrary to E1.17's matching-deserialisation requirement.
>
> No concrete non-exhaustiveness or dependency-type exposure defects found at `6c7f4d2`.
>
> Not read: config `src/recipient.rs`, `src/rules.rs`; core `src/encoding.rs`, `src/schnorr.rs`; config `src/edit.rs` after line 440; both crates' manifests, READMEs, licences and integration tests/fixtures. No files changed; no builds or tests run.

### Consultation 3b: public API, README and manifest of the CLI

> At `6c7f4d2`, four concrete defects; no blockers:
>
> - **Medium — session.rs:409:** Rustdoc claims every printed backup fact comes from the signed manifest. The printed directory comes from unsigned `backup.directory` (line 471). A responder can substitute that path while retaining a valid manifest.
> - **Medium — README.md:31:** Promises JSON errors under `--json`, but `stratum --json sign-challenge` without required arguments prints plain clap diagnostics (`main.rs:251`). Scripts cannot parse these errors as JSON.
> - **Low — key.rs:80:** Claims modes wider than `0600` are refused; `private_file.rs` checks only `0o077`. An owner-executable `0700` key file is accepted. README line 30 repeats the claim.
> - **Low — README.md:76:** The fresh-install walkthrough writes into `~/.config/stratum/` without creating it. Key generation does not create parent directories, so this fails when that directory is absent.
>
> No concrete visibility, missing `#[non_exhaustive]`, listed dependency-type exposure, or Cargo manifest defects found.
>
> Read all 16 CLI source files, README and both manifests. **Not read:** CLI integration tests/support, LICENSE contents, Cargo.lock, sibling-crate sources or other repository documentation. Static review only; no builds/tests run or files changed.

## Checker notes (my own verification)

Commands run from the workspace root with `CARGO_TARGET_DIR` under the scratchpad `review3b/target`.

**Builds and tests**

- `cargo package -p stratum-node-core -p stratum-node-config -p stratum-node-cli`: exit 0. All three packaged and their verification builds compiled from the unpacked tarballs (`stratum-node-cli-0.1.0-alpha.1` built outside the workspace tree).
- `cargo test --doc` for the three crates: exit 0; 10, 15 and 19 doctests passed, 0 failed.
- I did not run the full test suites or `cargo doc -D warnings` (not requested).

**README against `--help`.** I built the `stratum` binary and compared every command, flag and exit-code table in `crates/stratum-node-cli/README.md` with `stratum --help` and each subcommand's `--help`. All documented commands and flags exist and match: `key generate --out`, `key show`, `status`, `config schema|show|preview|apply` (`--set`, `--base-revision`, `--operation-id`, `--yes`), `setup` (`--token-file`, `--set` optional, `--expect-node`, `--show-text`, `--resume-file`, `--yes`), `sign-challenge` (`--claim-body-file`, `--expect-node`, `--url`), `audit checkpoint`, `backup` (`--operation-id`, `--expect-node`), the global options and the exit-code list. The core and config READMEs document no commands. Their examples are compiled as doctests, which passed. The README text for `--url` agrees with the help text for 127/8, `[::1]` and `localhost`.

**Round-3 fixes, own reading of the diff**

- **B7:** `url.rs` accepts an IPv4 address only when `ip.is_loopback()` and `ip.to_string() == text`, so `127.0.0.2` is accepted and `127.1` or `127.000.0.1` are refused. The code matches the doc. `localhost` is dialled as `127.0.0.1` while `Host` stays `localhost`. Confirmed.
- **C-B1:** `rules.rs` checks the count before the entries, the constant is 32, and the field description says so. The consultant's note that no test ties the config constant to the signer's is correct. The two crates cannot depend on each other, so this is an accepted gap, not a defect.
- **D2:** both error types carry the attribute (consultant cites error.rs:39 and :97). The consultant checked the source directly. I did not re-grep the attribute. The packaged build and doctests did not exercise it.
- **B8:** the consultant read setup.rs and the round-3 test. I confirmed the `--set` help text now says "optional … claimed with its seed configuration", and the README matches.
- **Private-file open:** one `open(O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC)`, then `fstat` on the descriptor for type, mode and owner. This closes the earlier check-then-open window. The owner check is skipped when `euid` is root, which the contract's trust boundary allows. A root run accepts another user's `0600` file, but only because the operator named that path.
- **Redaction:** `redact.rs` registers the token's hex text in any case and the four base64 forms of both the text and the decoded bytes. It runs over every string `Output` writes. Matching is on ASCII bytes with the needle ASCII, so it cannot split a multi-byte character. The token never appears on a command line (it comes from a file), so clap error echoing is not a leak path. I found no defect.
- **CRLF:** `LineEnding::of` takes the first line break. `apply` folds CRLF to LF, then expands. This is documented, including the mixed-endings caveat. A valid TOML document cannot contain a bare CR, and no schema string accepts a line break. I found no defect.
- **Consultation 2 was thin.** It returned a verdict with no per-area reasoning, and it named no residual cases. I therefore read the redaction, private-file, URL and CRLF diffs myself (above), and I did not re-derive the client-side preview recomputation or the `--expect-node` paths. I rely on the consultant for those two.

**Verification of the five new findings**

| Finding | Verified | Notes |
|---|---|---|
| 3a `PublicConfig` / `PublicHash` have no `Deserialize` | Confirmed in `public.rs` (derive lists at :38 and :179; no `Deserialize` in the file). | I rate it **low**, not medium. E1.17 asks for a matching `Deserialize` where the type has invariants and is deserialisable. These types are output-only, and adding `Deserialize` later is additive and non-breaking. |
| 3b backup `directory` is unsigned yet the rustdoc says every printed fact is signed | Confirmed: `session.rs` prints `backup.directory` (sanitised) from the response, and the doc at :409 says "Every printed fact therefore comes from the signed manifest". | Documentation overclaim. The path is informational and control characters are escaped, so there is no code defect. I rate it **low**. Fix is one sentence, or print the directory with a note that it is node-reported. |
| 3b `--json` errors are not JSON for clap usage errors | Reproduced: `stratum --json sign-challenge` prints a plain clap message and exits 64. | README line 31 says errors go out as one JSON object. Applies only to command-line parse errors; runtime errors are JSON. **Low**, README wording. |
| 3b mode `0700` accepted though documented "no wider than 0600" | Confirmed: `GROUP_OTHER_BITS = 0o077`, so the owner execute bit passes. | Harmless to the trust boundary (group and other are refused). Doc wording, **low**. |
| 3b walk-through writes to `~/.config/stratum/` that may not exist | Reproduced: `key generate --out <missing dir>/operator.nsec` exits 1 with "No such file or directory". | README step 1 needs `mkdir -p` first. **Low**. Also cosmetic: the error text repeats "(os error 2): No such file or directory (os error 2)". |

None of these changes a wire format, a flag, an exit code or a public type, so none locks in anything harmful. Each is a text or wording fix that can also land in the next alpha.

## Summary

| ID | Severity (mine) | Status | Location | Finding |
|---|---|---|---|---|
| B8 | was medium | FIXED (consultant, source read; help and README agree) | `setup.rs`, `session.rs` | `stratum setup` without `--set` now claims with the seed configuration |
| B7 | was low | FIXED (consultant and own diff read) | `url.rs` | all canonical 127.0.0.0/8 addresses, `[::1]` and `localhost` accepted |
| C-B1 | was medium | FIXED (consultant and own diff read) | `rules.rs`, `schema.rs` | 33 recipients refused, 32 accepted, message reports the count |
| D2 | was low | FIXED (consultant, source) | `error.rs` | `#[non_exhaustive]` on both error types |
| R3b-1 | low | NEW, confirmed | `stratum-node-config/src/public.rs:39,180` | `PublicConfig` and `PublicHash` are `Serialize` only |
| R3b-2 | low | NEW, confirmed (doc) | `stratum-node-cli/src/session.rs:409` | rustdoc says every printed backup fact is signed; `directory` is not |
| R3b-3 | low | NEW, reproduced (doc) | `stratum-node-cli/README.md:31`, `main.rs:251` | `--json` does not cover clap usage errors |
| R3b-4 | low | NEW, confirmed (doc) | `key.rs:80`, `private_file.rs:18`, README | mode `0700` accepted, documented as "0600 or narrower" |
| R3b-5 | low | NEW, reproduced (doc) | `stratum-node-cli/README.md:76` | walk-through does not create `~/.config/stratum/` |
| (none) | n/a | no defect found | areas a–g of the round-3 diff | consultant found none; I read redaction, private-file, URL, CRLF and recipient-limit changes and found none; preview recomputation and `--expect-node` rest on the consultant alone |
| build | n/a | pass | all three crates | `cargo package` exit 0; doctests 10 + 15 + 19 passed |

Counts: 4 round-3 findings confirmed fixed; 5 new findings, all low (1 API, 4 documentation); 0 blockers.

Publish blockers: none
