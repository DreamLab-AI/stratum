# Module: ontology

| Skill | Use it to | Needs |
|---|---|---|
| `ontology-core` | Author ontology pages as Obsidian Markdown with governed frontmatter and fixed identities; plan a schema, convert a licensed seed, start a domain | `ontomark` |
| `ontology-enrich` | Validate and enrich existing pages: frontmatter, sources, broken links, semantic conflicts, cross-domain bridges | `ontomark` |
| `ontology-augment` | Answer a question from the vault or a published build, with each claim tied to the record it came from | `ontomark`; optionally `stratum-ontology` ([commands/ontology](../../commands/ontology/README.md)) |

All three work on a vault the member selects: a Git repository of Markdown pages with a vocabulary file, in the layout [ontomark](https://crates.io/crates/ontomark) defines. ontomark is a separate published program (MIT OR Apache-2.0) and is not in this repository; install it with `cargo install --locked --version "=0.15.0" ontomark`, the version these skills were run with.

**The skills change nothing without a guard.** They validate and build a staged copy, compare it with an unchanged baseline, and use ontomark's guarded edit, which states how many documents and blocks it expects to touch and stops if that differs.

**Parts that need something not published here.** The skills say so where it applies:

| Part | Needs |
|---|---|
| Proposing a grouped change for review (`vault propose`) | A governance command of the corpus's own project. Without it, the skills prepare a staged diff for a reviewer |
| Alternative vocabulary for a published class, and scheduled refresh of it | A model application reached through `stratum app invoke` |
| Sharing selected search hints with a team | A team notebook application |
| Reasoned answers: inferred edges, shortest paths, contradiction checks | A graph application |

Without these, a member can still author, validate, build and query a vault, and cite what is asserted in it. Inference is the main thing missing: `ontology-augment` then reports asserted relations only, and says so.

**Not run on a host.** The read commands of `ontology-augment` were run on 25 December 2026 against the small vault in the command's tests, and the command's eight tests pass with ontomark 0.15.0. The authoring and enrichment skills were not exercised on a real corpus as published. No store with this module has been mounted in a workspace.

**Licence.** The three skills are `AGPL-3.0-only`, as the repository. The optional command is `MIT OR Apache-2.0`.
