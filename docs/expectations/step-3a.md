# Step 3a expectations: suspension, removal, the profile document, a quota per tenant

Source requirements: the membership half of R07 in [PRD](../design/PRD.md); decisions D04, D10 and D12 in [ADR](../design/ADR.md); the items [Step 2](step-2.md) deferred to Step 3. This file is the contract the Step 3a work is built and accepted against. An expectation is met only when its named check has been run and its output read. Steps 1 and 2 stay in force; this file adds to them and [supersedes them in the places listed](#what-this-supersedes-in-step-2).

The facts this contract was written from are in [design-facts.md](../evidence/step-3/design-facts.md) and [profile-spike.md](../evidence/step-3/profile-spike.md).

## Status of this contract

Revision 5, after an independent design review ([step-3a-design-review.md](step-3a-design-review.md), 56 findings) and an experiment against the pod server. It is a working draft on the same terms as Step 2: the build lead resolves internal tensions by the trust boundary and the simpler mechanism, edits the text and logs it under [Contract changes](#contract-changes). Only irreversible or owner-level choices go back to the owner. How each review finding was answered is in [Review dispositions](#review-dispositions).

## Why Step 3 is split

The design's Step 3 joins two things that share no code: what the node does when a member must be stopped or leaves, and running an application for a member in an isolated container. The first needs only the controller, the gate and the client that Step 2 built. The second needs a second container daemon on the host, a signing service for application keys, a proxy and a runner. Step 3a is the first; [Step 3b](#what-step-3b-will-add) is the second and is built on it, because suspension must exist before there is running work for it to stop.

## What Step 3a delivers, and what it leaves out

An administrator can suspend a member without needing the member's key. Suspension denies every signed request by the member and every signed request to their pod. A suspended member can be resumed. A suspended member can be removed; the administrator can first take an encrypted archive of that member's pod. Removed data is deleted only by an explicit offline command after a period of grace, never automatically. A key whose data has been deleted can be invited again. A member's client writes a small public profile document into their pod that says which key owns it; anyone can read it without a signature, and suspension does not take it away. Each pod has a size limit.

Left out, with where it goes:

| Left out | Goes to |
|---|---|
| Applications, installations, grants to application keys, leases, the runner, the pod proxy, application keys in the signer | Step 3b. |
| Stopping a suspended member's running work and disabling their application keys | Step 3b, which adds those to the suspension procedure defined here. |
| D04's preview of an ACL change and verification by reading it back | Step 3b, with application grants, the first ACLs the node helps write. |
| D04's rotation of the pod administration key when the administrator changes | Not in Step 3a. Step 5, with transfer of administration. |
| `authority_rev` and anything bound to it | Step 4b, with the sessions it invalidates. Nothing in Step 3a would read the counter. |
| Reads without a signature, other than the profile document | With the public origin. A public entry a tenant writes in any other ACL still has no effect through the gate. |
| The persistent workspace volume per tenant | Storage in Step 3b; interactive use in Step 4b. |
| Importing an archive back into a pod; R07's "verified restore" of one member | Step 5, with full restore. Until then the owner writes their data back with `pod put`. |
| More than one gate | Its own step. Step 3a supports exactly one. |
| The public origin and TLS | Its own step, as before. |

## Trust boundary

Unchanged from Step 2, with one addition. The gate now forwards one kind of request that carries no signature: a `GET` or `HEAD` of a profile document. Such a request is treated as hostile like any other. The gate, not the pod server, confines it to one fixed path per pod. It carries no body and reaches the pod server with no `Authorization` field, so the pod server serves it only if an ACL makes that document public. An ACL the owner writes can make more of their pod public to the pod server; it never widens what the gate forwards.

The administrator can stop a member's access and can delete a removed member's data. The administrator still cannot act as a member: no step here gives the node a member's key or lets it write to a pod over HTTP.

Serving the profile tells any caller, member or not, that a key is a `provisioned`, `active` or `suspended` member. Step 2 disclosed membership only to members. This is accepted: a public profile is the purpose.

## Member states

| State | Meaning | Holds a slot | At the gate, as requester | At the gate, as owner of the pod in the path |
|---|---|---|---|---|
| `reserved`, `provisioned`, `active`, `cancelled` | As in Step 2 | As in Step 2 | As in Step 2 | As in Step 2 |
| `suspended` | The administrator stopped this member. Remembers whether it was `provisioned` or `active` | Yes | Refused, 403 | Refused, 403; the profile document is still served unsigned |
| `removed` | The administrator ended this membership | No | Refused, 403 | 404, as for a key that was never a member |

Transitions added: `provisioned` or `active` → `suspended` (suspend); `suspended` → the state it remembered (resume); `suspended` → `removed` (remove); `removed` or `cancelled` → `reserved` (a new invitation redeemed after the data was purged, or where no pod data was ever created). No other transition into or out of the new states exists. `reserved` is not suspended: the administrator cancels it, as in Step 2.

One row per key, as in Step 2. Each row gains:

- a **generation**, starting at 1 and raised by one on each re-admission;
- a **suspension number**, raised by one on each suspension within a generation;
- `purge_not_before`, set when the row becomes `removed` or `cancelled`.

Which states hold a slot is one definition, used by the store's count and by the code, and tested over every state. Whether repair may act on a member is a separate rule: repair and the reconciler refuse `suspended` and `removed` members before any external call.

## Fixed design choices

### Suspension

- **Suspension is a change to the directory.** The gate already refuses a requester who is not `active` and already learns membership by long poll. Suspending a member changes their state in the store and publishes a new directory revision in the same step. No new channel, no key and no pod write is involved.
- **Exactly one gate, and the newest wins.** The controller tracks one gate, by the boot identifier it sends. A poll from a new boot identifier takes over at once, so restarting the gate causes no outage. The identifier it replaced is refused from then on, so a gate process that somehow survived loses its lease and fails closed. For 310 seconds after the last answer sent to a replaced gate, no suspension is marked `enforced` by a poll: the replaced gate's lease may still be running.
- **Enforcement belongs to one suspension,** named by key, generation and suspension number. It is `enforcing` until one of these holds, and then `enforced`:
  - the gate has polled, in the current epoch, holding a revision at or after the one that first listed this suspension, while this suspension is still current;
  - 310 seconds have passed since the later of the controller's start and the last directory answer sent. The gate's lease runs for 300 seconds from the moment it sent the poll that the answer replies to, not from when it applied the answer, so no lease outlives the answer's sending by more than 300 seconds; 10 seconds are allowed for the two clocks running at different rates. By then a gate that never received the revision holds an expired lease and refuses every pod request with 503.
  Resume ends the suspension and its enforcement record; a later suspension starts again at `enforcing`. Enforcement is not stored: after a controller restart it is `enforcing` until the gate polls in the new epoch or 310 seconds pass. The gate measures its lease on a monotonic clock, and one deadline covers a poll's whole answer, head and body.
- **The gate tests membership twice.** Before the body, as in Step 2, and again after the body, when it takes the write permit: under the permit's lock it reads the requester's and the owner's state and the owner's `over_quota` from the directory it now holds. A write whose body was arriving when the suspension landed is therefore refused, not forwarded. A read counts as forwarded once it passes this re-test. A request that already holds a permit, or a read already forwarded, runs to its end and may take effect after the suspension. The gate's 60 second upstream deadline bounds its own wait for the response head; it does not stop the pod server's work.
- **What `enforced` does and does not mean.** After `enforced`, the gate admits no new signed request by or to the member. It does not mean earlier requests have ended. Archive therefore does not rely on it alone: it also pauses writes and waits for the gate to report itself drained and untainted, as backup does. Step 2's taint rule covers a write whose outcome the gate never learned.
- **403 for a suspended owner, 404 for a removed one.** This follows D04 and R07 and changes Step 2's rule for this one state. A removed key is indistinguishable from a stranger.
- **A suspended member's request against another pod is refused by the same rule,** whatever that pod's ACL says: the requester is not `active`.
- **Admission routes are closed to a suspended key.** `redeem` and `confirm` for a `suspended` key are 403 `suspended`, decided before any stored response is looked up. The key may still read `operation` for its own membership.
- **Unknown states fail closed, one member at a time.** A gate that reads a member state it does not know keeps the rest of the directory and refuses that member in both roles.

### The profile document

- **One fixed path,** ~~`/pods/<pk>/profile/card`~~ (since 0.1.0-alpha.16: `/pods/<pk>/profile/card.jsonld`), written by the owner's client as part of `join`, after the probe and before `confirm`; `stratum profile init` does the same for a member admitted before this step. The node does not write it and does not synthesise it.
- **The document** ~~is Turtle with one subject, `<#me>`, typed `foaf:Person`, with one further statement naming the owner's `did:nostr` identifier. Nothing else.~~ *(Replaced in 0.1.0-alpha.16: see [Amendment](#amendment-010-alpha16-2026-12-10-json-ld-profile).)*
- **The ACL** on it (~~Turtle~~, JSON-LD since 0.1.0-alpha.16) has exactly two rules, with the resource named by a root-relative IRI: the owner with read, write and control; everyone (`foaf:Agent`) with read. No `acl:default`. The pod server applies an ACL on one resource in place of the inherited one and refuses one that would remove the writer's control.
- **`profile init` does not overwrite.** If a card exists and names the owner, it is left alone and only a missing ACL is written. If a card exists and does not name the owner, the command reports the conflict and changes nothing unless `--replace` is given. Repeating it changes nothing.
- **Suspension keeps unsigned access to an existing public profile.** It does not create, repair or guarantee one: a member who never ran `profile init`, who deleted the card or who made it private has none. Writes to the card and its ACL are ordinary signed writes and are refused while suspended.
- **The gate confines the unsigned read.** The pod server serves the same document for `profile/./card`, `profile//card`, `profile/%2e/card` and `card?x=1`. The gate therefore compares the request target as received, byte for byte, with ~~`/pods/<64 lower-case hex>/profile/card`~~ `/pods/<64 lower-case hex>/profile/card.jsonld`, with no decoding and no normalisation. Any `%`, `?` (even a bare one), `#`, empty segment or dot segment fails the comparison.
- **Any `Authorization` field, even empty or malformed, selects signed processing.** An unsigned request that fails Step 2's decisions 1 to 4 (grammar, host, method, path) is refused by those decisions as before; one that passes them and is not the profile read is 401 as before.
- **The gate fixes what goes upstream and what comes back.** ~~Upstream: no `Authorization`, no body, `Accept: text/turtle` whatever the caller sent, no conditional or range fields, only the fixed forwarded fields. Back: for an upstream 200 whose content type is `text/turtle` and whose length is at most 64 KiB, the gate answers 200 with `Content-Type: text/turtle`,~~ *(Replaced in 0.1.0-alpha.16: see [Amendment](#amendment-010-alpha16-2026-12-10-json-ld-profile).)* Upstream: no `Authorization`, no body, `Accept: application/ld+json` whatever the caller sent, no conditional or range fields, only the fixed forwarded fields. Back: for an upstream 200 whose content type is `application/ld+json`, whose length is at most 64 KiB and which names exactly its owner, the gate answers 200 with `Content-Type: application/ld+json`, `Content-Length`, `ETag`, `Last-Modified`, `X-Content-Type-Options: nosniff`, `Content-Security-Policy: sandbox` and `Cache-Control: no-store`, and nothing else from upstream. Every other upstream answer, including a private or missing document, another content type or an oversize one, is 404. An upstream failure is 503 `pod_unavailable`. A caller without a key cannot tell a private profile from a missing one and never sees the pod server's `Link`, `Updates-Via` or `WAC-Allow` fields.
- **Unsigned reads are limited.** A profile exchange must finish within 10 seconds. At most 32 are in flight at once; a further one is 503. They take no write permit and spend no event, and count against the connection limit like any other request.

### Removal, archive, purge, re-admission

- **Removal is not deletion.** `removed` frees the slot and makes the pod unreachable at once. The data stays on disk until purged.
- **A pod on disk is a fixed set of names.** The pod server keeps a container's ACL and metadata beside the directory, not inside it. One pod is the directory `pods/<pk>/` under the pod data root and every regular file in `pods/` whose name is `<pk>` followed by a dot and a suffix (`<pk>.acl`, `<pk>.meta.json`, `<pk>.acl.meta.json`). Archive, purge, the quota measurement and the `pod_data_present` test all use this one definition, written once in the code. "Pod data" below means this set.
- **An archive is the administrator's copy,** taken by the controller from the pod data root the way a backup is, for one suspended member. It uses Step 2's pause: writes are paused at the gate, the gate reports drained and untainted, the pod data is read, writes resume. It is refused 409 while a backup or another archive runs. The result is a tar of that pod data, compressed and encrypted to the backup recipients with Step 2's `age` rules, and a sibling manifest signed by the node naming the node, the key, the generation, the suspension number, the entry count, the unpacked byte count and the ciphertext's hash and size. The owner's own copy is `stratum export`, which they must take before suspension.
- **An archive counts only for the suspension it was taken in.** `remove` with an archive required needs one whose generation and suspension number are the current ones. Resuming discards the claim, because the member may write afterwards.
- **Removing without an archive is a recorded decision.** `require_archive` defaults to true. Setting it false is part of the signed request; the audit entry records who waived it, and `purge` prints either the archive's manifest reference or the waiver before it deletes.
- **The grace is fixed at removal.** When a row becomes `removed` or `cancelled` the controller stores `purge_not_before`: that time plus `membership.removal_grace_days` as configured then, and never less than 120 seconds, which outlasts any signed request made under the old membership. Changing the setting later does not shorten a grace already given. The grace holds the pod data. It does not hold the member's workspace slot (Step 3b, `release-workspace`).
- **Purge is offline, explicit and delayed.** `stratumd purge` is a one-off command in its own container with no network. It runs with the controller, the gate and the pod server all stopped. `serve`, `restore` and `purge` share one exclusive lock on the state directory, so none can run beside another; stopping the gate and pod server is the operator's procedure, which the deployment guide gives as one command. Purge refuses unless the key is `removed` or `cancelled`, `purge_not_before` has passed, and the clock is not earlier than the last audit entry.
- **Purge deletes by descriptor, and can be resumed.** It opens `pods/` once and removes that key's pod data relative to that descriptor, never following a symbolic link and never crossing a mount point. It appends `purge.begun` to the audit chain before deleting and `purge.done` after the directory is synced. A run that finds `purge.begun` without `purge.done` finishes the job.
- **Purge deletes the live copy only.** Earlier backups and administrator archives still hold the data until the administrator deletes them. Purge does not certify deletion from every copy.
- **Tenant data is deleted only by an explicit act.** A tenant's own `DELETE`, `purge` and restore are the only things that remove pod data. No background process does.
- **Re-admission reuses the key's row, after purge.** A `removed` or `cancelled` key with no pod data on disk can be invited and admitted again; the row returns to `reserved` under the next generation. The test for pod data is made when the invitation is issued and again when it is redeemed. A cancelled key that never had pod data needs no purge.
- **Nothing from an earlier generation acts on a later one.** Removal and cancellation revoke every unredeemed invitation for that key. An invitation records the generation it admits. An operation ID is bound to its action, member and generation; reuse against another is 409. Every membership audit entry records the generation; entries written before this step are read as generation 1 and are not rewritten.
- **A returning key regains what others still grant it.** ACLs name keys. If member A's ACL still names B when B returns, B's new membership has that access. The node cannot read ACLs and so cannot list such grants; `remove` says so in its output, and members withdraw grants themselves.

### Quota

- **The quota is soft and sampled.** The gate cannot see how full a pod is, and the pod server offers no quota. The controller measures, and the gate refuses new writes once told. There is no bound in bytes on the overshoot: several bodies of up to 16 MiB can land within one measuring interval. A hard limit needs the filesystem, which Step 3b's workspace volume uses.
- **What is measured.** `pod_bytes` is the sum of the lengths of the regular files in the pod data, metadata files included. Links are not followed; a file with several hard links counts once. A member is over quota when `limits.pod_bytes_per_tenant` is above 0 and `pod_bytes` is strictly above it.
- **How it is measured.** One pod at a time, on a blocking worker, holding no store or directory lock. A round starts 60 seconds after the previous round ended, and a pod is also measured right after it is provisioned. A walk that takes over 90 seconds is logged as a warning. The measurement time and duration are shown by `member show`.
- **Stale results cannot clear the flag.** `over_quota` is stored. After a controller start it keeps its stored value until the first walk. A measurement carries the generation it was taken for; one for an earlier generation, or one that failed part way, changes nothing. A change of the flag publishes a directory revision and is audited.
- **What an over-quota owner can do.** `PUT` to their pod is 507, including a smaller replacement, an ACL and the profile. `GET`, `HEAD` and `DELETE` work. `DELETE` is still a write for Step 2's purposes, so a backup pause or low free space refuses it as before. The administrator can raise the limit. Suspension takes precedence over quota.

## Wire shapes

Conventions are those of Steps 1 and 2.

**Directory** (`GET /internal/v1/directory` on `gate.sock`). `members[].state` may also be `suspended`. Each member carries `over_quota` (boolean; absent means false). `removed`, `cancelled` and `reserved` members are not listed, as before.

A Step 2 gate cannot read a directory that lists a `suspended` member: it rejects the whole answer, keeps its old directory until the lease runs out, and then answers 503. So the gate is upgraded before the controller, and nobody is suspended until it is.

**Administrator routes** on the loopback API, each signed. Each `POST` takes an `operation_id` bound to the action, the member, the generation and the request body; a resend returns the stored response, and any mismatch is 409. Each is refused 409 `conflict` from a state the transition table does not allow.

| Route | Does | Answers |
|---|---|---|
| `POST /api/v1/members/{pk}/suspend` | `provisioned` or `active` → `suspended` | `{state, enforcement, directory_rev, suspension}`. The stored response is what was true then; `GET` is current. |
| `GET /api/v1/members/{pk}` | Reads one member. No `operation_id`; never stored | State, generation, suspension number, times, `enforcement`, `over_quota`, `pod_bytes`, when and how long the last measurement was, `purge_not_before`, archive reference if any |
| `POST /api/v1/members/{pk}/resume` | `suspended` → remembered state | `{state}` |
| `POST /api/v1/members/{pk}/archive` | Archives a `suspended` member whose suspension is `enforced` | Directory, entry and byte counts, manifest reference |
| `POST /api/v1/members/{pk}/remove` | `suspended` → `removed`. Body: `require_archive` (default true) | `{state, purge_not_before, archive}` where `archive` is the reference or `"waived"` |

`enforcement` is `"enforcing"` or `"enforced"`.

**Gate.** New refusal `suspended` (403). `insufficient_storage` (507) is reused for an over-quota pod.

**New error codes:** `suspended` 403, `archive_required` 409, `pod_data_present` 409 (invitation or redemption for a key whose old data has not been purged).

**Configuration.** `limits.pod_bytes_per_tenant` (default 10 GiB; 0 means no limit), `membership.removal_grace_days` (default 30; 0 allowed, subject to the 120 second floor). Both change the public configuration hash on upgrade, as in Step 2.

**Store.** Schema version 3. The migration rebuilds the member table in one transaction, keeping every existing constraint and adding the new states, `generation`, `suspension`, the remembered state, `over_quota` and `purge_not_before`. Each migration step writes its own literal version number. Existing audit records are kept byte for byte and one `store.migrated` entry is appended in the same transaction. A row already `cancelled` gets `purge_not_before` from its cancellation time and the grace configured at migration. Downgrade is not supported: a Step 2 binary refuses a version 3 database without changing it, and going back means restoring a backup taken before the upgrade with the Step 2 images.

## Gate decisions, changes to Step 2's list

- Between steps 4 and 5: a `GET` or `HEAD` with no `Authorization` field whose target is byte for byte ~~`/pods/<pk>/profile/card`~~ `/pods/<pk>/profile/card.jsonld` → if the owner is `provisioned`, `active` or `suspended` and fewer than 32 unsigned reads are in flight, forward as described under [The profile document](#the-profile-document); if the owner is in no such state, 404 with the same fields and body as the 404 for a private profile. The full request parser runs first, as for any request. A later request on the same connection is authenticated on its own.
- Step 6: a `suspended` author → 403 `suspended`. Any other author is treated as in Step 2.
- Step 8: a `suspended` owner → 403 `suspended`, for every signed request, the owner's own included and a signed request for the profile included. Otherwise an `active` owner, or a `provisioned` owner who is the verified requester, is admitted, as in Step 2; any other owner → 404.
- Step 9, for `PUT`, before any body is read and after Step 2's 413 from `Content-Length`: the owner is `over_quota` → 507 `insufficient_storage`. Bytes that arrived with the header are discarded.
- Step 9, after the body, under the permit lock: re-read requester state, owner state and `over_quota` from the directory now held. `suspended` or unknown → 403 `suspended`; `over_quota` on a `PUT` → 507. The permit is not taken and nothing is forwarded.
- A refusal of a `HEAD` request has no body on any route, so the reason shows only as the status and in the gate's log.
- A gate whose lease has run out answers 503 `gate_unavailable` on pod routes (logged as the decision `lease_expired`), as in Step 2. 403 `suspended` comes only from a gate that holds the revision.

## Expectations

| ID | Expectation | Check |
|---|---|---|
| E3a.1 | `stratum member suspend <did>` moves a `provisioned` or `active` member to `suspended`, raises the suspension number, audits actor, target, generation and operation, and publishes a directory revision in the same transaction. From any other state it is 409 and changes nothing. Resume, archive, remove, purge, re-admission and each change of `over_quota` are audited with the same fields. | Store and controller tests for every source state and every audited act. |
| E3a.2 | Enforcement is `enforcing`, then `enforced` when the gate polls holding the revision while that suspension is current, or 310 s after the later of controller start and the last answer. The gate's lease runs from the sending of the poll, shown by a gate test with a delayed answer. A poll after a resume does not mark the ended suspension enforced; a second suspension starts at `enforcing`. After a controller restart it is `enforcing` until the gate polls in the new epoch. A new gate boot identifier takes over at once and the replaced one is refused; a poll by the new gate does not mark a suspension enforced until 310 s after the last answer to the replaced one. | Controller tests with a scripted gate and a controlled clock: suspend, resume, poll; crash after commit before any poll; delayed answer; a gate restart just before and just after a suspension. |
| E3a.3 | From a gate holding the revision: every signed request by the suspended member, to any pod, is 403 `suspended`; every signed request by any member to the suspended member's pod is 403 `suspended`, the owner's signed read and write of their own profile included; none reaches the pod server. From a gate whose lease ran out, 503 `gate_unavailable`. `redeem` and `confirm` by a suspended key are 403 before any stored response is read. | Gate tests for each method, both directions, asserting the upstream saw nothing; controller tests for the admission routes. |
| E3a.4 | A request signed by suspended member B against A's pod is refused although A's ACL still grants B. | End-to-end: A grants B, B reads, B is suspended, B is refused, A's ACL is unchanged. |
| E3a.5 | Suspension needs no member key and sends nothing to the pod server. | End-to-end with the member's key file deleted before the suspension: a recording upstream sees zero requests during it, and the pod data hash is unchanged. |
| E3a.6 | A `PUT` whose body is still arriving when the gate takes the suspension is refused after the body and never forwarded; so is A's upload into B's pod. A request already forwarded completes. On the target host, with the gate connected and a control stream of successful requests running, the time from the controller's commit to the first 403 `suspended` is under 2 s for a request by the member and for a request to their pod. | Gate tests with an upload in flight in each direction (the gate tests drive the suspension mid-body, so each is refused after its body); the end-to-end run requires every upload refused 403 `suspended` and never forwarded, and at least one refused after its body: how many of the three are refused after the body rather than at the head depends on arrival order, which the gate does not expose. Timed run on the host. A replayed event does not count as the refusal. |
| E3a.7 | `stratum member resume <did>` returns the member to the state it had, `provisioned` or `active`, and their access and others' access to their pod work again. A grant another member withdrew during the suspension stays withdrawn. | End-to-end, once for each remembered state. |
| E3a.8 | Suspension and resumption survive a controller restart and a backup and restore. | Restart test. Restore tests for three fixtures: suspended; suspended then resumed to `provisioned`; suspended then resumed to `active`. Each checks the first directory, access and the pod data. |
| E3a.9 | A restore reinstates the membership the backup held, exactly. `verify-restore` and `restore` print every member with state and generation, so the administrator can see who must be suspended or removed again. The guide says to start the node, re-apply those, and only then start the gate. | Restore test from a backup taken before a suspension, before a removal and before a purge; the printed list; the guide. |
| E3a.10 | A suspended member holds their slot: with every slot used, suspending one does not let another join; removing one does. The store's count and the code's rule agree for every state. | Store tests, one racing a re-admission against another redemption for the last slot. |
| E3a.11 | `stratum join` writes the card and its ACL while `provisioned`, before confirming, with exactly the document and ACL described. `stratum profile init` does the same for an existing member, leaves a card that names the owner, reports a card that does not, and changes nothing on repeat. `stratum profile show <did>` reads any member's profile without a key. | Client tests comparing the parsed statements; an interrupted join resumed; a customised card; end-to-end reading it back unsigned. |
| E3a.12 | An unsigned `GET` or `HEAD` of exactly the profile path is served for a `provisioned`, `active` or `suspended` owner and is 404, with identical fields and body, for any other key. (Observed not to hold at alpha.20: on a node that lists browser origins the 404 for a member whose card does not name them carried `Vary: Origin` and the 404 for a key that is not a member did not; the cause has not been traced, and the difference could tell an observer a member's key from a non-member's. See the [forum run](../evidence/step-4f/alpha20-forum-tier-run.md#alpha20-forum-contract-notes).) With the pod's root ACL private, a neighbouring private file is refused. | Gate tests; end-to-end against the real pod server. |
| E3a.13 | Every other unsigned request is refused exactly as in Step 2. The raw-byte list includes ~~`card.acl`, `card/`, `Card`,~~ (since 0.1.0-alpha.16: the same with `.jsonld`, and the older `card` and `card.acl` too) `card.acl`, `card/`, `Card`, `profile/`, `card.meta`, `card.meta.json`, `profile//card`, `profile/./card`, `profile/x/../card`, `profile/%2e/card`, `card%00`, an upper-case key, a bare `?`, a query, a body, an empty `Authorization`, and every other method. With a public `acl:default` on `profile/`, unsigned requests for the listing and for neighbours are still refused by the gate. | Gate refusal table as raw bytes; end-to-end with the container ACL made public. |
| E3a.14 | The profile request reaches the pod server with no `Authorization`, no conditional or range field, ~~`Accept: text/turtle`~~ `Accept: application/ld+json` whatever the caller sent, and only the fixed forwarded fields. The answer always carries `Content-Type`, `Content-Length`, `X-Content-Type-Options: nosniff`, `Content-Security-Policy: sandbox` and `Cache-Control: no-store`; it carries `ETag` and `Last-Modified` only when the pod server sends them; on a node that lists browser origins it also carries the fields of FT20 (`Vary: Origin`, and for a listed origin the CORS fields); it carries no other field, apart from `Connection: close` when the gate closes the connection. A private card, a deleted card, a card stored with another content type, a card over 64 KiB and (since 0.1.0-alpha.16) a card that does not name exactly its owner are each 404. A 33rd concurrent unsigned read is 503; one that does not finish in 10 s is closed. A signed request after an unsigned one on the same connection is verified normally. | Gate tests inspecting the upstream request and the response; end-to-end with the ACL replaced by an owner-only one, with the card deleted, and with the owner changing the content type. |
| E3a.15 | While B is suspended, B's existing public profile is readable unsigned and every other resource of B's is refused. A member suspended before any profile existed has none, and the answer is 404. | End-to-end, both cases. |
| E3a.16 | `stratum member archive <did>` is refused unless the member is `suspended` and that suspension is `enforced`, and 409 while a backup or another archive runs. It pauses writes, waits for the gate to report drained, and writes one directory holding the encrypted archive and the signed manifest described. `stratumd verify-archive` checks the signer, the hash and size, a complete authenticated stream, Step 2's extraction limits, and the entry and byte counts. | Controller tests, including a write by another tenant held during the pause; end-to-end comparing the unpacked bytes with what the tenant wrote. |
| E3a.17 | `stratum member remove <did>` moves a `suspended` member to `removed`, frees the slot, stores `purge_not_before`, revokes that key's unredeemed invitations, and prints that other members' grants to the key are untouched. With an archive required it is 409 `archive_required` unless an archive exists for this generation and suspension number; archive, resume, write, suspend, remove is refused. A waiver is audited. A removed key is 404 as an owner and 403 as a requester and is not in the directory. | Store, controller and gate tests. |
| E3a.18 | `stratumd purge --member <did>` deletes exactly that key's pod data, auditing `purge.begun` and `purge.done`, and prints the archive reference or the waiver first. It refuses for a member in any state but `removed` or `cancelled`, before `purge_not_before`, when the clock is behind the last audit entry, and while `serve` or `restore` holds the state lock. It deletes nothing of any other key, including a key that is a prefix-neighbour by name. A purge killed between any two steps finishes when run again. | Controller tests: a symbolic link swapped in between check and delete, a nested mount, a neighbouring pod, each kill point, a grace changed to 0 after removal; end-to-end hash of the other tenant's pod before and after. |
| E3a.19 | No background process deletes pod data. Repair and the reconciler refuse `suspended` and `removed` members before any external call. | Review of every writer of the pod data path; a test that a removed member's data is intact after the grace with no purge run; repair tests. |
| E3a.20 | An invitation for a `removed` or `cancelled` key is 409 `pod_data_present` while any of its pod data exists, at issue and again at redemption. After purge it is accepted; the member joins under the next generation with an empty pod and a new profile. An invitation issued under generation 1 does not admit generation 2. An operation ID from generation 1 reused in generation 2 is 409. A cancelled key that never had pod data is admitted without a purge. | End-to-end across remove, purge and rejoin; store tests for the invitation, the operation ID and data appearing between issue and redemption. |
| E3a.21 | The controller measures each pod as described. A pod over the limit is `over_quota` in the next directory revision; the gate then answers `PUT` to it with 507 without reading a body, also for a `PUT` whose body was arriving when the flag landed, and still serves `GET`, `HEAD` and `DELETE`. Deleting below the limit clears it at the next measurement. A limit of 0 never sets it. A measurement for an earlier generation, or a failed one, does not clear it; a restart keeps it. Another tenant's writes are unaffected. | Controller tests with a controlled clock and a tree with hard links, links and metadata files; gate tests; end-to-end filling one pod. |
| E3a.22 | On the target host a pod of 1,000,000 small files is measured without holding up a suspension made during the walk. | Host trial. |
| E3a.23 | A Step 2 state database, and a Step 1 one, upgrade in place to the same schema a fresh database has: every member keeps their state and gains generation 1; the audit chain verifies from a checkpoint taken before the migration; a failure during the copy or the version update rolls everything back; a second open changes nothing. The Step 2 binary refuses the upgraded database and leaves it unchanged. | Migration tests on committed fixtures with members in every Step 2 state. |
| E3a.24 | A gate that reads a member state it does not know refuses that member in both roles and keeps serving the others. | Gate test with an invented state beside a valid member. |
| E3a.25 | Every new administrator route is refused without the administrator's signature. Each `POST` answers a resend with the stored response and is 409 for an operation ID reused with another action, member, generation or body. `GET /members/{pk}` is never stored and reports current enforcement. | Controller tests, as for Step 2's routes. |
| E3a.26 | Both configuration fields have the stated defaults and zero behaviour and change the public configuration hash. | Configuration tests. |
| E3a.27 | The published crates are released as `0.1.0-alpha.3` with the new states, routes and commands documented; `cargo doc` is warning-free and each new public item has an example. | The Step 1 release checks. |
| E3a.28 | On the target host, as a second project beside the operator's node: two tenants; B suspended and refused within the bound while A works; B's profile readable; B resumed; B suspended again, archived, removed, purged after a grace set to 0, invited again and joined with an empty pod; one pod filled past a small quota and refused. The operator's own node is untouched. | Host trial, evidence in `docs/evidence/step-3/`. |

## Deployment

The Compose file gains one profile-gated one-off service, `purge`, shaped like `restore`: the node image, no network, the state volume and the pod data volume mounted read-write, never started by `up`. The controller's pod data mount stays read-only. Nothing else changes: no new network, port, volume or long-running service.

`purge` runs with all three services stopped. Tenants see an outage for as long as it takes, which is the cost of deleting with nothing else able to write.

Upgrade order from Step 2: take and verify a backup; upgrade the gate; upgrade the node; suspend nobody until both are done. There is no downgrade short of restoring that backup with the Step 2 images.

## What this supersedes in Step 2

| Step 2 said | Step 3a says |
|---|---|
| Any owner who is not `active` is 404 | A `suspended` owner is 403 `suspended` |
| Every pod request needs a signature | One unsigned read per pod, the profile document |
| Membership is disclosed only to members | The profile path discloses it to anyone |
| A `cancelled` key cannot be admitted again | It can, after purge or where no pod data exists, under a new generation |
| Capacity counts `reserved`, `provisioned` and `active` | It also counts `suspended` |
| A stored response is returned before state is examined | Not for `redeem` and `confirm` by a suspended key |
| The gate tests membership before the body only | Also after the body, under the permit lock |
| An operation ID is bound to its target | Also to its action, generation and body |

## What Step 3b will add

Decisions already taken, so that Step 3a does not close a door:

- **Tenant work runs on a second rootless Docker daemon under its own Unix user.** A process that holds a daemon's socket can mount anything that daemon's user owns, so the daemon that runs tenant containers must not be the one that holds the node's state, pod and control volumes.
- **The signer moves behind a socket and holds one key per installation.** Only the pod proxy asks it to sign as an application.
- **The pod proxy is its own process, not part of the gate.** The gate stays keyless. The directory gains a list of application keys with their owner and state, and the gate admits an application key only on its owner's pod.
- **Suspension gains two steps:** stop the member's containers and disable their application keys. `enforced` then also waits for those.
- **The workspace volume is a directory per tenant with a size limit enforced by the host's filesystem,** prepared by the host's root, and bind-mounted. Docker's own volume size option does not work under a rootless daemon.
- **`stratum-node-sdk` stays unpublished** until a second consumer exists.

## Accepted limits

| Limit | Why it is accepted |
|---|---|
| Restoring a backup brings back the membership it held, so a member suspended, removed or purged since is back as they were | A record of later revocations would have to live outside what a disaster destroys. Restore prints the membership so the administrator re-applies it before starting the gate (E3a.9). Owner-level; see below. |
| A returning key regains access other members' ACLs still grant | ACLs name keys, and the node cannot read them. Stated at removal. Owner-level; see below. |
| The quota can be overshot by an unbounded amount within one measuring interval | The gate holds no state and the pod server has no quota. |
| An over-quota owner cannot replace a file with a smaller one | One rule is simpler than a carve-out; the administrator can raise the limit. |
| A backup started within 310 s of a gate restart does not wait out the replaced gate's lease | The deployment runs one gate process, and a restarted one is gone. A second live gate would need an operator error. Archive is not affected: it requires `enforced`. |
| A gate restart during a backup or archive pause fails that backup or archive with 503 | Waiting for the new gate would need the pause to track two gates. The administrator runs it again. |
| A controller restart forgets which gates it had replaced | It matters only if a replaced gate process is still alive, which the deployment does not allow. After a restart every suspension is `enforcing` until the gate polls again or 310 s pass, which is what archive waits for. Code review R20. |
| A provisioning call for a cancelled membership can complete after the key is admitted again | The pod-data test runs before admission, so a call that timed out locally and lands later is not seen. The result is an empty pod for the same key, created by the pod server and holding nothing of the earlier membership; the new membership's provisioning then finds the pod already there. No bound on a stalled pod server makes any wait sufficient, so none is imposed. Code review R10. |
| An archive resend under a new signature is answered but its event is not recorded | The stored answer comes back, but an exact resend of that second event after the 60 s freshness window is 401, not the stored answer. A client that resends later signs again. Code review R32. |
| The controller remembers at most 65,536 replaced gates in one run | Every replaced gate is refused for the rest of the run. Past the bound a new gate is refused, not admitted, until the controller restarts. Code review R18. |
| Purge needs the whole node stopped | It is rare, and it is the only way to be sure nothing else writes. |
| Anyone can learn whether a key is a current member | The public profile is the purpose. |

Two of these are the owner's to overturn: the restore behaviour (the alternative is a revocation log kept in the control volume and applied by restore) and re-admission of the same key (the alternative is to refuse a departed key for good).

## Contract changes

| Change | Why |
|---|---|
| Step 3 is split into 3a (this file) and 3b | Two bodies of work with no shared code; 3b needs host changes that 3a does not, and suspension has to exist before running work does. |
| A suspended owner's pod answers 403, not Step 2's 404 | D04 and R07 say 403. Step 2 promised to settle this here. |
| Only the profile document is readable without a signature | Step 2 deferred "resources an owner has made public" to Step 3. General public reads belong with the public origin; the profile is the one R07 needs now. |
| The owner's client writes the profile | The controller has no pod access over HTTP and must not gain it. |
| The gate matches the profile path byte for byte, fixes `Accept`, filters response fields and turns every upstream refusal into 404 | Measured against the pod server: it serves the document under several equivalent paths, offers JSON-LD with absolute IRIs, and returns `Link` and `Updates-Via` fields. |
| A pod on disk is the directory plus the sibling files named for the key | Measured: the pod server writes a container's ACL and metadata beside the directory. |
| The profile ACL names the owner with control as well as everyone with read | Measured: an ACL on one resource replaces the inherited one. |
| `authority_rev` is not added | Nothing reads it until sessions exist. R07's "increments `authority_rev`" is met in Step 4b. |
| Departure is two acts, remove then purge, and purge is never automatic | Deleting a person's data cannot be undone. The design's grace period is the earliest moment purge is allowed, not a timer. |
| Re-admission reuses the key's row under a new generation, only after purge | Keeps one row per key while letting a person return without inheriting old data. |
| "Record and retry incomplete external revocations" is not in 3a | It concerns application grants, which arrive in 3b. |
| The quota is soft and sampled, with no stated bound | Revision 1 claimed a bound that was false. |
| The administrator's archive is not the owner's export | The node cannot read a pod over HTTP as its owner; it reads the data directory, as backup does. |
| Revision 2: enforcement is per suspension, for one gate, with a 335 s fallback and no claim across restarts | Review D01, D02, D03, D06. |
| Revision 2: the gate re-tests membership and quota after the body; archive uses the backup pause | Review D09, D10, D26, D42. A write in flight could otherwise land after an archive. |
| Revision 2: purge needs every service stopped, deletes by descriptor, is resumable, and the grace is fixed at removal | Review D22 to D25. |
| Revision 2: invitations and operation IDs carry the generation | Review D30, D31. |
| Revision 2: the compatibility claim about a Step 2 gate is withdrawn; upgrade order stated | Review D05. It was false. |
| Revision 5: an expired lease is 503 `gate_unavailable` on the wire; a `HEAD` refusal has no body; a read counts as forwarded once it passes the re-test | Code review R11, R14, R16. `lease_expired` was never a wire code, only the gate's name for the decision. |
| Revision 4: a new gate takes over at once; the replaced one is refused, and enforcement by poll waits out its lease | Found in the build: refusing a new gate while the old one's lease could be live made every gate restart, the upgrade included, a five minute outage. |
| Revision 4: archive manifests are signed under their own purpose | Found in the build: they reused the backup manifest's purpose with a different format string. Separate purposes keep one kind of signed object from ever standing in for another. |
| Revision 3: the fallback is 310 s and the gate's lease runs from the sending of the poll; the upstream deadline is not claimed to bound the pod server's work | Step 3b review F11 and F12, checked against the gate's code. Revision 2's 335 s could not be derived: an answer could be applied up to 45 s after it was sent, and the lease then ran from that moment. |

## Amendment (0.1.0-alpha.16, 2026-12-10): JSON-LD profile

The profile card is now plain JSON-LD at `profile/card.jsonld`, as JavaScriptSolidServer writes it. The decision and its reasons are in the design record of 2026-12-09. This amendment restates [The profile document](#the-profile-document) and E3a.11 to E3a.14 as they stand from 0.1.0-alpha.16. The text above is kept as history, with the replaced sentences struck through. Nothing else in this contract changes.

### The profile document, restated

- **One fixed path,** `/pods/<pk>/profile/card.jsonld`, stored and served as `application/ld+json`. The WebID is the card's address with `#me`: `<origin>/pods/<pk>/profile/card.jsonld#me`. The card is written by the owner's client exactly as before (`join`, after the probe and before `confirm`; `stratum profile init`).
- **The document** is JSON-LD with one subject, `#me`, typed `foaf:Person`, with one further statement, `owl:sameAs`, whose value is `{"@id": "did:nostr:<pk>"}`. The standard text is two-space indented, LF line ends, ending in a newline, keys in the order `@context`, `@id`, `@type`, `owl:sameAs`; `stratum-node-core` gives it and a test pins it byte for byte. The `owl:sameAs` key is the one JavaScriptSolidServer's `did:nostr` back-link check reads.
- **A customised card** is accepted (left alone by `profile init`, served by the gate) only if, under the strict rule of `card_names_owner`, it links its WebID to the owner's DID and to no other DID, key or sameAs target, and makes statements only about its own subject and its own fragment or blank nodes (it says nothing about whether the content is true): parsed as JSON with no repeated member name and at most eight levels of nesting; a context declaring only a fixed list of prefixes with their usual IRIs and JavaScriptSolidServer's own link terms; subject `#me` (or the card's own address plus `#me`); properties only as prefixed names with a declared prefix (`owl` only for `sameAs`, `cid` never); `owl:sameAs` and `schema:sameAs` on the root only, holding exactly `{"@id": "<owner DID>"}` (or an array of only that) and nothing else as a target; every `controller` on the root only and the subject; an embedded node (more than a lone `@id`) with no `@id`, or `#frag`, or the card's address plus `#frag`, never `#me`; `vcard:hasKey`, `vcard:key` and `foaf:openid` refused; `@list` items only references, value objects with a `@value`, or literals; no string beginning `did:` other than the owner's in that one place; no key material, `@graph`, `@reverse`, `@included` or other keyword member. The rule is checked syntactically because the readers that matter (JavaScriptSolidServer's raw-key reader, RDF processors) disagree on anything cleverer.
- **The ACL** is JSON-LD at `profile/card.jsonld.acl`, stored as `application/ld+json`, with the same two rules as before (owner: read, write, control; everyone: read), each naming the card by its root-relative IRI, and no `acl:default`. The pod server reads JSON-LD ACLs first, then Turtle; the end-to-end tests against the pinned pod server are the check.
- **A legacy card** at `profile/card` is not served unsigned and is not touched: an unsigned request for it is 401 like any other path. `stratum profile init` notes one it finds and says how to remove it; it deletes nothing.
- **The gate fixes what goes upstream and what comes back.** Upstream: always a `GET` (also for `HEAD`), no `Authorization`, no body, `Accept: application/ld+json` whatever the caller sent, no conditional or range fields, only the fixed forwarded fields. Back: for an upstream 200 whose single content type is exactly `application/ld+json` (no parameters), whose body is at most 64 KiB and which `card_names_owner` accepts for the owner (given the card's address under the canonical origin), the gate answers 200 with `Content-Type: application/ld+json`, `Content-Length`, `ETag`, `Last-Modified`, `X-Content-Type-Options: nosniff`, `Content-Security-Policy: sandbox` and `Cache-Control: no-store`, and nothing else from upstream; a `HEAD` answer states the length a `GET` has and has no body. A card that does not name exactly its owner is the same 404 as a missing one, byte for byte, and is logged as `profile_not_owner` (a missing, private or wrongly typed one is `profile_not_served`). An unsigned reader gets the stored bytes whatever it asked for; there is no 406, and a Turtle-only client converts on its side.

### Expectations, restated

| ID | Expectation from 0.1.0-alpha.16 |
|---|---|
| E3a.11 | As before, with the document and ACL above (`profile/card.jsonld`, `profile/card.jsonld.acl`, both `application/ld+json`). `stratum profile show` also prints whether the card names its owner. |
| E3a.12 | As before, for exactly `/pods/<pk>/profile/card.jsonld`. |
| E3a.13 | As before, with the target `profile/card.jsonld`: the raw-byte list includes the older `card` and `card.acl`, `card.jsonld.acl`, `card.jsonld/`, `card.json`, `card.JSONLD`, `card%2ejsonld`, `Card.jsonld`, `profile//card.jsonld`, `profile/./card.jsonld`, `profile/x/../card.jsonld`, `profile/%2e/card.jsonld`, `card.jsonld%00`, an upper-case key, a bare `?`, a query, a body, an empty `Authorization` and every other method. |
| E3a.14 | The upstream request is a `GET` with `Accept: application/ld+json` and the fixed fields; the answer carries `Content-Type`, `Content-Length`, `X-Content-Type-Options`, `Content-Security-Policy` and `Cache-Control` always, `ETag` and `Last-Modified` only when the pod server sends them, the browser-origin fields of FT20 on a node that lists origins, and no other field (`Connection: close` apart). A private card, a deleted card, a card stored with another content type (including `text/turtle` and `application/json`), a card over 64 KiB, and a card that does not name exactly its owner are each the same 404. |

### Review tightening of the rule (same amendment)

A security review of the first version found that the rule overstated what it guaranteed, and the rule was tightened before release. The guarantee is exactly this: an accepted card links the WebID to the owner's DID and to no other DID, key or sameAs target, and makes statements only about the card's own subject and its own fragment or blank nodes. The changes: an embedded node may carry no `@id`, `#frag` or the card's address plus `#frag`, and never `#me`; `controller`, `owl:sameAs` and `schema:sameAs` are allowed on the root only; a sameAs target is the owner's DID and nothing else (so the first design's fixture of a second https target is now refused: other accounts go under `foaf:account` and the like); `vcard:hasKey`, `vcard:key` and `foaf:openid` are refused on every node; a `@list` item is a reference, a value object with a `@value`, or a literal. These supersede the earlier text of the rule where they differ. A second review round added: `isPrimaryTopicOf` and `mainEntityOfPage` (the JSS terms and the compact names `foaf:isPrimaryTopicOf` and `schema:mainEntityOfPage`) are allowed on the root only and may name only the card itself (`""`, or the card's address when the caller passes it); `foaf:mbox_sha1sum` is refused beside the other banned properties; and the `lws` prefix is refused as a property name, as `cid` is, though it stays usable in `@type` values (JSS types its service `lws:OpenIdProvider`). Merging of subjects by a reasoner over ordinary inverse-functional profile properties (`foaf:homepage`, `foaf:mbox`, `foaf:weblog`, `foaf:jabberID`) is outside what the rule guarantees. The client (`profile init`, `profile show`, the web app) treats a card as published only when its content type is exactly `application/ld+json` with no parameters, as the gate does.

One accepted difference: a public card that fails the rule is read and parsed before it is refused, while a missing or private one is refused at once, so an observer able to measure time may tell the two apart. Both answers are the same 404; the difference is not closed.

### What this changes in the deployment

The gate and the client move together (0.1.0-alpha.16). A client from before writes `profile/card`, which an alpha.16 gate does not serve; an alpha.16 client's `profile/card.jsonld` is a path an older gate does not match. Either mismatch leaves the card unpublished, never exposed; `stratum profile init` repairs it.

## Review dispositions

Findings are in [step-3a-design-review.md](step-3a-design-review.md).

| Findings | Answer | Where |
|---|---|---|
| D01, D02, D03, D06, D12 | Changed | Suspension; E3a.2, E3a.6 |
| D04 | Accepted limit, stated, with the printed list | E3a.9; Accepted limits |
| D05, D48, D49 | Changed | Wire shapes (Directory, Store); Deployment; E3a.24 |
| D07 | Changed | Suspension; E3a.3 |
| D08 | Changed | Gate decisions, step 8 |
| D09, D10, D42 | Changed | Suspension; Gate decisions, step 9; E3a.6 |
| D11, D20 | Changed | Delivers; The profile document; E3a.15 |
| D13, D14, D15 | Settled by experiment, tests added | The profile document; E3a.12, E3a.13 |
| D16, D17 | Changed; D17's hardening text and test adopted | The profile document; E3a.13, E3a.14 |
| D18, D21 | Changed | The profile document; E3a.14 |
| D19 | Accepted, stated | Trust boundary |
| D22, D23, D24, D25 | Changed | Removal; E3a.18 |
| D26, D27, D28 | Changed. The manifest holds counts, bytes and a hash, not a hash per entry | Removal; E3a.16, E3a.17 |
| D29, D37 | Changed | Member states; Removal; E3a.10, E3a.19 |
| D30, D31, D35, D36 | Changed | Removal; E3a.20 |
| D32 | Changed: a 120 s floor on the grace | Removal |
| D33, D34 | Accepted limits, stated | Removal; Accepted limits |
| D38 to D41, D43, D44, D45 | Changed. D44's carve-out for small files not adopted | Quota; E3a.21, E3a.22 |
| D46, D47 | Changed | Wire shapes (Store); E3a.23 |
| D50, D56 | Changed | Left out; What this supersedes |
| D51, D52, D53, D54, D55 | Changed | E3a.5, E3a.8, E3a.11, E3a.25, E3a.1, E3a.26 |
