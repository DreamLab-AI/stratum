# stratum-node-core

The shared vocabulary of a Stratum node: who a principal is, what a signed request looks like, what a new owner signs to claim a node, what a tenant signs to join one, which pod paths exist, what an administrator sends to suspend or remove a member, and the one public profile each member has. It is published on crates.io so that the node, the official `stratum` client and any third-party client verify and sign exactly the same bytes.

The crate does no I/O at all. It never reads a clock, a random source, the environment, the filesystem or the network. The current time, the request the server received, the body bytes, the policy and the signing randomness are all passed in. That keeps every check deterministic and makes the crate usable anywhere, including in a browser.

Diagrams and the register of known limits: [PUB-01](../diagrams/published/01-node-core.md). The Step 3b-2 types are used end to end in [FLOW-07](../diagrams/flows/07-step3b2-system.md). The member lifecycle these types serve is drawn in [FLOW-04](../diagrams/flows/04-member-lifecycle.md).

## What it provides

| Item | Purpose |
|---|---|
| `DidNostr` | A `did:nostr` principal over a BIP-340 x-only public key. Built from bytes, 64 lowercase hex characters or an `npub`, and always checked to be a point on secp256k1. |
| `NostrSecretKey` | A secret key that can sign and nothing else. Parsed from hex or `nsec`, zeroised on drop, not cloneable or serialisable, and its debug output shows only the public principal. `sign_event` signs any event; `sign_request` builds the complete `Authorization: Nostr …` header for an HTTP request, and `sign_request_with_nonce` adds a `nonce` tag from 16 bytes the caller supplies, so identical requests signed in one second are distinct events. The crate reads no random source; the nonce and the auxiliary randomness are parameters. |
| `UnsignedEvent`, `SignedEvent` | NIP-01 events. A `SignedEvent` can only be obtained by parsing JSON whose ID recomputes correctly and whose signature verifies. |
| `verify_request`, `ExpectedRequest`, `RequestPolicy`, `VerifiedRequest` | The signed-request verifier. Given the raw header, the request as the server received it (method, trusted URL, body) and the current time, it returns the signer, the event ID, the signed time and the body digest, or the first check that failed. |
| `UnverifiedRequest`, `verify_request_without_body`, `RequestTarget`, `BodyUncheckedRequest` | Verification in two halves. `UnverifiedRequest::parse` decodes a header once and exposes the author and event ID it claims, before any signature is checked, so a proxy can look the author up first. `verify` completes it with the body; `verify_without_body` checks everything except the body digest, for a proxy that never sees the body, and returns only the claimed digest. `verify_request` is `parse` followed by `verify`. |
| `PodPath`, `is_acl_path`, `is_valid_pod_query` | A request path under the pod allow-list: `/pods/<pk>/…` or exactly `/pods/<pk>.acl`, with `<pk>` 64 lowercase hex naming a valid key, only the characters `A–Z a–z 0–9 - . _ ~ /`, no `.` or `..` segment, no empty segment and no percent-encoding. It gives the owner, whether the path is a container, whether it is an access-control resource, a validated `join`, and the sibling ACL of a resource or container. `is_acl_path` is the one ACL test the gate, signer, proxy and manifest validation share: no trailing slash and a last segment ending in `.acl`, case-sensitive. A path outside the allow-list and a path of a forbidden shape are distinct errors. |
| `AdmissionClaim`, `AdmissionFields`, `ADMISSION_NOTICE_V1`, `admission_notice_v1_sha256`, `MemberState`, `DirectoryMemberState` | Admission: the fixed notice a tenant reads, the claim body a tenant signs to redeem an invitation (purpose `stratum.admission.v1`, node, subject, invitation, notice digest, unknown members refused, exact bytes kept), and the six membership states `reserved`, `provisioned`, `active`, `cancelled`, `suspended` and `removed`. `AdmissionClaim::check` compares the node, the subject with the signer and the notice digest. `MemberState` has one predicate each for the sets the node acts on: `holds_slot` (capacity, which includes `suspended`), `may_provision` (repair and the reconciler) and `is_listed` (the gate's directory and the unsigned profile read). `DirectoryMemberState` is the gate's tolerant reading of a directory entry: an unknown name becomes `Unknown`, which admits nobody, instead of failing the whole document. |
| `MemberActionRequest`, `RemoveRequest`, `SuspendResponse`, `ResumeResponse`, `ArchiveResponse`, `RemoveResponse`, `MemberView`, `Enforcement`, `RemovalArchive` | The bodies of the administrator's suspend, resume, archive, remove and member-view routes. Requests refuse unknown members and serialise in declaration order, so a client signs the bytes it sends; responses ignore members they do not name. `RemoveRequest::require_archive` defaults to true and is written explicitly by the client. `Enforcement` is `enforcing` or `enforced`, and is never stored: a suspend answer reports what was true when it committed and `MemberView` the current value. `RemovalArchive` is an archive reference or the text `waived`. |
| `profile_card_path`, `profile_owner`, `profile_card`, `profile_acl`, `card_names_owner`, `PROFILE_CARD_RELATIVE`, `PROFILE_CONTENT_TYPE`, `PROFILE_MAX_BYTES` | The public profile document at `/pods/<pk>/profile/card`: its path, the gate's byte-exact matcher for an unsigned read (nothing decoded or normalised, so a query, a dot segment, a suffix or upper case all fail), the Turtle card and the two-rule ACL a client writes, and a conservative check that an existing card names its owner. The largest card served unsigned is 64 KiB. |
| `MemoryGrantRequest`, `MemoryGrantView`, `MemoryAccess`, `MemoryGrantState`, `MemoryGrantRevocation`, `is_valid_memory_namespace` | Memory access from a federated node (Step 4e), the grant. `MemoryGrantRequest` is the body of the member's signed `POST /api/v1/memory/grants`: this node, a trusted peer node, the grantee on that peer, 1 to 16 namespaces, `access` (`read` is the only value) and a required `expires_at`. `validate` takes the verified signer and the time and returns the namespaces as stored, sorted and each once; it refuses a grantee who is the grantor or the peer, a name that is empty, over 128 bytes, holds a control character or is `"*"`, and an expiry that is past or more than 90 days ahead. The grantor is the signer and never a body member. `MemoryGrantView` is the stored grant with its state and, once revoked, the reason. |
| `MemoryRequestEnvelope`, `MemoryRequestBody`, `MemoryOp`, `MemoryOperation`, `MemoryAnswer`, `MemoryAnswerStatus`, `MemoryResult`, `fit_memory_answer`, `is_memory_kind`, `MEMORY_REQUEST_KIND`, `MEMORY_ANSWER_KIND`, `MEMORY_FEDERATED_PATH` | The request and the answer. The grantee signs a NIP-98 authorisation for `POST <granting node's origin>/api/v1/memory/federated` over a `MemoryRequestBody` (both nodes, the grantor, `search` or `retrieve`, one namespace). `MemoryRequestEnvelope` carries that header (at most 2,048 bytes) and the exact body text (at most 1,024) as the content of a rumor of kind 24510. `MemoryAnswer` is the content of the answering rumor, kind 24511: a status of `ok`, `refused`, `stale`, `busy` or `unavailable`, and for `ok` alone the `truncated` flag and the results. `fit_memory_answer` drops results from the end until the content is within 4,096 bytes and sets `truncated`. **The two kind numbers are provisional**: they are in the ephemeral range and were not in the NIP kind registry on 8 December 2026. |
| `MemoryGrantList`, `MemoryGrantRevokeRequest`, `RemoteMemoryRequest`, `RemoteMemoryQueued`, `RemoteMemoryView`, `RemoteMemoryState`, `MAX_MEMORY_GRANT_LIST`, `MEMORY_REMOTE_PENDING_SECS`, `MEMORY_REMOTE_ANSWERED_SECS` | The member routes. `MemoryGrantList` answers `GET /api/v1/memory/grants` (the signer's newest 64); `MemoryGrantRevokeRequest` is the body of `POST /api/v1/memory/grants/{grant_id}/revoke`. On the asking node, `RemoteMemoryRequest` is the body of `POST /api/v1/memory/remote` (the grantee's signed header and body for the granting node, carried as they are), answered 202 with `RemoteMemoryQueued`; `RemoteMemoryView` answers `GET /api/v1/memory/remote/{rumor_id}`: `pending`, `answered` with the answer (shown once), or `expired` after 120 seconds. |
| `ErrorCode` | One definition, with its HTTP status, of the codes `suspended` (403), `archive_required` (409), `pod_data_present` (409), `app_forbidden` (403) and `rate_limited` (429), shared by the controller, the gate and the client. |
| `ClaimBody`, `ClaimFields` | The bootstrap claim body: nonce, node, claimant, expiry, base revision and the SHA-256 of the initial configuration text, kept as the exact bytes the server issued. |
| `EventId`, `Sha256Digest`, `ChallengeId`, `InvitationId`, `OperationId`, `Revision`, `UnixTime` | Identifiers with one canonical text form each, validated on construction and when deserialised. |
| `REQUEST_PROFILE_VERSION`, `CLAIM_BODY_VERSION`, `HTTP_AUTH_KIND` | Format version constants and the NIP-98 event kind (27235). |

Every public error type is `#[non_exhaustive]`, and no error carries text from the request, so refusals are safe to log.

## The signed-request profile

The verifier is stricter than NIP-98:

- the scheme is `Nostr` followed by standard padded base64, and the header is size-bounded (64 KiB by default);
- the event's ID and BIP-340 signature verify and its kind is 27235;
- there is exactly one `u` tag and one `method` tag, and at most one `payload` tag; duplicates are refused; other tags, such as a `nonce`, are ignored;
- `u` and `method` match the expected URL and method byte for byte (methods are case-sensitive);
- a request with a body, even an empty one, must carry a `payload` tag equal to the SHA-256 of the body, and a request without a body must not carry one;
- `created_at` is within 60 seconds of the server's time on either side. A policy may narrow this window but can never widen it.

## Invariants it holds

- A `DidNostr` is always a valid curve point, and a `SignedEvent` always has a verified ID and signature.
- Keys, digests and IDs have exactly one accepted text form (lowercase hex), so equal text means equal value.
- A signature is only ever made with the caller's auxiliary randomness. If the underlying curve library ever stopped using it in the expected way, signing fails rather than quietly substituting other data.
- Signing and verification are tested against the published BIP-340 vectors.
- A claim body is never re-serialised: the bytes that were issued are the bytes that are signed and compared. The same holds for an admission claim.
- A claimed author is never treated as a signer: `UnverifiedRequest` has no signer, and a verified type exists only after the signature verified.
- A `PodPath`'s owner is taken from the path and is always a valid key; an access-control resource has no ACL of its own.
- A memory answer whose status is not `ok` is written as `{"v":1,"status":"…"}` and nothing else, whatever its fields hold, so every refusal is the same bytes; a fitted answer is never over 4,096 bytes and is marked `truncated` exactly when a result was dropped.
- An unknown member state fails closed: `DirectoryMemberState` admits only `provisioned` and `active`, so an unknown or `suspended` member is refused in both roles.
- A removal records either an archive reference or the waiver, and the two cannot be mistaken: an event ID is never the text `waived`.
- `profile_owner` matches one exact byte string per pod, and `card_names_owner` never says yes to a card that is not Turtle in its accepted subset or that names any other `did:` identifier.

## What it deliberately does not do

- **It does not make a request single-use.** The same header verifies again until it leaves the 60-second window. The server must record each accepted event ID durably and refuse a repeat.
- **It does not choose the URL to compare against.** The caller must pass the URL it trusts, rebuilt from a validated `Host` and the request path, never the URL inside the token.
- **It does not prove a claim body came from the server.** `ClaimBody::check` looks only at expiry, node and claimant. A client can write and sign a body of its own that passes it. The server must also compare the received bytes with the challenge it stored under that nonce, and then consume the challenge, record the event ID, bind the administrator and commit the configuration in one transaction. The type's documentation lists the full procedure.
- **It does not enforce state transitions.** The table of moves between member states is documentation on `MemberState`; the store applies them.
- **It does not serve or fetch the profile.** It defines the path, the matcher and the texts; the gate serves the card and the client writes it. It does not parse Turtle in general: `card_names_owner` reads a subset and may say no to a card a full parser accepts.
- **It does not judge an invitation.** `AdmissionClaim::check` does not know whether the invitation exists, is issued or names the signer; the store decides that.
- **It does not hash a body it is not given.** `verify_without_body` returns the claimed digest unchecked; whoever receives the body must check it.
- **It does not enforce body fields.** Rules such as "every mutating body names this node and an operation ID" belong to the server.
- **It does not decide a memory request.** The memory types check shapes and bounds. Whether the peer is trusted, a grant exists, the grantor is in good standing and the grantee's signature verifies is the node's to decide; a `MemoryGrantRequest` that validates is not a grant.
- **It does not record a key suite.** A principal is a secp256k1 key with no suite label; any future migration to another signature scheme is not prepared for in this type.
- **Zeroising is best effort.** Temporary copies made while parsing a key are not all reachable, and memory dumps and swap are outside what it can promise.

## Step 3b-2 additions

Step 3b-2 shipped in alpha.4. The [two-daemon trial](../evidence/step-3/step-3b2-host-trial.md) records the host checks.

- **`manifest`.** `Manifest` and `ValidManifest` (validated against the node's `JobCeilings`, naming the member and the `ManifestRule` of a refusal), `JobLimits`, `MilliCpus` (a `cpus` decimal with at most three places), `ContainerGrant`, `ContainerPath`. Rules include: `max_body_bytes` required and at least 1; `memory_bytes` at least 6 MiB and a multiple of 4096; `tmp_bytes` below `memory_bytes`; every limit above zero and within its ceiling; one to eight distinct containers, each a container path under the pod and never an ACL (tested with a stand-in owner).
- **`grant`.** `OfferedGrant`: one Turtle authorisation per container (`acl:agent` the application key, `acl:default` the container, its modes), each hashed, joined by one blank line into the combined grant whose SHA-256 consent presents; `render_offered` builds it in manifest order.
- **`schedule`.** `Schedule`: an interval of 0 (manual) or 300 to 604,800 s, anchored at the activation time rounded down to the interval; `ended_periods` gives the period to run and the earlier ones to skip.
- **`installations`.** The wire bodies of the catalogue, installation, consent, run, withdraw, cleanup and resume routes, and the application routes.
- **`directory`.** `DirectoryAppKey` carries the key and its owner as hex.
- **`ErrorCode`** grows to 21 codes: `lease_revoked`, `outside_grant`, `key_disabled`, `no_window`, `outside_pod` (403), `lease_starting`, `lease_expired`, `busy`, `pod_auth_refused` (503), `payload_rule` (400), `application_unavailable`, `image_has_volumes`, `image_absent`, `workspace_unavailable`, `container_identity_conflict`, `create_expired` (409). Signer-internal codes and outcomes that are never an HTTP answer are not in the type.

Known limits: the schedule bounds and the container limit are defined here and again in the store. Step 3b-3 adds the workspace errors, including `workspace_present` and `workspace_in_use`.
