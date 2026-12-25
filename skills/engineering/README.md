# Module: engineering

Workflows that need a checkout and public toolchains.

| Skill | Use it to | Needs |
|---|---|---|
| `agentic-jujutsu` | Restructure a branch's commit history with Jujutsu, colocated with Git | `jj`, `git` |
| `autoresearch` | Run controlled benchmark experiments on code: change one thing, measure, keep a journal | `stratum-experiment` ([commands/evidence](../../commands/evidence/README.md)), `git`, `timeout` |
| `bhil-methodology` | Plan a feature or sprint as numbered, linked documents and check the plan's structure | `stratum-plan` ([commands/evidence](../../commands/evidence/README.md)) |
| `codebase-memory` | Trace callers, architecture and change impact in a large checkout | `git`, the `codebase-memory-mcp` command and its MCP server |
| `docs-alignment` | Check documentation against the code it describes | `git` |
| `expel-lesson-extractor` | With the member's consent, keep short evidence-backed lessons from finished coding tasks in their private memory, and retire advice that later fails | `stratum-candidates` ([commands/candidates](../../commands/candidates/README.md)); the member's memory service to store or recall |
| `lazy-fetch` | Start or resume one assistant's phased plan in a Git checkout, with a checkpoint that survives interruption and advances a sprint only after tests and a security check pass on the same tree | `stratum-chain` ([commands/chain](../../commands/chain/README.md)), `git` |
| `prd2build` | Turn requirements into linked decisions, tests and a plan | nothing |
| `provenance-tracking` | Bind a finished research artefact to its claims and source snapshots, and check them later | `stratum-provenance` ([commands/evidence](../../commands/evidence/README.md)) |
| `rust-development` | Build, test and review Rust | `rustc`, `cargo`, `rustfmt`, `clippy-driver` |
| `security-testing` | Review a local source snapshot for exposed secrets, insecure configuration and risky code patterns, offline | `stratum-review` ([commands/local-jobs](../../commands/local-jobs/README.md)), `semgrep`, `gitleaks`, `trivy` |
| `skill-builder` | Write, test and release a skill | `stratum-skills` |
| `skill-tuning` | Measure a change to a skill's description or instructions on repeated trials, choose between edits on validation cases, and confirm the choice once on held-out cases | `stratum-tune` ([commands/tuning](../../commands/tuning/README.md)); a reviewed target program to score; `bash`, `jq` and `stratum-skills` for the rehearsal |
| `stream-chain` | Run an ordered workflow where each step receives the previous step's accepted result, and resume it after an interruption | `stratum-chain` ([commands/chain](../../commands/chain/README.md)), `jq`, `bash` |
| `token-audit` | Find where coding-assistant tokens go, from selected local transcripts | `stratum-usage` ([commands/usage](../../commands/usage/README.md)) |
| `tree-search-coder` | Compare two to five small Python solutions against the same cases, with a review step before anything runs | `stratum-candidates` ([commands/candidates](../../commands/candidates/README.md)), `python3`; a model application (not published here) only for generated candidates |
| `vanity-engineering-review` | Test whether a simpler design keeps the required behaviour | nothing |
| `voyager-skill-library` | Verify small pure Python helpers against their examples and keep them in the member's private memory for reuse | `stratum-candidates` ([commands/candidates](../../commands/candidates/README.md)), `python3`, `sha256sum`; the member's memory service to store or recall |
| `wasm-js` | Compile Rust to WebAssembly for a JavaScript consumer, with a geometry sample | `sh`, `rustc`, `cargo`, `wasm-bindgen`, `node` |

The catalogue marks `codebase-memory` as pinned (`tier0`): a store that includes this module links it into each coding assistant when its server answers. `docs-alignment` mentions an optional documentation checker and `prd2build` an optional template from another skill; neither is published here, and each skill says what to use instead.

**Licence.** `AGPL-3.0-only`, as the repository, with one exception: the `voronoi-graphics` template in `wasm-js` is MIT, so that it can be copied into a project under any licence; its `LICENSE` is beside it. `codebase-memory-mcp` is a separate project maintained by DeusData and is not included. `bhil-methodology` carries the templates of the *BHIL AI-First Development Toolkit by Barry Hurd (barryhurd.com)*, MIT, with small changes, and keeps that licence in its directory.

**Differences from the text these were taken from.** `rust-development` and `vanity-engineering-review` no longer direct the reader to skills and a helper that are not published here.
