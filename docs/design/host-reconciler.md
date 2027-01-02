# Host services for a member: one command

[Decision register](ADR.md) · [Host preparation](../../deploy/host/README.md) · [Agentbox retirement](agentbox-retirement.md)

## D25 · `member-apply` brings named members' host services in line with one host file

**Draft for the operator, 17 December 2026, revised the same day after a review against the code. Not agreed, not built.** Extends D08 (operations) and D15 (workspace profile); constrained by D12 (operator trust), D16 (one memory writer) and D17 (the host's own root-written lists). Applies to the full profile only. A pods-only node has nothing here to apply.

**Owner decision, 2 January 2027:** accepted, with [D26](member-retirement.md)'s retention period set. Not built. The open questions below are for whoever builds it.

### The problem

On a pods-only node, adding a member is an invitation and a join. On a full node the controller admits the member, and the operator then does the rest by hand on the host, in services the controller has no mount of and no authority over:

| Host step today | Where it is documented |
|---|---|
| Make `<memory dir>/<member hex>` (root-owned parent, tenant-mapped group, 0750) | `stratum-host.sh member-dirs`, [host README](../../deploy/host/README.md) |
| Make the grant directory `<grant dir>/<member hex>` in a separate tree whose path fits 24 bytes | [memory grants](../guides/memory-grants.md), step 4 |
| Make `<bindings root>/<member hex>/{skills,sockets}` when a bindings root is configured (the workspace is refused without them) | [pod applications](../guides/pod-applications.md) |
| Create the member's database, role and 0600 password file, owned by the account that will run their memory server | `deploy/stratum-memory-provision.sh` |
| Run the member's `stratum-memory`: a container against the node's internal-only Postgres, or a host unit against a host Postgres. No unit template is shipped, and which Docker daemon hosts the memory database is not documented | [workspace defaults](../guides/workspace-defaults.md), section 5 |
| Add a `[[member]]` table, routes and budgets to `gateway.toml`, then restart `stratum-gateway`, which ends every member's in-flight model stream | [gateway page](../crates/stratum-gateway.md) |
| Record the member's consent to each remote route in the consent file (read live) | `gateway-consent.example.toml` |

A member with no `[[member]]` entry has no gateway directory, and the runner then refuses their workspace (`mount_source_missing`). Adding a member can also make the whole gateway file fail its own limits check.

Two records must agree, the controller's member list and the host's files and services, and nothing compares them.

### Decision

Add one host command, `member-apply --member <hex> [--member <hex>…]`, with `--plan`. It acts only on the members named on its command line and reads what each should have from one root-owned file. The controller gains no authority, no host mount and no new route. The command holds no administrator or member key.

1. **Named members, not a pulled list.** The operator names the members, as `member-dirs` takes them today. An earlier draft had the administrator sign an exported member list for the command to verify. That was dropped: the administrator would be signing whatever the controller returned, so a compromised controller would have its list signed; and under D12 the person running a root command is the person holding the administrator key, so a root-owned input gives the same integrity. A node-signed manifest for unattended runs is deferred until someone wants them.
2. **A read-only comparison.** `member-apply --check-against` reads the member list the operator captured with `stratum --json member list` (the member routes need the administrator key, which the command does not hold) and prints, per member, what the node says and what the host has. It changes nothing and drives nothing. A member the node lists and the host lacks is a line of output, not an action.
3. **Policy in one host file.** A root-owned `members.toml` holds a `[defaults]` table for everything except model access, and a `[member.<hex>]` table per member. **Gateway routes and budgets come only from a member's own table, never from defaults**, because a default route would spend the node's upstream keys for any key named on the command line. Without a table, the member gets a gateway entry with no routes, which gives them a socket directory and no model access.
4. **What it makes, per named member**, in this order:
   - the memory directory, the grant directory, and the bindings directories where a bindings root is configured. As with `member-dirs` today, nothing is recorded for `undo`: these hold or will hold the member's data, and data leaves only by `member-retire` ([D26](member-retirement.md));
   - the database, role and password file, through the existing provisioning script, run as the configured account against the named Docker socket. It refuses to run if that would be the rootful socket;
   - the member's block in `gateway.toml`. There is no include mechanism, so the command owns one marked block in that file, carrying a hash of its own content. A hand edit inside the block is detected and refused, never overwritten. The new file is written beside the old one, the **whole** file is validated with `stratum-gateway check`, and only then renamed into place, with the previous file kept;
   - the memory server, in the shape the instance file names: a per-member container on the named daemon, or a host unit instance. Its definition is a generated file, recorded and reversible. Where no shape is configured the command prints the run line and makes nothing. It never starts a memory server as root, and its defaults never state that a database is the member's own on a shared corpus (D16).
5. **Plan, then apply.** `--plan` prints one line per change and exits 0 with none or 3 with changes pending. Apply is idempotent. Each step also detects state it did not make (a database that exists without this host's password file, a socket held by another process) and reports it instead of adopting it. A failure stops at that member and step, leaves earlier steps in place and says how to resume.
6. **Gateway restart stays the operator's choice.** The command reports `gateway restart required` and restarts nothing unless `--restart-gateway` is given.
7. **Refused during a restore hold.** Starting a memory server before the memory restore has run blocks that restore. The command refuses while the node is held.
8. **`check` gains per-member lines:** directory, grant directory, bindings, database present, socket served by a live process, gateway block present and unedited.

### Not in this decision

- **Suspension.** It needs no host action: the controller already stops the member's workspace, and grants made by a suspended member already answer refused. Their memory server is left running.
- **Removal and purge on the host.** Drafted separately as [D26](member-retirement.md): a readmitted key gets a new generation, but database names derive from the key alone, so a returning member would meet their old database.
- **Gateway reload on a signal.** A change to the gateway crate's guarantees (sockets kept, counters, key reload), not to host tooling. Its own decision.
- **Project mounts.** They stay in `project-mounts.toml`, which D17 makes the host's own root-written list. A generated copy would be a second writer.
- **The consent file.** Consent is the member's statement, recorded by the operator.

### Form

A small Rust binary for the plan, the gateway block and the checks, calling the existing host script and provisioning script for the privileged steps under the same run-as-user discipline. The gateway block is the reason: rendering TOML from TOML in bash is fragile, where Rust can use the gateway's own parser. The host script is already over 3,000 lines of bash, and the project's rule sends config projection to Rust.

### Tests

With stubbed commands, as `deploy/host/tests` does, and unit tests of the gateway block: one new member plans the expected changes and a second run plans none; both memory shapes; a member with no table gets no routes; adding a member that makes the gateway file fail its limits check installs nothing; a hand-edited block is refused; provisioning refused against the rootful socket; a foreign database is reported, not adopted; refusal while restore-held; a bindings root with a missing owner directory; a memory server never started as root; `undo` reverses generated definitions and no data. On a host: add one member end to end with one command.

### Cost

One more host file to keep, and a marked block in `gateway.toml` that must not be edited by hand. Against that: seven manual steps per member with no check that they were done.

### Open questions for the operator

1. Is naming members on the command line acceptable, with the comparison as a check, or do you want unattended reconciliation designed now?
2. Which shape does your node use for per-member memory, container or host unit, and on which Docker daemon does the memory database run? The documents do not say, and the command needs it stated in the instance file.
3. Is `--restart-gateway` acceptable at the current size, with reload as a later decision?
4. Host removal and readmission are now drafted as [D26](member-retirement.md). An earlier version of this question said the cutover recreates two members. It does not: the cutover recreates their workspace containers, and both members stay active.
