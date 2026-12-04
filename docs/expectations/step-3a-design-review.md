# Step 3a design review

Date: 4 December 2026.
Subject: [step-3a.md](step-3a.md) at commit `ac0750d`, not yet implemented.
Independent reviewer: Codex (consultant model `gpt-6-astra`, OpenAI family), six answered calls, `producer_family` set to `claude`, verifier recorded as a different family.
Checked by: a Claude agent (same family as the contract's author). Where a finding below says "checked", that agent read the cited line itself. Everything else carries Codex's own citation and was not re-read. The checker did not review the contract independently.

## What was sent

Codex read a snapshot of the repository at `ac0750d` (`git archive`, in a scratch directory, removed afterwards). It could read the contract, `step-2.md`, the PRD and ADR, the evidence files and the code under `crates/`. Nothing outside the repository was sent. It ran no tests; every verdict is from reading.

| Call | Subject | Outcome |
|---|---|---|
| 1 | Suspension enforcement | answered |
| 2 | The unsigned profile path | answered |
| 3 | Removal, archive, purge, re-admission (one call) | timed out at 180 s |
| 3A | Purge and archive | answered (retry of 3, split) |
| 3B | Re-admission and resurrection | answered (retry of 3, split) |
| 4 | Quota and migration | answered |
| 5 | Completeness and contradictions | timed out at 180 s, then answered on a shorter retry |

Cost reported: $7.57, $5.44, $6.39, $5.71, $5.52 and $3.60, total **$34.23** for the six answered calls. The two timed-out calls report no cost.

## How to read the table

Severity is the checker's. Codex rated some findings higher; the column "Codex" shows where they differ. Verdicts: CONFIRMED means the problem is in the contract text or the code as cited. PLAUSIBLE means reasonable but not shown by what is in the repository (usually the upstream pod server's behaviour). REJECTED means the contract or code already answers it, or the claim does not hold. "Checked" means the checker read the line. Blocker means the contract cannot be built or accepted as written, or it permits a security or data-loss failure. Proposed changes are in the per-finding detail.

## Findings

| ID | Severity | Codex | Verdict | Where | Finding |
|---|---|---|---|---|---|
| D01 | major | blocker | CONFIRMED | Fixed choices (enforcement), E3a.2 | One gate's poll cannot prove enforcement across several gates. The controller keeps one latest gate report. |
| D02 | major | blocker | CONFIRMED | Fixed choices (enforcement), E3a.2 | The 300 s fallback counts from the controller's send time; a gate's lease starts when it applies the answer. |
| D03 | major | blocker | CONFIRMED | E3a.1, E3a.2, E3a.8 | A controller restart loses the evidence enforcement is computed from. |
| D04 | blocker | blocker | CONFIRMED | E3a.8, E3a.15, E3a.18 | A fresh epoch fixes revision rollback, not membership rollback. Restoring an older backup resurrects removed or suspended members and purged data. |
| D05 | blocker | blocker | CONFIRMED (checked) | Wire shapes (Directory), E3a.21 | "A Step 2 gate refuses a `suspended` member" is false. The old gate rejects the whole directory and keeps the old one. `over_quota` is silently ignored. |
| D06 | major | major | CONFIRMED | E3a.2, E3a.7 | "That revision or a later one" is satisfied by a later revision in which the member was resumed. Enforcement needs identity of the suspension. |
| D07 | major | major | CONFIRMED | Fixed choices ("a change to the directory, nothing more"), E3a.3 | Admission routes (`redeem`, `confirm`, `operation`) have no membership or lease check; a suspended key can still use them. Two sub-claims REJECTED. |
| D08 | blocker | blocker | CONFIRMED (checked) | Gate decisions, step 8 | The rewrite of step 8 drops Step 2's exemption for a `provisioned` owner's own signed requests. `join` cannot write the profile before `confirm`. |
| D09 | blocker | blocker | CONFIRMED (checked) | E3a.3, E3a.6, E3a.14, E3a.16 | Acknowledging a revision is not a write drain. A write admitted before the revision holds no permit while its body arrives, and the permit step does not re-test membership. |
| D10 | major | major | CONFIRMED | Fixed choices (bound), E3a.3 | "An upload is bounded by the 300 second body deadline" is not a bound on the request. The upstream exchange has its own 60 s deadline. After lease expiry the gate answers 503, not E3a.3's 403. |
| D11 | major | major | CONFIRMED | Delivers, E3a.3, E3a.13 | "Can no longer read any pod" and "no new request by or to" conflict with the unsigned profile read, which a suspended member can make without a signature. |
| D12 | major | blocker | CONFIRMED | E3a.6, E3a.24 | The 2 s check measures "the first refusal", which cannot show enforcement. The start point ("the command") and the population (every gate, both directions) are undefined. |
| D13 | blocker | blocker | PLAUSIBLE | Fixed choices (profile), E3a.10 | "Read to everyone and write to the owner" omits Control. The pod server refuses an ACL that removes the writer's Control. |
| D14 | major | major | PLAUSIBLE | E3a.11, E3a.12 | No run shows a public ACL on one resource working under a private root ACL. "ACL removed" may leave the card public by inheritance, so the negative test is wrong. |
| D15 | major | major | PLAUSIBLE | Trust boundary, E3a.11, E3a.13 | Inherited public access (a public `profile/` container ACL) can authorise the card; the gate's allow-list must not widen with it. ACL reads need a test. |
| D16 | minor | minor | CONFIRMED (text) | Fixed choices (profile path), E3a.11 | Match rule not stated byte for byte. "Anything else without a signature is 401" conflicts with Step 2's earlier refusals (grammar, path, method precede step 5). |
| D17 | minor | minor | REJECTED (smuggling) | New gate decision | Request smuggling from the unsigned branch is not shown. The existing parser rejects duplicate headers, `Transfer-Encoding`, `Expect` and a body on `GET`/`HEAD`. Add hardening text and tests. |
| D18 | major | major | CONFIRMED | New gate decision, E3a.10 | The response relay has no byte cap or total deadline. The unsigned path takes no permit and spends no event. Free hosting and slow-read pressure on the 256-connection limit. |
| D19 | major | major | CONFIRMED | Fixed choices (403/404), E3a.11 | An unauthenticated caller can now tell a `provisioned`, `active` or `suspended` key from any other. Step 2 limited disclosure to members and signed callers. The contract's "a member can already tell" does not cover strangers. |
| D20 | major | major | CONFIRMED | Delivers, E3a.13 | "Every member's pod has a public profile that stays readable" is conditional: existing members need `profile init`, and the owner can make it private, delete it, or change it after an in-flight write. |
| D21 | major | major | PLAUSIBLE | E3a.10, E3a.12 | Content type, caching and CORS of the public response are not specified. The gate strips CORS; `Cache-Control` and `Content-Type` come from the upstream, i.e. from the owner. |
| D22 | blocker | blocker | PLAUSIBLE | Deployment, E3a.16 | Purge "offline" with the pod server up: an admitted write can finish after removal, or recreate the directory. "Node stopped" does not stop the pod server or drain it. |
| D23 | major | blocker | CONFIRMED | E3a.16 | Targets are `pods/<pk>` and `pods/<pk>.acl`, not "direct children of the pod data directory". The path checks are by name; no descriptor-relative, no-follow, no-mount-crossing deletion is required. |
| D24 | major | major | CONFIRMED | E3a.16, E3a.18 | Purge is two deletions plus an audit record with no recovery rule. A crash leaves the root ACL or an unaudited deletion; re-admission checks "directory" in one place and "directory or ACL" in another. |
| D25 | major | major | CONFIRMED | Fixed choices (purge), Configuration | `removal_grace_days` is read at purge time from the wall clock. A clock step or a later change to 0 shortens an existing grace. |
| D26 | major | blocker | CONFIRMED | E3a.14, E3a.15 | "Current generation" does not exclude a stale archive: suspend, archive, resume, write, suspend, remove satisfies it. Archive eligibility needs a drain and a suspension identity (see D09). |
| D27 | major | major | CONFIRMED (gap) | E3a.14 | The existing archive facts hold aggregate counts only. "Confirms every entry against the manifest" has no per-entry inventory to check. Hash placement is already right (sibling manifest). |
| D28 | major | major | PLAUSIBLE | Wire shapes (remove), E3a.15 | `require_archive: false` has no stored, generation-bound waiver. Purge cannot later say whether a copy ever existed. |
| D29 | minor | minor | CONFIRMED | E3a.17 | "Nothing deletes pod data except purge and restore" is false: tenant `DELETE` is a Step 2 method. Repair excludes only `cancelled`, so a `suspended` or `removed` member is not refused before the external call. |
| D30 | major | major | CONFIRMED | Member states, E3a.18 | Invitations are unique by id, not by key. An unused generation 1 invitation can admit generation 2. |
| D31 | major | major | CONFIRMED | E3a.18, E3a.22 | Stored responses and operation IDs have no generation. An old, exact `confirm` or admin retry returns its stored success against the new membership. Direct activation by an old confirm is REJECTED (different provisioning operation). |
| D32 | minor | major | PLAUSIBLE | E3a.18 | A signed request withheld by an attacker with the old key is valid for ±60 s and the gate admits by key and state, not generation. Needs a quarantine of at least the freshness window. |
| D33 | major | blocker | CONFIRMED (consequence) | Fixed choices (re-admission), E3a.4, E3a.18 | After purge, other members' ACLs that still name the key give the new membership access. "A returning member never inherits old data" is about data only. Owner decision needed. |
| D34 | major | major | CONFIRMED | E3a.16, E3a.14 | Purge removes the live copy only. Older backups and administrator archives keep the data and restore reinstalls it. The contract does not say so. |
| D35 | major | blocker | PLAUSIBLE | E3a.16, E3a.18 | `pod_data_present` is checked once. Between check and redemption a late write or provisioning can create the directory; no lifecycle lock spans issue, redeem and purge. |
| D36 | major | major | CONFIRMED | Member states, E3a.20 | Audit generation is undefined. Existing membership events carry target and operation, no generation. A mutable column cannot attribute history. |
| D37 | major | major | PLAUSIBLE | E3a.9, E3a.15 | Capacity is computed twice (`holds_slot` and SQL). Adding `suspended` in one place and not the other, or letting `holds_slot` double as repair permission, is a trap. |
| D38 | major | blocker | CONFIRMED | Fixed choices (quota), E3a.19 | The overshoot bound is false. Two 16 MiB `PUT`s a second is about 1.9 GiB in 60 s, before scan time and propagation. The body limit bounds one request. |
| D39 | major | major | PLAUSIBLE | E3a.19 | Walking a 10 GiB pod of millions of files every 60 s is heavy metadata I/O. No rule on overlap, blocking threads, locks, or maximum entry count. The existing monitor's pattern (await, then sleep) gives interval plus scan time. |
| D40 | major | major | CONFIRMED | E3a.19 | "Size" is undefined: logical or allocated, sparse files, hard links, `.meta.json` sidecars, the root ACL sibling, shared `.server` and locks. |
| D41 | major | major | PLAUSIBLE | E3a.19 | Races and stale results: an old scan finishing late, a scan of a purged generation, a partial scan clearing the flag, restart publishing `false` before scanning, `limit = 0` meaning no limit. |
| D42 | major | major | CONFIRMED | Gate decisions, step 9 | The quota test is at step 9 before the body; the permit test after the body does not re-read it. A slow upload admitted before the flag lands anyway. |
| D43 | major | major | CONFIRMED | E3a.19 | `DELETE` is a write: backup pause and low space refuse it. "Still allows `DELETE`" and "another tenant unaffected" hold only when those are healthy. |
| D44 | major | major | PLAUSIBLE | E3a.19 | An over-quota owner cannot `PUT` a smaller replacement, a corrected ACL or the profile. `DELETE` of an ACL changes inheritance and root ACL `DELETE` is 405. |
| D45 | minor | minor | CONFIRMED | Gate decisions, step 9 | "Before any body is read": the parser may already hold body bytes read with the headers, and every `Expect` is refused 400. Order against 413 is unstated. `PATCH` and `POST` bypass is REJECTED (405). |
| D46 | major | major | CONFIRMED (checked) | E3a.20 | `migrate_v1_to_v2` writes `DB_SCHEMA_VERSION`, not a literal 2. Raising the constant makes v1 to v2 stamp 3 without v3 running. The member `CHECK` on state is table-level, so v3 must rebuild the table. |
| D47 | major | major | CONFIRMED | E3a.20 | Audit records are hashed and versioned. The migration must not rewrite them; pre-v3 events mean generation 1. "The audit chain continues" needs a fixture checkpoint. |
| D48 | major | major | CONFIRMED | Deployment, E3a.20 | An old binary refuses a v3 database. Image-only rollback is impossible. The contract does not say so. |
| D49 | minor | minor | REJECTED (enum) | E3a.23 | `MemberState` is already `#[non_exhaustive]`; adding variants is not a break for callers. It is a wire break (D05). `holds_slot` and the SQL predicate must change together. |
| D50 | major | major | CONFIRMED | D04 | Two D04 clauses are neither delivered nor deferred: preview the Turtle diff and verify read-back; rotate the pod admin key when the administrator changes. |
| D51 | major | major | CONFIRMED | E3a.5 | A before and after hash of the pod directory cannot show that suspension needed no member key or wrote nothing transient. |
| D52 | major | major | CONFIRMED | E3a.8 | "Suspension and resumption survive restore" is checked only for the `suspended` fixture. Resumed-to-`provisioned` and resumed-to-`active` are not. |
| D53 | major | major | CONFIRMED | E3a.10 to E3a.13 | "Harmless to repeat" and "nothing else the client did not put there" have no oracle: a customised card or ACL, an interrupted join, the Turtle triples. |
| D54 | major | major | CONFIRMED | Administrator routes, E3a.22 | `GET /members/{pk}` is listed with `operation_id` and stored responses, which would freeze live enforcement status. Mutation IDs have no binding to action and generation. |
| D55 | major | major | CONFIRMED | E3a.1 to E3a.18 | Audit is required only for suspend and purge. Resume, archive, remove and re-admission, the generation tag, measurement after provisioning and the two config fields have no check. D12 relies on the trail. |
| D56 | minor | minor | CONFIRMED | Contract changes | No index of what Step 3a supersedes in Step 2, and "verified restore" in R07 is not named in the Step 5 deferral. |

## Counts

56 findings (checker's severity): blocker 6 (D04, D05, D08, D09, D13, D22), major 43, minor 7 (D16, D17, D29, D32, D45, D49, D56).

By verdict on the main claim: CONFIRMED 42, PLAUSIBLE 12, REJECTED 2 (D17 and D49 as defects; D07 is CONFIRMED with two sub-claims rejected, noted in its detail). The checker read the cited lines itself for D05, D08, D09, D13 (facts line), D46 and the restore layout in D23; all held.

## Per-finding detail

Each entry gives the failure and the proposed contract text.

### Enforcement (D01 to D12)

**D01.** Failure: gate G1 applies revision 12 and polls with `after=12`; gate G2 is disconnected on revision 11 with an unexpired lease. The command reports `enforced`; G2 still admits the member. Evidence: the poll carries the gate's identity, epoch and revision (`stratum-gate/src/poller.rs:42-49`); the controller keeps one latest report (`stratum-controller/src/directory.rs:112-117`, `192-213`), and the backup protocol fails on a second gate rather than coordinating (`263-280`). Text: "Step 3a supports exactly one gate. A poll from a second gate boot identifier is refused and the suspension stays `enforcing`." Or, if more gates are wanted, "enforced means every gate seen in the last 300 s has acknowledged, or its lease has run out". Test with two gates, one disconnected.

**D02.** Failure: an answer is built at T and applied by the gate later; the gate's lease runs to apply time plus `lease_secs` (`stratum-gate/src/directory.rs:249-258`, `poller.rs:104-106`). At T+300 the controller says `enforced` while the gate is still serving. The controller records no last-answer time today (`api/gate.rs:209-217`). Text: "300 seconds after the last answer was sent, plus the longest time an answer can wait before the gate applies it (the 30 s poll timeout and the 5 s reconnect backoff), and the gate measures the lease on a monotonic clock." Test a delayed answer and a stepped wall clock. Also replace "refuses everything": a gate with an expired lease answers 503 `lease_expired` on pod routes (Step 2 decision 3); E3a.3's 403 applies to a gate that holds the revision (see D10).

**D03.** Failure: suspend commits, controller crashes before any gate applies it. The restarted controller has a new epoch, revision 1 and no reports (`directory.rs:121-135`); its last-answer time is gone, so "300 s since the last answer" has no value. Text: "After a controller start, `enforcing` is reported until a gate polls with the new epoch and a revision at or above the one that listed the suspension; the 300 s fallback counts from controller start." Test: crash after commit before publication; after publication before acknowledgement.

**D04.** Failure: B is suspended or removed after backup X; restoring X brings B back as `active` (or restores B's purged files from X's pod archive, `restore.rs:444`). A fresh epoch makes the gate take the restored directory as current (`stratum-gate/src/directory.rs:246-258`) and nothing records the later revocation. Step 2 already restores the state it was given; Step 3a now has revocations that matter. Text: "A restore of a backup older than the latest removal, suspension or purge is refused unless the administrator supplies the list of keys to re-apply. The node keeps `removals.log` (key, generation, kind, time) outside the restored set, in the control volume, and a restore applies it before the controller starts serving: those keys come back `suspended` (or `removed`) and their pod directories are not installed." Add tests restoring a backup from before each of suspension, removal and purge. If the owner will not accept the extra file, say instead that restore reinstates the backup's membership exactly and the administrator re-suspends by hand, and that this is accepted risk; but the contract must say one or the other.

**D05.** Checked. `MemberState::from_str` accepts four names (`stratum-node-core/src/admission.rs:362-373`); deserialisation errors on any other string. The gate's answer parser then fails the whole directory (`stratum-gate/src/directory.rs:116`), and a known state other than `provisioned` or `active` is also an error (`:133`). The poller keeps its previous directory and retries (`poller.rs:104-127`). Result: an old gate holding B as `active` keeps B active until the lease runs out, then every tenant gets 503. `over_quota` is ignored by the old gate (its answer type has two fields). Conversely, a new gate talking to an old controller sees no `over_quota`, which means "false". Text: replace the sentence in Wire shapes with "A Step 2 gate cannot read a directory that lists a `suspended` member: it keeps its old directory until the lease runs out and then answers 503. Upgrade the gate before the controller, and do not suspend before the gate is upgraded. The Step 3a gate parses an unknown state string as a refused member, keeps the rest of the directory, and refuses that member in both roles (E3a.21)." Add the upgrade order to Deployment and a test with an unknown state beside a valid member. Add: "absent `over_quota` is false only when the controller version is known to send it; the directory carries `schema: 2`."

**D06.** Failure: suspend at revision 10, resume at 11, a gate polls at 11. The rule "that revision or a later one" marks suspension 10 enforced although B is admitted again. Text: "Enforcement belongs to one suspension (key, generation, suspension count). A later revision counts only while that suspension is current; resume discards it, and a second suspension starts a new one. `archive` and `remove` re-check it." The answer to a resent `suspend` is historical; `member show` is current.

**D07.** Failure: B is suspended; B can still call `redeem`, `confirm` and `operation`. Admission forwarding has no membership or lease check (`stratum-gate/src/handler.rs:563-619`); redeem returns an existing member in any state (`stratum-store/src/membership.rs:523-529`) and confirm returns a stored response before looking at state (`api/tenant.rs:231`). REJECTED: replaying confirm reactivates the member (the replay path returns stored data only; a fresh confirm accepts `provisioned` and `active` only, `membership.rs:703-719`); and that there is a challenge route to secure (tenant routes are notice, redeem, operation, confirm). Text: add to Fixed choices: "A suspended key can read `operation` for its own membership and nothing else. `redeem` and `confirm` for a suspended key are 403 `suspended`, decided before a stored response is looked up." Record this against Step 2's resend rule.

**D08.** Checked. Step 2 decision 6 admits a `provisioned` owner on their own pod, and decision 8 exempts "the `provisioned` requester themselves" (`step-2.md:118-122`; code `handler.rs:417-419`, `436-438`). The Step 3a text for step 8 reads "Any other non-active owner → 404 as before", which a reader can implement as 404 for the provisioned owner's own profile PUT, so `join` never reaches `confirm`. Text: "Step 8: a `suspended` owner → 403 `suspended`. Otherwise an `active` owner, or a `provisioned` owner who is the verified requester, is admitted; any other owner → 404." Add a test that writes the card and its ACL while `provisioned`, and one that resumes a member who was `provisioned`.

**D09.** Checked. Membership is tested before the body (`handler.rs:417-438`); the permit step after the body tests lease, pause and free space only (`stratum-gate/src/directory.rs:285-303`). A `PUT` that is mid-upload holds no permit (`handler.rs:443-447`), so `drained` can be true while it is still arriving. After the revision lands and the archive starts, the body completes and is forwarded. The same applies to a write by A into B's pod. Text: "Step 9, after the body: under the permit lock, re-read the requester's and the owner's state from the directory now held; a `suspended` or unknown state is refused 403 and the permit is not taken. Requests that hold a permit may finish; `archive` and `purge` wait for the gate to report drained (Step 2, E2.20) and for the pod server to be idle, and fail with 503 `gate_unavailable` if they cannot be shown so." This also answers D26 and part of D22.

**D10.** The 300 s deadline bounds receipt of the body (`handler.rs:622-649`); the upstream exchange has its own 60 s deadline (`lib.rs:157-161`, `upstream.rs:109-155`) and the pod's work is not cancelled by closing the connection. Text: "A request admitted before the gate held the revision runs to its end. The 300 s deadline bounds receiving the body, not what the pod server does afterwards. Archive and purge do not treat `enforced` as proof that writes have ended." In E3a.3 say 403 `suspended` from a gate that holds the revision and 503 `lease_expired` from one whose lease has run out.

**D11.** Text: "Suspension denies signed access by the member and signed access to their pod. Anyone, the suspended member included, may read a public profile without a signature. Profile and ACL writes are signed pod writes and are refused." Add tests: suspended owner's unsigned read; suspended owner's signed read of the card (403); signed `PUT` of the card (403).

**D12.** Codex notes (and the checker agrees from the poller's backoff, `poller.rs:121-127`, `lib.rs:164`) that a gate reconnecting after an outage can take more than 2 s legitimately. A long poll is answered at once when the revision changes (`api/gate.rs:191-203`), so the 30 s poll is not the obstacle (REJECTED). Text for E3a.6: "With every gate connected, measure from the controller's commit to the first 403 `suspended` on a request signed by the member, and to the first 403 on a request by another member to the member's pod, on every gate; a positive control of successful requests runs throughout; the objective is under 2 s on the target host. A gate that has to reconnect is bounded by the 300 s lease, tested separately." A replayed event must not count as the refusal.

### The profile path (D13 to D21)

**D13.** The upstream refuses an ACL write that removes the writer's own Control (`solid-pod-rs-facts.md:131`, `check_proposed_acl`, `lib.rs:2210`). The contract's ACL is "read to everyone and write to the owner". Whether `Write` without `Control` is refused when the owner writes it is not shown by a run. Text: "The ACL names the owner with Read, Write and Control on `/profile/card`, and the public with Read only. It grants no public Write or Control and no `acl:default`." A test in `join` against the real pod server, with the exact ACL written.

**D14.** The facts show nearest-sidecar lookup and public `foaf:Agent` access (`solid-pod-rs-facts.md:126-128`) and an effective root ACL (`pod-spike.md:16-20`), not a public child under a private root. Text: add a spike item and E3a.11 case: "with the pod root ACL unchanged and private, a public `card.acl` serves the card unsigned and a neighbouring private file is refused". For E3a.12's negative, "remove public access from every ACL that applies (the card's, then any container's), not only delete `card.acl`".

**D15.** Text for the trust boundary: "Inherited public access may make the card readable; it never widens the gate's list. An unsigned request for `card.acl`, `profile/` or any neighbour is refused at the gate." Tests: public `profile/` container ACL with defaults; unsigned `card.acl` read; signed non-owner read of `card.acl` (needs Control). No `card.acl.acl`.

**D16.** Text: "After decisions 1 to 4, compare the path byte for byte; no decoding, normalising or prefix match. Any `?` in the target, including a bare one, any `Authorization` field, including empty or malformed, selects signed processing or refusal. An unsigned request that fails decisions 1 to 4 is refused as in Step 2." Raw-byte test list: `card.acl`, `card/`, `Card`, `profile/`, `card.meta`, doubled slash, dot segment, percent escapes, upper-case key, bare `?`.

**D17.** REJECTED as a defect. The parser refuses duplicate `Host` and `Authorization`, `Transfer-Encoding`, `Expect` and a positive `Content-Length` on `GET` and `HEAD` (`stratum-gate/src/http.rs:246-278`), requests are rebuilt with `Connection: close` and a fresh upstream connection (`upstream.rs:63-116`), and response framing rejects conflicts (`http.rs:635`). Add: "The unsigned branch runs the full parser and sends a body of zero bytes. A second request on the same client connection is authenticated independently." Test a public `GET` followed by a signed request on one connection.

**D18.** The relay streams without a byte cap and the timeouts are per read (`upstream.rs:225`). Text: "A profile response is at most 64 KiB and must complete within 10 s. The gate refuses an oversize `Content-Length` and aborts a longer stream; per-owner and global anonymous concurrency and rate limits apply, separate from write permits. `PUT` of the card and its ACL is limited to the same size." State the value in `limits`.

**D19.** Text: "Serving the profile discloses to any caller that a key is a `provisioned`, `active` or `suspended` member. A removed or never-member key gets the gate's 404 with the same headers and body. This extends Step 2's disclosure rule (members only) to strangers; it is accepted because the public profile is the purpose." Or serve only for `active` and `suspended`, and accept that a `provisioned` pod is not yet public. Amend Step 2 line 129.

**D20.** Text: "Suspension keeps unsigned access to an existing public profile. It does not create, repair or guarantee one." Tests: suspended before `profile init`; owner withdrew public read; a card write in flight at suspension (see D09).

**D21.** Text: "A profile success response is served with `Content-Type: text/turtle` or refused 502; the gate adds `X-Content-Type-Options: nosniff`, `Content-Security-Policy: sandbox` and `Cache-Control: no-store`, overriding the upstream. CORS stays stripped unless a browser client needs it." Tests: owner changes the media type; conditional and `Range` requests; read, then ACL withdrawn.

### Removal, archive, purge, re-admission (D22 to D37)

**D22.** Text: "Purge requires the controller, gate and pod server stopped, and holds an exclusive lock that `serve`, `restore` and `purge` share, so none of them can start meanwhile. Opening the database is not evidence that the controller is stopped." Remove "the gate and the pod server may stay up" from Deployment, or say that the pod server is stopped by the operator's procedure and checked by `purge` (no listener on the pod port, the pod data volume not in use).

**D23.** Text for E3a.16: "The targets are `<data_root>/pods/<pk>` and `<data_root>/pods/<pk>.acl`. Open `pods` once, resolve both names relative to that descriptor without following links, refuse a changed device or inode, and refuse to cross a mount point. Tests: swap of the directory for a symlink between check and delete, a rename, a nested bind mount." The check as written ("direct child of the pod data directory") names the wrong directory; the restore verifier shows the real layout (`restore.rs:966-969`).

**D24.** Text: "Before deleting, append `purge.begun` (key, generation) to the audit chain. Delete the directory, then the ACL, then sync the parent; then append `purge.done`. A purge that finds `purge.begun` without `purge.done` resumes. Re-admission needs `purge.done` for that generation, or a record that neither object ever existed. E3a.18 checks both objects at issue and again at redemption." Kill-point tests between each step.

**D25.** Text: "At removal or cancellation the controller stores `purge_not_before`, computed with checked arithmetic from the grace in force then. Later changes to `removal_grace_days` do not shorten it. `0` waives the grace; it does not waive D22. The controller refuses to purge if the clock is earlier than the last audit entry."

**D26.** Text: "`remove` requires an archive taken after the suspension began, after a drain (D09), and bound to the generation and the suspension number (D06). Resume discards it. `archive` and `remove` are serialised with every transition by the lifecycle lock." Test: archive, resume, write, suspend, remove: 409 `archive_required`.

**D27.** Codex also notes the archive code facts hold counts only (`podarchive.rs:54-58`). Text: "The archive is a versioned format using Step 2's `age` recipient rules and a sibling signed manifest naming the ciphertext hash and size, node, key, generation and suspension number, entry count and unpacked bytes. `verify-archive` checks the expected signer, the hash, a complete authenticated stream, the entry types and limits (Step 2's extraction limits). Per-entry checking is either added (a hash per entry in the manifest) or the check is reworded to counts and bytes." The scratch unpack shows integrity, not restore.

**D28.** Text: "`require_archive` is false only if the signed request says so; the waiver, actor, operation and generation are audited, and `purge` prints the waiver or the archive reference. A resend keeps the first decision."

**D29.** Text: "No background process deletes tenant data. Tenant `DELETE`, `purge` and restore are the only writers that remove it." Repair and the reconciler act only on `reserved` (reconciler) and `provisioned` or `active` (repair), and refuse `suspended` and `removed` before any external call (`api/members.rs:427-438` excludes only `cancelled`).

**D30.** Text: "An invitation records the generation it admits. Re-admission needs a new invitation. Every invitation issued under an earlier generation is revoked when that membership is removed or cancelled." Test: issue two invitations, redeem one, remove, purge, redeem the other.

**D31.** Text: "Operation records carry the generation. A resend of an operation from an earlier generation returns its stored response, marked `historical: true`, and changes nothing. A command for the current generation needs a new operation ID." E3a.22 gains the cross-generation case.

**D32.** Text: "Activation after re-admission waits until 120 s have passed since the last signed request the gate admitted for that key under the old generation, or the gate's replay cache says nothing is outstanding." Or accept the risk: a captured request is valid only for 60 s and gives access only through ACLs; state that.

**D33.** The contract's own E3a.4 shows that A's ACL names B and survives. Needs the owner's choice: (a) keep identity-based grants and say so ("a re-admitted key regains any access other members' ACLs still give it; members should remove grants when a key leaves"), with a notice at `remove` listing nothing, since the node cannot read ACLs; or (b) refuse re-admission of the same key until generation-aware grants exist. Recommend (a) with a sentence in the `join` notice and in `remove` output.

**D34.** Text: "Purge deletes the live copy only. Backups and administrator archives keep the data until their own retention ends; a restore reinstalls what the backup held (D04). Purge does not certify deletion from every copy." State the retention in Step 5 or in the runbook.

**D35.** Text: "`pod_data_present` is evaluated when the invitation is issued and again, under the lifecycle lock, when it is redeemed. A cancelled key that never had a directory or ACL is admitted without a purge." Test a write that lands between the two.

**D36.** Text: "Every membership event in the audit chain records the target generation; purge and re-admission record old and new. Pre-v3 events are read as generation 1 without being rewritten." Test across two admissions.

**D37.** Text: "`suspended` holds a slot; `removed` and `cancelled` do not. The Rust predicate and the SQL count are one definition tested over every state. Repair eligibility is a separate predicate." Race a re-admission against another redemption for the last slot.

### Quota and migration (D38 to D49)

**D38.** Text: "The quota is soft and sampled. There is no bound in bytes: a tenant can write many bodies of up to 16 MiB in one interval, and bodies already admitted finish after the flag is published. A hard limit needs the filesystem." Delete "the limit on one body and the interval bound it".

**D39.** Text: "A walk runs on a blocking worker without holding the store or directory lock, one pod at a time, never two for one pod. The interval counts from the end of the previous walk; the measurement time and duration are reported by `member show`. Supported: 10 GiB and 1,000,000 entries. Above 90 s a walk is a warning." Target-host test with a large tree and concurrent suspension.

**D40.** Text: "`pod_bytes` is the sum of the lengths of regular files under `pods/<pk>/` including hidden and metadata files, plus the root ACL and its metadata. Links are not followed; a hard link counts once. `.server` and locks are node overhead. Over quota means limit above 0 and bytes strictly above the limit." Also bound the entry count against inode exhaustion.

**D41.** Text: "A measurement carries the generation and a sequence number; an older or incomplete one cannot clear `over_quota`. After a controller start `over_quota` keeps its stored value until the first walk. Suspension takes precedence over quota."

**D42.** Text: "Step 9: after the body, under the permit lock, re-read the owner's `over_quota`; a `PUT` is refused 507 and the permit is not taken. A write already holding a permit finishes."

**D43.** Text: "Quota alone never refuses `DELETE`. Backup pause and low space still do (Step 2, E2.20); a tenant cannot reclaim space during either, and the administrator's recourse is the low-space rule's own repair." Test `DELETE` under each.

**D44.** Text: "All `PUT`s are refused while over quota, including smaller replacements, ACLs and the profile. An administrator can raise `limits.pod_bytes_per_tenant` or set 0 in the configuration to let the owner repair." Or reserve a 64 KiB allowance for `.acl` and `profile/card`.

**D45.** Text: "The quota refusal comes after grammar, signature and owner decisions and before the gate reserves or reads body bytes; bytes that arrived with the headers are discarded. 507 is decided before 413. `Expect` stays 400."

**D46.** Text: "Schema v3 rebuilds `member` in one transaction, keeping every constraint (the state `CHECK`, invitation and operation uniqueness, the foreign key), adding `generation`, `suspended_from`, `purge_not_before`. Each step sets its literal target version. Fresh, v1 and v2 databases reach the same v3 schema." Tests: failure at copy and at version update rolls back; a second open does nothing.

**D47.** Text: "Existing audit records and hashes are preserved byte for byte. The migration appends one `store.migrated` event in the same transaction. The test fixture checks the chain from a checkpoint taken before the migration."

**D48.** Text: "Downgrade to Step 2 is not supported. Take and verify a backup before the upgrade; rollback restores the backup with the Step 2 images. Never edit `schema_version`." Test that the Step 2 binary refuses a v3 database without changing it.

**D49.** REJECTED as a source break: `MemberState` carries `#[non_exhaustive]` (`admission.rs:325`). Text: "`holds_slot` includes `suspended`, and the sibling pins move to `0.1.0-alpha.3`." Wire break is D05.

### Completeness and tests (D50 to D56)

**D50.** Text in "Left out": "Preview of the Turtle diff and read-back verification: Step 3b (with application grants). Rotation of the pod admin key when the administrator changes: not in Step 3a; D04 is amended to say so." Or deliver it.

**D51.** Text for E3a.5: "Suspend while the member's key is absent from every node service and every pod request is recorded by a recording upstream: zero requests reach the pod server, and the data directory hash is unchanged." The hash alone proves nothing about keys.

**D52.** E3a.8 gets three fixtures: suspended; suspended then resumed to `provisioned`; resumed to `active`. Each is restored and its first directory, access and pod presence checked. Enforcement is re-established in the new epoch (D03).

**D53.** Define the card: "a Turtle document with the owner's `did:nostr` as `foaf:Person` subject, with `solid:oidcIssuer` absent and no other triples." `profile init` on an existing card: leaves it if it parses and names the owner, replaces nothing, reports a conflict otherwise. Tests: interrupted join, a customised card, repeat.

**D54.** Text: "`GET /members/{pk}` takes no `operation_id` and is never stored. A mutation's operation ID is bound to action, member, generation and a hash of the canonical body; any mismatch is 409."

**D55.** Add rows: audit records for resume, archive, remove, purge, re-admission and quota flag changes with actor, target, generation, operation and outcome; a measurement after provisioning; both configuration fields' defaults, zero behaviour and effect on the public hash.

**D56.** Add a table "Supersedes in Step 2" listing 404 for non-active owners, "every pod request needs a signature", "cancelled cannot be admitted again", the capacity formula and E2.24's service-stop rule. Name "verified restore" in the Step 5 deferral.

## What was not covered

- Codex read the code and documents but ran nothing. No finding was reproduced. The checker read the lines itself for D05, D08, D09, D13 (facts line), D23 (restore layout) and D46; the rest rest on Codex's citations.
- The upstream pod server's source was not read by anyone. D13, D14, D15, D21 and D22 depend on its behaviour and are PLAUSIBLE until a spike runs them against the pinned server.
- The first Codex call for removal and re-admission timed out and was split; the short retry of completeness answered with 12 findings. The first and the retry of call 5 differ in depth, so completeness is the thinnest area: R10 and D10 custody rules were not examined, and the diagrams under `docs/diagrams` were out of scope.
- Capacity, TLS, the public origin, Step 3b and the published crates' documentation (E3a.23) were not examined beyond the enum and pin check.
- Whether a second gate can exist in the Compose file (D01) was not checked; Step 2 describes one.
- Severity and the proposed text are the checker's and the consultant's suggestions. None has been applied to `step-3a.md`.
