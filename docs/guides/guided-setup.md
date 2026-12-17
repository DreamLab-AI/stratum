# Guided setup

A node's configuration has 37 fields, 22 of which a proposal may set (`stratum guide describe` marks each one `guided: true` or `guided: false`, so that is the list to trust if this page ever falls behind). If you would rather talk it through with a model than read the schema, `stratum guide` lets a model in a harness you already use propose values, while the checking and the applying stay with `stratum` and with you.

**Status: built and run on a host in part.** The commands are in the client, tested against its fake node, and were run against a live node on 8 December 2026, with proposals written by hand: [record](../evidence/guided-setup/host-run.md). Not run: a proposal written by a model, the four harnesses of GS16, the racing-409 clause of GS15, exit 52 against an older configuration and a `restart`-class change. They were released in `0.1.0-alpha.12`.

Stratum starts no model, holds no model credential and makes no network call for this beyond the loopback requests to your node. A node configured this way is identical to one configured with `stratum config apply --set`.

## The three commands

```console
$ stratum guide describe --json > description.json
$ stratum guide check proposal.json --plan plan.json
$ stratum guide apply plan.json
```

All three need the operator key (`--key-file`) and a claimed node; claim it first with `stratum setup`.

1. **`describe`** prints one JSON document: a brief written for a model, every field with its type, range, default, description and apply class, the current value of each field a proposal may set, the rules a proposal is held to, and the proposal format with a JSON Schema. Without `--json` it prints the same as text. The current values of the reserved fields are left out unless you add `--include-reserved`.
2. Give `description.json` to your model, say what you want the node to do, and have it write `proposal.json`:

   ```json
   {"stratum_proposal": 1, "changes": [
     {"path": "membership.max_tenants", "value": 12},
     {"path": "limits.job_max_timeout_secs", "value": 7200}
   ]}
   ```

3. **`check`** reads the proposal, refuses anything outside the format, asks the node to dry-run it, and shows the diff and each changed field. Nothing changes on the node. Without `--plan` it stops there, which is what a model should run while it works. With `--plan` it writes a plan for a valid proposal and prints the plan's SHA-256.
4. **`apply`** shows the changes again, asks, and applies the plan. It takes a plan and nothing else. The changes and the question are both written to standard error, so they stay together under `--json` or when standard output goes to a file.

## What to give your model, and what not to

- Give it `description.json`. By default it holds the schema and your node's current name, membership settings and limits, and nothing else about the node.
- `stratum guide describe --include-reserved` adds the current values of the reserved fields: the public origin, the listen address, the state and backup directories and the backup recipients. They are not credentials, but the directories usually show your account name and where the keystore and backups are, and the recipients are stable public keys. Add the flag only when you want the model's advice on those fields, and think twice with a hosted model.
- It holds no secret either way. A secret reference is shown only as set or unset, and a value that looks like a key or token is replaced by `<redacted>`.
- Do not give it your key file, the bootstrap token, or the output of `stratum config show`, which is the full configuration text.
- You can let the model run `stratum guide describe` and `stratum guide check` (without `--plan`) itself. Run `check --plan` and `apply` yourself.

## What a proposal can and cannot do

A proposal is untrusted. It may set only these fields:

- `node.name`
- `membership.max_tenants`, `membership.invitations_enabled`, `membership.invitation_ttl_secs`, `membership.steward_invitation_ttl_secs`, `membership.removal_grace_days`
- the `limits.*` fields except the two egress byte limits: `limits.max_body_bytes`, `limits.max_outstanding_challenges`, `limits.max_pod_body_bytes`, `limits.admission_requests_per_minute`, `limits.min_pod_free_bytes`, `limits.pod_bytes_per_tenant`, `limits.job_max_cpus`, `limits.job_max_memory_bytes`, `limits.job_max_pids`, `limits.job_max_tmp_bytes`, `limits.job_max_timeout_secs`, `limits.workspace_bytes_per_tenant`, `limits.installations_per_tenant` and `limits.job_min_interval_secs`
- `runner.max_concurrent_jobs` and `runner.max_concurrent_jobs_per_tenant`

It may not set `node.canonical_origin`, `node.browser_origins`, `membership.stewards`, `listen.address`, `storage.state_dir`, `storage.backup_dir`, `backup.age_recipients`, `secrets.pod_admin_key_ref`, `federation.egress_enabled`, `egress.external_enabled`, `egress.lan_enabled`, `egress.lan_cidrs`, `egress.actuation_enabled`, `limits.egress_bytes_per_lease` or `limits.egress_bytes_per_tenant_day`. Those decide who the node is, which other sites' pages may act with members' keys, who besides you may admit members, where it listens and stores, who can read its backups, whether it talks to other nodes and what members' jobs may send outside it. A field the schema gains later is reserved until it is classified on purpose. The model can still advise you on them; you set them with `stratum config apply --set`.

A proposal with any other member, an unknown or reserved field, a field twice, a value of the wrong type, a string that looks like a key, token or PEM block, or a string with a character that does not print as itself (a control character, a text-direction or zero-width character, a line or paragraph separator) is refused whole, with every problem listed (exit 51), before anything is sent to the node. The node then validates the result exactly as it would on apply, and every error is listed with its field (exit 17).

## What to check before applying

- **Read the change list `check` printed**, not the model's account of it. Every field the plan changes is on it with its old and new value.
- **Look at the strictest apply class.** `restart` means the change waits for the controller to restart.
- **Apply interactively** when you can. The changes are written out once more, straight before the question.
- **To apply without being asked, you must give the plan's SHA-256**: `stratum guide apply plan.json --plan-sha256 <hex> --yes`, with the value `check` printed when you read the change list. `--yes` alone is refused. A plan whose content is not the one you checked is refused.
- **Keep the plan file as `check` made it**: yours, mode `0600`. `apply` refuses a plan that another account owns, that group or others can access, or that is a symbolic link.
- **Check again if anything changed.** A plan applies only to the configuration it was checked against. If the node's configuration has changed since, `apply` refuses with exit 52; run `check` again and read the new change list.

## What the plan is

A JSON file, mode `0600`, never written over an existing file. It names the node, the base revision, the SHA-256 of the configuration text it was checked against, the changes, the SHA-256 of the text they produce, and the SHA-256 of all that. `apply` refuses a plan whose content does not match its SHA-256, and checks the plan's changes as it checks a proposal's, so a hand-edited plan cannot reach a reserved field.

The SHA-256 is not a signature: someone who can write the file as you can write a consistent plan. It would still be limited to the fields above and to valid values; you would see its changes with the question; and without a question, `--plan-sha256` ties the apply to the plan you read.

After a successful apply the plan is spent. Running it again asks the node whether the plan would still change anything; if not, it reports `already applied` and sends nothing. If the configuration has moved on so that it would, the plan is stale.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Done; for `check`, the proposal is valid (or changes nothing) |
| 1 | A file could not be used: the proposal cannot be read, the `--plan` path exists, or the plan is not your own private file |
| 6 | `apply`: not confirmed; nothing was applied |
| 17 | The node's validation refused the proposed configuration; each error is listed |
| 51 | The proposal or plan file was refused by a local check; nothing about it was sent |
| 52 | `apply`: the plan is stale; nothing was applied |
| 64 | Invalid command line, including `--yes` without `--plan-sha256` |

The others are the client's [usual codes](../crates/stratum-node-cli.md).
