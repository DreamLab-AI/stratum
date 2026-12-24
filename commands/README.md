# Workspace commands

Small programs that a skill drives inside a workspace. They are first-party add-ons ([D36](../docs/design/addons.md)): none is part of the core build, each has its own manifest, lock file and version, and each is published together with the skill that explains it.

| Command directory | Provides | Skills that need it | Runs on |
|---|---|---|---|
| [usage](usage/README.md) | `stratum-usage` | `token-audit` (module `engineering`) | Rust; a static Linux binary |
| [diagrams](diagrams/README.md) | `stratum-mermaid`, `stratum-diagram-index` | `mermaid-diagrams`, `diagrams-as-code` (module `diagrams`) | Node 18 or newer |

## Put a command in a workspace

Build it from this repository at a pinned revision, then stage the executable into the workspace image. For a Rust command:

```sh
cargo build --release --locked --manifest-path commands/usage/Cargo.toml
stratum-skills bundle --binary commands/usage/target/release/stratum-usage ...
```

[The builder page](../docs/crates/stratum-skills.md#optional-workspace-commands) has the rest of the `bundle` command. A skill in the store is not a command on the `PATH`: `stratum-skills check` in the workspace reports which commands are missing.

## Check a command

Each directory builds and tests alone, with the `skills/` tree beside it, because a command's tests read its skill's examples. CI runs every command this way in the `addons` job.

```sh
cargo test --locked --manifest-path commands/usage/Cargo.toml
(cd commands/diagrams && node --test)
```

## Licence

A command is `AGPL-3.0-only`, as the repository, unless its directory says otherwise. `commands/diagrams/vendor/pele` is the Pele Mermaid parser (MIT), vendored at the version and digest in its `VERSION` file.
