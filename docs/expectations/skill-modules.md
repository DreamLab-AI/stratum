# Skill modules expectations

Decision: [D29](../design/skill-modules.md). Builder: [`stratum-skills`](../crates/stratum-skills.md#skill-modules). Modules: [`skills/`](../../skills/README.md).

## Status of this contract

Revision 2 (30 December 2026) adds SM14. Revision 1 (19 December 2026) was written with the build. Every case marked **tests** is checked by `cargo test -p stratum-skills --test modules`. The **host** case has not been run.

| Case | Expectation | Checked by |
|---|---|---|
| SM1 | `build --module A --module B --out S` with no `--source` and no `--catalogue` writes a store whose index holds exactly the skills of A and B, each with provenance `node:<name>`. | tests |
| SM2 | `build` with neither a catalogue nor a module is refused, and so is `--source` without `--catalogue`. No index is written. | tests |
| SM3 | Two modules that offer one name fail the build with `offered by two modules`, naming both. No index is written. | tests |
| SM4 | With a base catalogue, a module adds a name the catalogue does not mention and fills a name it marks `overlay`. The stored text is the module's. | tests |
| SM5 | A module replaces a skill the base catalogue carries (`keep` or `adapt`); the stored text is the module's and has no "Running in Stratum" section. A name the catalogue drops is refused with `merges or drops`. | tests |
| SM6 | A project `--overlay` entry replaces a module's skill of the same name; the module's other skills are stored unchanged. | tests |
| SM7 | A module entry whose directory is missing fails the build without `--strict`. No index is written. | tests |
| SM8 | A module entry with an action other than `keep` is refused. | tests |
| SM9 | Each module under `skills/` builds alone with `--strict`, its index holding exactly its catalogue's names; all of them build together with `--strict`. | tests |
| SM10 | Each published module has a `README.md`; its catalogue entries and its skill directories are the same set, and every entry is `keep`. | tests |
| SM11 | No published skill declares a sidecar, an `app:` requirement, or a command beginning `stratum` other than `stratum-skills`, `stratum` and the executables that an add-on under `commands/` provides. | tests |
| SM12 | No published file holds a private-range address, a home directory path, private key material or a token of a known shape; no relative link climbs out of its module, except to an add-on published under `commands/`, `sidecars/`, `jobs/` or `providers/`; and no module holds compiled Python (`__pycache__`, `.pyc`), which embeds the path it was built at. | tests |
| SM13 | In a workspace whose store was built with a module, `stratum-skills check` lists the module's skills with their missing commands, and `skills_search` finds one by its description. | host |
| SM14 | A catalogue entry with `action = "merge"` names, in `merge_into`, a skill the catalogue carries or an `overlay` slot; any other target is refused. When the target is a slot that no module and no overlay fills, the build succeeds and prints one line on standard error that names both. A module that offers the merged name is refused with `merges or drops`, and a project `--overlay` that does is refused with the name it was merged into. After a refusal no index is written. | tests |

SM12 is a net for accidents. It cannot tell that text is fit to publish: that is the reading recorded in the decision.
