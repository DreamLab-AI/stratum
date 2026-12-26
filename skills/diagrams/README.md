# Module: diagrams

| Skill | Use it to | Needs |
|---|---|---|
| `mermaid-diagrams` | Draw one Mermaid diagram for documentation and check that it parses | `node`, `stratum-mermaid` |
| `diagrams-as-code` | Explain how a repository fits together with Mermaid diagrams whose path and line citations are checked | `node`, `git`, `stratum-diagram-index` |
| `sealmap-review` | Check such diagrams against the source they cite, rotate that review across a corpus, and optionally prepare a diagram-only review by a model | `git`, `stratum-diagram-index`, `stratum-mermaid`, `stratum-sealmap-review` |

`stratum-mermaid` and `stratum-diagram-index` are published in this repository, in [`commands/diagrams`](../../commands/diagrams/README.md). They run on Node with nothing to install from a registry: the Mermaid parser they use is vendored there with its licence. A store that includes this module links `mermaid-diagrams` into each coding assistant (`tier0`) when `stratum-mermaid` is on the `PATH`.

`stratum-sealmap-review` is in [`commands/sealmap-review`](../../commands/sealmap-review/README.md), a Rust command built from source. Its rotation starts only `stratum-diagram-index`, and only when given a directory; the skill's local review uses the two diagram commands above and `git`. Its optional model review sends the Mermaid panels the member selected, with a fixed prompt, the policy revision and the data class and nothing else from the files, through the signed member client, to a model application the node has installed; that application is not published in this repository, and without one that part of the skill does not apply. Nothing is sent until the member approves a preview by its digest.

**Licence.** The skills are `AGPL-3.0-only`, as the repository. The diagram commands are too; `stratum-sealmap-review` is MIT.

**Differences from the text these were taken from.** The worked examples in `diagrams-as-code` (topic headers, register markers, counts and commit ids) are invented for this repository; the originals came from a private corpus. A link and a mention of an unpublished skill are removed, the `--only` instructions say what the filter matches, and the register's row prefixes are listed as the generator writes them. In `sealmap-review` the instructions name no model or provider, a link to an unpublished skill is replaced by a sentence, and the unpublished model application is named as such. Its local review brief is taken from the Agentbox skill of the same name, which was published with Agentbox under AGPL-3.0-only: the section on choosing a model, the section on stating a checker's rules as explicit checks (with the measured result it cited) and the closing paragraph on a measured whole-area run are removed, the brief's heading is reworded, one mention of an unpublished skill is removed and another is replaced by a sentence pointing at `SKILL.md`, and the check command is the one published here, with its stricter citation flag.
