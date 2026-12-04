# Step 2 shared types: build report

Date: 4 December 2026. Scope: `crates/stratum-node-core` and `crates/stratum-node-config` only. Nothing is committed; every change is in the working tree.

## Outcome

- **`stratum-node-core`: done.** All seven items are in, with rustdoc, compiling examples and tests.
- **`stratum-node-config`: stopped at the hash question, as instructed.** The two description changes are in the tree. The six new fields are **not** in the tree. Adding any field changes the public-config hash of every document, including a Step 1 node's document that sets none of the new fields. The fields are written and tested, and they sit in [Appendix A](#appendix-a-the-six-config-fields-as-a-patch) as a patch that applies cleanly. They wait on the lead's choice below.
- No dependency added. No new cryptography: SHA-256 comes from `sha2` through `Sha256Digest::of`, and Schnorr from the crate's existing `k256` path. No `unsafe`, and no `unwrap` outside tests. The workspace version is unchanged.

## The public-config hash: how it is computed and the options

**How it is computed** (`crates/stratum-node-config/src/public.rs`):

1. `PublicConfig::from_effective` takes **every non-secret field in the schema table**, using its effective value. A field the document does not set takes its default.
2. `canonical_text()` writes `schema_version = 1` on the first line, then one `path = value` line per field, sorted by path.
3. The hash is `SHA-256("stratum.public-config.v1\n" ‖ canonical_text)`.

So adding six non-secret fields adds six lines to every document's canonical text, and every hash changes. I checked this outside the crate. Piping the Step 1 default text through `sha256sum` gives `d2a4cf51…16ec23`, the value pinned in `tests/public_hash.rs`. With the six defaults added it gives `7d5336b0…2d0f30`. E1.13 itself says "a default-only change in a new schema version changes it", so the Step 1 design meant defaults to be hashed.

**Where the hash is used** (from a grep of every crate except the config crate for `public_config_hash` and `public_hash`): the controller computes it fresh on every read, in `/readyz`, `GET /api/v1/config`, the bootstrap claim response and the apply response. `stratum-node-cli` only prints the value it receives. `stratum-store` and `stratum-signer` never mention it. Nothing persists a hash and later compares it with a recomputed one. Stored replay responses keep the hash as it was when they were written, which is the correct "stored result" behaviour. So on an upgraded node the hash changes as a **displayed and reported value only**: no check fails, and no state is refused. The one visible effect is on whoever kept the old value, for example the R10 acceptance evidence, which records "effective public config hash".

**Options:**

| | Option | Upgrade effect | Cost |
|---|---|---|---|
| A | Accept it. Apply the patch as is; `PUBLIC_HASH_VERSION` and `SCHEMA_VERSION` stay 1. | The hash of an unchanged Step 1 document changes once, at upgrade. | None in code. Write in the contract that a hash is comparable only between nodes running the same schema table. This is what E1.13 already implies. |
| B | Leave a field out of the canonical text while it equals its default, **only for fields added after Step 1**. Tag each such field "since schema 1.1", for example. | The Step 1 hash is stable. | A future change to one of those defaults would no longer change the hash, which contradicts the second half of E1.13's check. Adds a per-field rule to the canonical form, so needs `PUBLIC_HASH_VERSION` 2 or a precisely documented v1 extension. |
| C | Hash only the fields the document sets explicitly. | Stable. | The hash would no longer describe the effective configuration. Two nodes with the same effective config could hash differently. Contradicts E1.13 outright. |
| D | Bump `SCHEMA_VERSION` to 2 with the new fields. | The hash changes, as in A, and every stored Step 1 document then fails to parse until it is migrated. | Needs a TOML migration path in the controller. Far more cost than A for no benefit. |

My reading: A is the only option consistent with E1.13 as written. B is the only one that keeps the hash stable. The choice is the lead's.

## Public items added

### `stratum-node-core`

| Item | Signature | What it is |
|---|---|---|
| `UnverifiedRequest` | `pub struct UnverifiedRequest` (private fields) | A header that has been decoded and structurally parsed but **not verified**. |
| `UnverifiedRequest::parse` | `fn parse(authorization: &str, policy: &RequestPolicy) -> Result<Self, VerifyRequestError>` | Size limit, scheme, base64 and structural event checks; no event ID recomputation, no signature check. |
| `UnverifiedRequest::claimed_author` | `fn claimed_author(&self) -> DidNostr` | The `pubkey` the header names, unverified (gate decision 6). |
| `UnverifiedRequest::claimed_event_id` | `fn claimed_event_id(&self) -> EventId` | The `id` the header states, unverified and not recomputed. |
| `UnverifiedRequest::verify` | `fn verify(self, expected: &ExpectedRequest<'_>, now: UnixTime) -> Result<VerifiedRequest, VerifyRequestError>` | Full verification, body included; identical to `verify_request`. |
| `UnverifiedRequest::verify_without_body` | `fn verify_without_body(self, target: &RequestTarget<'_>, now: UnixTime) -> Result<BodyUncheckedRequest, VerifyRequestError>` | Everything except the body digest. |
| `verify_request_without_body` | `fn verify_request_without_body(authorization: &str, target: &RequestTarget<'_>, now: UnixTime, policy: &RequestPolicy) -> Result<BodyUncheckedRequest, VerifyRequestError>` | One-call form of the above. |
| `RequestTarget` | `pub struct RequestTarget<'a> { pub method: &'a str, pub url: &'a str }`, `const fn new` | Method and URL with no body slot, so a caller cannot pass a body that would be ignored. |
| `BodyUncheckedRequest` | `signer()`, `event_id()`, `created_at()`, `claimed_payload() -> Option<Sha256Digest>` | The result of body-less verification; the payload is the signer's claim only. |
| `PodPath` | `pub struct PodPath` (private fields); `Clone, Eq, Ord, Hash, Debug, Display, FromStr, AsRef<str>, Serialize, Deserialize` | A validated pod request path. Deserialisation runs `parse`. |
| `PodPath::parse` | `fn parse(path: &str) -> Result<Self, ParsePodPathError>` | Allow-list first, then the shape rules. |
| `PodPath::pod_root` | `fn pod_root(owner: &DidNostr) -> Self` | `/pods/<pk>/`. |
| `PodPath::owner` | `fn owner(&self) -> DidNostr` | The key in the path. |
| `PodPath::is_root_acl` | `fn is_root_acl(&self) -> bool` | Exactly `/pods/<pk>.acl`. |
| `PodPath::is_container` | `fn is_container(&self) -> bool` | Ends in `/`. |
| `PodPath::as_str` | `fn as_str(&self) -> &str` | The path text. |
| `PodPath::join` | `fn join(&self, child: &str) -> Result<Self, ParsePodPathError>` | Appends a relative child to a container; the result is re-validated as a whole. |
| `PodPath::acl_path` | `fn acl_path(&self) -> Option<Self>` | The sibling ACL; `None` for an ACL resource. |
| `ParsePodPathError` | `#[non_exhaustive] enum { NotAPodPath, ForbiddenCharacter, DotSegment, EmptySegment, NotAContainer }` | Why a path is not a `PodPath`. |
| `ParsePodPathError::is_not_a_pod_path` | `fn is_not_a_pod_path(&self) -> bool` | `true` means a 404, `false` means a 400. |
| `is_valid_pod_query` | `fn is_valid_pod_query(query: &str) -> bool` | The query string, without its `?`, uses only the path set plus `= & % +`. |
| `AdmissionClaim` | `pub struct AdmissionClaim` (fields plus exact bytes); no serde, as for `ClaimBody` | The redemption body. |
| `AdmissionClaim::new` | `fn new(fields: AdmissionFields) -> Self` | Serialises once, compact, members in the order purpose, node, subject, invitation, notice_sha256. |
| `AdmissionClaim::parse` | `fn parse(bytes: &[u8]) -> Result<Self, ParseAdmissionError>` | Strict; keeps the bytes as given. |
| `AdmissionClaim::check` | `fn check(&self, expected_node: &DidNostr, signer: &DidNostr, expected_notice: &Sha256Digest) -> Result<(), CheckAdmissionError>` | Node, then subject against signer, then notice. |
| `AdmissionClaim` accessors | `as_bytes`, `into_bytes`, `fields`, `node`, `subject`, `invitation`, `notice_sha256` | As on `ClaimBody`. |
| `AdmissionFields` | `pub struct { node, subject, invitation, notice_sha256 }` | Input to `new`; named fields so the two DIDs cannot be swapped by position. |
| `ADMISSION_CLAIM_PURPOSE` | `const &str = "stratum.admission.v1"` | |
| `ParseAdmissionError` | `#[non_exhaustive] enum { WrongPurpose, Malformed }` | |
| `CheckAdmissionError` | `#[non_exhaustive] enum { NodeMismatch, SubjectMismatch, NoticeMismatch }` | |
| `InvitationId` | 16 bytes, through `hex_bytes_type!`: `from_bytes`, `as_bytes`, `to_hex`, `Display`, `Debug`, `FromStr`, `From<[u8;16]>`, serde | Lowercase hex on the wire. |
| `ADMISSION_NOTICE_V1` | `const &str` | The notice text (below). |
| `admission_notice_v1_sha256` | `fn admission_notice_v1_sha256() -> Sha256Digest` | Its digest, pinned by a test. |
| `MemberState` | `#[non_exhaustive] enum { Reserved, Provisioned, Active, Cancelled }`; `as_str`, `Display`, `FromStr`, serde as lowercase strings | |
| `MemberState::holds_slot` | `fn holds_slot(self) -> bool` | Reserved, provisioned or active (E2.4). |
| `ParseMemberStateError` | `#[non_exhaustive] enum { Unknown }` | |

All of these are re-exported from the crate root and listed in the crate docs and the README overview.

### `stratum-node-config` (in the tree)

- The `storage.state_dir` description now says the running state directory is given on the daemon's command line, not read from this field, and that the node reports `degraded` if the field is set to a different directory.
- The `secrets.pod_admin_key_ref` description now says the field is reserved and not read, because the node generates the pod administration key itself. The `Config::pod_admin_key_ref` rustdoc says the same.
- Descriptions are not part of the canonical text, so neither change affects the hash. The pinned hash test still passes against `d2a4cf51…`.

### `stratum-node-config` (Appendix A patch, not applied)

- The six schema rows, all `live`, with the ranges and defaults from the brief. `membership` is a new section between `federation` and `limits`.
- Accessors `max_tenants() -> u32`, `invitations_enabled() -> bool`, `invitation_ttl_secs() -> u32`, `max_pod_body_bytes() -> u32`, `admission_requests_per_minute() -> u32` and `min_pod_free_bytes() -> u64`, plus a private `Lookup::u64`.
- Tests: field set and classes, value types, inclusive range boundaries with their messages, defaults and read-back (including a value above `u32` for `min_pod_free_bytes`), the canonical text and hash re-pinned, and the new fields added to the "every public field changes the hash" test.
- The README overview line.
- With the patch applied, I ran: `cargo clippy -p stratum-node-config --all-targets -D warnings` (clean), `cargo test -p stratum-node-config` (all pass), and `cargo test --workspace --no-fail-fast` (50 test binaries, all `ok`), plus `cargo fmt --all -- --check` and `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` (both exit 0). I then reversed the patch with `git apply -R`. The new pinned hash `7d5336b0a5bf2e4e09e283839bb715dc215143bb6d4a53267307d6a3c82d0f30` was computed outside the crate with `printf … | sha256sum`.

## Decisions the contract did not settle

1. **The body-less result has its own type, `BodyUncheckedRequest`, not `VerifiedRequest`.** The brief asked for "the same `VerifiedRequest`" but also for a name that carries the unverified status. A `VerifiedRequest` whose `payload()` is unverified is exactly the value that gets passed to code that trusts `payload()`. A distinct type with `claimed_payload()` makes that mistake a compile error. `signer`, `event_id` and `created_at` have the same meaning on both types.
2. **The body-less check does not require `payload` to be present or absent.** I followed the brief's list: at most one `payload` tag, well formed if present. The Step 1 rule "mandatory with a body, refused without one" needs knowledge of the body, so it stays with the pod server. A gate that wants it can check `claimed_payload().is_some()` against whether the request has a `Content-Length`.
3. **`UnverifiedRequest` keeps the `RequestPolicy` given to `parse`.** The same policy then governs the clock window at verification, so a caller cannot pair one size limit with a different window by accident. `verify_request` is now `UnverifiedRequest::parse(..)?.verify(..)`.
4. **Event parsing was split internally** (`ParsedEvent`, crate-private) into structural checks and verification (ID recompute, then BIP-340). The order of errors is unchanged: size, scheme, base64, JSON shape, id, pubkey, sig encoding, empty tag, unsupported character, ID mismatch, bad signature, kind, tags, URL, method, payload, time. The existing `tests/request.rs` (39 tests) and `tests/event.rs` pass **without edits**, which shows the existing verifier's behaviour did not change.
5. **A 64-hex key that is not a valid curve point is `NotAPodPath` (404).** No such member can exist, and treating it as a 400 would reveal key validity for nothing.
6. **What follows the key must be `/` or exactly `.acl`.** Anything else is `NotAPodPath`: `/pods/<pk>` with no slash, `/pods/<pk>x`, `/pods/<pk>.acl/`, `/pods/<pk>.acl/y` and 65 hex digits.
7. **Allow-list before shape.** `/pods/<UPPER>/a%20` is 404, not 400, matching gate decision 1's order. Within the shape checks the order is character, then dot segment, then empty segment.
8. **`acl_path` returns `None` for an ACL resource.** That covers the root ACL and any non-container whose name ends in `.acl`, including the inner `/pods/<pk>/.acl` that listings show. A *container* named `a.acl/` is still a container, and its ACL is `a.acl.acl`.
9. **`join` refuses a non-container** (`NotAContainer`, a shape error) and an empty child (`EmptySegment`). A child starting with `/` becomes `//`, so it is also `EmptySegment`.
10. **`is_valid_pod_query` is a function, not a type.** The gate forwards the query verbatim and only ever compares it byte for byte, so there is no invariant worth carrying in a type. An empty query is valid.
11. **The admission claim keeps its exact bytes and has no serde**, as `ClaimBody` does. A purpose that is a string but the wrong one is `WrongPurpose`. Any other deviation is `Malformed`, including a non-string purpose, duplicates, trailing data, an `npub` instead of a DID, and uppercase hex. `check` takes the verified signer, not an "expected subject", so the subject-equals-signer rule from the wire contract is enforced inside the type.
12. **The notice text** is pure ASCII with no trailing newline, so a client that JSON-decodes the notice route's string and hashes its UTF-8 bytes gets the same digest. A test checks that round trip. The pin was computed by retyping the text into `printf '%s' … | sha256sum`, not by running the function. The text:

    > Before you join this Stratum node, please note three things. First, the operator of this node can read the data in your pod while it is stored on the node. Second, backups of this node hold your pod data, encrypted to recipients the operator chose; whoever holds the key for one of those recipients can read it. Third, once the node is served on its public origin, Cloudflare terminates TLS for it and can read your pod traffic in transit. By signing your admission request you confirm that you have read this notice.

    SHA-256: `1607dc552d2d8122ad5bd06854145a183abeaf1ea8eb432aa3f437779e47aecd`.
13. **`MemberState` serde goes through `FromStr`**, so the text form has one source, and it parses case-sensitively. `holds_slot()` was added because E2.4's capacity rule is pure, and putting it here stops the controller and the gate counting differently.
14. **`limits.min_pod_free_bytes` uses maximum `i64::MAX`** (the brief gave no upper bound) and a `u64` accessor. In the patch.

## Problems found in the contract

1. **E2.11 contradicts the allow-list.** E2.11 lists `/pods/<pk>.acl/y` among the paths "the gate does forward". The allow-list in "Fixed design choices" ("exactly `/pods/<pk>.acl`") and the brief both make it a 404. `PodPath` follows the allow-list, and a test pins `/pods/<pk>.acl/y` as `NotAPodPath`. E2.11's list needs that entry removed, or turned into a refusal case. I see no reason to forward it: the pod server would treat it as a path below a resource.
2. **The brief's property "the owner is the literal second segment" fails for the root ACL**, whose second segment is `<pk>.acl`. The property test states it as "the second segment is exactly `<pk>` or `<pk>.acl`".
3. **"If `storage.state_dir` is set to something else" is ambiguous (E2.26, and the description I wrote to match it).** The config crate only exposes *effective* values: `ConfigDocument::value` and `Config::state_dir` fill in the default `/var/lib/stratum/state` when the document omits the field. Nothing tells a caller whether the field was written.
   - If the controller compares the effective value with `--state-dir`, a node started with any other directory and an untouched document reports `degraded`. The deploy README's example does exactly that: `--state-dir /work/state`. The HP image does not, because it uses `/var/lib/stratum/state`, the default.
   - If "set" means "written in the document", the config crate needs a small new API, for example `ConfigDocument::is_explicit(path) -> bool`. That would be in my scope, but I have not added it without the lead's choice.
   - Either way the description I wrote ("if this field is set to a different directory") stays accurate. Only the controller's check differs.
4. **The public-hash question above.** It is not an error, but E1.13's "a default-only change in a new schema version changes it" and the brief's "must not change merely because the binary was upgraded" cannot both hold once a field is added. One of them has to give.

## Tests

| Crate | Target | Tests |
|---|---|---|
| core | `tests/unverified.rs` (new) | 10 |
| core | `tests/pod_path.rs` (new) | 11 (4 property tests: a structured generator with 2,048 cases, an arbitrary-string property, a well-formed-acceptance property and a 404-classification property) |
| core | `tests/admission.rs` (new) | 8 |
| core | `src/pod_path.rs` unit | 1 |
| core | `tests/error_traits.rs` | 1, now listing the five new error types |
| core | doctests | 28, including one per new public item that has an example |
| both crates | `cargo test -p stratum-node-core -p stratum-node-config` | 298 passed, 0 failed, across 23 test binaries |
| workspace | `cargo test --workspace --no-fail-fast` | 645 passed, 0 failed, across 50 test binaries |

The structured generator builds paths from a prefix, a key, the suffix after the key, and segments drawn from good and bad sets. I measured it with a temporary test file (deleted afterwards) that ran the strategy deterministically: **351 of 2,048 generated paths are accepted**, 150 of them root ACLs and 201 inside a pod. So "accepted implies confined" is tested on real accepted paths, not left vacuous. Separately, `well_formed_paths_are_accepted` asserts that every path built from good parts is accepted.

## Gate output (final lines, read)

`cargo fmt --all -- --check` (exit 0, no output):
```
(no output)
```

`cargo clippy --workspace --all-targets -- -D warnings` (exit 0):
```
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.22s
```

`cargo test -p stratum-node-core -p stratum-node-config` (exit 0; 298 passed, 0 failed across 23 binaries; final lines, the core doctests):
```
   Doc-tests stratum_node_core
test result: ok. 28 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.47s
```

`cargo test --workspace --no-fail-fast` (exit 0; 50 binaries, 645 passed, 0 failed; final lines):
```
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.36s
```

`RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` (exit 0):
```
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.55s
   Generated /home/devuser/workspace/.tmp/target-shared/doc/stratum_controller/index.html and 7 other files
```

## Appendix A: the six config fields as a patch

This applies to the current working tree (`git apply --check` passes). Extract it and apply it with:

```sh
sed -n '/^```diff$/,/^```$/p' docs/evidence/step-2/shared-types-build.md | sed '1d;$d' | git apply
```

```diff
diff --git a/crates/stratum-node-config/src/schema.rs b/crates/stratum-node-config/src/schema.rs
index 68d0c9c..fd95bda 100644
--- a/crates/stratum-node-config/src/schema.rs
+++ b/crates/stratum-node-config/src/schema.rs
@@ -509,6 +509,41 @@ static FIELDS: &[FieldDescriptor] = &[
         apply_class: ApplyClass::Live,
         rule: None,
     },
+    FieldDescriptor {
+        path: "membership.max_tenants",
+        value_type: ValueType::Integer {
+            min: 1,
+            max: 10_000,
+        },
+        default: StaticDefault::Int(8),
+        description: "Largest number of tenants the node admits. Members that are \
+            reserved, provisioned or active count against it; a cancelled member does not. \
+            A redemption that would exceed it is refused and its invitation stays issued. \
+            Lowering it below the current count admits nobody new and removes nobody.",
+        apply_class: ApplyClass::Live,
+        rule: None,
+    },
+    FieldDescriptor {
+        path: "membership.invitations_enabled",
+        value_type: ValueType::Boolean,
+        default: StaticDefault::Bool(true),
+        description: "Whether the administrator may issue invitations and invitees may \
+            redeem them. Turning it off refuses both; existing members keep working.",
+        apply_class: ApplyClass::Live,
+        rule: None,
+    },
+    FieldDescriptor {
+        path: "membership.invitation_ttl_secs",
+        value_type: ValueType::Integer {
+            min: 60,
+            max: 2_592_000,
+        },
+        default: StaticDefault::Int(604_800),
+        description: "Lifetime, in seconds, of an invitation issued without an explicit \
+            expiry: 604800 is seven days. At least 60 and at most 2592000 (30 days).",
+        apply_class: ApplyClass::Live,
+        rule: None,
+    },
     FieldDescriptor {
         path: "limits.max_body_bytes",
         value_type: ValueType::Integer {
@@ -530,6 +565,42 @@ static FIELDS: &[FieldDescriptor] = &[
         apply_class: ApplyClass::Live,
         rule: None,
     },
+    FieldDescriptor {
+        path: "limits.max_pod_body_bytes",
+        value_type: ValueType::Integer {
+            min: 1024,
+            max: 1_073_741_824,
+        },
+        default: StaticDefault::Int(16_777_216),
+        description: "Largest request body, in bytes, the gate accepts on a pod route: \
+            16777216 is 16 MiB. A larger body is refused with 413 before it is forwarded. \
+            At least 1024 and at most 1073741824 (1 GiB).",
+        apply_class: ApplyClass::Live,
+        rule: None,
+    },
+    FieldDescriptor {
+        path: "limits.admission_requests_per_minute",
+        value_type: ValueType::Integer { min: 1, max: 6000 },
+        default: StaticDefault::Int(30),
+        description: "Largest number of redemption requests the gate passes to the node \
+            per minute. Requests over the limit are refused with 429 and a Retry-After \
+            header.",
+        apply_class: ApplyClass::Live,
+        rule: None,
+    },
+    FieldDescriptor {
+        path: "limits.min_pod_free_bytes",
+        value_type: ValueType::Integer {
+            min: 0,
+            max: i64::MAX,
+        },
+        default: StaticDefault::Int(1_073_741_824),
+        description: "Free space, in bytes, below which the pod volume counts as low: \
+            1073741824 is 1 GiB. While it is low the gate refuses every pod write with 507 \
+            and reads continue. Zero turns the check off.",
+        apply_class: ApplyClass::Live,
+        rule: None,
+    },
 ];
 
 #[cfg(test)]
@@ -577,6 +648,7 @@ mod tests {
                 "backup",
                 "secrets",
                 "federation",
+                "membership",
                 "limits"
             ],
             "section order"
diff --git a/crates/stratum-node-config/src/config.rs b/crates/stratum-node-config/src/config.rs
index 5fa39ca..ffa8416 100644
--- a/crates/stratum-node-config/src/config.rs
+++ b/crates/stratum-node-config/src/config.rs
@@ -59,8 +59,14 @@ pub struct Config {
     age_recipients: Vec<String>,
     pod_admin_key_ref: Option<SecretRef>,
     federation_egress_enabled: bool,
+    max_tenants: u32,
+    invitations_enabled: bool,
+    invitation_ttl_secs: u32,
     max_body_bytes: u32,
     max_outstanding_challenges: u32,
+    max_pod_body_bytes: u32,
+    admission_requests_per_minute: u32,
+    min_pod_free_bytes: u64,
 }
 
 impl Config {
@@ -88,7 +94,13 @@ impl Config {
             pod_admin_key_ref: non_empty(v.str("secrets.pod_admin_key_ref")?).map(SecretRef),
             federation_egress_enabled: v.bool("federation.egress_enabled")?,
             max_body_bytes: v.u32("limits.max_body_bytes")?,
+            max_tenants: v.u32("membership.max_tenants")?,
+            invitations_enabled: v.bool("membership.invitations_enabled")?,
+            invitation_ttl_secs: v.u32("membership.invitation_ttl_secs")?,
             max_outstanding_challenges: v.u32("limits.max_outstanding_challenges")?,
+            max_pod_body_bytes: v.u32("limits.max_pod_body_bytes")?,
+            admission_requests_per_minute: v.u32("limits.admission_requests_per_minute")?,
+            min_pod_free_bytes: v.u64("limits.min_pod_free_bytes")?,
         })
     }
 
@@ -143,6 +155,36 @@ impl Config {
     pub fn max_outstanding_challenges(&self) -> u32 {
         self.max_outstanding_challenges
     }
+
+    /// Returns `membership.max_tenants`, in `1..=10000`.
+    pub fn max_tenants(&self) -> u32 {
+        self.max_tenants
+    }
+
+    /// Returns `membership.invitations_enabled`.
+    pub fn invitations_enabled(&self) -> bool {
+        self.invitations_enabled
+    }
+
+    /// Returns `membership.invitation_ttl_secs`, in `60..=2592000`.
+    pub fn invitation_ttl_secs(&self) -> u32 {
+        self.invitation_ttl_secs
+    }
+
+    /// Returns `limits.max_pod_body_bytes`, in `1024..=1073741824`.
+    pub fn max_pod_body_bytes(&self) -> u32 {
+        self.max_pod_body_bytes
+    }
+
+    /// Returns `limits.admission_requests_per_minute`, in `1..=6000`.
+    pub fn admission_requests_per_minute(&self) -> u32 {
+        self.admission_requests_per_minute
+    }
+
+    /// Returns `limits.min_pod_free_bytes`; zero means the check is off.
+    pub fn min_pod_free_bytes(&self) -> u64 {
+        self.min_pod_free_bytes
+    }
 }
 
 /// Typed lookup of effective values by schema path.
@@ -194,6 +236,22 @@ impl<'v> Lookup<'v> {
             .ok_or_else(|| Self::mismatch(path, "a boolean"))
     }
 
+    /// A non-integer is [`ValidationErrorKind::WrongType`]; a negative
+    /// integer is [`ValidationErrorKind::OutOfRange`].
+    fn u64(&self, path: &'static str) -> Result<u64, ValidationError> {
+        let i = self
+            .get(path)?
+            .as_integer()
+            .ok_or_else(|| Self::mismatch(path, "an integer"))?;
+        u64::try_from(i).map_err(|_| {
+            ValidationError::at(
+                ValidationErrorKind::OutOfRange,
+                path,
+                format!("must be between 0 and {}", i64::MAX),
+            )
+        })
+    }
+
     /// A non-integer is [`ValidationErrorKind::WrongType`]; an integer
     /// outside `u32` is [`ValidationErrorKind::OutOfRange`].
     fn u32(&self, path: &'static str) -> Result<u32, ValidationError> {
diff --git a/crates/stratum-node-config/tests/schema.rs b/crates/stratum-node-config/tests/schema.rs
index b88de10..af52a46 100644
--- a/crates/stratum-node-config/tests/schema.rs
+++ b/crates/stratum-node-config/tests/schema.rs
@@ -55,8 +55,14 @@ fn step_one_field_set_and_classes() {
             ("backup.age_recipients", ApplyClass::Live),
             ("secrets.pod_admin_key_ref", ApplyClass::Restart),
             ("federation.egress_enabled", ApplyClass::Live),
+            ("membership.max_tenants", ApplyClass::Live),
+            ("membership.invitations_enabled", ApplyClass::Live),
+            ("membership.invitation_ttl_secs", ApplyClass::Live),
             ("limits.max_body_bytes", ApplyClass::Restart),
             ("limits.max_outstanding_challenges", ApplyClass::Live),
+            ("limits.max_pod_body_bytes", ApplyClass::Live),
+            ("limits.admission_requests_per_minute", ApplyClass::Live),
+            ("limits.min_pod_free_bytes", ApplyClass::Live),
         ],
         "field set"
     );
@@ -135,6 +141,48 @@ fn value_types_match_the_brief() {
         ValueType::SecretRef,
         "secret"
     );
+    assert_eq!(
+        ty("membership.max_tenants"),
+        ValueType::Integer {
+            min: 1,
+            max: 10_000
+        },
+        "tenants"
+    );
+    assert_eq!(
+        ty("membership.invitations_enabled"),
+        ValueType::Boolean,
+        "invitations"
+    );
+    assert_eq!(
+        ty("membership.invitation_ttl_secs"),
+        ValueType::Integer {
+            min: 60,
+            max: 2_592_000
+        },
+        "ttl"
+    );
+    assert_eq!(
+        ty("limits.max_pod_body_bytes"),
+        ValueType::Integer {
+            min: 1024,
+            max: 1_073_741_824
+        },
+        "pod body"
+    );
+    assert_eq!(
+        ty("limits.admission_requests_per_minute"),
+        ValueType::Integer { min: 1, max: 6000 },
+        "admission rate"
+    );
+    assert_eq!(
+        ty("limits.min_pod_free_bytes"),
+        ValueType::Integer {
+            min: 0,
+            max: i64::MAX
+        },
+        "free bytes"
+    );
     assert!(schema().field("node.nope").is_none(), "unknown path");
 }
 
diff --git a/crates/stratum-node-config/tests/validation.rs b/crates/stratum-node-config/tests/validation.rs
index cac8cf7..402ff4f 100644
--- a/crates/stratum-node-config/tests/validation.rs
+++ b/crates/stratum-node-config/tests/validation.rs
@@ -227,6 +227,110 @@ fn integer_ranges_are_inclusive() {
     );
 }
 
+#[test]
+fn step_two_integer_ranges_are_inclusive() {
+    accepts("[membership]\nmax_tenants = 1\ninvitation_ttl_secs = 60\n");
+    accepts("[membership]\nmax_tenants = 10000\ninvitation_ttl_secs = 2592000\n");
+    accepts(
+        "[limits]\nmax_pod_body_bytes = 1024\nadmission_requests_per_minute = 1\nmin_pod_free_bytes = 0\n",
+    );
+    accepts(
+        "[limits]\nmax_pod_body_bytes = 1073741824\nadmission_requests_per_minute = 6000\nmin_pod_free_bytes = 9223372036854775807\n",
+    );
+    let cases = [
+        (
+            "[membership]\nmax_tenants = 0\n",
+            "membership.max_tenants",
+            "must be between 1 and 10000",
+        ),
+        (
+            "[membership]\nmax_tenants = 10001\n",
+            "membership.max_tenants",
+            "must be between 1 and 10000",
+        ),
+        (
+            "[membership]\ninvitation_ttl_secs = 59\n",
+            "membership.invitation_ttl_secs",
+            "must be between 60 and 2592000",
+        ),
+        (
+            "[membership]\ninvitation_ttl_secs = 2592001\n",
+            "membership.invitation_ttl_secs",
+            "must be between 60 and 2592000",
+        ),
+        (
+            "[limits]\nmax_pod_body_bytes = 1023\n",
+            "limits.max_pod_body_bytes",
+            "must be between 1024 and 1073741824",
+        ),
+        (
+            "[limits]\nmax_pod_body_bytes = 1073741825\n",
+            "limits.max_pod_body_bytes",
+            "must be between 1024 and 1073741824",
+        ),
+        (
+            "[limits]\nadmission_requests_per_minute = 0\n",
+            "limits.admission_requests_per_minute",
+            "must be between 1 and 6000",
+        ),
+        (
+            "[limits]\nadmission_requests_per_minute = 6001\n",
+            "limits.admission_requests_per_minute",
+            "must be between 1 and 6000",
+        ),
+        (
+            "[limits]\nmin_pod_free_bytes = -1\n",
+            "limits.min_pod_free_bytes",
+            "must be between 0 and 9223372036854775807",
+        ),
+    ];
+    for (body, path, message) in cases {
+        assert_eq!(single(body, path, Kind::OutOfRange), message, "{body}");
+    }
+    single(
+        "[membership]\ninvitations_enabled = \"yes\"\n",
+        "membership.invitations_enabled",
+        Kind::WrongType,
+    );
+}
+
+#[test]
+fn step_two_fields_default_and_read_back() {
+    let defaults = ConfigDocument::parse("schema_version = 1\n").expect("minimal");
+    let c = defaults.config();
+    assert_eq!(c.max_tenants(), 8, "tenants");
+    assert!(c.invitations_enabled(), "invitations");
+    assert_eq!(c.invitation_ttl_secs(), 604_800, "ttl");
+    assert_eq!(c.max_pod_body_bytes(), 16_777_216, "pod body");
+    assert_eq!(c.admission_requests_per_minute(), 30, "admission rate");
+    assert_eq!(c.min_pod_free_bytes(), 1_073_741_824, "free bytes");
+
+    let doc = ConfigDocument::parse(
+        "schema_version = 1
+[membership]
+max_tenants = 2
+invitations_enabled = false
+invitation_ttl_secs = 3600
+[limits]
+max_pod_body_bytes = 2048
+admission_requests_per_minute = 5
+min_pod_free_bytes = 5000000000
+",
+    )
+    .expect("valid document");
+    let c = doc.config();
+    assert_eq!(c.max_tenants(), 2, "tenants");
+    assert!(!c.invitations_enabled(), "invitations");
+    assert_eq!(c.invitation_ttl_secs(), 3600, "ttl");
+    assert_eq!(c.max_pod_body_bytes(), 2048, "pod body");
+    assert_eq!(c.admission_requests_per_minute(), 5, "admission rate");
+    assert_eq!(
+        c.min_pod_free_bytes(),
+        5_000_000_000,
+        "free bytes beyond u32"
+    );
+}
+
 #[test]
 fn node_name_rules() {
     accepts("[node]\nname = \"Node One ✓\"\n");
diff --git a/crates/stratum-node-config/tests/public_hash.rs b/crates/stratum-node-config/tests/public_hash.rs
index a246abb..3a647f0 100644
--- a/crates/stratum-node-config/tests/public_hash.rs
+++ b/crates/stratum-node-config/tests/public_hash.rs
@@ -23,9 +23,15 @@ fn canonical_text_of_the_defaults_is_pinned() {
         "schema_version = 1
 backup.age_recipients = []
 federation.egress_enabled = false
+limits.admission_requests_per_minute = 30
 limits.max_body_bytes = 262144
 limits.max_outstanding_challenges = 16
+limits.max_pod_body_bytes = 16777216
+limits.min_pod_free_bytes = 1073741824
 listen.address = \"127.0.0.1:7460\"
+membership.invitation_ttl_secs = 604800
+membership.invitations_enabled = true
+membership.max_tenants = 8
 node.canonical_origin = \"\"
 node.name = \"stratum\"
 storage.backup_dir = \"/var/lib/stratum/backups\"
@@ -75,7 +81,7 @@ fn public_hash_of_the_defaults_is_pinned() {
 }
 
 const PINNED_DEFAULT_HASH: &str =
-    "d2a4cf51f5b8422ea5adaeac44625c5008aa46cd108c3e6feb8438247d16ec23";
+    "7d5336b0a5bf2e4e09e283839bb715dc215143bb6d4a53267307d6a3c82d0f30";
 
 #[test]
 fn secret_reference_is_excluded_from_view_and_hash() {
@@ -116,6 +122,12 @@ fn changing_any_public_field_changes_the_hash() {
         Change::new("federation.egress_enabled", true),
         Change::new("limits.max_body_bytes", 1024),
         Change::new("limits.max_outstanding_challenges", 1),
+        Change::new("membership.max_tenants", 9),
+        Change::new("membership.invitations_enabled", false),
+        Change::new("membership.invitation_ttl_secs", 60),
+        Change::new("limits.max_pod_body_bytes", 1024),
+        Change::new("limits.admission_requests_per_minute", 31),
+        Change::new("limits.min_pod_free_bytes", 0),
     ];
     let public_fields = schema().fields().filter(|f| !f.is_secret_ref()).count();
     assert_eq!(changes.len(), public_fields, "one change per public field");
diff --git a/crates/stratum-node-config/README.md b/crates/stratum-node-config/README.md
index d85b041..97fddf8 100644
--- a/crates/stratum-node-config/README.md
+++ b/crates/stratum-node-config/README.md
@@ -24,6 +24,10 @@ environment or secret resolution.
   diff, a change list in schema order with secret references redacted, each
   change's apply class, the strictest class overall, and the validation
   errors of the result.
+- **Membership and pod limits.** `membership.max_tenants`,
+  `membership.invitations_enabled`, `membership.invitation_ttl_secs`,
+  `limits.max_pod_body_bytes`, `limits.admission_requests_per_minute` and
+  `limits.min_pod_free_bytes`, all applied live, with typed accessors.
 - **Public hash.** SHA-256 over a documented canonical encoding of the
   effective configuration with secret-reference fields removed, prefixed
   with a hash-format version.
```
