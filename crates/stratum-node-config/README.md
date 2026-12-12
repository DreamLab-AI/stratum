# stratum-node-config

> [!WARNING]
> **Pre-release (`0.1.0-alpha`).** The API, the `stratum.toml` schema and the
> public-hash encoding may change before 0.1.0. It runs in working nodes (the
> repository README says what has been run on a host).

The configuration library of a [Stratum](https://github.com/DreamLab-AI/stratum)
node. It works on text and values only: no filesystem, network, clock,
environment or secret resolution.

- **One schema table.** Every field of `stratum.toml` has a dotted path, a
  type (string, ranged integer, boolean, enum, list of strings or secret
  reference), a default, a description and an apply class (`live`,
  `restart`, `redeploy`). Validation, the commented seed document, the typed
  accessors, the public view and the JSON served by a schema endpoint are
  all derived from that one table.
- **Semantic validation.** Parsing reports every error, not just the first:
  syntax, a missing or unsupported `schema_version`, unknown keys, wrong
  types, out-of-range values, field rules (loopback listen address, HTTPS
  origin, absolute paths, age recipients) and cross-field conflicts.
- **Preview.** A list of `{path, value}` changes becomes, without side
  effects, the edited TOML (comments and key order preserved), a unified
  diff, a change list in schema order with secret references redacted, each
  change's apply class, the strictest class overall, and the validation
  errors of the result.
- **Membership and pod limits.** `membership.max_tenants`,
  `membership.invitations_enabled`, `membership.invitation_ttl_secs`,
  `limits.max_pod_body_bytes`, `limits.admission_requests_per_minute` and
  `limits.min_pod_free_bytes`, all applied live, with typed accessors.
- Step 3a fields: `membership.removal_grace_days` (default 30, 0 allowed;
  the node floors the grace at 120 seconds) and `limits.pod_bytes_per_tenant`
  (default 10 GiB, 0 means no limit), both applied live, with
  `Config::removal_grace` and `Config::is_over_quota`.
- **Browser origins.** `node.browser_origins` (default empty, applied
  live): at most `MAX_BROWSER_ORIGINS` (8) `https://` origins, each under the
  `node.canonical_origin` rule and none equal to it, whose pages a node lets
  call its pod, admission and steward routes. `Config::browser_origins`.
  The rule is `stratum_node_core::check_browser_origins`, which the gate
  applies to its directory too.
- **Stewards.** `membership.stewards` (default empty, live): at most
  `MAX_STEWARDS` (4) x-only keys, 64 lower-case hex digits each, checked to
  be points on secp256k1 with `k256`, that may issue invitations within the
  free capacity; `membership.steward_invitation_ttl_secs` (60 to 604800,
  default 86400) bounds their lifetime. `Config::stewards`,
  `Config::is_steward`, `Config::steward_invitation_ttl_secs`.
- **Public hash.** SHA-256 over a documented canonical encoding of the
  effective configuration with secret-reference fields removed, prefixed
  with a hash-format version.

## Example

```rust
use stratum_node_config::{preview, schema, ApplyClass, Change, ConfigDocument};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let seed = schema().seed_text();
    let before = ConfigDocument::parse(&seed)?;

    let p = preview(&seed, &[
        Change::new("node.name", "alpha"),
        Change::new("limits.max_body_bytes", 65_536),
    ])?;
    assert!(p.errors().is_empty());
    assert_eq!(p.strictest_apply_class(), Some(ApplyClass::Restart));
    println!("{}", p.diff());

    let after = p.into_document().ok_or("edit should be valid")?;
    assert_eq!(after.config().max_body_bytes(), 65_536);
    assert!(after.config().listen_address().ip().is_loopback());
    assert_ne!(after.public_hash(), before.public_hash());
    Ok(())
}
```

## Minimum supported Rust version

1.89.

## Licence

AGPL-3.0-only. See [LICENSE](LICENSE).
