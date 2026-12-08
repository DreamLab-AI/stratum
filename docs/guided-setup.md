# Guided setup

A node's configuration has 25 fields. If you would rather talk it through with a model than read the schema, `stratum guide` lets a model in a harness you already use propose values, while the checking and the applying stay with `stratum` and with you.

**Status: built, not run on a host.** The commands are in the client and tested against its fake node, which previews and applies with the library the controller uses. Nothing here has been run against a real `stratumd` or with a real model. The [contract](expectations/guided-setup.md) says which cases are tested (GS1 to GS14) and which need a host (GS15, GS16).

Stratum starts no model, holds no model credential and makes no network call for this beyond the loopback requests to your node. A node configured this way is identical to one configured with `stratum config apply --set`.

## The three commands

```console
$ stratum guide describe --json > description.json
$ stratum guide check proposal.json --plan plan.json
$ stratum guide apply plan.json
```

All three need the operator key (`--key-file`) and a claimed node; claim it first with `stratum setup`.

1. **`describe`** prints one JSON document: a brief written for a model, every field with its type, range, default, description, apply class and current value, which fields a proposal may set, the rules a proposal is held to, and the proposal format with a JSON Schema. Without `--json` it prints the same as text.
2. Give `description.json` to your model, say what you want the node to do, and have it write `proposal.json`:

   ```json
   {"stratum_proposal": 1, "changes": [
     {"path": "membership.max_tenants", "value": 12},
     {"path": "limits.job_max_timeout_secs", "value": 7200}
   ]}
   ```

3. **`check`** reads the proposal, refuses anything outside the format, asks the node to dry-run it, and shows the diff and each changed field. Nothing changes on the node. Without `--plan` it stops there, which is what a model should run while it works. With `--plan` it writes a plan for a valid proposal and prints the plan's SHA-256.
4. **`apply`** shows the changes again, asks, and applies the plan. It takes a plan and nothing else.

## What to give your model, and what not to

- Give it `description.json`. It holds the schema and your node's current values of non-secret fields: its name, public origin, listen address, directories, backup recipients (public keys) and limits. If you do not want a model provider to see those, do not use a hosted model for this.
- It holds no secret. A secret reference is shown only as set or unset, and a value that looks like a key or token is replaced by `<redacted>`.
- Do not give it your key file, the bootstrap token, or the output of `stratum config show`, which is the full configuration text.
- You can let the model run `stratum guide describe` and `stratum guide check` (without `--plan`) itself. Run `check --plan` and `apply` yourself.

## What a proposal can and cannot do

A proposal is untrusted. It may set only these fields:

- `node.name`
- `membership.max_tenants`, `membership.invitations_enabled`, `membership.invitation_ttl_secs`, `membership.removal_grace_days`
- every `limits.*` field
- `runner.max_concurrent_jobs`

It may not set `node.canonical_origin`, `listen.address`, `storage.state_dir`, `storage.backup_dir`, `backup.age_recipients`, `secrets.pod_admin_key_ref` or `federation.egress_enabled`. Those decide who the node is, where it listens and stores, who can read its backups and whether it talks to other nodes. The model can still advise you on them; you set them with `stratum config apply --set`.

A proposal with any other member, an unknown or reserved field, a field twice, a value of the wrong type, or a string that looks like a key, token or PEM block is refused whole, with every problem listed (exit 51), before anything is sent to the node. The node then validates the result exactly as it would on apply, and every error is listed with its field (exit 17).

## What to check before applying

- **Read the change list `check` printed**, not the model's account of it. Every field the plan changes is on it with its old and new value.
- **Look at the strictest apply class.** `restart` means the change waits for the controller to restart.
- **Apply interactively**, so the changes are shown once more before the question. If you must use `--yes`, pass the SHA-256 that `check` printed: `stratum guide apply plan.json --plan-sha256 <hex> --yes`. A plan whose content is not the one you checked is then refused.
- **Check again if anything changed.** A plan applies only to the configuration it was checked against. If the node's configuration has changed since, `apply` refuses with exit 52; run `check` again and read the new change list.

## What the plan is

A JSON file, mode `0600`, never written over an existing file. It names the node, the base revision, the SHA-256 of the configuration text it was checked against, the changes, the SHA-256 of the text they produce, and the SHA-256 of all that. `apply` refuses a plan whose content does not match its SHA-256, and checks the plan's changes as it checks a proposal's, so a hand-edited plan cannot reach a reserved field.

The SHA-256 is not a signature: someone who can write the file can write a consistent plan. It would still be limited to the fields above and to valid values, and you would see its changes before the question. `--plan-sha256` closes the gap for an unattended run.

After a successful apply the plan is spent. Running it again reports `already applied` and sends nothing.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Done; for `check`, the proposal is valid (or changes nothing) |
| 6 | `apply`: not confirmed; nothing was applied |
| 17 | The node's validation refused the proposed configuration; each error is listed |
| 51 | The proposal or plan file was refused by a local check; nothing about it was sent |
| 52 | `apply`: the plan is stale; nothing was applied |

The others are the client's [usual codes](crates/stratum-node-cli.md).
