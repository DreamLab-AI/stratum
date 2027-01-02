# stratum-node-cli

> [!WARNING]
> **Pre-release (`0.1.0-alpha`).** Commands, output, exit codes and the
> library API may change before 0.1.0. It is run against working nodes (the
> repository README says what has been run on a host and what has not). The TLS
> transport to a node's public origin has been run against a real origin
> through a tunnel; one case, the signature refusal for a request signed for
> another origin (PO24), was shown through a forwarder and not through the
> tunnel.

`stratum` is the client for a [Stratum](https://github.com/DreamLab-AI/stratum)
node. The administrator uses it on the node's loopback administrative API,
over plain HTTP, with the operator's own Nostr key: setup, configuration,
backups, invitations and members, including suspending and removing a
member, and the catalogue of applications members may install. A tenant uses
it with their own key to join a node, to read, write and export their pod
through the node's gate (over TLS 1.3 at the node's public origin, or on
loopback on the node's own host), to publish a small public profile, and to install,
run and withdraw applications whose jobs work on their pod. Anyone can read a member's profile with no key at all. It
never sees the node key or the node's state volume; `stratum setup` reads the
bootstrap token file only because the operator points it there.

It depends only on the published `stratum-node-core` and
`stratum-node-config` crates, so it installs on any Unix machine.

## Install

```sh
cargo install stratum-node-cli --version 0.1.0-alpha.31 --locked
```

Every release so far is a pre-release, which Cargo installs only when the
version is named; use the version of the node you talk to. This installs the
`stratum` binary. Minimum supported Rust version: 1.89.
The TLS transport uses `rustls` with the `aws-lc-rs` provider, which is
built from C sources, so the build needs a C compiler (and, on targets
without pre-generated bindings, CMake).

The `tui` Cargo feature (the terminal interface, below) is on by default and
pulls in `ratatui` and `crossterm`. To build the CLI without them, install with
`--no-default-features`, or depend on the library as
`stratum-node-cli = { version = "...", default-features = false }`.

## Global options

| Option | Environment | Default | Meaning |
|---|---|---|---|
| `--url <URL>` | `STRATUM_URL` | `http://127.0.0.1:7460` | The node API. The host must be an IPv4 address in `127.0.0.0/8` in canonical dotted-decimal form (`127.0.0.1`, `127.0.0.2`, …; not `127.1` or zero-padded forms), `[::1]` or `localhost`; anything else, `https://`, user information, queries and fragments are refused. |
| `--key-file <FILE>` | `STRATUM_KEY_FILE` | none | The signing key: one `nsec1…` line in a regular file with no access for group or others (`0600`). Symbolic links are refused. The operator's key for administrator commands; the tenant's own key for `join`, `pod` and `export`. |
| `--json` | | off | Machine-readable output: one JSON value on standard output; run-time errors as one JSON object on standard error. Command-line usage errors are plain text with exit status 64. |

Tenant commands (`join`, `pod …`, `vault …`, `export`, `profile …`, `app …`, `attach`) take four more options:

| Option | Environment | Meaning |
|---|---|---|
| `--origin <ORIGIN>` | `STRATUM_ORIGIN` | The node's canonical origin, such as `https://stratum.visionclaw.pro`: `https://` or `http://`, a lowercase host, no default port, no path. Every request names its authority in `Host` and is signed over `<origin><path>`. |
| `--connect <HOST:PORT>` | `STRATUM_CONNECT` | The gate's loopback address, such as `127.0.0.1:7461`: an address in `127.0.0.0/8`, `[::1]` or `localhost`, with a port. Requests go there over plain HTTP; for use on the node's own host. Without it, an `https://` origin is reached over TLS 1.3 at its own host and port, and an `http://` origin is reached at its own host and port, which must then be a loopback address. |
| `--ca-file <FILE>` | `STRATUM_CA_FILE` | Over TLS only. Trust the certificates in this PEM file *instead of* the built-in public roots: for a private deployment whose origin is signed by its own authority. It must be a regular file (not a symbolic link) that belongs to you or to root and that its group and others cannot write. |
| `--require-hybrid` | `STRATUM_REQUIRE_HYBRID` | Over TLS only. Refuse a session that does not use the hybrid post-quantum key exchange `X25519MLKEM768`. |

Plain HTTP is only ever sent to a loopback address. Over TLS the client
speaks TLS 1.3 only, always verifies the server's certificate against the
root set and the origin's host name (no option turns that off), and prefers
the hybrid key exchange, falling back to a classical group only when the
server offers no hybrid one; see [Public origin](#public-origin).

Proxy environment variables are ignored and redirects are never followed:
a signed request goes only to the URL it was signed for. `localhost` is
never looked up: `stratum` connects to `127.0.0.1` and still sends
`Host: localhost:<port>` and signs the `localhost` URL, so neither
`/etc/hosts` nor a resolver can send a request off the machine. A node that
listens only on IPv6 must be addressed as `[::1]`.

## Commands

| Command | What it does |
|---|---|
| `stratum key generate --out <file>` | Creates an operator key from the system random source, written as one `nsec1…` line to a new file with mode `0600` set at creation. Refuses to overwrite anything. Prints only the `did:nostr:…` and `npub`. |
| `stratum key show` | Prints the DID and `npub` of `--key-file`. |
| `stratum status` | `GET /readyz` and a summary. Exit 0 ready, 3 unconfigured, 4 degraded, 2 unreachable. |
| `stratum config schema` | The configuration schema: every field's path, type, default, apply class and description. |
| `stratum config show` | The effective configuration, head and active revisions and public-config hash (signed). |
| `stratum config preview --set path=value …` | The diff, the change list, each change's apply class and the strictest class, without changing anything. Signed when a key file is given (the node requires it once bound). |
| `stratum config apply --set path=value … [--base-revision n] [--operation-id id] [--yes]` | Previews, prints the diff and the strictest apply class, then applies on the same base revision after confirmation: `--yes`, or an answer on the terminal. Without either it applies nothing and exits 6. A random operation ID is generated when none is given and printed so a retry can reuse it. |
| `stratum setup --token-file <path> [--set path=value …] [--expect-node <did>] [--show-text] [--resume-file <file>] [--yes]` | The bootstrap claim; see below. Without `--set`, the node is claimed with its seed configuration unchanged. |
| `stratum guide describe [--include-reserved]` | Guided setup: what a model in your own harness needs to propose configuration: the schema, the node's current values of the fields a plan may change, the constraints and the proposal format. With `--json`, one document (signed read; changes nothing). The current values of reserved fields (origin, listen address, directories, backup recipients, federation switch) are left out unless `--include-reserved`; a secret reference is never included. |
| `stratum guide check <proposal> [--plan <file>]` | Checks a proposal file as untrusted input, has the node dry-run it and shows the diff and every problem. With `--plan`, writes a plan (mode `0600`, never over an existing file or through a symbolic link) bound to the configuration it was checked against, and prints its SHA-256. Changes nothing. |
| `stratum guide apply <plan> [--plan-sha256 <hex> --yes]` | Applies a plan written by `guide check`. The changes are written to standard error straight before the question, in every output format. `--yes` requires `--plan-sha256`. The plan must be your own file with no access for group or others. Exit 51 for a plan changed after it was written, 52 when the node's configuration has changed since the plan was made. |
| `stratum sign-challenge --claim-body-file <file> --expect-node <did> [--url <claim url>]` | Offline signing: prints the `Authorization` header value for the claim body and URL. Refuses a body for another claimant or another node than `--expect-node`, or an expired one. No network. |
| `stratum audit checkpoint` | Prints the audit checkpoint `<seq>:<hex>` and the node DID (signed). |
| `stratum audit tail` | Prints a bounded page of records, oldest first. Use `--after SEQ` and `--limit N` to page through events. |
| `stratum backup [--operation-id id] [--expect-node <did>]` | Asks the node for a backup and prints the directory, checkpoint and configuration revision (signed). Before printing, the returned manifest event must be validly signed, of NIP-78 kind 30078 and authored by the node DID from `/readyz` (and that DID must be `--expect-node` when given); its content must be a `stratum-backup` manifest naming that node: version 1 listing `stratum.db`, `stratum.toml` and `node-key.age`; version 2 listing those and `pods.tar.zst.age`, with the pod archive counts; or version 3 listing `stratum.db.age`, `stratum.toml.age` and `node-key.age`, then `pods.tar.zst.age` exactly when it carries the pod archive counts (a version 3 manifest also names the signer recipients the keystore is sealed to, and their number is printed); and its signed `audit_checkpoint` must equal the printed checkpoint. |
| `stratum invite create <did> [--expires-in <duration>] [--connect <host:port>] [--operation-id id] [--expect-node <did>]` | Issues an invitation for one `did:nostr` (signed). The lifetime is seconds or a number with `s`, `m`, `h` or `d`, at most `30d`; without it, the node's `membership.invitation_ttl_secs`, read from its effective configuration. Prints the invitation identifier, subject, expiry, canonical origin and node DID, and the exact `stratum join …` line the invitee runs; `--connect` sets the gate address in that line (default `127.0.0.1:7461`). |
| `stratum invite list` | Lists invitations with their state: `issued`, `redeemed`, `expired` or `revoked` (signed). |
| `stratum invite revoke <invitation> [--operation-id id]` | Revokes an invitation that is still `issued` (signed). |
| `stratum member list` | Lists members with their state, pod URL, operation and last provisioning error, and the capacity in use (signed). |
| `stratum member repair <did> [--operation-id id] [--yes]` | Runs provisioning again for a member: restores a missing root ACL and leaves an existing one alone (signed). Asks first. |
| `stratum member cancel <did> [--operation-id id] [--yes]` | Cancels a `reserved` member, releasing its slot; the invitation stays used (signed). Asks first. |
| `stratum member show <did>` | One member as it is now (signed, `GET /api/v1/members/<pk>`, never stored): state, generation, suspension number, the time of each step, enforcement, whether the pod is over quota, its size at the last measurement with when and how long it took, `purge_not_before` and the archive reference. |
| `stratum member suspend <did> [--wait[=<seconds>]] [--operation-id id] [--yes]` | Moves a `provisioned` or `active` member to `suspended` (signed). Every signed request by them, and every signed request to their pod, is refused; their public profile stays readable. No member key and no pod write is involved. Prints the suspension number and `enforcing` (the gate may still admit new requests until it takes the new directory, at most 310 s) or `enforced`. `--wait` then reads the member at once and every 2 s until `enforced`, for at most the given seconds (330 by default; write `--wait=60`), and reports the enforcement it read; exit 8 if it is still `enforcing`, exit 7 if the member is no longer under that suspension (a resend of an old operation after a resume). Asks first. |
| `stratum member resume <did> [--operation-id id] [--yes]` | Returns a `suspended` member to the state they had, `provisioned` or `active` (signed). An archive taken during the suspension no longer counts. Asks first. |
| `stratum member archive <did> [--operation-id id] [--yes]` | The node's encrypted archive of a suspended member's pod data (signed; allows 15 minutes). The suspension must be `enforced`; refused while a backup or another archive runs. Writes pause for every tenant while the node reads the pod, as for a backup. Prints the directory, entry and byte counts and the archive reference. Asks first. |
| `stratum member remove <did> [--no-archive] [--operation-id id] [--yes]` | Removes a `suspended` member (signed): the slot is freed and the pod unreachable at once; the data stays on disk until the operator runs `stratumd purge`, no earlier than the printed `purge_not_before`. Needs an archive from the current suspension (`archive_required`, exit 35) unless `--no-archive`, which waives it: the prompt and the output say so, and the node records who waived it. Prints that other members' ACLs naming the key are not changed and that the key regains that access if admitted again. Asks first. |
| `stratum member wipe-workspace <did> [--slot <slot>] [--operation-id id] [--yes]` | Empties the workspace slot a removed and purged member left behind and frees it (signed; allows 40 minutes). Refused while any container of that member, or any container mounting the slot, still exists (`workspace_in_use`, exit 48). Stops at the first entry it cannot remove and prints it (exit 49); the same command resumes. With `--slot <slot> --quarantined` and no DID it wipes a quarantined slot, whoever its marker names. Asks first. |
| `stratum member release-workspace <did> [--reason TEXT] [--operation-id id] [--yes]` | Frees a removed or cancelled member's workspace slot now, before the grace ends, and wipes it (signed). Cannot be undone: workspaces are in no backup. The member's pod data, record and purge time are not touched. Refused with exit 48 while a container of the member, or one mounting the slot, exists; `--reason` (1 to 200 characters) is recorded in the audit trail. Asks first. |
| `stratum workspace list` | Lists every workspace slot (signed): state, owner, generation, usable size, why a slot is quarantined, what the runner last reported, and an unfinished wipe. |
| `stratum workspace reinstate <slot> [--operation-id id] [--yes]` | Returns a quarantined slot to the member its marker names, contents unchanged (signed). Refused (`workspace_mismatch`, exit 50) unless the marker and the filesystem match again. Asks first. |

| `stratum application add <manifest.json> [--operation-id id] [--yes]` | Approves the application a manifest describes (signed). The manifest (JSON, at most 256 KiB) is checked for shape against the widest ceilings any node allows, shown, and sent as written; the node checks it against its own ceilings and refuses it unless its runner reports the image ID on the tenant daemon with no volume declared (`image_absent`, `image_has_volumes`: exit 41). Asks first. |
| `stratum application egress <application> --external on\|off [--lan on\|off] [--actuation on\|off] [--operation-id id] [--yes]` | Sets an application's egress approvals as a whole (signed): `--external` is required, `--lan` and `--actuation` are off when omitted, so leaving one out withdraws it. Nothing is in force for a member until they consent. |
| `stratum application list` | Lists every application: state, name and version, image ID, approval time and installation count (signed). |
| `stratum application withdraw\|approve\|disable <id> [--operation-id id] [--yes]` | `withdraw` stops new installations (existing ones keep running); `approve` makes a withdrawn application installable again; `disable` is the final emergency stop: every installation's key is disabled and its jobs stopped (signed). Asks first. |
| `stratum installations` | Lists every installation on the node: owner, application, state, key-disable reasons, job counts and grant state; never a job's result body (signed). |
| `stratum federation peer add <did> --relay <wss url> [--directions both\|inbound\|outbound] [--kind n …] [--operation-id id] [--yes]` | Introduces or updates a trusted peer node: its relay, the directions allowed and the inner message kinds (repeat `--kind`; it replaces the default, 14). Add 24512 on both nodes for delivery receipts (signed). |
| `stratum federation peer list` | Lists the trusted peers (signed). |
| `stratum federation peer withdraw <did> [--operation-id id] [--yes]` | Withdraws trust from a peer, with an audit record; the node then refuses its messages and sends it none (signed). |
| `stratum federation send <did> -m <text> [--kind n] [--recipient-member <did>] [--operation-id id] [--yes]` | Sends a gift-wrapped message to a trusted peer node: at most 4,096 bytes as escaped in the message (signed). |
| `stratum federation messages` | Lists outbound and inbound federation messages (signed). An outbound one is `queued`, `published` (the peer's relay took it), `committed` (the peer's node said it holds it) or `failed`. |

Every administrator command that changes a member prints its operation ID
before sending. The node binds an operation ID to its action, the member,
the member's generation and the exact request body, so a retry after a lost
answer must repeat the same flags: the printed note says which (for example
`--operation-id rm-… --no-archive`). The same ID with another action or
another body is refused with `conflict`.

### Tenant commands

Each is signed with the tenant's key over the canonical URL, with a fresh
event every time (the one exception is the single `join` resend below). An
event is identified by its content to the second, so every signed request
carries a `nonce` tag of 16 random bytes: two identical requests signed in
the same second, by one command or by two run back to back, are still
distinct events, and the node does not refuse the second as a replay.
Nothing waits for the clock.

| Command | What it does |
|---|---|
| `stratum join --invitation <id> --node <did> --origin … [--connect …] [--wait-secs n] [--yes]` | Redeems an invitation and activates the pod; see the walk-through. |
| `stratum pod ls [<path>]` | Lists a container (the pod root by default). Each child the listing names is resolved against the listing's address and shown only if it lies under the container; anything else is reported as refused. |
| `stratum pod get <path> [-o <file>]` | Reads a resource. With `-o`, writes the bytes to a new file (mode `0600`; an existing file is never overwritten); otherwise to standard output, unchanged into a pipe and with control characters escaped on a terminal. `--json` needs `-o`. |
| `stratum pod put <path> <file> [--content-type …] [--if-match <etag> \| --create-only]` | Writes a file (at most 1 GiB; the node refuses a body over its `limits.max_pod_body_bytes`, 16 MiB by default) to a resource. The content type is guessed from the file name unless given. `--if-match` writes only over that entity tag; `--create-only` only where nothing is (`If-None-Match: *`). |
| `stratum pod rm <path> [--yes]` | Deletes a resource or an empty container. Asks first. The root ACL is never deleted: that would lock everyone out, the owner included. |
| `stratum vault push\|pull\|sync\|status\|repair <dir> [--name NAME] [--include-obsidian-config]` | Mirrors a folder that a note editor such as Obsidian edits into your own pod under `vault/<name>/`, signed with your own key. Every write is conditional; a revision is a manifest written last, so a reader sees only complete revisions; a conflict keeps both versions (`<name>.conflict-<8 hex>.<ext>`); a rename moves no data. `push` refuses (exit 31) when the pod holds a newer revision; `pull` never writes to the pod; `status` writes nothing; `repair` writes again a blob the pod has lost, from the files of this folder. Exit 69: finished, but a conflict was kept or a file skipped. The pod copy is a manifest and content-named blobs, so it cannot be browsed by note name. See the [member guide](https://github.com/DreamLab-AI/stratum/blob/main/docs/guides/vault-sync.md). |
| `stratum pod acl get [<path>] [-o <file>]` | Reads the ACL beside a resource or container: `x.txt.acl` for `x.txt`, `docs.acl` for `docs/`, and the root ACL `/pods/<pk>.acl` for the pod root. |
| `stratum pod acl put <path> <file> [--content-type …] [--if-match … \| --create-only]` | Writes the ACL beside a resource or container (`text/turtle` unless given; `""` is the pod root). |
| `stratum export -o <archive.tar.zst> [--force]` | Exports your own pod; see below. |
| `stratum profile init [--replace]` | Writes your public profile document: the card `profile/card.jsonld` and the ACL beside it, changing nothing already right; see below. |
| `stratum profile show <did>` | Prints any member's public profile, read with an unsigned `GET` (no key needed, even if one is configured). Exit 13 with "no public profile" when the gate answers 404. |
| `stratum app capabilities` | List your active sidecar installations and the tools currently answering. |
| `stratum app start\|stop <installation>` | Enable or pause supervision while keeping the grant. |
| `stratum app invoke <installation> <tool> --yes` | Read a JSON object from stdin and call the tool. A timeout can leave the result unknown. |
| `stratum app mcp <installation>` | Serve that installation's tools to a trusted MCP client over stdio. |
| `stratum app catalogue` | Lists the applications the node has approved: name, version, image ID, each granted container with its modes and operations, and the most workspace it may be given. |
| `stratum app install <application> [--schedule <secs> \| --calendar "<cron>"] [--tz <zone>] [--missed run-latest\|skip] [--workspace none\|read\|write] [--operation-id id] [--yes]` | Installs an application; see [Applications](#applications). `--schedule` is 0 (manual runs only, the default) or 300 to 604800 seconds. `--calendar` is five cron fields read in UTC, or in the IANA zone `--tz` names; see [Calendar schedules](#calendar-schedules). |
| `stratum app list` | Your installations: state, application, grant, job counts, key-disable reasons and any ACL cleanup still pending. |
| `stratum app show <installation>` | One installation: state, application key, schedule, workspace, key-disable reasons, grant, pending cleanup, the enforcement parts (`authorisation`, `keys`, `work`) while a withdrawal or suspension is being enforced, and job counts. |
| `stratum app jobs <installation>` | Its jobs: period, state, attempts, outcome, and the resource, SHA-256 and length the job reported. |
| `stratum app run <installation> [--period <n>] [--yes]` | Creates the job for period `n` if it has none (a period that has one answers that job). Asks first. Without `--period`, an installation on a calendar schedule runs for the current minute (UTC); a manual or interval installation must name its period. |
| `stratum app schedule <installation> show` | Prints a calendar schedule: its five fields and zone, the missed-run rule, whether it is paused, its revision and its next three runs in UTC. |
| `stratum app schedule <installation> set --calendar "<cron>" [--tz <zone>] [--missed run-latest\|skip] [--operation-id id] [--yes]`, `… pause`, `… resume` | Changes a calendar schedule. Asks first. Without `--tz` the installation keeps the zone it has (the client reads it and sends it); `--tz UTC` resets it. Every change starts the schedule again from the node's time: nothing that fell earlier runs. A paused schedule makes no run; `app run` still works. |
| `stratum app withdraw <installation> [--yes]` | Withdraws the installation, then removes its authorisation from each granted container's ACL and reports the cleanup. Asks first. Exit 43 while any container's cleanup is still pending. |
| `stratum app cleanup <installation> [--yes]` | Finishes an interrupted cleanup: for each container the node lists as pending, edits the installation's authorisation out of its ACL with `If-Match`, reads it back and reports it at once. Asks first. |
| `stratum app resume <installation> [--yes]` | After a restore, enables the installation's key again (removes the `restore` reason only). Asks first. |
| `stratum app secret list <installation>`, `set <installation> <name> --node <DID> [--file PATH]`, `delete <installation> <name>` | The secrets an application declares. `set` reads the value from a file or standard input, never from an argument, and encrypts it here to the node's signer after the node's signature over its recipient verifies against `--node`; no command prints a value. `list` exits 66 when a required secret has none; a refused secret exits 65. |
| `stratum app egress <installation>` | Shows the egress an installation consented to: the destinations its jobs may reach, the secret names the consent covered, what is in force now and the bytes carried today. Exit 68 when you consented to destinations and none is in force now. |
| `stratum app egress-consent <installation> [--yes]` | Consents again to the egress the node now offers an installation: shows the terms on offer, checks them against the application's manifest, asks, and sends the hash of what it showed. Exit 67 when the terms are not the ones shown. |
| `stratum memory grant create --peer <did> --grantee <did> --namespace <name>… (--expires-in <d> \| --expires-at <unix>) [--operation-id id] [--yes]` | Grants a principal on a trusted peer node read access to named namespaces of your memory, at most 90 days. Notes what a grant cannot promise (with `--yes` too), asks, and prints the grant and the command the grantee runs. To retry, pass the printed `--operation-id` and `--expires-at`. See [memory grants](https://github.com/DreamLab-AI/stratum/blob/main/docs/guides/memory-grants.md). |
| `stratum memory grant list`, `stratum memory grant revoke <grant> [--yes]` | Your grants, live and revoked, newest first; revokes one (asks first). |
| `stratum memory remote search <query> [--limit n]`, `stratum memory remote retrieve <key>`, with `--peer <did> --grantor <did> --grantor-origin <origin> --namespace <name> [--wait-secs n]` | Asks a granting node, through your node, under a grant to your key. The request is signed for `<grantor origin>/api/v1/memory/federated` and carried over federation (kinds 24510 and 24511, provisional). Waits up to `--wait-secs` (default 30, at most 120) and prints the answer, escaped. Exit 53 to 57 for the outcomes other than an answer. |
| `stratum memory remote show <id>` | A request you sent: pending, answered (shown once) or expired. |
| `stratum steward invite <did> --origin … [--expires-in <d>] [--operation-id id] [--expect-node <did>]` | For a steward, a key the node lists in `membership.stewards`: issues an invitation for `<did>` within the node's free capacity and prints it with the join link `<origin>/#/join/<invitation>`. Reads the node's DID from the unsigned admission notice, then sends one signed `POST /api/v1/steward/invitations`. The lifetime is at most the node's `membership.steward_invitation_ttl_secs` (one day by default, never over seven days). Exit 12 when the key is not a steward, 60 (`no_capacity`) when every slot is held or promised, 61 (`self_invitation`) for the steward's own key, 62 (`subject_removed`) for a key the administrator removed or cancelled, 63 (`subject_is_member`) for a member, 25 when invitations are off. See [Steward invitations](#steward-invitations). |

A `<path>` is relative to your own pod root (`private/x.txt`), or absolute
(`/pods/<64 lowercase hex>/…` or `/pods/<64 lowercase hex>.acl`) to address
another member's pod, which works only where they have granted you access.
Every path is checked before anything is sent. Step 2 allows only the
unreserved characters `A–Z a–z 0–9 - . _ ~` in names, with `/` between
segments: no spaces, no percent-encoding, no `.` or `..` segment and no empty
segment. A refused path says which rule refused it and exits 64.

### Values for `--set`

Values are typed by the schema compiled into `stratum-node-config`:

- booleans are `true` or `false`;
- integers are decimal (the node checks the range);
- strings, enums and secret references are taken as written, and may be empty;
- lists of strings are comma-separated (`--set backup.age_recipients=age1pq1…,age1pq1…`),
  or the same path repeated (`--set backup.age_recipients=a --set backup.age_recipients=b`).
  `path=` is the empty list. Elements cannot be empty or contain a comma.

## Guided setup

`stratum guide` lets a model in a harness you already use propose configuration values. `stratum` starts no model and sends nothing anywhere but to your node; it describes, checks and applies.

```console
$ stratum guide describe --json > description.json   # give this to your model
$ stratum guide check proposal.json --plan plan.json  # dry run; writes the plan
$ stratum guide apply plan.json                       # shows the changes with the question, applies
```

A proposal is `{"stratum_proposal": 1, "changes": [{"path": "membership.max_tenants", "value": 12}]}` and is treated as untrusted: it may set only `node.name`, `membership.max_tenants`, `membership.invitations_enabled`, `membership.invitation_ttl_secs`, `membership.steward_invitation_ttl_secs`, `membership.removal_grace_days`, the `limits.*` fields other than the two `limits.egress_bytes_*` limits, `runner.max_concurrent_jobs` and `runner.max_concurrent_jobs_per_tenant`, never a secret, never a string with a control, text-direction or zero-width character, and nothing the node's own validation refuses. The public origin, browser origins, stewards, listen address, directories, backup recipients, secret references, federation egress and the `egress.*` switches and byte limits stay with `stratum config apply --set`.

A plan applies only to the configuration it was checked against. `guide apply` writes the changes to standard error with the question; to apply without being asked, pass `--plan-sha256` with the value `guide check` printed, then `--yes`.

The description holds the node's name, membership settings and limits, and no secret. The current values of the reserved fields describe your host (addresses, directories, backup recipient keys) and are included only with `--include-reserved`. Run against a live node in part: no model was involved, and the cases the host run did not show are listed in the repository's roadmap.

## `stratum connect`

`stratum connect` is the operator's half of a guided deployment (the host half is `stratum-deploy`, run as root on the host). **Pre-release: nothing here has been run over a real `ssh` or on a host.** It never sees the bootstrap token, and your key never leaves your machine.

```console
$ stratum connect --prepare                      # before the host flow: make the key file here
$ stratum connect --ssh me@host.example \
    --expect-node did:nostr:<node> --admin-port 7460 --gate-port 7461 \
    --exchange /run/stratum-deploy/<instance>    # the line the host flow prints
```

It uses the system `ssh` and your own ssh configuration (keys, agent, host keys, jump hosts); stratum implements no SSH and there is no `--ssh-option`, so nothing here can switch host-key checking off. Every remote command runs as your login and needs no root.

1. It compares its clock with the host's (`ssh ... date -u +%s`) and refuses beyond 30 seconds, printing both times.
2. It opens an `ssh -L` forward from a Unix socket in a private directory (mode 0700, made for this run) to the node's loopback admin port, and reads `/readyz`. A node other than `--expect-node` is refused before anything is signed. The pin is a label check, not authentication: the trust anchor is the ssh host key.
3. Until the host has written `settled.json`, no signed request is sent through the forward (see the crate page). On an unclaimed node it reads `challenge.json` (a regular file, at most 64 KiB, no unknown member, version 1), checks that it names this node, this key, this admin port and the host's own claim URL, re-derives the initial configuration from the change list with this client's own seed and compares the hash, then shows you the node, your key, the origin, the name, the backup recipient, the hash and the configuration diff, says there is no rebind, and asks. It signs only then, and writes `authorization` by a temporary name and a rename. It waits for `result.json`, compares it with your key and the node, and checks `/readyz` through the forward.
4. `--yes` alone does not sign. A claim is signed without a question only if you also pass `--expect-config-sha256 <hash>` and the claim binds exactly that hash (the host flow prints it). Without a terminal the same applies.
5. On a claimed node it never asks for a challenge. One signed read-only request shows whether this key is the administrator; if not it refuses and, when the host's `result.json` names the other DID, names both.
6. It then waits for the node to answer as a claimed node (`ready`, or `degraded` when only the work plane is down), makes the first backup through the forward (the manifest is verified as `stratum backup` does it) and prints how to copy it off the host (the backup is inside the node's volume: `sudo stratum-instance <instance> node cp node:<path> - > <name>.tar` on the host, as your login, then `scp`), creates a first invitation with `--invite <DID>` (or asks for a DID at a terminal) and prints the `stratum join` line, and ends with the node's status and a pointer to `stratum guide`. `stratum tui` is a separate command and is not printed here.

`--local` runs on the host itself. Before it generates or uses a key it warns that a key on the host can be read by root and by anyone with console access, and asks you to type a phrase; without a terminal it refuses.

Not built: a TCP fallback for a host that forbids Unix socket forwarding (the command stops with the remedy), and an age identity made by `--prepare` (it tells you to make one with `age-keygen -pq` on your machine).

## `stratum tui`

```sh
stratum tui --ssh alice@host.example --exchange /run/stratum-deploy/<instance> \
    --key-file ~/.config/stratum/operator.key       # with the host check (exchange line from the host flow)
stratum tui --ssh alice@host.example --key-file ~/.config/stratum/operator.key   # no host check; the screen says so
stratum tui --expect-node did:nostr:<hex> --key-file operator.key   # node on this machine
```

The terminal interface has twelve screens. Status, Members, Invitations,
Backups, Federation, Workspace, Audit and Upgrade use the same read functions
as `stratum status`, `member list` and the rest. System and Activity show
[telemetry](#hardware-panels). Press `A` for Applications. Use `j` and `k` to select, Enter to review withdrawal or reapproval and `y` to sign the catalogue change.
[Coding](#coding) launches a separate process after confirmation.
Use `1` to `9`, `0`, `C`, `A` or Tab to change screen, `j`/`k` to
scroll, `r` to refresh, `c` to reconnect the ssh forward and check the node
again, `?` for help, `q` or Esc to quit. It needs a terminal of 80 by 24 and
refuses `--json`, `TERM=dumb` and a pipe, naming the plain commands to use.
Requests run on a worker thread, so a node that does not answer never stops
`q` working; an unreachable node is retried after 5 s, doubling to 60 s.

- **Trust.** Before the screen opens, the node's DID is pinned: by
  `--expect-node`, by an earlier answer recorded in
  `~/.config/stratum/known-nodes` (keyed by the ssh destination, or by the URL
  without `--ssh`), or, on a first sighting, by your yes to a question showing
  the destination and the DID. Without a terminal, or without a yes, it
  refuses and records nothing. A recorded DID is never overwritten; a different
  one is a refusal naming both. Before every signed request the unsigned
  `/readyz` is read again, and a different DID sends nothing signed and shows
  `DISCONNECTED`. The Status screen says how the DID was pinned and that this is
  a label check: the ssh host key is what identifies the host. The `known-nodes`
  directory must not be writable by group or other.
- **The host check (`--ssh` only), two modes.**
  - With `--ssh --exchange DIR` (the option and value `stratum connect` takes)
    the TUI takes the node account from `settled.json` in that directory and
    runs `stratum-deploy check-node` on the host over ssh, with `--admin-port`
    (default 7460), before the screen opens and again on every reconnect with
    `c`. It confirms that only the node account answers the admin port and that
    the node there is the pinned one. Any outcome but exit status 0 with the
    exact reply is a refusal: at the start the TUI does not open. On a
    reconnect the forward that was open is dropped, the header shows `REFUSED`
    with the reason, and nothing signed is sent (the automatic refresh and `r`
    do nothing) until a later `c` whose check passes. A reconnect that fails
    before the check, because ssh could not connect, keeps the old forward,
    unless a check has refused. From the screen the check runs with
    `BatchMode=yes` and what ssh writes goes to the status line, never over the
    screen. The Status screen shows `host check: passed at <time>`. The check
    is made at connect and at each reconnect, not before every request: between
    them only the DID read above covers a swap.
  - With `--ssh` and no `--exchange`, for a node that was not deployed by the
    host flow, no host check is made. The node is identified only by its DID,
    read again before every signed request. The TUI says so before the screen
    opens and on the Status screen (`host check: not made (no --exchange)`). A
    check that was asked for and failed is never turned into this mode.
  - Without `--ssh` there is no host check and no such line; `--exchange`
    without `--ssh` is refused.
- **`--debug-log FILE`.** Off by default, so the only file written without it
  is the `known-nodes` record. With it, one line per request: time, method,
  path, status or error class, duration. A signed request is marked
  `authorization=<redacted>` and no header value is ever written. The file must
  be a regular file of yours with mode 0600, and stops growing at 8 MiB.
- **Splash (`--no-splash`).** A start-up splash of about 700 ms plays inside
  the terminal guard, after the node DID is pinned and `/readyz` read, and then
  clears into the tabs. Any key skips it and `q`, Esc or Ctrl-C quit; an error
  or a DID mismatch ends it at once. The TUI refuses `TERM=dumb` and requires
  interactive input and output. It skips the splash with `--no-splash`,
  a non-empty `STRATUM_NO_SPLASH` or `NO_COLOR`, or a terminal smaller than 64 by 18. Colour
  is 24-bit when `COLORTERM` is `truecolor` or `24bit`, else 256 colours when
  `TERM` names them, else the 16 basic colours; `NO_COLOR` gives bold and
  reverse only.
- **Signals.** SIGTERM, SIGHUP and SIGQUIT restore the terminal and close the
  forward.

### Hardware panels

`[` and `]` select a host. The 3D views use `gemini-engine` with a
supersampled half-block renderer. Press `f` or Enter for detail and again
to return. `NO_COLOR` selects detail automatically. The camera moves
locally without increasing the rate of telemetry requests.

**9 System** draws one ridge per sensor channel, with the newest sample
on the right. The detail view shows each host's CPU and memory use, per-GPU load and VRAM,
temperatures, power draw, disk and network throughput where available.
A dash indicates a missing reading. The host label shows the age of the frame,
flags readings older than six minutes as stale and warns of clock skew.

**0 Activity** draws towers for CPU, memory and GPU load. When a peer opts
in, it adds active, error and stuck session counts and retained tool and
failure counts for today (UTC). Counts use a logarithmic scale. A missing
feed is labelled. The detail view charts the last 48 distinct hardware
samples seen during the session.
Where the receiver has recorded history, it also shows the last two hours
in 150-second intervals. Each interval shows peaks except for power, which
uses the mean. Blanks mark gaps and a dot marks zero. The charts show
hardware use only. Use Audit for node events.

The panels refresh every 15 seconds while open, backing off to 60 seconds
after errors. Help pauses polling, as does focus loss where the terminal
reports it. They read up to 16
Systemscape v1 frames and their history from `/run/telemetry` if that directory
exists, otherwise from `/var/lib/stratum-telemetry`. Opening frames signals
demand to an existing [telemetry daemon](../../docs/crates/stratum-telemetry.md)
and can resume traffic with its configured peers. Without frames, a Linux
host can still report aggregate CPU, memory, disk and network counters.

By default the reader runs on the `--ssh` destination, or on the local
machine when that option is absent. If a separate host collects telemetry,
add `--telemetry-ssh receiver.example` to the working TUI command. This
selects the source for both panels and leaves the admin connection alone.

The reader needs a shell, GNU coreutils and read access to the files, plus
`awk` for Linux counters. Remote reads use a fresh, non-interactive SSH
connection. Verify the receiver's SSH host key and set up batch login first.
The node DID check precedes the read. The receiver is identified by SSH,
and its readings depend on its own peer configuration. The client sends
no operator key or signed admin request to the receiver.

### Coding

Press capital `C`, choose with `j` and `k` or the arrow keys, then press Enter
to review. Press `y` to launch or Esc to cancel. With a local choice, the
client runs `codex`, `claude`, `opencode` or `agy` from your PATH in the
directory shown. The selected tool has your normal local permissions.
Exit it to return to the operator interface. Ctrl-C goes to the foreground
tool. If Stratum receives a stop signal during the hand-off, it sends
the tool group a hangup, then TERM after one second and KILL after three
seconds if the tool still runs.

For the workspace choice, add these flags to your usual `stratum tui` command.

```sh
--member-origin https://node.example --member-key-file ~/.config/stratum/member.nsec
```

This opens a separate `stratum attach` through the HTTPS member gate.
It requires an active membership and can start a workspace. It never
defaults to the operator key. If both files are supplied, Stratum rejects
matching public identities at startup. Select a work shell and run the tool you want
there. The TUI sends no commands into a running session. Detach with
Ctrl-b then d to return. See [workspace tabs](../../docs/guides/workspace-defaults.md).

## Bootstrap walk-through

A fresh node boots `unconfigured` and writes a single-use token to
`<state_dir>/bootstrap-token` (mode `0600`). Whoever can read that file is
the owner.

1. Create the operator key on the machine that will administer the node:

   ```sh
   mkdir -p ~/.config/stratum
   stratum key generate --out ~/.config/stratum/operator.nsec
   export STRATUM_KEY_FILE=~/.config/stratum/operator.nsec
   ```

2. Check the node is waiting to be set up (exit code 3):

   ```sh
   stratum status
   ```

3. Claim it, with any initial configuration (or none: without `--set` the
   seed configuration is committed unchanged). `stratumd` logs its node DID
   when it starts listening (`stratumd listening … node=did:nostr:…`); pass
   it as `--expect-node`:

   ```sh
   sudo -E stratum setup --token-file /var/lib/stratum/state/bootstrap-token \
       --expect-node did:nostr:<node hex> --set node.name=alpha
   ```

   With `--expect-node`, `stratum` sends nothing but `GET /readyz` until
   the node reports that DID, so the bootstrap token never goes to another
   node. **Without it, setup trusts whatever answers on the loopback port**:
   a local process that holds the port while `stratumd` is down would
   receive the token. `/readyz` is not signed, so the pin stops a wrong URL
   or a responder that does not know the DID, not an impostor that has
   learned it; Step 1 has no TLS.

   `stratum` derives the initial configuration itself: the seed text of
   `stratum-node-config` (the text of revision 0) with the `--set` changes
   applied. It asks the node for a preview of the same changes and stops
   unless the node's text and diff equal its own byte for byte, then shows
   its own diff and change list. `--show-text` also prints the whole text.
   It then asks the node for a challenge and checks the claim body before
   signing anything: it must name this key as claimant and the node DID
   reported by `/readyz`, must not have expired, must answer the challenge,
   must be based on revision 0, and its `config_sha256` must be the SHA-256
   of exactly that locally derived text, the text shown. The claim URL
   must be this client's own `/api/v1/bootstrap/claim` with method `POST`.
   It then shows the claim fields and asks for confirmation (or takes
   `--yes`). Because the text comes from the client's own copy of
   `stratum-node-config`, the client and `stratumd` must be built on the
   same version of it; if they differ, setup stops with exit 7 and signs
   nothing.

   The signed request, the claim body and the token are saved to the resume
   file (default `<key file>.setup-resume`, mode `0600`, created exclusively)
   before anything is sent. On success, `stratum` prints the administrator
   DID, the revision and the public-config hash, and deletes the resume file.

4. If the response is lost (a timeout, a dropped connection, a 5xx), rerun the
   same command. Because the resume file exists, `stratum` resends the
   identical signed request byte for byte, and a node that already committed
   the claim returns its stored result. The token is taken from the resume
   file, since the node deletes its token file once the claim commits. A 4xx
   answer deletes the resume file: the identical request can never succeed.
   With `--expect-node`, the saved claim must name that node and `/readyz`
   must report it before the saved request is resent.

5. Keep `stratum audit checkpoint` output somewhere the node cannot write.

### Key on another machine

If the operator key never touches the node's host, request the challenge
yourself and sign offline:

```sh
# On the node host: ask for a challenge for the operator's DID.
curl -s http://127.0.0.1:7460/api/v1/bootstrap/challenge \
    -H 'Content-Type: application/json' \
    -d '{"did":"did:nostr:<operator hex>","base_revision":0,"changes":[]}' \
    | jq -j .claim_body > claim.json

# On the key's machine: sign the exact bytes for the claim URL.
stratum sign-challenge --claim-body-file claim.json \
    --expect-node did:nostr:<node hex> \
    --url http://127.0.0.1:7460/api/v1/bootstrap/claim
```

`sign-challenge` refuses a body that names another claimant, a node other
than `--expect-node` (taken from `stratumd`'s start-up log, never from the
file), or has expired, and it signs only for `/api/v1/bootstrap/claim`. It
cannot check the configuration hash or base revision offline: those are
signed as the node issued them, so review the challenge response before
signing, or use `stratum setup`, which checks them.

Then send `claim.json` verbatim to the claim URL with the printed
`Authorization` header, `Content-Type: application/json` and the token in
`Stratum-Bootstrap-Token`. The header is valid for 60 seconds around its
creation time. The claim body must not gain a trailing newline (`jq -j`
writes none); `sign-challenge` warns if the file ends in whitespace.

## Tenant walk-through

The administrator issues the invitation and passes on the printed line:

```sh
stratum invite create did:nostr:<tenant hex> --expires-in 7d
```

The tenant creates a key once, then joins with the identifier, node DID and
origin from that line:

```sh
stratum key generate --out ~/.config/stratum/me.nsec
export STRATUM_KEY_FILE=~/.config/stratum/me.nsec
# Over TLS to the public origin. On the node's own host, add
# STRATUM_CONNECT=127.0.0.1:7461 to use the gate's loopback listener.
export STRATUM_ORIGIN=https://stratum.example
stratum join --invitation <id> --node did:nostr:<node hex>
```

`join` fetches the node's admission notice and stops, signing nothing,
unless the node it reached reports the DID the invitation names, the origin
given, and a notice whose SHA-256 (computed over the text received) equals
both the hash the node reports and the hash of the notice this client was
built with. It shows the notice and asks for confirmation (a terminal is
required unless `--yes`), redeems the invitation with an admission claim
signed by the tenant's key, waits up to `--wait-secs` (default 120) for the
pod to be provisioned, showing the node's last error if it reports one, then
writes a probe resource in the pod, reads it back, deletes it, writes the
public profile document (below), and confirms. It prints the pod URL,
`<origin>/pods/<tenant hex>/`, and the profile's URL.

If the connection fails after the redemption was sent, `join` resends the
identical signed request once, and the node returns the response it stored.
Rerunning `join` after any partial run is safe: it asks the node for the
tenant's operation first, and a tenant who is already a member continues
from where the last run stopped without redeeming again. Exit 8 means the pod
was not provisioned in time; rerun the same command. A key whose membership
was removed or cancelled is not a member: with a new invitation, `join`
redeems it and the key joins again under a new generation with an empty pod,
once the operator has purged its old pod data (until then the node refuses
with `pod_data_present`, exit 36).

### The public profile

Every member's pod can hold one document anyone may read without a
signature: `/pods/<pk>/profile/card.jsonld`, plain JSON-LD stored as
`application/ld+json`, saying which key owns the pod. Your WebID is the card's
address with `#me`: `https://<node>/pods/<pk>/profile/card.jsonld#me`.

```json
{
  "@context": {
    "foaf": "http://xmlns.com/foaf/0.1/",
    "owl": "http://www.w3.org/2002/07/owl#"
  },
  "@id": "#me",
  "@type": "foaf:Person",
  "owl:sameAs": {
    "@id": "did:nostr:<pk>"
  }
}
```

Beside it, `profile/card.jsonld.acl` (also JSON-LD) gives you read, write and
control and everyone read, on the card only. `join` writes both while the
member is still `provisioned`, before confirming; `stratum profile init` does
the same for a member admitted earlier. Each reads before it writes, and
creates only with `If-None-Match: *`, so an interrupted run resumed writes
nothing twice and a repeat sends no write at all.

You may customise the card, for example:

```json
{
  "@context": {
    "foaf": "http://xmlns.com/foaf/0.1/",
    "owl": "http://www.w3.org/2002/07/owl#",
    "rdfs": "http://www.w3.org/2000/01/rdf-schema#"
  },
  "@id": "#me",
  "@type": "foaf:Person",
  "owl:sameAs": { "@id": "did:nostr:<pk>" },
  "foaf:nick": "ada",
  "rdfs:comment": "Hello from stratum.example.",
  "foaf:homepage": { "@id": "https://example.org/ada/" }
}
```

A customised card is left alone, and is served by the gate, only while it
names you and no one else under a strict rule (it is checked as JSON, not
by a JSON-LD processor): the subject is `#me`; the context declares only the
usual prefixes (`foaf`, `owl`, `rdfs`, `dct`, `schema`, `vcard`, `solid`,
`pim`, `ldp`, `cid`, `lws`, `xsd`) with their usual IRIs; every property is
a prefixed name such as `foaf:nick`; `owl:sameAs` holds `{"@id": …}`
references, with yours under `#me` at the top level; no member name repeats;
no other `did:` identifier appears anywhere; and no key material or
`@graph`, `@reverse`, `@included` or other `@`-keyword appears. It must also
be stored as `application/ld+json` within 64 KiB. `stratum profile show`
prints `names owner: yes` or `no` from the same rule. An existing ACL is
never changed. A card that does not qualify is reported and left alone, with
no ACL written: `join` carries on, `profile init` exits 7, and
`profile init --replace` replaces it with the standard card, only if it has
not changed since it was read.

A card written before 0.1.0-alpha.16 at `profile/card` (Turtle) is no longer
published. `profile init` notes it when it is still there and tells you how
to remove it (`stratum pod rm profile/card --yes`, and the same for
`profile/card.acl`); it never deletes anything itself. Under `--json` the
report has `"legacy_card": true`.

The node serves the card unsigned while you are `provisioned`, `active` or
`suspended`, if the ACL makes it public. Suspension does not create or
repair one: a member who never wrote a card, deleted it or made it private
has none, and `stratum profile show` reports "no public profile".

### When the gate refuses

A suspended member's signed requests, and every signed request to their pod,
are refused with `suspended` (exit 34) on `pod`, `profile init` and
`export`; an export stops and leaves no archive. `join` by a suspended key
stops before showing the notice and redeems nothing (exit 7, naming the
suspension). A pod over its quota refuses
`PUT` with `insufficient_storage` (exit 30); reading and deleting still work.
A gate that has not heard from the node's controller in time refuses pod
requests with `gate_unavailable` (exit 26, as it does while writes are paused
for a backup), and one that cannot reach the pod server with
`pod_unavailable` (exit 38); neither forwards the request, so it can be
retried. Each prints a `hint:` line saying what to do.

Then write, read and export:

```sh
printf 'hello\n' > note.txt
stratum pod put private/note.txt note.txt
stratum pod get private/note.txt -o copy.txt
stratum pod acl get                # the root ACL
stratum export -o pod.tar.zst
```

### Export

`stratum export` walks your own pod from `/pods/<pk>/` and fetches the root
ACL `/pods/<pk>.acl`. Each child a listing names is resolved against the
listing's own address and followed only if it is on the canonical origin,
passes the path rules above, is in your own pod and lies under the container
listed; anything else (another pod, another origin, a `.` or `..` segment)
is skipped and reported. Redirects are never followed. For every container
and resource it asks for the ACL beside it (a 404 means there is none) and
records which exist. Nothing is fetched twice.

It writes a tar archive compressed with zstd that unpacks to
`pods/<pk>/…` (containers as directories) and `pods/<pk>.acl`, byte for byte
as stored, and beside it `<archive>.manifest.json`: every entry's path,
kind, size, SHA-256 and content type, the ACLs that exist, the archive's own
size and SHA-256, and what changed, vanished or was skipped. The export is not
a snapshot: after the walk it asks again for each resource's entity tag and
each container's listing and reports what changed or vanished meanwhile
(exit 9; both files are still written). The walk stops with an error at
100,000 entries or 64 GiB.

Both files are written under temporary names beside the target (mode
`0600`) and moved into place when complete: the archive first, then the
manifest. The manifest is the commit point, so a manifest beside an archive
always describes that archive. An archive with no manifest beside it is an
export that did not finish; run it again. Without `--force` nothing is ever
replaced, not even a file that appears at either name while the export runs
(another export to the same name, say): the export fails, and an archive it
had already placed is withdrawn. With `--force`, the old manifest is set
aside before the archive is replaced and put back if the archive cannot be
moved. Two files cannot be replaced in one atomic step, so a failure or a
crash between the two moves leaves an archive with no manifest (and perhaps
a hidden `.<archive>.manifest-old-…` file), never an archive beside a
manifest that describes something else. Forced exports run at the same time
to the same name are not coordinated. `stratum` does not read the manifest
back; to check an archive against it, compare `sha256sum <archive>` with the
manifest's `archive.sha256`.

## Applications

An application is a container image the administrator approved with a
manifest: the containers of your pod it asks for, `Read` or `Read` and
`Write` on each, never `Control`. Installing it gives it a key of its own,
held by the node, which signs only its jobs' requests, only inside the
containers you grant.

```sh
stratum app catalogue
stratum app install 0123456789abcdef0123456789abcdef --schedule 86400
```

`app install` creates the installation, then checks the grant the node
offers: it renders the authorisations again from the manifest and the
application's key, and refuses unless every byte and hash matches. For each
granted container it reads the ACL that governs the container now (its own,
or the nearest ancestor's; only a 404 moves the search up a level) and builds
the container's new ACL:

- your own authorisation on the container, with `Read`, `Write` and
  `Control`;
- every authorisation of the container's own ACL, unchanged;
- from an inherited ACL, each authorisation whose `acl:default` reaches the
  container, copied onto it with the same agents and modes, so everyone
  keeps exactly the access they had; one that reached the container only by
  `acl:accessTo` never applied to it and is not copied;
- the offered authorisation: the application's key, `acl:default` on the
  container, the manifest's modes.

If the governing ACL holds a statement the client does not evaluate (an
`acl:agentGroup`, an `acl:origin`, an `acl:condition`, an agent class other
than `foaf:Agent`, any other predicate or type, or a document that is not
Turtle), it refuses and names it (exit 44), and writes nothing. It also
refuses any ACL that would give the application `Control`, including through
a `foaf:Agent` rule.

It prints, for each container, the diff of its ACL; then you, the
application, its version and image ID, the application's key, and this
statement: the node's operator has root on the host and can read workspaces,
the tenant daemon's data and backups. Then it asks (`--yes` answers for you).

For each container it then checks that the installation is still
`pending_consent`, reads the governing ACL again and starts again if its
entity tag changed, writes the new ACL with `If-Match` (or
`If-None-Match: *` where the container had no ACL of its own), starts again
on 412, and reads the ACL back, comparing the parsed statements with what it
wrote. Only when every container matches does it send consent with the
offered grant's hash. If a read-back differs, the installation stops being
`pending_consent`, or the node refuses consent, it removes every ACL whose
read-back matched: an ACL it created is deleted and one it replaced gets its
earlier bytes back, each only if it is still what was read back (exit 42; an
ACL that failed read-back is left in place and named so a concurrent editor's
ACL is never overwritten, and anything else it could not remove is listed). A
change to an inherited ACL between the reread and the
write is not detected: `If-None-Match` protects only the new ACL.

Declining leaves the installation `pending_consent` with nothing written;
the printed operation ID, given back with `--operation-id` and the same
flags, continues it.

The same continues an install that stopped with exit 45 or 46 after the
node recorded the consent (it was still preparing the workspace or the
application's key). The node then answers the create with the installation
as it is, `active`. The client accepts that only for the application,
schedule and workspace the command names, reads each granted container's
ACL back and requires the offered authorisation in it, writes nothing,
sends the same consent again for the node's answer, and prints the
workspace slot and its usable size (exit 0). If an ACL no longer holds the
grant it says which and exits 42; for an installation the command does not
describe it exits 7.

`app withdraw` withdraws the installation (the node disables its key and
stops its jobs; its gate and proxy refuse the key within 310 s), then edits
the installation's authorisation out of each granted container's ACL with
`If-Match`, reads it back, and reports each container cleaned as soon as it
is. Every other statement in the ACL stays. Until every container is
reported, every `stratum app` command prints the pending cleanup and how to
finish it with `stratum app cleanup`; the pending list is the node's, so it
survives a restart of the node or of this machine. While your membership is
suspended the tenant routes refuse (exit 34) and nothing is shown; it is
shown again after you are resumed.

## Calendar schedules

*First slice of Step 4f, released in `0.1.0-alpha.13` and run on a host
([record](https://github.com/DreamLab-AI/stratum/blob/main/docs/evidence/step-4/step-4f-slice-1-host-run.md));
time zones are not yet run on a host.* An installation can run on a calendar instead
of an interval:

```sh
stratum app install 0123456789abcdef0123456789abcdef --calendar "30 6 * * 1-5"
stratum app schedule <installation> show
stratum app schedule <installation> set --calendar "0 */6 * * *" --missed skip
stratum app schedule <installation> pause
stratum app schedule <installation> resume
stratum app run <installation>
```

- **Five cron fields, read in UTC**: `minute hour day-of-month month
  day-of-week`, each `*`, a number, a list `a,b`, a range `a-b`, or a step
  `*/n` or `a-b/n`. Day of week is 0 to 6, Sunday 0. Names, `@` macros, a
  sixth field, `L`, `W`, `#`, `?` and 7 for Sunday are refused, and so is a
  schedule that restricts both day fields. The schedule is parsed by the
  node's own parser as the command line is read: a refusal is exit 64, names
  the rule, and nothing is sent.
- **UTC, or an IANA zone.** Fields are read in UTC on install unless `--tz Europe/London`
  (the database's own spelling) names a zone, and then follow that zone's
  clock changes: a time that does not exist runs once, at the change, and a
  time that happens twice runs once, at the earlier instant.
- **At most the latest missed run.** After the node was down, or while you
  were suspended, one run is made up: the latest. `--missed skip` drops even
  that one if it is more than 300 seconds old; `--missed run-latest` is the
  default. An application may allow only `skip`.
- **Never two runs at once.** A run still going when the next is due delays
  it, and `app run` is refused (`conflict`, exit 14) while another job of
  the installation is waiting or running.
- **The preview** of `app install --calendar`, and of `app schedule … set`,
  prints the next three runs in UTC and the missed-run rule before it asks.
- **Refusals by the node**: exit 58 for a schedule that runs more often than
  the node or the application allows (`schedule_too_frequent`), or that
  cannot be what was asked (`schedule_fixed`: an installation made manual or
  on an interval keeps that for life); exit 59 at install when you already
  hold the most installations the node allows a member (`member_limit`).

The full account, for members, authors and administrators, is in the
repository's `docs/guides/scheduled-jobs.md`.

## Steward invitations

A node's administrator may list other keys in `membership.stewards`, such as
a forum administrator's. A steward may issue invitations, nothing else, and
never more than the free capacity: `membership.max_tenants` less the members
holding a slot and the invitations still outstanding.

```sh
stratum --key-file steward.nsec steward invite did:nostr:<64 hex> \
  --origin https://stratum.example --expires-in 12h
```

It prints the invitation, the subject, the expiry, the node and the link
`https://stratum.example/#/join/<invitation>`, which the invitee opens with
a signing extension holding their key (or they run `stratum join` with the
invitation and node). A resend with the printed `--operation-id` returns the
same invitation. A steward invites new keys only: not its own key
(`self_invitation`, exit 61), not a key whose membership the administrator
ended, removed or cancelled (`subject_removed`, exit 62: only the
administrator can invite it again), and not a member (`subject_is_member`,
exit 63). The steward cannot revoke, list or suspend; the
administrator does that. Removing a key from `membership.stewards` stops its
next request, even when the same apply needs a restart; invitations it issued stay redeemable until they expire or the
administrator revokes them.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success; for `status`, the node is `ready` |
| 1 | Local failure: a key, token or resume file, the clock, or writing output |
| 2 | The node could not be reached, or `attach`'s terminal stream was cut |
| 3 | `status`: the node is `unconfigured` |
| 4 | `status`: the node is `degraded` |
| 5 | The node's response does not follow the API contract (including an oversized body) |
| 6 | Previewed but not applied: no confirmation |
| 7 | A local check refused the node's answer (claim body, backup manifest, admission notice, join probe, an answer naming another member or state, an offered grant that is not the one the manifest renders), a profile card that does not name you, or an ACL that would give an application `Control` |
| 8 | A bounded wait ran out: `join` (the pod was not provisioned within `--wait-secs`; rerun to continue), `member suspend --wait` (still `enforcing`) or `memory remote` (no answer within `--wait-secs`; `memory remote show` reads it later) |
| 9 | `export`: the archive was written, but entries changed, vanished or were skipped |
| 10 | `bad_request` |
| 11 | `unauthorized` |
| 12 | `forbidden` |
| 13 | `not_found` |
| 14 | `conflict` (stale revision, already bound, operation conflict) |
| 15 | `payload_too_large` |
| 16 | `unsupported_media_type` |
| 17 | `invalid` (HTTP 422 on configuration, 400 with a `field` for an application's manifest), or a preview with validation errors |
| 18 | `too_many_challenges` |
| 19 | `backup_refused` |
| 20 | `internal` |
| 21 | A server error code this client does not know |
| 22 | `request_timeout` |
| 23 | `capacity_exhausted` |
| 24 | `invitation_refused` |
| 25 | `invitations_disabled` |
| 26 | `gate_unavailable` (writes are paused, or the gate has not heard from the node's controller in time; nothing was forwarded) |
| 27 | `too_many_requests` |
| 28 | `misdirected_request` (the `--origin` is not the node's) |
| 29 | `method_not_allowed` |
| 30 | `insufficient_storage` |
| 31 | `precondition_failed` (`--if-match` or `--create-only` did not hold) |
| 32 | `bad_gateway` (the gate got no valid answer upstream) |
| 33 | `gateway_timeout` (the gate's upstream did not answer in time; read before writing again) |
| 34 | `suspended` (the membership the request depends on, yours or the pod owner's, is suspended) |
| 35 | `archive_required` (`member remove` needs an archive from the current suspension) |
| 36 | `pod_data_present` (the key's earlier pod data has not been purged) |
| 38 | `pod_unavailable` (the pod server cannot be reached, or the node has no pods or no canonical origin yet) |
| 39 | `workspace_unavailable` (the installation asked for a workspace and the node has no slots, or none free) |
| 40 | `application_unavailable` (the application is withdrawn or disabled) |
| 41 | `image_absent` or `image_has_volumes` (approval found the image missing from the tenant daemon, or declaring a volume) |
| 42 | `app install`: an ACL did not read back as written, or consent was refused (by the node, or because the installation stopped being `pending_consent`); what was written was removed |
| 43 | `app withdraw` or `app cleanup`: the ACL cleanup is still pending for at least one container |
| 44 | An ACL the client would have to rewrite holds a statement it does not evaluate; nothing was written to it |
| 45 | `runner_unavailable` (the node's runner could not be reached or refused. An approval stored nothing. A consent may have been recorded: the client says which, and `app install` again with the same `--operation-id` finishes it) |
| 46 | `signer_unavailable` (an installation's create or consent was recorded, but the signer has not yet made or enabled its key. After an install, `app install` again with the same `--operation-id`, or `app list`, finishes it; after a consent the node keeps trying and `app show` reports when it is active) |
| 47 | `workspace_present` (the key's earlier workspace has not been wiped; `member wipe-workspace` clears it) |
| 48 | `workspace_in_use` (a container of the slot's owner, or one mounting the slot, still exists; the wipe did not start) |
| 49 | `workspace_wipe_incomplete` (the wipe stopped at an entry it could not remove; each blocked entry is printed, and the same command resumes it) |
| 50 | `workspace_mismatch` (a slot's marker or filesystem is not what the request expects; the slot is quarantined) |
| 51 | `guide check` or `guide apply`: the proposal or plan file was refused by a local check (an unknown member, an unknown, reserved or repeated field, a value of the wrong type or with the shape of a secret, a plan changed after it was written); nothing about it was sent |
| 52 | `guide apply`: the plan is stale (the node or its configuration is not what the plan was checked against); nothing was applied |
| 53 | `memory remote`: the granting node answered `refused` (no live grant for this key, grantor and namespace, the grantor not active, or a request that did not verify; it does not say which) |
| 54 | `memory remote`: `stale` (the signed request was more than 60 seconds old or ahead on arrival) |
| 55 | `memory remote`: `busy` (over 30 requests a minute on the grant) |
| 56 | `memory remote`: `unavailable` (the grantor's memory could not be read) |
| 57 | `memory remote`: no answer within 120 seconds of sending |
| 58 | `schedule_too_frequent` or `schedule_fixed` (the schedule runs more often than the node or the application allows; or the installation has no calendar schedule to change; or the application allows only `--missed skip`. Nothing was stored) |
| 59 | `member_limit` (you already hold the most installations the node allows a member, counting those waiting for consent. Nothing was stored) |
| 60 | `no_capacity` (`steward invite`: every slot is held by a member or promised to an outstanding invitation. Nothing was stored) |
| 61 | `self_invitation` (`steward invite` named the steward's own key. Nothing was stored) |
| 62 | `subject_removed` (`steward invite` named a key whose membership the administrator ended, removed or cancelled; only the administrator can invite it again. Nothing was stored) |
| 63 | `subject_is_member` (`steward invite` named a key that is a member already. Nothing was stored) |
| 64 | Invalid command line, a calendar schedule the parser refuses included; nothing was sent |
| 65 | `app secret`: a secret was refused, locally (the node's signature over its secret recipient did not verify, or the name is not one the application declares) or by the node (`secret_undeclared`, `secret_invalid`, `secret_stale`); nothing was stored |
| 66 | `app secret list`: a secret the application requires has no value (never set, deleted, or lost in a restore); the list was printed |
| 67 | `terms_changed`, or the client's own check of the egress terms found them not to be the ones shown; nothing was consented |
| 68 | `app egress`: you consented to destinations and none is in force now; the list was printed |

Codes 0 to 22 and 64 are as published in Step 1; 8, 9 and 23 to 33 were added
in Step 2, 34 to 36 and 38 in Step 3a (`pod_unavailable` exited 21 before
38 was given to it), 39 to 50 in Step 3b, 51 and 52 with guided setup, 53 to 57 in Step 4e, 58 and 59 with
calendar schedules (Step 4f, slice 1), 60 to 63 with steward invitations (forum tier) and 65 to 68 with secrets and egress consent (Step 4f). Code 37 is unassigned: an
earlier pre-release gave it to `lease_expired` when that was only the gate's
log name for a decision. `lease_expired` is now the pod proxy's answer to a
job; it and the other codes only a job or the controller meets
(`lease_revoked`, `outside_grant`, `lease_starting`, `busy`,
`pod_auth_refused`, `key_disabled`, `no_window`, `outside_pod`,
`payload_rule`, `container_identity_conflict`, `create_expired`) have no exit
code and fall to 21. Server errors are printed as
`code: message`, with any validation errors listed below and, for
`suspended`, `archive_required`, `pod_data_present`, `gate_unavailable`,
`pod_unavailable`, `insufficient_storage`, `app_forbidden`,
`rate_limited`, `workspace_unavailable`, `application_unavailable`,
`image_absent`, `image_has_volumes`, `runner_unavailable` and
`signer_unavailable`, a `hint:` line (the `hint`
member under `--json`); exits 42, 43 and 44 carry a hint too. Text from the node has control characters escaped. On a
pod route the pod server's own error bodies are not in the error envelope;
they are named after their HTTP status (`not_found: HTTP 404 from the pod
server`) and never echoed.

## Secrets

The operator secret is read into memory that is zeroised afterwards and is
never printed, logged or put in an error, in any encoding; it is never sent
to the node either. The bootstrap token is never printed: once read, every
line `stratum` writes, including error text and JSON that came from the
node, has the token (in either letter case, and its base64 forms) replaced
by `<redacted>`, so a node that echoes it back cannot make the CLI show it.
The claim result is printed from its checked fields only. Every
`Authorization` value `stratum` signs is redacted in the same way (the token
after the `Nostr` scheme word becomes `<redacted>`, in any letter case and
wherever it starts), so a server that echoes one back cannot make the CLI
print it. Every signature stays registered until the process exits, so a
header quoted much later, such as a provisioning error shown after many
polls, is still caught. Both are checked
by the test suite, which runs every command, including failures and nodes
that reflect the token, and searches the captured output for the secret in
hex, `nsec`, bech32 payload and base64 forms, and for the token.

Key, resume, token and claim body files are opened once with `O_NOFOLLOW`
and `O_NONBLOCK`, and their type, mode and (for the key and resume files)
owner are checked on the open descriptor, so a symbolic link or a FIFO
swapped in at the path is refused without blocking. The key and resume
files must belong to the user running `stratum`, except under root, so
`sudo -E stratum setup` works with the operator's own key file. A resume
file written under `sudo` belongs to root: rerun the resend with `sudo` too.

Key and resume files are written to a hidden temporary file in the same
directory (`.<name>.tmp-…`, mode `0600`), synced, and only then moved to
their final name with a move that never replaces an existing file
(`renameat2(RENAME_NOREPLACE)`, or a hard link where that is unsupported).
An existing file is never overwritten, and a process killed mid-write leaves
at most the hidden temporary file, never a partial key or resume file.

## Public origin

With an `https://` origin and no `--connect`, tenant commands open TLS to
the origin's own host and port:

```sh
export STRATUM_ORIGIN=https://stratum.example
stratum pod ls
stratum attach
```

- **TLS 1.3 only**, with `rustls` and the `aws-lc-rs` provider. A server
  that offers only TLS 1.2 is refused.
- **Certificates are always verified** against the Mozilla roots built into
  the binary and the origin's host name. `--ca-file` swaps the root set for
  a private authority's; there is no way to skip verification.
- **Hybrid key exchange preferred.** `X25519MLKEM768` is offered first. A
  server without it gets a classical group; TLS 1.3 authenticates the
  negotiation, so only the server itself can cause that. With
  `--require-hybrid` the client offers the hybrid group alone and refuses a
  server without it, so a command that succeeds ran under the hybrid group.
- **The same request as on loopback.** `Host` is the canonical authority and
  the signature covers `<origin><path>`, which is what the node's gate
  checks against its configured `node.canonical_origin`. The gate trusts no
  forwarded header.
- A handshake failure exits 2, names the reason, and sends no request.
- **`attach` says when its stream was cut.** It exits 0 only after the
  node's WebSocket Close frame or a clean TLS close; a dropped connection or
  a truncated stream exits 2. Opening the stream has one 30-second deadline.
- **`attach` says whether it reused your workspace worker.** From
  `0.1.0-alpha.24`, when the node tells it, `attach` writes one line to
  standard error before the stream opens, in every output format:
  `workspace worker: reused`, or `workspace worker: new (started or replaced
  for this attach)`. A node before alpha.24 does not say, so nothing is
  printed (unknown is not "new"). Standard output stays the terminal's, so
  `--json` adds no JSON line to it. Library users read
  `AttachTicketResponse::reused`, an `Option<bool>`.

Administrator commands (`--url`) stay on loopback plain HTTP: the
administrative API is not served through the public origin.

For the operator, the tunnel connector runs on the node's host, points at
the gate's loopback listener (`http://127.0.0.1:7461`) with the `Host`
header left as the public name, and the node opens no inbound port. See the
[client reference](https://github.com/DreamLab-AI/stratum/blob/main/docs/crates/stratum-node-cli.md#public-origin).

## Library

The binary is a thin `clap` front end over the `stratum_node_cli` library,
which exposes the commands (`Session`), key files, `--set` parsing and the
exit codes so they can be tested and reused:

```rust
use stratum_node_cli::{exit, parse_changes, GateTarget, KeyExchange, LoopbackUrl, TlsOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url: LoopbackUrl = "http://[::1]:7460".parse()?;
    assert_eq!(url.join("/readyz"), "http://[::1]:7460/readyz");

    // A tenant target over TLS, refusing anything but the hybrid key exchange.
    let strict = TlsOptions::new().with_key_exchange(KeyExchange::RequireHybrid);
    let target = GateTarget::over_tls("https://stratum.example".parse()?, strict)?;
    assert_eq!(target.origin().url("/pods/"), "https://stratum.example/pods/");

    let changes = parse_changes(["node.name=alpha", "federation.egress_enabled=false"])?;
    assert_eq!(changes.len(), 2);

    assert_eq!(exit::for_server_code("conflict"), exit::CONFLICT);
    Ok(())
}
```

## Licence

AGPL-3.0-only. See [LICENSE](LICENSE).
