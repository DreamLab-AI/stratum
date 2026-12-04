# Step 2: request nonce in the client

Date: 2026-12-04. The work is uncommitted on `main` in the primary checkout.

## Outcome

Every request the `stratum` client signs now carries a tag
`["nonce", "<32 lowercase hex>"]` holding 16 bytes from the operating system's
random source. The client no longer waits for the clock. Two identical requests
signed in the same second are now two distinct events, so no replay cache
refuses the second.

Four of the five gates pass. `cargo package` fails at the verification step for
`stratum-node-cli`. The cause is structural and is explained under "Left open"
below; it is not a code defect.

No verifier refuses the nonce. The core verifier's tag collector
(`ProfileTags::collect` in `crates/stratum-node-core/src/request.rs`) skips
every tag other than `u`, `method` and `payload` (`_ => continue`), and
`tests/request.rs` already pins "extra tags are ignored". The gate, the
unmodified pod server, the tenant socket and the loopback API all accept the
nonce:
- in `nonce.rs`, as before;
- now also in every end-to-end scenario, because the real client binary sends a
  nonce on every request.

The only strict tag-count check in the workspace is
`stratum-signer::verify_backup_manifest` (`tags().len() != 1`). It applies to
backup manifests, not to HTTP requests.

## What changed

### `stratum-node-core` (published crate; the change is additive only)

- `crates/stratum-node-core/src/secret.rs`
  - New `NostrSecretKey::sign_request_with_nonce(&self, request, created_at, nonce: &[u8; 16], aux_rand)`.
  - It appends `["nonce", hex(nonce)]` after the other tags: after `payload`
    when there is a body, otherwise after `method`.
  - `sign_request` and the new method share a private `sign_request_tagged`
    with an `Option<&[u8; 16]>` nonce. `sign_request` keeps its signature and
    produces byte-identical output.
  - The rustdoc explains:
    - why the method exists: the event ID covers the whole-second time and the
      tags, not the signature;
    - that the nonce must be 16 fresh bytes from the OS random source;
    - that the nonce is a parameter because the crate never reads randomness;
    - that the nonce is not secret;
    - that both verifiers accept the result.
  - A compiling doctest shows two nonces in one second giving two different
    verified event IDs. `sign_request`'s doc now points to the new method.
  - Hex encoding uses the crate's existing `hex` dependency, so there is no new
    dependency and `Cargo.lock` is unchanged.
  - New unit tests in `secret::tests`:
    - `different_nonces_in_one_second_are_different_events`
    - `the_same_nonce_is_the_same_event_whatever_the_aux_rand`: the signatures
      differ but the ID is the same.
    - `a_nonce_signed_request_verifies_with_and_without_the_body`: checks PUT
      with a body and GET without one, through both `verify_request` and
      `verify_request_without_body`, with the same event ID from each.
    - `the_nonce_tag_comes_last`: `[u, method, payload, nonce]` for POST and
      `[u, method, nonce]` for GET.
    - `sign_request_carries_no_nonce`
- `crates/stratum-node-core/src/lib.rs`: the crate docs and the
  `REQUEST_PROFILE_VERSION` doc now mention the new method. They also say the
  nonce sits outside the profile, which ignores tags it does not name.
  `REQUEST_PROFILE_VERSION` is not bumped, because the profile itself is
  unchanged.
- I did not add a `REQUEST_NONCE_TAG` const. The crate writes tag names (`u`,
  `method`, `payload`) as inline literals in both the signer and the verifier,
  and exports no tag-name constants. I followed that style.

### `stratum-node-cli`

- `crates/stratum-node-cli/src/client.rs`
  - `sign` now calls `sign_request_with_nonce` with 16 bytes from `getrandom`
    (a new private `random_bytes::<N>()`; `random_32` uses it too) and the
    current second. I rewrote its doc comment. It also notes that resends which
    must stay the same event reuse the header they already hold rather than
    signing again: the claim from a resume file, and the single `join` resend.
    I checked both paths.
  - Deleted: `wait_for_fresh_second`, `SIGNED`, `SignedInSecond`,
    `SignedRequest` and `SAME_SECOND_PAUSE`, plus the imports they left unused
    (`BTreeSet`, `Mutex`, `PoisonError`, `thread`, `Sha256Digest`).
  - Test changes:
    - Removed `the_same_request_is_never_one_event_twice`. It asserted that
      each signing landed in a later second, which is no longer true.
    - Added `identical_requests_signed_back_to_back_are_distinct_events`:
      three identical PUTs signed in a row, with no sleep, all have distinct
      IDs. Each carries a final `nonce` tag of 32 lowercase hex digits. All
      three sign in under one second; the old code needed at least two seconds
      for three identical requests.
- `crates/stratum-node-cli/README.md`: rewrote the "Tenant commands" paragraph,
  which said each command waits for a new second and costs up to a second. It
  now describes the nonce and keeps the `join`-resend exception.
- `crates/stratum-node-cli/src/lib.rs`, `src/session.rs`, `src/gate.rs`: docs
  now name `sign_request_with_nonce` and the fresh nonce.
- Every CLI signing path goes through `client::sign`: `Client::get`/`post`/
  `post_with_timeout`, `GateClient::sign`, `setup.rs` and `session.rs`.
  Nothing else needed changing.

### `stratum-e2e`

- `tests/e2e/nonce.rs`: the header comment no longer says "The client
  therefore waits…". It now says the client adds a nonce on the strength of
  this experiment.
- `tests/e2e/support/http.rs`: the module comment no longer says the client
  waits for a fresh second.
- I made no test simplifications. The one same-second workaround,
  `backup.rs`'s `?n={n}` query in `traffic`, goes through `Stack::signed`,
  which signs raw with core rather than through the client. Under the brief,
  raw signing like that stays as it is. No e2e code sleeps to dodge same-second
  collisions; the existing sleeps are readiness polls and backup timing.

## Gate results

All gates ran with `CARGO_TARGET_DIR=/home/devuser/workspace/.tmp/target-e2e`
and `STRATUM_TEST_POD_SERVER=/home/devuser/workspace/solid-pod-rs/target/debug/solid-pod-rs-server`.
The toolchain was cargo 1.99.1.

| Gate | Result |
|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass (exit 0, no warnings) |
| `cargo test --workspace --no-fail-fast` | pass (exit 0): 70 result lines, **888 passed, 0 failed, 0 ignored**. This includes the 12-test e2e suite (97.7 s) against the real binaries, and the new core doctest |
| `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` | pass (exit 0) |
| `cargo package --allow-dirty -p stratum-node-core -p stratum-node-config -p stratum-node-cli` | **fail (exit 101)**. `stratum-node-core` and `stratum-node-config` package and verify. `stratum-node-cli` packages but fails to verify: `error[E0599]: no method named sign_request_with_nonce found for reference &NostrSecretKey` |

## Left open

1. **`cargo package` for `stratum-node-cli`.**
   - The workspace pins `stratum-node-core = { version = "=0.1.0-alpha.1", path = … }`,
     and `0.1.0-alpha.1` is already published on crates.io.
   - When cargo verifies the CLI tarball, it resolves core from the registry,
     not from the locally packaged copy. The generated
     `target-e2e/package/stratum-node-cli-0.1.0-alpha.1/Cargo.lock` records
     `source = "registry+https://github.com/rust-lang/crates.io-index"` with
     the published checksum.
   - The published 0.1.0-alpha.1 has no `sign_request_with_nonce`.
   - Most likely the gate passed before only because the CLI used no
     unpublished core API. No earlier evidence file records a run of this
     gate, so this is inferred, not observed.
   - The fix is a release decision, so I did not make it: bump
     `stratum-node-core` (for example to `0.1.0-alpha.2`) together with the
     workspace pin and the CLI release. I did not bump versions or use
     `--no-verify`.
   - A bump would touch the root `Cargo.toml`, where `version = "0.1.0-alpha.1"`
     is the workspace version and four internal crates are pinned at
     `=0.1.0-alpha.1`. It would also touch `Cargo.lock` and `deploy/Cargo.lock`.
     `deploy/` has uncommitted work from another agent.
2. Raw-signing tests (core `http::sign`, `Stack::signed`, the gate and
   controller test helpers) still sign without a nonce and still vary queries
   where they need distinct events. That was out of scope by instruction.
3. The project-level docs under `docs/` (e2e-build evidence, specs) were not
   touched. Another agent owns them, and they may still describe the waiting.
