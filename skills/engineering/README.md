# Module: engineering

Workflows that need a checkout and public toolchains.

| Skill | Use it to | Needs |
|---|---|---|
| `agentic-jujutsu` | Restructure a branch's commit history with Jujutsu, colocated with Git | `jj`, `git` |
| `codebase-memory` | Trace callers, architecture and change impact in a large checkout | `git`, the `codebase-memory-mcp` command and its MCP server |
| `docs-alignment` | Check documentation against the code it describes | `git` |
| `prd2build` | Turn requirements into linked decisions, tests and a plan | nothing |
| `rust-development` | Build, test and review Rust | `rustc`, `cargo`, `rustfmt`, `clippy-driver` |
| `security-testing` | Review a local source snapshot for exposed secrets, insecure configuration and risky code patterns, offline | `stratum-review` ([commands/local-jobs](../../commands/local-jobs/README.md)), `semgrep`, `gitleaks`, `trivy` |
| `skill-builder` | Write, test and release a skill | `stratum-skills` |
| `token-audit` | Find where coding-assistant tokens go, from selected local transcripts | `stratum-usage` ([commands/usage](../../commands/usage/README.md)) |
| `vanity-engineering-review` | Test whether a simpler design keeps the required behaviour | nothing |
| `wasm-js` | Compile Rust to WebAssembly for a JavaScript consumer, with a geometry sample | `sh`, `rustc`, `cargo`, `wasm-bindgen`, `node` |

The catalogue marks `codebase-memory` as pinned (`tier0`): a store that includes this module links it into each coding assistant when its server answers. `docs-alignment` mentions an optional documentation checker and `prd2build` an optional template from another skill; neither is published here, and each skill says what to use instead.

**Licence.** `AGPL-3.0-only`, as the repository, with one exception: the `voronoi-graphics` template in `wasm-js` is MIT, so that it can be copied into a project under any licence; its `LICENSE` is beside it. `codebase-memory-mcp` is a separate project maintained by DeusData and is not included.

**Differences from the text these were taken from.** `rust-development` and `vanity-engineering-review` no longer direct the reader to skills and a helper that are not published here.
