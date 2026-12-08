# Guided setup: host run (8 December 2026)

`stratum guide` from `main` at `ddc3597` was run with the operator key against a live, claimed node at `0.1.0-alpha.11` with one member, over a relay to the node's loopback administrative API. No model was involved: the proposals were written by hand, which is what the client sees either way.

| Step | Observed | Exit |
|---|---|---|
| `guide describe --json` | One JSON document of 17,949 bytes with the brief, fields, constraints, proposal format and base revision. It held neither the node's public origin nor any key. | 0 |
| `guide describe --json --include-reserved` | The same, with the public origin present. | 0 |
| `guide check` of a proposal setting `node.canonical_origin` | Refused before anything was sent: "is reserved … a plan cannot change it". | 51 |
| `guide check` of `membership.max_tenants = 0` | Sent as a dry run; the node's preview refused it: "must be between 1 and 10000". | 17 |
| `guide check proposal.json --plan plan.json` (invitations off, eight tenants to four) | Printed the diff, the two changes with old and new values, the strictest apply class (`live`) and the plan's SHA-256. The plan file was mode `0600`, owned by the caller. The node was unchanged. | 0 |
| `guide apply plan.json -y` with no digest | Refused by the argument parser. | 64 |
| `guide apply` with a wrong `--plan-sha256` | Refused, naming both digests. | 51 |
| `guide apply plan.json --plan-sha256 <hex> -y` | Applied as a new revision; `config show` then had both new values and the node stayed `ready`. | 0 |
| The same `apply` again | "already applied: every value in the plan is the node's". | 0 |

Not shown by this run: exit 52 for a plan checked against an older configuration (the repeat above is the idempotent case, not that one), a `restart`-class change, and a proposal written by a model.
