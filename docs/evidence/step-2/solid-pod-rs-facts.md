# Step 2 research: `solid-pod-rs` facts

Date: 4 December 2026. Scope: facts only, for Step 2 (`stratum-gate` in front of an internal-only, unmodified `solid-pod-rs-server`).

**Sources.** Citations are `path:line` unless a URL is given.

- `SRC` is the local checkout `~/workspace/solid-pod-rs`, at tag `v0.5.0-alpha.26`. HEAD differs from that tag by one docs file (`git diff --stat 6644d33 HEAD`).
- Paths are relative to `SRC/crates/`.
- `crates.io` means `https://crates.io/api/v1/crates/<name>`, fetched on 4 December.
- No Stratum-identifying or personal details were sent outside. The only outside requests were crates.io lookups by crate name.

**Not done.** I did not build or run the published binary. Runtime behaviour below is read from source and from the crate's own tests (cited), not observed. Step 2 should confirm each runtime claim once the server runs.

---

## 1. Crates, versions, licence, MSRV, binary, configuration, weight

| Crate | Latest published | Licence | MSRV |
|---|---|---|---|
| `solid-pod-rs`, `-server`, `-nostr`, `-idp`, `-git`, `-didkey`, `-activitypub`, `-forge` | `0.5.0-alpha.26` (all eight; crates.io `updated_at` 2026-11-24) | AGPL-3.0-only | 1.89 |

- **Pre-release only.** `max_stable_version` is null on crates.io, so every release is an `-alpha`. `cargo install` and a pinned `=0.5.0-alpha.26` are needed. A caret requirement will not select it.
- **Version, licence and MSRV** come from crates.io `versions[].num`, `.license` and `.rust_version`, and from `SRC/Cargo.toml:15-23` (`rust-version = "1.89"`, `license = "AGPL-3.0-only"`).
- **Deployed copy.** The copy deployed in this container is `0.5.0-alpha.24` (`/nix/store/8sygx75…-solid-pod-rs-server-0.5.0-alpha.24/bin/solid-pod-rs-server`, 25.9 MB). That is two releases behind.
- **Runnable binary.** `solid-pod-rs-server` is a library plus a binary named `solid-pod-rs-server` (`solid-pod-rs-server/Cargo.toml:17-23`, `src/main.rs`). actix-web 4, tokio, clap.
- **`default = []`.** The default feature set is empty (`solid-pod-rs-server/Cargo.toml` `[features]`). A plain `cargo install solid-pod-rs-server` therefore lacks these:
  - `export-jsonld` (`/api/exports/all`), `git`, `tls`, `did-nostr`, `quota`, `rate-limit`, `nip05-endpoint`.
  - `dev-bearer` is deliberately off.
  - `solid-pod-rs-nostr` is a non-optional dependency of the server (line 98 of that Cargo.toml).
  - `nip98-schnorr`, `nip98-replay` and `acl-origin` are enabled unconditionally on the core crate (Cargo.toml dependency line for `solid-pod-rs`).
- **Configuration has three layers**, with precedence defaults < file < env < CLI (`solid-pod-rs/src/config/loader.rs:1-10`).
  - File: `--config` / `JSS_CONFIG`, a JSON, YAML or TOML file (`solid-pod-rs-server/src/main.rs:37-39`; the loader's `config-loader` feature is on in the server).
  - Environment: `JSS_HOST`, `JSS_PORT`, `JSS_BASE_URL`, `JSS_ROOT` / `JSS_STORAGE_ROOT`, `JSS_STORAGE_TYPE` and others (`solid-pod-rs/src/config/mod.rs:39-46`, `config/sources.rs:12-27`).
  - Server flags with env: `JSS_TRUST_PROXY`, `JSS_PUBLIC_BASE_URL`, `JSS_ALLOWED_HOSTS`, `JSS_OPEN_REGISTRATION`, `SOLID_ADMIN_KEY`, `SOLID_ALLOWED_ORIGINS`, `JSS_ACL_LAYOUT`, `RUST_LOG`, and others (`main.rs:36-260`).
  - Unknown `JSS_*` variables are ignored (`config/mod.rs:46`). A typo in a setting name fails silently.
- **Defaults.** Host `0.0.0.0`, port `3000` (`config/schema.rs:144-148`). If neither `JSS_BASE_URL` nor `server.base_url` is set, `base_url` defaults to `http://<bind_addr>` (`main.rs:424-428`).
- **Dependency weight.**
  - `cargo tree -p solid-pod-rs-server -e normal --prefix none` after stripping the ` (*)` markers and de-duplicating gives 335 unique packages (`| sed 's/ (\*)//' | sort -u | wc -l`) (offline, default features, local checkout; run 4 December).
  - The server crate has 22 direct dependencies, including `reqwest` (rustls) and `solid-pod-rs-idp`.
  - The Nix-built 0.5.0-alpha.24 binary is 25.9 MB, built with the deployment's own feature set.
  - Workspace release profile: `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"` (`SRC/Cargo.toml:33-36`).

## 2. Registration and admin

**`open_registrations = false` is not a configuration key.**

- The only settings that open registration are the flag `--open-registration` / `JSS_OPEN_REGISTRATION` and the extras key `invite_only == Some(false)`, which is the env var `JSS_INVITE_ONLY=false`. The code is `open_registrations: cli.open_registration || cfg.extras.invite_only == Some(false)` (`solid-pod-rs-server/src/main.rs:539`).
- The default is closed (`lib.rs:661`: `open_registrations: false`).
- **Design implication:** Stratum's text "`open_registrations = false`" should be read as "neither knob set". Step 2 should assert that `JSS_OPEN_REGISTRATION` and `JSS_INVITE_ONLY` are absent or non-opening in the generated environment. The closed state is a default, not a setting.
- The field name `open_registrations` is `NodeInfoMeta.open_registrations` (`lib.rs:651`), which also feeds NodeInfo (`lib.rs:3315`).

**Public registration and account routes.** Only two handlers call `provisioning_gate` (`grep -n 'provisioning_gate(' lib.rs`: lines 3679 and 3924). The others are ungated:

| Route | Registration |
|---|---|
| `POST /.pods` | `lib.rs:6663`; gated (caller at `lib.rs:3924`) |
| `POST /api/accounts/new` | `lib.rs:6664`; gated (caller at `lib.rs:3679`) |
| `GET /pods/check/{name}` | `lib.rs:6665`; **ungated**: 200 `{"exists":true}` if `/<name>/` exists at the storage root, else 404 (`lib.rs:3555-3562`). It checks `/<name>/`, not `/pods/<name>/`, so it reports nothing about `/pods/<hex>/` pods. |
| `POST /login/password`, `/account/password/{reset,change}` | `lib.rs:6666-6672`; **ungated** (not read for this report) |

- **Closed behaviour.** The gate returns **403** `{"error":"pod registration is closed"}` unless the caller supplies the admin key or an `x-invite-token` (`lib.rs:3738-3743`).
- **Pod name rule.** `valid_pod_name` accepts `[A-Za-z0-9_-]+` and a reserved-name list (`lib.rs:3600-3608`). A 64-hex name is accepted.
- **These routes do not mint `/pods/<hex>/`.** `provision_named_pod` creates the pod at the server root, `/<name>/`, with `profile/card#me` as its WebID (`lib.rs:3857-3866`; test `registration_security.rs:89` asserts `/alice/profile/card`). Only `/_admin/provision/{pubkey}` writes under `/pods/<pk>/`. Treat `/.pods` and `/api/accounts/new` as unused by Stratum; with registration closed they return 403.

**`/_admin/*` surface.** The only admin route in the server is `POST /_admin/provision/{pubkey}` (`lib.rs:6655-6659`).

- **Gate.** It requires header `x-pod-admin-key`, compared in constant time with `SOLID_ADMIN_KEY`.
  - With no key configured it always returns 403 (`lib.rs:5614-5620`).
  - A wrong key returns 403 `invalid admin key`.
- **Admin key source.** Only the flag and env `SOLID_ADMIN_KEY` set `state.admin_key` (`main.rs:96-97, 459`). The extras field `JSS_ADMIN_KEY` exists in the config schema (`config/schema.rs:98-100`) but I found nothing in the server that reads it. **Not established** whether it is wired; do not rely on it.
- **There is no `/_admin/suspend` or `/_admin/revoke`.** This agrees with ADR D04.

**What the admin key does elsewhere.** `x-pod-admin-key` is also read by `provisioning_gate`, so on `POST /.pods` and `POST /api/accounts/new` a valid key **overrides closed registration** (`lib.rs:3726-3738`; test `registration_security.rs:74`). ADR D04 already says so.

- The header on any other route is ignored. It is not an authenticator for data routes (no other occurrence in `lib.rs`).
- **Stripping it at the gate is still correct.** Without stripping, an outside caller who guessed the key could provision.

**`x-invite-token`.**

- Read only in `provisioning_gate` (`lib.rs:3732-3736`). When registration is closed and a token is present, the server consumes it from a file store before creating the pod. The messages are `invite has expired`, `invite has been used` and `invalid invite code`.
- The store is `<data_root>/.server/invites.json` with a lock file `invites.json.lock` (`cli/invite_store.rs:3, 45-46, 138-141`). Tokens are hashed (`invite_store.rs:19`).
- Invites are minted only by the operator CLI `solid-pod-rs-server invite create` (`cli/mod.rs:15-44`), which takes `--expires-in` and `--uses`. No HTTP route mints one.
- Consuming an invite requires `state.data_root` (an fs backend); with none, the invite is refused (`lib.rs:3770-3775`; test `registration_security.rs:152`).
- **Consequence for D04.** Stratum's own invitations are Stratum objects (D03). The pod server's invite store must stay empty, as D04 says, so that a leaked `x-invite-token` cannot register. Stripping the header is the second layer.

**Provisioning a pod for a given pubkey when registration is closed.** `POST /_admin/provision/{pubkey}` with `x-pod-admin-key`:

- **Pubkey check.** The path parameter must be 64 characters where `is_ascii_hexdigit`. **Uppercase hex is accepted**, although the error text says "lowercase" (`lib.rs:5634-5638`). Disk paths are case-sensitive, so `/pods/AB…/` and `/pods/ab…/` would be different pods. The gate or Stratum must lowercase and validate before forwarding.
- **Directories and ACL.** It creates `<data_root>/pods/<pk>/`, writes the sibling ACL `<data_root>/pods/<pk>.acl`, and a courtesy `<data_root>/pods/<pk>/.acl`.
- **Idempotent.** An existing ACL file is not overwritten (`lib.rs:5703-5728`). Calling it again returns 200 and the same `podUrl`.
- **ACL granted.** One authorisation: agent `did:nostr:<pk>`, `acl:accessTo` and `acl:default` `</pods/<pk>/>`, modes Read, Write, Control (`lib.rs:5688-5692`). No public read, no profile, no containers.
- **Response.** `{"podUrl": "<nodeinfo.base_url>/pods/<pk>/", "ok": true}` (`lib.rs:5772-5778`). It returns **no WebID**.
- **No WebID document is created** by this route. PRD says the tenant receives "your pod URL and WebID". **Not established** that anything in the server needs a WebID document for NIP-98 access; the owner ACL names `did:nostr:<pk>` directly.
- **Git.** With the `git` feature it also runs `git init -b main` in the pod directory (`lib.rs:5733-5765`). The feature is off in a default build.

## 3. Pod addressing and what the proxy must send

- **Path.** `/pods/<64-hex>/` is hard-coded in the provision route (`lib.rs:5654-5668, 5774`). It is not configurable.
- **Two origin knobs, which can disagree.**
  1. `server.base_url` / `JSS_BASE_URL`: held as `nodeinfo.base_url`. Used for `podUrl` in the provision response, `/.well-known/solid`, WebFinger and the WebID string `{base}/profile/card#me` (`lib.rs:3228-3231, 3265-3267, 5772`).
  2. `--public-base-url` / `JSS_PUBLIC_BASE_URL`: held as `public_base_url`. The origin for **NIP-98 URL matching**, every generated absolute URL in the request path, and the ACL IRI base (`main.rs:176-179`; `lib.rs:693-704`; `scheme.rs:284-286`).
  - Set **both** to `https://stratum.visionclaw.pro` (the second is required for NIP-98; the first only for `podUrl` and discovery). Setting only the first leaves NIP-98 matching using the request's own scheme and Host, which fails for an https-signed event reaching a plain-http pod. - **ACL evaluation and `public_base_url`.** The ACL base comes from `public_base_url` only; unset keeps the evaluator fail-closed for **absolute and relative** ACL targets (`lib.rs:690-696`; `tests/acl_iri_origin.rs:194`). Server-root **path-form** targets such as `</pods/<pk>/>` evidently resolve without it, since `tests/admin_provision.rs` sets no `public_base_url` and an owner PUT succeeds.
  - **Not established, confirm at runtime:** that the provisioned `</pods/<pk>/>` ACL still matches the owner when `public_base_url` is set. The closest cited tests are `acl_iri_origin.rs:42-78` (root ACL in path form `</>`, with a base configured) and `host_origin.rs:131-157` (NIP-98 URL matches the configured origin whatever `Host` says). No test combines `/_admin/provision` with `public_base_url`.
- **NIP-98 URL reconstruction** is `request_origin + req.uri()` (`scheme.rs:284-286`).
  - The origin is the configured public origin if set.
  - Otherwise it is the effective scheme plus host. With `trust_proxy` off, `X-Forwarded-*` and `Forwarded` are never read (`scheme.rs:205-211`, tests at `scheme.rs:379-408`). The scheme is then the connection's own (http).
  - **Consequence:** with `JSS_PUBLIC_BASE_URL` set, the proxy's Host header and forwarding headers do not matter for URL minting. This is the recommended design: do not enable `--trust-proxy`.
  - `req.uri()` includes the query string. The gate must forward the path and query byte-for-byte, with no normalisation or prefix change, or the signed URL will not match.
- **Host allow-list.** `JSS_ALLOWED_HOSTS` makes any other `Host` return **421** before any handler runs (`lib.rs:4912-4990`; `main.rs:181-184`). The host is computed with `host_with(req, None, trust_proxy)`, so it ignores the public origin and sees the real Host header. If the gate forwards a different Host (such as an internal service name), it must be in the list, or the list must stay empty.
- **Client address.** The pod-creation limiter uses the socket peer (`lib.rs:3610-3612`). Behind the gate every request shares the gate's address. Not relevant when registration is closed.

## 4. Authentication and WAC

- **Data routes accept NIP-98 only**: `Authorization: Nostr <base64(kind 27235 event)>` (`lib.rs:912-960`).
  - **No Solid-OIDC or DPoP on resources.** The source says "It dispatches no OIDC/DPoP access token (SP-OIDC-02, ADR-2003), so `DPoP` is not advertised" (`lib.rs:1585-1590`).
  - `Bearer` works only with the `dev-bearer` feature, which is off. In a normal build any Bearer header is unauthenticated (`lib.rs:925-929`).
  - **Config contradiction to avoid:** the deployed Nix config sets `"oidc_enabled": false` (`/nix/store/8b875k…-solid-pod-rs-config.json`). That is consistent. Do not enable OIDC for Step 2: it would only validate config and mount nothing on data routes (**not established** whether it mounts IdP routes in the server).
- **Verification rules** (`solid-pod-rs/src/auth/nip98.rs`):
  - timestamp tolerance 60 s (`nip98.rs:28`);
  - URL and method bound;
  - `payload` tag (SHA-256 of body) required when a body is supplied, including an empty body (`nip98.rs:193-205`, tests at `:788-834`);
  - single-use replay guard on the event id, process-global, in memory (`lib.rs:944-957`; TTL and size via `SOLID_POD_NIP98_REPLAY_TTL_SECS` / `SOLID_POD_NIP98_REPLAY_MAX_SIZE`).
- **Consequence for the gate.** The gate can verify NIP-98 and then forward the **original `Authorization` header unchanged** (ADR D04). The pod verifies again against the same URL.
  - The gate must not consume the replay slot. Its own replay cache is independent. The pod's replay cache is in memory and is cleared on pod restart, so replays across a pod restart are possible within the 60 s window. The gate's cache must cover that.
  - The replay guard also means a gate retry of a forwarded request would be refused by the pod (the event id is already spent). The gate must not retry non-idempotent or authenticated requests.
- **WAC evaluation.**
  - Deny by default: "If no ACL is found at any level, ... callers must deny access" (`wac/resolver.rs:564-565`).
  - ACL discovery walks up the **sibling** sidecar chain. For `/pods/<pk>/x/y` it probes `/pods/<pk>/x/y.acl`, then up through `/pods/<pk>/x.acl`, `/pods/<pk>.acl`, `/pods.acl` and finally the root `/.acl` (`lib.rs:5696-5702`, `wac/resolver.rs`). Layout is configurable (`--acl-layout sidecar|inner|both`, default `sidecar`; `main.rs:138-146`). Leave it at `sidecar`: the provisioning route writes the sibling form (and, under `inner`, only the inner file).
  - **Isolation consequence.** Tenant B has no grant in tenant A's ACL, and A's ACL is the first one found on the walk. B cannot reach A through `/pods/<A>/…`. The risk is only the two levels above the pod (`/pods.acl`, `/.acl`): if either is present and grants anything with `acl:default`, it applies to a pod whose own ACL is missing. A fresh server has no root ACL, so a pod whose sibling ACL is lost is denied to everyone.
  - Public ACL entries (`foaf:Agent`) are the only way to open reads to the unauthenticated. Provisioning writes none.
- **Writing `.acl` requires `acl:Control`** on the protected resource (`lib.rs:1374-1385`, tests `:7306-7320`), with a lockout guard (`check_proposed_acl`) that refuses a proposed ACL that would remove the writer's own Control (`lib.rs:2210`). So tenant-signed `.acl` PUTs (DDD, R05) work through the standard route.
- **Designing the isolation test (A cannot read B):**
  1. Provision A and B via the admin route.
  2. A writes `/pods/<A>/private/x` with a NIP-98 event over the canonical URL (`https://stratum.visionclaw.pro/pods/<A>/private/x`) and a payload tag.
  3. B GETs it: expect **403** when authenticated, **401** with `WWW-Authenticate` when unauthenticated (`lib.rs:1587-1596`).
  4. Repeat for PUT, DELETE, PATCH, HEAD, container listing (`GET /pods/<A>/`) and the `.acl` documents.
  5. Direct-to-pod (bypassing the gate) tests prove nothing about isolation. They prove only that the pod port is unreachable from outside the Compose network.
  - Note the replay guard: each request needs a fresh event, with a distinct `created_at` or nonce, or the second is refused (`admin_provision.rs:44-60` mints distinct timestamps for this reason).

## 5. Storage backends and layout

- **Filesystem layout** (`solid-pod-rs/src/storage/fs.rs`, `lib.rs:5654-5668`): a resource at URL path `/pods/<pk>/a/b` is the file `<root>/pods/<pk>/a/b`; containers are directories.
  - Sidecars: content type in `<name>.meta.json` (`fs.rs:24`); ACLs as sibling `<name>.acl` files; some paths are dotfiles hidden from listings (`fs.rs:27`).
  - Server state inside the data root: `.server/invites.json` (+ lock), tombstones for deleted pod names, ledgers.
  - Back up the whole `<root>` including `.server/`.
- **Other backends.** The `memory` backend (`JSS_STORAGE_TYPE=memory`) exists. Do not use it. No S3 or database backend is present in `solid-pod-rs/src/storage/` (only `fs.rs`, `memory.rs`, `mod.rs`).
- **Git-backed layout exists and is a feature flag, not a storage backend.**
  - `git` feature: `/pods/<pk>/` becomes a Git working tree; `receive.denyCurrentBranch=updateInstead` is set (`lib.rs:5733-5765`). `git` and `git-http-backend` must be on the host (`solid-pod-rs-server/Cargo.toml` comment on `solid-pod-rs-git`).
  - Upload-pack (clone and fetch) is served; **push is not** (`git-receive-pack` is routed only to refuse it; `lib.rs:6716-6727`).
  - `.git` under any path is blocked over HTTP (403, `lib.rs:6693-6705`).
  - The same data layout (`<root>/pods/<pk>/`) carries both, so enabling `git` later does not move tenant data. Existing pods would lack a `.git` until the provision route runs again. Whether re-calling the idempotent route on an existing pod runs `git init`: by the code yes (`lib.rs:5738`, conditioned only on `.git` not existing), not run.
  - Marker commits (`knowledge-and-history.md` line 11) depend on the `git` feature and, for the Agentbox variant, on a patch ADR D01 excludes. **Not established** here whether vanilla alpha.26 commits on each write; check at Step 5.

## 6. LDP owner export

- **Container listing.** `GET /pods/<pk>/` returns an RDF listing with `ldp:contains` children (`solid-pod-rs/src/ldp.rs:45, 1125-1200`), Turtle or JSON-LD by negotiation. The listing is WAC-guarded (`lib.rs:1938-1946`). A recursive export is therefore a client-side crawl: GET each container, follow `ldp:contains`, then GET each resource and each `.acl`.
  - Listings hide dotfiles and server state (`listing_visible`, `lib.rs:3521`).
  - `.acl` sidecars: reachable by GET with Control (`lib.rs:1385`), but are they listed? **Not established.** The crawl should request `<container>.acl` explicitly for each container.
  - `.meta.json` sidecars are not HTTP-reachable (dotfile / sidecar rule); content type returns in the response header.
- **There is a server archive endpoint, and it is the wrong shape for tenants.**
  - `GET /api/exports/all` (feature `export-jsonld`, off by default; `lib.rs:6529-6532`) returns one JSON-LD bundle of **the whole storage root**, not one pod.
  - It requires `acl:Control` on `/` (`lib.rs:3492-3503`).
  - A freshly provisioned server has no root ACL, so nobody has Control on `/` and it is denied. If the operator gave themselves a root ACL, the bundle would include every tenant's data.
  - `/private/*` is skipped unless `include_private=true`; that path is root-level, not `/pods/<pk>/private/`, so a tenant's `private/` container would not be treated as private by it (`export.rs:36`). It is unsuitable for per-tenant export.
  - Conclusion: R04 owner export must be LDP traversal by the gate or the CLI, as DDD already states (DDD.md line 67).
- **Range, conditional and size.** `Range`, `If-Match` and `If-None-Match` are in the CORS allow-list (`lib.rs:4734`). Whether `If-Match` is enforced for "version-checked writes" is **not established**; check before writing that test.

## 7. Health, logging, behaviour behind a stripping proxy

- **No health or readiness route exists.** A grep of `lib.rs` for `health`, `ready`, `livez` and `status` finds none apart from git panel routes. The route table is at `lib.rs:6480-6794`.
  - Candidates for a Compose health check: `GET /.well-known/solid` (200 JSON-LD, unauthenticated, `lib.rs:3227-3243`) or `GET /.well-known/nodeinfo`. These indicate the HTTP stack is up and the config loaded, not that the storage root is writable.
  - The NodeInfo output exposes `open_registrations`, so the gate or Step 2 test can read the closed state from `GET /.well-known/nodeinfo/2.1` (`lib.rs:3315`). **Not established** which JSON path it appears under; read it from the running server.
  - A TCP connect also works.
- **Routes that exist and that the gate must refuse or ignore.** `POST /.pods`, `POST /api/accounts/new`, `GET /pods/check/{name}` (ungated; checks `/<name>/` at the root, so it does not reveal `/pods/<hex>/` pods), `POST /login/password`, `POST /account/password/*`, `POST /_admin/provision/{pubkey}`, `GET /.notifications` (WebSocket), `GET /.well-known/*`, `/pay/*`, `/proxy` (CORS proxy, `lib.rs:6642`), and `/mcp` only if `--mcp`. Off by default: `/mcp`, nostr relay, WebRTC, remoteStorage, ActivityPub, forge, git, mashlib.
  - The gate should be **allow-list based** on the path shape (`/pods/<64 lowercase hex>/…`, plus a short list), not a deny-list of the paths above. `/pay/*` and `/proxy` are always mounted and are not behind `/pods/`.
  - `/proxy` is a WAC-gated outbound HTTP fetch (SSRF-validated, `url` crate). Do not forward it.
  - `/api/accounts/*` is refused per ADR D04; the only registered path is `/api/accounts/new`.
- **Logging.** `tracing_subscriber::fmt()` to stdout with `RUST_LOG` or `--log` (default `info`), plain text, no JSON (`main.rs:362-367`; the `json` feature is compiled in but not selected by the code I read).
  - There is **no per-request access log** in the sources I read, only a 5xx error logger (`ErrorLoggingMiddleware`, `lib.rs:4773-4830`), NIP-98 replay warnings that log the pubkey (`lib.rs:947-953`), and provisioning errors that log the pubkey.
  - The gate must therefore keep its own audit log (tenant, principal, target, outcome).
  - Whether the logs ever carry header values: **not established** (I found no header logging).
- **Behind a proxy that strips headers.** `x-pod-admin-key` and `x-invite-token` are read by the pod only in `provisioning_gate` and the admin route, so removing them from outside requests is safe for data routes. Everything else needed for data routes is `Authorization` (kept) and the URL. With `JSS_PUBLIC_BASE_URL` set, nothing depends on `Host` or `X-Forwarded-*`, as in section 3.
- **Gate must use its own credentials for provisioning.** Calling the admin route requires adding `x-pod-admin-key` on the internal hop from the controller's provisioner. That call should not go through the public gate listener.
- **CORS.** With an empty `SOLID_ALLOWED_ORIGINS` the pod reflects any request `Origin` (`lib.rs:504-508`). Set it explicitly, or have the gate own CORS.
- **Process model.** One process, in-memory replay cache, `bind_available` may pick a different port if the requested one is taken (`main.rs:292`, used at `main.rs:402-405`). Check the effective port in logs or use a unique internal port.

## 8. Contradictions and gaps against the Stratum design docs

1. **`open_registrations = false` is not a setting** (section 2). The three docs say it as if it were (`ADR.md` D01 and D04, `PRD.md` row R02, line 49, `DDD.md` line 67, `scope.md` Step 2 row). It is the default state; the closing check is "no `JSS_OPEN_REGISTRATION`, no `JSS_INVITE_ONLY=false`". Step 2's configuration surface should show that as a derived read-only fact, with NodeInfo as the runtime check.
2. **R02 text "`/.pods`, `/api/accounts/new` return 403"** is true for the pod itself without credentials. Through the gate, ADR D04 says the gate refuses `/.pods` and `/api/accounts/*` from outside; R02 (the pod's 403) and D04 (the gate's refusal) then describe two different layers. The gate's status code is not stated in the docs (403 is the stated expectation in scope.md Step 2 row). Pick one and write it in the Step 2 contract.
3. **Admin provisioning returns no WebID** (section 2), but `PRD.md` line 11 says the tenant receives "your pod URL and WebID" and `DDD.md` line 11 names the WebID. The server does not create one on this route. Either Stratum defines the WebID as `did:nostr:<pk>` plus the pod URL, or it must write a profile document through the pod.
4. **Uppercase hex.** The pod accepts uppercase hex in `/_admin/provision/{pubkey}`; DDD and R03 require lowercase. The gate must validate (section 2).
5. **`export-jsonld` is off in the published binary's default features,** and even when on, it is whole-root, not per pod (section 6). The docs already choose LDP traversal; no contradiction, but the server archive must not be mentioned as a fallback.
6. **`/pods/check/{name}`, `/login/password` and `/account/password/*`** are ungated on the pod. The docs list `/_admin/*`, `/.pods` and `/api/accounts/*` as refused and say nothing of these. `/pods/check/` does not leak `/pods/<hex>/` membership, but the allow-list in section 7 should still exclude all three.
7. **The "pinned vanilla ... from crates.io" claim** (`ADR.md` D01) is satisfiable only as `=0.5.0-alpha.26` with explicit `--features` (none needed for Step 2), under `cargo install --locked`. A SHA-pinned Docker build must name the exact version; there is no stable release to track.
8. **The pod does not log requests,** so any "retain redacted observations" evidence for R04 (PRD line 19) has to come from the gate's log.
9. **Not found and therefore not a contradiction:** the docs do not mention `JSS_PUBLIC_BASE_URL`, `JSS_BASE_URL` or `JSS_TRUST_PROXY`. Step 2 config must set the first two to the canonical origin and leave `trust_proxy` off (section 3), after the provisioning-plus-origin check marked "not established" there.

## Facts that most affect the Step 2 design

1. Registration is closed by default, not by a setting; the check is the absence of two opening knobs (section 2).
2. NIP-98 URL matching needs `JSS_PUBLIC_BASE_URL=https://stratum.visionclaw.pro` (and `JSS_BASE_URL` the same); with it set, Host and `X-Forwarded-*` are irrelevant and `trust_proxy` stays off. **Not established:** that an owner ACL written by `/_admin/provision` still matches when `public_base_url` is set; no test combines them, so confirm at runtime first (section 3).
3. The only admin route is `POST /_admin/provision/{pubkey}`; it accepts uppercase hex, returns no WebID, and writes an owner-only ACL for `did:nostr:<pk>` (section 2).
4. There is no health route and no access log; the gate needs its own audit log and a health check on `/.well-known/solid` (section 7). The pod's NIP-98 replay guard means the gate must never retry an authenticated request.
5. `GET /api/exports/all` is whole-root and off by default; owner export must be an LDP crawl of `/pods/<pk>/` plus explicit `.acl` fetches (section 6).
