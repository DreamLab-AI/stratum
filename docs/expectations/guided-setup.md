# Guided setup expectations: a model proposes, the operator applies a plan

Roadmap: [Guided setup (optional)](../design/roadmap.md). Direction: [scope, "Scheduled jobs and guided setup"](../design/scope.md). How an operator uses it: [guided setup](../guided-setup.md).

## Status of this contract

Revision 1 (8 December 2026), written with the build. Cases marked **tests** are checked by `cargo test -p stratum-node-cli` against the client's fake node, which previews and applies with the same `stratum-node-config` library the controller uses. Cases marked **host** need a real node and an operator's own model harness and are not yet run. The roadmap item is ticked only after the host cases pass.

## What was already there, and what this adds

The node already had a dry run and a guarded apply. `POST /api/v1/config/preview` is pure and returns the edited text, a diff, the changed fields and every validation error; `POST /api/v1/config/apply` runs the same function and refuses a base revision that is not the head (Step 1, E1.3 and E1.4). The client already had `config schema`, `config show`, `config preview` and `config apply`.

Missing were: one document a model can work from, a way to take a proposal from a file and treat it as untrusted, a plan that records which configuration the proposal was checked against, and an apply that takes only such a plan. This contract covers those four. Nothing in the controller, the store or the API changes.

## Terms

- **Description**: the JSON document `stratum guide describe` prints: a brief for the model, the schema, the node's current values, the constraints and the proposal format.
- **Proposal**: a JSON file, written by a model or a person, that lists field values to set. Untrusted.
- **Guided field**: a schema field a plan may change. Every other field is **reserved**: it is described, and only `stratum config apply --set` changes it.
- **Plan**: the JSON file `stratum guide check` writes for a proposal that passed. It names the node, the base revision, the SHA-256 of the base configuration text, the changes and the SHA-256 of the resulting text, and carries the SHA-256 of all of that.

## Which fields a plan may change

The scope document says the guide "proposes field values" and "never sees the bootstrap token, a key or a secret value". It does not list fields. This contract takes the narrower reading: a plan may change capacity, limits and the node's label, and nothing that decides who the node is, where it listens or stores, who can read its backups, or whether it talks to other nodes.

| Guided | Reserved, and why |
|---|---|
| `node.name` | `node.canonical_origin`: the origin every pod URL and signed request is bound to |
| `membership.*` (four fields) | `listen.address`: where the administrative API listens |
| `limits.*` (twelve fields) | `storage.state_dir`, `storage.backup_dir`: where the keystore and the backups live |
| `runner.max_concurrent_jobs` | `backup.age_recipients`: who can decrypt a backup |
| | `secrets.pod_admin_key_ref`: a secret reference |
| | `federation.egress_enabled`: whether the node connects to other nodes |

The list is by path, not by section, so a field added to the schema later is reserved until someone decides otherwise.

## The description

| # | Expectation | Checked by |
|---|---|---|
| GS1 | `stratum guide describe` reads `/readyz` and the signed `GET /api/v1/config` and sends nothing else. With `--json` it prints one document: `stratum_description: 1`, a brief, the node DID and base revision, every schema field (path, type with its range, default, description, apply class, whether it is guided and, if not, why), the constraints, and the proposal format with a JSON Schema for it. | tests |
| GS2 | The description holds no secret value. A secret-reference field appears with `secret: true` and whether it is set, never with its value. A current value that has the shape of secret material (an `nsec1…` key, an age secret key, a PEM block, 64 or more hexadecimal digits) is replaced by `<redacted>`. The configuration text is not in the description. | tests |
| GS3 | On an unconfigured node every `guide` command refuses and says to claim the node with `stratum setup` first. | tests |

## The proposal

| # | Expectation | Checked by |
|---|---|---|
| GS4 | A proposal is `{"stratum_proposal": 1, "changes": [{"path": …, "value": …}]}` and nothing else. `stratum guide check` reports every problem it finds in the file, not only the first, and exits 51 without sending anything about the proposal to the node: a file over 64 KiB, text that is not JSON, any other member at either level, another version, a path not in the schema, a reserved path (with the reason), a path given twice, a value of the wrong JSON type, an empty change list. | tests |
| GS5 | A proposal cannot put a secret into the configuration. A secret-reference field is reserved. A string value with the shape of secret material is refused, and the refusal does not repeat the value. | tests |
| GS6 | A proposal that passes those checks is previewed by the node on its head revision, with the administrator's signature. Every validation error the node reports is printed with its path, the exit code is 17, and no plan is written. | tests |
| GS7 | For a valid proposal `check` prints the diff, each changed field with its old and new value and apply class, and the strictest apply class; with `--plan FILE` writes the plan there, created exclusively with mode `0600` (an existing file is never replaced); and prints the plan's SHA-256. A line of the diff that holds a secret-reference field is shown with its value redacted. `check` changes nothing on the node. | tests |
| GS8 | A proposal whose values are already the node's writes no plan and exits 0, saying there is nothing to change. | tests |

## The plan

| # | Expectation | Checked by |
|---|---|---|
| GS9 | `stratum guide apply <plan>` applies a plan and nothing else: it has no `--set`. It sends exactly the plan's changes on the plan's base revision. Without `--yes` on a terminal it shows the diff and the changed fields again and asks; with standard input not a terminal and no `--yes` it exits 6 and sends no apply. | tests |
| GS10 | A plan whose content was changed after `check` wrote it is refused with exit 51 before anything is sent: its recorded SHA-256 no longer matches. So is a file with an unknown member or another version. With `--plan-sha256`, a plan whose SHA-256 is not the one given is refused. | tests |
| GS11 | The plan is checked as a proposal is: a plan that names a reserved or unknown field, or carries a value with the shape of secret material, is refused with exit 51 even when its SHA-256 is consistent. | tests |
| GS12 | A plan is refused with exit 52 and no apply is sent when the node is another node, when the head revision is not the plan's base revision, when the SHA-256 of the node's configuration text is not the plan's, or when the node's preview of the plan's changes gives a text whose SHA-256 is not the plan's result. | tests |
| GS13 | If the node's configuration text already has the plan's result SHA-256, `apply` says the plan is already applied and exits 0 without sending an apply. | tests |
| GS14 | Nothing is applied that the plan did not show: the fields the node reports as changed at apply time are all fields the plan names, all guided, and the resulting text is the one whose SHA-256 the plan recorded. | tests |
| GS15 | Against a real `stratumd`: `describe`, a proposal written by a model in the operator's harness from that description alone, `check`, and `apply` of the plan change the configuration to what the plan showed; a `config apply --set` between `check` and `apply` makes the plan stale; a second administrator command racing the apply gets the node's own 409. | host |
| GS16 | Given only the description, each of the harnesses the workspace ships (`claude`, `codex`, `agy`, `opencode`) writes a proposal that `check` accepts for a plain request such as "allow twelve members and jobs up to two hours". | host |

## What this does not do, stated so that nobody relies on it

- **The plan's SHA-256 is not a signature.** It catches a plan that was edited by hand or damaged. Someone who can write the plan file can write a consistent one. What stops that from mattering is GS11 and GS14 (a consistent plan is still limited to guided fields and valid values), the second showing of the changes before the question, and `--plan-sha256` for an unattended `--yes`. The plan format is private to this client and is not a token.
- **The secret-shape check is a net, not the guarantee.** The guarantee is structural: the only guided field that takes free text is `node.name`, 64 characters at most, and every other guided field is an integer or a boolean. A secret of a shape the check does not know, placed in `node.name`, would be shown to the operator in the plan like any other value.
- **Stratum starts no model and makes no network call for this** beyond the loopback requests to the node named above. The description goes to standard output; what reads it is the operator's business.
- **It does not cover the first claim.** `stratum setup` claims the node; guided setup configures a claimed node.
- **The model sees the node's current values of public fields.** The description is the public configuration plus the schema. An operator who does not want a model provider to see, say, the node's name or public origin should not paste the description into that provider's harness.
