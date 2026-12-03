# stratum-pod-config (now stratum-node-config): cross-vendor review fixes

> **Rename and commit.** The first round of these fixes was made in
> `crates/stratum-pod-config`. The lead then committed it in `770c39d` and
> renamed the crate to `crates/stratum-node-config`. A follow-up fix
> (section 2a) was made after that, in the renamed crate. It is
> **uncommitted** in the working tree: `src/edit.rs` and
> `tests/review_fixes.rs`. The final gates below ran against
> `-p stratum-node-config`. The earlier wording in this report keeps the
> old name where it describes the first round.

Scope: `crates/stratum-pod-config` only. The fixes answer
`docs/reviews/step-1-code-review-core-config.md`, Part 3: findings P3.1 to
P3.3 and notes N1 to N3. Nothing was committed, pushed or published, and no
worktree was created. `crates/stratum-pod-core` was not touched. Formatting
used `cargo fmt -p stratum-pod-config` only.

Each fix was test-first. The regression tests are in
`tests/review_fixes.rs` (P3.1, P3.2, P3.3, N2) and `tests/size_limit.rs`
(N3). The shared vectors and encoders are in `tests/common/mod.rs` and
`tests/data/age-pq-recipients.txt`.

## Pre-fix run (recorded before any source change)

`cargo test -p stratum-pod-config --test review_fixes`:
`14 failed; 5 passed`. The failures:

| Test | Pre-fix failure |
|---|---|
| `p3_1_review_reproducers_are_refused` | `"age1x"` etc. accepted (`one error expected, got []`) |
| `p3_1_classical_recipient_is_refused_as_not_post_quantum` | classical recipient accepted |
| `p3_1_other_recipient_types_are_refused` | `age1tagpq1…` / `age1yubikey1…` accepted |
| `p3_1_bad_checksum_is_refused` | checksum not checked |
| `p3_1_uppercase_and_mixed_case_are_refused` | got `entry 1 must be an age recipient beginning with "age1"` |
| `p3_1_wrong_payload_length_is_refused` | length not checked |
| `p3_1_non_zero_padding_is_refused` | padding alias accepted |
| `p3_1_schema_description_requires_post_quantum` | description said "X25519" |
| `p3_2_replacing_an_element_keeps_survivor_comments` | inner comments lost |
| `p3_2_inserting_an_element_keeps_every_comment` | inner comments lost |
| `p3_2_removing_an_element_drops_only_its_comment` | inner comments lost |
| `p3_2_comment_before_the_closing_bracket_belongs_to_the_array` | comment before `]` lost |
| `p3_3_non_canonical_ipv6_origins_are_refused` | `https://[ABCD::1]` accepted (`left: 0, right: 1`) |
| `n2_syntax_error_has_a_controlled_message` | got `invalid toml at line 3, column 43: invalid basic string, expected `"`` |

These five passed before the fix:

- **`p3_1_real_post_quantum_recipients_are_accepted`.** The old prefix rule
  also accepted real keys. The test guards against over-rejection.
- **`p3_2_clearing_keeps_the_outer_comment`.** The old whole-value
  replacement already kept the outer decoration. The test guards the new
  code path.
- **`p3_2_single_line_arrays_stay_single_line`.** Same reason: it guards the
  new code path.
- **`p3_3_canonical_ipv6_origins_are_accepted`.** It guards against
  over-rejection.
- **`n2_syntax_error_never_shows_a_secret_reference`.** The pinned
  `toml_edit` 0.25.21 did not echo the value for this input, so the leak was
  not observed. The fix is still needed, because the old code forwarded
  parser text verbatim. The controlled-message test above is the one that
  failed.

`tests/size_limit.rs` (N3) did not compile before the fix. The compiler
reported `unresolved import stratum_pod_config::MAX_DOCUMENT_BYTES`, `no
variant ... TooLarge found for enum ValidationErrorKind` and `no variant
named TooLarge found for enum PreviewError`.

## 1. P3.1: `backup.age_recipients` accepts only post-quantum recipients

### Encoding, read from the `age` 0.13.0 source

| Fact | Source |
|---|---|
| The HRP is `age1pq`, so strings begin `age1pq1` | `src/native.rs`: `PQ_RECIPIENT_PREFIX = Hrp::parse_unchecked("age1pq")` |
| Checksum: Bech32 (BIP-173 constant, not Bech32m), with `CODE_LENGTH = usize::MAX` | `age-core` 0.13.0 `src/primitives.rs`: `enum Bech32Long` copies every `bech32::Bech32` constant except the length limit |
| Canonical zero padding is required | `age-core` `bech32_decode` calls `validate_segwit_padding()` before `byte_iter()` |
| Lowercase only | `bech32_encode` uses `encode_lower`. The `native_key_hrp_case` test shows an uppercased recipient is refused with `incorrect HRP` |
| Payload is 1216 bytes | `type Kem = hpke::kem::XWingRejectNonContrib`. In `hpke` 0.15.2 `src/kem/xwing.rs`, `PublicKey::OutputSize = U1216`: ML-KEM-768 (1184 bytes) followed by X25519 (32 bytes) |
| Total length is 1959 characters | `age1pq` (6) + `1` (1) + ceil(9728 / 5) = 1946 data characters + 6 checksum characters |

### Implementation

- **New private module `src/recipient.rs`.** It holds a local `Bech32Long`
  checksum with the same constants as age-core. This is an encoding, not a
  cryptographic primitive, and `bech32` itself does the work.
  `check_post_quantum` runs these checks in order:
  1. Split the human-readable part at the last `1`.
  2. If the HRP is `age` and the string decodes as a 32-byte classical key,
     report `Classical`. Any other `age1…` text is `NotPostQuantum`.
  3. Any HRP other than `age1pq` (`age1tagpq`, plugin types, SSH keys) is
     `NotPostQuantum`.
  4. Any uppercase ASCII is `NotLowercase`.
  5. `CheckedHrpstring::new::<Bech32Long>`. A residue failure is a checksum
     error; any other parse failure is an encoding error.
  6. `validate_segwit_padding`. Non-zero padding bits are a padding error.
     Five or more padding bits are a length error.
  7. The decoded length must equal `PQ_KEY_BYTES = 1216`.
- **`bech32` dependency.** Added to `[dependencies]` from
  `[workspace.dependencies]` (`0.12`). This crate does not depend on `age`.
- **Messages.** All are lowercase and never contain the entry's value:
  - `entry N is a classical age recipient; a post-quantum recipient beginning with "age1pq1" is required`
  - `entry N must be a post-quantum age recipient beginning with "age1pq1"`
  - `entry N must be lowercase`
  - `entry N is not a valid post-quantum age recipient: invalid bech32 encoding`, or `: bad bech32 checksum`, `: non-zero padding bits`, `: key must be 1216 bytes`
- **Schema description** for `backup.age_recipients`: "Every entry must be
  a post-quantum hybrid age recipient (ML-KEM-768 with X25519, as written by
  age 0.13 and later), a lowercase Bech32 string beginning with age1pq1;
  classical age1 recipients are refused." The doc comment on
  `Config::age_recipients` was updated to match.
- **Remaining gap, documented in `src/recipient.rs`.** The check is
  structural. It does not check that the ML-KEM-768 coefficients are reduced,
  or that the X25519 point is not of low order. `age`'s own parser refuses
  both when the backup encrypts, so such a key fails at backup time rather
  than producing a weak archive. Closing the gap needs `age` or an ML-KEM
  implementation, which the brief rules out for this crate.

### Test vectors and how they were made

The fixture `tests/data/age-pq-recipients.txt` holds four lines:

1. `TEST_RECIPIENT`, copied verbatim from `age` 0.13.0 `src/native/pq.rs`.
   This is the crate's own published vector.
2. Lines 2 to 4 come from a throwaway binary outside the repository:
   - its manifest held `age = { version = "=0.13.0", default-features = false }`;
   - it ran `cargo run --offline` against the local registry cache;
   - it looped three times over
     `age::pq::Identity::generate().to_public().to_string()`;
   - each string was parsed back as `age::pq::Recipient`, with an assertion
     that `to_string()` reproduces it;
   - each printed line was checked to be 1959 characters.

The classical vector is `TEST_PK` from `age` 0.13.0 `src/native/x25519.rs`.

The refusal vectors are built in `tests/common/mod.rs` with `bech32` and the
same long checksum:

- a 1215-byte, a 1217-byte and a 32-byte payload, each validly encoded;
- the full payload re-encoded under `age1tagpq` and `age1yubikey`;
- the full payload with the lowest padding bit set and the checksum
  recomputed. This is a textual alias that a lax decoder would accept.

A further test asserts that re-encoding the decoded payload reproduces the
fixture exactly.

### Tests

- `p3_1_real_post_quantum_recipients_are_accepted`
- `p3_1_classical_recipient_is_refused_as_not_post_quantum`
- `p3_1_review_reproducers_are_refused`: `age1x`, `age1not-a-valid-recipient`,
  `age1\n` and `age1pq1notbech32`
- `p3_1_other_recipient_types_are_refused`
- `p3_1_bad_checksum_is_refused`
- `p3_1_uppercase_and_mixed_case_are_refused`
- `p3_1_wrong_payload_length_is_refused`
- `p3_1_non_zero_padding_is_refused`
- `p3_1_schema_description_requires_post_quantum`

### Fixtures updated

The older tests used fake `age1…` strings and now use real vectors:

- **`tests/validation.rs`.** `age_recipients_must_start_with_age1` was
  renamed `age_recipients_must_be_post_quantum`, and
  `typed_config_reflects_document` was updated.
- **`tests/preview.rs`.** `list_values_are_written_as_toml_arrays` and
  `preview_is_deterministic` were updated.
  `changes_deserialise_from_the_http_shape` keeps `"age1a"` because it
  tests deserialisation only, not validation.
- **`tests/public_hash.rs`.** `canonical_text_is_valid_toml` and
  `changing_any_public_field_changes_the_hash` were updated.
- **`encoding_is_injective_across_delimiters`.** This test relied on a list
  element containing `", "`, which no valid recipient can hold. That pair
  now runs on `Value`'s canonical encoding, the same `write_canonical` the
  public text uses. Two valid document-level list pairs were added: an
  order swap, and `[r]` against `[r, r]`.
- **`tests/properties.rs`.** The recipient strategy is now
  `proptest::sample::select` over the four real vectors.

## 2. P3.2: comments inside an edited array (E1.6)

**Implementation.** `set_value` in `src/edit.rs` now edits an existing TOML
array in place when the new value is a string list (`edit_array`).
Elements are matched by value with
`similar::capture_diff_slices(Algorithm::Myers, …)`; `similar` is already a
dependency. Only `Equal` runs count as surviving.

**Policy.** It is documented on the private function and in the public docs
of `preview`:

- **Surviving elements.** An element present before and after keeps its own
  decoration, including the comment lines above it.
- **Removed elements.** A removed element takes its comments with it.
  Replacing an element counts as removing it and inserting another, so the
  replaced element's comment goes too.
- **New elements.** A new element takes the surrounding style. In a
  multiline array it starts a new line at the existing elements'
  indentation. In a single-line array it follows a comma and one space. It
  never copies a neighbour's comment.
- **The array's own decoration.** This belongs to the array and is kept:
  - the text around the brackets, including a same-line comment after `]`;
  - any comment before the closing `]` (`Array::trailing`);
  - the trailing comma;
  - without a trailing comma, the whitespace after the last element, which
    `toml_edit` stores as that element's suffix. It moves to whichever
    element is now last.
- **Clearing.** Clearing collapses whitespace-only space inside the brackets
  to `[]` and drops the trailing comma, but keeps a comment.
- **Single-line arrays.** In a single-line array, a survivor's
  whitespace-only prefix is re-derived from its new position, so the first
  element has none.
- **Other values.** Non-array values, and arrays replaced by a non-list,
  keep the old behaviour: the new value takes the old value's outer
  decoration.

**Tests.** All of them assert the full expected document text:

- `p3_2_replacing_an_element_keeps_survivor_comments`
- `p3_2_inserting_an_element_keeps_every_comment`
- `p3_2_removing_an_element_drops_only_its_comment`
- `p3_2_clearing_keeps_the_outer_comment`
- `p3_2_comment_before_the_closing_bracket_belongs_to_the_array`
- `p3_2_without_a_trailing_comma_the_closing_space_stays_at_the_end`
- `p3_2_single_line_arrays_stay_single_line`

## 2a. P3.2 follow-up: comments on an element's own line

**Gap found by review before sign-off.** In `toml_edit` 0.25.21, the text
between two array elements is stored as the *next* element's prefix. A
throwaway probe against the pinned version printed the decoration for
`[\n    "R0", # primary\n    "R1", # offline\n]`:

- R0: prefix `"\n    "`, suffix `""`;
- R1: prefix `" # primary\n    "`, suffix `""`;
- `trailing`: `" # offline\n"`.

Without a trailing comma, the last line's comment is in the last element's
suffix instead: `" # offline\n"`, with `trailing` empty.

The first `edit_array` treated each prefix as belonging to its own element.
On removal it therefore attached `# offline` to R0. On insertion it gave
the new element R0's `# primary`.

**Fix (uncommitted).** `edit_array` re-splits each element's decoration.
The **tail** is the rest of the element's own line, up to and including
the newline. It is taken from the first line of the next element's prefix,
or, for the last element, from the first line of `trailing` (with a
trailing comma) or of its suffix (without one). The **head** is what
remains of its own prefix: the lines above it plus its indentation.

The first line of element 0's prefix is the `[` line and belongs to the
array. Whatever follows the last element's line also belongs to the array:
a comment before `]` and the closing whitespace.

Prefixes are rebuilt as the previous output element's tail (or the `[`
line) followed by this element's head. New elements in a multiline array
get the indentation as their head and `\n` as their tail. In a single-line
array no newline exists, so tails are empty and behaviour is unchanged.

The policy now reads: a surviving element keeps the lines above it **and a
comment on its own line**, and a comment on the `[` line stays with the
array. This is documented on `preview` and on `edit_array`.

**New tests.** All four failed against the first implementation (`7
passed; 4 failed` in `--test review_fixes p3_2`) and pass now:

- `p3_2_same_line_comment_moves_with_its_element_on_removal`. This removes
  the second element, then separately the first.
- `p3_2_same_line_comment_stays_put_on_insertion`
- `p3_2_same_line_comment_without_a_trailing_comma`. This appends after
  the commented last element, then removes it.
- `p3_2_comment_on_the_opening_bracket_line_stays`

The seven earlier P3.2 tests pass unchanged under the new model.

The module doc of `tests/review_fixes.rs` used to say every test failed
before its fix. It was corrected to say that most did, and that the rest
guard the new paths.

## 3. P3.3: canonical IPv6 origin

**Implementation.** In `rules::canonical_origin`, the bracketed host must
parse as `Ipv6Addr`, and it must equal that address's `Display` output.
That output is the RFC 5952 text form: lowercase, no leading zeros, the
longest run of two or more zero groups compressed, and a single zero group
not compressed. A host that parses but is not canonical gets the new message
`must write the ipv6 address in canonical lowercase form (rfc 5952)`. A host
that does not parse keeps `must name a valid lowercase host`. The schema
description of `node.canonical_origin` now says this.

**Tests.**

- `p3_3_non_canonical_ipv6_origins_are_refused` covers six spellings:
  - uppercase, twice;
  - fully expanded;
  - a leading zero;
  - a compressed single zero group;
  - the shorter of two zero runs compressed.
- `p3_3_canonical_ipv6_origins_are_accepted` covers:
  - a compressed form;
  - an uncompressed single zero;
  - a form with a port;
  - `[abcd::1]`.

All addresses are in the documentation range or synthetic.

## 4. N2: parser error text

**Implementation.** `document::parse_toml` now emits only
`invalid toml at line L, column C`, or `invalid toml` when the parser gives
no span. `toml_edit`'s message is no longer read at all. The reason is
documented on the function, on `ValidationErrorKind::Syntax` and on
`PreviewError::Syntax`.

**Tests.**

- **`n2_syntax_error_has_a_controlled_message`.** The input is an
  unterminated `secrets.pod_admin_key_ref` string holding a marker. The test
  asserts the exact message `invalid toml at line 3, column 43`.
- **`n2_syntax_error_never_shows_a_secret_reference`.** The marker must not
  appear in any of these:
  - `ValidationErrors` from `parse`: its `Display`, its `Debug`, and its
    `serde_json` form;
  - `PreviewError` from `preview`: its `Display` and its `Debug`;
  - the serialised `errors` of a preview whose secret-reference value breaks
    its rule.

**Updated tests.** None needed changing. The existing
`syntax_error_reports_line_and_column` already used `starts_with`.

## 5. N3: size bound

**Implementation.**

- Added the public constant `MAX_DOCUMENT_BYTES: usize = 256 * 1024`
  (262 144), documented and re-exported from the crate root.
- **`ConfigDocument::parse`.** Text longer than the limit returns
  `ValidationErrors` holding exactly one error, before parsing. The error has
  kind `ValidationErrorKind::TooLarge`, path `None` and message
  `document is larger than the 262144-byte limit`.
- **`preview`.** It returns `PreviewError::TooLarge { limit }` in two
  places:
  - before parsing, if the base is over the limit;
  - after applying the changes and before diffing or re-validating, if the
    edited text is over the limit. Without this check, one huge `Change`
    value would get past the bound and reach the diff.

  Exactly `MAX_DOCUMENT_BYTES` bytes is accepted.

**Tests.**

- `n3_limit_is_256_kib`
- `n3_parse_accepts_the_limit_and_refuses_one_byte_more`
- `n3_preview_refuses_an_oversized_base`, which covers both at the limit and
  one byte over
- `n3_preview_refuses_an_edit_that_grows_past_the_limit`

## 6. N1: serialisation boundary (documentation)

A new section "Serialisation and redaction" was added to two types:

- **`Change`.** `Serialize` writes the value verbatim, secret references
  included, so the HTTP request round-trips unchanged. `Debug` redacts the
  value to `REDACTED`. For a redacted record, use the `FieldChange` list from
  `preview`. The docs give the reason: a reference names a secret and is not
  the secret, but it still points a reader at it.
- **`Preview`.** The serialised `text` and `diff` show references verbatim,
  because E1.3 requires a faithful diff. The serialised `changes`
  (`FieldChange`) are redacted when built, and the serialised `errors` never
  hold a reference value. `Debug` omits the text and diff. The serialised
  form should go only to a caller entitled to read the whole file.

No behaviour changed.

## Public API changes

| Change | Kind |
|---|---|
| `pub const MAX_DOCUMENT_BYTES: usize = 262_144`, re-exported at the crate root | added |
| `ValidationErrorKind::TooLarge` (serialises as `"too_large"`) | added variant; the enum is `#[non_exhaustive]` |
| `PreviewError::TooLarge { limit: usize }`, Display `document is larger than the {limit}-byte limit` | added variant; the enum is `#[non_exhaustive]` |
| A `Syntax` error message no longer carries the parser's description after `: ` | behaviour |
| `backup.age_recipients` accepts only structurally valid `age1pq1…` recipients, with new messages (section 1) | behaviour; contract change already recorded in `docs/expectations/step-1.md` |
| `node.canonical_origin` refuses a non-canonical IPv6 literal with a new message | behaviour |
| `preview` keeps comments inside an edited list, including same-line and `[`-line comments (sections 2 and 2a) | behaviour |
| Schema descriptions of `backup.age_recipients` and `node.canonical_origin` | text, also served by the schema endpoint |
| Docs on `Change`, `Preview`, `preview`, `ConfigDocument::parse`, `Config::age_recipients` and the crate root | docs |
| New dependency `bech32` (workspace `0.12`). `Cargo.lock` gains one line, under `stratum-pod-config` | manifest |

No public signature exposes a `bech32`, `toml_edit` or `similar` type.

## Gates (run from the workspace root, after the last edit, renamed crate)

| Gate | Result |
|---|---|
| `cargo fmt -p stratum-node-config -- --check` | exit 0, no output |
| `cargo clippy -p stratum-node-config --all-targets -- -D warnings` | exit 0, no warnings |
| `cargo test -p stratum-node-config` | exit 0: unit 5, preview 20, properties 4, public_hash 7, review_fixes 24, schema 8, size_limit 4, validation 26, doctests 14; 112 passed, 0 failed |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-node-config --no-deps` | exit 0, no warnings |
| `cargo package -p stratum-node-config --allow-dirty` | exit 0: 26 files packaged, and the verify build compiled. `tests/common/mod.rs` and `tests/data/age-pq-recipients.txt` are included |

The first round's gates passed under the old package name with the same
commands. At that point review_fixes had 20 tests.
