# Module: diagrams

| Skill | Use it to | Needs |
|---|---|---|
| `mermaid-diagrams` | Draw one Mermaid diagram for documentation and check that it parses | `node`, `stratum-mermaid` |
| `diagrams-as-code` | Explain how a repository fits together with Mermaid diagrams whose path and line citations are checked | `node`, `git`, `stratum-diagram-index` |

Both commands are published in this repository, in [`commands/diagrams`](../../commands/diagrams/README.md). They run on Node with nothing to install from a registry: the Mermaid parser they use is vendored there with its licence. A store that includes this module links `mermaid-diagrams` into each coding assistant (`tier0`) when `stratum-mermaid` is on the `PATH`.

**Licence.** `AGPL-3.0-only`, as the repository.

**Differences from the text these were taken from.** The worked examples in `diagrams-as-code` (topic headers, register markers, counts and commit ids) are invented for this repository; the originals came from a private corpus. A link and a mention of an unpublished skill are removed, the `--only` instructions say what the filter matches, and the register's row prefixes are listed as the generator writes them.
