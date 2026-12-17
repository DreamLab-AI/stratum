# stratum-web-core

The pure logic of [the web front page](../guides/web-surface.md). Unpublished (`publish = false`): it is compiled into the page's WebAssembly module and nowhere else.

Contract: [web surface expectations](../expectations/web-surface.md).

## What it is for

It decides everything the page does and touches no browser API, so every decision is tested natively with `cargo test -p stratum-web-core`. The view layer, [`stratum-web`](stratum-web.md), draws its state and performs its effects.

The current time and every random byte are arguments (`Env`). Identifiers, pod paths, the profile card, the admission claim, the tenant routes' wire types and the signed-event verifier are `stratum-node-core`'s, so the page and the node share one definition of each.

## What is in it

| Part | What it holds |
|---|---|
| `Route` | The screen a URL fragment names: `#/pod/<folder>/`, `#/profile`, `#/apps`, `#/join/<invitation>`. Anything else, and any pod path outside the gate's character rule, is the pod root. |
| `Request` | Every request the page makes, as data: method, target, `Accept`, body, body digest, write condition, whether it is signed, the key it was planned for and how much of the answer is read. One constructor per route. |
| `EventTemplate`, `authorise` | The unsigned NIP-98 event handed to the extension (`u`, `method`, `payload` when there is a body, `nonce`), and the check on what comes back: ID and signature verified, every field exactly as asked, signed by the key the request was planned for. There is no form of the check without a key. Its result is the `Authorization` value. |
| `Refusal`, `Failure`, `describe` | A failing answer read from the node's error envelope or the status, and the words shown for each failure. A lost answer to a write is described as possibly done. |
| `Listing` | A container's JSON-LD listing, with the rule for which children may be shown. |
| `assess_card`, `assess_acl` | What the profile card and its access rules are, by the rules of `stratum profile init`. |
| `check_notice`, `parse_operation`, `check_operation`, `parse_invitation` | The checks `stratum join` makes on the node's notice and on a membership answer. |
| `upload_target`, `suggest_name`, `content_type_for`, `preview_for`, `chunk_ranges` | Names, the 50 MiB upload limit, the stored media type, the closed preview allow-list and the slices a file is hashed in. |
| `bytes`, `utc`, `schedule`, `short_key` | Text forms. |
| `Model`, `Msg`, `Effect`, `update` | The page's state, the messages that change it and the effects it asks for. `update` is the whole behaviour of the page. Every signed request leaves it marked with the key in use at that moment. |

## The routes it calls

| Method | Target | For |
|---|---|---|
| `GET` | `/api/v1/admission/notice` | The node's identity and notice; the only unsigned request |
| `GET` | `/api/v1/admission/operation` | The signer's own membership: at the doorway and while joining |
| `POST` | `/api/v1/admission/redeem` | Redeeming an invitation |
| `POST` | `/api/v1/admission/confirm` | Confirming a membership |
| `GET` | `/pods/<key>/…/` | A container's listing |
| `GET` | `/pods/<key>/…` | A download or a preview; the profile card and its access rules |
| `PUT` | `/pods/<key>/…` | An upload; the profile card and its access rules |
| `DELETE` | `/pods/<key>/…` | Deleting a file |
| `GET` | `/api/v1/catalogue` | The approved applications |
| `GET` | `/api/v1/installations` | The member's installations |
| `GET` | `/api/v1/installations/<id>` | One installation, after an action |
| `GET` | `/api/v1/installations/<id>/jobs` | Its jobs |
| `POST` | `/api/v1/installations/<id>/run` | Running one period now |
| `POST` | `/api/v1/installations/<id>/withdraw` | Withdrawing |
| `POST` | `/api/v1/installations/<id>/resume` | Enabling its key again after a restore |

It never calls `POST /api/v1/installations`, `…/consent` or `…/cleanup`: those need the client to edit access rules and to state that it read them back.

## Invariants it holds

- No request is built with a query, and no URL is built from text the node sent.
- A signed event is never turned into a header unless `stratum-node-core` verifies it, every field matches what was asked, and the key the request was planned for signed it. A signed request planned with no key is an error (`Failure::NoKey`), not a request.
- No write is repeated after a failure. A lost answer to a write changes the state to one in which the member must ask.
- Nothing is written to a pod without the member asking, except the profile card and its access rules during a join, each only if absent. A join is one the member started ("Accept the notice and join") or continued ("Continue joining"); a membership found half done is not continued by itself.
- An invitation read from the fragment is held in the state and taken out of the address (`Effect::ReplaceRoute`).
- A preview is offered only for the media types on the allow-list in `preview_for`.

## What it deliberately does not do

- No I/O, no clock, no random source, no browser type.
- No cryptography of its own: hashing is RustCrypto `sha2`, verification is `stratum-node-core`'s, signing is the extension's.
- No retries, apart from re-reading (never re-writing) while a pod is being provisioned.

## Step 4f additions (slice 1)

`installation_schedule(schedule_secs, calendar)` writes an installation's schedule for the page: a calendar schedule's own text with its zone (`30 6 * * 1-5 (UTC)`), `never run late` for the `skip` policy and `paused` while paused; otherwise the interval, as `schedule` writes it. The five fields are shown as written, never paraphrased. `Request::run` still names a period. Contract: [Step 4f, slice 1](../expectations/step-4f.md), SJ34.
