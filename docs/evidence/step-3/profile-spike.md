# Profile document spike: how the pod server treats a public-read `profile/card`

Fact-finding for the Step 3a contract ([step-3a.md](../../expectations/step-3a.md), "Fixed design choices" and "Gate decision changes"). Nothing in the repository was changed except this file.

## Method and limits

- Pod server: `solid-pod-rs-server` 0.5.0-alpha.26 debug binary, started through `stratum-pod-launch` with the flags and environment of `Stack::start_pod` (`crates/stratum-e2e/tests/e2e/support/stack.rs:325-348`), so the server saw exactly the eight variables the launcher sets (`crates/stratum-pod-launch/src/server_env.rs:15-24`), including `JSS_PUBLIC_BASE_URL=https://stratum.test`.
- The three processes ran as in `stack.rs`: `stratumd serve`, the pod server and `stratum-gate`, in a throwaway directory under `<scratch>` on loopback ports. The node was claimed with `stratum setup` and one tenant (`<pk>`) was admitted with `invite create` and `join`. All processes were killed afterwards and confirmed gone with `pgrep` and `ss`.
- The tenant wrote everything with the real `stratum` client (`pod put`, `pod acl put`, `pod get`, `pod acl get`, `pod rm`, `export`), signed through the gate.
- **Unsigned requests went straight to the pod server, not through the gate.** The built gate is the Step 2 gate and refuses every unsigned request, so it cannot yet carry the profile read. I reproduced what the Step 3a gate would forward: `GET`/`HEAD`, `Host: stratum.test` (the canonical origin's authority, which the gate always writes: `crates/stratum-gate/src/handler.rs:526`), no `Authorization`, no `User-Agent`, and no `Accept` unless a test says otherwise. The gate's header allow-list is `Content-Type`, `Content-Length`, `Accept`, `If-Match`, `If-None-Match`, `Range` (`handler.rs:37-46`), so a client's `Accept` would reach the server unless the Step 3a gate drops it.
- Helper used for every unsigned request (`<pod-port>` is the pod server's loopback port):
  `curl -s --http1.1 -X GET -D - -H 'Host: stratum.test' -H 'User-Agent:' -H 'Accept:' http://127.0.0.1:<pod-port><path>` (HEAD used `curl -I`).
- Not established: behaviour through a Step 3a gate (does not exist yet); behaviour of the 0.5.0-alpha.26 release binary as opposed to the debug build of the same source tree; anything under a real TLS public origin.

## Summary

| # | Answer |
|---|---|
| 1 | Yes. Unsigned `GET` and `HEAD` of `/pods/<pk>/profile/card` return 200 once `profile/card.acl` grants `foaf:Agent` Read. The ACL is in the Turtle below; `acl:accessTo` may be root-relative (`</pods/<pk>/profile/card>`, what I used), relative (`<card>`) or absolute on the configured origin (`<https://stratum.test/pods/<pk>/profile/card>`). The server compares against its configured `JSS_PUBLIC_BASE_URL`, never the request `Host`. |
| 2 | Yes, the per-resource ACL replaces the inherited one, and the owner must be named in it: an ACL without the owner's Control is refused 409 at write time. With the owner rule in `card.acl` the owner kept Read, Write and Control. |
| 3 | All 401 unsigned: `profile/`, `profile/other`, `profile/card.acl`, `profile/card.meta`, `/pods/<pk>/`, `/pods/<pk>`, `/pods/<pk>.acl`, `/pods/<pk>/.acl`. `profile/card.meta.json` and `profile/card.ACL` are 403. `profile/card/` is 500. |
| 4 | With `acl:default` (and `accessTo`) on `profile/`, everything under `profile/` becomes readable unsigned, including sub-containers, the container listing and the names of every file in it; nothing outside `profile/` and no `.acl` file does. |
| 7 | The client already has `stratum pod acl put <path> <file>` as well as `pod acl get`; no gap for writing the card and its ACL. |

## Q1. Does an unauthenticated GET/HEAD return 200, and which ACL?

Setup, as the owner (`<pk>` is the tenant's 64-hex key):

```
stratum --key-file <key> pod put profile/card card.ttl --content-type text/turtle --origin https://stratum.test --connect <gate>
stratum --key-file <key> pod acl put profile/card card.acl.ttl --origin https://stratum.test --connect <gate>
```

`card.ttl`:

```turtle
@prefix foaf: <http://xmlns.com/foaf/0.1/> .
<#me> a foaf:Person ; foaf:name "Spike" .
```

`card.acl.ttl`, the full ACL that works:

```turtle
@prefix acl: <http://www.w3.org/ns/auth/acl#> .
@prefix foaf: <http://xmlns.com/foaf/0.1/> .

<#public> a acl:Authorization ;
    acl:agentClass foaf:Agent ;
    acl:accessTo </pods/<pk>/profile/card> ;
    acl:mode acl:Read .

<#owner> a acl:Authorization ;
    acl:agent <did:nostr:<pk>> ;
    acl:accessTo </pods/<pk>/profile/card> ;
    acl:mode acl:Read, acl:Write, acl:Control .
```

(`<pk>` stands for the literal 64-hex key in every IRI.) Result: `PUT` of the ACL answered 201; unsigned `GET` and `HEAD` of `/pods/<pk>/profile/card` answered 200.

Variants of `acl:accessTo`, each on its own resource with a public Read rule and an owner rule using the same target (observed unsigned status after the owner's `pod acl put`):

| `acl:accessTo` object | ACL write | Unsigned GET/HEAD |
|---|---|---|
| `</pods/<pk>/profile/v>` (root-relative) | 201 | 200 |
| `<v>` (relative to the ACL document) | 201 | 200 |
| `<https://stratum.test/pods/<pk>/profile/v>` (configured origin) | 201 | 200 |
| `<https://other.example/…/v>` (other host) | **409** | 401 (no ACL stored) |
| `<http://stratum.test/…/v>` (wrong scheme) | **409** | 401 |
| `<http://127.0.0.1:<pod-port>/…/v>` (the loopback address) | **409** | 401 |
| `</pods/<pk>/profile/nothing>` (a different resource) | **409** | 401 |
| `</pods/<pk>/profile/>` (the parent container, no `default`) | 201 | 200 |

The 409 is the server's lockout guard: it refuses an ACL that would not grant the writing caller Control on the protected resource, after resolving IRIs against the configured origin (`solid-pod-rs-server/src/lib.rs:1221-1325`, applied on `PUT` at `lib.rs:2210`). Resolution accepts an absolute target only if its scheme, host and port equal `JSS_PUBLIC_BASE_URL` exactly, and otherwise makes it match nothing (`solid-pod-rs/src/wac/iri.rs:1-30`; `AclBase::new` at `iri.rs:56`; the base comes from `public_base_url`, `lib.rs:696-698`).

Host independence, observed: `GET /pods/<pk>/profile/card` returned 200 with `Host: stratum.test`, `Host: evil.example` and `Host: 127.0.0.1:<pod-port>`; the same three on the absolute-IRI resource also returned 200. The `Host` the gate sends is therefore irrelevant to the ACL decision. What matters is that the launcher's `JSS_PUBLIC_BASE_URL` equals the origin the owner's ACL names, if the ACL uses absolute IRIs. A root-relative `accessTo` avoids the question and is what I recommend the client writes.

Note from source: `acl:accessTo` on a container (no `default`) also covers its direct children, not deeper descendants (`wac/evaluator.rs:79-110`). That only matters if the ACL sits beside the container; for `card.acl` an `accessTo` of the card itself is the tight choice.

## Q2. Does the per-resource ACL replace the container ACL?

- Replacement, observed: with `profile/` made publicly readable by a container ACL (Q4), a resource `profile/priv` given its own ACL with only the owner rule was 401 unsigned, while its sibling `profile/other` (no own ACL) was 200. So the nearest ACL wins and nothing is merged. Source agrees: an ACL found on an ancestor honours only `acl:default`; one beside the resource honours `accessTo` (`wac/evaluator.rs:262-300`).
- The owner must be in it, observed: a public-read-only ACL for `profile/noowner` was refused **409** (`error: conflict: HTTP 409 from the pod server`; body text `refused: the proposed ACL would not grant Control to the caller (use an absolute WebID, foaf:Agent, or acl:AuthenticatedAgent)`, `lib.rs:1248-1255`). The pod root's ACL granted the owner everything, but it was not consulted for this resource.
- Owner rights with the full `card.acl`, observed through the gate: `pod put profile/card` of new bytes succeeded (write), `pod get profile/card` returned the new bytes (read), `pod acl get profile/card` returned the ACL (control).

## Q3. Siblings and parents with the card ACL in place

Unsigned, direct to the pod server, state: `card.acl` as above, no other public ACL.

| Request | Status |
|---|---|
| `GET /pods/<pk>/profile/card` | 200 |
| `GET /pods/<pk>/profile/` | 401 |
| `GET /pods/<pk>/profile` (no slash) | 401 |
| `GET /pods/<pk>/profile/other` (existing sibling) | 401 |
| `HEAD /pods/<pk>/profile/other` | 401 |
| `GET /pods/<pk>/profile/card.acl` | 401 |
| `GET /pods/<pk>/profile/card.meta` (the `describedby` link) | 401 |
| `GET /pods/<pk>/profile/card.meta.json` (the sidecar file) | 403 |
| `GET /pods/<pk>/profile/card.ACL` | 403 |
| `GET /pods/<pk>/` | 401 |
| `GET /pods/<pk>` | 401 |
| `GET /pods/<pk>.acl` | 401 |
| `GET /pods/<pk>/.acl` | 401 |
| `GET /pods/` and `GET /` | 401 |
| `PUT`, `DELETE`, `PATCH` of the card | 401 |
| `POST` of the card | 405 |
| `OPTIONS` of the card | 204 |

Path variants the server treats as the card, observed 200 unsigned: `/pods/<pk>/profile/./card`, `/pods/<pk>/profile/%2e/card`, `/pods/<pk>/profile//card`, `/pods/<pk>/profile/x/../card`, and `/pods/<pk>/profile/card?x=1`. Not the card: `card%2eacl` 401, `CARD` 401, `card%00` 401, `card/` **500** (body `I/O error: Not a directory (os error 20)`). Consequence for the gate: it must compare the raw request path byte for byte with `/pods/<pk>/profile/card` and refuse dot segments, doubled slashes and percent-encoding itself; the pod server normalises them and would serve the card.

## Q4. A public-read ACL with `acl:default` on `profile/`

Written as the owner: `pod acl put profile/ profile-dir.acl.ttl`, with a `foaf:Agent` Read rule and an owner Read/Write/Control rule, each carrying both `acl:accessTo </pods/<pk>/profile/>` and `acl:default </pods/<pk>/profile/>`. The server stored it as a sibling of the directory, `profile.acl`, not inside it (`/pods/<pk>/profile.acl`).

Before, every one of these was 401 unsigned. After:

| Request (unsigned) | Status |
|---|---|
| `GET /pods/<pk>/profile/` | 200: a JSON-LD listing naming every child, `card.acl`, `priv.acl` and sub-containers included (the listing is served as JSON-LD regardless of `Accept`) |
| `GET /pods/<pk>/profile/other` | 200 |
| `GET /pods/<pk>/profile/sub/deep` | 200 (`default` is recursive) |
| `GET /pods/<pk>/profile/sub/` | 200 |
| `GET /pods/<pk>/profile/card` | 200 |
| `GET /pods/<pk>/profile` (no slash) | 500 |
| `GET /pods/<pk>/profile/card.acl`, `…/other.acl`, `…/.acl` | 401 |
| `GET /pods/<pk>/profile/card.meta.json` | 403 |
| `GET /pods/<pk>/docs/secret` (outside `profile/`) | 401 |
| `GET /pods/<pk>/`, `/pods/<pk>.acl`, `/pods/<pk>/.acl` | 401 |

So a container-level public rule exposes the whole subtree, including anything the owner later puts under `profile/` and the file names in the listing. The gate's fixed-path rule is what stops this being reachable: with it, even this ACL would let only the card out unsigned.

## Q5. Unsigned responses without an ACL, with a missing card, and header leakage

Observed, unsigned, no `card.acl` (card present): `GET` 401, empty body (`content-length: 0`):

```
HTTP/1.1 401 Unauthorized
content-length: 0
wac-allow: user="", public=""
www-authenticate: Nostr realm="Solid"
x-content-type-options: nosniff
date: <date>
```

Card absent and no ACL: the same 401, headers identical apart from ordering, for `/pods/<pk>/profile/nothere`, for a path in a directory that does not exist, and for a pod key that was never a member. So the server does not reveal whether anything exists when no public ACL covers the path.

Card absent but its ACL present (I deleted `profile/v8` with `pod rm`; its `.acl` stayed): unsigned `GET` is **404**, `content-length: 0`, `x-content-type-options: nosniff`, no other headers. This distinguishes "public resource, not there" (404) from "not public" (401), and shows the ACL file survives deletion of its resource (files `v8.acl` and `v8.acl.meta.json` remained on disk). Anyone who deletes the card should delete `card.acl` too, or a later card is public the moment it is written.

The 200 case, verbatim (`<pk>` substituted; header order varies between requests):

```
HTTP/1.1 200 OK
content-length: 90
content-type: text/turtle
etag: "89f0eb30d11c55415d1d244ff0337b3cb61d88292a17b51b1190bc1621037cfe"
wac-allow: user="", public=""
updates-via: wss://stratum.test/.notifications
cache-control: private, no-cache, must-revalidate
link: <http://www.w3.org/ns/ldp#Resource>; rel="type", </pods/<pk>/profile/card.acl>; rel="acl", </pods/<pk>/profile/card.meta>; rel="describedby"
accept-ranges: bytes
x-content-type-options: nosniff
date: <date>
```

`HEAD` returns the same fields with no body. Observations on leakage:

- No `Server` header, no `Vary`, and no CORS headers (a request with `Origin: https://evil.example` got none).
- `Link` names the card's ACL (`rel="acl"`) and meta resource (`rel="describedby"`); both paths are 401/401 unsigned, so this discloses names only. The names are fixed by convention anyway.
- `Updates-Via` discloses the notification WebSocket URL `wss://stratum.test/.notifications` (the configured origin).
- `WAC-Allow` reads `user="", public=""` even though public Read is granted, so it reports nothing useful and cannot be used to tell public from private. (Source: advisory header built at `lib.rs:1564-1600`; I did not trace why it is empty.)
- The 401 carries `WWW-Authenticate: Nostr realm="Solid"`, naming the scheme, and the same `WAC-Allow` empty values.
- The `ETag` is the SHA-256 of the body, so anyone can confirm a guess of the card's content from it. For a profile document that is already public this is harmless.

## Q6. Content negotiation, card stored as `text/turtle`

Unsigned `GET`, direct, with the stated `Accept`:

| `Accept` | Status | `Content-Type` | Body |
|---|---|---|---|
| none | 200 | `text/turtle` | stored bytes, unchanged |
| `text/turtle` | 200 | `text/turtle` | stored bytes |
| `text/html` | 200 | `text/turtle` | stored bytes (no HTML, no 406) |
| `application/json`, `*/*`, `image/png` | 200 | `text/turtle` | stored bytes |
| `application/ld+json` | 200 | `application/ld+json`, plus `Vary: Accept` | converted JSON-LD, 220 bytes |
| `application/ld+json;q=1, text/turtle;q=0.5` | 200 | `application/ld+json`, `Vary: Accept` | converted JSON-LD |

No redirects. The JSON-LD conversion rewrites the relative subject to the absolute configured origin, for example `"@id":"https://stratum.test/pods/<pk>/profile/card#me"`. A client reading the profile through the gate should send no `Accept` or `text/turtle`, or the gate should drop `Accept` on this route and always serve Turtle. As the gate forwards `Accept` today, an unsigned caller can pick the representation.

## Q7. Can the client write the card and its ACL?

Yes, with no missing command. `stratum pod acl put <path> <file>` exists beside `pod acl get` (`crates/stratum-node-cli/src/main.rs:290-335` and `684-688`; `Session::pod_acl_put`, `crates/stratum-node-cli/src/pod.rs:186-199`). It writes `text/turtle` by default, to the ACL beside the resource or container named by `<path>`; `pod put` writes the card. I used both through the gate, signed by the tenant's key, and `pod rm` for deletions. No hand-signed request was needed. (From source: `pod rm` refuses to delete the root ACL, `pod.rs:203-221`.)

## Q8. Files on disk under the pod's `profile/` directory

The pod data directory contains the server's `pods/<pk>/` tree (URL path `/pods/<pk>/…` maps to `<pod-root>/pods/<pk>/…`). After the card and its ACL were written, `profile/` held:

```
profile/card
profile/card.meta.json
profile/card.acl
profile/card.acl.meta.json
```

Every written resource, ACL included, gets a `<name>.meta.json` sidecar, for example `{"content_type":"text/turtle","links":[],"etag":"<sha256 of the body>"}`. The ACL for a container is stored beside the directory, not inside it: `pods/<pk>/profile.acl` and `profile.acl.meta.json`, and the pod's own ACL is `pods/<pk>/.acl` plus `pods/<pk>.acl`. The pod data root also holds `.solid-pod-locks/` (a `key` file and `<xx>.lock` files, created on first write). I saw only regular files and directories, no symbolic links or special files.

Effect on Step 2 code, from reading and from one run:

- Backup/archive (`crates/stratum-controller/src/podarchive.rs:104-192`) tars the whole data directory by name order, regular files and directories only, and fails with `UnsupportedEntry` for anything else. Sidecars, `.acl` files and the lock files are all ordinary files, so they are archived and restored byte for byte. Nothing is mishandled, but the entry and byte counts include them (a card and its ACL add four files, not two).
- `stratum export` walks over HTTP: it lists each container, fetches each listed file and the ACL beside it (`crates/stratum-node-cli/src/export.rs:237-290`). The listing includes `card.acl` as a child but never the `.meta.json` sidecars, so exports omit sidecars. I ran `stratum export` on the test pod: 26 entries, 9 ACLs, 0 skipped, 0 unverified, 0 vanished. ACLs of containers (`profile.acl`) were fetched through the pod-root listing. Sidecar content is not exported; I did not test re-importing.
- Because deleting a resource leaves its ACL (Q5), a deleted card leaves `card.acl` and `card.acl.meta.json` in backups and exports.

## Contradictions and points for the contract

1. E3a.11/E3a.12 assume the pod server refuses an unsigned request for a non-public card. It does, with 401 (not 404) both for a missing card and for a card without a public ACL. A card whose ACL exists but whose body was deleted is 404.
2. "Only that path" cannot rely on the pod server alone: it serves `./card`, `//card`, `%2e/card`, `x/../card` and `card?x=1` as the card. The gate must match the exact path and reject a query, as the contract says; add dot segments, `//` and percent-encoding to the refusal table.
3. The gate forwards `Accept`; an unsigned caller can therefore get JSON-LD with absolute IRIs or Turtle. Decide whether the profile route forwards `Accept`.
4. The ACL the client writes must name the owner (409 otherwise) and, if absolute, the configured origin exactly. Recommend root-relative IRIs, as the pod's own root ACL does.
5. Deleting or replacing the card does not remove `card.acl`; `profile init` being "harmless to repeat" holds (the ACL is rewritten), but a removal path needs to delete both.
6. `WAC-Allow` is not usable as a signal that the card is public; `Link` and `Updates-Via` expose names and the origin only.

## Addendum (2026-12-10): the card is JSON-LD at `profile/card.jsonld`

This spike measured a Turtle card at `profile/card`. The text above is left as it was written. From Stratum 0.1.0-alpha.16 the card is plain JSON-LD at `profile/card.jsonld`, and these points change:

- **Q6 (content negotiation) is neutralised.** The gate still fixes what it asks for, now `Accept: application/ld+json`, which equals the stored type, so the pod server does not transcode: with an explicit RDF `Accept` equal to the stored type its negotiation returns the stored bytes. The gate also requires the upstream type to be exactly `application/ld+json`. An unsigned caller therefore always gets the stored JSON-LD bytes, whatever it asked for.
- **The stored type is the type the card was written with.** The pod server keeps the request's `Content-Type` in the sidecar and serves it back. A JSON body sent as `text/turtle` is refused (400, "Turtle syntax error"), and a Turtle body is stored as `text/turtle` and then not served unsigned.
- **The JSON-LD ACL.** The pod server reads an ACL as JSON-LD first and as Turtle second (`crates/solid-pod-rs/src/wac/resolver.rs`, the JSON-LD reader in `wac/jsonld_acl.rs`, in the pinned release 0.5.0-alpha.26, where root-relative IRIs resolve against the ACL's own path; read in its source for the design record, and confirmed by the tests below). The card's ACL is now JSON-LD at `profile/card.jsonld.acl`. It was checked against the real pod server at that release by `crates/stratum-gate/tests/real_pod.rs` (the card is private before its ACL is written, public after the JSON-LD ACL is written, private again after a JSON-LD owner-only ACL) and by the end-to-end profile tests.
- **Q3 (equivalent spellings).** Only the exact path `…/profile/card.jsonld` is matched by the gate. The older `profile/card` is no longer special.
