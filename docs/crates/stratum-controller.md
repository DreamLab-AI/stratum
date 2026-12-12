# stratum-controller

The node controller and its binary, `stratumd`. Unpublished (`publish = false`): it depends on the internal store and signer crates, so it is built from this repository, never installed from crates.io.

Diagrams: [the controller](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/node-03-controller.md) · [the work engine, proxy view and enforcement](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/node-09-work-engine.md) · [Step 3b-2 end to end](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-07-step3b2-system.md) · [bootstrap claim end to end](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-01-bootstrap-claim.md) · [backup and restore end to end](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-02-backup-restore.md) · [container deployment](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/deploy-01-container-deployment.md) · [Step 2 end to end](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-03-step2-system.md) · [member lifecycle](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-04-member-lifecycle.md) · [key custody](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-05-key-custody.md) · [Step 3 system](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-06-step3-system.md)

## What it is for

`stratumd` is the program that runs the node. It owns the state directory, serves a loopback-only HTTP API and setup page, and carries out the offline operations that act on the state volume directly rather than through the API: restore, verify-restore, purge, verify-archive and audit verification.

Run with pods, it also owns membership: it serves the tenant admission routes and the member directory to `stratum-gate` over two Unix sockets, holds the pod admin key, provisions each new member's pod by calling the pod server's one admin route, and includes the pod data in backups. It suspends, resumes, archives and removes members, tracks whether a suspension is enforced at the gate, serves one gate at a time, and measures each pod against the quota. Without the pod flags it behaves exactly as in Step 1.

It holds no private key. `stratum-signer` runs as its own process and holds the node key and every application key; the controller calls its administration socket to sign backup and archive manifests, to obtain the encrypted keystore export for a backup, to enable, disable and destroy application keys, and to reopen signing windows after a signer restart. It reconciles the signer's keys with the store at start and whenever the signer's boot identifier changes. A key sync worker retries a reconcile that failed, or one that a suspend, resume or remove could not finish at the signer, until every undestroyed key is confirmed at its revision and the bridge is reconciled for the signer's current boot. It waits between failed attempts from 1 s, doubling up to 30 s, and logs each failure. While a reconcile has failed, `signer` stays among the `/readyz` reasons for `degraded`. When a reconcile changes the directory's application keys it announces a new directory revision. Its `key.destroyed` records after a removal name the removal's operation; a destruction finished later by a reconcile names none.

It composes four libraries and adds no protocol of its own:

| Library | What the controller uses it for |
|---|---|
| `stratum-node-core` | Verifying signed requests, building and checking the bootstrap claim body, DIDs and identifiers |
| `stratum-node-config` | The schema, change preview, validation, apply classes and the public-config hash |
| `stratum-store` | The SQLite database: configuration revisions, administrator binding, challenges, replay table, audit chain, snapshots, invitations, members, application key records, archives and purges |
| `stratum-signer` | The client of its administration socket and the verifiers and importers it exports: node signatures, the encrypted keystore export, restore challenges, application key operations; the pod archive is encrypted to the backup recipients here |

## State directory

| File | Content |
|---|---|
| `stratum.db` | The store. The only source of truth for configuration and bindings. |
| `bootstrap-token` | Present only while the node is unclaimed: 64 lowercase hex characters and a newline, mode `0600`. Never served over HTTP. |
| `stratum.toml` | A copy of the current configuration revision for people to read. Never read back as state. |

The state directory holds no key. Key material found at its top level refuses the start: the version 1 keystore `node-key` or a `.node-key.tmp-*` temporary, until `stratum-signer keymove` has moved it into the signer's keys directory, and also any name beginning `node-key` or `.node-key`, any name beginning with 64 lower-case hex digits, and any regular file whose content begins with a keystore header, which the operator moves out. Other names the controller does not write are logged as a warning. While a backup runs, its plaintext store snapshot is staged in the state directory beside the live database, under a `.backup-snapshot-` name, and removed once encrypted, so the state volume needs room for one more copy of the store. A crash can leave one, which the next start removes. The state directory must be a real directory owned by the running user and closed to group and other writers, and must not itself be a mount point, because restore installs it by renaming a sibling into place.

`serve`, `restore` and `purge` each take an exclusive lock on a file `.<state directory name>.lock` in the directory's parent, so none runs beside another on the same state. The lock file is never removed and is released when its holder exits.

## Run and control directories (with pods)

| File | Content |
|---|---|
| `<run-dir>/tenant.sock` | Mode `0600`. The four admission routes and the member routes (installations, sessions, memory grants). |
| `<run-dir>/gate.sock` | Mode `0600`. Only `GET /internal/v1/directory`; `HEAD` on it is 405, every other request 404. |
| `<control-dir>/admin-key` | The pod admin key: 32 random bytes as hex, mode `0600`, created only if absent, never rewritten, logged, served or backed up. |
| `<control-dir>/canonical-origin` | The canonical origin and a newline, rewritten atomically at start and after each commit that sets one. |

Backups and member archives are written under the configured backup directory as `backup-<time>-<hex>` and `archive-<time>-<hex>`. A backup is format 3: `stratum.db.age` and `stratum.toml.age`, the store snapshot and the head configuration `age`-encrypted to the backup recipients; `node-key.age`, the signer's export to its own recipients; `manifest.json`; and, on a node with pods, `pods.tar.zst.age`. The signed manifest lists those files in that order, carries `pod_archive` exactly when the pod archive is present, and names in `keystore_recipients` the recipients the keystore export is sealed to. Restore still reads formats 1 and 2, whose store and configuration are plaintext.

A control directory inside the pod data or backup directory refuses the start. A socket is bound under a temporary name, set to `0600` and renamed into place; only a stale socket at its name is replaced.

## Commands

| Command | Flags | What it does |
|---|---|---|
| `stratumd serve` | `--state-dir <dir>` (required); `--signer-admin-socket <path>` (default `/run/signer-admin/signer-admin.sock`); `--listen <addr>` (optional override); `--bind-private-network` (requires `--listen`); `--run-dir`, `--control-dir`, `--pod-upstream <host:port>`, `--pod-data-dir` (all four or none, to run with pods) | Takes the state directory lock, boots the state directory against the signer and serves the API. A first start, before the store names the node, refuses while the signer cannot be reached; once the store names the node it starts without the signer, reports `degraded` with `signer.reachable` false, and the key sync worker reconciles when the signer answers. A different node key at the signer still refuses the start, as does key material in the state directory. Prints `listening on http://<addr> node <did>` once bound, so the operator can pin the node DID with `stratum setup --expect-node`. Stops cleanly on Ctrl-C or SIGTERM. |
| `stratumd restore` | `--from <backup dir>`, `--state-dir <dir>` (absent or empty), `--keys-dir <dir>` (the signer's keys directory, empty), `--identity-file <file>` (required: a `0600` file holding the post-quantum `age` identity of the backup recipients, which decrypts the store, the configuration and the pod archive), `--signer-identity-file <file>` (required, even when it is the same file: the identity of the signer's export recipients, which decrypts the keystore; without it the command is a usage error and nothing is written), `--expect-node-did <did>`, `--pod-data-dir <dir>` (empty; required for a backup with pods) | Run with the node, signer, gate and pod server stopped; it takes the state directory lock. Validates the store, the keystore export and the pod archive completely in staging, checks that the exported keys match the store's, and installs them only if every check passes, with every application key restored disabled and each key's `key.disabled` record naming the restore's own identifier, the ID of the manifest event; a failure after the first pod entry is installed removes the installed entries again. A pod data destination that is a symbolic link is refused before anything is listed or removed through it. A backup without a pod archive restores only if its store holds no members. Prints the restored node DID, the backup checkpoint and the new checkpoint. |
| `stratumd verify-restore` | `--state-dir <dir>`, `--signer-admin-socket <path>`, `--expect-node-did <did>`, `--backup <backup dir>`, `--pod-data-dir <dir>` (optional) | Proves the restored signer signs a fresh challenge for the expected DID, that it holds exactly the store's application keys and that the restored audit chain extends the backup's checkpoint; with pods, that every `provisioned`, `active` or `suspended` member has its pod directory and root ACL. It prints every member with state and generation and every restored key with its state, including keys the store records as destroyed, so an installation whose key was destroyed is still listed and counted. Without `--pod-data-dir` it refuses when the backup has a pod archive or the store has such a member. |
| `stratumd purge` | `--state-dir <dir>`, `--pod-data-dir <dir>` (read-write), `--member <did>` | Offline, with the node, gate and pod server stopped; it takes the state directory lock. Refuses unless the member is `removed` or `cancelled`, its `purge_not_before` has passed and the clock is not behind the last audit entry. Prints what it rests on (the archive reference, the waiver or the cancellation), records `purge.begun`, deletes exactly that key's pod data without following links or crossing mounts, and records `purge.done`. An interrupted run is finished by running it again. Needs a kernel that reports mount IDs (Linux 5.8 or later). Backups and archives keep their copies. |
| `stratumd verify-archive` | `--archive <dir>`, `--identity-file <file>`, `--expect-node-did <did>`, `--member <did>` (optional) | Checks an administrator's archive without writing to disk: exactly `pod.tar.zst.age` and `manifest.json`, the signer, the hash and size, one complete authenticated stream, the extraction limits and the entry and byte counts. |
| `stratumd audit verify` | `--state-dir <dir>`, `--checkpoint <seq>:<hex>` (optional) | Verifies the audit chain, and that it extends a checkpoint the operator kept. Prints the current checkpoint. |

Exit status: 0 on success; 1 when a command refuses or fails (for `restore`, the destination is then untouched); 2 for a usage error; 3 from `restore` only, when the restored directory was installed but the final directory sync failed ("installed, durability not confirmed"; run `sync`, then `verify-restore`).

`--listen` must be a loopback address unless `--bind-private-network` is given. That flag exists for containers, where a published port reaches the container's own interface; it states that the network namespace is private and the port is published on the host's loopback address only. It relaxes nothing else. The `listen.address` field in the configuration is always loopback-only.

If the environment variable `STRATUM_IMAGE_DIGESTS` holds a JSON object of image name to digest, `/readyz` reports it; otherwise it reports `null`. A malformed value refuses the start. `/readyz` also reports `build`, the crate version and the lock-file SHA-256 supplied at build time, `signer` (whether the signer is reachable, and its boot identifier), and `pod`: `null` without pods, otherwise whether the pod server is reachable, its version, whether it reports open registration, and the pod volume's free space. Open registration, a reachable pod server whose version is not the pinned one, an unreachable signer or a key reconcile that is not clean makes the node `degraded`; an unreachable pod server does not.

## HTTP routes

All under the loopback policy below. Request and response shapes are in the contracts, `docs/expectations/step-1.md` and `docs/expectations/step-2.md`.

| Route | Who may call it |
|---|---|
| `GET /healthz`, `GET /readyz` | anyone on loopback |
| `GET /setup`, `GET /setup/setup.js`, `GET /setup/setup.css` | anyone on loopback |
| `GET /api/v1/config/schema` | anyone on loopback |
| `POST /api/v1/config/preview` | anyone until the node is claimed, then the administrator |
| `POST /api/v1/bootstrap/challenge` | anyone until claimed; afterwards 401 or 403 to others and 409 to the administrator |
| `POST /api/v1/bootstrap/claim` | a request signed by the claimant, with the bootstrap token in `Stratum-Bootstrap-Token` |
| `GET /api/v1/config`, `POST /api/v1/config/apply` | the administrator |
| `GET /api/v1/audit/checkpoint`, `POST /api/v1/backup` | the administrator |
| `POST /api/v1/invitations`, `GET /api/v1/invitations`, `POST /api/v1/invitations/{invitation}/revoke` | the administrator |
| `GET /api/v1/members`, `POST /api/v1/members/{pk}/repair`, `POST /api/v1/members/{pk}/cancel` | the administrator; repair and cancel wait for the writer lock; repair refuses a `suspended` or `removed` member |
| `GET /api/v1/members/{pk}` | the administrator; one member as it is now, with current enforcement, never stored |
| `POST /api/v1/members/{pk}/suspend`, `.../resume`, `.../remove` | the administrator; need a node with pods; each carries an operation ID bound to the member and its generation |
| `POST /api/v1/members/{pk}/archive` | the administrator; only for a `suspended` member whose suspension is `enforced`; 409 while a backup or another archive runs |

On `tenant.sock`, reached only through the gate: `GET /api/v1/admission/notice` (no signature), `POST /api/v1/admission/redeem` (the invited identity), `GET /api/v1/admission/operation` (a member), `POST /api/v1/admission/confirm` (a `provisioned` or `active` member). Signed URLs are verified against the canonical origin, whatever `Host` says; while no origin is configured every route answers 503 `pod_unavailable`. On `gate.sock`: the directory long poll, with a random epoch per start, an in-memory revision, a 300 s lease and the gate's `drained` and `tainted` reports. It lists `provisioned`, `active` and `suspended` members with `over_quota`, and the enabled application keys. The node serves one gate, tracked by boot identifier: a new identifier takes over at once and a replaced one is refused 409. `redeem` and `confirm` refuse a suspended signer with 403 `suspended`, and an invitation or redemption for a `removed` or `cancelled` key is 409 `pod_data_present` while any of its pod data is on disk. Forum tier: `POST /api/v1/steward/invitations`, signed by a key in `membership.stewards` (see below).

Any other path, or a known path with the wrong method, is 404.

### Routes not listed above

These routes are in the code and were missing from this page. Each is signed as the table above says for its socket; the CLI command that calls it is named where there is one.

| Route | Socket and signer | What it does |
|---|---|---|
| `GET /favicon.ico` | loopback, anyone | An empty 204, so a browser's unprompted request is not a console error. There is no icon. |
| `POST /api/v1/federation/peers`, `GET /api/v1/federation/peers` | loopback, the administrator | Introduce a trusted peer node (the body names this node, the peer, a `wss://` relay URL, the direction, the allowed kinds and an operation ID) and list the peers. `stratum federation peer add` and `peer list`. |
| `POST /api/v1/federation/peers/{peer}/withdraw` | loopback, the administrator | Withdraws a peer; `{peer}` is its DID or 64-hex key. `stratum federation peer withdraw`. |
| `GET /api/v1/workspace/slots` | loopback, the administrator | Every workspace slot with its state, owner, generation and what the runner last reported. `stratum workspace list`. |
| `POST /api/v1/workspace/slots/{slot}/wipe`, `.../reinstate` | loopback, the administrator | Wipes a quarantined slot, or returns a quarantined slot to the member its marker names. `stratum member wipe-workspace --slot … --quarantined`, `stratum workspace reinstate`. |
| `POST /api/v1/members/{pk}/wipe-workspace`, `.../release-workspace` | loopback, the administrator | Empties and frees the slot a removed and purged member left, or (release) frees a removed or cancelled member's slot before the grace ends and wipes it; both replayable by operation ID. `stratum member wipe-workspace`, `member release-workspace`. |
| `POST /api/v1/applications/{id}/egress` | loopback, the administrator | Sets an application's egress approvals as a whole: `external`, `lan` and `actuation`, the last two off when omitted. Answers the approval after the change. `stratum application egress`. |
| `GET /api/v1/installations/{id}/egress` | `tenant.sock`, the owning member | What the installation consented to, what is in force now and the bytes carried today. `stratum app egress`. |
| `POST /api/v1/installations/{id}/egress-consent` | `tenant.sock`, the owning member | Consents again, by hash, to the terms the node now offers an active installation; `terms_changed` (409) when they are not the ones shown. `stratum app egress-consent`. |
| `POST /api/v1/sessions/attach` | `tenant.sock`, an `active` member | Ensures the member's workspace slot and worker, then mints a single-use attach ticket (30 seconds, at most 256 held). The body is `{"cols", "rows", "session"}`, each optional: a terminal size of 1 to 1,000 and a session name of 1 to 32 ASCII letters, digits, `-` or `_`. `stratum attach`. |
| `GET /api/v1/sessions/stream` | `tenant.sock`, the member who holds the ticket | Consumes the ticket, upgrades the connection to a WebSocket and bridges it to the runner's pseudo-terminal stream. Suspending, removing or cancelling the owner closes it at once. |

The runner's own `/v1/workspaces/ensure` and `/v1/workspaces/attach` are on `runner.sock`, not on this daemon; see [stratum-runner](stratum-runner.md).

## What a request passes

1. At most 64 connections are served at once; a request head must arrive within 10 seconds of the connection opening or of the previous response, or the connection is closed.
2. `Host` must be exactly one loopback literal (any address in 127.0.0.0/8, `[::1]` or `localhost`) with any port. `Forwarded` and `X-Forwarded-*` are ignored.
3. A present `Origin` must equal `http://` followed by that `Host`. No CORS headers are ever sent.
4. Requests with a body need `Content-Type: application/json`, a body within `limits.max_body_bytes` (256 KiB by default) and the body within 10 seconds.
5. Signed requests are checked against `http://<Host><path>`, the method and the SHA-256 of the body, within ±60 seconds of the node's clock.

Every response, refusals included, carries `Content-Security-Policy: default-src 'self'; frame-ancestors 'none'`, `X-Content-Type-Options: nosniff`, `Cache-Control: no-store` and `Referrer-Policy: no-referrer`.

Mutating routes are checked in this order: signature, administrator, stored response by event ID (a repeat gets the stored result and executes nothing), the body's `node` field, preview against the request's own base revision, then the store decides staleness and operation-ID reuse.

## Invariants it holds

- The configuration file on disk never changes state. At start it is compared with the database and rewritten if missing, different or unreadable, and the repair is recorded in the audit log.
- Once the store records a node DID, a different node key at the signer refuses the start, and an unreachable signer leaves the node serving `degraded` with the recorded identity; no new key is ever generated over an existing identity.
- Bootstrap stays closed whenever an administrator is bound; any token file found then is removed.
- A refused start binds no socket; a non-loopback `--listen` without the private-network flag is refused before the state directory is touched.
- A configuration change takes effect at once only when every field that differs from the running configuration is live-class; otherwise the response says `restart_required` and the change takes effect at the next start.
- `/readyz` reports `restored: true` from a restore until the next applied configuration, derived from the audit log, so it survives restarts.
- The pod admin key is never served, logged or backed up, and an existing one is never rewritten.
- A backup of a node with pods takes the writer lock, pauses pod writes in the directory and proceeds only when the gate that was paused reports itself drained and untainted within 90 s; otherwise it fails with 503 `gate_unavailable`, writes nothing and resumes writes. Once the archive is built and before the backup is published, the same gate must still be reporting itself drained and untainted, or the backup fails the same way and nothing is published. Writes resume on every path.
- A redemption is decided in one store transaction; the reconciler provisions every `reserved` member at start and after each redemption, checks the returned pod URL, and retries with backoff capped at 60 s. The reconciler and repair read the member again once they hold the writer lock, so neither calls the pod server for a member cancelled while it waited.
- An operation ID used for a revoke, cancel or repair is bound to the invitation or member it names: reusing it against another is 409 `conflict`.
- A suspension is `enforcing` until a gate polls holding the revision that first listed it, or 310 s after the later of the start and the last directory answer sent; nothing about it is stored, so a restart begins at `enforcing`. A directory revision is never visible before the change it announces is committed.
- The controller holds no private key material; every node signature and key operation goes through the signer. A backup is refused with 409 `keys_inconsistent` when the signer's key set and the store's differ.
- A member's pod data is one set of names (`pods/<pk>/` and `pods/<pk>.<suffix>`) used by the quota measurer, the archive, purge and the `pod_data_present` test. No background task deletes pod data; purge is explicit and offline.
- Locks are taken in one order: the writer lock, then the core lock, then the directory lock.
- The bootstrap token and key bytes never appear in responses, errors, `Debug` output or logs.

## What it deliberately does not do

- No TLS and no remote access. The API is for the local operator only; Step 1 has no way for a client to authenticate the node beyond its DID, which `/readyz` reports unsigned.
- No administrator rotation and no rebind route. A lost administrator key means restore or reinstall.
- No secret resolution: secret references in the configuration are stored and redacted, never resolved.
- `storage.state_dir` in the configuration has no effect in Step 1; `--state-dir` is authoritative.
- No sending without the switch. `federation.egress_enabled` (off by default) gates what the node sends to other nodes: the outbox worker, `POST /api/v1/federation/messages` (refused with a message naming the setting), the memory request route and the answering of memory requests (Step 4e).
- No custody of keys, and no route that creates an application key.
- No deletion of pod data from the running server: removal leaves the data until `stratumd purge`.
- No HTTP access to pod data. It calls only the pod server's provision route and its NodeInfo; it reads the pod data directory only to back it up, to archive one member, to measure free space and each pod's size, and to test for a key's pod data; it writes it only in an offline restore and deletes from it only in an offline purge.
- No proof that a member's pod works. `active` records the owner's signed statement; the owner's client writes and reads the probe.

## Known limits

- Activating revision 1 is a separate step after the claim commits. If it fails, the node runs on the seed configuration and reports `degraded` until the next start activates the revision.
- A failed activation keeps `/readyz` at `degraded` until restart, even if a later activation succeeds.
- Requests are handled one at a time under one lock. On a node without pods a backup holds that lock while it builds the snapshot, encrypts the key and signs the manifest, so every other request, `/readyz` included, waits for it. With pods the lock is held only for the snapshot and the record, but pod writes stay paused for the whole backup.
- A gate that started within the last 60 s reports itself tainted, so a backup in that window fails.
- The check before a backup is published sees only gate reports that have already arrived: a gate that drained and then died, replaced by one that has not yet polled, still looks drained.
- A backup runs to its end if the administrator disconnects, and pod writes stay paused until then. A pod server that stalls past the 10 s provisioning timeout may finish that work after the controller has released its writer lock.
- `stratumd restore` and `purge` exclude another `serve`, `restore` or `purge` with the state directory lock, but do not themselves check that the signer, gate and pod server are stopped.
- A restart forgets which gates were replaced, and a backup does not wait out a replaced gate's lease, as an archive does.
- A key disable or destroy that fails after a suspension or removal is logged, and the route still answers; the key sync worker retries it, but until it succeeds the signer may still hold the key in its earlier state.
- Signer calls are made while a request holds the core lock, each with a 10 s timeout.
- The stored `over_quota` flag stands after a start until the first measurement of that pod.
- A crash after a backup directory is published but before the operation is recorded leaves a complete, valid backup that the node has no record of.
- Start-up removes leftover backup and archive staging directories; a second server on the same state is excluded by the lock, so nothing else can be mid-backup.

## Step 3b-2 additions

Step 3b-2 shipped in alpha.4. The [two-daemon trial](../evidence/step-3/step-3b2-host-trial.md) records the host checks.

**Flags.** `stratumd serve` gains `--runner-socket <path>` and `--proxy-socket-dir <dir>`, which require each other and the pod flags. Without them the node behaves as in Step 3b-1. An unreachable runner never refuses the start. `proxy.sock` (mode 0600) is bound alone in its own directory, which must be apart from the run, control and state directories.

**Administrator routes** (loopback, signed by the administrator, replayable by operation ID): `POST` and `GET /api/v1/applications` (approve, list), `POST /api/v1/applications/{id}/withdraw`, `/approve` (re-approve a withdrawn one; touches no key), `/disable` (final; keys gain the reason `application`, leases revoked, jobs cancelled), and `GET /api/v1/installations` (every installation with its enforcement parts). Approval checks the manifest against the node's job ceilings (400 `invalid` naming the field) and asks the runner for the image (`GET /v1/images/{id}`): absent is 409 `image_absent`, volumes 409 `image_has_volumes`, no runner or a runner error 503 `runner_unavailable`. Nothing is stored on a refusal.

**Tenant routes** (on `tenant.sock`, through the gate, signature over `<canonical origin><path>`, signer an `active` member): `GET /api/v1/catalogue`; `GET` and `POST /api/v1/installations`; `GET /api/v1/installations/{id}`; and `/{id}/jobs`, `/consent`, `/run`, `/withdraw`, `/cleanup`, `/resume`. Install commits the installation with no key, has the signer create the key, then records the key and one offered grant row per container. Consent needs `read_back: true` and the combined grant hash, compared in the store in constant time; the answer waits for the signer to confirm the key enabled, and is 503 `signer_unavailable` with the consent kept when it cannot. Withdraw reserves the directory revision that becomes the authorisation floor and commits everything in one transaction; it stops nothing itself. Resume after a restore removes the `restore` reason only. Step 3b-3 supports read-only and writable workspace grants. A request that needs a slot can receive 409 `workspace_unavailable` when no suitable slot is available.

**Memory grants (Step 4e)** (on `tenant.sock`, through the gate, signature over `<canonical origin><path>`; contract: [Step 4e](../expectations/step-4e.md), operator guide: [memory grants](../memory-grants.md)): `POST` and `GET /api/v1/memory/grants` (an `active` member grants a principal on a trusted peer read access to named namespaces, at most 90 days and 32 live grants, and lists their own grants, newest first, at most 64) and `POST /api/v1/memory/grants/{grant_id}/revoke` (the grantor; the controller takes a suspended grantor too, but the gate forwards only `active` members). On the asking node, `POST /api/v1/memory/remote` carries a member's signed request to the peer (202 with the rumor ID; 30 a minute per member; the inner request must name the member asking) and `GET /api/v1/memory/remote/{rumor_id}` shows `pending`, `answered` (once, then deleted) or `expired` (after 120 s). A request arriving over federation (kind 24510; the answer is kind 24511; both numbers provisional) is checked in the controller, in order: egress and the peer's outbound answer kind, 120 a minute per peer, the envelope, the grantee's NIP-98 signature for `<own origin>/api/v1/memory/federated`, the body's node and peer, the live grant, one execution per signed request (recorded only once a grant names the signer), the grantor's standing and the namespace (one `refused` answer for the three), 30 a minute per grant, then the read through the grantor's read-only grant socket, `<--memory-grant-dir>/<member hex>/memory-grant.sock` (10 s deadline, 4 reads at once on the node and 2 per grantor), and the grant again as the answer is queued. The directory must be at most 24 bytes long. Without `--memory-grant-dir`, grants are refused and a request under a grant made earlier answers `unavailable`. Answers are fitted to 4,096 bytes measured as the content sits in the rumor's JSON. Grants, revocations, reads and refusals are audited without the query, key or content; a refusal before any grant is identified is still answered but counted, at most one aggregated `memory_grant.refused` record per peer a minute, and its answer writes no `federation.message_queued` record. A memory prune, at start and then every minute on every node (with or without `--federation-ca-file`), deletes executed-request records after an hour and remote requests unchanged for ten minutes.

**Federation messages (Step 4a).** `POST /api/v1/federation/messages` refuses content over 4,096 bytes as it sits in the rumor, escaped (400), the measure the memory kinds use: a raw 4,096 bytes of quotes, sealed and wrapped twice, passes the receiving signer's 16 KiB request bound.

**The proxy socket.** `GET /internal/v1/leases` is the lease view long poll: newest proxy boot wins, a replaced boot is 409, a poll is parked only when it names this epoch's current revision, the answer lists current leases and those ended in the last 300 s with secret hashes and each lease's body limit reduced to the node's pod body limit. `POST /internal/v1/results` records a job's result once, by lease and body hash, and returns the stored acknowledgement on a resend.

**The work engine.** Three workers: the scheduler (a job for the latest ended period of each scheduled installation, earlier ones skipped; claims up to `runner.max_concurrent_jobs`, deadline = claim time + timeout; launches in order: wait for the proxy to hold the lease, runner create with `not_after`, limits verified, signing window opened until the deadline, `started`), reconcile (every 2 s while a lease is current, at least every 30 s: deadline expiry, windows reopened after a start, exits read, lost claims judged, stray containers stopped) and enforcement (for a suspension, withdrawal or application disable: key sync, windows closed, containers stopped and proven stopped, and for a withdrawal the key destroyed once confirmed disabled with no open window). An empty runner list proves stopped only when it began 30 s after the process start and after every create of unknown outcome has passed its `not_after`.

**Enforcement.** A suspension or withdrawal reports three parts: `authorisation` (the gate and, on a node with work, the proxy have the revision, or 310 s have passed), `keys` (confirmed not enabled by the signer) and `work` (a stopped proof). `enforced` is all three; archive and remove wait on `authorisation` only. On a node with work a fresh suspension answers `enforcing`.

**Readiness.** On a node with work `/readyz` adds `runner` (reachable, boot, node match, cgroup version, live-restore) and `proxy` (reachable when a poll is parked or answered within 35 s, and the last reported `pod_auth_refused`), and is 503 `degraded` when either fails.

**Restore** adds the reason `restore` to every undestroyed key and expires every current lease; `verify-restore` lists installations and checks the signer's keys against the store's.

Known limits: nothing calls the step that finishes a keyless installation at start, so it is finished when its owner next reads it; approval asks about the image only at approval, not again at create (the runner checks at create); consent and resume talk to the signer while holding the store lock; a known 4xx create refusal counts as an attempt; enforcement retries every 5 s with no backoff; windows are closed only for leases whose deadline is within the last day; the worker destroys only withdrawn installations' keys.

## Step 4f additions: calendar schedules and fair limits (slice 1)

Contract: [Step 4f, slice 1](../expectations/step-4f.md). Guide: [scheduled jobs](../scheduled-jobs.md). Released in `0.1.0-alpha.13` and run on a host in part ([record](../evidence/step-4/step-4f-slice-1-host-run.md)). Tests: `cargo test -p stratum-controller --test step4f`.

- **The scheduler** (`work/scheduler.rs`) has a second pass beside the interval one: for each calendar installation the store lists, `Store::consider_calendar` with the controller's clock, then `Store::skip_late_jobs`. The interval pass is `Store::consider_interval` for each interval installation, under the same rule: no job while one of the installation is in progress, and the periods passed over counted in one record. Both passes read first and write only for an installation with something due. A calendar cursor a stepped clock left more than 300 s ahead is reset and logged; so is an interval job found ahead of the clock. The arithmetic is `stratum-node-core`'s and reads no clock. An installation is on the interval pass or the calendar pass for life. A calendar job's `STRATUM_PERIOD_END` is its period's minute and its `STRATUM_PERIOD_START` the occurrence before it under the schedule in force at launch.
- **Claims** take the store's order (the member with the fewest current leases first) and pass both `runner.max_concurrent_jobs` and `runner.max_concurrent_jobs_per_tenant` to the claim, which counts the node's, the installation's and the member's current leases in its own transaction. A claim refused for the installation or the member moves on to the next job; only the node's bound ends the pass. Before a claim the scheduler must see settled (container shown stopped, window closed) the job's earlier leases and, since revision 2, the installation's most recently claimed lease (`Store::leases_before_claim`), so the next job of an installation does not start beside a container still being stopped. What is settled is remembered in memory only: after a restart the first claim for each installation waits for a runner list that can prove it, at least 30 s after the start. A lease the running process claimed itself needs no such wait once its launch is over, since only that process sends its create. The pass reads up to 1,024 listed jobs until it holds twice as many claimable ones as there are free slots, and beside them at most as many that still wait to be settled.
- **Routes** (on `tenant.sock`, through the gate): `POST /api/v1/installations` accepts `schedule` and `missed` and applies the member's installation limit and the schedule's bounds (the larger of `limits.job_min_interval_secs` and the manifest's floor; the manifest's `missed: skip`), answering 409 `member_limit`, `schedule_too_frequent` or `schedule_fixed` with nothing stored. `POST /api/v1/installations/{id}/schedule` sets, pauses or resumes a calendar schedule: the body names the node; another member's installation is 404; the eleventh change to one installation within an hour is 429 `rate_limited`; the scheduler is woken. `POST …/run` takes the current minute when a calendar installation's request names no period, and is 409 `conflict` while another job of the installation is in progress, whatever its schedule. Views carry `schedule` and `scheduled_for`.
- **Settings** are read at each use, so a change applies to the next request and the next claim without a restart, and to no installation already made.

Known limits: readiness does not count long-pending jobs, nor show a schedule waiting behind a long job or a reset cursor. The guarantee that an installation's next job waits for its last container holds for one controller and for leases claimed under the rule; leases that were current together at an upgrade from before this step are not all waited for. Nothing here has been timed.

## Forum tier additions (S1 and S2)

Contract: [forum tier](../expectations/forum-tier.md). Tests: `cargo test -p stratum-controller --test step2 directory::ft6` and `steward::`.

- **The directory carries `browser_origins`** (`node.browser_origins`), always, empty when the feature is off, **and `stewards`**, the keys of `membership.stewards` in force, so the gate checks the claimed author and the signature before it counts a steward's window (FT75). **A removal is live in every apply** (FT74): while an applied revision waits for a restart, the controller holds it beside the running one, and the directory's `browser_origins` and the steward check use the entries both list; an addition waits for the restart. **A tightened admission setting is live in every apply too** (FT74, review FT-2 N1): `membership.invitations_enabled` holds only while both revisions enable it, and `membership.max_tenants`, `membership.invitation_ttl_secs`, `membership.steward_invitation_ttl_secs` and `limits.admission_requests_per_minute` are the smaller of the two values, for the steward route, redemption, the administrator's issue and list, and the directory. These are read only through `Runtime` (`src/boot.rs`); the crate's `clippy.toml` bans reading them from a configuration anywhere else. `membership.removal_grace_days` is not narrowed: a shorter grace would bring a purge forward. **A configuration apply that activates now raises the directory revision**, so a live setting the gate reads (limits, browser origins) reaches it at once instead of at the end of its current long poll.
- **`POST /api/v1/steward/invitations` on `tenant.sock`** (`api/steward.rs`). The signature over the canonical URL (401); a verified signer not in `membership.stewards` is 403 `forbidden`, one body, before any stored response and with nothing written; the stored response; the body (`{node, operation_id, subject, expires_in?}`, unknown members and another node 400); `invitations_enabled` (403 `invitations_disabled`, nothing written: unlike the administrator's refusal, it is not audited, so a listed key cannot fill the audit log); `expires_in` within 60 to `membership.steward_invitation_ttl_secs` (400); then `Store::issue_steward_invitation`, which in the issue's own transaction refuses, with nothing written, the steward's own key (403 `self_invitation`), a key the administrator removed or cancelled whatever pod data is left (409 `subject_removed`), and a key that is a member in any other state (409 `subject_is_member`), then checks the free capacity (409 `no_capacity`) before the workspace check. 201 `{invitation, subject, expires_at, origin, node, join_url}`, stored.
- **The invitation's issuer is the steward.** The store's `invitation.issuer` column has always existed and held the administrator; a steward's invitation records the steward there, and its `invitation.issued` audit record names the steward as actor with `via: steward`. Redemption does not look at the issuer.
- **`ApiError::no_capacity`**, 409, distinct from redemption's `capacity_exhausted`; **`ApiError::self_invitation`** (403), **`ApiError::subject_removed`** and **`ApiError::subject_is_member`** (409).


## Step 4f additions: secrets (slice 2)

Contract: [Step 4f, slice 2](../expectations/step-4f.md#step-4f-slice-2-secrets-held-by-the-signer-released-per-lease). Guide: [scheduled jobs](../scheduled-jobs.md#secrets). Built; run once on one rootless host at alpha.18, SJ72 as a scratch-project restore only ([record](../evidence/step-4f/alpha18-host-run.md)). Tests: `cargo test -p stratum-e2e --test e2e secrets::` (real binaries) and the store and proxy tests.

- **Routes** on `tenant.sock` (`api/installations/secrets.rs`): `GET …/secrets` (names, states, the recipient and the node's signature over it), `POST …/secret`, `POST …/secret-delete`. The controller verifies the signature as for every route, checks the member and that the manifest declares the name (400 `secret_undeclared`), then hands the exact `Authorization` and body to the signer, which verifies the member itself, and only after its answer writes the row and `secret.set`. No lock is held across a signer call. The controller never holds a key that decrypts a value. A compromised one can still plant or replace one by re-keying an installation or giving a job a key of its own making (the signer takes the key's owner from the controller): open work, in the contract. Once per lease and name is kept here too: `record_secret_release` inserts a `(lease, name)` row, and a second ask is 409 `secret_released` before the signer is asked.
- **`proxy.sock`** gains `POST /internal/v1/secrets/release` (`{lease, name}`): the store re-checks and writes `secret.released` before the 200; the value never passes through the controller. The lease view lists each lease's declared secret names.
- **The scheduler** fails a job whose manifest requires a secret the store does not hold `set` with the outcome `secret_missing`, before a lease or container, as `limit_above_ceiling` does.
- **Reconcile**: every key reconcile against the signer also lists the signer's secrets and brings the rows into line (`secret.lost`, `secret.set` reason `reconciled`). A signer that cannot list leaves the rows alone. The secret routes read the signer's boot identifier first, so a restart of the signer, with its volume or without, is noticed.
