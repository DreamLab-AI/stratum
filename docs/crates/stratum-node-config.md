# stratum-node-config

The definition of a Stratum node's configuration file, `stratum.toml`. One static table describes every setting; validation, the commented starting document, the typed configuration, the public view and the schema served to the setup page are all derived from it. The crate also previews changes without applying them and computes the public-configuration fingerprint the node reports.

It is published on crates.io because both the node and the `stratum` client use it: during setup the client recomputes the preview itself and refuses to sign unless it matches the node's byte for byte. It does no filesystem, network, clock or environment access and never resolves a secret reference.

Diagrams and the register of known limits: [PUB-02](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/published-02-node-config.md) (PUB-02.10 for the Step 3b-2 fields). Where the removal grace and the quota are applied: [FLOW-04](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-04-member-lifecycle.md).

## What it provides

| Item | Purpose |
|---|---|
| `schema()`, `Schema`, `FieldDescriptor`, `ValueType`, `ApplyClass` | The field table. Each field has a dotted path, a type with any range, a default, a description and an apply class. `Schema` serialises as `{"schema_version": 1, "fields": [...]}` and produces the commented seed document with `seed_text()`. |
| `ConfigDocument` | A validated document: its exact text plus the effective configuration with defaults filled in. The only way to get one is to parse text that passes every rule, or to take one from a valid preview. |
| `Config`, `SecretRef` | Typed, infallible getters over a validated configuration. A secret reference names where a secret lives; it is never the secret and its debug output is redacted. |
| `preview`, `Change`, `Preview`, `FieldChange`, `REDACTED` | Apply a list of changes to base text and report the edited text, a unified diff, the changed fields in schema order, each change's apply class, the strictest class overall and every validation error of the result. |
| `PublicConfig`, `PublicHash`, `PUBLIC_HASH_VERSION` | The effective configuration without secret references, its canonical text, and its SHA-256 fingerprint. |
| `ValidationError`, `ValidationErrors`, `ValidationErrorKind`, `PreviewError` | Typed errors. Every problem in a document is reported, not just the first. |
| `SCHEMA_VERSION`, `MAX_DOCUMENT_BYTES`, `MAX_BACKUP_RECIPIENTS` | Schema version 1, the 256 KiB document limit and the 32-recipient backup limit. |

## The settings in schema version 1

| Setting | Default | Takes effect |
|---|---|---|
| `node.name` | `stratum` | live |
| `node.canonical_origin` | empty | redeploy |
| `node.browser_origins` | empty (feature off) | live |
| `node.session_browser_origins` | empty (feature off) | live |
| `listen.address` | loopback, port 7460 | restart |
| `storage.state_dir` | `/var/lib/stratum/state` | restart |
| `storage.backup_dir` | `/var/lib/stratum/backups` | restart |
| `backup.age_recipients` | empty (backups refused) | live |
| `secrets.pod_admin_key_ref` | empty | restart |
| `federation.egress_enabled` | `false` | live |
| `limits.max_body_bytes` | 262144 | restart |
| `limits.max_outstanding_challenges` | 16 | live |
| `membership.max_tenants` | 8 (1 to 10,000) | live |
| `membership.invitations_enabled` | `true` | live |
| `membership.invitation_ttl_secs` | 604800 (60 to 2592000) | live |
| `membership.stewards` | empty (steward route off) | live |
| `membership.steward_invitation_ttl_secs` | 86400 (60 to 604800) | live |
| `limits.max_pod_body_bytes` | 16777216 (up to 50 MiB) | live |
| `limits.admission_requests_per_minute` | 30 (1 to 6000) | live |
| `limits.min_pod_free_bytes` | 1073741824 (0 turns the check off) | live |
| `membership.removal_grace_days` | 30 (0 to 3650) | live |
| `limits.pod_bytes_per_tenant` | 10737418240, 10 GiB (0 means no limit) | live |
| `egress.external_enabled` | `false` | live |
| `egress.lan_enabled` | `false` | live |
| `egress.lan_cidrs` | empty (at most 16 private-space ranges; no range may hold an address the host holds) | live |
| `egress.actuation_enabled` | `false` | live |
| `limits.egress_bytes_per_lease` | 268435456, 256 MiB (1 to 1 TiB) | live |
| `limits.egress_bytes_per_tenant_day` | 1073741824, 1 GiB (1 to 1 TiB) | live |

The six membership and pod settings above were added in Step 2, and `membership.removal_grace_days` and `limits.pod_bytes_per_tenant` in Step 3a, all without a new schema version; because the public-configuration hash covers every field with its default filled in, every node's hash changes when it is upgraded. Step 3b-1 adds no field. `Config::removal_grace` turns the grace into a duration and `Config::is_over_quota` is the one definition of over quota: the limit is above zero and the pod's size is strictly above it. The node fixes the grace when a member is removed or cancelled and never gives less than 120 seconds, so `0` here still means 120 seconds there. `storage.state_dir` has no effect: the node's `--state-dir` argument is authoritative, because the state directory has to be known before the store holding the configuration can be opened, and the field's description now says so; the node neither drops the field nor checks it against the running directory. `node.canonical_origin` is what a node with pods signs tenant URLs over and hands to the gate and the pod server. `secrets.pod_admin_key_ref` is validated and not read, and its description says so: the node generates the pod admin key itself. `federation.egress_enabled` is validated but nothing acts on it yet.

## Invariants it holds

- A document must say `schema_version = 1`. Unknown tables and keys, wrong types, out-of-range values and broken field rules are all refused.
- `listen.address` is always a loopback address. The two storage directories must be absolute, normalised, different and not nested inside each other.
- `backup.age_recipients` accepts only post-quantum hybrid `age` recipients (`age1pq1…`), lowercase, with a valid checksum and key length, and at most 32 of them. The node's build fails if this limit and the signer's ever differ.
- A syntax error reports only a line and column; it never quotes the input, which could contain a secret reference.
- Preview is a pure function: the same base and changes give the same bytes on any machine. It edits values in place, keeps comments, blank lines and key order, keeps the document's line ending (LF or CRLF, decided by its first line break), and moves list comments with the element they belong to. A change that does not alter the effective value is dropped.
- The structured change list replaces secret references with `<redacted>`. The text diff stays faithful and shows the reference, which names a secret and is not one.
- The public fingerprint is SHA-256 over the line `stratum.public-config.v1` followed by a canonical text of every non-secret setting, defaults included, in a fixed encoding that does not depend on any TOML library. Changing a secret reference never changes it; changing anything else always does.

## What it deliberately does not do

- **No filesystem, network or secret access.** Reading and writing `stratum.toml`, storing revisions and resolving secret references are the node's job.
- **It does not decide when a change becomes active.** It reports apply classes; the node decides activation.
- **It does not fully check recipients.** Without the `age` implementation it cannot tell that a post-quantum key's internal values are well formed, so a structurally valid but unusable recipient passes validation and fails at the first backup.
- **It does not version its editing behaviour separately.** The client and the node must ship the same version of this crate for setup's byte-for-byte preview check to pass; the schema version alone does not guarantee that.
- **A document with mixed line endings** has its unedited lines rewritten with the ending of its first line break when an edit takes effect.
- **The public types are output-only.** `PublicConfig` and `PublicHash` can be serialised but not deserialised.

## Step 3b-2 additions

Step 3b-2 shipped in alpha.4. The [two-daemon trial](../evidence/step-3/step-3b2-host-trial.md) records the host checks. Six fields, each applied live, in schema version 1 (the public configuration hash changes through its field list):

| Setting | Range | Default | Meaning |
|---|---|---|---|
| `limits.job_max_cpus` | 1 to 64 whole CPUs | 4 | The CPU ceiling a manifest's `cpus` is checked against at approval and at launch (as millicpus, times 1000) |
| `limits.job_max_memory_bytes` | 1 MiB to 1 TiB | 4 GiB | The memory ceiling |
| `limits.job_max_pids` | 1 to 65,536 | 512 | The process-count ceiling |
| `limits.job_max_tmp_bytes` | 1 MiB to 1 TiB | 1 GiB | The scratch-space ceiling |
| `limits.job_max_timeout_secs` | 240 to 43,200 | 3600 | The run-time ceiling |
| `runner.max_concurrent_jobs` | 1 to 256 | 4 | How many leases may be current at once, counted by the controller at claim |

The runner's own ceilings are its flags, set separately in the tenant Compose file; nothing keeps the two in step. Step 3b-3 adds `limits.workspace_bytes_per_tenant`, which defaults to 10 GiB of usable capacity.

## Step 4f additions: the fair limits (slice 1)

Three settings, all `live` and all public, so they change the public configuration hash (the pinned default hash in `tests/public_hash.rs` was recomputed out of band, as before). Contract: [Step 4f, slice 1](../expectations/step-4f.md), SJ28.

| Setting | Range | Default | What it bounds |
|---|---|---|---|
| `limits.installations_per_tenant` | 1 to 1,024 | 16 | Installations one member may hold that are `pending_consent` or `active`, checked when one is created |
| `limits.job_min_interval_secs` | 300 to 31,536,000 | 300 | The smallest gap between two scheduled runs of one installation, checked at install and at a schedule change |
| `runner.max_concurrent_jobs_per_tenant` | 1 to 256 | 2 | Current leases one member may hold, counted by the controller at claim beside `runner.max_concurrent_jobs` |

Accessors: `Config::installations_per_tenant`, `job_min_interval_secs`, `max_concurrent_jobs_per_tenant`.

Known limits: nothing ties `runner.max_concurrent_jobs_per_tenant` to `runner.max_concurrent_jobs`; a per-member value at or above the node's lets one member fill the node, and the field's description says so. A guided-setup plan may set all three, as it may the other limits.

## Forum tier additions (S1: browser origins)

One setting, `live` and public, so it changes the public configuration hash (the pinned default hash in `tests/public_hash.rs` was recomputed out of band, as before). Contract: [forum tier](../expectations/forum-tier.md), FT1 to FT3 and FT8.

| Setting | Rule | Default | What it allows |
|---|---|---|---|
| `node.browser_origins` | at most `MAX_BROWSER_ORIGINS` (8) entries; each passes the `node.canonical_origin` rule (`https://` only, lower-case host, optional non-default port, no path, query, fragment or trailing slash), none twice, none equal to `node.canonical_origin` | empty | Pages on these origins may call the node's pod and admission routes; the gate answers their preflights |

Accessor: `Config::browser_origins`. The rule refuses `null`, `*`, wildcards, the empty string and plain `http://`, each naming the entry's position. Since review FT-1 (L3) the origin and list rules are `stratum_node_core::check_https_origin` and `check_browser_origins`, the functions the gate decides a directory's list by; the crate now depends on `stratum-node-core` for them, and its messages are unchanged. Cross-field rules are now judged one by one, so the storage-directory conflict and the browser-origin conflict are both reported when both occur; before, only the storage rule existed.

## D28 addition: session browser origins

One setting, added in alpha.30, `live` and public, so it changes the public configuration hash.

| Setting | Rule | Default | What it allows |
|---|---|---|---|
| `node.session_browser_origins` | the same rule as `node.browser_origins` (`rules::browser_origins`: at most 8 `https://` origins, none twice), and the same cross-field rule that no entry may equal `node.canonical_origin` | empty | Pages on these origins may attach to a member's interactive workspace session: `POST /api/v1/sessions/attach`, and `/api/v1/sessions/stream` through a single-use browser WebSocket ticket |

Accessor: `Config::session_browser_origins`. The list is kept apart from `node.browser_origins` so that listing an origin for pod access never grants shell access.

## Forum tier additions (S2: steward invitations)

Two settings, both `live` and public (the pinned default hash was recomputed out of band again). Contract: [forum tier](../expectations/forum-tier.md), FT4, FT5, FT8.

| Setting | Rule | Default | What it allows |
|---|---|---|---|
| `membership.stewards` | at most `MAX_STEWARDS` (4) entries; each an x-only public key in 64 lower-case hex digits with no `npub` or `did:nostr:` prefix, checked to be a point on secp256k1 by `k256` (as `stratum-node-core` checks keys; no other cryptography here); none twice | empty | These keys may issue invitations through the node's steward route, within the free capacity |
| `membership.steward_invitation_ttl_secs` | 60 to 604800 | 86400 | The longest lifetime a steward may give an invitation, and the lifetime of one issued without `expires_in` |

Accessors: `Config::stewards`, `Config::is_steward`, `Config::steward_invitation_ttl_secs`. The crate now depends on `k256` (already in the workspace).


## G3a addition: the claim exchange formats

`stratum_node_config::exchange` holds the plain data the host half and the operator's half of the split claim pass through a directory on the host: `ChallengeFile` (`challenge.json`), `ResultFile` (`result.json`), `SettledFile` (`settled.json`, added in G3b) and `parse_authorization` (the one-line `authorization` file), each versioned, parsed strictly (unknown members refused) and bounded in size; and `initial_config_sha256`, the one derivation both halves repeat (this crate's seed text with the change list applied, hashed). The module reads and writes no file, so the crate stays pure. It adds no signature, token or envelope format: the claim body is `stratum_node_core::ClaimBody` and the authorisation is the existing NIP-98 header. Used by `stratum-deploy` (the host half, G3a) and `stratum-node-cli` (`stratum connect`, G3b). `serde_json` is now a normal dependency, not only a dev-dependency. Nothing here has been run on a host.
