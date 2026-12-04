# Step 2 spike: `solid-pod-rs-server` observed running

Date: 4 December 2026. This settles the points [solid-pod-rs-facts.md](solid-pod-rs-facts.md) could only read from source.

**Setup.** `solid-pod-rs-server` built from the local checkout at `v0.5.0-alpha.26` (debug profile, default features). Started with an emptied environment and exactly these variables: `JSS_HOST=127.0.0.1`, `JSS_PORT`, `JSS_ROOT` (an empty directory), `JSS_BASE_URL` and `JSS_PUBLIC_BASE_URL` both `https://stratum.visionclaw.pro`, `SOLID_ADMIN_KEY` (a throwaway value), `RUST_LOG=info`. Requests were sent with `curl` over plain HTTP to the loopback port. Signed requests carried a kind 27235 event made by `NostrSecretKey::sign_request` from `stratum-node-core`, signed over the `https://stratum.visionclaw.pro/...` URL. Two throwaway keys, A and B.

## Observed

| Question | Result |
|---|---|
| Does an owner ACL written by `/_admin/provision` still match when the public origin is pinned? | Yes. A's `PUT` then `GET` of `/pods/<A>/private/x.txt` returned 201 and 200 with the bytes. |
| Does a URL signed for the public origin verify when the request arrives over plain HTTP on another host name? | Yes. The same request signed for the loopback URL returned 401. |
| Closed registration | `POST /.pods` returned 403. `/.well-known/nodeinfo/2.1` carries `"openRegistrations":false` at the top level and `software.version` `0.5.0-alpha.26`. |
| Admin route | No key: 403. Wrong key: 403 `invalid admin key`. Right key: 200 `{"ok":true,"podUrl":"https://stratum.visionclaw.pro/pods/<pk>/"}`. Repeating it: 200, same body. |
| Uppercase hex | Accepted, and it created a second, separate pod directory. The caller must send lowercase. |
| What provisioning writes | `pods/<pk>/` (empty), `pods/<pk>.acl` and `pods/<pk>/.acl`, both with one authorisation: agent `did:nostr:<pk>`, `accessTo` and `default` `</pods/<pk>/>`, modes Read, Write, Control. |
| Cross-tenant access | B against A's pod: `GET`, `HEAD`, `PUT`, `DELETE`, container listing and the root ACL each returned 403. Unsigned: 401 with `WWW-Authenticate: Nostr realm="Solid"`. |
| The admin key header on a data route | No effect: B with a correct `x-pod-admin-key` still got 403 on A's resource. |
| Replay | The same signed header sent twice: 200 then 401. An event older than 60 s: 401. |
| Which root ACL is effective | The sibling, `/pods/<pk>.acl`. A wrote a grant for B to the inner `/pods/<pk>/.acl` (201) and B was still refused. The same grant written to `/pods/<pk>.acl` let B read (200) and still refused B's write (403). |
| Owner self-lockout | A's `DELETE /pods/<A>.acl` returned 204. After it A and B were both refused (403). Calling the admin route again writes the owner ACL back, because it only writes an ACL that is missing. |
| Outside the pod | A's `PUT` to `/pods/x.txt`, `/.acl` and `/pods.acl` each returned 403. A's `DELETE /pods/<A>/` returned 403. |
| Container listing | JSON-LD whatever `Accept` asks for (a `text/turtle` request got the same JSON-LD). Children are under `ldp:contains` as objects with a root-relative `@id` (`/pods/<pk>/private/`) and an `@type` array; a container's `@id` ends in `/`. The inner `.acl` is listed. |
| Conditional writes | `If-Match` with a wrong tag: 412. `If-None-Match: *` on an existing resource: 412. The entity tag is the quoted SHA-256 of the body. |
| Query string | A request signed and sent with `?a=1` returned 200: the query is part of the signed URL and is otherwise ignored on a plain read. |
| Dot segments | `/pods/<B>/../<A>/private/x.txt` sent as is: 403 `dotfile path denied by allowlist`, for either signer. |
| On disk | `pods/<pk>/private/x.txt`, `x.txt.meta.json` beside it, `pods/<pk>/.acl.meta.json` after an ACL write, and `.solid-pod-locks/` at the root. |
| Start-up side effects | The log names a default Bitcoin explorer URL for the payment routes. Nothing was fetched during the spike, but the pod should run on a network with no route out. |

## Not covered

- The published crate was not installed; the binary came from the local checkout at the same tag.
- `PATCH`, `POST` to a container, ranges, large bodies and the notification socket were not exercised.
- Whether a per-resource ACL such as `private/x.txt.acl` appears in its container's listing.
- Behaviour with the `git` feature.
