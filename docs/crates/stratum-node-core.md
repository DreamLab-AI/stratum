# stratum-node-core

The shared vocabulary of a Stratum node: who a principal is, what a signed request looks like, what a new owner signs to claim a node, what a tenant signs to join one, and which pod paths exist. It is published on crates.io so that the node, the official `stratum` client and any third-party client verify and sign exactly the same bytes.

The crate does no I/O at all. It never reads a clock, a random source, the environment, the filesystem or the network. The current time, the request the server received, the body bytes, the policy and the signing randomness are all passed in. That keeps every check deterministic and makes the crate usable anywhere, including in a browser.

Diagrams and the register of known limits: [PUB-01](../diagrams/published/01-node-core.md).

## What it provides

| Item | Purpose |
|---|---|
| `DidNostr` | A `did:nostr` principal over a BIP-340 x-only public key. Built from bytes, 64 lowercase hex characters or an `npub`, and always checked to be a point on secp256k1. |
| `NostrSecretKey` | A secret key that can sign and nothing else. Parsed from hex or `nsec`, zeroised on drop, not cloneable or serialisable, and its debug output shows only the public principal. `sign_event` signs any event; `sign_request` builds the complete `Authorization: Nostr …` header for an HTTP request, and `sign_request_with_nonce` adds a `nonce` tag from 16 bytes the caller supplies, so identical requests signed in one second are distinct events. The crate reads no random source; the nonce and the auxiliary randomness are parameters. |
| `UnsignedEvent`, `SignedEvent` | NIP-01 events. A `SignedEvent` can only be obtained by parsing JSON whose ID recomputes correctly and whose signature verifies. |
| `verify_request`, `ExpectedRequest`, `RequestPolicy`, `VerifiedRequest` | The signed-request verifier. Given the raw header, the request as the server received it (method, trusted URL, body) and the current time, it returns the signer, the event ID, the signed time and the body digest, or the first check that failed. |
| `UnverifiedRequest`, `verify_request_without_body`, `RequestTarget`, `BodyUncheckedRequest` | Verification in two halves. `UnverifiedRequest::parse` decodes a header once and exposes the author and event ID it claims, before any signature is checked, so a proxy can look the author up first. `verify` completes it with the body; `verify_without_body` checks everything except the body digest, for a proxy that never sees the body, and returns only the claimed digest. `verify_request` is `parse` followed by `verify`. |
| `PodPath`, `is_valid_pod_query` | A request path under the pod allow-list: `/pods/<pk>/…` or exactly `/pods/<pk>.acl`, with `<pk>` 64 lowercase hex naming a valid key, only the characters `A–Z a–z 0–9 - . _ ~ /`, no `.` or `..` segment, no empty segment and no percent-encoding. It gives the owner, whether the path is a container, a validated `join`, and the sibling ACL of a resource or container. A path outside the allow-list and a path of a forbidden shape are distinct errors. |
| `AdmissionClaim`, `AdmissionFields`, `ADMISSION_NOTICE_V1`, `admission_notice_v1_sha256`, `MemberState` | Admission: the fixed notice a tenant reads, the claim body a tenant signs to redeem an invitation (purpose `stratum.admission.v1`, node, subject, invitation, notice digest, unknown members refused, exact bytes kept), and the four membership states `reserved`, `provisioned`, `active` and `cancelled`. `AdmissionClaim::check` compares the node, the subject with the signer and the notice digest. |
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

## What it deliberately does not do

- **It does not make a request single-use.** The same header verifies again until it leaves the 60-second window. The server must record each accepted event ID durably and refuse a repeat.
- **It does not choose the URL to compare against.** The caller must pass the URL it trusts, rebuilt from a validated `Host` and the request path, never the URL inside the token.
- **It does not prove a claim body came from the server.** `ClaimBody::check` looks only at expiry, node and claimant. A client can write and sign a body of its own that passes it. The server must also compare the received bytes with the challenge it stored under that nonce, and then consume the challenge, record the event ID, bind the administrator and commit the configuration in one transaction. The type's documentation lists the full procedure.
- **It does not judge an invitation.** `AdmissionClaim::check` does not know whether the invitation exists, is issued or names the signer; the store decides that.
- **It does not hash a body it is not given.** `verify_without_body` returns the claimed digest unchecked; whoever receives the body must check it.
- **It does not enforce body fields.** Rules such as "every mutating body names this node and an operation ID" belong to the server.
- **It does not record a key suite.** A principal is a secp256k1 key with no suite label; any future migration to another signature scheme is not prepared for in this type.
- **Zeroising is best effort.** Temporary copies made while parsing a key are not all reachable, and memory dumps and swap are outside what it can promise.
