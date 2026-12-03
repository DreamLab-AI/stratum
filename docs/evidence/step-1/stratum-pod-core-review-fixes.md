# stratum-pod-core: fixes for the cross-vendor review (P1.1–P1.6, P2.1, P2.2)

Source of findings: `docs/reviews/step-1-code-review-core-config.md`, Parts 1 and 2 and the checker notes.
Scope: `crates/stratum-pod-core` only. Nothing was committed, pushed or published, and no worktree was created.

## Method

For each item I wrote the regression test first and ran it against the unfixed code. Then I made the fix and re-ran the test. "Red" below means one of two things:

- **runtime:** the test compiled against the old API and failed an assertion. The observed failure is quoted.
- **compile:** the test needs the new API, so it failed to build (E0432/E0599 on the old code).

## Fixes

### P1.1 Method binding is byte for byte

- `verify_request` now compares the `method` tag with `expected.method` using `==`, replacing `eq_ignore_ascii_case`.
- `NostrSecretKey::sign_request` signs `request.method` exactly as given. The `to_ascii_uppercase` call is gone.
- Docs updated: `ExpectedRequest::method` (cites RFC 9110 §9.1), the bullet list in `verify_request`, and the `sign_request` description.
- Scheme matching (`Nostr`, case-insensitive, `1*SP`) is unchanged.
- Tests (`tests/request.rs`):
  - `method_is_compared_byte_for_byte`. Red at runtime: a header signed for `POST` verified against `post` returned `Ok(())`, where `Err(MethodMismatch)` was expected. The test also decodes a header signed for `post` and checks that the tag says `post`.
  - `scheme_is_case_insensitive_and_allows_extra_spaces` replaces the old `method_is_case_insensitive_and_scheme_too` and keeps the scheme assertions.
- Interop (`tests/interop.rs`): the fixture `lowercase-method-input` records the minting input `post`, but solid-pod-rs signed `POST`. The test now asserts `MethodMismatch` against `post`, then verifies against `POST`, so the positive count stays at 5.
  - It went red at runtime after the fix, before this test edit (`solid_pod_rs_headers_verify` panicked on that fixture).
  - The fixture JSON is unchanged, so its recorded SHA-256 still holds. `tests/fixtures/README.md` gained a sentence explaining the case.

### P1.2 Clock skew can only be tightened

- `RequestPolicy::with_max_clock_skew` is now `const fn(self, Duration) -> Result<Self, RequestPolicyError>`.
- It returns `RequestPolicyError::ClockSkewTooWide { requested, max }` for anything longer than `DEFAULT_MAX_CLOCK_SKEW` (60 s).
- The comparison is exact, in nanoseconds, so 60 s + 1 ns and 60.5 s are refused. There is no silent clamp.
- Zero and 60 s are accepted.
- The new error enum is `#[non_exhaustive]`, has a lowercase message, documents every field, and is re-exported from the crate root.
- Docs updated on the type, the setter and the constant.
- Tests (`tests/request.rs`):
  - `clock_skew_cannot_be_widened_past_the_profile` (red: compile). It covers the 60 s + 1 ns, 61 s, 3600 s and `Duration::MAX` cases.
  - `custom_skew_is_honoured`, updated to the fallible setter.
  - `errors_are_send_sync_static`, now including `RequestPolicyError`.

### P1.3 Events are object-only

- `RawEvent` keeps its derived `Deserialize`, but no code calls it directly any more.
- A new private `deserialize_object` calls `deserialize_map` with an `ObjectOnly` visitor. That visitor implements only `visit_map`, which forwards through `MapAccessDeserializer` into the derived map visitor.
- A sequence therefore fails with `invalid_type`. The derived visitor still rejects unknown, duplicate and missing fields.
- Both public paths go through it: `SignedEvent::from_json` (which also calls `Deserializer::end`, so trailing data is refused) and `impl Deserialize for SignedEvent`.
- Docs updated: `SignedEvent`, `ParseEventError::MalformedJson`, the `Deserialize` impl.
- Tests (`tests/event.rs`):
  - `positional_array_is_rejected_on_both_paths`. Red at runtime: `from_json` on the seven-element array returned `Ok(SignedEvent { .. })`.
  - `duplicate_and_unknown_fields_are_rejected_on_both_paths`. This one pins existing behaviour (duplicate, unknown and missing fields, plus trailing data), so it passed both before and after.

### P1.4 Empty tags are rejected on both paths

- **Signing:** `sign_event` (and so `sign_request`) returns the new `SignError::EmptyTag` before computing an ID. `UnsignedEvent::with_tag` keeps its infallible signature and documents the rule.
- **Parsing:** `from_raw` returns the new `ParseEventError::EmptyTag`. This covers `from_json`, serde, and therefore `verify_request` (as `VerifyRequestError::Event(EmptyTag)`).
- Tests:
  - `tests/event.rs::signed_event_with_an_empty_tag_is_rejected_when_parsing`. Red at runtime: it parsed. It uses a fixture signed by this crate before the fix, and asserts that removing the empty tag gives `IdMismatch`, which proves the fixture is a genuine signed event.
  - `tests/event.rs::empty_tag_is_refused_when_signing`. Red at runtime: it signed.
  - `tests/request.rs::rejects_an_empty_tag` (request-shaped event, signing side).
  - `ignores_unrelated_tags` no longer adds an empty tag.

### P1.5 Unexpected AuxRand draws fail with a typed error

- In the adapter, `TryRng::Error` is now a private `UnexpectedDraw` error, replacing `Infallible`.
- Only the first draw succeeds, and only if it asks for exactly 32 bytes. Every other draw fails, including `try_next_u32`, `try_next_u64`, any other size and any second draw. The failure moves the adapter into a final `Refused` state.
- After `k256` returns, on success or failure, `finish` inspects the adapter state. It returns the signature only when exactly the one 32-byte draw happened. In every other case (`Fresh`, meaning never drawn, or `Refused`) it returns `AuxRandNotUsed`, even if `k256` produced a signature.
- `Drawn` with no signature still maps to `ZeroNonce`. That keeps the retryable cause separate: `stratum-signer` retries only on `ZeroNonce` and passes other errors up as non-retryable.
- New public variant: `SignError::AuxRandNotUsed`.
- Unit tests (`src/schnorr.rs`):
  - `aux_rand_yields_the_bytes_once_for_a_32_byte_draw`. Red at runtime: the second draw succeeded.
  - `aux_rand_refuses_every_other_draw` (0/1/16/31/33/64 bytes, `u32`, `u64`). Red at runtime.
  - `aux_rand_refusal_is_final`.
  - `signing_requires_exactly_the_one_expected_draw` (all six state/result combinations of `finish`).
- The BIP-340 vectors still pass: `all_verification_vectors` (19) and `all_signing_vectors` (8).
- **Limit:** today's `k256` 0.14.0 cannot be made to draw incorrectly from outside. The misuse path is therefore tested through the adapter and `finish`, not end to end through `k256`. I read the source of `k256` 0.14.0: `sign_prehash_with_rng` makes one `try_fill_bytes` call into a 32-byte buffer.

### P1.6 `InvalidScheme` message

- The message is now `invalid authorization scheme`.
- Test: `tests/request.rs::invalid_scheme_message_is_lowercase`. Red at runtime: the old message contained `Nostr`.

### P2.1 bech32 padding (npub and nsec)

- `encoding::decode_bech32` now calls `CheckedHrpstring::validate_segwit_padding` after the 32-byte length check. I read the bech32 0.12.0 source to confirm the method:
  - it works on the checksum-stripped data part only;
  - it rejects more than 4 padding bits (`TooMuch`) and any non-zero padding bit (`NonZero`);
  - despite the name, it does not strip a witness version, so it is correct for NIP-19 payloads.
- Check order is checksum, prefix, length, padding.
  - A 32-byte payload always has exactly 4 padding bits (52 groups give 260 bits). Over-long padding therefore always surfaces first as `InvalidLength`.
  - Non-zero padding gives `InvalidBech32`.
- Docs updated on `DidNostr::from_npub`, `NostrSecretKey::from_nsec`, both `InvalidBech32` variants and the private helper.
- Tests (`tests/text_forms.rs`):
  - `npub_with_non_zero_padding_is_rejected`. Red at runtime: the reviewer's `…7vpuquv8l` string returned `Ok(did:nostr:79be667e…1798)`. The canonical `…7vqpkge6d` form still parses to the same key.
  - `nsec_with_non_zero_padding_is_rejected`. Red at runtime: an alias of the NIP-19 example `nsec` returned `Ok` with the NIP-19 example public key, which proves it is a real alias with a valid checksum. The test uses two aliases, one with the lowest padding bit set and one with the highest.
  - I generated the aliases with a throwaway program against bech32 0.12.0, outside the repository. It sets padding bits in the final data group and recomputes the checksum with `Checksummed`. For the npub it reproduced the reviewer's string exactly.

### P2.2 `ClaimBody` acceptance procedure

- The type docs gain an "Accepting a claim" section. It states that `check` is partial and that a client-written body can pass it. It then lists the full procedure:
  1. verify the signed request and exact-body payload hash with `verify_request`;
  2. parse the same bytes;
  3. look up the server-issued challenge by nonce and compare bytes for equality;
  4. call `check` with the server's clock, the node DID and the verified signer;
  5. in one transaction, consume the nonce, record the event ID, bind the administrator, and commit only the configuration and revision the body binds.
- `check`'s own doc now says **partial** and links to that section.
- The example now explains that `assert_eq!(returned, issued)` is a security check.
- Test: `tests/claim.rs::check_alone_accepts_a_body_the_server_never_issued`. This test **pins** documented behaviour. It cannot go red first, because P2.2 is a documentation fix: a forged nonce with a later expiry passes `check`, and only byte equality refuses it.

## Public API changes

| Item | Before | After |
|---|---|---|
| `RequestPolicy::with_max_clock_skew` | `const fn(self, Duration) -> Self` (`#[must_use]`) | `const fn(self, Duration) -> Result<Self, RequestPolicyError>` |
| `RequestPolicyError` | — | new `#[non_exhaustive]` enum, variant `ClockSkewTooWide { requested: Duration, max: Duration }`, re-exported at the crate root |
| `SignError` | — | new variants `EmptyTag`, `AuxRandNotUsed` (the enum was already `#[non_exhaustive]`) |
| `ParseEventError` | — | new variant `EmptyTag` (the enum was already `#[non_exhaustive]`) |
| `VerifyRequestError::InvalidScheme` | message `authorization scheme is not Nostr` | message `invalid authorization scheme` |
| behaviour | method compared ignoring ASCII case; signer upper-cases it | byte-for-byte; signer signs the method verbatim |
| behaviour | positional-array events, empty tags and non-zero bech32 padding accepted | rejected |
| behaviour | `SignedEvent`'s `Deserialize` used the derived struct visitor, so it worked with any serde format | accepts only a map, so it needs a self-describing format. Formats that write structs as bare sequences (bincode, postcard) can no longer read an event back. No workspace crate uses such a format; this is now documented on `SignedEvent` |

No other signature changed. The private `schnorr::sign` now returns `Result<[u8; 64], SchnorrSignError>` instead of `Option`.

## Edits outside the crate

None. `stratum-store` and `stratum-signer` compile and pass unchanged:

- neither calls `with_max_clock_skew`;
- the signer's retry loop already treats any `SignError` other than `ZeroNonce` as fatal.

`crates/stratum-store/tests/acceptance/identity.rs` showed as modified before this work began. I did not touch it, or `crates/stratum-pod-config`.

## Gates (run from the workspace root, all re-run in one pass on the final tree)

| Gate | Result |
|---|---|
| `cargo fmt -p stratum-pod-core -- --check` | clean (exit 0) |
| `cargo clippy -p stratum-pod-core --all-targets -- -D warnings` | clean. The first run flagged `needless_raw_string_hashes` in a new test; fixed, then re-run clean |
| `cargo test -p stratum-pod-core` | all pass: unit 9, claim 8, event 10, interop 1, request 39, secrets 3, text_forms 15, doctests 19 |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-pod-core --no-deps` | clean (exit 0) |
| `cargo package -p stratum-pod-core --allow-dirty` | packaged and the verify build passed (exit 0) |
| `cargo test --workspace` | passes on the final re-run: 316 tests, 0 failures. An earlier run failed to compile `stratum-pod-config`'s test target `size_limit` while another engineer was mid-edit on that crate; it has no dependency on `stratum-pod-core`. That run passed with `--exclude stratum-pod-config` (208 tests, 0 failures) |

## Observations, not changed

- **`ClaimBody::parse` uses derived structs as well.** A probe against the fixed tree showed that the seven-element positional array is refused (`Malformed`), but only incidentally: the single-field version probe fails on the extra elements. If that two-pass parse is ever restructured, it should use the same object-only visitor as events.
- **`stratum-signer`'s doc on its `SignError::Event`** names only the control-character cause. It can now also wrap `AuxRandNotUsed`, and `EmptyTag` in principle. Nothing is broken, so per the brief that crate was left alone. Its docs are now incomplete.
- **`ProfileTags::collect` still skips a tag with no first element** (`let Some(name) = tag.first() else { continue }`). That branch is now unreachable for a `SignedEvent`. It stays because `first()` returns an `Option`; it is not a policy decision.
