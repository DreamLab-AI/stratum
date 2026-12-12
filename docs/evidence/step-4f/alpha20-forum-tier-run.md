# `0.1.0-alpha.20` host run: the forum tier's host cases and the profile card's refusal (12 December 2026)

One run on 12 December 2026, UTC, by one person with scripts written for the day, against a node that serves as a forum's private pod tier (`https://forum.example` below) at `0.1.0-alpha.20`. It joined **one throwaway member** through the public origin, read and wrote only that member's own pod, then suspended and removed the member. It made no attach, no configuration change and no restart, and touched no other member's data. The run took the forum-tier host cases FT55 to FT69 ([contract](../../expectations/forum-tier.md)) that could be run without the owner's credentials, and the one clause the earlier profile-card run left open ([record](alpha20-host-run.md#alpha20-acceptance)).

The values below are counts, status codes, refusal reasons and truncated keys. The record leaves out host names, addresses, user names, member names, keys and invitation identifiers; `forum.example` and `stratum.example` stand for the two public origins and `768bb427…` for the throwaway's key.

<a id="alpha20-forum-cases"></a>
## The forum-tier host cases

| Case | Verdict | What the run showed, and what a PARTIAL lacks |
|---|---|---|
| FT55 | PASS | The listeners for ports 7460, 7461, 7470 and 7471 are all on `127.0.0.1`; none is on a wildcard address. From another machine, on a different public address, all four ports were closed on the host's IPv4 address while port 22 opened as the control. **IPv6 rests on the listener table:** the probing machine had no IPv6 route, so no IPv6 probe was answered. |
| FT56 | PASS | The two node projects run five services each, and no volume is mounted by both. They share one node daemon, which the case does not forbid, and one host file bound into both (the federation CA file). |
| FT57 | PARTIAL | **Lacks the label half.** The two tenant runners are on separate tenant daemons, each holding only its own runner. No worker container existed during the run, so "a runner lists only containers labelled with its own node DID" was not exercised. |
| FT58 | PARTIAL | **Lacks the canonical origin.** Each node's `/readyz` reported the pod server reachable, `open_registrations: false` and its own node DID. `/readyz` carries no canonical-origin field, so that part of the case's wording cannot be read there (see [contract wording](#alpha20-forum-contract-notes)). The origin was read from `config show` on the forum node only. |
| FT59 | PASS (by another command) | The case names `stratum status --origin`, which does not exist. The unsigned `GET /api/v1/admission/notice` on each public origin named two different node DIDs, each with its own origin. |
| FT60 | PARTIAL | **Lacks the forward direction** (the contract reads "a member of the first node is refused on the forum node with 403, and the reverse"). Only the reverse half ran: a throwaway member of the forum node asked the other node's pod for a listing and was refused (`forbidden: requester is not an active member`, client exit 12); the same command on the forum node listed the member's pod (control). The forward half needs a key that is a member of the other node and none was used. The HTTP status was not captured apart from the client's exit code. |
| FT61, FT62, FT63 | NOT RUN | FT61 and FT63 need an ingress change or a node restart, which the run did not make. FT62 needs an attach, which would take the node's one free workspace slot. |
| FT64 | PARTIAL | **Lacks the forum client with a member's signer.** The tunnel clause passed for `curl`: 29 requests (preflights from both listed origins and from refused origins, admission and steward routes, reads) were sent to the node's loopback gate and to the public origin, and the status and every captured field (the `Access-Control-*` fields, `Vary`, `Allow`, `WWW-Authenticate`, `Cache-Control` and the content fields) matched on all 29. The five 204 preflights carried `Access-Control-Allow-Origin`, `-Allow-Methods`, `-Allow-Headers` and `-Max-Age`, and every refused preflight carried none. From a real browser on a listed origin the preflight was answered 204 and the console showed no CORS error. |
| FT65 | NOT RUN | It needs a signed cross-origin write and read; the client cannot send an `Origin` field, and a request was not signed by hand. |
| FT66 | PARTIAL | **Lacks the forum client with a member's signer**, which the case names as the actor; only a hand-driven Chrome page and `curl` were used. From a page on an unlisted origin, a `PUT` with an `Authorization` field was preceded by a preflight that got 403, the `PUT` never went out and the page saw a `TypeError`. From a page on a listed origin the preflight got 204 and the `PUT` was sent and refused for its dummy signature (401). Preflights differing in case, trailing slash, explicit port, scheme and `null` were each 403 with no `Access-Control-*` field in the `curl` capture, where the same preflight from each listed origin was 204 with them (the control). |
| FT67, FT68 | NOT RUN | The only steward is the owner's key, and naming another is a configuration change. The administrator's own invitations are exempt from the capacity check, so they cannot stand in. Only a preflight of the steward route from a listed origin was read (204). |
| FT69 | PARTIAL | **Lacks the forum's own read with a signer.** From a page on a listed origin an unsigned `GET` of the card was 200 and readable, and an unsigned `GET` of the pod root was 401 and readable by the page. An unsigned `GET` of a pod file and of an ACL were each 401 carrying `Access-Control-Allow-Origin` for the listed origin, in the `curl` capture only; the browser did not read those two. From an unlisted origin the page got no answer it could read (the hand note records the `GET` answered 403 without CORS fields, and the page's `fetch` failed with a `TypeError`). |

**Counts:** PASS: FT55 (IPv6 by listener table only), FT56, FT59 (with a different command). PARTIAL: FT57, FT58, FT60, FT64, FT66, FT69. NOT RUN: FT61, FT62, FT63, FT65, FT67, FT68.

The browser evidence comes from one Chrome without a NIP-07 extension, so no case was shown with a real signer in the browser. It is a hand-written observation note: there is no screenshot, HAR or console export.

<a id="alpha20-profile-card"></a>
## The profile card that names another key

The clause the earlier run left open ([E3a.14](../../expectations/step-3a.md)): a card that names a key other than its owner is not served unsigned. The member's card was first read as a control, then replaced, read, and restored. Every read was an unsigned `GET`, once at the node's loopback gate and once through the public origin.

| Step | Unsigned `GET` | `stratum profile show` | Gate log decision |
|---|---|---|---|
| Control: the card the node wrote at join, naming its owner | 200, `application/ld+json`, same at the gate and through the tunnel | prints the card and `names owner: yes`, exit 0 | `profile` |
| `owl:sameAs` names **one other key** only, stored as `application/ld+json` (read back signed: the stored type was `application/ld+json`) | **404** at the gate and through the tunnel; the body and its hash equal the gate's 404 for a key that is not a member (compared at the loopback gate only; the member's 404 also carried `Vary: Origin` and the non-member's did not) | exit 13, "no public profile"; no "names owner" line, because nothing was served | `profile_not_owner` |
| `owl:sameAs` names **the owner and another key** | **404** | exit 13 | `profile_not_owner` |
| The original card put back | 200; body byte-identical to the control's | `names owner: yes`, exit 0 | `profile` |

- **The refusal is the naming rule, not the content type or the ACL.** The stored type was the permitted one and the ACL was untouched, and the gate's own log named `profile_not_owner` rather than the not-served decision. The per-step log read in the run's script failed (an arithmetic error), so the decisions come from a later read of the preceding 40 minutes, which shows `profile` and `profile_not_owner` lines consistent with the table; the attribution to each step is by timestamp.
- **Fields of an unsigned 200:** `Content-Type`, `Content-Length`, `ETag`, `X-Content-Type-Options`, `Content-Security-Policy` and `Cache-Control`: six of the seven permitted fields. `Last-Modified` was not sent, as on the earlier run: the gate passes it on only when the pod server sends one ([`handler.rs`](../../../crates/stratum-gate/src/handler.rs), the `last_modified` read in the profile answer and its write in the response fields). The node listed browser origins, so the gate also sent `Vary: Origin`; the public origin added its tunnel's own fields and weakened the `ETag` with a `W/` prefix. `Vary: Origin` is the gate's own (it was on the loopback answer); the tunnel's additions are not. The card clause E3a.14 reads "exactly the seven permitted fields", so this answer meets it only on the reading proposed in the contract note below.
- **`stratum profile show`'s "names its owner" print was run** (the control and the restore both printed `names owner: yes`).

<a id="alpha20-forum-limits"></a>
## Limits

- One node, one run, one throwaway member. A second run could differ.
- Nothing here shows a real forum client with a signer in a browser: FT64, FT65, FT66 and FT69 rest on `curl` with an `Origin` field and on `fetch` from two pages, noted by hand.
- The `curl` capture kept a fixed list of response fields (the `Access-Control-*` fields, `Vary`, `Allow`, `WWW-Authenticate`, `Cache-Control`, `ETag` and the content fields); any other field is not compared (FT64).
- IPv6 (FT55) rests on the listener table.
- FT57 saw no worker container, FT58 saw no origin in `/readyz`, FT60 has one direction (the reverse; the forward half is missing).
- The other node on the same host was observed read-only (`ps`, `inspect`, `/readyz`, the unsigned notice and one refused request); nothing there was changed.

<a id="alpha20-forum-contract-notes"></a>
## Contract wording this run found wrong

FT59 names a command option that does not exist (`stratum status --origin`), and FT58 expects an origin in `/readyz`, which the response does not carry. E3a.14's "exactly the seven permitted fields" does not match the gate, which sends `ETag` and `Last-Modified` only when the pod server does, and sends the browser-origin fields of FT20 (`Vary: Origin` and, for a listed origin, the CORS fields) on a node that lists browser origins. This pull request changes none of these clauses. A rewording is proposed in a separate pull request, which needs the owner's agreement; until it lands the profile card box in the roadmap stays open on E3a.14's wording alone.

<a id="alpha20-forum-left"></a>
## What is left on the node

- Members: 1 of 10 active (the administrator). The throwaway is removed; its row remains and its pod data stays on disk until a purge, which the node dates 30 days after the removal.
- Invitations: one more redeemed row; the two issued invitations that were not part of the run were not touched.
- Workspace slots: unchanged, the second still free; no attach was made.
- Status `ready`; the public configuration hash was identical before and after on this node, and on a third node, on the probing machine, that was read before and after. The other node on the same host was read once.
- The throwaway's key, its identity file and the card copies were shredded and the temporary directory removed. The browser tab was closed.
