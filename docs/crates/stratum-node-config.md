# stratum-node-config

The definition of a Stratum node's configuration file, `stratum.toml`. One static table describes every setting; validation, the commented starting document, the typed configuration, the public view and the schema served to the setup page are all derived from it. The crate also previews changes without applying them and computes the public-configuration fingerprint the node reports.

It is published on crates.io because both the node and the `stratum` client use it: during setup the client recomputes the preview itself and refuses to sign unless it matches the node's byte for byte. It does no filesystem, network, clock or environment access and never resolves a secret reference.

Diagrams and the register of known limits: [PUB-02](../diagrams/published/02-node-config.md).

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
| `listen.address` | loopback, port 7460 | restart |
| `storage.state_dir` | `/var/lib/stratum/state` | restart |
| `storage.backup_dir` | `/var/lib/stratum/backups` | restart |
| `backup.age_recipients` | empty (backups refused) | live |
| `secrets.pod_admin_key_ref` | empty | restart |
| `federation.egress_enabled` | `false` | live |
| `limits.max_body_bytes` | 262144 | restart |
| `limits.max_outstanding_challenges` | 16 | live |

In the first release, `storage.state_dir` has no effect: the node's `--state-dir` argument is authoritative, because the state directory has to be known before the store holding the configuration can be opened. `node.canonical_origin`, `secrets.pod_admin_key_ref` and `federation.egress_enabled` are validated but nothing in the first release acts on them.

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
