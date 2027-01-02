# Changing a node's administrator

[Decision register](ADR.md) · [Operator notes](../../deploy/README.md)

## D42 · A node's administrator changes by a signed appointment, and the pod server's key with them

**Proposed 2 January 2027. Not agreed, not built.** For the owner to decide. Extends D04 (resource authority). Constrained by D10 (a key is the principal, and a fresh key inherits no office) and D12 (the operator has root on the host).

### The problem

D04 says the pod server's pre-shared key is generated at bootstrap and rotated "when the administrator changes". There is no such event: an administrator is bound once, by the claim at bootstrap, and no route, command or later claim replaces them. So the rotation has nothing to hang on, and a node whose administrator leaves, or whose administrator's key must be retired, has to be set up again.

Two keys are involved and they are not related.

| Key | What it is | Who holds it |
|---|---|---|
| The administrator's key | A Nostr key. Every administrator request is signed with it, and the store compares the signer with the one bound administrator. | The administrator, off the node. The node knows only the DID. |
| The pod server's key (`admin-key`) | 32 random bytes the controller makes once. It opens the pod server's provisioning route. | The controller and the pod server, in a file closed to others. No administrator is ever given it. |

The second is not derived from the first, and no API returns it. An outgoing administrator holds it only if they also had root on the host. Rotating it is therefore a precaution for that case, and it does not have to happen in the same instant as the change.

### The operation

`stratum administrator change --to <did>` replaces the bound administrator with another key. It takes two signatures, both bound to this node.

1. **The new administrator accepts.** They sign, with the new key, a statement naming this node, the present administrator, themselves, a single-use number issued by the node, and an expiry of at most 24 hours. The client writes it to a file that holds no secret. It can be made on another machine.
2. **The present administrator appoints.** They sign the change request, which carries that acceptance. The node checks both signatures and, in one transaction, that the signer is the administrator bound now, that the acceptance names the same two keys and this node, and that its number is unused and unexpired.

The acceptance is there so that a mistyped or unheld key cannot be appointed: the node would otherwise have an administrator nobody can sign for. The number, and the present administrator's name in the acceptance, stop an old change being applied again after the office has moved on. Verification is the existing signed-request check; no new cryptography is needed.

There is still exactly one administrator. This proposal does not add a second one, roles or a quorum.

### Who may invoke it, and how that is proved

| Case | Proof | What it is worth |
|---|---|---|
| The present administrator hands over | Their signature | Full proof: it is the same proof every administrator action rests on. |
| The present key is lost | None can exist, unless something was registered beforehand | See below. |
| The present key may be in other hands | The same signature as a handover. The node cannot tell the two holders apart. | Whoever acts first wins, so the administrator should change the key at once and, if they are late, use the host path. |

**Can there be a recovery path?** Not one that proves the same thing. The node knows its administrator only as a public key. Once the key is lost, nothing anyone can show the node proves that they were its holder; D10 says so in general terms. Two things can stand in for it, and both are different authorities and should be recorded as such.

- **Root on the host.** An operator with root can already replace the store's contents (D12). An offline command gives that power a safe and recorded form. It proves control of the machine. It does not prove that the person is the former administrator.
- **A recovery key registered in advance.** The administrator registers a second public key while they still hold the first, and keeps its secret offline. A signature with it may then appoint a new administrator. That is a real proof, but only for a node where it was set up beforehand, and it is a second key whose holder can take the node.

A backup is no recovery path: a restored node has the administrator it had when the backup was made.

### How the new pod key reaches the running pod server

It cannot reach a running one. `stratum-pod-launch` reads the key once, at start, and passes it in the pod server's environment, and the controller likewise reads it once. Both must restart, and the members' pods are unreachable for those seconds. The controller has no access to the container engine and should not be given any, so the operator restarts them.

The proposal is an offline command, `stratumd rotate-pod-key`, run as `stratumd purge` is: controller, gate and pod server stopped, and the state directory's lock held. It writes the new key beside the old one, syncs, replaces the old file in one step, and records the rotation. Both services then start on the same key. Rotating while they run is rejected below.

Until it has run, `stratum status` says "the pod server's key is older than the administrator". The change of administrator does not wait for it.

### What is revoked, and what is not

At the commit, the former administrator's signature opens no administrator route. Each administrator change is checked against the bound administrator inside its own transaction, so a request that was in progress either committed before the change or is refused.

| Thing | After the change |
|---|---|
| Configuration, applications, invitations, peers, memory grants, installations | Unchanged. Each record still names who made it. |
| The former administrator's own membership, if they are a member | Unchanged. It is a separate matter, ended by `member remove`. |
| A steward key they hold (`membership.stewards`) | Unchanged. The new administrator removes it from the configuration. |
| Backups | The former administrator may hold the `age` identity. The new one sets `backup.age_recipients` and the signer's recipients for later backups. Backups already made stay readable to whoever holds the old identity, and no command can change that. |
| Programs that sign with a copy of the old key file, such as the telemetry daemon and scheduled commands | They stop working and need the new file. |
| Host accounts, root, relay certificates | Outside the node. The operator's list, not this command's. |
| The node's own key and the applications' keys | Unchanged. The node is the same node to its members and peers. |

The client prints this list when the change succeeds. Members are told who administers their node (D12 is stated to them at invitation), so the member's status output shows the administrator and the date they were bound.

### The audit record

| Record | Actor | Carries |
|---|---|---|
| `administrator.changed` | The former administrator; the operator, for the host path | `from`, `to`, `proof` (`signature`, `host` or `recovery_key`), the identifiers of both signed events |
| `pod_key.rotated` | The operator | The time, and the sequence number of the change it follows. Never the key or a digest of it. |

Both are in the hash chain. `proof: host` is what lets a reader tell a recovery from a handover.

### Failure cases

| Case | What should happen |
|---|---|
| The client loses the answer after the commit | The former administrator can no longer ask. The new one runs `stratum status`, which is to name the bound administrator. The client says so when a request ends without an answer. |
| The acceptance is expired, used, for another node or for another administrator | Refused. Nothing is written. |
| The new key is the present one | Refused as no change. |
| The new key belongs to a suspended or removed member | Refused. Any other member, or a key that is no member, is allowed: the office and membership are separate. |
| Two changes at once | One transaction commits. The other finds a different administrator and is refused. |
| The node is held after a restore | Allowed. It lifts no hold: the new administrator still has to release it. |
| The store fails or the host stops before the commit | The former administrator is still bound. |
| `rotate-pod-key` stops part-way | The old file or the new one is in place, never a part of one. Running it again makes a further new key. |
| Only one of the two services is restarted afterwards | Creating a pod fails until the other is, with the failure kept on that member's record as any provisioning failure is. Existing pods are served as before. |
| A backup from before the change is restored | The former administrator is bound again. `stratumd restore` prints the administrator it restored, the node is held as after any restore, and the host path appoints the present one. |
| An older release is started after the change | It works: it reads the one bound administrator, whoever that is. |

### Options

| | Option | For | Against |
|---|---|---|---|
| A | Withdraw the clause. One administrator for the life of the node. | No work. True of the node today. | A departure, or a key that must be retired, means a new node and every member admitted again. |
| B | The signed change only | The smallest useful piece. | A lost key still ends the administration of the node. |
| **C** | **B, with the offline host command for a lost key and the offline rotation of the pod key** | Covers a departure, a retired key and a lost key. Gives root no power it lacks, and makes its use visible in the audit chain. | Two commands that need the node stopped. Whoever has root can take the office without the administrator, as D12 already accepts. |
| D | C, with a recovery key registered in advance | The only path that proves the administrator's own intent after a loss. | A second key to keep and to lose, which can take the node. Useful mainly where the host's root and the administrator are different people. |

**Recommendation: C**, in two pull requests: first the signed change, then the two offline commands (`stratumd administrator-recover --to <did> --acceptance <file>` and `stratumd rotate-pod-key`). The host command takes the new key's acceptance too, so a mistyped key is refused there as well. Since the node is stopped and cannot issue a number, the acceptance then names the last audit record instead. Leave D until a node exists whose administrator does not control its host.

**Rejected.**

- *Rotating the pod key while the services run.* The controller and the pod server would hold different keys until both had restarted.
- *Letting the controller restart the pod container.* It would need the container engine's socket, which the node is built to do without.
- *Claiming the node again with a new bootstrap token.* The claim is for a node that has no administrator, and it writes a first configuration.
- *Inheriting the office through membership or a steward's key.* D10 rules it out.

### What it would take

Medium. The store needs one migration, for the acceptance numbers and the time of the last pod key rotation. The published `stratum-node-core` and `stratum-node-cli` gain wire types and a command, so it needs a release. No stored key changes format or place.

### For the owner to decide

1. Is option C right, or A, B or D?
2. Is it acceptable that whoever has root on the host can appoint an administrator, recorded as `proof: host`?
3. Should a change of administrator be shown to members, as proposed?
