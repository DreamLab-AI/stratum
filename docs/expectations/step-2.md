# Step 2 expectations: gated membership, pods, tenant isolation, owner export

Source requirements: R02, R03 and R04 in [PRD](../design/PRD.md), and the pod part of R10; decisions D03, D04, D06, D08 and D12 in [ADR](../design/ADR.md). This file is the contract the Step 2 work is built and accepted against. An expectation is met only when its named check has been run and its output read. [Step 1](step-1.md) stays in force; this file adds to it.

Revision 2 (4 December 2026) incorporates a cross-vendor design review; the findings and their verdicts are in [step-2-design-review.md](step-2-design-review.md), and what each one changed is under [Contract changes](#contract-changes).

Facts about the pod server come from [reading its source](../evidence/step-2/solid-pod-rs-facts.md) and from [running it](../evidence/step-2/pod-spike.md).

## Status of this contract

A working draft that the build distils, on the same terms as Step 1: the build lead resolves internal tensions by the trust boundary and the simpler mechanism, edits the text and logs it under [Contract changes](#contract-changes). Only irreversible or owner-level choices go back to the owner.

## What Step 2 delivers, and what it leaves out

An administrator invites a person by their public identity. That person redeems the invitation with a request signed by their own key, gets a pod at `/pods/<64 lowercase hex>/`, and reads and writes it with requests signed by their own key. A second tenant cannot reach the first tenant's resources unless the first writes an access grant naming them. Each tenant can export their own pod. The pod server is the unmodified upstream `solid-pod-rs-server`, reachable only through `stratum-gate`.

Left out, with where it goes:

| Left out | Goes to |
|---|---|
| The public origin: Cloudflare Tunnel, TLS and the post-quantum handshake check | A later step, "Public origin". Step 2 runs on the host's loopback address under the fixed name `https://stratum.visionflow.info`. |
| A TLS transport in the `stratum` client | With the public origin. |
| Suspension, resumption, archive, grant withdrawal | Step 3 (R07). The gate already refuses anyone who is not an active member, and the directory lease below already bounds how long a removed member could keep access. |
| Reads without a signature, including resources an owner has made public | Step 3, with the profile document. Through the gate every pod request needs a signature from a member. |
| `POST` and `PATCH` on pods, percent-encoded paths | When a client needs them (Obsidian sync, Step 5). |
| A storage quota per tenant | Step 3. Step 2 stops all writes when the pod volume runs low. |
| A WebID profile document | Step 3, where R07 needs it. In Step 2 a tenant's identity is their `did:nostr`. |
| Browser clients, cross-origin requests, the notification socket | Not served by the gate in Step 2. |
| Pod history (Git marks) | Its own slice after Step 5 (decision Q7 in [the Step 5 contract](step-5.md#decision-record)). The pod data layout is the one the pod server's Git feature uses, so turning it on moves nothing. |
| "A peer attempting enrolment fails" (R02) | Step 4a, when peers exist. |

## Trust boundary

Step 2 adds remote callers. The gate treats every byte arriving on its listener as hostile, whether or not it carries a valid signature. The pod server is trusted to enforce access control on a request it receives, and is not trusted to be reachable by anyone but the gate and the controller. The gate is trusted for three things: the membership check, confining callers to pod and admission routes, and filtering headers. It is not trusted with any secret: it holds no key, no database and no state volume. Compromising it therefore exposes what those three things were hiding: the pod server's other routes, and any resource an owner has opened to the public. It does not let the attacker act as a tenant, because the pod server verifies every signature and ACL again. Any local user on the host can reach the loopback ports; every route that changes or reveals anything needs a signature. Root on the host, and therefore the administrator, can read pod data at rest (D12); the invitation says so.

## Processes and what each holds

| Process | Crate | Holds | Listens on |
|---|---|---|---|
| `stratumd` | `stratum-controller` | State volume, node key, pod admin key, read access to the pod data for backup | Loopback administrator API (Step 1); two Unix sockets in the run directory |
| `stratum-gate` | `stratum-gate` (new, unpublished) | Nothing durable. An in-memory copy of the member directory, a replay cache and a random boot identifier | The only listener a remote caller can reach |
| `solid-pod-rs-server` | upstream, pinned `=0.5.0-alpha.29`, default features | Pod data volume | A network with no route out, shared with the gate and the controller only |
| `stratum-pod-launch` | `stratum-pod-launch` (new, unpublished) | Nothing; it starts the pod server and is replaced by it | — |

## Fixed design choices

- **One canonical origin.** `node.canonical_origin` is the only origin a signed URL may name on the gate, whatever address the request arrived on. The gate and the pod server never read `Forwarded` or `X-Forwarded-*`. The pod server is started with `JSS_BASE_URL` and `JSS_PUBLIC_BASE_URL` both set to it and proxy trust off.
- **The gate is an allow-list.** It forwards `/pods/<64 lowercase hex>/…` and `/pods/<64 lowercase hex>.acl` to the pod server and `/api/v1/admission/…` to the controller. Every other path gets 404, including every other route the pod server mounts.
- **The gate parses, then builds.** It never relays the bytes it received. It parses one request under the strict grammar below, decides, and builds a new upstream request from the parsed form, so the request it checked is the request the pod server sees.
- **The gate verifies, the pod server verifies again.** The gate checks the signed event far enough to name the requester (kind, one `u`, one `method`, signature, event ID, ±60 s, `u` equal to the canonical origin followed by the path and query exactly as received). It does not hash the body; the pod server does. It forwards the `Authorization` header unchanged and never retries a request, because the pod server refuses an event it has already seen. Because the gate does not hash the body, someone who captured a signed write on the wire could spend its event at the gate with a different body, which the pod server would refuse; the original would then be refused as a replay. That needs capture on the wire, which is one reason the gate is not exposed beyond loopback before the public origin provides TLS.
- **Membership is checked on every request, for both ends.** The requester must be an active member and so must the owner of the pod in the path. The gate learns this from the controller, not from the request.
- **The member directory is pushed by long poll, and it is a lease.** The gate asks the controller for the directory on a Unix socket and the controller answers when it changes. Each controller start has a fresh random epoch and counts revisions from 1 within it; a gate that names a different epoch is sent the whole directory at once, so a restarted or restored controller always replaces what the gate holds. Every answer renews a 300 s lease. A controller restart therefore does not interrupt pod traffic, and a controller that stays down for more than five minutes closes pod routes (503) until it returns. A gate that has never received a directory answers 503.
- **Closed registration is structural.** `stratum-pod-launch` starts the pod server with an environment it builds from nothing: eight named variables and no others. The two settings that open registration cannot be inherited. The controller reads `openRegistrations` from the pod server's NodeInfo and reports `degraded` if it is ever true.
- **The controller has no ambient pod access over HTTP.** It calls one pod route, `POST /_admin/provision/<pk>`, with the pod admin key. It reads the pod data directory only to back it up, and writes it only in an offline restore.
- **Activation needs the owner.** The controller cannot prove the owner can use the pod without holding the owner's key, so the owner's client proves it: it writes and reads a probe resource through the gate, then confirms with a signed request.
- **`active` means the owner said so.** It records the owner's signed statement that a read and a write worked. The node has not observed it.
- **Invitations carry no secret.** An invitation is bound to one public identity and can only be redeemed by a request signed with that key, so the invitation identifier is a name, not a credential.
- **Redemption has no server-issued challenge.** The signed request is already fresh (±60 s), single-use (its event ID is stored) and bound to the canonical URL; its body names the node and the invitation; and the invitation is consumed in the same transaction. A separate challenge would add an unauthenticated route that creates state and proves nothing more.
- **A backup quiesces every writer, or fails.** Pod data changes through two doors: tenant writes through the gate, and the controller's own provisioning calls. A backup closes both, waits until each reports idle, and gives up if either cannot.
- **Everything runs as one unprivileged user** (UID and GID 65532) in every container, so files shared through a volume need no group arrangement and `0600` is enough.

## Expectations

| ID | Expectation | Check |
|---|---|---|
| E2.1 | The administrator can issue an invitation for one `did:nostr` with an expiry (default 7 days, at most 30), list invitations with their state (`issued`, `redeemed`, `expired`, `revoked`), and revoke one that is still `issued`. `membership.invitations_enabled = false` refuses new invitations and redemptions while existing members keep working. Every one of these is audited with actor, target, operation ID and outcome. | Route tests for each; audit records read back. |
| E2.2 | The invited identity redeems with one request signed by its own key over the canonical URL, whose body is the admission claim. One transaction consumes the invitation, reserves a slot, creates the membership as `reserved`, records the provisioning operation, stores the response under the request's event ID and appends the audit record. The response carries the operation ID. | Test reads all six effects after one redemption and none after a failed one. |
| E2.3 | Each of these fails and changes nothing: another key presenting the invitation, an expired invitation, a revoked one, a used one, an unknown one, a claim naming another node, a claim whose notice hash is not the node's, a claim with an unknown or missing member, a URL signed for another origin, a request outside ±60 s. To anyone but the invited identity every invitation refusal is the same status and body; the invited identity is told which of expired, revoked or used applies. | Table-driven test over every case, comparing responses and the store before and after. |
| E2.4 | Capacity is `membership.max_tenants`, counting `reserved`, `provisioned` and `active` members. Two redemptions racing for the last slot yield one membership; the loser gets 409 `capacity_exhausted` and its invitation is still `issued`. | Race test run many times. |
| E2.5 | The order on redemption is: verify the signature, look up a stored response by event ID and return it if there is one, and only then apply the freshness, invitation and capacity checks. So a client whose response was lost can resend the identical request and get the same answer, even after 60 s and although the invitation is now used. A different, valid redemption by an identity that already has a membership returns that membership's operation and consumes nothing. This is the Step 1 rule for repeated signed requests; E2.3's refusals apply to requests with no stored response. | Tests for the resend (including after the window) and for the second redemption. |
| E2.6 | The reconciler provisions every `reserved` member by calling the pod admin route with the lowercase key, checks the returned pod URL is exactly `<canonical origin>/pods/<pk>/`, and moves the member to `provisioned`. It runs at start and after each redemption, retries with backoff capped at 60 s, and shows the last failure to the administrator and to that tenant. The administrator can cancel a `reserved` member, which releases the slot and leaves the invitation used. | Tests with a pod stand-in that fails, then succeeds; with one that returns a different URL; cancel then redeem by another invitee. |
| E2.7 | The controller killed after the pod server created the pod and before the store recorded it reaches `provisioned` once after restart, with one audit record for the transition. | Kill-point test. |
| E2.8 | A `provisioned` member's own signed requests reach their own pod and nothing else. After the owner writes and reads a probe and confirms, the member is `active`. Confirming twice is harmless; confirming before `provisioned` is 409. A tenant can read only their own operation. | Tests through a real gate and pod server. |
| E2.9 | Through the gate, with tenants A and B active and C not a member: A and B each write `private/x.txt` and read back their own bytes. With no grant written, A's `GET`, `HEAD`, `PUT`, `DELETE`, container listing and ACL read against B's pod are each refused, and B's against A's. After A grants B read on A's pod, B can read and still cannot write; after A withdraws the grant, B is refused again. C is refused on every pod with 403. An unsigned request gets 401 with `WWW-Authenticate: Nostr`. | Matrix test through a real gate and pod server. |
| E2.10 | The gate refuses, without contacting the pod server: every path outside the allow-list (404), including `/_admin/provision/<pk>`, `/.pods`, `/api/accounts/new`, `/pods/check/<name>`, `/login/password`, `/pay/x`, `/proxy`, `/.well-known/solid` and `/.notifications`; an uppercase or short key (404); anything after a root ACL, such as `/pods/<pk>.acl/y` (404); a pod path holding any character outside `A–Z a–z 0–9 - . _ ~ /`, a `.` or `..` segment or an empty segment (400); a request that breaks the grammar below (400); a `Host` other than the canonical authority (421); an `Origin` other than the canonical origin (403); a method other than `GET`, `HEAD`, `PUT`, `DELETE` (405); `DELETE` of a root ACL `/pods/<pk>.acl` (405). | Table-driven test, written as raw bytes on a socket, with an upstream that records every request it receives; it must record none. |
| E2.11 | Paths the gate does forward mean the same to the pod server: for each of a plain resource, a container, a nested ACL, the root ACL, a name ending in a dot and a name containing `~`, the resource the pod server acts on is inside the pod of the key the gate checked. | Differential test against the real pod server. |
| E2.12 | On a forwarded request the gate sends the method, path, query, body and `Authorization` it parsed and a fixed set of other headers: `Content-Type`, `Content-Length`, `Accept`, `If-Match`, `If-None-Match`, `Range`. Nothing else the caller sent goes upstream, so `x-pod-admin-key`, `x-invite-token`, `Cookie` and forwarding headers cannot. From the response it removes `Set-Cookie` and every `Access-Control-*` header. | Recording-upstream test; a signed request carrying a correct admin key header provisions nothing. |
| E2.13 | An event is reserved in the gate's replay cache, atomically, before the request is sent upstream, and kept until 60 s after its `created_at`. A second presentation is refused (401), including one racing the first. When the cache is full the gate refuses new signed requests (503); it never evicts a live entry. For 60 s after it starts the gate also refuses an event dated before its own start. Only requests that pass the membership check are recorded. | Replay tests with injected time: concurrent duplicates, saturation, and across a simulated restart. |
| E2.14 | A change of membership reaches the gate without a restart. With the controller stopped, pod traffic for existing members continues for the lease and admission routes answer 503; when the lease runs out pod routes answer 503; when the controller returns, with a new epoch, the gate replaces its directory even though the new revision number is lower. A gate with no directory answers 503 on pod routes. | Tests with injected time and a controller stopped, restarted and replaced under traffic. |
| E2.15 | The redemption route at the gate is limited by `limits.admission_requests_per_minute`; over the limit is 429 with `Retry-After`. Requests are bounded: a body over `limits.max_pod_body_bytes` on a pod route is 413, over 64 KiB on an admission route is 413, a slow head or stalled body is closed, a caller that stops reading a response for 10 s is closed, at most 256 connections are served at once. | Limit tests. |
| E2.16 | The gate writes one JSON line per request to standard output with the time, method, route class, owner key, requester key, decision, status and byte counts. It never writes an `Authorization` value, a query string or a body. | Test captures the output across the E2.9 and E2.10 cases and searches it. |
| E2.17 | `stratum-pod-launch` waits for the canonical origin and the pod admin key to exist in the control directory, then replaces itself with the pod server, passing no arguments of its own or of its caller's, under exactly these variables: `JSS_HOST`, `JSS_PORT`, `JSS_ROOT`, `JSS_BASE_URL`, `JSS_PUBLIC_BASE_URL`, `SOLID_ADMIN_KEY`, `SOLID_ALLOWED_ORIGINS`, `RUST_LOG`. Started with `JSS_OPEN_REGISTRATION=true`, `JSS_INVITE_ONLY=false` and `JSS_CONFIG` in its own environment, the pod server it starts still reports `openRegistrations: false`, answers 403 to a well-formed `POST /.pods` and creates nothing. The launcher refuses any flag it does not define, so nothing on its command line can reach the pod server. | Test with a stand-in child that prints its environment and arguments; test against the real pod server. |
| E2.18 | The pod admin key is 32 random bytes in hex. The controller creates it in the control directory with mode `0600` if it is absent and never rewrites one that exists. It is never served over HTTP, never logged and absent from every backup. The gate cannot read it. | Secret-search test as E1.12; the Compose file gives the gate no mount that contains it. |
| E2.19 | `/readyz` gains `pod`: `null` when the node runs without pods, otherwise `{"reachable":bool,"version":str\|null,"open_registrations":bool\|null,"free_bytes":int\|null}`. The node is `degraded` when the pod server reports open registration or a version other than the pinned one. It also gains `build`, the workspace version and the SHA-256 of the lock file the image was built from. | Tests with a pod stand-in for each state. |
| E2.20 | When free space on the pod volume falls below `limits.min_pod_free_bytes` the directory says so and the gate answers 507 to every pod write until space returns. Reads continue. | Test with an injected free-space reading. |
| E2.21 | `stratum export` walks the caller's own pod over signed requests and writes a `.tar.zst` archive and, beside it, a manifest listing every entry's path, size, SHA-256 and content type and the archive's SHA-256. It resolves each listed child against the listing's address and follows it only if the result is on the canonical origin, obeys the gate's path rules and lies under the caller's own pod root; it does not follow redirects. It fetches the root ACL, and for every container and resource it asks for the ACL beside it and records which exist. A's export holds A's bytes and none of B's, and unpacks to the same bytes that were written. The archive is put in place first and the manifest last, so a manifest beside an archive always describes it; a failure between the two leaves an archive with no manifest. Without `--force` neither name is ever replaced. The export is not a snapshot: an entry that changes or vanishes during the walk is reported, and the walk stops at 100,000 entries or 64 GiB. | Test against a real gate and pod server with two tenants, a nested ACL on a container and one on a resource; a stand-in listing that names a foreign pod, another origin, a dot segment and a redirect. |
| E2.22 | `stratum backup` on a node with pods takes the controller's writer lock (one backup at a time; the reconciler, repair and cancel wait, and a provisioning call in flight finishes first), pauses pod writes at the gate, and waits for the gate to report itself drained. It then snapshots the store and archives the whole pod data directory, encrypted to the backup recipients, and resumes. The signed manifest covers the pod archive. Reads continue throughout. | Test with a write held open across the pause and a redemption arriving during it. |
| E2.23 | The backup fails with 503 `gate_unavailable`, writes nothing and resumes writes if any of these holds: the gate does not report drained within 90 s; the gate that answers is not the one that was paused (its boot identifier changed); the gate reports itself tainted, meaning it started within the last 60 s or a forwarded write ended in the last 60 s without an answer from the pod server. A gate holds a write permit, taken under the same lock that tests the pause, from before it sends a write upstream until the pod server has answered; it does not abandon the upstream request when the caller disconnects. | Tests for each cause, including a caller that disconnects mid-write and a request racing the pause. |
| E2.24 | `stratumd restore` runs with the node, gate and pod server stopped. It validates the store, the keystore and the pod archive in staging before installing any of them, installs the pod archive into an empty pod data directory, and on failure leaves every destination untouched. It rejects an archive entry that is not a regular file or directory, that would land outside the directory, or that repeats a name, and stops at 1,000,000 entries or the size the manifest states. `verify-restore` also checks that every `provisioned` or `active` member has its pod directory and root ACL, and refuses to report success without `--pod-data-dir` when the backup has a pod archive or the store has such members. A backup with no pod archive restores only if its store holds no members. | Restore tests including hostile archives and a failure after staging. |
| E2.25 | `stratum member repair <did>` runs provisioning again for that member. It restores a root ACL that is missing and leaves one that exists alone, so it does not undo an ACL the owner wrote badly; the owner, who cannot remove their own control, fixes that themselves. | Test against the real pod server: delete, repair, read; an owner narrows their ACL and widens it again. |
| E2.26 | A Step 1 database opens under the Step 2 binary and is migrated in one transaction; a database newer than the binary still refuses to start. | Migration test from a stored Step 1 database. |
| E2.27 | `stratum` gains `invite create\|list\|revoke`, `member list\|repair\|cancel`, `join`, `pod ls\|get\|put\|rm\|acl` and `export`. Tenant commands take the canonical origin and a `--connect <host:port>` to reach it over plain HTTP on a local address; they sign the canonical URL. An `https://` origin without `--connect` is refused with a message that the remote transport arrives with the public origin. `join` shows the notice, checks that the node it reached is the node the invitation names, and writes and reads the probe before it confirms. | End-to-end test driving the real binary against a real gate and pod server. |
| E2.28 | The published crates go to `0.1.0-alpha.2` on the Step 1 terms (E1.17). The deployment builds them from crates.io, builds the pod server from crates.io at the exact pinned version with its packaged lock file and a recorded archive hash, and embeds dependency information in every binary with `cargo-auditable`. | The Step 1 lock-file and hash checks, extended; the builder stage finds the dependency section in each binary. |
| E2.29 | On the HP, as one Compose project on loopback: the node, the gate and the pod server start from fresh volumes; the administrator is bound; two throwaway tenants are admitted; E2.9, E2.21 and E2.22 pass against the deployment; a backup is restored into fresh volumes by the one-off restore service and `verify-restore` passes; stopping the controller does not interrupt a tenant's reads and writes; the pod server's port is not reachable from the host; the HP's own addresses expose no Stratum listener. | Run on the HP, output kept under `docs/evidence/step-2/`. |

## Membership states

| State | Meaning | Gate |
|---|---|---|
| `reserved` | Invitation consumed, slot held, pod not yet confirmed created | Refused |
| `provisioned` | Pod server created the pod | The owner's requests to their own pod only |
| `active` | The owner stated that a read and a write worked | Admitted as requester and as owner |
| `cancelled` | The administrator cancelled a `reserved` member | Refused; holds no slot |

A pod directory the pod server created for a member who was then cancelled stays on disk, unreachable through the gate. Removing it is Step 3 (archive).

## Gate request grammar

The gate serves HTTP/1.1 only. It refuses with 400, before any other decision, a request that has: a target not in origin form (an absolute URL, `*`, or an authority); more than one `Host`, `Authorization`, `Content-Length`, `Content-Type` or `Origin` field; a `Transfer-Encoding` field; a `Connection` field naming anything but `keep-alive` or `close`; an `Upgrade` or `Expect` field; a header section over 16 KiB. A `PUT` must carry `Content-Length`. The query string is forwarded as received and may hold only characters from the path set plus `= & % +`.

## Gate decisions, in order

For `/pods/…`:

1. Grammar → 400. Path outside the allow-list → 404. Path shape → 400.
2. `Host` and `Origin` → 421 or 403.
3. No directory, or its lease has run out → 503.
4. Method → 405; `DELETE` of a root ACL → 405.
5. `Authorization` missing or not a well-formed event → 401 with `WWW-Authenticate: Nostr`.
6. The event's author is not `active`, and is not a `provisioned` owner addressing their own pod → 403. No signature is verified for a key that is not in the directory.
7. Signature, event ID, kind, tags, URL, method or time fails → 401.
8. The owner in the path is not `active` (or the `provisioned` requester themselves) → 404.
9. A declared length over `limits.max_pod_body_bytes`, or over the whole body budget → 413, decided from `Content-Length` with nothing read; so an unsigned or non-member request with an oversized length gets its 401 or 403, not 413. Reserve the body's length from the gate-wide body budget (512 MiB by default); no room → 503 with `Retry-After`. Read the whole body; a stall of 10 s or a body still arriving after 300 s → 408. The body is held once. Then read the clock again and test the lease again (expired → 503, as at step 3); for a write, under the same lock: writes paused → 503 with `Retry-After`; pod volume low → 507; otherwise take a write permit. The permit is held only while the pod server works, so a slow upload cannot delay a backup.
10. Read the clock again. Event already reserved, now more than 60 s past its time, or dated before the gate's start during its first 60 s → 401. For a pod mutation: dated more than 5 s ahead of the gate's clock, or dated at or before start + 5 s through start + 65 s → 401 (`before_start`, for one dated before the start) or 503 with `Retry-After` (one dated at or after the start: the gate has only just started) (`a_mutation_dated_more_than_five_seconds_ahead_is_refused_and_five_is_accepted`, `a_same_second_restart_does_not_let_the_boundary_event_replay`, `a_write_in_the_start_hold_is_told_to_retry_and_a_stale_one_is_refused`). The 503 for a correctly clocked write is decided before the body is read and before a rate token is taken, so it costs the member none (`a_write_refused_by_the_start_hold_costs_no_rate_token`). Cache full → 503. A request refused at step 9 has not spent its event and can be resent unchanged.
11. Send upstream, once. Release the permit and the budget when the pod server answers. No answer → 502 `bad_gateway`; too slow → 504 `gateway_timeout`.

Until the gate has its first directory it does not know the canonical origin, so it answers 503 to everything, admission routes included.

An active member can tell whether another public key is an active member, because step 8 answers 404 where the pod server would answer 403. Public keys are public; membership of the node is visible to its members.

For `/api/v1/admission/…`: grammar, `Host` and `Origin` as above, the rate limit on `redeem`, a 64 KiB body limit, then forward to the controller's tenant socket, which authenticates the request itself.

## Wire shapes

Conventions are those of Step 1. `pk` is 64 lowercase hex characters. Tenant routes are signed over `<canonical origin><path>`.

**Administrator routes** (loopback API, signed by the administrator):

| Route | Request body | 200 response body |
|---|---|---|
| `POST /api/v1/invitations` | `{"node":did,"operation_id":str,"subject":did,"expires_in":int}` | `{"invitation":hex,"subject":did,"expires_at":int,"origin":str,"node":did}` |
| `GET /api/v1/invitations` | — | `{"invitations":[{"invitation":hex,"subject":did,"state":str,"issued_at":int,"expires_at":int}]}` |
| `POST /api/v1/invitations/{invitation}/revoke` | `{"node":did,"operation_id":str}` | `{"invitation":hex,"state":"revoked"}` |
| `GET /api/v1/members` | — | `{"capacity":int,"used":int,"members":[{"did":did,"state":str,"pod_url":str,"operation_id":str,"reserved_at":int,"activated_at":int\|null,"last_error":str\|null}]}` |
| `POST /api/v1/members/{pk}/repair` | `{"node":did,"operation_id":str}` | `{"did":did,"state":str}` |
| `POST /api/v1/members/{pk}/cancel` | `{"node":did,"operation_id":str}` | `{"did":did,"state":"cancelled"}` |

An invitation identifier is 16 random bytes in hex.

**Tenant routes** (through the gate):

| Route | Auth | Request body | 200 response body |
|---|---|---|---|
| `GET /api/v1/admission/notice` | none | — | `{"node":did,"origin":str,"notice":str,"notice_sha256":hex}` |
| `POST /api/v1/admission/redeem` | the invited identity | the admission claim | `{"operation_id":str,"did":did,"state":str,"pod_url":str}` |
| `GET /api/v1/admission/operation` | a member | — | `{"operation_id":str,"did":did,"state":str,"pod_url":str,"last_error":str\|null}` |
| `POST /api/v1/admission/confirm` | a `provisioned` or `active` member | `{"node":did,"operation_id":str}` | `{"did":did,"state":"active","pod_url":str}` |

The admission claim is a JSON object with exactly these members, unknown ones rejected: `purpose` (`"stratum.admission.v1"`), `node`, `subject`, `invitation`, `notice_sha256`. `subject` must be the request's signer. `notice` is a fixed, versioned text in `stratum-node-core` stating that the node operator can read pod data at rest, that backups hold pod data encrypted to the operator's recipients, and that, once the public origin is in use, Cloudflare terminates TLS and can read pod traffic in transit. The notice route is static: it creates no state.

New error codes: `capacity_exhausted` 409, `invitation_refused` 403, `invitations_disabled` 403, `gate_unavailable` 503, `too_many_requests` 429, `misdirected_request` 421, `method_not_allowed` 405, `insufficient_storage` 507, `bad_gateway` 502, `gateway_timeout` 504, `pod_unavailable` 503 (the controller cannot reach the pod server for an operation that needs it).

**Controller sockets** (in the run directory, mode `0600`):

| Socket | Serves |
|---|---|
| `tenant.sock` | The tenant routes above, and nothing else. |
| `gate.sock` | `GET /internal/v1/directory`, and nothing else. |

The directory request carries, as query parameters: `gate` (the gate's boot identifier, 16 random bytes in hex, new at every gate start), `epoch` and `after` (the epoch and revision the gate has applied, absent on its first request), `drained` (`true` when writes are paused and the gate holds no write permit), `tainted` (`true` as E2.23 defines) and `wait` (seconds, at most 30).

The answer is `{"epoch":hex,"rev":int,"lease_secs":300,"canonical_origin":str,"pod_writes":"open"\|"paused"\|"low_space","members":[{"pk":hex,"state":"provisioned"\|"active"}],"limits":{"max_pod_body_bytes":int,"admission_requests_per_minute":int}}`. The controller answers at once when the gate's `epoch` is absent or not its own, or when `rev` is greater than `after`; otherwise when the directory changes or the wait ends. The revision is held in memory and counts every change the gate must see, including a pause; membership itself is read from the store. A gate whose `drained` changes re-sends its request at once.

**Control directory** (shared by the controller, read-write, and the pod container, read-only): `canonical-origin` (the origin and a newline, written when the node is configured) and `admin-key`.

**Configuration added** (`stratum-node-config`): `membership.max_tenants` (default 8, live), `membership.invitations_enabled` (default true, live), `membership.invitation_ttl_secs` (default 604800, at most 2592000, live), `limits.max_pod_body_bytes` (default 16 MiB, at most 50 MiB, which is the largest body the pod server itself accepts; live), `limits.admission_requests_per_minute` (default 30, live), `limits.min_pod_free_bytes` (default 1 GiB, live). `secrets.pod_admin_key_ref` is kept and not read: the node generates the key.

## Deployment

One Compose project, three services and a one-off. `node` and `gate` share a run volume for the sockets. `node` and `pod` share the control volume. `pod` owns the pod data volume, on its own named volume, which `node` mounts read-only. There are four networks, each joining two ends: `gate`–`pod` and `node`–`pod`, both internal, and one edge network each for `gate` and `node` that exists only to carry a published port, with address masquerading off so neither can connect outwards. `gate` and `node` share no network and talk only over the sockets, which `gate` mounts read-only. Only `gate` and `node` publish a port, both on `127.0.0.1` (7461 and 7460, each overridable so a second project can run beside the first). All three run read-only, as UID and GID 65532, with every capability dropped. A fourth service, `restore`, sits behind a Compose profile so it never starts by itself: it runs `stratumd restore` once, with the state and pod data volumes writable, while the other three are stopped.

## Rules for every crate

As Step 1. In addition: the gate has no dependency on `stratum-store` or `stratum-signer`; tests that need the real pod server are a named test target that fails, not skips, when the binary is absent, and CI runs it.

## Contract changes

| Change | Why |
|---|---|
| The public origin moves out of Step 2 into its own later step; Step 2 runs on loopback under the fixed canonical name | The owner parked external access on 4 December. Nothing in the gate depends on how bytes reach it, because it never trusts the address a request arrived on. |
| "`open_registrations = false`" in the design becomes "the pod server is started with neither opening setting, and NodeInfo confirms it" | It is the pod server's default, not a setting. |
| Paths outside the allow-list get 404 from the gate, where the design said 403 for three route families | An allow-list has one answer for everything it does not serve, and it does not reveal which routes the pod server mounts. The pod server's own 403 for closed registration is still checked, from inside. |
| A tenant receives a pod URL and their `did:nostr`; the WebID profile document moves to Step 3, and with it every read without a signature | The pod server's admin route creates no profile, and the ACL it writes names the `did:nostr` directly. D04's "a suspended owner's profile stays publicly readable" is a Step 3 behaviour. Until then a public ACL entry has no effect through the gate (R05). |
| The gate keeps no audit log; it writes a request log | It has no store by design. Membership changes are audited by the controller. |
| Activation is confirmed by the owner's client, not observed by the controller, and `active` is described as the owner's statement | The controller holds no tenant key and has no pod access over HTTP. Review C28: the text had claimed the pod was verified. R03's "working owner-signed read/write" is what the client does before it confirms; the acceptance test does it too. |
| The gate refuses `DELETE` of a root ACL, and the node gains `member repair` | Observed: an owner can delete `/pods/<pk>.acl` and lock everyone out, themselves included. |
| The root ACL is `/pods/<pk>.acl`; the gate's allow-list names it | Observed: the copy inside the pod at `/pods/<pk>/.acl` is not the one the pod server evaluates. |
| The pod admin key lives in the control directory, is created only when absent, and is not backed up | It is shared only between two processes on one host. A node restored onto fresh volumes makes a new one before the pod server starts (C23). |
| `image_digests` stays `null` for an image built on the host; `/readyz` reports `build` instead | A locally built image has no registry digest. Digests arrive when images are published. |
| Backup covers pod data from Step 2, encrypted to the backup recipients | A backup holding memberships without their pods would restore to a node that looks whole and is not. Review R02: a plain archive of every tenant's data contradicted D08 and D14. |
| The gate builds the upstream request from what it parsed, under a stated grammar, with a fixed list of forwarded headers | Review C03, C05: relaying bytes left room for the gate and the pod server to read one request two ways. An allow-list of headers replaces the list of headers to strip. |
| Pod paths are limited to unreserved characters, with no percent-encoding; methods to `GET`, `HEAD`, `PUT`, `DELETE` | Review C04, C13: nothing in Step 2 needs more, and each addition is another way for two parsers to disagree. |
| The redemption challenge is gone; the signed request is the proof | Review C26, C27: the challenge route created state without authentication, could be used to crowd out an invitee, and its replay rule contradicted the resend rule. The signed request already carries freshness, single use and the bound URL. D03's "signed single-use challenge" is met by the single-use signed request. |
| A resent redemption returns the stored response before any freshness or used-invitation check | Review C27: E2.3 and E2.5 contradicted each other. Same rule as Step 1. |
| The directory has an epoch per controller start and a 300 s lease | Review C18, C19: a restarted or restored controller could never get a gate to drop a stale directory, and a gate with no controller served it for ever. D04's "controller restarts never interrupt pod traffic" now reads "for up to five minutes". |
| A backup takes a controller writer lock, the gate holds write permits until the pod server answers, and a backup fails instead of proceeding when quiescence is uncertain | Review C14 to C17: the first design paused only the gate, treated an abandoned write as finished, and could not tell one gate from its replacement. |
| Restore runs as a one-off service with everything else stopped, and installs all parts or none | Review R01, C21: the node mounts pod data read-only, so the running node could not have restored it, and a partial restore could start serving. |
| Writes stop when the pod volume runs low; per-tenant quotas wait for Step 3 | Review R03: one tenant could fill the disk for everyone. The pod server's own quota feature is not in its default build. |
| The administrator can cancel a `reserved` member | Review C29: a provisioning failure would otherwise hold a slot until Step 3. |
| The export manifest is a file beside the archive | Review R04: a manifest inside the archive cannot hold the archive's hash. |
| The public configuration hash of every node changes when it is upgraded to Step 2, because the hash covers every field with its default filled in and Step 2 adds six | E1.13 already says a new default changes the hash. Nothing stores the hash; it is recomputed on every read, so only the value shown changes. |
| `storage.state_dir` stays unread and raises no warning | The configuration crate reports values with defaults filled in, so it cannot tell a field that was written from one that was not, and the field's description already says it is not read. |
| The gate checks the write pause and the body budget before it records the event; it has a gate-wide budget for buffered bodies | Found in the gate build: a write refused while paused had spent its event, so an honest resend was refused as a replay; and 256 connections could each buffer a full-size body. |
| Two identical requests signed in the same second are one event; the client spaces them | The event ID covers the time in whole seconds and not the signature. |
| Four narrow networks replace one shared internal network; the gate mounts the socket volume read-only | On one shared network the gate could reach the administrator API, and with a writable mount it could remove the controller's sockets. Neither path was needed. |
| A backup of a node with pods writes manifest format 2: the Step 1 files, `pods.tar.zst.age`, and a `pod_archive` member with entry and unpacked byte counts. A second backup while one runs is 409 `conflict` | Found by the end-to-end run: the client read only format 1 and refused a good backup. The counts are of what restore will write, so they are unpacked bytes. |
| The client's backup request allows 15 minutes | The node may wait 90 s for the gate before it answers; a 30 s limit reported a working node as unreachable. |
| The controller answers 503 `pod_unavailable` when an operation needs the pod server and cannot reach it; `/readyz` still says `ready` and reports the pod as unreachable in `pod` | Readiness is of the node's own API; a monitor reads `pod` for the pod server. |
| A cancelled member's key cannot be admitted again in Step 2 | One membership row per identity keeps every audit entry about a key pointing at one record. Re-admission arrives with member removal in Step 3. |
| The state directory must not itself be a mount point | Restore installs by renaming a sibling directory into place, which cannot cross a mount. The deployment mounts the parent. |
| Signed requests may carry a `["nonce", <32 hex>]` tag; the client will add one and stop spacing requests | Tested against every verifier, the unmodified pod server included: all accept the tag, and a nonce event is single-use exactly where any event is (`docs/evidence/step-2/e2e-build.md`). |
| The code review's findings are fixed (`step-2-code-review.md`): the gate tests the lease and the clock again after a slow upload and bounds writes to callers; backup checks the gate again after archiving, before anything is published; a late restore failure rolls back; an operation ID reused against a different invitation or member is 409 `conflict`; the directory route answers `GET` only | Cross-vendor review of the build, 20 findings, no blockers. Each fix has a test that failed first. |
| The canonical name is `https://stratum.visionflow.info`, not `stratum.visionclaw.pro` | The owner's choice, made before the operator's node admitted its first member. The name is configuration, not code: the tests and the earlier host trial used the old name and are unaffected. The public origin step will need DNS for the new name. |
| Accepted and stated, not fixed: an event captured on the wire can be spent at the gate with a different body (C06); an active member can tell who else is a member (R07); the export is not a snapshot (C10); a pod server that stalls past the 10 s provisioning timeout may finish that work after the controller has released its lock (K09); a backup runs to its end if the administrator disconnects, and writes stay paused until then (K16) | Each needs either TLS, which arrives with the public origin, or machinery out of proportion to a loopback deployment. |
| `limits.max_pod_body_bytes` is at most 50 MiB, not 1 GiB | Found in the Step 3 host trial: the pod server has its own fixed limit of 50 MiB, so a larger setting was accepted, honoured by the gate, and then refused with 413 by the pod server. The node now refuses a value the pod server cannot serve. |
