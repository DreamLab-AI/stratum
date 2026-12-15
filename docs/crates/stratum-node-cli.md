# stratum-node-cli

Published on crates.io. Installs the `stratum` binary. Diagrams: [PUB-03 The stratum operator client](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/published-03-node-cli.md) · [Step 2 end to end](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-03-step2-system.md) · [Member lifecycle](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-04-member-lifecycle.md) · [Step 3 system](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-06-step3-system.md).

## What it is for

`stratum` is the operator's client for a Stratum node's administrative API. It runs on the machine the operator administers the node from, holds the operator's own Nostr key, and talks to the node's administrative API over plain HTTP on the loopback interface. It never holds the node key and never reads the node's state volume, with one exception: `stratum setup` reads the bootstrap token file the operator points it at.

The same binary is the tenant's client. A tenant uses it with their own key to join a node, to read, write and export their own pod through the node's gate, and to write and read the public profile card. Tenant commands reach the gate over TLS 1.3 at the node's [public origin](#public-origin), or over plain HTTP on loopback when run on the node's own host. The administrator also uses it to suspend, resume, archive and remove a member.

It depends only on the two other published crates, `stratum-node-core` (identities, signed requests, claim bodies) and `stratum-node-config` (the configuration schema and preview engine), so it installs with `cargo install stratum-node-cli` on any Unix machine with a C compiler, which the TLS provider (`aws-lc-rs`) is built with. Commands that act on a node's state directory directly (`restore`, `verify-restore`, `audit verify`) belong to `stratumd`, not to this crate.

## Global options

| Option | Environment | Default | Meaning |
|---|---|---|---|
| `--url <URL>` | `STRATUM_URL` | `http://127.0.0.1:7460` | The node API. The host must be a canonical IPv4 address in `127.0.0.0/8`, `[::1]` or `localhost`. `localhost` is dialled as `127.0.0.1` with no name lookup. For `sign-challenge` it is the claim URL. |
| `--key-file <FILE>` | `STRATUM_KEY_FILE` | none | The operator key: one `nsec1…` line in a regular file owned by the current user with no group or other access. |
| `--origin <ORIGIN>` | `STRATUM_ORIGIN` | none | Tenant commands only. The node's canonical origin: `https://` or `http://`, a lowercase host, no default port, no path. Every request names its authority in `Host` and is signed over `<origin><path>`. |
| `--connect <HOST:PORT>` | `STRATUM_CONNECT` | none | Tenant commands only. The gate's loopback address, a host in `127.0.0.0/8`, `[::1]` or `localhost` with a port; requests go there over plain HTTP. For use on the node's own host. Without it an `https://` origin is reached over TLS at its own name, and an `http://` origin must itself be a loopback address. |
| `--ca-file <FILE>` | `STRATUM_CA_FILE` | none | Tenant commands over TLS only. Trust the certificates in this PEM file instead of the built-in public roots, for a private deployment whose origin is signed by its own authority. It must be a regular file, not a symbolic link, that belongs to you or to root and is not writable by its group or by others. |
| `--require-hybrid` | `STRATUM_REQUIRE_HYBRID` | off | Tenant commands over TLS only. Refuse a session that does not use the hybrid key exchange `X25519MLKEM768`. |
| `--json` | | off | Results as one JSON value on standard output; run-time errors as one JSON object on standard error. Command-line usage errors stay plain text. |

## Commands

| Command | What it does | Needs key | Network |
|---|---|---|---|
| `key generate --out <file>` | Creates a new key in a new `0600` file and prints its DID and `npub`. Never overwrites. | no | no |
| `key show` | Prints the DID and `npub` of `--key-file`. | yes | no |
| `status` | Reads `/readyz`. Exit 0 ready, 3 unconfigured, 4 degraded, 2 unreachable. On a node held after a restore it adds a line, `restore hold: ON`, saying that federation and memory answers are held and how the hold ends. A node that does not report the hold, or is not held, prints nothing of it. | no | yes |
| `config schema` | Prints every field's path, type, default, apply class and description. | no | yes |
| `config show` | Prints the effective configuration, head and active revisions and the public-config hash. | yes | yes |
| `config preview --set PATH=VALUE … [--base-revision N]` | Shows the diff, the change list with apply classes and the strictest class, without changing anything. Signed when a key file is given. | after binding | yes |
| `config apply --set PATH=VALUE … [--base-revision N] [--operation-id ID] [-y]` | Previews, asks (or takes `--yes`), then applies on the same base revision. Prints the operation ID before sending so a retry can reuse it. | yes | yes |
| `setup --token-file FILE [--set …] [--expect-node DID] [--show-text] [--resume-file FILE] [-y]` | Claims an unconfigured node for this key and commits the initial configuration (the seed configuration when no `--set` is given). | yes | yes |
| `guide describe [--include-reserved]` | Guided setup: prints the schema, the node's current values of the fields a plan may change, the constraints and the proposal format, as text or with `--json` as one document for a model in the operator's own harness. Reserved fields' current values only with `--include-reserved`; never a secret reference. | yes | yes |
| `guide check PROPOSAL [--plan FILE]` | Reads a proposal as untrusted input, refuses anything outside the format or the guided fields, has the node dry-run it and shows the diff. With `--plan`, writes a plan bound to the configuration it was checked against. Changes nothing. | yes | yes |
| `guide apply PLAN [--plan-sha256 HEX --yes]` | Applies a plan and only a plan, read only if it is the caller's own private file. Writes the changes to standard error before the question; `--yes` requires `--plan-sha256`. Refuses a plan that was changed after it was written (51) or whose node or configuration has changed since (52). | yes | yes |
| `sign-challenge --claim-body-file FILE --expect-node DID` | Signs a claim body offline and prints the `Authorization` header value. | yes | no |
| `audit checkpoint` | Prints the audit checkpoint `<seq>:<hex>` and the node DID. | yes | yes |
| `backup [--operation-id ID] [--expect-node DID]` | Asks the node for a backup and verifies the signed manifest before printing anything. Waits up to 15 minutes, since a node with pods may first wait for its gate to drain. | yes | yes |
| `backup list` | Administrator (Step 5, 5a). Lists the backups the node holds, newest first: name, creation time, format, audit checkpoint, size in bytes (`unreadable` for a tree the node could not read in full), and whether the signed manifest verifies for the node. No secret is shown. A bare `backup` still makes a backup. |
| `backup delete <name> [--operation-id ID] [-y]` | Administrator (Step 5, 5a). Deletes one backup the node holds, permanently: it asks first, then sends one signed `POST /api/v1/backups/delete`, and prints the audit record. A copy kept off the node is yours to keep. |
| `federation release-hold [--operation-id ID] [-y]` | Administrator (Step 5, 5a). Releases a node restored from a backup from its hold: it asks first, then sends one signed `POST /api/v1/restore/release` naming the node `/readyz` reports and the operation ID, and prints the audit record. Run it only once the original node is gone. A node that is not held answers 409. A resend of the same `--operation-id` returns the stored answer. | yes | yes |
| `invite create <did> [--expires-in D] [--connect H:P] [--operation-id ID] [--expect-node DID]` | Issues an invitation for one `did:nostr` and prints the `stratum join` line the invitee runs. | yes | yes |
| `invite list`, `invite revoke <invitation> [--operation-id ID]` | Lists invitations with their state; revokes one that is still `issued`. | yes | yes |
| `member list`, `member repair <did>`, `member cancel <did>` | Lists members, capacity and last provisioning errors; runs provisioning again; cancels a `reserved` member. Repair and cancel ask first. | yes | yes |
| `member show <did>` | Reads one member as the node has it now: state, generation, suspension number, times, enforcement, quota flag, last measured pod size, purge date and archive reference. | yes | yes |
| `member suspend <did> [--wait[=SECONDS]] [--operation-id ID] [-y]` | Suspends a `provisioned` or `active` member without needing their key. Asks first and prints the operation ID before sending. With `--wait` (330 seconds when given without a value, written `--wait=SECONDS`) it polls until the node reports that suspension `enforced`, and exits 8 if the wait runs out. The timeout message names what was still pending at the last read: on a node without work the gate; on a node with work the `authorisation` part (the gate and the pod proxy, whose confirmation counts only from 310 s after a controller start, so it can take that long after a restart), the signer's `keys` part or the `work` part. | yes | yes |
| `member resume <did> [--operation-id ID] [-y]` | Returns a suspended member to the state it had. An archive taken in that suspension no longer counts for removal. | yes | yes |
| `member archive <did> [--operation-id ID] [-y]` | Asks the node for an encrypted archive of a suspended member's pod and prints its directory, entry and byte counts and the archive reference. Writes to every pod pause while the node reads it, so it waits up to 15 minutes. | yes | yes |
| `member remove <did> [--no-archive] [--operation-id ID] [-y]` | Removes a suspended member. The node requires an archive from the current suspension unless `--no-archive` is given; the waiver is written into the signed request, announced before the question, and recorded by the node. Prints the purge date, the archive reference or the waiver, and that other members' ACLs naming the key are untouched. | yes | yes |
| `member wipe-workspace [<did>] [--slot SLOT [--quarantined]] [--operation-id ID] [-y]` | Empties the workspace slot a removed and purged member left behind, or a quarantined slot, and frees it. Exit 48 while a container of the owner or one mounting the slot exists; 49 when an entry could not be removed (each is printed; a rerun with the same operation ID resumes). | yes | yes |
| `member release-workspace <did> [--reason TEXT] [--operation-id ID] [-y]` | Frees a removed or cancelled member's workspace slot now, before the grace ends, and wipes it. Cannot be undone: workspaces are in no backup. Pod data, the member's record and `purge_not_before` are not touched. Exit 48 while a container of the member or one mounting the slot exists; `--reason` is 1 to 200 characters, kept in the audit trail. | yes | yes |
| `join --invitation ID --node DID --origin … [--connect …] [--wait-secs N] [-y]` | Tenant. Checks the admission notice, redeems the invitation, waits for the pod, writes, reads and deletes a probe, writes the profile card and its ACL, then confirms. A suspended key stops before the notice is shown. | tenant key | gate |
| `pod ls`, `pod get`, `pod put`, `pod rm`, `pod acl get`, `pod acl put` | Tenant. Reads and writes resources and ACLs through the gate; `rm` never deletes the root ACL. `pod get` and `pod acl get` take `-o`/`--output FILE`, which writes the bytes to a new file (mode `0600`) instead of standard output. | tenant key | gate |
| `vault push <dir>`, `vault pull <dir>`, `vault sync <dir>`, `vault status <dir>`, `vault repair <dir>` with `[--name NAME] [--include-obsidian-config]` | Tenant (Step 5, 5b). Mirrors a folder a note editor edits into the caller's own pod under `vault/<name>/`. `push` writes blobs then the manifest, all conditional, and refuses (exit 31) when the pod is ahead; `pull` applies the pod's revision whole and keeps both versions of anything changed on both sides, never writing to the pod; `sync` is a pull then a push; `status` writes nothing; `repair` writes again a blob the pod lost, from the folder's files. Exit 69 when the sync completed but a conflict was kept or a file skipped. See [Step 5b additions](#step-5b-additions-vault-sync) and the [member guide](../vault-sync.md). | tenant key | gate |
| `profile init [--replace]` | Tenant. Writes the public profile card `/pods/<key>/profile/card.jsonld` and its ACL, reading first and creating only what is missing. A card that names the owner is left alone. A card that does not is reported and left alone, exit 7, unless `--replace`. An existing ACL is kept as it is. | tenant key | gate |
| `profile show <did>` | Reads any member's profile with an unsigned request and prints it. Needs no key. Exit 13 when there is none. | no | gate |
| `attach [SESSION] [--cols N] [--rows N]` | Tenant. Attaches the terminal to the member's persistent interactive workspace (`tmux` in `/workspace`) through the gate. `SESSION` is 1 to 32 characters: lowercase letters, digits, `-` or `_`, starting with a lowercase letter or digit; `--cols` and `--rows` give the terminal size explicitly and are read from the terminal when omitted. A 503 `busy` with `Retry-After` on the attach request (a node that has only just started refuses session requests for a short while) is waited out, signed afresh each time, for at most three minutes in all; the first wait prints one line to standard error. From `0.1.0-alpha.24`, when the node says whether the worker was reused, `attach` prints one line to standard error before the stream opens, in every output format: `workspace worker: reused`, or `workspace worker: new (started or replaced for this attach)`. A node before alpha.24 does not say, and nothing is printed. Standard output stays the terminal stream, so `--json` adds no JSON to it. Only that answer is waited out: the gate's own 429 and any other 503 on the attach request are reported at once. | tenant key | gate |
| `export -o ARCHIVE [--force]` | Tenant. Walks the caller's own pod into a `.tar.zst` archive with a manifest file beside it. Without `--force` neither name is ever replaced, even by a file that appears during the walk. | tenant key | gate |
| `memory grant create --peer DID --grantee DID --namespace NAME… (--expires-in D \| --expires-at UNIX) [--operation-id ID] [-y]` | Tenant (Step 4e). Grants a principal on a trusted peer read access to named namespaces of the member's memory, at most 90 days; the node DID comes from the unsigned admission notice, which must name `--origin`. Checks the grant's own rules before sending (64), notes what a grant cannot promise on standard error with `--yes` too, and prints the command the grantee runs. | tenant key | gate |
| `memory grant list`, `memory grant revoke GRANT [--operation-id ID] [-y]` | Tenant. The member's grants, newest first; revokes one (asks first). | tenant key | gate |
| `memory remote search QUERY [--limit N]`, `memory remote retrieve KEY`, with `--peer DID --grantor DID --grantor-origin ORIGIN --namespace NAME [--wait-secs N]` | Tenant. Signs the inner request for `<grantor origin>/api/v1/memory/federated` over the exact body (which names the granting node as `node` and this node as `peer`), has the member's node carry it, and polls every 2 s for up to `--wait-secs` (0 to 120, default 30). The inner header is never printed; answer text is escaped. | tenant key | gate |
| `memory remote show ID` | Tenant. A request the member sent: pending, answered (shown once) or expired. | tenant key | gate |
| `steward invite DID --origin … [--connect …] [--expires-in D] [--operation-id ID] [--expect-node DID]` | Steward (forum tier). Reads the node's DID from the unsigned admission notice, then signs one `POST /api/v1/steward/invitations` and prints the invitation and the join link `<origin>/#/join/<invitation>`. Exit 12 for a key not in `membership.stewards`, 60 for `no_capacity`, 61 for `self_invitation`, 62 for `subject_removed`, 63 for `subject_is_member`. | steward key | gate |

`--set` values are typed by the schema: `true`/`false`, decimal integers, strings as written, and lists either comma-separated or by repeating the path (`path=` is the empty list).

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success; for `status`, the node is ready |
| 1 | Local failure: key, token or resume file, clock, output |
| 2 | The node could not be reached, or `attach`'s terminal stream was cut |
| 3 | `status`: unconfigured |
| 4 | `status`: degraded |
| 5 | The node's response does not follow the API contract |
| 6 | Previewed but not applied: no confirmation |
| 7 | A local check refused the node's answer (claim body, backup manifest, admission notice, probe, a removal answer that contradicts the request), or a profile card that does not name its owner |
| 8 | A bounded wait ran out: `join` (the pod was not provisioned within `--wait-secs`), `member suspend --wait` (the suspension is still `enforcing`) or `memory remote` (no answer within `--wait-secs`) |
| 9 | `export`: the archive was written, but an entry changed, vanished or was skipped during the walk |
| 10–20 | One per server error code: `bad_request`, `unauthorized`, `forbidden`, `not_found`, `conflict`, `payload_too_large`, `unsupported_media_type`, `invalid` (also an invalid preview), `too_many_challenges`, `backup_refused`, `internal` |
| 21 | A server error code the client does not know |
| 22–33 | `request_timeout`, `capacity_exhausted`, `invitation_refused`, `invitations_disabled`, `gate_unavailable`, `too_many_requests` (also `rate_limited`), `misdirected_request`, `method_not_allowed`, `insufficient_storage`, `precondition_failed`, `bad_gateway`, `gateway_timeout` |
| 34–36, 38 | `suspended`, `archive_required`, `pod_data_present`, `pod_unavailable`. Code 37 is unassigned: an earlier pre-release gave it to `lease_expired`, when that was only the gate's log name for a decision. `lease_expired` is now the pod proxy's 503 to a job, one of the codes no person meets, and like them exits 21 if it ever reaches the client. 38 was not renumbered. |
| 39 | `workspace_unavailable` |
| 40 | `application_unavailable` |
| 41 | `image_absent` or `image_has_volumes` |
| 42 | The grant was not confirmed: consent refused (the ACLs written are removed), or an ACL read back differs from what was written |
| 43 | A withdrawn grant's ACL clean-up is still pending |
| 44 | A governing ACL holds a statement the client does not evaluate |
| 45 | `runner_unavailable`: the node's runner could not be reached or refused; an approval stored nothing, a consent may have been recorded (the client says which) |
| 46 | `signer_unavailable`: a create or consent was recorded but the signer has not yet made or enabled the key; the same `app install` with the same `--operation-id` finishes it |
| 47 | `workspace_present`: the key's earlier workspace has not been wiped |
| 48 | `workspace_in_use`: a container of the slot's owner, or one mounting the slot, still exists; the wipe or release did not start |
| 49 | `workspace_wipe_incomplete`: the wipe stopped at an entry it could not remove; the same command resumes it |
| 50 | `workspace_mismatch`: a slot's marker or filesystem is not what the request expects; the slot is quarantined |
| 51 | `guide`: the proposal or plan file was refused by a local check; nothing about it was sent |
| 52 | `guide apply`: the plan is stale; nothing was applied |
| 53–57 | `memory remote`: the granting node answered `refused`, `stale`, `busy` or `unavailable`, or no answer arrived within 120 seconds of sending (`expired`) |
| 58 | `schedule_too_frequent` or `schedule_fixed`: the schedule runs more often than the node or the application allows, the installation has no calendar schedule to change, or the application allows only `skip`; nothing was stored |
| 59 | `member_limit`: the member already holds the most installations the node allows; nothing was stored |
| 60 | `no_capacity`: `steward invite` found every slot held or promised; nothing was stored |
| 61 | `self_invitation`: `steward invite` named the steward's own key; nothing was stored |
| 62 | `subject_removed`: `steward invite` named a key whose membership the administrator ended (removed or cancelled); only the administrator can invite it again; nothing was stored |
| 63 | `subject_is_member`: `steward invite` named a key that is a member already; nothing was stored |
| 64 | Invalid command line, or a command that needs `--key-file` without one |
| 65 | `app secret`: a secret was refused, locally or by the node (`secret_undeclared`, `secret_invalid`, `secret_stale`); nothing was stored |
| 66 | `app secret list`: a secret the application requires has no value; the list was printed |
| 67 | `terms_changed`, or the client's own check of the egress terms found them not to be the ones shown; nothing was consented |
| 68 | `app egress`: the member consented to destinations and none is in force now; the list was printed |
| 69 | `vault push`, `vault pull`, `vault sync`, `vault repair`: the command completed, but a conflict was kept (both versions are in the folder and the pod), a file was skipped (a link, a file over the limit, an unreadable file or folder, a name that cannot be synced), a path could not be applied, or `repair` could not rewrite a blob from the folder; the report says which. A second vault command on a folder that one is already running on exits 70, and `status` takes no lock |
| 70 | `vault push`, `vault pull`, `vault sync`, `vault repair`: another vault command is running on the same folder (it holds `.stratum-vault/lock`); nothing was changed, and the command is safe to run again when the other has finished. `vault status` never exits 70 |

`app_forbidden` exits with the status of `forbidden` (12). For `suspended`, `archive_required`, `pod_data_present`, `gate_unavailable`, `pod_unavailable`, `insufficient_storage`, `app_forbidden` and `rate_limited` a `hint:` line says what to do (the `hint` member under `--json`).

## What it guarantees

- **Nothing is signed before setup's checks pass.** Setup confirms the node is unconfigured at revision 0, derives the initial configuration itself from its own copy of the schema, and refuses unless the node's preview matches byte for byte. The claim body must name this key, the node reported by `/readyz`, the challenge it answered, revision 0, and the SHA-256 of exactly the text shown. The client and `stratumd` must therefore be built on the same `stratum-node-config` version.
- **A lost claim response is recoverable.** The signed claim and the token are saved to a `0600` resume file before sending. A rerun resends the identical bytes; the file is deleted after success or any 4xx and kept after a transport failure or 5xx.
- **A member command signs one body and checks the answer against it.** `member remove` refuses, exit 7, an answer that records an archive for a request that waived one or a waiver for a request that required an archive. `member suspend --wait` always reads the current view, and stops with a refusal if the member is no longer suspended or the suspension number differs. Archive directory names from the node are escaped before printing.
- **`profile init` never overwrites without the pod's entity tag.** `--replace` sends `If-Match`; if the card changed meanwhile nothing is written. An existing card or ACL is never replaced by plain `profile init`.
- **Backup facts come from the signed manifest.** The manifest must be a valid NIP-78 event authored by the node, name the node, list exactly the files of its format, and carry the same audit checkpoint the response reports. Formats 1 and 2 list `stratum.db`, `stratum.toml` and `node-key.age`, with `pods.tar.zst.age` last in format 2, which a node with pods writes. Format 3 lists `stratum.db.age`, `stratum.toml.age` and `node-key.age`, then `pods.tar.zst.age` exactly when the manifest carries `pod_archive`. Any other version is refused with exit 7 ("this client reads versions 1, 2 and 3"). A manifest's `keystore_recipients`, the signer recipients the keystore is sealed to, is accepted in any format: `--json` reports the list, and the text output prints only their count ("keystore sealed to N signer recipient(s)"). Only the directory path is the node's unsigned statement.
- **A write to a gate that has just started is retried.** For the first seconds after a gate starts it answers a pod `PUT` or `DELETE` 503 with `Retry-After` and the field `Stratum-Hold: start` (see [the gate](stratum-gate.md)). A 503 without that field, such as a pod server's own, is never retried by this path. The client waits that long, signs a fresh event (never the same one twice) and sends again, at most five times and about ten seconds in all, then reports the error. Commands that already retry a busy gate keep their own three retries. An alpha.21 client shows the error, and the command is run again.
- **Requests go only where they were signed for.** No proxies, no redirects, no compression, and no name lookups except for the host of an `https://` origin reached over TLS. Each request body is serialised once, and those bytes are signed and sent. Every signed request carries a fresh 16-byte random nonce, so no two signings are the same event and no command waits for the clock to reach a new second; a request that must be resent as the same event reuses the header it already has. A signed pod request that the gate refuses with 429 and a `Retry-After` is sent again up to five times, each time with a new signature, waiting at most 30 seconds between attempts; a 429 with no `Retry-After`, and the redemption route's 429, are not retried.
- **A tenant signs nothing for a node it did not mean to join.** `join` checks that the notice names the node the invitation names and the canonical origin, and that its text is exactly the notice this client was built with, before it asks for confirmation. Every pod URL the node reports must be `<origin>/pods/<caller's key>/`.
- **A signed tenant request leaves the machine only inside TLS 1.3 to the origin it was signed for.** Plain HTTP goes to a loopback literal and nowhere else. Over TLS the server's certificate must chain to a trusted root and name the origin's host, and there is no option that turns that check off.
- **`export` follows only what it should.** A listed child is followed only if it resolves onto the canonical origin, obeys the gate's path rules and lies under the container it was listed in; redirects are never followed; the walk stops at 100,000 entries or 64 GiB.
- **Secrets stay off the terminal.** The operator key is never sent, printed or logged. The bootstrap token, once read, is replaced by `<redacted>` in all output in hex and base64 forms, including text a node echoes back. Every `Authorization` value the process signs is redacted too, for the life of the process, and is kept only as digests; an echoed header prints as `Nostr <redacted>`. Text from the node has control characters escaped.
- **Secret files are opened safely.** Key, resume, token and claim-body files are opened once without following symbolic links or blocking on a FIFO, and checked on the open descriptor. The key and resume files must belong to the current user (unless running as root) and allow no group or other access. A new key or resume file is written under a hidden temporary name with mode `0600` and moved into place only when complete, by a move that never replaces an existing file, so an interrupted write leaves nothing under the final name.

## Public origin

A node is served at its canonical name by a tunnel, and tenant commands reach it there over TLS: [contract](../expectations/public-origin.md), [ADR D14](../design/ADR.md).

```sh
export STRATUM_ORIGIN=https://stratum.example
stratum pod ls
```

**What the client does.** With an `https://` origin and no `--connect` it resolves the origin's host, opens TLS to its port (443 unless the origin names one), and sends the same request it would send on loopback: `Host` is the canonical authority and the signature covers `<origin><path>`. `stratum attach` opens its terminal stream the same way, on a second TLS connection.

- **TLS 1.3 only.** The client offers nothing older; a server that has only TLS 1.2 is refused in the handshake. The TLS stack is `rustls` with the `aws-lc-rs` provider, the one the rest of Stratum uses.
- **Certificates are always verified**, against the Mozilla root set compiled into the binary (`webpki-roots`) and the origin's host name. `--ca-file` replaces that root set with the certificates in a PEM file; it is for a private deployment and for tests. Nothing turns verification off.
- **The hybrid key exchange is preferred, not required.** The client offers `X25519MLKEM768` first, as ADR D14 words it. If the server does not offer it, the session uses a classical group the server does offer. TLS 1.3 authenticates that negotiation, so nobody on the network path can cause the fallback; it happens only when the server holding the certificate lacks the group. `--require-hybrid` (or `STRATUM_REQUIRE_HYBRID=true`) makes the client offer the hybrid group alone, so a server without it is refused before any request is sent. A command that succeeds with `--require-hybrid` ran under the hybrid group.
- **A handshake failure** exits 2 with one line naming the origin and the reason, and no request, so no signature, has been sent.
- **`attach` reports a cut stream.** Opening the stream has one 30-second deadline covering the connection, the TLS handshake and the upgrade answer. The session then exits 0 only after the node's WebSocket Close frame or a clean TLS close; a connection dropped without one, or a stream that ends part-way through a frame, exits 2. The ticket the node issues is used only if it is exactly 64 lowercase hex digits; anything else exits 5 and the stream is not opened.

**What the node checks.** Nothing new. The gate builds the URL a signature must cover from `node.canonical_origin` and the request target, and refuses a `Host` that is not the canonical authority. It reads no `Forwarded`, `X-Forwarded-*` or `CF-*` header and passes none to the pod server. That is safe behind a tunnel for the same reason it is safe on loopback: the gate believes only its own configuration and the signature, and a request signed for any other origin is refused whoever delivers it.

### The tunnel, for the operator

- The connector (for Cloudflare Tunnel, `cloudflared`) runs on the node's host and makes outbound connections only. The node opens no inbound port: the gate and the administrative API stay bound to loopback.
- Point the tunnel's public hostname at the gate's loopback listener, `http://127.0.0.1:7461` by default. Not at the administrative API on 7460: that API accepts only a loopback `Host` and is not meant to be reached from outside.
- Leave the `Host` header alone. The gate needs the public name in `Host`; do not set an origin host-header override in the tunnel's configuration.
- At the edge, set the minimum TLS version to 1.3. The hybrid key exchange is the edge's to offer; check it with `--require-hybrid`.
- `node.canonical_origin` must be the public name exactly, `https://stratum.example`, as set in [quick start step 6](../quick-start.md).
- To stop every remotely authenticated action, disable the tunnel. Commands run on the host with `--connect 127.0.0.1:7461` keep working.

The checks to run once the tunnel is up are the host cases PO21 to PO27 in the [contract](../expectations/public-origin.md). All have passed on a host (PO24 later, at `0.1.0-alpha.17`): [record](../evidence/public-origin/host-run.md).

## Guided setup

`guide` lets a model in the operator's own harness propose configuration while the client keeps the checking and the applying: [guide for operators](../guided-setup.md), [contract](../expectations/guided-setup.md). The client starts no model and reaches nothing but the node. A plan may change only `node.name`, `membership.*` but `membership.stewards`, `limits.*` but the two `limits.egress_bytes_*` limits, `runner.max_concurrent_jobs` and `runner.max_concurrent_jobs_per_tenant` (22 fields; `stratum guide describe` marks them `guided: true`), and no string value may hold a control, format or separator character; the origin, browser origins, stewards, listen address, directories, backup recipients, secret references, federation egress and the `egress.*` fields are reserved for `config apply --set`. Run against a live node, the refusals and the digest rule included ([host run](../evidence/guided-setup/host-run.md)).

## What it deliberately does not do

- **It cannot prove it is talking to the real node on the administrative API.** That API has no TLS and `/readyz` is unsigned. `--expect-node` stops a wrong URL or a responder that does not know the node's DID, but not an impostor that has learned it. Without `--expect-node`, setup sends the bootstrap token to whatever answers on the loopback port.
- **Offline signing cannot check the configuration.** `sign-challenge` checks claimant, node and expiry, but signs the configuration hash and base revision as the file states them. Use `setup` when the node is reachable.
- **It does not check backup files.** It verifies the manifest, not the files in the backup directory; `stratumd restore` checks those.
- **It does not check an archive's files.** `member archive` reports the node's counts and the manifest reference; `stratumd verify-archive` checks the archive.
- **It does not delete pod data.** `member remove` frees the slot and makes the pod unreachable; purging is `stratumd purge`, offline, after the grace.
- **It does not restore, verify a restore or verify the audit chain.** Those are `stratumd` commands that work on the state directory.
- **Administrator commands do not talk to anything but loopback.** The administrative API is not served through the public origin; reach it on the node's host or through an SSH port forward. The client does not run on non-Unix systems.
- **It does not pin the origin's certificate**, and it does not say which key exchange group a session used; `--require-hybrid` is how to be sure.
- **An export is not a snapshot.** Entries that change or vanish during the walk are reported, not prevented.
- **An export's two files are not placed atomically.** The archive is placed first and the manifest last, so a manifest always describes the archive beside it, but a failure between the two leaves an archive with no manifest. Concurrent forced exports to one name are not coordinated.

## Step 3b-2 additions

Step 3b-2 shipped in alpha.4. The [two-daemon trial](../evidence/step-3/step-3b2-host-trial.md) records the host checks. The node image installs the published client at a pinned version (`STRATUM_VERSION`, checked against a committed checksum), so these commands are in the image only if that version carries them.

**Administrator commands** (loopback API): `stratum application add <manifest>` (at most 256 KiB, checked locally against the widest ceilings the schema allows, then approved by the node, which checks it against its own; an answer naming another image is refused), `application list`, `application withdraw <id>`, `application approve <id>` (re-approve a withdrawn one), `application disable <id>` (asks for confirmation; final), and `stratum installations` (every installation).

**Member commands** (through the gate, `--origin` and `--connect`): `stratum app catalogue`, `app install <application> [--schedule <secs>] [--workspace none] [--operation-id <id>]`, `app list`, `app show <id>`, `app jobs <id>`, `app run <id> --period <n>`, `app withdraw <id>`, `app cleanup <id>`, `app resume <id>`.

`app install` re-renders the offered grant from the manifest and compares it with the node's byte for byte, refuses an offered key equal to the member's own, plans each container's ACL in manifest order and prints a preview (installation, owner, application, image, key, schedule, workspace, grant hash, the ACL diffs). After confirmation it writes each ACL conditionally on the ETag it read (retrying a lost race up to five times), reads it back and compares statements, then sends consent with the grant hash and `read_back: true`. A refused consent removes what was written and exits 42; a lost answer leaves the ACLs and says how to check. `app withdraw` withdraws, then removes this installation's rule from each container and reports each clean-up; anything left pending exits 43.

**Restricted WAC.** The client evaluates only `acl:Authorization` statements with `acl:agent` (an IRI), `acl:agentClass foaf:Agent`, `acl:accessTo` and `acl:default` within the same pod and origin, and the modes Read, Write, Append and Control; anything else is refused with exit 44 rather than guessed at. It copies every inherited rule whose `acl:default` covers the container, never gives the application `Control`, and never gives everyone `Control`. `oxttl` is now a normal dependency, used for this parsing only.

Known limits: the exit-code documentation gives `invalid` as HTTP 422, while an invalid manifest is 400; twelve job-only codes have no exit of their own and exit 21.

## Step 4f additions: calendar schedules (slice 1)

Contract: [Step 4f, slice 1](../expectations/step-4f.md), SJ31 to SJ33. Guide: [scheduled jobs](../scheduled-jobs.md). Tests: `cargo test -p stratum-node-cli --test schedule`.

| Command | What it does |
|---|---|
| `app install <application> [--schedule <secs> \| --calendar "<cron>"] [--missed run-latest\|skip] …` | `--calendar` is parsed by `stratum-node-core`'s parser as the command line is read: a schedule the node would refuse for its form is exit 64 and nothing is sent. The preview adds the schedule, its next three runs in UTC, the missed-run rule and `SCHEDULE_STATEMENT`. The policy is always written into the request: the one asked for, or `skip` where the manifest allows nothing else, or `run_latest`. `--schedule` with `--calendar`, and `--missed` without `--calendar`, are exit 64. |
| `app schedule <installation> show` | The schedule, the missed-run rule, paused or not, the revision and the next three runs. |
| `app schedule <installation> set --calendar "<cron>" [--missed …] [--operation-id ID] [-y]`, `… pause`, `… resume` | Sends `POST /api/v1/installations/<id>/schedule`, addressed to the node its admission notice names. Asks first. Refuses an answer that is not the schedule asked for. |
| `app run <installation> [--period <n>]` | `--period` is optional; without it the node takes the current minute of a calendar installation. |

`app show` and `app list` show a calendar schedule's text, zone, policy and pause; `app jobs` shows each job's scheduled time. Exit codes: 58 (`schedule_too_frequent`, `schedule_fixed`) and 59 (`member_limit`). On the command line the policy is `run-latest`; on the wire it is `run_latest`.

Library surface: `InstallOptions` gains `calendar` and `missed` (source-breaking for a struct literal); `Session::app_run` takes `Option<u64>`; new `Session::app_schedule_show`, `Session::app_schedule_change`, `ScheduleCommand`, `ScheduleOptions`, `SCHEDULE_STATEMENT`, `exit::SCHEDULE_REFUSED`, `exit::MEMBER_LIMIT`.

Known limits: the next runs are computed from this machine's clock, not the node's. The client does not pre-check a schedule against the manifest's floor; the node refuses it (exit 58).

## Forum tier additions (S2: steward invitations)

Contract: [forum tier](../expectations/forum-tier.md), FT45.

- **`stratum steward invite <did> --origin …`** signs with the global `--key-file` (the contract's `--key` names the same thing; the client has one key option for every command). It reads `GET /api/v1/admission/notice` unsigned for the node's DID and refuses an origin other than the one asked for, or a DID other than `--expect-node`, before anything is signed; then one signed `POST /api/v1/steward/invitations`. It checks that the answer names the subject, node and origin asked for and that `join_url` is `<origin>/#/join/<invitation>`. The key and the `Authorization` value are never printed.
- **Exit codes 60 to 63**, new and stable: `no_capacity` 60, `self_invitation` 61, `subject_removed` 62, `subject_is_member` 63. The other refusals keep their codes: `forbidden` 12, `invitations_disabled` 25, `workspace_present` 47, `bad_request` 10, `unauthorized` 11, `too_many_requests` 27.
- **Guided setup** reserves `node.browser_origins` and `membership.stewards` and guides `membership.steward_invitation_ttl_secs`.
- Library surface: `Session::steward_invite`, `StewardInviteOptions`, `STEWARD_INVITATIONS`, `MAX_STEWARD_INVITATION_LIFETIME`, `exit::NO_CAPACITY`, `exit::SELF_INVITATION`, `exit::SUBJECT_REMOVED`, `exit::SUBJECT_IS_MEMBER`.

## Step 4f additions: secrets (slice 2)

Contract: [Step 4f, slice 2](../expectations/step-4f.md#step-4f-slice-2-secrets-held-by-the-signer-released-per-lease), SJ67. Guide: [scheduled jobs](../scheduled-jobs.md#secrets). Tests: `cargo test -p stratum-node-cli --test installation_secrets`.

- `stratum app secret list <installation>`, `set <installation> <name> --node <DID> [--file PATH]` (standard input without it), `delete <installation> <name>`. The value is read from a file or standard input exactly as it is (1 to 4,096 bytes), **never from an argument**, encrypted on this machine with `age` (`age::pq`, the one new dependency, the workspace's pin) to the recipient the node states, **after** the node key's signature over that recipient verifies against the node DID the member names with `--node <DID>` (environment `STRATUM_NODE`, **required** for `set`, as `join --node` is; nothing is saved) and is within 300 seconds of the client's clock, and after the node answering has reported that DID in its notice; a failure is exit 65 and nothing is sent. `set` prints `SECRET_STATEMENT` (the operator can read every secret; an application can send it anywhere) on standard error and asks unless `--yes`. A retry is a new request, because `age` makes a different file each time.
- Exit codes 65 (`secret_refused`: the local checks and `secret_undeclared`, `secret_invalid`, `secret_stale`) and 66 (`app secret list` when a required secret has no value). The design had 60 and 61; the forum tier took 60 to 63.

## Step 5b additions: vault sync

`stratum vault push|pull|sync|status|repair <dir>` ([contract](../expectations/step-5.md#5b-vault-sync), VS1 to VS39; [member guide](../vault-sync.md)). Client only: signed with the member's own key file through the gate, with no change to the node, the gate or `stratum-node-core`. Public items: `VaultOptions`, `DEFAULT_VAULT_NAME`, `Session::vault_push`, `vault_pull`, `vault_sync`, `vault_status`, `vault_repair`, the exit codes `exit::VAULT_ATTENTION` (69) and `exit::VAULT_BUSY` (70), and `CliError::VaultBusy` (a new variant of a `#[non_exhaustive]` enum).

**Layout.** `/pods/<pk>/vault/<name>/manifest.json` (mutable) and `/pods/<pk>/vault/<name>/blobs/<sha256 hex>` (immutable, created with `If-None-Match: *`). A real file name never becomes a pod name; it is carried in the manifest. Blob names are the SHA-256 of the content, so the pod copy is not browsable by note name without the manifest, and anyone allowed to list the container can confirm that a known file is present. Sharing one note by ACL is not designed.

**The manifest format** (`format` `stratum-vault-manifest/1`; 5c reads it). One JSON object, serialised compactly with files in path order, at most 8 MiB:

```json
{
  "format": "stratum-vault-manifest/1",
  "vault": "main",
  "revision": 7,
  "files": [
    {"path": "Daily/2026-12-14 Café.md", "pod": "<64 hex>", "size": 812, "sha256": "<64 hex>"}
  ]
}
```

`revision` counts from 1 and goes up by one for each push that changes anything. `path` is vault-relative, `/`-separated UTF-8, with no empty, `.` or `..` segment, no backslash, no control character, no drive letter and no leading `/`, and not under `.stratum-vault/`, `.git/` or `.trash/`. A path under `.obsidian/` is acceptable whatever a device's own setting is: a device that does not sync that folder ignores such entries when it pulls and carries them forward unchanged when it pushes (VS32). `pod` must equal `sha256`, 64 lower-case hex digits. No two paths are equal or differ only by ASCII case, and no path is also a folder of another. Unknown fields and unknown `format` values are refused. A reader refuses the whole document if any entry fails.

**Order and conditions.** A push writes each missing blob with `If-None-Match: *` (a 412 means it is there), then the manifest with `If-None-Match: *` (first revision) or `If-Match: <tag read>`; then deletes, each with `If-Match` of a tag just read by `HEAD`, the blobs the previous manifest named and the new one does not. The deletes are recorded in the state file before the manifest write, and before any delete (fresh or resumed) the manifest is read again, before EACH delete, and every blob it names is dropped from the list (the window left is two request gaps, about a quarter of a second; `vault repair` is the remedy). A manifest write whose outcome is not known is never sent again: writes go through a client that does not resend after a 503, and the manifest is read back and compared with the bytes sent (VS30). After the manifest write, every blob the push relied on as already present (found there with a 412, or reused from the previous manifest) is checked with `HEAD` and written again if missing; the list is in the state file before the manifest is written, so a push cut off before the check is finished by the next one. `vault repair` does the same check for every blob the current manifest names, and writes missing ones from the folder's files (it looks for missing blobs, not altered ones).

**Three-way comparison.** For each path: the base (the digest in `state.json`), the folder's digest, and the manifest's. Equal folder and manifest: nothing to do. Manifest equal to base: a push's business. Folder equal to base: the pod's change is applied (written or deleted). Otherwise both changed: two files, the pod's copy keeps the name and the folder's bytes go to `<stem>.conflict-<8 hex>.<ext>` (hard-linked into place, so an existing file is never replaced); an edit against a delete keeps the edit.

**State file** `<dir>/.stratum-vault/state.json` (`stratum-vault-state/1`, mode 0600, replaced by rename): the member's public key, the origin, the vault name, whether `.obsidian/` is synced, the revision and entity tag last synced, the base digest and size of each file, the paths held back (each with its reason), the blobs still to delete and the blobs relied on and still to be checked. A folder whose state names another key, origin or vault is refused.

**What it never does.** It never follows a symbolic link (the walk uses `symlink_metadata`; a pull refuses a link on the path it would write), never writes a pod resource unconditionally, never writes outside the folder, never uploads the state folder, and never reads a file over 50 MiB. It sends at most 8 requests a second. `push`, `pull`, `sync` and `repair` hold an exclusive lock on `.stratum-vault/lock` for the whole command (a second one exits 7); `status` takes none. A folder the walk cannot see into, or a link in its place, hides every file under it (VS29).

**Limits.** An 8 MiB manifest (about 38,000 files with 45-byte paths; an entry costs about 175 bytes plus the path); a file over 50 MiB, or over the node's own write limit (default 16 MiB), is skipped and named. Unicode normalisation is not handled (two normal forms of one name are two files); case folding is ASCII only.

## `stratum connect` (guided deployment, slice G3b)

The operator's half of the split claim, in `connect.rs` (the flow), `ssh.rs` (the way to the exchange directory and the forward) and `unix.rs` (a `ureq` connector for a Unix socket). The command's guide is in the [README](../../crates/stratum-node-cli/README.md#stratum-connect); this section records what the code does and what it does not. **None of it has been run over a real `ssh` or on a host.**

**Public items added:** `ConnectOptions`, `ConnectVia`, and on `Session`: `connect_exchange` (the claim exchange alone: clock, challenge, checks, display, sign, write, wait for `result.json`), `connect` (the whole flow), `connect_prepare`. Everything else is crate-private. The exchange formats and the one hash derivation are `stratum_node_config::exchange`, shared with the host half; nothing was added there.

**The exchange directory is hostile from this side too.** Over `ssh`, one remote shell command per operation, with the path checked against `[A-Za-z0-9._/-]` (absolute, no `.` or `..` or empty component, last component a `[a-z0-9-]{1,32}` instance name) and single-quoted. A read refuses a link or a non-regular file remotely, takes at most the bound plus one byte (`head -c`), and the client reads at most that much of `ssh`'s output again and kills a command that passes it. A remote command is given 60 seconds in all, with `ConnectTimeout=15` and `ServerAliveInterval=5` and `ServerAliveCountMax=3`; a login that cannot read or write the directory fails with a remedy. The destination may not begin with a dash and uses a narrow alphabet, and goes after `--`. The signed value travels on standard input, never in an argument list. `--local` opens the file with `O_NOFOLLOW` and checks it is regular. What a remote test cannot do is `O_NOFOLLOW`: a link swapped in between the test and the read needs the login's own account or root, which the host's own checks already trust.

**Before signing, in this order:** clock within 30 seconds; the node at the end of the forward is `--expect-node`; `challenge.json` of version 1, no unknown member, within 64 KiB; it names `--expect-node`, this key as claimant, `--admin-port`, `POST http://127.0.0.1:<admin-port>/api/v1/bootstrap/claim`, the instance of the directory, base revision 0, and the nonce and expiry of its own claim body; `claim_check_at` (expiry, node, claimant, base revision, valid change list, hash equal to this client's derivation); the display; the question, or `--expect-config-sha256` equal to the hash. The signature is made after the question, not before, so the 60 second window starts then.

**The forward.** `ssh -N -o ExitOnForwardFailure=yes -o StreamLocalBindMask=0177 -o StreamLocalBindUnlink=yes -L <dir>/admin.sock:127.0.0.1:<admin-port> -- <destination>`, where `<dir>` is made for the run with mode 0700 and a random name under `$XDG_RUNTIME_DIR` (else `$TMPDIR`, else `/tmp`) and checked (a directory, owned by this user, mode 0700). The client waits up to 25 seconds for a socket that this user owns. The `ssh` child is killed and the directory removed when the command ends. Requests go through a `ureq` connector that ignores the resolved address and dials the socket; the URL and the `Host` stay `http://127.0.0.1:<admin-port>`, so the signed URL is the host's own admin URL. A TCP fallback for a host that refuses stream-local forwarding is not built.

**The remote shell.** The login's shell may not be POSIX (fish, csh): every remote command is the one word `sh -c '<script>'`, and a script holds no single quote and no backslash. The stand-in `ssh` of the tests refuses anything else with status 127. The directory is tested first (`-d`, `-r`, `-x`, and `-w` to write) with its own exit status, so a login that is not the `sudo` user is told so rather than that the file is missing.

**A claimed node.** `/readyz` is `ready` or past revision 0, never merely "not `unconfigured`" (an unclaimed node whose signer has not answered is `degraded` at revision 0). The proof that this key is the administrator is one signed `GET /api/v1/config`. `result.json` is written into a directory the login can write, so it is used only to name the other administrator in a refusal.

**Safer readings of the contract, recorded.** `--yes` does not sign without `--expect-config-sha256`. There is no `--ssh-option`. `--prepare` makes the operator key, not the age identity. The member's forward is printed as a hint because the client cannot tell from here whether the node has a public name. The tunnel is a Unix socket only. GD49 prints no TUI command while there is no TUI.

**Tests.** `crates/stratum-deploy/tests/connect.rs` runs the real host half (`stratum-deploy`'s claim phase with its fake host seams and a node that is the real store behind a fake) against `Session::connect_exchange`, through a stand-in `ssh` script that drops the options and the destination and runs the remote command with the local shell; `stratum-node-cli` is a development dependency of `stratum-deploy` and nothing else. `crates/stratum-node-cli/tests/connect.rs` runs the binary through a stand-in `ssh` that, for `-L`, relays a Unix socket to the fake node's TCP port (it needs `python3`), covering the forward, the claimed-node paths, the invitation and the last screen. Unit tests in `ssh.rs` cover quoting and the destination and exchange checks.

## Client library split (guided deployment, slice G1)

A terminal UI that lives in this crate cannot reuse a command that prints as it goes. Slice G1 separates "ask the node and return typed data" from "write it as text or JSON", with no change to what any command writes (TU6, TU7 in the [guided deployment contract](../expectations/guided-deployment.md)).

**Views.** For the status, member list, member show, invitation list, backup list (with whether each signed manifest verifies), federation peer list, workspace slot list and audit checkpoint, one function on `Session` reads the node and returns a typed value with the node's raw JSON (`views.rs`), and one pure function turns the value into the lines the command prints. The command is the first followed by `Session::emit` of the second. The raw JSON travels with the value because `--json` prints what the node answered; encoding the typed value again would reorder keys and drop members the client does not name. These are `pub(crate)`: the terminal UI will live in this crate, and nothing about them is published.

**Confirmation texts.** The question each operation asks before it changes anything is a pure function of the operation's data (`questions.rs`; `release_question` in `workspace.rs` already was). The command line asks it on the terminal and a later TUI dialogue shows the same words. Covered: member suspend, resume, archive, remove (with and without the waiver), repair and cancel, backup delete, restore-hold release, peer add, peer withdraw, federation send, workspace wipe, release and reinstate. The notices an operation prints outside its question are shared the same way: the waiver notice and the grants notice of `remove`, and the quarantined-slot note shown before a quarantined wipe. Invitation create, invitation revoke and backup make ask no question on the command line, so they have no text to share.

**What is not split.** The execution of an operation (the signed request, the operation ID note, the check of the node's answer, the wait for enforcement) is still inside its command, which returns an exit code and prints. Moving each into a function that returns an outcome needs a confirmation trait, so that the CLI answers on its terminal and a TUI answers from its dialogue, and that is not mechanical. `config schema`, `config show`, `config preview`, `config apply` and every tenant command are unchanged.

**Claim helpers (public).** Two additions for a claim split between the machine that reaches the node and the machine that holds the operator key:

- `claim_check(claim_body, expected_node, claimant, changes)` and `claim_check_at(..., now)` re-derive the initial configuration from the change list with this client's own seed, as `setup` does, and compare the claim body's `config_sha256` with it. They also check expiry, node and claimant through `ClaimBody::check`, that the base revision is the seed revision, and that the change list gives a valid configuration. A refusal is a `ClaimRefusal` (`NotAClaimBody`, `Expired`, `WrongNode`, `WrongClaimant`, `BaseRevision`, `InvalidChanges`, `ConfigHashDiffers`, `ClockUnavailable`), which converts to `CliError::Refused`. On success they return a `CheckedClaim`, whose fields are private: only these two functions make one, and `claim_sign` takes nothing else, so an unchecked body cannot be signed. It gives the body, the derived text and diff (raw, host-derived data), `display_lines` (the same text with escape sequences and bidirectional controls written as escapes) and whether the body text ended in whitespace. Text the host controls that appears in a refusal is sanitised the same way. `sign-challenge` does not do this check, because it has no change list; `setup` still does its own, with its own refusal texts.
- `Session::claim_sign(url, &CheckedClaim)` signs `POST <url>` over the body's bytes and returns the `Authorization` value. It signs the URL it is given, not the session's. It refuses any URL that is not a canonical loopback `http://` URL ending in `/api/v1/bootstrap/claim`, and a claim that names another claimant, so it cannot sign another route.

Nothing here is a new wire format, token format or envelope: the body is `ClaimBody`, the signature is the NIP-98 request signature every command makes, and the checks are `ClaimBody::check` and the existing preview derivation. `claim_challenge` and `claim_submit`, the confirmation trait and a Unix-socket connector are not part of this slice.

**How it is checked.** `tests/render_golden.rs` pins the full stdout and stderr, in text and in `--json`, of the eight read-only commands for fixed node responses that include escape sequences and bidirectional overrides; the expected files in `tests/golden/` were recorded before the split. The rest of the existing suite is unchanged. The goldens also cover a 401, a server error, a garbled body, a contract failure, a missing key file and hostile text in `member show`; those were recorded at the commit before the split. A raw bidirectional control is written `<U+202E>` in a golden file, a marker `sanitize` never produces, and a test shows that a raw control does not match the escaped form. `tui_map.rs` lists each planned TUI action with its library function, and fails when a view's command stops passing its line builder to `emit`, when an operation stops making its question or its notices through the shared function inside its own function, or when the operations that TU40 and TU41 list differ from the map.
