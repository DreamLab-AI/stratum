# Pod server spike for Step 3b: conditional writes, application-key ACLs, ACL replacement, replay cache

Fact-finding for the open questions X4, X7, X9 and O3 in [step-3b.md](../../expectations/step-3b.md), plus two extra questions from the build lead. Nothing in the repository was changed except this file.

## Method and limits

- **Pod server.** The `solid-pod-rs-server` debug binary, 0.5.0-alpha.26, built from the `solid-pod-rs` source tree at commit `f9f6324`. No source file is newer than the binary. Source citations below are relative to `solid-pod-rs/crates/`.
- **Stack.** A snapshot of commit `e9c9792` was built under `<scratch>`. The e2e support code started `stratumd serve`, the pod server (through `stratum-pod-launch`, with the eight variables of `server_env.rs`) and `stratum-gate`, as `Stack::fresh` does (`crates/stratum-e2e/tests/e2e/support/stack.rs`). The node was claimed with the canonical origin `https://stratum.test`. Three tenants were admitted with `invite create` and `join`: A (owner), B (the second key) and C (a third admitted key).
- **Requests.** The `stratum` client cannot send `If-Match` or `If-None-Match`, so every request below was a raw HTTP/1.1 request signed with `stratum-node-core` (the e2e `http::sign_with_tags`). Each event carried one extra random `nonce` tag. Without it, two identical requests in the same second share an event ID, and the gate's replay guard refuses the second ("event already used"). The first run of this spike tripped over exactly that, and its results were discarded.
- **Gate or direct.** Unless a line says "direct", requests went to the gate with `Host: stratum.test`. For X4 and X9 the whole sequence was also sent directly to the pod server, with the same `Host` and signature, to separate the gate's effect from the pod's. Gate and direct results were identical for every request.
- **Container ACLs** (X7, replacement) were written with `stratum pod acl put <container>/ <file>` (A's key, through the gate). The server stored them beside the container, as `/pods/<pk>/<container>.acl`. The replacement test wrote them with a raw `PUT` to that same path.
- **Stand-in for the application key.** B, a second admitted member (`active`), because the Step 2 gate admits a non-owner only if active. B is an ordinary Nostr key to the pod server, so the pod's behaviour is the same for an application key. What the stand-in cannot show is the Step 3b gate branch that admits an installation key on its owner's pod only.
- **Processes.** Each test killed its stack when it ended. `pgrep` afterwards showed none of mine. One pod server from the host's own estate was already running before the spike and is not mine.
- **Not established.** Behaviour of the release binary as opposed to the debug build; behaviour through the Step 3b gate (it does not exist yet); anything under real TLS; inherited rules "copied in" to a container ACL (see X7); a nested container that has its own ACL.

## Summary

| ID | Answer |
|---|---|
| X4 | Yes. Through the gate and directly: `PUT` with `If-None-Match: *` on an existing resource is **412** and the body is unchanged; on an absent resource it is **201** and creates it. `If-Match: <stale>` is 412, unchanged; `If-Match: <current>` is 201 and replaces. The gate forwards both headers. |
| X9 | Same answers on `PUT` of an `.acl`: 412 on `If-None-Match: *` when the ACL exists, 412 on a stale `If-Match`, 201 on the current one, 201 creating an absent ACL with `If-None-Match: *`. |
| X7 | Yes. `acl:default` alone on the container is enough for a second key to read and write existing and new children, nested containers and the container's own listing. `acl:accessTo` alone gives only the container itself. Nothing outside the container, and not its own ACL, is reachable. Full ACL text below. |
| O3 | **Refuses.** A full cache refuses new event IDs (the request is treated as unauthenticated, 401) and never evicts a live one. Read at `solid-pod-rs/src/auth/replay.rs:285-300`, confirmed with a cache of 40. |
| ACL replacement | Effective for the very next request. 5 of 5 grant/revoke cycles, and a concurrent-read run, showed no stale grant. |
| Unnamed key | **403**, not 401. The gate passes the pod's status through unchanged. 401 is only for an absent or invalid `Authorization`. |

## X4. Conditional `PUT` of a resource, through the gate

Resource `/pods/<pkA>/x4gate/f.txt`, owner A, content type `text/plain`. Each `GET` below was by A. `<E1>` is the ETag returned by the first `GET`. The `ETag` values are the SHA-256 of the body in quotes, and the `PUT` response carries the new one.

| # | Request | Status | Stored body afterwards |
|---|---|---|---|
| 1 | `PUT` body `body-v1`, `If-None-Match: *` (resource absent) | **201** | `body-v1` |
| 2 | `PUT` body `body-v2`, `If-None-Match: *` (exists) | **412**, body `precondition failed` | `body-v1` |
| 3 | `PUT` body `body-v3`, `If-Match: "deadbeef"` (stale) | **412** | `body-v1` |
| 4 | `PUT` body `body-v4`, `If-Match: <E1>` (current) | **201**, new `ETag` | `body-v4` |
| 5 | `PUT` body `body-v5`, `If-Match: <E1>` (now stale) | **412** | `body-v4` |
| 6 | `PUT` body `body-v6`, `If-Match: *` (exists) | 201 | `body-v6` |
| 7 | `PUT` body `body-v7`, `If-None-Match: "other"` | 201 | `body-v7` |

Two further checks, from a separate run:

- `PUT` with `If-None-Match: <the current ETag>` on an existing resource: **412**, body unchanged (`one`). `If-None-Match: "other"`: 201 and replaced.
- `PUT` with `If-Match: "x"` on a resource that does not exist: **412**, and a later `GET` is 404, so nothing was created.

Gate and direct runs gave the same statuses, bodies and `ETag` values for every row. The gate therefore forwards `If-Match` and `If-None-Match` unchanged (they are in its allow-list, `crates/stratum-gate/src/handler.rs:37-46`) and does not change the answer.

Source (read): `check_write_preconditions`, `solid-pod-rs-server/src/lib.rs:446-471`, called under the per-resource lock on `PUT` at `lib.rs:2225` (and on the other write routes at `lib.rs:2529` and `lib.rs:3182`). The comparison is `ldp::evaluate_preconditions`, `solid-pod-rs/src/ldp.rs:1695-1750`: `If-Match: *` fails when the resource is absent; `If-Match: <tag>` uses strong comparison; `If-None-Match: *` fails when the resource exists (for a write method); `If-None-Match: <tag>` fails when the tag matches.

Order of checks on a `PUT` of an `.acl` (`lib.rs:2210-2225`, read, and observed): authorisation, then the lockout guard (409), then body validation (400), then the precondition (412). A malformed ACL with `If-None-Match: *` on an existing ACL answered **400**, and an ACL without the owner's Control answered **409**, in both cases not 412. A client that gets 412 can be sure its ACL was acceptable. A client that gets 400 or 409 learns nothing about the precondition.

## X9. Conditional `PUT` of an `.acl`

Resource `/pods/<pkA>/x9gate/r.txt` (created first), ACL `/pods/<pkA>/x9gate/r.txt.acl`. Every body was a valid ACL naming A with Read, Write and Control on the resource, plus a `# version n` comment so the bytes differ. `<E1>` is the ACL's ETag from a `GET` of the `.acl`.

| # | Request | Status | ACL afterwards |
|---|---|---|---|
| 1 | `PUT` ACL v1, `If-None-Match: *` (absent) | **201**, `ETag` returned | v1 |
| 2 | `PUT` ACL v2, `If-None-Match: *` (exists) | **412** | v1 (same `ETag`) |
| 3 | `PUT` ACL v3, `If-Match: "deadbeef"` | **412** | v1 (same `ETag`) |
| 4 | `PUT` ACL v4, `If-Match: <E1>` | **201**, new `ETag` | v4 |
| 5 | `PUT` ACL v5, `If-Match: <E1>` (now stale) | **412** | v4 (same `ETag`) |
| 6 | `PUT` ACL v6, `If-Match: *` | 201 | v6 |

Direct requests gave the same results. The `.acl` write goes through the same `check_write_preconditions` call as any resource (`lib.rs:2225`, after the lockout guard at `lib.rs:2210-2218`). I did not test a container's ACL (`<container>.acl`) with a condition; it is the same handler, but that is read, not observed.

## X7. A second key on a container ACL with `acl:default`

Setup: container `x7a/` (and `x7b/`, `x7c/` for the variants) owned by A. Before the ACL was written, A put `x7a/existing.txt`, `x7a/sub/deep.txt`, `x7a2/f.txt` (a sibling whose name starts with the container's name) and `outside/o.txt`. Then A wrote the container ACL below. B is the stand-in key; `<pkA>` and `<pkB>` are the 64-hex keys.

The full working ACL (`stratum pod acl put x7a/ <file>`, stored at `/pods/<pkA>/x7a.acl`). The `acl:default` rule alone is enough, as the second variant shows, but this is the one I recommend because it also gives B the container itself under `accessTo`:

```turtle
@prefix acl: <http://www.w3.org/ns/auth/acl#> .
<#owner> a acl:Authorization ;
  acl:agent <did:nostr:<pkA>> ;
  acl:accessTo </pods/<pkA>/x7a/> ;
  acl:default </pods/<pkA>/x7a/> ;
  acl:mode acl:Read, acl:Write, acl:Control .
<#app> a acl:Authorization ;
  acl:agent <did:nostr:<pkB>> ;
  acl:accessTo </pods/<pkA>/x7a/> ;
  acl:mode acl:Read, acl:Write .
<#appd> a acl:Authorization ;
  acl:agent <did:nostr:<pkB>> ;
  acl:default </pods/<pkA>/x7a/> ;
  acl:mode acl:Read, acl:Write .
```

Results as B, through the gate. Columns are the three ACL variants: **both** (the ACL above, rules `#app` with `accessTo` and `#appd` with `default`), **default only** (the `#appd` rule alone for B; the owner rule is the same), **accessTo only** (the `#app` rule alone for B).

| B's request | both | default only | accessTo only |
|---|---|---|---|
| `GET x7a/` (listing) | 200 | 200 | 200 |
| `GET x7a/existing.txt` (existed before the ACL) | 200 | 200 | **403** |
| `PUT x7a/existing.txt` (overwrite) | 201 | 201 | 403 |
| `PUT x7a/new.txt` (new child) | 201 | 201 | 403 |
| `GET x7a/new.txt` | 200 | 200 | 403 |
| `GET x7a/sub/deep.txt` (nested, existed before) | 200 | 200 | 403 |
| `PUT x7a/sub/deep2.txt` (new file in nested container) | 201 | 201 | 403 |
| `PUT x7a/newdir/n.txt` (creates a nested container) | 201 | 201 | 403 |
| `GET x7a/newdir/n.txt` | 200 | 200 | 403 |
| `DELETE x7a/new.txt` | 204 | 204 | 403 |
| `GET outside/o.txt` | 403 | 403 | 403 |
| `PUT outside/p.txt` | 403 | 403 | 403 |
| `GET /pods/<pkA>/` (pod root) | 403 | 403 | 403 |
| `GET x7a2/f.txt`, `PUT x7a2/g.txt` (name-prefix sibling) | 403 | 403 | 403 |
| `GET /pods/<pkA>.acl` (root ACL) | 403 | 403 | 403 |
| `GET x7a.acl` (the container's own ACL) | 403 | 403 | 403 |
| `PUT x7a.acl` (B rewrites the ACL) | 403 | 403 | 403 |

Findings:

1. **`acl:default` is what covers children.** With `default` only, B has full Read and Write on existing children, new children, files in nested containers, and new nested containers. With `accessTo` only, B reaches the container itself (the listing) and no child.
2. **`acl:default` also covers the container itself.** In the default-only variant the listing of `x7b/` was 200 although no `accessTo` named B. So the answer to "what must the ACL contain" is: `acl:default` alone suffices for B; an `accessTo` rule for B is not needed. The owner's rule should carry both, because the lockout guard (409) needs the owner's Control on the container (see the profile spike).
3. **Nothing outside the container is reachable**, including the pod root, the name-prefix sibling and the root ACL. B cannot read or write its own container's ACL: Control was not granted.
4. **The owner's rule coexists.** A kept Read on `x7a/existing.txt` after B overwrote it and read the container's ACL with 200 in every variant.
5. **An admitted key not named in the ACL (C) gets 403** on `x7a/existing.txt`, in all three variants, through the gate and directly.
6. The `WAC-Allow` header on the 403 for `x7a.acl` read `user="read write append"` (B's rights on the container as the pod computes them), and `user=""` elsewhere. It is advisory; I did not trace it.

Not established: the question says "inherited rules copied in". The container ACL here is a fresh document with the owner's rule only, which is what the lockout guard requires. I did not test copying the root ACL's rules into it, or a nested container that has its own ACL (by Step 2's nearest-ACL-wins finding, such a container would not inherit B's grant).

## Replacing an ACL: is the change effective at once?

Container `rep/` with `rep/f.txt`. Owner A wrote the grant (owner rule, plus B with `accessTo` and `default`, Read and Write) with `PUT /pods/<pkA>/rep.acl`, then the revoking ACL (owner rule only), and B read after each, in the order below. Observed, five cycles, all identical:

| Step | Status |
|---|---|
| A `PUT` granting ACL | 201 |
| B `GET rep/f.txt` straight after | **200** |
| A `PUT` revoking ACL | 201 |
| B `GET rep/f.txt` straight after (the next request) | **403** |
| B `PUT rep/f.txt` straight after | **403** |

A second run had B reading in a tight loop in another thread while A revoked. Requests that started before A's revoking `PUT` returned: 19 × 200 and 1 × 403 (the one in flight when the write landed). Requests that started after it returned: **20 of 20 were 403**. No request started after the revoke returned was granted.

Reading the source found no ACL decision cache in the pod server: `grep` for `cache` in `solid-pod-rs/src/wac/` finds none, and the data routes evaluate the ACL from storage on each request (`solid-pod-rs-server/src/lib.rs:1544`). The observation is the evidence; the grep is a negative result and not proof. The ACL `PUT` is made under the resource lock (`lib.rs:2224`), so a request cannot see a half-written ACL. What I did not test: a request already past authorisation when the ACL changes (the one 403 in flight above is consistent with either order).

## O3. The pod server's NIP-98 replay guard when full

**Read** (`solid-pod-rs/src/auth/replay.rs`, crate `solid-pod-rs` at the version of the binary):

- The store is an in-memory LRU of event ID to first-seen time, behind one mutex (`replay.rs:141-152`). Capacity comes from `SOLID_POD_NIP98_REPLAY_MAX_SIZE`: a positive integer, otherwise the default 10,000 (`replay.rs:94`, `replay.rs:98`, `replay.rs:159-164`). The server builds it once from the environment (`solid-pod-rs-server/src/lib.rs:203-204`).
- The TTL is at least `2 × 60 + 2 = 122` s (`replay.rs:86`; tolerance `auth/nip98.rs:28`); a smaller operator value is raised to it (`replay.rs:105-110`).
- `check_and_record` (`replay.rs:265-304`): an ID seen within the TTL is refused as `Replayed`, without refreshing it (`replay.rs:273-278`). For a new ID with the cache full, it first drops entries older than the TTL (`replay.rs:287-291`); if the cache is still full it returns `CapacityExhausted` (`replay.rs:292-300`). **An unexpired entry is never evicted**; the module documentation says so and gives the reason (`replay.rs:33-55`).
- The server treats any error from the guard as an unauthenticated request: it logs a warning and returns `None` for the caller (`solid-pod-rs-server/src/lib.rs:958-968`), which becomes 401. The ID is recorded at authentication, before the ACL is consulted (`lib.rs:958`), so a request that is later refused with 403 still uses a slot (read, not observed).

**Observed** with `SOLID_POD_NIP98_REPLAY_MAX_SIZE=40`, set in the environment of the test process. The stock launcher clears the environment, so I let my snapshot copy of the launcher pass that one variable on; the shipped launcher does not, so the shipped node always runs at the default 10,000. A's key, requests direct to the pod server, each with a distinct event ID:

| Step | Result |
|---|---|
| Setup (claim, three admissions, joins; 9 slots used before my first request, by subtraction) | all succeeded |
| 31 signed `GET /pods/<pkA>/` | 200 each |
| the 32nd | **401** (empty body; `WWW-Authenticate: Nostr realm="Solid"`) |
| Replay of the very first accepted token | **401** (an evicting cache would have accepted it: it did not) |
| Two further, brand-new, never-seen tokens | 401, 401 |
| A new request through the gate while full | **401**, the pod's own response passed through (`WWW-Authenticate: Nostr realm="Solid"`) |
| After waiting 130 s (past the 122 s TTL) | brand-new token: 200; a second: 200 |

So when full the guard **refuses**, it does not evict, and it recovers by itself once entries age past the TTL. Consequences for the contract:

- The 40 = 9 + 31 count shows that every gated request spends one slot in the pod's cache, because the gate forwards the client's `Authorization` unchanged (it forwarded it in this run: a request through the gate was refused when the pod's cache was full). With the default 10,000 and a 122 s TTL the sustained ceiling is about 81 requests per second (`replay.rs:118-119`), counted over all callers of the pod, not per member.
- A refusal is a 401, not a 429 or 503, so a full cache looks like a failed signature to the caller. The job runner's retry policy should not treat a 401 from the pod as proof that the key is wrong.
- If an evicting guard were in use a replay the gate also missed could pass. This one does not evict, so that risk does not arise from capacity. It remains true that the guard is process-local and forgets everything on restart (`replay.rs:16-31`).

## Which status for a request signed by a key the ACL does not name

Observed:

| Request | Direct to pod | Through the gate |
|---|---|---|
| Admitted key B or C (valid signature), resource they are not granted: `GET`, `PUT` | **403**, empty body, `WAC-Allow: user="", public=""` | **403**, same |
| No `Authorization` | 401, empty body, `WWW-Authenticate: Nostr realm="Solid"` (from the earlier profile spike) | **401** from the gate itself, JSON body `{"error":{"code":"unauthorized","message":"a signed request is required"}}`, `WWW-Authenticate: Nostr` |
| Valid signature refused by the pod's replay guard | 401, empty body | 401, the pod's response unchanged |

The gate passes the pod's 403 through unchanged (status, empty body, `WAC-Allow`). A gate-made 401 for a missing header has a JSON body of its own; the pod's 401 does not. The two 401 forms differ, the 403 does not.

## Points that differ from, or are not in, step-3b.md

1. **O3's premise ("If it evicts, a replay the gate also missed could pass").** It does not evict; it refuses. The cost is availability, not integrity, and it is shared by all members of the node (about 81 requests per second at the default size and TTL).
2. **X7 asks about "inherited rules copied in".** Not tested (see X7). The working ACL contains the owner's rule and the key's rule, nothing else, and the pod server did not need more.
3. **X7: `accessTo` is not needed for the application key, and `acl:default` alone also covers the container itself.** The contract should state the grant as one `acl:default` rule, not as an `accessTo` plus `default` pair. An `accessTo`-only rule would silently give no access to children.
4. **A conditional write that is also malformed answers 400 or 409, not 412** (order of checks above). A client that wants to detect a lost race on an ACL must send a well-formed ACL.
5. **An unnamed admitted key gets 403, not 401.** If a contract row or a test expects 401 for "key not in the ACL", it will not match.
6. **An application key's request is refused with 401 if the pod's replay cache is full**, in which case the gate has already admitted it. The proxy should not mark an installation's key as bad on a single 401.
