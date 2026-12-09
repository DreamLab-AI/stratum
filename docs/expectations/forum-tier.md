# Forum tier expectations: a Stratum node as the forum's private pod tier

Decisions touched: D03 (who issues invitations) and D04 (what the gate serves) in [ADR](../design/ADR.md); the Membership context in [DDD](../design/DDD.md). Surface: [web surface](../web-surface.md). Release: `0.1.0-alpha.14`.

## Status of this contract

Revision 0 (9 December 2026), installed before the build. It assumes the owner accepts the design's recommendations OD1 to OD12, which the owner has done; a different ruling would change the cases named against it. No case has been run.

Slices: S1 (browser origins) covers FT1 to FT29, FT70 and FT71; S2 (steward invitations) covers FT30 to FT46; S3 (instance file) covers FT47 to FT54; FT55 to FT69 are the host run. Each slice merges on its own.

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
| FT1 | `node.browser_origins` defaults to an empty list, apply class `Live`. With it empty, every gate answer to every request is byte for byte what alpha.13 gives (the alpha.13 gate test suite passes unchanged against the new gate). | config, gate |
| FT2 | An entry is accepted only if it passes the `node.canonical_origin` rule (`https://`, lowercase host, optional non-default port, no path, query, fragment or trailing slash). `http://forum.example`, `https://Forum.example`, `https://forum.example/`, `https://forum.example/x`, `null`, `*`, `https://*.forum.example` and the empty string are each refused with the field's path named. | config |
| FT3 | More than 8 entries, a duplicate entry, or an entry equal to `node.canonical_origin` is refused, naming the field. | config |
| FT4 | `membership.stewards` defaults to empty, apply class `Live`. Each entry must be 64 lowercase hex digits naming a valid x-only key; uppercase, `npub`, `did:nostr:` prefixes, a wrong length, an invalid key, a duplicate and a fifth entry are refused. | config |
| FT5 | `membership.steward_invitation_ttl_secs` defaults to 86400, accepts 60 to 604800 and refuses values outside. | config |
| FT6 | An applied change to `node.browser_origins` reaches the gate without a restart: within one directory poll a newly listed origin's preflight is answered 204, and a removed origin's is refused 403. | e2e |
| FT7 | A directory answer whose `browser_origins` holds a malformed entry is refused whole by the gate, which keeps serving the directory it held; an answer without the field is read as an empty list. | gate |
| FT8 | `stratum.toml`, the public configuration and its hash include `node.browser_origins` and `membership.stewards` (neither is a secret). | config |

## Preflight

| # | Expectation | Checked by |
|---|---|---|
| FT9 | A preflight from a listed origin to a pod path, asking for `PUT` with `Authorization, Content-Type`, is answered by the gate with 204, `Content-Length: 0`, no body, the request's `Origin` in `Access-Control-Allow-Origin`, `Access-Control-Allow-Methods: GET, HEAD, PUT, DELETE`, `Access-Control-Allow-Headers: Authorization, Content-Type, If-Match, If-None-Match, Range`, `Access-Control-Max-Age: 600`, `Vary: Origin`, `X-Content-Type-Options: nosniff` and `Cache-Control: no-store`. Nothing reaches the pod server or the controller. | gate |
| FT10 | The same preflight to an admission route lists `GET, HEAD, POST`; to the steward route, `POST`. | gate |
| FT11 | A preflight is answered identically for a member's pod, a suspended owner's pod, an unknown key's pod and a path that names no resource, and while the directory lease has run out. It is answered before the lease, method and membership decisions. | gate |
| FT12 | Refusal: a preflight asking for a method the route does not take (`PATCH` or `POST` on a pod path, `DELETE` on an admission route), or for a header outside the list (`X-Pod-Admin-Key`, `Cookie`), is 403 `preflight_refused` with no `Access-Control-Allow-Origin`. | gate |
| FT13 | Refusal: a preflight from an unlisted origin is 403 `origin_refused` with no CORS field, as in alpha.13. An `OPTIONS` from a listed origin without `Access-Control-Request-Method` is not a preflight: on a pod path it is 405 with `Allow: GET, HEAD, PUT, DELETE` and the CORS fields (FT19); on an admission route, 405 with `Allow: GET, HEAD, POST` and the CORS fields. | gate |
| FT14 | Refusal: a preflight from a listed origin to the front page, `/_stratum/…`, a tenant route or any path outside the allow-list gets alpha.13's answer for that path, with no CORS field. | gate |
| FT15 | Refusal: a preflight on the proxy listener is refused as alpha.13 refuses any request there that is not a listed application key's pod request, with no CORS field. | gate |
| FT16 | Without a directory, a preflight is 503 `gate_unavailable`, as every route. | gate |

## Answers to a listed origin

| # | Expectation | Checked by |
|---|---|---|
| FT17 | A member's signed `GET` of their own pod container from a listed origin is forwarded and answered with the pod server's relayed fields plus `Access-Control-Allow-Origin: <origin>`, `Access-Control-Expose-Headers: ETag, Last-Modified, Location, Link, WAC-Allow, Allow, Accept-Patch, Accept-Post, Accept-Put, Content-Range, Accept-Ranges, Retry-After, WWW-Authenticate, MS-Author-Via, Updates-Via` and `Vary` including `Origin` once. | gate |
| FT18 | `PUT`, `DELETE` and `HEAD` from a listed origin behave as FT17, with the alpha.13 decisions unchanged (body limits, quota, write pause, replay). | gate |
| FT19 | Every gate refusal made after the request is classified as a CORS route, while the gate holds a directory listing the `Origin`, carries the CORS fields: 400 `path_shape`, 401 with `WWW-Authenticate: Nostr`, 403 `forbidden`, 403 `suspended`, 404, 405, 408, 413, 429 with `Retry-After`, 503, 507. Status and body are those alpha.13 gives. Refusals made before classification (grammar 400, 404 for a path outside the allow-list) and with no directory held (503) carry no CORS field. | gate |
| FT20 | The unsigned profile read from a listed origin is answered as in alpha.13 plus the CORS fields; a refused profile read (404, 503) also carries them. No other unsigned request is served. | gate |
| FT21 | A non-member key's signed request from a listed origin is 403 at decision 6 with the CORS fields, and nothing is forwarded. | gate |
| FT22 | A request from a listed origin signed for `<listed origin><path>` instead of `<canonical origin><path>` is 401 and nothing is forwarded. | gate |
| FT23 | `Access-Control-Allow-Credentials` never appears in any gate answer. `Access-Control-Allow-Origin` is never `*` and never a value other than the request's own listed `Origin`. | gate, review |
| FT24 | `Access-Control-*` fields sent by the pod server or the controller are still dropped; only the gate's own reach the caller. | gate |
| FT25 | Every answer on a CORS route carries `Vary` including `Origin`, with or without an `Origin` in the request; other answers carry no new field when no listed `Origin` is sent. | gate |
| FT26 | Refusal: a listed origin on a tenant route, the front page or its assets is 403 `origin_refused`, as any foreign origin in alpha.13. | gate |
| FT27 | The request log records preflights with route class and decision (`preflight`, `preflight_refused`), and records the `Origin` value on every request from a listed origin; it still never records an `Authorization` value, a query string or a body. | gate |

## Methods

| # | Expectation | Checked by |
|---|---|---|
| FT28 | The gate forwards to the pod server only `GET`, `HEAD`, `PUT` and `DELETE` on pod paths, as in alpha.13. `POST` and `PATCH` to a pod path, with no `Origin`, the canonical origin or a listed origin, signed or not, are 405 with `Allow: GET, HEAD, PUT, DELETE` (an unlisted origin is 403 at decision 2 first); `DELETE` of a root ACL stays 405. | gate |
| FT29 | The pod image's `solid-pod-rs-server` is built without the `git` feature: `GET /pods/<pk>/_git/status` signed by the owner is an ordinary read that the pod server answers 404; `GET /pods/<pk>/x/info/refs` is 501 from the pod server. | e2e |

## Steward invitations

| # | Expectation | Checked by |
|---|---|---|
| FT30 | With `membership.stewards` empty, every `POST /api/v1/steward/invitations` that reaches the controller is 403 `forbidden`, and no invitation or audit record of issue is written. | controller |
| FT31 | A steward's signed request `{node, operation_id, subject}` with free capacity is answered 201 with `{invitation, subject, expires_at, origin, node, join_url}`; `expires_at` is now plus `membership.steward_invitation_ttl_secs`; `join_url` is `<canonical origin>/#/join/<invitation>`. An audit record `invitation.issued` names the steward's key as actor and `via: steward`. | controller, e2e |
| FT32 | The same request again with the same `operation_id` returns the same answer and issues nothing new; the same event ID again returns the stored answer even outside the signing window. | controller |
| FT33 | Refusal: a signer not in `membership.stewards`, including the administrator's key if not listed and a member's key, is 403 with one body for all of them; nothing is written. | controller |
| FT34 | Refusal: a bad signature, a URL other than `<canonical origin>/api/v1/steward/invitations`, a method other than `POST` in the event, a stale event, or a `payload` tag that is not the body's SHA-256 is 401; nothing is written. | controller |
| FT35 | Refusal: an unknown body field, a malformed key, or a `node` other than this node's is 400. | controller |
| FT36 | Refusal: `expires_in` above `membership.steward_invitation_ttl_secs` is 400; one at or below it is honoured. | controller |
| FT37 | Refusal: with `membership.invitations_enabled = false`, a steward's request is 403 `invitations_disabled`. | controller |
| FT38 | Refusal: with no free capacity (members holding a slot plus issued, unexpired invitations equal `max_tenants`), a steward's request is 409 `no_capacity` and nothing is written. The administrator's own issue is not affected by this rule. | controller, store |
| FT39 | Two steward requests racing for the last free slot: exactly one is 201, the other 409 `no_capacity`. | store |
| FT40 | A steward-issued invitation for a removed key whose pod data is present is refused as the administrator's would be (409 `pod_data_present`). | controller |
| FT41 | Removing a key from `membership.stewards` refuses its next request with 403 within one apply; invitations it issued before stay issued until they expire or the administrator revokes them. | controller |
| FT42 | Gate: the steward route is served on the member listener only (403 `app_forbidden` on the proxy listener), to `POST` only (405 `Allow: POST`), for a claimed author that is not a listed application key (403 `app_forbidden`), under its own gate-wide bucket at `limits.admission_requests_per_minute`, separate from `redeem` (429 with `Retry-After`; exhausting it leaves `redeem` unaffected, and the reverse) and a 64 KiB body limit (413), and forwards only `Authorization`, `Content-Type` and `Content-Length`. | gate |
| FT43 | Gate: `/api/v1/steward/invitations/` with a trailing slash, with a query, or any other path under `/api/v1/steward` is 404. | gate |
| FT44 | A steward-issued invitation is redeemed through the existing admission routes exactly as an administrator-issued one, including the capacity check at redemption and the single-use rule; a second redemption is refused as alpha.13 refuses it. | e2e |
| FT45 | `stratum steward invite <subject> --origin <url> --key <file>` prints the invitation and join link on 201, exits non-zero with the node's error code on each refusal above, and never prints the key. | cli |
| FT46 | A steward who is not a member gains nothing else: its signed requests to any pod path are 403 at decision 6, to tenant routes 403, and it has no route to `/api/v1/invitations`, `/api/v1/members` or any administrator route through the gate (404). | gate, e2e |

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
| FT70 | A token built exactly as the forum's `create_nip98_token_with_signer` builds it (kind 27235, `u`, `method`, an extra `nonce` tag, `payload` only with a body, standard base64), for `<canonical origin>/pods/<pk>/` by a member, is accepted by the gate for `GET`; the same builder's `PUT` token with a body is accepted for `PUT`. A fixture captured from the forum client is checked in as test data. | gate |
| FT71 | `GET /api/v1/admission/notice` from a listed origin, unsigned, is answered as in alpha.13 (node DID, origin, notice text and hash) with the CORS fields; `redeem`, `operation` and `confirm` without a signature are 401 with the CORS fields. | gate, controller |

## What this does not do, stated so that nobody relies on it

- No git on the Stratum tier: no `/_git/*` writes, no clone, no push (until Step 5, D10).
- No `POST` or `PATCH` to pods.
- No CORS on tenant routes, the front page or the administrator API; no credentials-mode CORS; no plain-`http` origins.
- A steward cannot suspend, remove, revoke or list. Removing someone from the forum's whitelist does not suspend them on Stratum.
- Removing a steward does not withdraw invitations it already issued.
- The two nodes share the node daemon: a compromise of that daemon's user reaches both.
- Nothing here protects a member whose key lives in a compromised forum page; that page can do on Stratum whatever the key can.
