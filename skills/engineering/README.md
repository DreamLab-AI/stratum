# Module: engineering

Workflows that need a checkout and public tools.

| Skill | Use it to | Needs |
|---|---|---|
| `agentic-jujutsu` | Restructure a branch's commit history with Jujutsu, colocated with Git | `jj`, `git` |
| `codebase-memory` | Trace callers, architecture and change impact in a large checkout | `git`, the `codebase-memory-mcp` command and its MCP server |
| `docs-alignment` | Check documentation against the code it describes | `git` |
| `prd2build` | Turn requirements into linked decisions, tests and a plan | nothing |
| `skill-builder` | Write, test and release a skill | `stratum-skills` |

The catalogue marks `codebase-memory` as pinned (`tier0`): a store that includes this module links it into each coding assistant when its server answers. `docs-alignment` mentions an optional documentation checker and `prd2build` an optional template from another skill; neither is published here, and each skill says what to use instead.

**Licence.** `AGPL-3.0-only`, as the repository. `codebase-memory-mcp` is a separate project maintained by DeusData and is not included.
