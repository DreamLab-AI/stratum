# Extension acceptance

[Requirements R05–R07, R10–R14 and R19](../design/PRD.md) · [D20 and D21](../design/extensions.md) · [Domain ownership](../design/DDD.md#extension-boundaries) · [Roadmap](../design/roadmap.md)

**Proposed checks, no host results recorded here.** Start with a fresh node, two independent members A and B, an administrator and an independently built test package. Use the [echo example](../guides/pod-applications.md) for local calls. Use a test package with a durable counter for effect and migration cases. Record revision, configuration hash, image and manifest digests, scope, operation IDs and redacted observations at the caller, runner and state owner. Mark missing fixtures as unrun.

| Case | Exercise | Pass and failure control |
|---|---|---|
| EX01 · D20 | Bootstrap, restart and restore with no optional packages or extension sources. Then add one release through the catalogue. | Core membership and pod access work both times. An unavailable optional provider disables only its dependent features. |
| EX02 · D20 | Approve one digest. A installs it and connects one assistant to a private bridge. B stays uninstalled, then installs independently. | A can call the tool. The other assistant has no route to the private bridge. Reject unapproved bytes and B using A’s installation. B's own worker has a different identity and state. |
| EX03 · D20 | Pause, resume and revoke during a call. Disconnect after the counter changes but before the reply. Replay the same operation ID within retention. | Pause preserves the grant. Resume uses a fresh lease. Revocation denies further access. The lost reply stays uncertain until reconciled and replay leaves the counter at one. |
| EX04 · D20 | Schedule a job. Try the same schedule on a sidecar. Stop worker polls and attempt to invoke a stale capability. | The job runs once per occurrence. The sidecar rejects the schedule and loses readiness under the [lease limits](../guides/pod-applications.md#worker-contract-and-limits). A stale lease cannot commit a result. |
| EX05 · D20 | Upgrade one installation with a compatible state copy. Repeat with a corrupt migration and with a broader grant. | Healthy state survives. Corrupt state stays inactive and the old revision is recoverable. Wider access waits for consent. B remains unchanged. |
| EX06 · D20 | Where shared infrastructure is offered, submit an allowed request and then change principal, policy revision, data class or budget independently. | Only the authorised request reaches the provider. A cached answer cannot cross principals. An unavailable broker denies access. |
| EX07 · D21 | Build a package on a clean host using its declared inputs and an empty cache. Install the tested digest on another node without the source checkout. | No sibling build tree or private host configuration is read. A missing locked input or substituted digest stops promotion. Removing the package leaves the base node operational. |

Record each case separately. A passing local echo call covers only the exercised part of EX02. Shared infrastructure and stateful upgrades need their own fixtures when offered.
