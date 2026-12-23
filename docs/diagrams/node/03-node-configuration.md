---
id: ND-03
title: Node configuration
area: node
governing: [docs/crates/stratum-node-config.md, docs/design/ADR.md]
adrs: [D02]
sources:
  - crates/stratum-node-config/src/lib.rs
  - crates/stratum-node-config/src/schema.rs
  - crates/stratum-node-config/src/config.rs
  - crates/stratum-node-config/src/document.rs
  - crates/stratum-node-config/src/edit.rs
  - crates/stratum-node-config/src/rules.rs
  - crates/stratum-node-config/src/public.rs
  - crates/stratum-node-config/src/seed.rs
  - crates/stratum-node-config/src/exchange.rs
  - crates/stratum-node-config/src/recipient.rs
  - crates/stratum-controller/src/configs.rs
  - crates/stratum-controller/src/api/admin.rs
  - crates/stratum-node-cli/src/setup.rs
  - crates/stratum-node-cli/src/guide.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---

## For developers

`stratum-node-config` owns the one definition of a node's `stratum.toml`. A single schema table lists every field's dotted path, type, default, description and apply class, and everything else is derived from it: validation, the generated seed document, the typed `Config`, the public view and its hash, and the schema the HTTP surface serves (`crates/stratum-node-config/src/lib.rs:9`). The crate is pure: it reads no file, clock or environment and never resolves a secret reference (`crates/stratum-node-config/src/lib.rs:41`).

D02 says the setup page, the command line and boot all call the same semantic validator. The controller's side of that is a thin file, `crates/stratum-controller/src/configs.rs`, which turns a revision number into text, parses stored text, builds the seed document and finds the strictest apply class between two documents. The store itself is ND-04 (held); how a change reaches the store is ND-08.

Edits keep comments and key order, because `preview` edits a parsed `toml_edit` document in place and reports a unified diff, the changed fields and every validation error of the result, without writing anything.

## For the business

A node has one settings file. It says who the node is, where it keeps data, how many members it takes, how large their storage may be, and where backups are encrypted to. Whoever changes a setting first sees a preview: the exact edit, which settings changed, and whether the change takes effect at once, after the node restarts, or only after the surrounding deployment is rebuilt. A bad value is refused with every problem listed, not only the first.

Some settings are references to secrets. These are never shown in a preview and never counted in the public fingerprint of the configuration, so the fingerprint can be shared and compared without exposing anything. Backups can only be encrypted to post-quantum recipients; an ordinary recipient is refused at configuration time rather than at the first backup.

## ND-03.1 Schema entry model

```mermaid
classDiagram
    class Schema {
        version() schema.rs:357
        fields() schema.rs:362
        field() schema.rs:369
        seed_text() seed.rs:39
    }
    class FieldDescriptor {
        path() schema.rs:242
        value_type() schema.rs:263
        default_value() schema.rs:268
        apply_class() schema.rs:278
        is_secret_ref() schema.rs:283
        validate() schema.rs:296
    }
    class ApplyClass {
        Live
        Restart
        Redeploy
    }
    class ConfigDocument {
        parse() document.rs:79
        value() document.rs:119
        config() document.rs:124
        public_hash() document.rs:136
    }
    class Config {
        listen_address() config.rs:195
        backup_dir() config.rs:206
        age_recipients() config.rs:212
        max_tenants() config.rs:240
    }
    Schema --> FieldDescriptor
    FieldDescriptor --> ApplyClass
    ConfigDocument --> Schema
    ConfigDocument --> Config
```

**What it shows.** The schema is a static table of field descriptors. A `ConfigDocument` is validated text plus effective values (one per schema field, in schema order) plus a typed `Config` built from them. Callers read through `Config` accessors for typed values and through `value(path)` for generic ones.

**Why it is this way.** D02 wants one place where a field is defined, so that the file, the editor, the public view and the served schema cannot disagree. `schema()` is the only entry (`crates/stratum-node-config/src/schema.rs:444`) and `Config::from_values` runs only after analysis reports no error (`crates/stratum-node-config/src/document.rs:104`).

**Invariant:** a document carries `schema_version = 1` and any other version is rejected (`crates/stratum-node-config/src/schema.rs:16`, rejected at `crates/stratum-node-config/src/document.rs:238`).

## ND-03.2 Validate and edit pipeline

```mermaid
flowchart TB
    IN["base text and a list of Change<br/>edit.rs:344 preview"]
    PATHS{"every path is in the schema,<br/>none repeated?<br/>edit.rs:348"}
    SIZE{"text within 256 KiB?<br/>document.rs:21"}
    PARSE["parse_toml: syntax, position only<br/>document.rs:157"]
    SET["set_value keeps old comments and layout<br/>edit.rs:445"]
    EOL["restore the base text's line ending<br/>edit.rs:383"]
    REPARSE["parse and analyse the edited text<br/>document.rs:188"]
    FIELD["per field: type, range, rule<br/>schema.rs:296"]
    CROSS["cross-field: distinct dirs,<br/>origins beside canonical<br/>document.rs:292"]
    OUT["Preview: text, diff, changes, errors<br/>edit.rs:176"]
    ERR["PreviewError, nothing built"]
    IN --> PATHS
    PATHS -- no --> ERR
    PATHS -- yes --> SIZE
    SIZE -- no --> ERR
    SIZE -- yes --> PARSE --> SET --> EOL --> REPARSE
    REPARSE --> FIELD --> CROSS --> OUT
```

**What it shows.** What `preview` does from base text to a result. Unknown or duplicate paths and an oversize document are refused outright. Everything after that reports errors inside the `Preview` instead of failing, so a caller sees all of them together with the diff that caused them.

**Why it is this way.** Reporting every error at once is what lets the setup page show a whole form's problems in one round trip. Cross-field rules are checked only on fields that are individually valid (`crates/stratum-node-config/src/document.rs:292`), so one bad value does not produce a second, misleading conflict.

**Invariant:** a change equal to the current value is skipped, so an edit that changes nothing returns the base text byte for byte (`crates/stratum-node-config/src/edit.rs:373`, `crates/stratum-node-config/src/edit.rs:381`).

**Invariant:** `Debug` on a `Change` for a secret-reference field prints `<redacted>` in place of the value (`crates/stratum-node-config/src/edit.rs:76`, `crates/stratum-node-config/src/edit.rs:16`).

## ND-03.3 Apply classes

```mermaid
flowchart TB
    CH["a set of changes"]
    EACH["each field has one class in the schema<br/>schema.rs:278"]
    LIVE["Live: takes effect in the running node<br/>schema.rs:81"]
    RESTART["Restart: takes effect at the next start<br/>schema.rs:85"]
    REDEPLOY["Redeploy: needs the deployment rebuilt<br/>schema.rs:88"]
    MAX["strictest class is the maximum<br/>edit.rs:209"]
    DIFF["between two documents:<br/>fields whose value differs, then max<br/>configs.rs:35"]
    CH --> EACH
    EACH --> LIVE
    EACH --> RESTART
    EACH --> REDEPLOY
    LIVE --> MAX
    RESTART --> MAX
    REDEPLOY --> MAX
    MAX --> DIFF
```

**What it shows.** Each field is classed `Live`, `Restart` or `Redeploy`, in that increasing order, and the class of a set of changes is the strictest one in it. The controller computes the same from two stored documents, from the fields whose effective value differs.

**Why it is this way.** The order is the derive order of the enum (`crates/stratum-node-config/src/schema.rs:78`), so `max` is the rule and no table is needed. The caller then knows what it must do for the change to take effect, which is why the setup page can say "restart needed" before committing.

**Invariant:** an applied revision takes effect at once only when every changed field is `live`; any stricter class answers `restart_required` and waits for the next start (`crates/stratum-controller/src/api/admin.rs:112`, `crates/stratum-controller/src/api/admin.rs:123`, `strictest_difference` at `crates/stratum-controller/src/configs.rs:35`).

## ND-03.4 Public view and hash

```mermaid
flowchart TB
    EFF["effective values in schema order<br/>document.rs:130"]
    FILT{"field is a secret reference?<br/>public.rs:49"}
    DROP["left out of the public view"]
    KEEP["kept"]
    SORT["sorted by dotted path bytes<br/>public.rs:52"]
    CANON["canonical text:<br/>schema_version line, then path = value lines<br/>public.rs:106"]
    HASH["SHA-256 of<br/>stratum.public-config.v1 newline and the canonical text<br/>public.rs:125"]
    EFF --> FILT
    FILT -- yes --> DROP
    FILT -- no --> KEEP --> SORT --> CANON --> HASH
```

**What it shows.** How the public configuration and its fingerprint are built. Secret-reference fields are removed first, then the rest are put in a fixed order and written in a documented canonical form, and the digest is taken over a version-prefixed string.

**Why it is this way.** Changing a secret reference leaves the hash unchanged and changing anything else changes it (`crates/stratum-node-config/src/lib.rs:31`), which lets health and readiness surfaces report a configuration hash without exposing a reference. The version prefix is `PUBLIC_HASH_VERSION` (`crates/stratum-node-config/src/public.rs:18`).

**Invariant:** the hash covers a canonical text that does not depend on the document's comments, layout or key order (`crates/stratum-node-config/src/public.rs:106`).

## ND-03.5 First-boot seed

```mermaid
sequenceDiagram
    participant CT as controller<br/>configs.rs
    participant SC as seed_text<br/>seed.rs:39
    participant DOC as parse<br/>document.rs:79
    CT->>CT: revision 0 means no configuration yet (configs.rs:12)
    CT->>SC: schema().seed_text() (configs.rs:16)
    SC-->>CT: commented defaults, every field listed (seed.rs:39)
    CT->>DOC: seed_document parses the seed (configs.rs:29)
    DOC-->>CT: validated ConfigDocument
    Note over CT,DOC: INVARIANT: the seed must validate,<br/>otherwise seed_document is None, configs.rs:29
    Note over SC: header says a hand edit is overwritten<br/>from the store at next start, seed.rs:16
```

**What it shows.** The effective configuration of a node that has no stored revision: the generated seed. The seed lists every field at its default with its description as a comment above it, and the controller parses it with the same validator as any other text.

**Why it is this way.** The seed is generated from the schema, never kept as a separate file, so a new field appears in it the moment it is added to the table. The store holds the authoritative copy of `stratum.toml` and the file on disk is a projection (header comment at `crates/stratum-node-config/src/seed.rs:16`).

**Debt:** `seed_document` and `parse_stored` both collapse a parse failure into `None` (`crates/stratum-controller/src/configs.rs:24`, `crates/stratum-controller/src/configs.rs:29`), so a stored text that no longer validates is reported by the caller as an invalid stored revision without the reason.

## ND-03.6 One validator, three callers

```mermaid
flowchart TB
    SCH["schema table<br/>schema.rs:444"]
    V["ConfigDocument parse<br/>document.rs:79"]
    P["preview<br/>edit.rs:344"]
    EX["initial_config_sha256<br/>exchange.rs:403"]
    BOOT["boot and stored text<br/>configs.rs:24"]
    SET["setup, claim and apply routes<br/>edit.rs:344"]
    CLI["host claim exchange files<br/>exchange.rs:41"]
    SCH --> V
    V --> P
    P --> EX
    V --> BOOT
    P --> SET
    EX --> CLI
```

**What it shows.** The three paths that reach the same validator: the controller reading stored text at boot (`parse_stored`), the setup, claim and apply flows calling `preview`, and the split claim, where the host and the operator's machine each compute the same initial-configuration digest from the same list of changes.

**Why it is this way.** D02 requires that the setup UI, the CLI and boot share one semantic validator. The exchange module adds no signature or token format of its own; it holds versioned files and one derivation both sides repeat (`crates/stratum-node-config/src/lib.rs:36`). The files are `challenge.json`, `authorization`, `result.json` and `settled.json` (`crates/stratum-node-config/src/exchange.rs:43`), each with a byte limit that readers must apply before reading (`crates/stratum-node-config/src/exchange.rs:57`).

**Invariant:** backup recipients must be post-quantum hybrid `age1pq` keys, checked structurally without the `age` crate; a classical `age1` recipient is refused with its own error (`crates/stratum-node-config/src/recipient.rs:101`, `crates/stratum-node-config/src/rules.rs:173`).

D02's three callers are the controller (this topic), the CLI (`crates/stratum-node-cli/src/setup.rs:329`, `crates/stratum-node-cli/src/guide.rs:270`) and the setup page; the diagram shows the CLI and setup page as one route.
