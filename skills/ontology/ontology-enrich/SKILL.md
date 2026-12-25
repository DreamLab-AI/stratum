---
name: ontology-enrich
description: "Validate and enrich existing Obsidian ontology pages using the ontomark CLI. Use for frontmatter conformance, provenance, broken links, semantic conflicts and cross-domain bridges; use ontology-core for new schemas, seed conversion and domain scaffolding."
metadata:
  version: "3.1.0"
---

# Ontology enrichment

Maintain the existing Obsidian corpus through `ontomark`. Read the repository's
`AGENTS.md`, `vault.toml` and `ontology/vocabulary.yaml`; these govern paths,
frontmatter keys, relation semantics, lifecycle and publication. Check installed
`ontomark --help` and subcommand help rather than assuming source-code capabilities
are deployed.

## Stratum workspace

Use a member-approved private staging directory. Keep the live corpus read-only.
Set STAGE to an isolated copy of the full proposed vault. Set BUILD to a fresh
output directory outside it. Run the same checks on an unchanged baseline with
a separate output directory.

```sh
ontomark --repo "$STAGE" --json validate
ontomark --repo "$STAGE" --json conflicts
ontomark --repo "$STAGE" build --out "$BUILD"
```

`ontomark build` asks Git for the source commit, and Git runs programs named in that
repository's configuration (fsmonitor, filters, hooks). Pass
`--source-commit <id>` so that Git is not asked, unless the member vouches for the
repository's Git configuration; add `--source-dirty` whenever STAGE differs from that
commit, as a staged proposal does, or the marker records a clean build of `<id>`.
Removing STAGE's `.git` directory is not enough when STAGE sits inside another repository.

Check the generated ontology, index and publication visibility against the proposed
change. Keep build artefacts private until reviewed. On a single-page change
declare both the expected document and block count. Stop if either differs.

The optional `vault` command is a governance tool of the corpus's own project. It is
not part of ontomark's published crates and is not published with this skill; where a
deployment has it, it belongs in an approved governance environment.
Even a proposal dry run may sign an event. Keep signing keys out of the workspace.
Without a grant, hand the reviewer the private staged diff and evidence.
The ontology-tools application (a reasoned graph, not published with this skill) supports reads only.

## Workflow

1. Establish a baseline with `ontomark validate` and `ontomark conflicts`. Capture
   findings by page and target, not just aggregate counts. Existing warnings
   remain outstanding defects; avoid introducing new ones in the batch.
2. Find the existing concept with `ontomark find`; use `ontomark retrieve` and
   `ontomark tree` to inspect related pages. Preserve immutable `resource` IRIs,
   source attribution, publication settings and unrelated content.
3. Research missing claims against attributable sources. Record source links
   in vocabulary-conforming `sources` entries and retain relevant licence and
   attribution details in the body or source manifest. Model-generated prose
   is not verification. Use UK English and distinguish observed facts from
   proposed ontology assertions.
4. Stage complete proposed pages for grouped content or relationship changes.
   Where `vault` is installed (it is not published with this skill), use `vault propose --help` to confirm directory support and creation rules.
   Review `--dry-run` output before any authorised forum publication (the corpus
   project's review channel). For a
   narrow correction, inspect `ontomark --repo "$STAGE" edit <id> --set key=value --expect docs=1,blocks=1
   --dry-run`, then apply the guarded edit within the authorised scope.
5. Validate the complete proposed corpus in an isolated repository overlay;
   check links, semantic conflicts and baseline deltas. Build a fresh generation
   with `ontomark build --out <directory>` when projection or reasoning changes
   matter, and inspect the affected generated pages and graph edges.

## Link and modelling checks

Resolve a wikilink's target, not its display alias: `[[Radar|SAR]]` points to
`Radar`. Check filename/title/alias resolution through the corpus tools and
inspect ambiguous matches. Do not automatically replace a broken target with
its nearest spelling match or generate a placeholder page to silence a warning.
Check both YAML relation lists and body links, including attachments and links
between pages in the same proposal.

Use only declared relation keys. `is-a` means subclass, `instance-of` types an
individual, and `bridges-to` expresses a cross-domain connection according to
the vocabulary. A useful connection is not evidence of subclassing. Verify
that each bridge has a defensible meaning and that the chosen relation is
actually emitted into the intended consumer; provisional keys may be valid
without appearing in Turtle.

`requires` and `depends-on` are one-way and acyclic. Both are transitive, so a
cycle of any length makes every member require itself and stalls ELK and
HermiT. Use `requires` only when the source cannot exist or function without
the target, and point it at the more foundational class. A return path between
two pages is never a second `requires`: use `related-to`, `bridges-to`, `uses`,
`supports` or `enables`, whichever says what the link means. Before adding a
`requires`, check the target does not already reach the source;
`ontomark conflicts` reports `DEPENDENCY_CYCLE` (ontomark 0.15.0 reports it, with exit status 1).

Read [../ontology-core/references/obsidian-authoring.md](../ontology-core/references/obsidian-authoring.md)
for the authoring contract and licensed seed conversion. Use `ontology-core`
for new domains or schema work and `ontology-augment` for live graph queries.

Report pages changed, source evidence, diagnostics fixed or introduced and
unresolved targets. Local validation, a successful build, proposal publication
and consumer deployment are separate outcomes; claim only those verified.
