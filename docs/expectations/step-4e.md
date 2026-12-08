# Step 4e expectations: memory access from a federated node

Roadmap: [Step 4e](../design/roadmap.md) ("a member grants a named principal on a trusted peer access to chosen memory collections, carried over the federation transport"). Source decisions: D16 in [ADR](../design/ADR.md) (one writer for a corpus; "Step 4e needs caller identity at the service socket"), D08 (egress off after a restore) and D12 (a member trusts their own node). Transport: the Step 4a federation worker. Earlier design text: [agent runtime](../design/agent-runtime.md).

## Status of this contract

Revision 1 (8 December 2026), written with the build. It describes what the code does; where the code and the design note it was built from differ, the code is described and the difference is listed under [Where this differs from the design](#where-this-differs-from-the-design).

Cases marked **tests** are integration tests of one controller (`cargo test -p stratum-controller --test step4e`): a real `stratumd` on its own runtime with the in-process signer, a stand-in grant socket on a Unix socket, a peer node's real signer that seals each request and opens each answer, and the rumor handed to the node through `ServerHandle::receive_federation_wrap`, with no relay. **store** is `cargo test -p stratum-store --test acceptance memory::`. **unit** names the crate. **gate** is `cargo test -p stratum-gate --test gate tenant::`. **client** is `cargo test -p stratum-node-cli --test memory`, against the client's stand-in gate. **review** is read, not executed. **host** needs two real nodes with a relay between them; none has been run.

**The two rumor kinds are provisional.** A request travels as a rumor of kind **24510** and its answer as kind **24511** (`MEMORY_REQUEST_KIND`, `MEMORY_ANSWER_KIND` in `stratum-node-core`). The numbers are in the ephemeral range and were not in the NIP kind registry on 8 December 2026. They are never seen unwrapped on a relay, and an administrator allows them per peer, but they may change before this step is ticked, and nodes on different numbers cannot talk.

## What this slice delivers, and what it leaves out

A member signs a grant, with their own key, naming a peer node their administrator trusts, a principal on that node (a key), up to 16 namespaces of their memory, read access and an expiry. The principal, holding that key, signs a request for one search or one retrieve with it; their own node carries it to the granting node over federation; the granting node's controller checks the request against the grant and reads the member's memory through a read-only socket on the member's memory server; the answer comes back as one message and is shown once.

Left out, with the reason:

| Left out | Why |
|---|---|
| A principal that is an agent in a workspace | A member's key is not on the node (D04, D10). The principal of this slice holds their own key: a person running `stratum`. An agent principal needs a custodied key and is a later slice with its own contract. |
| Writing to another member's memory | Read only. D16 refuses a second writer; tenant memory has no governed write path yet. |
| A shared corpus | The grant socket refuses to start on an `agentbox` corpus not marked as the server's own (MG27). The service-node item on the roadmap is where a shared corpus is read across nodes. |
| More than one message per answer | An answer fits 4,096 bytes as it sits in the rumor. A value over about 3,000 bytes arrives cut, with its stored length. |
| Listing namespaces or keys | No operation lists either. A retrieve of a missing key in a granted namespace answers `ok` with no result, which is within the grant. |
| Hiding timing | A read happens only for a granted namespace, so an asker could time the difference between granted and not. The bytes are identical (MG16); the time is not. |
| Detecting a peer that changes an answer on its own side | The asking member trusts their own node (D12). Not detected. |
| An administrator's approval of each grant | The administrator's part is the peer and its allowed kinds. |
| Starting the memory server per member | The operator runs `stratum-memory` with `--grant-socket` per member; nothing in `deploy/` starts it or mounts the sockets into the controller (see [memory grants](../memory-grants.md)). |

## Terms

- **Grantor**: the member who signs a grant; always the request's signer, never a body field.
- **Peer**: the trusted node the grantee asks through; for the answer, the node that asked.
- **Grantee** (principal): the key named in the grant; the key that must sign each request.
- **Request**: a NIP-98 `Authorization` by the grantee for `POST <granting node's canonical origin>/api/v1/memory/federated` over an exact JSON body, carried as the content of a kind 24510 rumor. That path is not an HTTP route; it is a name both nodes agree on so the existing verifier applies unchanged.
- **Answer**: the content of a kind 24511 rumor tagged with the request's rumor ID: `status` one of `ok`, `refused`, `stale`, `busy`, `unavailable`, and for `ok` alone `truncated` and the results.
- **Content length**: a rumor's content measured as it sits in the rumor's JSON, escaped (`federation_content_encoded_len`). A quote, backslash or control character counts two bytes or more.

## Granting

| # | Expectation | Checked by |
|---|---|---|
| MG1 | An active member's signed `POST /api/v1/memory/grants` naming a trusted peer creates one grant whose identifier is the request's event ID. The header and the exact body are stored, and verify again at the event's own time. | tests: `grants::mg1_a_signed_grant_is_stored_under_its_event_id_and_verifies_again`; store: `mg1_a_grant_is_stored_under_the_request_event_id_with_its_request` |
| MG2 | The grantor is the signer; a body cannot name another member. A suspended signer is 403 `suspended` and a non-member 403, before any stored response is looked up. Creating, listing, asking and reading an answer need an `active` member. | tests: `grants::mg2_…`; store: `mg2_only_an_active_member_grants_and_standing_is_checked_before_replay` |
| MG3 | A peer that is unknown, withdrawn, not trusted in both directions, or does not allow both kinds 24510 and 24511 is refused with one status (403) and one message. | tests: `grants::mg3_…`; store: `mg3_…` |
| MG4 | Refused with 400: zero or more than 16 namespaces, an empty name, a name over 128 bytes, a control character or `"*"`; `access` other than `read`; an expiry not after the node's time or more than 90 days ahead; a grantee who is the grantor or the peer node. The namespaces are stored sorted and once each. The client refuses the same before sending (exit 64). | tests: `grants::mg4_…`; store: `mg4_the_store_repeats_the_shape_rules`; unit (node-core): `grant_validation_*`; client: `a_grant_the_rules_refuse_is_never_sent` |
| MG5 | A second grant for the same grantor, peer and grantee replaces the first in one transaction (reason `replaced`); exactly one is live. A 33rd live grant is 409 and writes nothing. When a member grants, their revoked and expired rows beyond the newest 32 are deleted in the same transaction, so a member has at most 64 rows; each grant's creation and revocation stay in the audit log. | tests: `grants::mg5_…`; store: `mg5_a_second_grant_replaces_the_first_and_exactly_one_is_live`, `mg5_a_33rd_live_grant_is_refused_and_writes_nothing`, `old_inactive_grants_are_pruned_when_a_member_grants_again` |
| MG6 | A revocation by the grantor takes effect for the next request. Another member's revoke is 404, as for an unknown grant, and a non-member's is 403; a second revoke with the same operation returns the stored response, and a new revoke of a revoked grant is 409. The controller lets a suspended member revoke, but the gate forwards only `active` members, so through the gate a suspended member cannot (MG10). | tests: `grants::mg6_…`; store: `mg6_…`; client: `grants_are_listed_and_revoked` |
| MG7 | Withdrawing a peer revokes every live grant naming it in the same transaction (reason `peer_withdrawn`); trusting the peer again restores none. An update of the peer that leaves it ineligible (a memory kind dropped, or not both directions) revokes the same way, with cause `peer_ineligible`, and restoring the kinds revives nothing. | tests: `grants::mg7_…`; store: `mg7_…`, `an_upsert_that_makes_the_peer_ineligible_revokes_its_grants` |
| MG8 | Archiving or removing a member revokes their grants (reason `member_removed`), and no one else's; suspending does not, and a suspended grantor's grants answer `refused` until resumed (MG16). | store: `mg8_suspension_keeps_grants_and_archive_revokes_them`, `mg8_removing_a_member_revokes_their_grants_and_no_one_elses` |
| MG9 | With no `--memory-grant-dir`, grant creation is 403 ("memory grants are not enabled on this node") before the body is read, and no row is written. A node started without the flag keeps the grants it holds and reads nothing: a request under a live grant answers `unavailable`, audited with reason `disabled`, and no socket is asked. A directory longer than 24 bytes is refused at start. | tests: `grants::mg9_without_a_grant_directory_no_grant_is_made`, `answer::mg9_a_node_started_without_grant_sockets_answers_unavailable`, `grants::a_grant_directory_too_long_for_a_socket_path_is_refused_at_start` |
| MG10 | The gate forwards `GET`/`POST /api/v1/memory/grants`, `POST /api/v1/memory/grants/<id>/revoke`, `POST /api/v1/memory/remote` and `GET /api/v1/memory/remote/<id>` (each identifier 64 lower-case hexadecimal digits) to `tenant.sock`, under the rules of the other tenant routes; any other method is 405 with `Allow`. `/api/v1/memory/federated` and every near shape (prefix, trailing `/`, extra segment, upper-case or short identifier, query) is 404 and not forwarded. | gate: `mg10_the_memory_routes_are_forwarded_with_their_methods`, `mg10_the_federated_name_and_near_shapes_are_not_routes`, `mg10_the_memory_routes_refuse_as_the_other_tenant_routes_do` |

## Answering

The granting controller checks a request in this order after the inbox has committed it; the first failure decides (`crates/stratum-controller/src/memory/answer.rs`).

| # | Expectation | Checked by |
|---|---|---|
| MG11 | A request from a trusted peer, signed by the grantee, for a granted namespace, yields one answer rumor of kind 24511 tagged `p` with the asking node and `e` with the request's rumor ID, `status: ok`, carrying what the grant socket returned; a retrieve carries the value. | tests: `answer::mg11_a_granted_request_is_answered_ok_naming_the_request`, `answer::mg11_a_retrieve_carries_the_value` |
| MG12 | A request whose NIP-98 event is signed by a key other than the grantee, covers another URL or method, or whose body digest differs, answers `refused` and reads nothing. | tests: `answer::mg12_…` |
| MG13 | A request signed more than 60 seconds before or after the granting node's time answers `stale` and reads nothing. | tests: `answer::mg13_…` |
| MG14 | A body whose `node` is not this node, or whose `peer` is not the verified sender of the rumor, answers `refused`. | tests: `answer::mg14_…` |
| MG15 | The same signed request arriving in a second rumor is neither executed nor answered (audited `replay`). A request is recorded as executed only once a live grant naming its signer is found, so a key no grant names never enters the table. Its record is kept for an hour, far past the 60-second window, and then pruned. | tests: `answer::mg15_the_same_signed_request_in_a_second_rumor_is_not_run_again`, `answer::the_prune_forgets_an_executed_request_after_an_hour`; store: `mg15_…` |
| MG16 | An expired grant, a revoked grant, a suspended grantor, an unknown grantor and an ungranted namespace each answer the same bytes, `{"v":1,"status":"refused"}`. The local audit reason differs; the asker never sees it. | tests: `answer::mg16_…` |
| MG17 | A grant revoked, or a grantor suspended, while the read runs yields `refused`, and what was read is not sent: the store checks the grant again in the transaction that queues the answer. | tests: `answer::mg17_…`; store: `mg17_a_grant_that_went_while_the_read_ran_queues_nothing` |
| MG18 | With egress off, or on a restored node, or with a peer that no longer allows outbound or the answer kind, a request is neither read nor answered (counted as `egress` or `peer_outbound` in the peer's aggregated refusal record, MG22). | tests: `answer::mg18_with_egress_off_nothing_is_read_or_answered`, `answer::mg18_on_a_restored_node_nothing_is_read_or_answered`, `answer::mg18_a_peer_without_outbound_or_the_answer_kind_gets_nothing` |
| MG19 | The 31st request in a minute on one grant answers `busy` (audited `grant_rate`) and reads nothing; the 121st from one peer in a minute gets no answer and no `memory_grant.*` record (counted only), because the peer's rate is counted before any memory check audits. The Step 4a inbox's own `federation.message_received` record is written for it, as for every committed rumor, before the rate is checked. The counters are in memory and reset on restart. | tests: `answer::mg19_the_31st_request_on_one_grant_answers_busy`, `answer::mg19_the_121st_request_from_a_peer_is_dropped_before_any_audit`; unit (controller): `memory::rate::tests::mg19_…` |
| MG20 | An answer never exceeds 4,096 bytes of content as it sits in the rumor. Results that do not fit are dropped from the end and `truncated` is true; a lone retrieve value that does not fit is cut on a character boundary, keeping `value_bytes`, rather than dropped. | unit (node-core): `fitting_*`, `a_value_of_newlines_at_the_bound_is_cut_not_dropped`; tests: `answer::mg20_a_long_escaped_value_arrives_cut_to_the_content_limit` |
| MG21 | A grant socket that is absent, reports an error or takes longer than the read deadline (10 seconds, slot wait included) yields `unavailable`; at most 4 reads run on the node at once, and at most 2 for one grantor, so a slow grant cannot hold every slot. A read over the grantor's 2 is refused at once, before it waits for a node slot, and also answers `unavailable` (audited `grantor_busy`). | tests: `answer::mg21_…`; unit (controller): `memory::sidecar::tests::mg21_a_slow_sidecar_times_out_and_at_most_four_reads_run`, `memory::sidecar::tests::mg21_one_grantor_holds_at_most_two_reads` |
| MG22 | Each answered request writes one `memory_grant.read` record with the grant, grantee, peer, operation, namespace and result count and the request's event ID, and no query, key or content. Every other answer after a grant is identified writes one `memory_grant.refused` record with a reason and the grant's principals. A refusal before any grant is identified (steps 4 and 6 to 9: `egress`, `peer_outbound`, `envelope`, `no_origin`, `stale`, `signature`, `body`, `binding`, `grant`, `store`) is still answered where the design answers it, but writes no record of its own and its answer writes no `federation.message_queued` record: each peer has at most one aggregated `memory_grant.refused` record of them a minute, with the counts of each reason and the window's start, and nothing the request supplied (no rumor, request, grantor or grantee). The first after a quiet minute is written at once; the rest when the minute has passed, by the next refusal or the memory prune. | tests: `answer::mg22_…`, `answer::refusals_before_a_grant_are_answered_and_audited_once_a_minute_per_peer`; unit (controller): `memory::tally::tests::…`; store: `mg22_…`, `a_refusal_is_audited_with_principals_and_a_reason_only`, `an_aggregated_refusal_names_the_peer_its_counts_and_nothing_else`, `a_status_answer_before_a_grant_is_queued_without_an_audit_record` |
| MG23 | The inbox row for either memory kind has empty content, and `GET /api/v1/federation/messages` lists the row with empty content, so no query or answer appears in it. The rumor ID is computed over the real content. | tests: `answer::mg23_…`; store: `mg23_…` |
| MG24 | No answer names a namespace the request did not itself supply: the controller drops a row from any other namespace, as the grant socket does. | tests: `answer::mg24_…`; unit (controller): `memory::sidecar::tests::mg24_…`; review |

## Read-only socket

| # | Expectation | Checked by |
|---|---|---|
| MG25 | On the grant socket, `memory_store`, `memory_delete`, `memory_list`, `memory_health` and any unknown tool are refused before any argument is read, with `success: false` and `"socket": "grant"`. | unit (memory): `guard::tests::mg25_…` |
| MG26 | A call with no namespace, an empty one or `"*"` is refused; `limit` is clamped to 1 to 10; a search row carries at most a 300-character snippet and never the value; a retrieve carries at most 3,000 bytes cut on a character boundary, with `truncated` and `value_bytes`; only the admitted arguments reach the tool. | unit (memory): `guard::tests::mg26_…` |
| MG27 | `--grant-socket` with the `agentbox` schema and no `--own-database` refuses to start; `--unsafe-shared-writes` does not lift it. The grant socket's path must differ from `--socket` once both are resolved. | unit (memory): `guard::tests::mg27_…`, `tests::the_same_socket_under_another_spelling_is_the_same_path` |
| MG28 | The grant socket is created with mode 600 by default and is in no workspace's mounts. The runner mounts the directory holding a member's `memory.sock` into their workspace, so the server refuses to start when `--grant-socket` resolves into that directory or below it. | unit (memory): `mg28_grant_socket_is_optional_and_defaults_to_mode_600`, `mg28_a_bound_socket_has_the_mode_asked_for`, `tests::a_grant_socket_in_the_member_sockets_directory_is_refused`; review (the runner mounts no grant directory) |

## Asking

| # | Expectation | Checked by |
|---|---|---|
| MG29 | A member's `POST /api/v1/memory/remote` queues one rumor and one `pending` row (202 with the rumor ID), after checking egress, a peer trusted both ways for both kinds, the envelope's caps (raw and as content) and 30 requests a minute per member (429 `rate_limited`); it does not verify the inner signature. Only that member can read the answer; another member gets 404, as for an unknown rumor. An answer from a node other than the one asked, for an unknown rumor, with a malformed `e` tag or content that does not parse as an answer, is dropped. | tests: `remote::mg29_…`, `remote::the_remote_route_refuses_and_queues_nothing`, `remote::a_request_crosses_two_nodes_and_its_answer_comes_back`; store: `mg29_mg30_…` |
| MG30 | A pending request reads `expired` 120 seconds after it was queued, and a later answer is not stored. An answer is shown once and then deleted; one unread for ten minutes is gone (404). Any remote row unchanged for ten minutes is deleted from the store by the memory prune, which runs at start and then every minute, with or without `--federation-ca-file`, so an unread answer rests at most about eleven minutes. | tests: `remote::mg30_…`, `remote::the_prune_deletes_a_remote_request_after_ten_minutes`, `remote::an_unread_answer_is_deleted_by_the_periodic_prune_without_a_federation_ca`; store: `prune_removes_remote_requests_by_their_last_change` |

## The client

These rows are not in the design's draft; they describe `stratum memory` and are numbered after the design's rows.

| # | Expectation | Checked by |
|---|---|---|
| MG38 | `stratum memory remote search` and `retrieve` sign the inner request with the member's key for `<--grantor-origin>/api/v1/memory/federated` over the exact body sent, which names the granting node (`--peer`) as `node` and the asking node (from its admission notice, which must name `--origin`) as `peer`, the reverse of the outer request. The inner header verifies with node-core's verifier for the granting origin and not for the asking node's, and is never printed. | client: `a_remote_search_is_signed_for_the_granting_node_and_its_answer_printed` |
| MG39 | Exit codes: 0 for `ok` (with or without results), 53 `refused`, 54 `stale`, 55 `busy`, 56 `unavailable`, 57 `expired`; 8 when `--wait-secs` (0 to 120, default 30) ends first, naming `memory remote show`. Answer text from the other node is printed with control characters escaped. | client: `each_outcome_has_its_exit_code`, `an_answer_is_read_later_and_only_once`; unit (node-cli): `memory::tests::each_answer_status_has_its_exit_code` |
| MG40 | `stratum memory grant create` states on standard error, with `--yes` too, that a peer node holding the grantee's key is the grantee and that answers rest in plaintext on the asking node, unread, for about ten minutes (at most eleven). It notes `--operation-id` with `--expires-at`, so a retry sends the same body, and prints the command the grantee runs. | client: `a_grant_is_signed_for_this_node_and_names_what_the_grantee_needs`, `a_grant_retried_with_its_operation_and_expiry_sends_the_same_request`, `the_memory_help_texts` |

## Two real nodes

None of these has been run. The steps are in [memory grants](../memory-grants.md#a-run-on-two-nodes).

| # | Expectation | Checked by |
|---|---|---|
| MG31 | On two nodes with each other as peers and both kinds allowed, member A on one grants a principal on the other; `stratum memory remote search` there prints A's snippets from the granted namespace and nothing from another. | host: not yet run |
| MG32 | After A revokes, the same command exits 53 (`refused`); after a new grant it works again. | host: not yet run |
| MG33 | The administrator suspends A: exit 53. Resumes: works. Withdraws the peer: no answer (exit 57 or 8), and trusting the peer again does not restore access. | host: not yet run |
| MG34 | Stop the asking node once its request is published; start it after two minutes and before ten: the answer is delivered to its relay subscription and dropped, and `memory remote show` reports `expired` (57). (After ten minutes the memory prune, at start and every minute, deletes the row and `show` is 404.) | host: not yet run |
| MG35 | With one node's clock set 90 seconds off, requests answer `stale` (54); corrected, they work. | host: not yet run |
| MG36 | The time from command to printed answer on the LAN, measured over 20 requests, is recorded. No figure is assumed here. | host: not yet run |
| MG37 | A third key on the asking node, not named in the grant, is refused (53); the granting node's audit shows the refusal, counted under `grant` in the asking node's aggregated record, and no read. | host: not yet run |

## Where this differs from the design

| Design | Code | Why |
|---|---|---|
| Content capped at 4,096 raw bytes | Capped at 4,096 bytes as the content sits in the rumor, escaped | A raw 4,096 bytes of quotes is 8,192 escaped; sealed and wrapped twice it passes the signer's 16 KiB request bound at the receiving node, which refuses it with 413. The Step 4a administrator message route now uses the same measure (see below). |
| A lone value too long for an answer is dropped | Cut on a character boundary, `value_bytes` kept | An answer of `ok`, truncated, with nothing in it told the asker nothing. |
| Revoking needs only a member, in any state | The controller allows it; the gate admits only `active` members | The gate's rule for every tenant route. A suspended grantor's grants answer nothing meanwhile, so no access leaks. |
| Expired and revoked rows kept | Rows beyond the newest 32 inactive are pruned when the member grants again (MG5) | Rows grew without bound. |
| Peer withdrawal revokes | Also any peer update that leaves it ineligible (MG7) | Restoring the kinds later would have revived the grants. |
| Without `--memory-grant-dir`, "any request answers unavailable" | A request is checked first; one under a live grant (made before a restart without the flag) answers `unavailable`, reason `disabled`; one with no grant answers `refused` | The grant and standing checks come before the read, as for every request. |
| The client's commands `memory grant add` and `memory remote search|retrieve` | `memory grant create|list|revoke`, `memory remote search|retrieve|show` | `create` matches `invite create`; `show` reads an answer later, after a zero or exhausted wait. |
| The grant socket's path must differ from `--socket` | It must also not be in that socket's directory or below it (MG28) | The runner mounts that directory into the workspace, so a grant socket beside `memory.sock` was reachable from it. |
| Hourly prune of executed requests | Executed requests and remote rows unchanged for ten minutes are pruned by their own pass, at start and every minute, on every node, with or without `--federation-ca-file` | An unread answer must be gone about ten minutes after it arrived (decision 9, MG30), and a member can ask a peer on a node without federation TLS, where pending rows would otherwise build up unpruned. |
| Replay (step 9) before the grant lookup (step 10) | The grant lookup first, then the executed-request table | A signature from any key verifies, so with replay first a peer could add a row per fresh key; now only a request a live grant names is recorded. A replay of a request no grant names is answered `refused` again, which says nothing new. |
| One `memory_grant.refused` record per refused request | Per request only once a grant is identified; before that, one aggregated record per peer a minute, and the status answer writes no `federation.message_queued` record | Before a grant is identified nothing but the peer is authenticated, and a trusted peer could write two permanent audit rows per request, about 345,000 a day. The answers the design requires are kept. |

## Changes to earlier contracts

- **Step 4a.** `POST /api/v1/federation/messages` refuses content over 4,096 bytes as it sits in the rumor, escaped (400), where it measured raw bytes. Before, 4,096 quotes were queued (202), the wrap came to 19,621 bytes, and the receiving node's signer refused it (413), so the message could never arrive. The signer's `POST /v1/federation/wrap` applies the same escaped measure (400 `bad_request`, as before for raw bytes), so every caller is held to it, and `stratum-telemetry` packs its frames and history messages by escaped length, so a full history message passes the route. Tests: `cargo test -p stratum-controller --test step4e admin_message::`; `cargo test -p stratum-signer --lib custody::tests::wrap_content_is_measured_escaped`; `cargo test -p stratum-telemetry wire::tests::a_full_history_message_fits_the_route_limit_escaped`.
- **Store.** The controller's database connection runs with `secure_delete` on, so a deleted row (such as an answer once read) is overwritten in the file; page images may remain in the write-ahead log until it is checkpointed and reused. Test: `cargo test -p stratum-store --lib store::tests::`.
