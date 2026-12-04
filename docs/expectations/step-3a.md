# Step 3a expectations: suspension, removal, the profile document, a quota per tenant

Source requirements: the membership half of R07 in [PRD](../design/PRD.md); decisions D04, D10 and D12 in [ADR](../design/ADR.md); the items [Step 2](step-2.md) deferred to Step 3. This file is the contract the Step 3a work is built and accepted against. An expectation is met only when its named check has been run and its output read. Steps 1 and 2 stay in force; this file adds to them.

The facts this contract was written from are in [design-facts.md](../evidence/step-3/design-facts.md).

## Status of this contract

Revision 1, a working draft on the same terms as Step 2: the build lead resolves internal tensions by the trust boundary and the simpler mechanism, edits the text and logs it under [Contract changes](#contract-changes). Only irreversible or owner-level choices go back to the owner.

## Why Step 3 is split

The design's Step 3 joins two things that share no code: what the node does when a member must be stopped or leaves, and running an application for a member in an isolated container. The first needs only the controller, the gate and the client that Step 2 built. The second needs a second container daemon on the host, a signing service for application keys, a proxy and a runner. Step 3a is the first; [Step 3b](#what-step-3b-will-add) is the second and is built on it, because suspension must exist before there is running work for it to stop.

## What Step 3a delivers, and what it leaves out

An administrator can suspend a member: within a stated time the member can no longer read or write any pod, their own included, and no one can reach theirs, without the node needing the member's key. A suspended member can be resumed. A suspended member can be removed; the administrator can first take an encrypted archive of that member's pod. Removed data is deleted only by an explicit offline command after a period of grace, never automatically. A key whose data has been deleted can be invited again. Every member's pod has a small public profile document that says which key owns it, and it stays readable while they are suspended. Each pod has a size limit.

Left out, with where it goes:

| Left out | Goes to |
|---|---|
| Applications, installations, grants to application keys, leases, the runner, the pod proxy, application keys in the signer | Step 3b. |
| Stopping a suspended member's running work and disabling their application keys | Step 3b, which adds those to the suspension procedure defined here. |
| `authority_rev` and anything bound to it | Step 4b, with the sessions it invalidates. Nothing in Step 3a would read the counter. |
| Reads without a signature, other than the profile document | With the public origin. A public entry a tenant writes in any other ACL still has no effect through the gate. |
| The persistent workspace volume per tenant | Storage in Step 3b; interactive use in Step 4b. |
| Importing an archive back into a pod | The owner writes their data back with `pod put`; a bulk import is Step 5, with full restore. |
| The public origin and TLS | Its own step, as before. |

## Trust boundary

Unchanged from Step 2, with one addition. The gate now forwards one kind of request that carries no signature: a `GET` or `HEAD` of a profile document. Such a request is treated as hostile like any other, is confined to one fixed path per pod, carries no body, and reaches the pod server with no `Authorization` header, so the pod server serves it only if the owner's ACL makes that document public.

The administrator can stop a member's access and can delete a removed member's data. The administrator still cannot act as a member: no step here gives the node a member's key or lets it write to a pod over HTTP.

## Member states

| State | Meaning | Holds a slot | At the gate, as requester | At the gate, as owner of the pod in the path |
|---|---|---|---|---|
| `reserved`, `provisioned`, `active`, `cancelled` | As in Step 2 | As in Step 2 | As in Step 2 | As in Step 2 |
| `suspended` | The administrator stopped this member. Remembers whether it was `provisioned` or `active` | Yes | Refused, 403 | Refused, 403; the profile document is still served |
| `removed` | The administrator ended this membership | No | Refused, 403 | 404, as for a key that was never a member |

Transitions added: `provisioned` or `active` → `suspended` (suspend); `suspended` → the state it remembered (resume); `suspended` → `removed` (remove); `removed` or `cancelled` → `reserved` (a new invitation redeemed after the data was purged, or where no pod directory was ever created). No other transition into or out of the new states exists. `reserved` is not suspended: the administrator cancels it, as in Step 2.

One row per key, as in Step 2. Each row gains a membership generation, starting at 1 and raised by one on each re-admission, so audit entries about one key over several memberships can be told apart.

## Fixed design choices

- **Suspension is a change to the directory, nothing more.** The gate already refuses a requester who is not `active` and already learns membership by long poll. Suspending a member changes their state in the store and publishes a new directory revision in the same step. No new channel, no key and no pod write is involved.
- **Suspension reports when it is enforced.** The gate names, in each poll, the revision it holds. A suspension is `enforcing` until a gate has polled with that revision or a later one of the current epoch, or until 300 seconds have passed since the last directory answer sent to any gate, by which time every gate's lease has run out and it refuses everything. Then it is `enforced`. The administrator's command shows which.
- **The bound is stated.** After `enforced`, no new request by or to the suspended member is admitted. A request the gate had already admitted before it held the new revision runs to its end; an upload is bounded by the 300 second body deadline. The acceptance test measures the time from the command to the first refusal.
- **403 for a suspended owner, 404 for a removed one.** A member can already tell which keys are members; saying "suspended" reveals nothing more and tells the caller not to retry. A removed key is indistinguishable from a stranger. This follows D04 and R07 and changes Step 2's rule (404 for any owner not active) for this one state.
- **A suspended member's request against another pod is refused by the same rule.** No rule about the other pod's ACL is needed: the requester is not `active`.
- **The profile document has one fixed path,** `/pods/<pk>/profile/card`, and the owner writes it. The owner's client writes the document and an ACL on it, as part of `join`, after the probe and before `confirm`; `stratum profile init` does the same for a member admitted before this step. The node does not write it and does not synthesise it. The pod server applies an ACL on one resource in place of the inherited one, so the ACL the client writes has exactly two rules: the owner with read, write and control, and everyone with read. Its text is fixed in the client, with the resource named by a root-relative IRI.
- **Only that path is served without a signature.** `GET` or `HEAD` of exactly `/pods/<pk>/profile/card`, with no query and no `Authorization` field, is forwarded when the owner is `provisioned`, `active` or `suspended`. Anything else without a signature is 401 as before. With an `Authorization` field the request takes the ordinary signed path.
- **The gate, not the pod server, confines the unsigned read.** The pod server serves the same document for `profile/./card`, `profile//card`, `profile/%2e/card` and `card?x=1`, so the gate compares the request target as received, byte for byte, with `/pods/<64 lower-case hex>/profile/card`. Any `%`, `?`, `#`, empty segment or dot segment fails the comparison. The gate sends the pod server `Accept: text/turtle` whatever the caller sent, returns 200 with the body and only `Content-Type`, `Content-Length`, `ETag` and `Last-Modified`, and answers 404 for every other upstream status. A caller without a key therefore cannot tell a private profile from a missing one, and never sees the pod server's `Link`, `Updates-Via` or `WAC-Allow` fields.
- **Removal is not deletion.** `removed` frees the slot and makes the pod unreachable at once. The data stays on disk until purged.
- **A pod on disk is a fixed set of names.** The pod server keeps a container's ACL and its metadata beside the directory, not inside it. One pod is therefore the directory `pods/<pk>/` and every regular file in `pods/` whose name is `<pk>` followed by a dot and a suffix (`<pk>.acl`, `<pk>.meta.json`, `<pk>.acl.meta.json`). Archive, purge, the quota measurement and the `pod_data_present` test all use this one definition, written once in the code. Where this file says "pod directory and root ACL" it means this set.
- **Purge is offline, explicit and delayed.** `stratumd purge` is a one-off command in its own container with no network, the only process besides the pod server and restore that can write the pod volume. It deletes the pod directory and root ACL of one named key, and refuses unless that key is `removed` or `cancelled` and `membership.removal_grace_days` (30 by default) have passed since. Nothing deletes tenant data on a timer.
- **An archive is taken by the controller from the pod data directory,** the way a backup is, for one suspended member: a tar of that pod's directory and root ACL, compressed and encrypted to the backup recipients, with a manifest signed by the node. It is the administrator's copy. The owner's own copy is `stratum export`, which they must take before suspension, because a suspended member cannot read their pod.
- **Re-admission reuses the key's row, after purge.** A `removed` or `cancelled` key whose pod directory no longer exists can be invited and admitted again; the row returns to `reserved` under a new generation. While the directory exists the invitation is refused, so a returning member never inherits old data by accident.
- **The quota is measured, not metered.** The gate cannot see how full a pod is. The controller measures each pod directory's size at least every 60 seconds and after every provisioning, and marks a member `over_quota` in the directory when it exceeds `limits.pod_bytes_per_tenant`. The gate refuses `PUT` to an over-quota owner's pod with 507 and still allows `DELETE`. A pod can therefore overshoot by what can be written in one measuring interval; the limit on one body (16 MiB by default) and the interval bound it.
- **Unknown states fail closed.** A gate that reads a member state it does not know treats that member as refused, both as requester and as owner.

## Wire shapes

Conventions are those of Steps 1 and 2.

**Directory** (`GET /internal/v1/directory` on `gate.sock`). `members[].state` may also be `suspended`. Each member gains `over_quota` (boolean, absent means false). `removed`, `cancelled` and `reserved` members are not listed, as before. The shape is otherwise unchanged; a Step 2 gate reading a Step 3a directory refuses a `suspended` member because the state is not one it admits, and ignores `over_quota`.

**Administrator routes** on the loopback API, each signed, each taking an `operation_id` and answering a resend with the stored response, each refused 409 `conflict` from a state the transition table does not allow:

| Route | Does | Answers |
|---|---|---|
| `POST /api/v1/members/{pk}/suspend` | `provisioned` or `active` → `suspended` | `{state, enforcement: "enforcing"\|"enforced", directory_rev}` |
| `GET /api/v1/members/{pk}` | Reads one member | State, generation, times, `enforcement`, `over_quota`, `pod_bytes` |
| `POST /api/v1/members/{pk}/resume` | `suspended` → remembered state | `{state}` |
| `POST /api/v1/members/{pk}/archive` | Archives a `suspended` member whose suspension is `enforced` | Directory, entry and byte counts, manifest event |
| `POST /api/v1/members/{pk}/remove` | `suspended` → `removed`. Body must name whether an archive is required (`require_archive`, default true); with it true and no archive of the current generation, 409 | `{state, purge_not_before}` |

**Gate.** New refusal `suspended` (403) and reuse of `insufficient_storage` (507) for an over-quota pod.

**New error codes:** `suspended` 403, `archive_required` 409, `pod_data_present` 409 (invitation for a key whose old data has not been purged).

**Configuration.** `limits.pod_bytes_per_tenant` (default 10 GiB; 0 means no limit), `membership.removal_grace_days` (default 30; 0 allowed). Both change the public configuration hash on upgrade, as in Step 2.

## Gate decisions, changes to Step 2's list

- Between steps 4 and 5: a `GET` or `HEAD` with no `Authorization` field, no query, and a path exactly `/pods/<pk>/profile/card` → if the owner is `provisioned`, `active` or `suspended`, forward with no `Authorization`, no body, `Accept: text/turtle` and only the fixed forwarded headers; otherwise 404. The path test is on the request target as received, before any normalisation. An upstream 200 is returned with the four permitted response fields; any other upstream status becomes 404, and an upstream failure is 503 `pod_unavailable` as elsewhere. Such a request takes no write permit and spends no event. It counts against the connection limit like any other.
- Step 6: a `suspended` author → 403 `suspended`. A `provisioned` owner on their own pod is admitted as before.
- Step 8: the owner in the path is `suspended` → 403 `suspended`, for every signed request including the owner's own and including a signed request for the profile document. Any other non-active owner → 404 as before.
- Step 9, for `PUT`: the owner is `over_quota` → 507 `insufficient_storage`, decided before any body is read.

## Expectations

| ID | Expectation | Check |
|---|---|---|
| E3a.1 | `stratum member suspend <did>` moves a `provisioned` or `active` member to `suspended`, records who and when in the audit log, and publishes a directory revision in the same transaction. From any other state it is refused 409 and changes nothing. | Store and controller tests for every source state. |
| E3a.2 | The command reports `enforcing`, then `enforced` once a gate has polled with that revision, and `stratum member show` reports the same. With no gate connected it becomes `enforced` when 300 s have passed since the last directory answer. | Controller test with a scripted gate; a test with none and a controlled clock. |
| E3a.3 | Once `enforced`: every signed request by the suspended member, to any pod, is 403 `suspended`; every signed request by any member to the suspended member's pod is 403 `suspended`; none reaches the pod server. | Gate tests for each method, both directions, asserting the upstream saw nothing. |
| E3a.4 | A request signed by a suspended member B against A's pod is refused although A's ACL still grants B. | End-to-end: A grants B, B reads, B is suspended, B is refused, A's ACL is unchanged. |
| E3a.5 | Suspension needs no member key and writes nothing to any pod. | End-to-end: pod data directory hash before and after suspension is identical. |
| E3a.6 | A request the gate admitted before it held the new revision completes; a request arriving after is refused. On the target host the time from the command to the first refused request is under 2 seconds. | Gate test with an upload in flight; timed run on the host. |
| E3a.7 | `stratum member resume <did>` returns the member to the state it had, and their access and others' access to their pod work again. A grant another member withdrew during the suspension stays withdrawn. | End-to-end. |
| E3a.8 | Suspension and resumption survive a controller restart and a backup and restore: the restored node's first directory lists the member as `suspended`. | Restart test; restore test. |
| E3a.9 | A suspended member holds their slot: with every slot used, suspending one does not let another join. | Store test. |
| E3a.10 | `stratum join` writes `/pods/<pk>/profile/card` and its ACL before confirming. The document is Turtle, names the owner's `did:nostr` as the subject's identity, and contains nothing else the client did not put there. `stratum profile init` does the same for an existing member and is harmless to repeat; `stratum profile show <did>` reads any member's profile without a key. | Client tests; end-to-end reading it back unsigned. |
| E3a.11 | An unsigned `GET` or `HEAD` of exactly the profile path is served for a `provisioned`, `active` or `suspended` owner and is 404 for any other key. Unsigned requests for any other path, the profile path with a query, with a body, or with another method, are refused exactly as in Step 2; so are `profile/./card`, `profile//card`, `profile/%2e/card`, `profile/x/../card`, an upper-case key and a trailing slash. | Gate refusal table as raw bytes; end-to-end against the real pod server. |
| E3a.12 | The profile request reaches the pod server with no `Authorization` field and only the fixed forwarded headers; the upstream `Accept` is `text/turtle` whatever the caller sent. The response carries only `Content-Type`, `Content-Length`, `ETag` and `Last-Modified`. If the owner's ACL does not make the document public, or the document is absent, the answer is 404. | Gate test inspecting the upstream request and the response fields; end-to-end with the ACL replaced by an owner-only one, and with the document deleted. |
| E3a.13 | While B is suspended, B's profile document is readable unsigned and every other resource of B's is refused. | End-to-end. |
| E3a.14 | `stratum member archive <did>` is refused unless the member is `suspended` and enforcement is `enforced`. It writes one directory holding the encrypted archive and a manifest signed by the node, naming the key, the generation, entry and unpacked byte counts and the archive's hash. `stratumd verify-archive` decrypts it with the `age` identity, unpacks it into a scratch directory and confirms every entry against the manifest. | Controller tests; end-to-end verifying byte equality with what the tenant wrote. |
| E3a.15 | `stratum member remove <did>` moves a `suspended` member to `removed`, frees the slot, and is refused 409 `archive_required` when an archive is required and none exists for this generation. A removed key is 404 as an owner and 403 as a requester, and is not in the directory. | Store, controller and gate tests. |
| E3a.16 | `stratumd purge --member <did>` deletes that key's pod directory and root ACL and records it in the audit log. It refuses when the member is in any state but `removed` or `cancelled`, when the grace period has not passed, when the state directory is in use by a running controller, and for a path that is not a direct child of the pod data directory or is a symbolic link. It deletes nothing belonging to any other key. | Controller tests including a symlink and a neighbouring pod; end-to-end hash of the other tenant's pod before and after. |
| E3a.17 | Nothing deletes pod data except `purge` and restore. | Review of every writer of the pod data path; a test that a removed member's data is intact after the grace period with no purge run. |
| E3a.18 | An invitation for a `removed` or `cancelled` key is refused 409 `pod_data_present` while its pod directory or root ACL exists. After purge it is accepted; the member joins under generation 2 with an empty pod and a new profile document. | End-to-end across remove, purge and rejoin. |
| E3a.19 | The controller measures each pod at least every 60 s. A pod over `limits.pod_bytes_per_tenant` is `over_quota` in the next directory revision; the gate then answers `PUT` to it with 507 before reading a body and still serves `GET`, `HEAD` and `DELETE`. Deleting below the limit clears it at the next measurement. Another tenant's writes are unaffected throughout. | Controller test with a controlled clock; end-to-end filling one pod. |
| E3a.20 | A Step 2 state database upgrades in place: every member keeps their state, gains generation 1, and the audit chain continues. A database with members in every Step 2 state is the fixture. | Migration test on a committed fixture. |
| E3a.21 | A gate that reads a member state it does not know refuses that member in both roles. | Gate test with an invented state. |
| E3a.22 | Every new administrator route is refused without the administrator's signature, answers a resend with the stored response, and refuses an operation ID reused against another member. | Controller tests, as for Step 2's routes. |
| E3a.23 | The published crates are released as `0.1.0-alpha.3` with the new states, routes and commands documented; `cargo doc` is warning-free and each new public item has an example. | The Step 1 release checks. |
| E3a.24 | On the target host, as a second project beside the operator's node: two tenants; B suspended and refused within the bound while A works; B's profile readable; B resumed; B suspended again, archived, removed, purged after a grace period set to 0, invited again and joined with an empty pod; one pod filled past a small quota and refused. The operator's own node is untouched. | Host trial, evidence in `docs/evidence/step-3/`. |

## Deployment

The Compose file gains one profile-gated one-off service, `purge`, shaped like `restore`: the node image, no network, the state volume and the pod data volume mounted read-write, never started by `up`. The controller's pod data mount stays read-only. Nothing else changes: no new network, port, volume or long-running service.

`purge` runs with the node stopped, because it opens the state database for writing. The gate and the pod server may stay up: the gate has refused that key since removal, and its lease on the last directory runs out within 300 seconds of the node stopping, so tenants see a short outage, the same as for any node restart longer than the lease.

## What Step 3b will add

Decisions already taken, so that Step 3a does not close a door:

- **Tenant work runs on a second rootless Docker daemon under its own Unix user.** A process that holds a daemon's socket can mount anything that daemon's user owns, so the daemon that runs tenant containers must not be the one that holds the node's state, pod and control volumes.
- **The signer moves behind a socket and holds one key per installation.** Only the pod proxy asks it to sign as an application.
- **The pod proxy is its own process, not part of the gate.** The gate stays keyless. The directory gains a list of application keys with their owner and state, and the gate admits an application key only on its owner's pod.
- **Suspension gains two steps:** stop the member's containers and disable their application keys. `enforced` then also waits for those.
- **The workspace volume is a directory per tenant with a size limit enforced by the host's filesystem,** prepared by the host's root, and bind-mounted. Docker's own volume size option does not work under a rootless daemon.
- **`stratum-node-sdk` stays unpublished** until a second consumer exists.

## Contract changes

| Change | Why |
|---|---|
| Step 3 is split into 3a (this file) and 3b | Two bodies of work with no shared code; 3b needs host changes that 3a does not, and suspension has to exist before running work does. |
| A suspended owner's pod answers 403, not Step 2's 404 | D04 and R07 say 403; it reveals nothing a member cannot already learn. Step 2 promised to settle this here. |
| Only the profile document is readable without a signature | Step 2 deferred "resources an owner has made public" to Step 3. General public reads belong with the public origin, where there are callers who hold no key; the profile is the one R07 needs now. |
| The owner's client writes the profile | The controller has no pod access over HTTP and must not gain it. |
| The gate matches the profile path byte for byte, fixes `Accept`, filters response fields and turns every upstream refusal into 404 | Measured against the pod server (`docs/evidence/step-3/profile-spike.md`): it serves the document under several equivalent paths, offers JSON-LD with absolute IRIs, and returns `Link` and `Updates-Via` fields. Revision 1 passed the pod server's refusal back. |
| A pod on disk is the directory plus the sibling files named for the key | Measured: the pod server writes a container's ACL and metadata files beside the directory. A purge that removed only the directory would leave them and block re-admission. |
| The profile ACL names the owner with control as well as everyone with read | Measured: an ACL on one resource replaces the inherited one, and the pod server refuses an ACL that would lock the owner out. |
| `authority_rev` is not added | Nothing reads it until sessions exist. R07's "increments `authority_rev`" is met in Step 4b. |
| Departure is two acts, remove then purge, and purge is never automatic | Deleting a person's data cannot be undone. The design's "after the same grace period" is kept as the earliest moment purge is allowed, not as a timer. |
| Re-admission reuses the key's row under a new generation, only after purge | Keeps Step 2's one row per key while letting a person return; refuses to hand old data to a new membership silently. |
| "Record and retry incomplete external revocations" is not in 3a | It concerns application grants, which arrive in 3b. |
| The quota is a measured limit with a stated overshoot | The gate holds no state and the pod server offers no quota; a hard limit would need the filesystem. Step 3b's workspace volume gets a hard one. |
| The administrator's archive is not the owner's export | The node cannot read a pod over HTTP as its owner; it reads the data directory, as backup does. |
