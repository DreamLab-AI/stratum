# Forum tier expectations: a Stratum node as the forum's private pod tier

Decisions touched: D03 (who issues invitations) and D04 (what the gate serves) in [ADR](../design/ADR.md); the Membership context in [DDD](../design/DDD.md). Surface: [web surface](../web-surface.md). Release: `0.1.0-alpha.14`.

## Status of this contract

Revision 3 (9 December 2026) answers the independent review FT-1: FT72 to FT74 are new, FT6, FT40, FT41 and FT46 change, and D17 onwards record where the fixes depart from the review's recommendations. Revision 2 (9 December 2026) is written with the build of S2: each automated S2 case names its test, FT1, FT42 and FT45 say what the build does, and the differences are added to [Where this differs from the design](#where-this-differs-from-the-design). Revision 1 came with the build of S1, revision 0 before any build. The contract assumes the owner's acceptance of the design's recommendations OD1 to OD12, which has been given. S1 and S2 are built and tested, not released and not run on a host; S3 and S4 are not built.

Slices: S1 (browser origins) covers FT1 to FT29, FT70 and FT71; S2 (steward invitations) covers FT30 to FT46, FT72 and FT73; FT74 spans S1 and S2; S3 (instance file) covers FT47 to FT54; FT55 to FT69 are the host run. Each slice merges on its own.

Cases marked **config** are checked by `cargo test -p stratum-node-config`. **gate** by `cargo test -p stratum-gate` (a stand-in controller on the run directory's sockets, a stand-in pod server). **controller** by `cargo test -p stratum-controller`. **store** by `cargo test -p stratum-store`. **cli** by `cargo test -p stratum-node-cli`. **e2e** by `cargo test -p stratum-e2e` (real binaries on loopback). **deploy** by a test that runs `deploy/host/stratum-instance` against fixture instance files with `docker` replaced by a recorder. **review** by reading the code. **host** needs the VPS, the tunnel and a browser.

## Terms

- **Listed origin**: an entry of `node.browser_origins`.
- **CORS route**: a pod path, one of the four admission routes, or the steward route, on the member listener.
- **Preflight**: a request with method `OPTIONS`, an `Origin` field and an `Access-Control-Request-Method` field.
- **CORS fields**: `Access-Control-Allow-Origin` naming the request's `Origin` exactly, `Access-Control-Expose-Headers` with the list in FT17, and `Vary` including `Origin`.
- **Steward**: a key listed in `membership.stewards`.
- **Free capacity**: `membership.max_tenants` less members that hold a slot (reserved, provisioned, active, suspended) less issued, unexpired invitations.
- **Instance file**: `/etc/stratum/instances/<instance>.env`.

## Configuration

| # | Expectation | Checked by |
|---|---|---|
| FT1 | `node.browser_origins` defaults to an empty list, apply class `Live`. With it empty, every gate answer to every request is byte for byte what alpha.13 gives (the alpha.13 gate test suite passes unchanged against the new gate), except on the steward route of S2, which alpha.13 answered 404 and which now reaches the controller (403 while no steward is listed). | config: `ft1_browser_origins_default_to_empty_and_apply_live`; gate: `browser_origins::ft1_an_empty_list_answers_byte_for_byte_as_alpha_13` (against `tests/data/ft1-alpha13-answers.txt`, written by the alpha.13 gate before the change), and the alpha.13 gate suite, unchanged |
| FT2 | An entry is accepted only if it passes the `node.canonical_origin` rule (`https://`, lowercase host, optional non-default port, no path, query, fragment or trailing slash). `http://forum.example`, `https://Forum.example`, `https://forum.example/`, `https://forum.example/x`, `null`, `*`, `https://*.forum.example` and the empty string are each refused with the field's path named. | config: `ft2_each_browser_origin_must_pass_the_canonical_origin_rule` |
| FT3 | More than 8 entries, a duplicate entry, or an entry equal to `node.canonical_origin` is refused, naming the field. | config: `ft3_count_duplicates_and_the_canonical_origin_are_refused` |
| FT4 | `membership.stewards` defaults to empty, apply class `Live`. Each entry must be 64 lowercase hex digits naming a valid x-only key; uppercase, `npub`, `did:nostr:` prefixes, a wrong length, an invalid key, a duplicate and a fifth entry are refused. | config: `ft4_stewards_are_valid_x_only_keys_at_most_four` |
| FT5 | `membership.steward_invitation_ttl_secs` defaults to 86400, accepts 60 to 604800 and refuses values outside. | config: `ft5_the_steward_ttl_defaults_to_a_day_within_a_minute_and_a_week` |
| FT6 | An applied change to `node.browser_origins` reaches the gate without a restart: within one directory poll a newly listed origin's preflight is answered 204, and a removed origin's is refused 403. A removal is live even beside a restart-class change in the same apply (FT74). | controller (`--test step2`): `directory::ft6_a_live_browser_origins_apply_wakes_the_gate_with_the_new_list`; gate: `browser_origins::ft6_a_changed_list_reaches_the_gate_without_a_restart`. Not e2e: see [where this differs](#where-this-differs-from-the-design) |
| FT7 | A directory answer whose `browser_origins` holds a malformed entry is refused whole by the gate, which keeps serving the directory it held; an answer without the field is read as an empty list. | gate: `directory::tests::ft7_browser_origins_are_read_tolerantly_and_refused_whole_when_malformed` (unit), `browser_origins::ft7_a_malformed_list_is_refused_whole_and_the_held_directory_kept` |
| FT8 | `stratum.toml`, the public configuration and its hash include `node.browser_origins` and `membership.stewards` (neither is a secret). | config: `ft8_browser_origins_are_in_the_public_configuration_and_its_hash`, `ft8_stewards_are_in_the_public_configuration_and_its_hash`, `public_hash::changing_any_public_field_changes_the_hash` |

## Preflight

| # | Expectation | Checked by |
|---|---|---|
| FT9 | A preflight from a listed origin to a pod path, asking for `PUT` with `Authorization, Content-Type`, is answered by the gate with 204, no `Content-Length` (RFC 9110 forbids one on 204), no body, the request's `Origin` in `Access-Control-Allow-Origin`, `Access-Control-Allow-Methods: GET, HEAD, PUT, DELETE`, `Access-Control-Allow-Headers: Accept, Authorization, Content-Type, If-Match, If-None-Match, Range`, `Access-Control-Max-Age: 600`, `Vary: Origin`, `X-Content-Type-Options: nosniff` and `Cache-Control: no-store`. Nothing reaches the pod server or the controller. | gate: `browser_origins::ft9_a_listed_origins_pod_preflight_is_answered_by_the_gate`, `ft9_a_preflight_keeps_the_connection_for_the_request_after_it` |
| FT10 | The same preflight to an admission route lists `GET, HEAD, POST`; to the steward route, `POST`. | gate: `browser_origins::ft10_an_admission_preflight_lists_get_head_post`, `steward::ft10_a_steward_preflight_lists_post_and_answers_carry_cors_fields` |
| FT11 | A preflight is answered identically for a member's pod, a suspended owner's pod, an unknown key's pod and a path that names no resource, and while the directory lease has run out. It is answered before the lease, method and membership decisions. | gate: `browser_origins::ft11_a_preflight_is_the_same_for_every_pod_and_without_a_lease` |
| FT12 | Refusal: a preflight asking for a method the route does not take (`PATCH` or `POST` on a pod path, `DELETE` on an admission route), or for a header outside the list (`X-Pod-Admin-Key`, `Cookie`), is 403 `preflight_refused` with no `Access-Control-Allow-Origin`. | gate: `browser_origins::ft12_a_preflight_for_another_method_or_field_is_refused` |
| FT13 | Refusal: a preflight from an unlisted origin is 403 `origin_refused` with no CORS field, as in alpha.13. An `OPTIONS` from a listed origin without `Access-Control-Request-Method` is not a preflight: on a pod path it is 405 with `Allow: GET, HEAD, PUT, DELETE` and the CORS fields (FT19); on an admission route, 405 with `Allow: GET, HEAD, POST` and the CORS fields. | gate: `browser_origins::ft13_unlisted_preflight_and_options_without_a_request_method` |
| FT14 | Refusal: a preflight from a listed origin to the front page, `/_stratum/…`, a tenant route or any path outside the allow-list gets alpha.13's answer for that path, with no CORS field. | gate: `browser_origins::ft14_a_preflight_off_the_cors_routes_gets_alpha_13s_answer` |
| FT15 | Refusal: a preflight on the proxy listener is refused as alpha.13 refuses any request there that is not a listed application key's pod request, with no CORS field. | gate: `browser_origins::ft15_a_preflight_on_the_proxy_listener_is_refused_as_before` |
| FT16 | Without a directory, a preflight is 503 `gate_unavailable`, as every route. | gate: `browser_origins::ft16_without_a_directory_a_preflight_is_503` |

## Answers to a listed origin

| # | Expectation | Checked by |
|---|---|---|
| FT17 | A member's signed `GET` of their own pod container from a listed origin is forwarded and answered with the pod server's relayed fields plus `Access-Control-Allow-Origin: <origin>`, `Access-Control-Expose-Headers: ETag, Last-Modified, Location, Link, WAC-Allow, Allow, Accept-Patch, Accept-Post, Accept-Put, Content-Range, Accept-Ranges, Retry-After, WWW-Authenticate, MS-Author-Via, Updates-Via` and `Vary` including `Origin` once. | gate: `browser_origins::ft17_a_members_get_from_a_listed_origin_is_relayed_with_cors_fields`, `ft17_a_relayed_vary_is_merged_with_origin` |
| FT18 | `PUT`, `DELETE` and `HEAD` from a listed origin behave as FT17, with the alpha.13 decisions unchanged (body limits, quota, write pause, replay). | gate: `browser_origins::ft18_put_delete_and_head_from_a_listed_origin` |
| FT19 | Every gate refusal made after the request is classified as a CORS route, while the gate holds a directory listing the `Origin`, carries the CORS fields: 400 `path_shape`, 401 with `WWW-Authenticate: Nostr`, 403 `forbidden`, 403 `suspended`, 404, 405, 408, 413, 429 with `Retry-After`, 503, 507. Status and body are those alpha.13 gives. Refusals made before classification (grammar 400, 404 for a path outside the allow-list) and with no directory held (503) carry no CORS field. | gate: `browser_origins::ft19_refusals_on_a_cors_route_carry_the_cors_fields`, `ft19_rate_limit_timeout_and_lease_refusals_carry_the_cors_fields`, `ft19_refusals_before_classification_carry_no_cors_field` |
| FT20 | The unsigned profile read from a listed origin is answered as in alpha.13 plus the CORS fields; a refused profile read (404, 503) also carries them. No other unsigned request is served. | gate: `browser_origins::ft20_the_profile_read_from_a_listed_origin` |
| FT21 | A non-member key's signed request from a listed origin is 403 at decision 6 with the CORS fields, and nothing is forwarded. | gate: `browser_origins::ft21_a_non_member_from_a_listed_origin_is_403_with_cors_fields` |
| FT22 | A request from a listed origin signed for `<listed origin><path>` instead of `<canonical origin><path>` is 401 and nothing is forwarded. | gate: `browser_origins::ft22_a_signature_over_the_listed_origin_is_refused` |
| FT23 | `Access-Control-Allow-Credentials` never appears in any gate answer. `Access-Control-Allow-Origin` is never `*` and never a value other than the request's own listed `Origin`. | gate: `browser_origins::ft23_never_credentials_never_a_wildcard_never_another_origin`, and `assert_cors` in every listed-origin case; review: `Cors` in `handler.rs` is the only writer of the fields |
| FT24 | `Access-Control-*` fields sent by the pod server or the controller are still dropped; only the gate's own reach the caller. | gate: `browser_origins::ft17_a_members_get_from_a_listed_origin_is_relayed_with_cors_fields` (pod server), `ft71_admission_answers_to_a_listed_origin_carry_cors_fields` (controller) |
| FT25 | While some origin is listed, every answer on a CORS route carries `Vary` including `Origin`, with or without an `Origin` in the request (with none listed, FT1 holds); other answers carry no new field when no listed `Origin` is sent. | gate: `browser_origins::ft25_vary_on_cors_routes_and_nothing_new_elsewhere` |
| FT26 | Refusal: a listed origin on a tenant route, the front page or its assets is 403 `origin_refused`, as any foreign origin in alpha.13. | gate: `browser_origins::ft26_a_listed_origin_off_the_cors_routes_is_refused` |
| FT27 | The request log records preflights with route class and decision (`preflight`, `preflight_refused`), and records the `Origin` value on every request from a listed origin; it still never records an `Authorization` value, a query string or a body. | gate: `browser_origins::ft27_the_log_records_preflights_and_the_listed_origin` |

## Methods

| # | Expectation | Checked by |
|---|---|---|
| FT28 | The gate forwards to the pod server only `GET`, `HEAD`, `PUT` and `DELETE` on pod paths, as in alpha.13. `POST` and `PATCH` to a pod path, with no `Origin`, the canonical origin or a listed origin, signed or not, are 405 with `Allow: GET, HEAD, PUT, DELETE` (an unlisted origin is 403 at decision 2 first); `DELETE` of a root ACL stays 405. | gate: `browser_origins::ft28_post_and_patch_to_a_pod_stay_405` |
| FT29 | The pod image's `solid-pod-rs-server` is built without the `git` feature: `GET /pods/<pk>/_git/status` signed by the owner is an ordinary read that the pod server answers 404; `GET /pods/<pk>/x/info/refs` is 501 from the pod server. | gate (`--test real_pod`, the real pod server): `ft29_the_pod_server_is_built_without_git`. Not e2e |

## Steward invitations

| # | Expectation | Checked by |
|---|---|---|
| FT30 | With `membership.stewards` empty, every `POST /api/v1/steward/invitations` that reaches the controller is 403 `forbidden`, and no invitation or audit record of issue is written. | controller (`--test step2`): `steward::ft30_with_no_stewards_listed_every_request_is_403` |
| FT31 | A steward's signed request `{node, operation_id, subject}` with free capacity is answered 201 with `{invitation, subject, expires_at, origin, node, join_url}`; `expires_at` is now plus `membership.steward_invitation_ttl_secs`; `join_url` is `<canonical origin>/#/join/<invitation>`. An audit record `invitation.issued` names the steward's key as actor and `via: steward`. | controller: `steward::ft31_a_steward_issues_an_invitation_with_a_join_link`; store: `forum_tier::ft31_a_stewards_invitation_names_the_steward_as_issuer_and_actor`. Not e2e |
| FT32 | The same request again with the same `operation_id` returns the same answer and issues nothing new; the same event ID again returns the stored answer even outside the signing window. | controller: `steward::ft32_the_same_request_again_returns_the_same_answer`; store: `forum_tier::ft31_…` (replays) |
| FT33 | Refusal: a signer not in `membership.stewards`, including the administrator's key if not listed and a member's key, is 403 with one body for all of them; nothing is written. | controller: `steward::ft33_anyone_not_listed_gets_one_403_body` |
| FT34 | Refusal: a bad signature, a URL other than `<canonical origin>/api/v1/steward/invitations`, a method other than `POST` in the event, a stale event, or a `payload` tag that is not the body's SHA-256 is 401; nothing is written. | controller: `steward::ft34_a_request_that_does_not_verify_is_401` |
| FT35 | Refusal: an unknown body field, a malformed key, or a `node` other than this node's is 400. | controller: `steward::ft35_a_malformed_body_is_400` |
| FT36 | Refusal: `expires_in` above `membership.steward_invitation_ttl_secs` is 400; one at or below it is honoured. | controller: `steward::ft36_the_lifetime_is_bounded_by_the_steward_ttl` |
| FT37 | Refusal: with `membership.invitations_enabled = false`, a steward's request is 403 `invitations_disabled`. | controller: `steward::ft37_with_invitations_disabled_a_steward_is_refused` |
| FT38 | Refusal: with no free capacity (members holding a slot plus issued, unexpired invitations equal `max_tenants`), a steward's request is 409 `no_capacity` and nothing is written. The administrator's own issue is not affected by this rule. | controller: `steward::ft38_no_free_capacity_is_409_and_the_administrator_is_not_held_to_it`; store: `forum_tier::ft38_no_free_capacity_refuses_the_steward_and_writes_nothing` |
| FT39 | Two steward requests racing for the last free slot: exactly one is 201, the other 409 `no_capacity`. | store (`--test acceptance`): `forum_tier::ft39_two_stewards_racing_for_the_last_slot_get_one_invitation` (two handles, two threads, 40 rounds) |
| FT40 | A steward-issued invitation for a removed key whose pod data is present is refused 409 `subject_removed` (FT72), not `pod_data_present`: the key's case is decided before its pod data. | controller: `steward::ft72_a_removed_key_is_409_subject_removed` |
| FT41 | Removing a key from `membership.stewards` refuses its next request with 403 within one apply, even beside a restart-class change (FT74); invitations it issued before stay issued until they expire or the administrator revokes them. | controller: `steward::ft41_a_removed_steward_is_refused_and_its_invitations_stay` |
| FT42 | Gate: the steward route is served on the member listener only (403 `app_forbidden` on the proxy listener), to `POST` only (405 `Allow: POST`), for a claimed author that is not a listed application key (403 `app_forbidden`), under its own gate-wide window at `limits.admission_requests_per_minute`, separate from `redeem` (429 with `Retry-After`; exhausting it leaves `redeem` unaffected, and the reverse) and a 64 KiB body limit (413), and forwards only `Authorization`, `Content-Type` and `Content-Length`. | gate: `steward::ft42_the_steward_route_is_confined_and_forwarded_with_three_fields`, `ft42_the_steward_window_is_apart_from_redeems`, `ft42_the_steward_route_needs_a_current_lease`; unit: `ratelimit::tests::ft42_the_steward_window_is_apart_from_redeems` |
| FT43 | Gate: `/api/v1/steward/invitations/` with a trailing slash, with a query, or any other path under `/api/v1/steward` is 404. | gate: `steward::ft43_only_the_exact_target_is_the_steward_route` |
| FT44 | A steward-issued invitation is redeemed through the existing admission routes exactly as an administrator-issued one, including the capacity check at redemption and the single-use rule; a second redemption is refused as alpha.13 refuses it. | controller: `steward::ft44_a_stewards_invitation_is_redeemed_as_any_other`. Not e2e |
| FT45 | `stratum steward invite <subject> --origin <url>` with the key in `--key-file <file>` prints the invitation and join link on 201, exits non-zero with the node's error code on each refusal above, and never prints the key. | cli (`--test steward`): `ft45_steward_invite_prints_the_invitation_and_the_join_link`, `ft45_steward_invite_json_and_lifetime`, `ft45_each_refusal_exits_with_the_nodes_code`, `ft45_local_refusals_send_nothing_signed` |
| FT46 | A steward who is not a member gains nothing else: its signed requests to any pod path are 403 at decision 6, to tenant routes 403, and it has no route to `/api/v1/invitations`, `/api/v1/members` or any administrator route through the gate (404). Nor can it make itself a member: its own key is refused (FT73). | gate: `steward::ft46_a_steward_who_is_no_member_gains_nothing_else`. Not e2e |
| FT72 | Refusal: a steward-issued invitation for a key whose membership the administrator ended, `removed` or `cancelled`, is 409 `subject_removed`, whatever pod data or workspace is left, and with no free capacity too; nothing is written. Only the administrator invites such a key again, and the administrator still can. | store (`--test acceptance`): `forum_tier::ft72_a_steward_cannot_invite_a_key_the_administrator_ended` (removed with no pod data, cancelled, the administrator re-invites); controller: `steward::ft72_a_removed_key_is_409_subject_removed` (removed with pod data) |
| FT73 | Refusal: a steward-issued invitation for the steward's own key is 403 `self_invitation`, whether or not the steward is a member; one for a key that is a member already, `reserved`, `provisioned`, `active` or `suspended`, is 409 `subject_is_member`, one answer for every such state. Nothing is written and no capacity is spent. The client exits 61, 62 and 63 for `self_invitation`, `subject_removed` and `subject_is_member`. | store: `forum_tier::ft73_a_steward_cannot_invite_itself_or_a_member`; controller: `steward::ft73_a_steward_cannot_invite_itself_or_a_member`; cli: `ft45_each_refusal_exits_with_the_nodes_code`, and the doctests of `exit::SELF_INVITATION`, `exit::SUBJECT_REMOVED` and `exit::SUBJECT_IS_MEMBER` |
| FT74 | An apply that also changes a restart-class field (so `restart_required` is true and the revision runs only after the restart) still removes at once: an entry it drops from `node.browser_origins` leaves the directory, with a newer revision, and a key it drops from `membership.stewards` is refused 403 on its next request. An entry such an apply adds waits for the restart. Until then the origins and stewards in force are those both the running configuration and the latest applied revision list. | controller (`--test step2`): `directory::ft74_an_origin_removed_beside_a_restart_change_leaves_the_directory_at_once`, `steward::ft74_a_steward_removed_beside_a_restart_change_is_refused_at_once` |

## Instance file and wrapper

| # | Expectation | Checked by |
|---|---|---|
| FT47 | `deploy/examples/instance.env.example` lists every variable in the design's table with a placeholder, and `docker compose -f deploy/compose.yml --env-file <it> config` and the same for `deploy/tenant-compose.yml` resolve with no unset-variable error once placeholders are filled. | deploy |
| FT48 | `stratum-instance check` with two instance files that differ in every listed value exits 0. | deploy |
| FT49 | Refusal: `stratum-instance check` exits 1, naming both files and the value, when two instance files share a gate port, a node port, a project, a tenant project, a bridge directory, a state directory, a slot directory, a workspace root or a public origin. | deploy |
| FT50 | Refusal: two instance files sharing a tenant user are refused unless both set `STRATUM_SHARE_TENANT_DAEMON=yes`. | deploy |
| FT51 | Refusal: a port outside 1024 to 65535, or a non-numeric port, is refused by `check`. | deploy |
| FT52 | `stratum-instance forum node up -d` runs, as the node user, `docker compose -p <STRATUM_PROJECT> -f <release>/deploy/compose.yml` plus each listed override, with `--env-file` the instance file, and runs `check` first; it runs nothing if `check` fails. | deploy |
| FT53 | `stratum-instance forum tenant up -d` runs the tenant project as the tenant user with `-p <STRATUM_TENANT_PROJECT>` and its overrides; `stratum-instance forum host add-slots` passes `--slots <STRATUM_SLOT_COUNT>`, `--project <STRATUM_PROJECT>` and `--state-dir <STRATUM_STATE_DIR>` to `stratum-host.sh`. | deploy |
| FT54 | The repository's compose files keep the `127.0.0.1:` prefix on both published ports; no instance value can publish on another address. | deploy, review |

## On the host: two nodes on the VPS

| # | Expectation | Checked by |
|---|---|---|
| FT55 | With both nodes up, `ss -ltn` on the VPS shows Stratum listeners on `127.0.0.1:7460`, `127.0.0.1:7461`, `127.0.0.1:7470` and `127.0.0.1:7471` only. From another machine none of the four ports opens on any of the VPS's addresses. | host |
| FT56 | `docker ps` under the node daemon user shows each node's five services under its own project name; `docker volume ls` shows no volume shared by the two projects. | host |
| FT57 | The forum node's runner is on its own tenant daemon user: its containers do not appear in the first node's tenant daemon, and the reverse. Each runner lists only containers labelled with its own node DID. | host |
| FT58 | Each node's `/readyz` reports its own canonical origin, pod server reachable, `open_registrations: false`. | host |
| FT59 | Through the tunnel, each public hostname reaches its own node: `stratum status --origin <each>` shows two different node DIDs. | host |
| FT60 | A member of the first node is refused on the forum node with 403, and the reverse. | host |
| FT61 | Removing the forum hostname's ingress makes requests to it fail while the first node's hostname keeps working; restoring it restores service. | host |
| FT62 | A job and a workspace attach on the forum node run while the first node's member is attached to their own workspace, and neither node's slot is visible in the other's workspace. | host |
| FT63 | Stopping and restarting the forum node's projects leaves the first node's containers running and untouched (container IDs unchanged). | host |

## On the host: the forum calling the node cross-origin

| # | Expectation | Checked by |
|---|---|---|
| FT64 | With the forum's web origin listed on the forum node, the forum client in a real browser lists a member's pod root at `<origin>/pods/<pk>/` with the member's forum signer; the browser console shows no CORS error. The tunnel passes `OPTIONS` and the CORS fields through unchanged. | host |
| FT65 | The same client uploads a file with `PUT`, reads it back with the same SHA-256, reads its `ETag` from the answer, and deletes it. | host |
| FT66 | The same client from an origin not listed (a second test origin) fails at the preflight; the browser's network panel shows the 403 and no signed request is sent. | host |
| FT67 | A forum admin whose key is a steward issues an invitation from the forum's admin page; the invited forum member redeems it from the forum client (four admission calls cross-origin) and then lists their new pod. The node's audit log shows the steward as issuer. | host |
| FT68 | With the node at capacity, the forum admin's next invitation is refused 409 `no_capacity` and the forum shows that. | host |
| FT69 | The forum's unsigned profile-card read of a member's card from the listed origin succeeds without a signature; the same read of a pod's other resources without a signature is 401. | host |

## Interoperability

| # | Expectation | Checked by |
|---|---|---|
| FT70 | A token built exactly as the forum's `create_nip98_token_with_signer` builds it (kind 27235, `u`, `method`, an extra `nonce` tag, `payload` only with a body, standard base64), for `<canonical origin>/pods/<pk>/` by a member, is accepted by the gate for `GET`; the same builder's `PUT` token with a body is accepted for `PUT`. A fixture captured from the forum client is checked in as test data. | gate: `browser_origins::ft70_a_forum_built_token_is_accepted`, with `tests/data/ft70-forum-nip98.json`, reconstructed from the forum builder's source, not captured from a browser |
| FT71 | `GET /api/v1/admission/notice` from a listed origin, unsigned, is answered as in alpha.13 (node DID, origin, notice text and hash) with the CORS fields; `redeem`, `operation` and `confirm` without a signature are 401 with the CORS fields. | gate: `browser_origins::ft71_admission_answers_to_a_listed_origin_carry_cors_fields`; the controller's 401 for an unsigned `redeem`, `operation` or `confirm` is alpha.13's, already tested |

## Where this differs from the design

The contract describes what the code does; where it and the design note differ, the code is described.

| # | Design | Build | Why |
|---|---|---|---|
| D1 | The preflight answer has `Content-Length: 0` (FT9). | 204 with no `Content-Length`. | RFC 9110, section 8.6: a server must not send `Content-Length` in a 204. A 204 has no body by definition, so framing is unaffected. |
| D2 | `Access-Control-Allow-Headers` lists the forwarded fields "less the CORS-safelisted `Accept`". | `Accept` is allowed in `Access-Control-Request-Headers` and listed in `Access-Control-Allow-Headers`. | The forum's designer asked that a preflight naming `Accept` not be refused. A browser names `Accept` only when its value is not safelisted, and then fails unless the answer lists it, so tolerating it without listing it would not work. The gate already forwards `Accept`. |
| D3 | "Answers on those routes carry `Vary: Origin` whatever the `Origin`" (FT25), and with the list empty the gate answers byte for byte as alpha.13 (FT1). | `Vary: Origin` is added only while some origin is listed. | The two sentences cannot both hold with the list empty; FT1 is the stronger promise. |
| D4 | "403 `origin_refused`" and "403 `preflight_refused`". | `origin_refused` is the log decision; its JSON code stays alpha.13's `forbidden` (FT1). `preflight_refused` is both the JSON code and the log decision. | Changing the code would change alpha.13's bytes. Neither body is readable cross-origin anyway: neither answer names the origin. |
| D5 | FT13: an unlisted origin's preflight carries "no CORS field". | It carries no `Access-Control-*` field, but on a CORS route, while some origin is listed, it carries `Vary: Origin` (FT25). | `Vary` is what keeps a cache from serving one origin's answer to another; the answer is `no-store` as well. |
| D6 | Check that a live apply moves the directory revision (not traced in the design). | It did not: a live setting reached the gate at the end of its current long poll, up to 30 s. An apply that activates now raises the revision, so the gate is answered at once. | FT6 asks for one poll; this makes it immediate. |
| D7 | FT6 and FT29 are e2e cases. | FT6 is checked in two halves (the controller publishes the list and wakes a waiting poll; the gate applies a changed list without a restart); FT29 runs in the gate's `real_pod` target against the real pod server. | Neither needs the whole node; the e2e suite was not extended. |
| D8 | The gate validates `browser_origins` "with the canonical-origin parser it already has". | It also requires `https://`, no upper-case letter and at most eight entries. | The gate's parser accepts `http://` for the canonical origin; OD3 refuses plain http for browser origins, and an upper-case entry could never match a browser's `Origin`. |
| D9 | FT70: "a fixture captured from the forum client". | The fixture is built to the forum builder's source (nostr-rust-forum `11e7ba2c`, `nip98.rs:150-197`): its tags, nonce form, field order and base64. | No browser run was available. The host run (FT64, FT65) is the capture. |
| D10 | "`NewInvitation` has no issuer field … no issuer column" (OD4: no schema 8 now). | The `invitation` table has always had a `NOT NULL issuer` column; it held the administrator. A steward's invitation records the steward there, and its audit record names the steward as actor with `via: steward`. No schema change: OD4 holds. | Writing the administrator there would be a false record. Because `member.invitation` references the invitation, a member's admitting steward can already be found, so the later slice OD5 mentions (steward-initiated suspension of members it admitted) needs no store schema 8. |
| D11 | The steward route's "own gate-wide token bucket". | Its own fixed one-minute window at `admission_requests_per_minute`, the same kind of limiter as `redeem`'s. | Same figure, same kind as the route it must not starve; the separation, which is the point, holds both ways (FT42). |
| D12 | FT45's `--key <file>`. | The client's global `--key-file` (or `STRATUM_KEY_FILE`). | The client has one key option for every command. |
| D13 | `no_capacity` needs a client exit code (not designed). | Exit 60, new and stable; `no_capacity` stays a controller code beside redemption's `capacity_exhausted` (23), which means a slot not free at redemption. | Different findings: free capacity counts outstanding invitations. |
| D14 | Step 5 of the controller's order: `invitations_enabled` false, 403 `invitations_disabled`. | As designed, and nothing is written: unlike the administrator's refusal, a steward's is not audited. | A listed key should not be able to grow the audit log with refusals. |
| D15 | FT31, FT44 and FT46 are partly e2e cases. | Checked at the controller (FT31, FT44, through the real admission handlers and store) and the gate (FT46). | The e2e suite was not extended; the host run (FT67) is the end-to-end check. |
| D16 | The steward request's body as designed. | The controller also needs `Content-Type: application/json` on the `POST` (415 otherwise), as on every `tenant.sock` route. | Existing rule of the tenant socket. |
| D17 | Review FT-1, M1: refuse a steward's invitation for a removed key (`subject_removed` 409, or the uniform 403); a self-invitation and an invitation for a member as a doc note. | Three refusals, decided in the issue's transaction right after the replay check: `self_invitation` 403, `subject_removed` 409 (both `removed` and `cancelled`: each is the administrator's decision), `subject_is_member` 409. | Distinct codes let the forum say what went wrong. Refusing members also stops a steward spending free capacity on invitations that cannot admit anyone. No schema change: a departed member's row is never deleted, purge and wipe included, so the store always knows the key left. |
| D18 | Review FT-1, M2: state in FT6, FT41 and the operator docs that a removal must be applied on its own, or have the client warn. | The controller keeps the latest applied revision beside the running one while it waits for a restart; the origins in the directory and the stewards it accepts are those both list. A removal is live in every apply; an addition waits for the restart. | A rule the operator must remember fails exactly when it matters, during an incident. The intersection never grants what the running configuration does not, and the restart, which runs the head, settles it. |

## What this does not do, stated so that nobody relies on it

- No git on the Stratum tier: no `/_git/*` writes, no clone, no push (until Step 5, D10).
- No `POST` or `PATCH` to pods.
- No CORS on tenant routes, the front page or the administrator API; no credentials-mode CORS; no plain-`http` origins.
- A steward cannot suspend, remove, revoke or list, and it invites only keys new to the node: not its own, not a member, and not a key the administrator removed or cancelled (FT72, FT73). Removing someone from the forum's whitelist does not suspend them on Stratum.
- Removing a steward does not withdraw invitations it already issued.
- The two nodes share the node daemon: a compromise of that daemon's user reaches both.
- Nothing here protects a member whose key lives in a compromised forum page; that page can do on Stratum whatever the key can.
