# Workspace commands

Small programs that a skill drives inside a workspace. They are first-party add-ons ([D36](../docs/design/addons.md)): none is part of the core build, each has its own manifest, lock file and version, and each is published together with the skill that explains it.

| Command directory | Provides | Skills that need it | Runs on |
|---|---|---|---|
| [papers](papers/README.md) | `stratum-papers` | `paper-orchestra` (module `evidence`) | Rust on Linux, source only |
| [usage](usage/README.md) | `stratum-usage` | `token-audit` (module `engineering`) | Rust; a static Linux binary |
| [diagrams](diagrams/README.md) | `stratum-mermaid`, `stratum-diagram-index` | `mermaid-diagrams`, `diagrams-as-code` (module `diagrams`) | Node 18 or newer |

## Put a command in a workspace

For a released Rust family use `cargo install --locked --version "=X.Y.Z" PACKAGE` with the approved exact version and an empty install root. For source-only families build from this repository at a pinned revision, then stage the executable into the workspace image. For a Rust command:

```sh
cargo build --release --locked --manifest-path commands/usage/Cargo.toml
stratum-skills bundle --binary commands/usage/target/release/stratum-usage ...
```

[The builder page](../docs/crates/stratum-skills.md#optional-workspace-commands) has the rest of the `bundle` command. A skill in the store is not a command on the `PATH`: `stratum-skills check` in the workspace reports which commands are missing.

## Check a command

Rust packages must also pass from the extracted archive. CI compares the bundled usage fixtures with the skill examples. CI runs every command this way in the `addons` job.

```sh
cargo test --locked --manifest-path commands/usage/Cargo.toml
(cd commands/diagrams && node --test)
```

## Licence

Verified first-party commands default to `AGPL-3.0-only`. Preserve existing licences and attribution. Hold uncertain sources and unlicensed third-party material. `commands/diagrams/vendor/pele` is the Pele Mermaid parser (MIT), vendored at the version and digest in its `VERSION` file.
