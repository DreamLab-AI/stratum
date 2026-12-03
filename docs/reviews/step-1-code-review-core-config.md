> Record kept as written. The crates it calls `stratum-pod-core` and `stratum-pod-config` are now `stratum-node-core` and `stratum-node-config`; fixes are recorded in [`docs/evidence/step-1/`](../evidence/step-1/).

# Cross-vendor review: stratum-pod-core and stratum-pod-config (commit 0ce3f42)

**Reviewer:** OpenAI Codex via `mcp__consultant-codex__consult`, model `gpt-6-astra` (non-Anthropic; the tool recorded `verifier_family: openai`, `anti_fox_ok: true`). Health check was ok. DeepSeek was not needed.

**Consultation URNs:**
- Part 1: `urn:agentbox:activity:11ed64225dd5e2c5e18f61ad43d5ad9272d08739d3a20dd25886197b0738663c:sha256-12-73a1a9412ca9`
- Part 2: `urn:agentbox:activity:11ed64225dd5e2c5e18f61ad43d5ad9272d08739d3a20dd25886197b0738663c:sha256-12-7a143520bb3e`
- Part 3: `urn:agentbox:activity:11ed64225dd5e2c5e18f61ad43d5ad9272d08739d3a20dd25886197b0738663c:sha256-12-08668e7bfe61`

## Files sent (complete text, nothing truncated, except where stated)

| Part | Files |
|---|---|
| 1 | The contract's "Fixed design choices" section (quoted from `docs/expectations/step-1.md`), plus core `src/request.rs`, `src/event.rs`, `src/schnorr.rs`, `src/secret.rs` |
| 2 | core `src/claim.rs`, `src/did.rs`, `src/id.rs`, `src/encoding.rs`, plus a short contract summary |
| 3 | config `src/public.rs`, `src/edit.rs`, `src/value.rs`, `src/document.rs`, `src/rules.rs`, `src/schema.rs`, plus an expectations summary (E1.2, E1.3, E1.6, E1.13) |

- **Redactions:** loopback IP literals in the sources were replaced by the token `<loopback-v4>`. No host names, email addresses or personal details were sent.
- **`schema.rs`:** the unit-test module was omitted and the long description strings were reflowed. I stated this to the reviewer. No logic was changed.
- **Not sent:** core `lib.rs`; config `config.rs`, `error.rs`, `seed.rs`, `lib.rs`; the Cargo manifests; the tests directories. The reviewer said which conclusions depend on these.
- **Sources:** the contents of the omitted files were not examined by the reviewer. Part 3 asked it to say where a conclusion depends on an unsent file.

---

## Reviewer's findings, verbatim

### Part 1 (request.rs, event.rs, schnorr.rs, secret.rs)

> I’ll review these four files against the contract, and flag conclusions that depend on the remaining files or dependency versions.
>
> I’m using the security-testing skill’s signed-request review guidance. The visible verification path checks both the recomputed event ID and the signature. I’m checking a few narrower issues around method matching, clock-policy limits and the JSON shapes accepted by serde.
>
> I found **two medium-severity issues and four low-severity issues**. I found no demonstrated signature-verification or event-ID bypass in these four files.
>
> This is a static review of the supplied excerpt. I have not compiled the crate or run its tests; dependency versions and several supporting implementations remain unseen.
>
> 1. **Medium — HTTP method binding conflates distinct methods.**
>    **Locations:** `request.rs::verify_request`, `secret.rs::NostrSecretKey:[REDACTED:named]`, `request.rs::ExpectedRequest`.
>
>    The verifier uses `eq_ignore_ascii_case`, and the signer applies `to_ascii_uppercase`. HTTP method names are case-sensitive: `POST` and `post` are distinct tokens, even though standard methods conventionally use uppercase. [RFC 9110 §9.1](https://www.rfc-editor.org/rfc/rfc9110.html#section-9.1)
>
>    Consequently, a header signed for `POST` also verifies when `expected.method` is `post`. Conversely, signing a request with a case-sensitive extension method silently changes the method being signed.
>
>    This weakens the request binding. Exploitability depends on whether the unseen HTTP stack accepts and routes differently cased methods differently; this excerpt does not establish an exploitable server route.
>
>    **Recommendation:** Sign the exact method token and compare it byte for byte. If the application supports only particular uppercase methods, validate that separately. Correct this before publication because case-insensitive behaviour is explicitly documented as part of the public API.
>
> 2. **Medium — The supposedly fixed 60-second profile can be weakened without restriction.**
>    **Locations:** `request.rs::RequestPolicy::with_max_clock_skew`, `request.rs::verify_request`.
>
>    The contract fixes freshness at ±60 seconds. The public builder accepts any `Duration`, and the verifier honours it directly. For example, a policy of 3,600 seconds accepts an otherwise valid event created 61 seconds ago. A sufficiently large duration effectively removes freshness enforcement.
>
>    The default is correct. This is a confirmed mismatch between the fixed profile and the configurable API, not evidence that the application currently selects an unsafe policy. That requires its call sites.
>
>    **Recommendation:** Allow callers to tighten the window but reject values above 60 seconds, or expose a clearly separate general-purpose verifier while keeping the Stratum-profile verifier fixed. Avoid publishing an API that promises unrestricted configurability if the contract forbids it.
>
> 3. **Low — Event parsing accepts positional JSON arrays despite documenting an object-only format.**
>    **Locations:** `event.rs::RawEvent`, `SignedEvent::from_json`, `Deserialize for SignedEvent`.
>
>    Deriving `Deserialize` for an ordinary named struct does not make its JSON representation object-only. Serde generates a sequence visitor, and `serde_json::deserialize_struct` accepts both objects and arrays. `deny_unknown_fields` does not disable the sequence representation. [Serde derive implementation](https://raw.githubusercontent.com/serde-rs/serde/master/serde_derive/src/de/struct_.rs), [serde_json implementation](https://raw.githubusercontent.com/serde-rs/json/master/src/de.rs)
>
>    Thus, with the usual dependency behaviour, a valid event can also be supplied as:
>
>    ```text
>    [id, pubkey, created_at, kind, tags, content, sig]
>    ```
>
>    The values must still pass `from_raw`, including ID and signature verification. This is therefore a wire-format acceptance discrepancy, **not a signature bypass**. It contradicts the object-only description in `ParseEventError::MalformedJson` and permits parser disagreement with other implementations.
>
>    **Recommendation:** Use an object-only deserialisation visitor and preserve duplicate-field rejection. Apply it consistently to both public parsing paths. Add a regression test by converting a valid event object into its positional array.
>
>    **Evidence limit:** I checked upstream serde behaviour; the crate’s exact dependency versions were not supplied.
>
> 4. **Low — Empty tags can be signed and accepted as NIP-01 events.**
>    **Locations:** `event.rs::UnsignedEvent::with_tag`, `SignedEvent::from_raw`, `is_supported_text`; `request.rs::ProfileTags::collect`.
>
>    `with_tag` accepts an empty iterator, `from_raw` does not reject empty inner arrays, and `ProfileTags::collect` silently skips them. A correctly signed event containing `tags: [[]]` can therefore be accepted.
>
>    NIP-01 specifies each tag as an array containing one or more strings. [NIP-01, Tags](https://raw.githubusercontent.com/nostr-protocol/nips/master/01.md)
>
>    This is a format-conformance issue. It does not bypass the required `u`, `method` or `payload` checks: those still need separate valid tags.
>
>    **Recommendation:** Reject empty tags on both signing and parsing paths. Validation must occur before `into_signed`, otherwise locally produced `SignedEvent` values would have weaker structural guarantees than parsed ones.
>
> 5. **Low — The auxiliary-randomness adapter silently substitutes zeros when its dependency-use assumption fails.**
>    **Locations:** `schnorr.rs::AuxRand::try_fill_bytes`, `try_next_u32`, `try_next_u64`, `sign`.
>
>    The adapter returns the supplied randomness only for the first request whose length is exactly 32 bytes. Every other request succeeds with zeros. In particular, `try_next_u32` and `try_next_u64` always receive zeros.
>
>    The implementation relies on k256 making exactly one 32-byte request. The supplied signing-vector tests are a useful check of that assumption, but a dependency change could silently discard caller-provided randomness instead of reporting an incompatibility.
>
>    **This is not evidence of repeated signing nonces or broken BIP-340 signatures.** Zero auxiliary randomness is supported by BIP-340, and the nonce derivation still incorporates the secret key and message. The concern is silently losing the promised auxiliary-randomness behaviour and its additional hardening.
>
>    **Recommendation:** Make unexpected consumption fail explicitly, or use a dependency interface accepting auxiliary bytes directly if the pinned version provides one. If retaining a one-shot adapter, test that unexpected sizes and repeated requests fail.
>
> 6. **Low — One error message violates the lowercase-message contract.**
>    **Location:** `request.rs::VerifyRequestError::InvalidScheme`.
>
>    ```rust
>    #[error("authorization scheme is not Nostr")]
>    ```
>
>    The contract requires lowercase library-error messages; this contains `Nostr`.
>
>    **Recommendation:** Use a lowercase message such as `invalid authorization scheme`. This has no security impact.
>
> The following checks look sound within the excerpt:
>
> - Parsing recomputes the event ID before verifying the signature against it. The public serde path also reaches those checks.
> - Recognised profile tags require exactly one value. Duplicate recognised tags cannot produce successful verification.
> - Body binding distinguishes `None` from `Some(b"")`, requires a digest for either empty or non-empty bodies, and rejects a digest when no body is expected.
> - URL matching is exact. The visible freshness comparisons include the boundary correctly; their overflow safety still depends on `UnixTime::abs_diff`.
> - `NostrSecretKey` has a hand-written public-only `Debug`, and no visible `Clone`, `Serialize` or secret-bearing error payload.
> - Every public error enum shown has `#[non_exhaustive]`. No public signature shown exposes a dependency-specific crypto, TOML or HTTP type.
> - The unsupported-control-character handling is an explicitly documented rejection policy, rather than silently accepting an event under a different hash.
>
> Several conclusions must remain pending:
>
> - **`id.rs`, `did.rs`, `encoding.rs`:** overflow-safe time differences, correct SHA-256 and hex handling, and validated DID construction/deserialisation.
> - **Pinned k256 source and Cargo configuration:** actual signing semantics, zeroisation of the stored `SigningKey`, dependency versions/features, and successful execution of the published-vector tests. The absence of a custom `Drop` on `NostrSecretKey` is not itself a defect if its contained key correctly zeroises on drop.
> - **Server integration:** trusted Host reconstruction, loopback enforcement, body limits, `node` and `operation_id` validation, authorisation, and atomic durable replay handling. The verifier explicitly delegates replay protection; that alone is not a finding. Integration must also reconcile freshness rejection with returning stored results for previously executed events.
> - **Remaining crate files/manifests:** bootstrap entitlement and immutable claim binding, version constants, Edition 2021, `rust-version`, and crate-wide `unsafe_code = "deny"`.
>
> No untrusted-input panic is established in the supplied code. The visible `expect` calls operate on serialisation of fixed combinations of strings, integers and arrays; allocation exhaustion is a separate resource-limit concern.

(Recording note: the string `[REDACTED:named]` in finding 1's locations is how the text came back from the tool. It stands in for `sign_request`. I have not altered it.)

### Part 2 (claim.rs, did.rs, id.rs, encoding.rs)

> I’ll review the supplied files against the contract, focusing on parsing, invariant enforcement and API choices that would be difficult to change after publication.
>
>
> I’m using the Rust development skill’s review guidance. I’m also checking whether the bech32 decoder validates padding as well as the checksum; that affects whether multiple strings can decode to the same key.
>
> The bech32 source confirms that `CheckedHrpstring` checks the checksum, but its byte iterator discards trailing bits. The helper therefore appears to accept non-zero padding. I’m checking a concrete reproducer and the claim API’s verification boundaries before assigning severity.
>
> I’ve confirmed the padding issue in the dependency version used by the local checkout. Separately, `ClaimBody::check` checks only expiry, node and claimant; it does not establish that the body was issued by the server or that its nonce is unused. That is an API documentation hazard, though these files alone do not establish an exploitable claim bypass.
>
> Two findings: one medium parsing defect and one low API/documentation hazard. I found no demonstrated high-severity bypass in these four files.
>
> 1. **Medium — Non-zero bech32 padding is accepted.**
>    **Location:** `encoding.rs`, `decode_bech32`; exposed through `did.rs`, `DidNostr::from_npub`.
>
>    `CheckedHrpstring::new::<Bech32>` validates the checksum, but `byte_iter()` discards trailing bits without validating their value. Checking that the iterator yields exactly 32 bytes does not check the remaining four padding bits.
>
>    Consequently, malformed encodings with non-zero padding decode successfully to the same public key as a valid encoding. I reproduced this against the local checkout’s bech32 0.12.0 dependency:
>
>    ```text
>    Canonical:
>    npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d
>
>    Non-zero padding, accepted as the same key:
>    npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vpuquv8l
>    ```
>
>    Both decode to the valid generator x-coordinate used in the `DidNostr` example. This contradicts the promise to reject malformed NIP-19 input and introduces textual aliases that strict decoders reject. It could undermine downstream controls keyed by the supplied npub string. It does **not** bypass signature verification or equality checks performed on decoded `DidNostr` values.
>
>    **Fix:** Validate padding before iterating:
>
>    ```rust
>    parsed
>        .validate_segwit_padding()
>        .map_err(|_| Bech32Error::Invalid)?;
>    ```
>
>    Despite its name, that method checks the required trailing-bit rules on the current data. Retain the exact decoded-length check. Add a regression test using the malformed string above. Apply the same protection to secret-key import paths using this shared helper.
>
> 2. **Low — The claim documentation presents an incomplete acceptance procedure.**
>    **Location:** `claim.rs`, `ClaimBody` type documentation, example and `ClaimBody::check`.
>
>    The introductory documentation describes the server parsing the returned body and calling `check`. That method verifies only expiry, node and claimant. A client-created body with an arbitrary nonce, extended expiry, different base revision or different configuration digest can pass those checks.
>
>    Signing such a body proves what the claimant signed; it does not prove that the server issued those bytes or that the challenge remains unused. The example includes equality with the issued body, but the surrounding documentation does not identify this as a required acceptance condition or explain the replay boundary.
>
>    This is a documentation/API hazard rather than a demonstrated server vulnerability: the method accurately documents its three checks, and the server implementation is outside this excerpt.
>
>    **Fix:** Explicitly document that `check` is only a partial validation step. The acceptance procedure must also verify the request signature and exact-body payload hash, match the returned bytes against the server-issued challenge, consume the nonce atomically with acceptance, and commit only configuration and revision values bound by that body. Make the equality assertion’s security purpose explicit in the example.
>
> The remaining reviewed invariants look sound:
>
> - DID constructors and deserialisation enforce lowercase hex and curve validity; operation-ID deserialisation uses the same validation as constructors.
> - `Revision::next` and `UnixTime::checked_add` handle overflow; expiry is correctly exclusive.
> - Version-1 claim parsing rejects unknown and duplicate fields, preserves received bytes and hashes those bytes directly.
> - Public error enums are non-exhaustive, contain no dependency-specific types, and have `Send + Sync + 'static`-compatible contents. No secret leakage or input-triggered panic was identified in these files.
>
> Validation was source review plus a standalone compiled padding reproducer, not the crate’s full test suite. The excerpts do not establish manifest-level edition/lint settings or complete server-side replay enforcement.

### Part 3 (stratum-pod-config: public.rs, edit.rs, value.rs, document.rs, rules.rs, schema.rs)

> I’ll review the supplied code against the contract and distinguish confirmed defects from points that depend on omitted files. I’ll also check shared memory for relevant prior findings.
>
>
> The supplied code shows two concrete issues: age recipients receive only a prefix check, and replacing an array drops comments inside it. The hash encoding appears unambiguous for the current schema, and secret-reference fields are filtered out before hashing. I’m checking the remaining redaction and validation boundaries.
>
> I found **two medium-severity defects and one low-severity validation inconsistency** in the supplied code. I found no demonstrated high-severity defect, hash-encoding collision, or preview side effect. This is a static review of the excerpts; I have not compiled the crate or inspected the omitted files.
>
> 1. **Medium — age recipient validation accepts invalid keys.**
>    **Location:** `rules.rs`, `age_recipients`; `schema.rs`, `backup.age_recipients`.
>
>    The validator checks only that a string begins with `age1` and has a nonempty suffix. Consequently, all of these pass:
>
>    ```rust
>    "age1x"
>    "age1not-a-valid-recipient"
>    "age1\n"
>    ```
>
>    It does not validate the recipient encoding, checksum or decoded key length. This contradicts the schema description that every entry must be an age X25519 recipient.
>
>    A configuration can therefore pass validation while containing recipients unusable for encryption. The downstream effect depends on the backup implementation: likely backup failure, rather than demonstrated plaintext exposure.
>
>    **Fix:** validate using the maintained age implementation’s X25519 recipient parser, keeping its types and errors internal. Preserve the existing value-free error messages. Include malformed encodings, bad checksums and incorrect decoded lengths in regression tests.
>
> 2. **Medium — editing an array deletes comments inside it.**
>    **Location:** `edit.rs`, `set_value`; `value.rs`, `Value::to_toml`.
>
>    `set_value` creates an entirely new value and copies only the old value’s outer decoration:
>
>    ```rust
>    *new.decor_mut() = old.decor().clone();
>    *old = new;
>    ```
>
>    For an array, comments attached to individual elements or stored inside the array belong to the discarded array, not its outer decoration. For example:
>
>    ```toml
>    [backup]
>    age_recipients = [
>        # Primary recovery key.
>        "age1x",
>        # Offline recovery key.
>        "age1y",
>    ] # Keep this policy current.
>    ```
>
>    Changing the list loses the two internal comments. The trailing comment after `]` can survive through the copied decoration. The example uses strings accepted by the current validator; the same loss occurs with valid recipients.
>
>    This contradicts E1.6’s comment-preservation requirement. It is distinct from diff fidelity: the diff can faithfully report the accidental deletion.
>
>    **Fix:** edit array contents while preserving element decoration and internal comments, with a defined policy for comments belonging to removed elements. Test replacement, insertion, removal and clearing of multiline arrays.
>
> 3. **Low — IPv6 origins bypass the advertised lowercase-host rule.**
>    **Location:** `rules.rs`, `canonical_origin`; `schema.rs`, `node.canonical_origin`.
>
>    The DNS branch explicitly checks lowercase characters. The IPv6 branch checks only whether `Ipv6Addr::parse` succeeds. Thus:
>
>    ```text
>    https://[ABCD::1]
>    ```
>
>    passes, despite the field description requiring a lowercase host.
>
>    Different spellings of the same IPv6 address also remain distinct configuration strings and produce different public hashes. That is **not a hash collision**: the effective strings differ. Whether equivalent origins must share one spelling is a separate policy question, but the lowercase inconsistency is concrete.
>
>    **Fix:** enforce lowercase in the IPv6 branch. If stronger origin canonicalisation is intended, define and validate that representation explicitly before publication.
>
> The following boundaries need attention, but I would not present them as confirmed contract violations:
>
> - **Raw reference serialization is broader than `Preview::diff`.**
>   **Location:** `edit.rs`, derived `Serialize` for `Change`; `Preview::serialize`.
>
>   `Change::new("secrets.pod_admin_key_ref", "custody:example")` serializes the reference verbatim. Its `Debug` implementation redacts it. `Preview` serialization also includes references in both `text` and `diff`.
>
>   E1.3 explicitly requires a faithful diff and redacted structured changes; `FieldChange` satisfies that requirement. Serializing a requested `Change` is plausibly intentional for request round-tripping. Nevertheless, callers must not assume that all serialization is redacted merely because `Debug` is. Document these boundaries explicitly; use a separate redacted representation for logging rather than silently changing request serialization.
>
> - **Syntax-error confidentiality depends on dependency diagnostics and omitted error types.**
>   **Location:** `document.rs`, `parse_toml`; omitted `error.rs` and Cargo manifests.
>
>   The code avoids formatting the complete TOML error, which is good, but still appends `e.message()` without sanitisation beyond lowercasing. That is not itself a confidentiality guarantee. Current upstream distinguishes the diagnostic message from full formatting that includes source text, but this does not establish the behaviour of the crate’s pinned version. [Upstream `toml_edit` error implementation](https://github.com/toml-rs/toml/blob/main/crates/toml_edit/src/error.rs)
>
>   I have no confirmed example here of a secret-reference **value** leaking through this path. Before publication, test malformed secret-field inputs against the pinned dependency and inspect `ValidationError`’s `Display`, `Debug`, serialization and error-source chain. If arbitrary parser detail cannot be guaranteed safe, return a controlled message with location only.
>
> - **Resource bounds are not established.**
>   **Location:** `edit.rs`, `preview` and `unified_diff`; `document.rs`, `analyse`.
>
>   There are no visible bounds on document size, string lengths generally, array length or generated diff size. Preview retains several representations and parses the edited text again. This permits substantial memory and CPU consumption from large input.
>
>   Do not mistake the duplicate-change scan for an unbounded quadratic defect: with ten schema fields, resolution stops on an unknown or duplicate path before accumulating an arbitrarily large list.
>
>   The diff’s worst-case behaviour depends on the pinned `similar` version. Upstream documents Myers as the default and no default execution deadline; that warrants adversarial testing, not an unsupported claim that this particular edit path has a demonstrated quadratic exploit. [Upstream `similar` configuration](https://github.com/mitsuhiko/similar/blob/main/src/text/mod.rs)
>
>   For a pure, deterministic preview, prefer explicit size or work limits and deterministic fallback behaviour over wall-clock-dependent output. Whether request limits already mitigate exposure depends on omitted callers; the configured `max_body_bytes` value does not enforce anything inside this library.
>
> For the other requested checks, the supplied implementation looks sound within these limits:
>
> - **Hash construction:** public fields are filtered before encoding, defaults come from effective values, paths are sorted, and the version prefix and schema version are included. Quoting, escaping and delimiters distinguish strings, lists, booleans and integers. I found no encoding ambiguity for the current fixed schema. Secret-reference changes intentionally produce the same public hash; that is required behaviour.
> - **Structured redaction:** `FieldChange::new` replaces secret-reference values before storing them. Its getters, `Debug` and serialization therefore cannot recover the original references. An absent/unrepresentable old value remains `None`, revealing only that status.
> - **Preview purity:** the shown path performs in-memory parsing, validation, formatting and diffing. No filesystem, network or secret-resolution operation is present.
> - **Paths:** the lexical checks reject root, relative paths, trailing slashes, empty components, `.` and `..`; containment uses a component boundary rather than a bare prefix. Symlink aliases cannot be resolved by this pure validator and must be addressed separately if filesystem-level separation is required.
> - **Listen addresses:** `SocketAddr` parsing followed by `is_loopback()` enforces the stated interface restriction. Port zero is accepted, but the supplied contract does not forbid it.
> - **Panics and integers:** I found no attacker-controlled panic in the visible code. The schema index is produced from the same static table subsequently indexed; string slicing uses `get`; integers remain `i64`; conversion of the schema version to `i64` is lossless.
> - **Public enums and dependency types:** the supplied public enums have `#[non_exhaustive]`. No public signature exposes `toml_edit`, `similar` or cryptographic implementation types. Serde trait implementations deliberately create a serde compatibility commitment; that is normal serialization integration, rather than an accidental TOML/HTTP/crypto type leak.
> - **Deserialization:** `Change` intentionally accepts an unchecked edit request and delegates validation to `preview`; this does not bypass the validated-document boundary. `Value` carries only shape, not field-level invariants. Neither `ConfigDocument` nor `PublicConfig` exposes a visible unchecked constructor or derived `Deserialize`.
>
> I cannot certify the remaining publication requirements without **`config.rs`, `error.rs`, `seed.rs`, `lib.rs` and the Cargo manifests**: validated `Config` construction and deserialization, its secret-safe `Debug`, typed/non-exhaustive errors, public re-exports, dependency versions and features, and seed generation. E1.2’s shared table is present, but consumption of that table by the actual endpoint, setup page and CLI is outside these excerpts.

---

## Severity counts (as ranked by the reviewer)

| Severity | Count | Findings |
|---|---|---|
| High | 0 | none |
| Medium | 5 | core: method-case binding (P1.1), skew policy not capped (P1.2), bech32 non-zero padding (P2.1); config: age recipient validation (P3.1), array comments lost on edit (P3.2) |
| Low | 6 | core: positional-array parsing (P1.3), empty tags (P1.4), AuxRand zero fallback (P1.5), uppercase in `InvalidScheme` message (P1.6), claim `check` documentation (P2.2); config: IPv6 uppercase origin (P3.3) |
| Noted, not ranked | 3 | `Change`/`Preview` serialisation shows secret references; parser error text unverified; no resource bounds on preview |

Totals: 0 High, 5 Medium, 6 Low, 3 unranked notes.

---

# Checker notes

Method: I re-read the source and ran a throwaway probe crate that depends on both crates by path. The probe lives in the scratchpad directory under `probe/` and nothing in the repository was edited. Probe outputs are quoted below. The probe ran against the working tree. `git status` showed untracked and modified files from other work (`crates/stratum-signer/`, `crates/stratum-store/`, `Cargo.lock`, `docs/design/agent-runtime.md`). None of the files under review are modified, and the probe has its own `[workspace]` and lock file.

| # | Finding | Verdict | Evidence |
|---|---|---|---|
| P1.1 | Method compared case-insensitively | **Confirmed** | `request.rs`: `if !method.eq_ignore_ascii_case(expected.method) { return Err(VerifyRequestError::MethodMismatch); }`. Probe: header signed for `POST`, verified against `post` → `method-case verify with 'post': true`. The doc comment on `verify_request` states this behaviour, so it is intentional rather than accidental. |
| P1.2 | `with_max_clock_skew` accepts any duration | **Confirmed** | `request.rs`: `pub const fn with_max_clock_skew(mut self, skew: Duration) -> Self { self.max_clock_skew = skew; ... }` with no cap. Probe: a 3600 s policy accepted an event 1000 s old (`skew 3600 accepts 1000s old: true`). Default is 60 s. |
| P1.3 | Positional JSON array accepted as an event | **Confirmed** | `event.rs`: `#[derive(Serialize, Deserialize)] #[serde(deny_unknown_fields)] struct RawEvent`. Probe: the seven fields rebuilt as an array `[id,pubkey,created_at,kind,tags,content,sig]` → `positional array parses: true`. The ID and signature are still verified, so it is not a bypass. The doc on `ParseEventError::MalformedJson` says "a JSON object". |
| P1.4 | Empty tag `[]` can be signed and re-parsed | **Confirmed** | `event.rs`: `with_tag` takes any `IntoIterator`; `from_raw` has no empty-tag check. `ProfileTags::collect` does `let Some(name) = tag.first() else { continue };`. Probe: `with_tag(Vec::<String>::new())` signed and re-parsed → `empty tag signs & reparses: true`. |
| P1.5 | `AuxRand` silently substitutes zeros | **Confirmed by reading; not triggered** | `schnorr.rs`: `if !self.used && dst.len() == self.bytes.len() { ... } else { dst.fill(0); }`, and `try_next_u32`/`try_next_u64` go through the same path. The BIP-340 signing-vector test pins that today's k256 consumes the 32 bytes once. I did not test a different k256 version, so the dependency-drift risk is plausible but unproven. |
| P1.6 | `InvalidScheme` message not lowercase | **Confirmed** | `request.rs`: `#[error("authorization scheme is not Nostr")]`. Contract: "lowercase messages". (`Nostr` is a proper noun, so this is a style judgement, but it does literally contain an uppercase letter.) |
| P2.1 | bech32 non-zero padding accepted | **Confirmed** | `encoding.rs`: `decode_bech32` iterates `parsed.byte_iter()` and checks only the byte count; there is no padding check. Probe output: `npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d -> Ok("79be667e…1798")` and `npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vpuquv8l -> Ok("79be667e…1798")`. Both strings decode to the same key. I did not test the suggested `validate_segwit_padding()` fix. The same helper serves `NostrSecretKey::from_nsec`, so the alias applies to `nsec` input too. |
| P2.2 | `ClaimBody::check` is only a partial acceptance check | **Confirmed** | `claim.rs`, `check`: tests `now >= expires_at`, then `node`, then `claimant`, nothing else. The type documentation says the server parses and calls `check`, and does not say the nonce must also be matched to a server-issued challenge and consumed. This is a documentation hazard; the server code is outside this crate. |
| P3.1 | age recipient validation is a prefix check only | **Confirmed** | `rules.rs`: `r.strip_prefix(AGE_RECIPIENT_PREFIX).is_some_and(\|rest\| !rest.is_empty())`. Probe: `"age1x"`, `"age1not-a-valid-recipient"` and `"age1\n"` all validated (`-> true`). The schema description says "age X25519 recipient", so the rule is weaker than its description. |
| P3.2 | Editing an array drops comments inside it | **Confirmed** | `edit.rs`, `set_value`: `*new.decor_mut() = old.decor().clone(); *old = new;`. Probe on the reviewer's example (two inner comments, trailing comment) after changing the list: output `age_recipients = ["age1x", "age1z"] # Keep this policy current.` The two inner comments were lost and the trailing comment survived. The diff would show the loss, so the preview is faithful, but E1.6 says comments are preserved. |
| P3.3 | IPv6 origin host not forced lowercase | **Confirmed** | `rules.rs`: the IPv6 branch ends `(host.parse::<Ipv6Addr>().is_ok(), port)` with no case check. Probe: `https://[ABCD::1]` validated (`origin ABCD: true`). |
| N1 | `Change` / `Preview` serialise secret references | **Confirmed by reading** | `edit.rs`: `Change` derives `serde::Serialize` over `path` and `value` with no redaction; `Preview::serialize` emits `text` and `diff`. E1.3 allows the diff to show the reference, so this is consistent with the contract. Whether the raw `Change` serialisation should be redacted is a policy question. |
| N2 | `parse_toml` appends parser detail to the message | **Could not tell** | `document.rs`: `let detail = e.message().trim().trim_end_matches('.').to_lowercase();` is appended to the message. I did not test whether any `toml_edit` message for the pinned version echoes input text, and I did not read `error.rs`. |
| N3 | No bounds on preview input size | **Could not tell** | No size limit appears in `preview`, `unified_diff` or `analyse`. I did not run an adversarial input, so the cost is unmeasured. The library defers body limits to the caller by design. |

**Items I did not check:** the reviewer's "sound" statements (hash canonicalisation, redaction in `FieldChange`, path rules, loopback check) were not independently tested. Also unchecked: the dependency-pinning and `unsafe_code` rules in the manifests, and the unsent files (`lib.rs`, `config.rs`, `error.rs`, `seed.rs`).
