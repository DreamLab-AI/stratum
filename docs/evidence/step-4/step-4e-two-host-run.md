# Step 4e: memory grants between two nodes (8 December 2026)

Two nodes on `0.1.0-alpha.12`, built on each host from the release source, were run through the contract's two-host cases ([step 4e](../../expectations/step-4e.md#two-real-nodes), steps in [memory grants](../../memory-grants.md#a-run-on-two-nodes)). Six of the seven cases pass. MG35 was not run on that day: it needs a host's clock moved, and neither host was one to do that on. It was run later, at `0.1.0-alpha.19` ([MG35 at alpha.19](#mg35-at-alpha19)), and passes.

## Setup

| | |
|---|---|
| Node A (grants) | A public host. Member **A** active. A Postgres container from `deploy/compose.memory.yml`, a database from `deploy/stratum-memory-provision.sh`, and `stratum-memory` (`--schema stratum`) with `--grant-socket /run/stratum-mg/<member hex>/memory-grant.sock`, mode 600, running as user 65532. The controller was started with `--memory-grant-dir /run/stratum-mg` and the same volume mounted read-only. |
| Node B (asks) | A second host. Members **G** (the grantee) and **T** (not named in any grant), both new for this run. No grant directory. |
| Between them | The relay of the Step 4a trial (TLS 1.3, `X25519MLKEM768`). Each node already trusted the other; both administrators added the peer again with kinds 14, 24510 and 24511. Egress was on. Node A reaches the relay through a private tunnel. |
| Memory | Three entries, written straight into the member's table: `release-plan` and `relay-notes` in `project-notes`, `release-budget` in `private`. All three contain the search word. |
| Clients | Every command was run on a third machine with the `0.1.0-alpha.12` client: A through node A's public origin, G and T through a forwarded port to node B's gate (`--connect`). |
| Upgrade | Both nodes came from `0.1.0-alpha.11`. Each was stopped, its state and keys volumes copied aside, and started on the new images; both stores migrated and both relay subscriptions returned. |

## Results

| Case | Observed | |
|---|---|---|
| MG31 | A granted G read access to `project-notes` for a day. G's search printed `project-notes/release-plan` with its text, exit 0. The same search with `--namespace private` answered `refused`, exit 53. A's audit holds `memory_grant.created`, a `memory_grant.read` (`op` `search`, `outcome` `answered`) and a `memory_grant.refused` with reason `namespace`. | pass |
| MG32 | A revoked the grant (`revoked (member)`); G's search exited 53 two seconds later. A granted again; G's search exited 0. | pass |
| MG33 | The administrator suspended A: G's search exited 53 (audit reason `grantor_state`). Resumed: exit 0. Withdrew node B as a peer: G's search had no answer and ended after the 30 second wait with exit 8, and A's grant list showed the grant `revoked (peer_withdrawn)`. Node B was added again with the same kinds: G's search answered `refused`, exit 53. A granted again: exit 0. | pass |
| MG34 | Run with one change, below. G sent a request with `--wait-secs 0`. Node B's log showed it delivered to the relay; node B's controller was stopped four seconds after the send. Node A answered five seconds after the send (`state=published`). Node B was started 2 minutes 27 seconds after the send: its log shows the kind 24511 message committed and then `memory answer names no pending request from this peer; dropped`. `stratum memory remote show` printed `expired: no answer arrived within 120 s; a later one is dropped`, exit 57. A search straight afterwards exited 0. | pass |
| MG35 | Not run in this run. Run later: [MG35 at alpha.19](#mg35-at-alpha19). | pass (later) |
| MG36 | Twenty searches by G with the default wait, each exit 0: 2,043 to 2,057 ms, median 2,051 ms. The client looks for the answer every two seconds (`POLL_INTERVAL`), and every answer was there at the first look, so the figure is that interval and not the round trip. In MG34 the request reached the relay 42 ms after node B accepted it, and node A published its answer about 200 ms after committing the request. | recorded |
| MG37 | T ran G's search with T's own key: `refused`, exit 53. On node A the audit holds one aggregated `memory_grant.refused` record for node B covering it (`reason` `grant`, `counts` `grant:1`, no grantor, grantee or request named) and no `memory_grant.read` for T. | pass |

**The change in MG34.** The guide stops the asking node "as soon as" the request is published. An answer normally returns in well under a second, so that race cannot be won by hand. Node A's controller was paused (`docker pause`) before the request was sent and released one second after node B was stopped. The request waited in the relay for five seconds, inside its freshness window, and node A answered it normally. What the case checks is unchanged: an answer that arrives after the 120 second limit is dropped and the request reads as expired.

## Found on the way

- **The guide's example grant socket path could not be bound.** `/var/lib/stratum-memory-grant/<member hex>/memory-grant.sock` is 112 bytes and a Unix socket address holds 107. The guide, the crate notes and the option's help text now use `/srv/stratum-mg` and state the limit.
- **A first start reports the signer unreachable.** On both nodes the controller logged `signer unreachable at start` and settled with the signer within a second, as Compose starts the two together. Nothing was refused.

## Not covered

- MG35 was not run in this run (see [MG35 at alpha.19](#mg35-at-alpha19)).
- The entries were inserted with SQL by the database administrator, not written through the member's memory socket.
- `memory remote retrieve` was not exercised on the hosts; every request was a search.

<a id="mg35-at-alpha19"></a>
## MG35 at `0.1.0-alpha.19`

Run on 11 December 2026 on two nodes at `0.1.0-alpha.19`, the granting node on a public host and the asking node on a second host. The same maintenance window also ran the clock half of another contract's case; its result is recorded in [the Step 4f host run](step-4f-slice-1-host-run.md#alpha19-sj39).

**Baseline.** Before the window, a grant from a test member on the granting node to a test member on the asking node was in place. The grantee's search exited 0 and printed the granted snippet. A search signed by a member whose key the grant does not name was refused, exit 53 (that refusal, 0/53, is from the setup run about two minutes before the window; the window's own pre-flight re-checked only the exit 0). The two clocks agreed to the second, and the granting host reported NTP synchronised.

**What was done.**

1. The granting node's own clock was moved. Its time was recorded first (epoch and uptime, with the state of time synchronisation), and a watchdog timer was armed on that host to put the clock back after 420 seconds if the run died.
2. Time synchronisation was switched off and the clock stepped 90 seconds ahead (20:47:59 became 20:49:29).
3. The grantee's search from the asking node ran with the granting node 90 seconds ahead.
4. The clock was restored **without using the network**: true time was computed as the recorded epoch plus the uptime elapsed since, and set directly. Time synchronisation was then switched back on and the host reported it synchronised. By the output's own timestamps the clock showed the wrong time for about seven seconds of true time. The watchdog was then cancelled.
5. The same search ran again, up to three times 20 seconds apart until it exited 0. Only the final exit code was printed, so whether the first attempt succeeded is not recorded.

| Step | Observed |
|---|---|
| Granting node 90 s ahead, granted search from the asking node | exit 54 (`stale`) |
| Clock restored, time synchronisation on, watchdog cancelled | search exit 0 |

**MG35 passes as written.** One node's clock was off, requests to it answered `stale`, and once corrected they worked.

**Not shown.**

- Only the granting node's clock was moved. The asking node's clock being 90 seconds off was not run.
- One skew (+90 s, ahead), one request each side of it. No other offsets, and no search for the edge of the freshness window.
- An extra, informational request to the skewed node's own gate was refused (`signed request is not valid`). It is not a contract case and is not counted.
- How soon after the correction the search worked (the script retried up to three times and printed only the last exit code).
- The baseline used test members and a test entry, not a member's real memory.
