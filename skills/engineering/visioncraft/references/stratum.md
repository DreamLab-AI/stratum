# VisionCraft in a Stratum workspace

This note applies only where the skill is read in a workspace of a Stratum node. On any other host, use that host's CI, issue system and tools: nothing in the method depends on Stratum.

A node's administrator chooses which skill modules a store holds, and the store is mounted read-only. Start with the repository instructions, the approved source tree and the available evidence. The expectation, ADR and traceability templates under `assets/` can be copied into a writable project. Some workspace mounts are `noexec`: run scripts through their interpreter and point build output at an executable disk, outside the source tree or in an ignored directory.

## Choose the checks

Run `stratum-skills check` in the workspace: it lists the skills in the store with the commands, servers and credentials each one still lacks. For code, select only installed toolchains suitable for the target. Use the project’s own CI commands, fixtures and required approvals. Distinguish an unavailable executable from a failing assertion.

The `visioncraft` command, Sealmap, Deepsec and Agentic QE are optional and separate programs. This skill installs none of them, and a node has one only if its administrator added it to the workspace image. Inspect the installed version and the interface you are authorised to use before relying on any of them. `stratum-diagram-index` and `stratum-mermaid` serve an authored diagram corpus where the image includes them (`commands/diagrams` in the Stratum repository). Follow the [Sealmap reference](sealmap.md) only where `sealmap --version` succeeds, and otherwise report that check as unavailable. No paid review, remote model, external audit or delegation is enabled by this skill.

What a node offers beyond its skill store (member applications, model access, a memory service) is that node's configuration, and differs from node to node. Ask the node what is installed for the member rather than assuming it. Verify the selected member, the destination, the revision and the data class before sending evidence anywhere. A successful model response cannot approve a release. Where an independent reviewer is required, record the actual review scope and leave that gate open until it is met.

## Retain only appropriate evidence

Keep commands, revision, feature selection and redacted outputs with the authorised project artefacts. Where the node provides a member memory service, use it through its own tools for scoped project knowledge. When it is unavailable, never switch to a different member, raw database access or a local shadow memory. Keep keys, prompts containing private records and unredacted logs out of shared reports.

## Example

A graphics template returns no triangles on three valid input points. First reproduce that failure and check an empty input separately. Exercise both winding directions and a centre point. Run the compiled module in its JavaScript consumer. A native test alone leaves the binding unchecked. Record browser drawing and frame timing separately if they are part of the acceptance criteria.
