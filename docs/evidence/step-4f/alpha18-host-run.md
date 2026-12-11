# Step 4f: `0.1.0-alpha.18` host run, secrets, approved egress, locks and the signer's volume (11 December 2026)

One host, rootless Docker with two daemons (a node daemon and a tenant daemon), the `0.1.0-alpha.18` release, one test member and a stand-in model upstream. One run of each case below, by one person. This file is the record that the claims in [the deployment guide](../../../deploy/README.md), the [scheduled jobs guide](../../scheduled-jobs.md), the [Step 4f contract](../../expectations/step-4f.md) and the [roadmap](../../design/roadmap.md) point to. Nothing here was run on a rootful Docker host.

The values below are counts, status codes and refusal reasons. The record leaves out host names, user names, addresses, user IDs, host paths, lease, job and installation identifiers, image digests and any value or hash of a value. No secret value was copied from the host's output.

## Setup

- The node and the tenant runner were upgraded to `0.1.0-alpha.18` (runner first, then node). The model gateway and hub host binaries were rebuilt at the same release.
- The workspace image was the alpha.17 release image plus a labelled overlay, as for the [alpha.17 run](../step-4b/alpha17-host-run.md). The model upstream behind the gateway was a **stand-in** that returns canned text, not a model.
- The probes used a purpose-built test application whose job image was built for the run, a tools image on both daemons, and a test member.
- For egress, the bridge was made by hand as the alpha.18 deployment guide first wrote the step: owned by the runner's user, mode 0755, with a default ACL entry for the egress service's host user and no entry for the jobs' user.

## How the run was corrected

Probe faults were found and fixed, and the runs they spoiled were discarded. Where more than one run exists, the file named is the run the result is taken from.

- **SJ71 and SJ72.** A store lookup matched the backup's copy of a row; the tools image was untagged; SJ72's read of the restored store came before the node started and its verdict pattern was wrong. SJ71 is taken from the second run and SJ72 from the third. The first SJ72 run reported FAIL for the probe's own reasons.
- **Egress.** A synthetic connect from a throwaway container mounted a path the tenant daemon cannot traverse, so it was denied whatever the ACLs were. It decides nothing, and it is **not** counted below. The real jobs decide SJ115.
- **Installation.** The first approval stage failed because the node's DID lookup returned nothing; the stage was run again.

## Cases

| Case | Result | Observed |
|---|---|---|
| **SJ70** | passed | The `secrets` volume was created at the first start of the alpha.18 signer on a node that never had one. Its mode on the host was 0700 and its owner was the rootless mapping of container UID 65532. The signer alone mounted it. The signer started and signed, and the node reported ready. |
| **SJ71** | passed | A real job in a real container read its secret over the lease socket: status 200, 48 bytes, and the bytes were the value that was set. A second ask returned 409 `secret_released`. The value was in **0 of 14** `docker inspect` outputs, **0 of 9** environment lines of the job's process, **0 of 1** command line and **0 of 580** log lines across 15 containers, and in none of the job's written outputs. The control found the job container's lease variable in its environment (1 container), so the search could see what it looked for. One `secret.released` record. |
| **SJ72**, scratch-project restore | passed (scratch-project restore) | A real backup of the node (5 files, a pod archive of 83 entries) was restored into a **scratch project**, and `verify-restore` exited 0 on both runs. **On a fresh secrets volume** the secret's row turned `missing` and one `secret.lost` record was written. **With the secrets volume's contents copied in before the restore** (the restored keys keep their public keys) the row stayed `set` for the whole 150 seconds watched and no `secret.lost` was written. **Not covered:** the live node was not restored in place, and no job ran after the restore. |
| **SJ116** | passed | Through the real service on `egress-out` (rootless Docker, a masqueraded bridge): `https://example.org/` was fetched (200). Names that resolve to a private, a loopback, a CGNAT, a LAN and a mixed public-and-link-local answer were each refused with 403 `address_class`, and the service's own report named the same reason. **Network-level reachability is a separate observation, below.** |
| **SJ117** | passed | A real job opened a tunnel and fetched `https://example.org/` (tunnel 200, HTTP 200, 589 bytes, the page's text found). A host that is not listed, a listed host on another port and an IP literal were each refused (403 `not_listed`). The service counted 1 tunnel to the listed host, 751 bytes up and 5,906 down; the audit trail had 2 `egress.used` and 3 `egress.refused` records. Plain HTTP on port 80 to the same host was fetched too (not asked of the contract). |
| **SJ118**, DNS rebinding only | passed | A local throwaway resolver (no outside service) answered one name with a public address once, then with a private one. The first tunnel succeeded (200); the second and third were refused (403 `address_class`). The resolver's log shows one public and two private answers. The job saw two refusals, and the service's per-name report counted `address_class` once for the name; the difference was not investigated. **No firewall rule was tested.** |
| **SJ115**, in part | passed in part; **failed as the step was first written** | See the next section. |
| **G40** | passed | The gateway unit as shipped (`CAP_CHOWN` alone): a second start exited 1 with "the gateway is already served by another process" (the lock file named); both member sockets were intact and the first gateway still answered on a member socket. The lock files existed at mode 0600, and the sockets were owned by the member's workspace user at mode 0600. The socket directory and the usage (state) directory were root-owned at mode 0755; that is **observed, not judged** against what an operator intends. |
| **G41** | passed | An attach for a member the gateway does not list was refused with `workspace_unavailable`, "the node's model gateway has no socket directory for you; ask the operator" (client exit 39). The real daemon's refusal wording matched what the runner matches. No worker was created. The workspace image was the alpha.17 release image plus the overlay. |

## SJ115 in part: the egress bridge's ownership, modes and ACLs

**What ran.** The ownership and modes of the bridge root, of a lease directory and of the socket in it, and real jobs, with and without the jobs' ACL entry. Three runs on the same host are on record:

| Run | Default ACL on the bridge root | Real job without the jobs' entry | Real job with the jobs' entry |
|---|---|---|---|
| 1 | the service's entry, group and other `r-x` (what the alpha.18 step produces) | not separated: the first job already had the entry | tunnel and fetch succeeded (the job of SJ117 above) |
| 2 | the same | failed: `the egress socket failed: Permission denied (os error 13)` | tunnel 200, HTTP 200 |
| 3 | the service's entry, group and other `---`, mask `rwx` (the strict form the guide now documents, less the jobs' entry) | failed with the same message | after the jobs' entry was added: tunnel 200, HTTP 200 |

In the third run, with both entries, the facts were:

- The bridge root was owned by the runner's user (not the service's user), mode 0755.
- The lease directory was made mode 0770, owned by the runner's user, with both named entries inherited and group `---`.
- The socket was mode 0660, owned by the service's user; with the mask `rw-` the effective access was `rw-` for the service's user and for the jobs' user.
- The job's container was `network_mode: none`, ran as 65532, and had the egress directory mounted read-only.
- A stand-in container on the node daemon, running as the service's host user and with the bridge root mounted read-write, listed the root but could not create a file in it (`touch` exited 1, no file appeared).

**What did not run, and limits.**

- **The service's own container was not used for the write check.** The check above used a stand-in container running as the service's user. The error text was not kept (only the exit status), so it is not shown to be a permission refusal rather than another fault. A check, with the real service, that it cannot write the bridge root has **not** run.
- **The documented command was not typed as one line.** The jobs' entry was added by a one-entry `setfacl -d -m` onto a strict base; the resulting ACL is the one the documented single command produces, but that command itself was not run. How the strict base was set is not in the run's scripts.
- **The access ACL of the root stayed at mode 0755** (group and other `r-x`) in every run; the 0750 form the guide recommends was not run.
- **A rootful host was not run.**
- The step as the alpha.18 guide first wrote it (one entry, for the service) failed on this host; that is a product finding, below.

## Product findings

| Finding | State |
|---|---|
| **The `egress-run` volume's mount point is missing from the images.** With `compose.egress.yml` over `compose.yml` at alpha.18, the node did not report ready on its first start. The volume at the controller's egress socket directory had been made root-owned, because the images had no such directory, as the other named volumes do. The operator worked round it by changing the volume's owner by hand. The log line and the command were not captured in the run's output. | Fixed in this PR (the images carry the directory; a test over every named volume of every service). **The fix has not been run on a host.** Whether it also repairs an `egress-run` volume already made root-owned and empty was not tested. |
| **The alpha.18 host step for the egress bridge had no entry for the jobs' user.** A job could not connect to the lease socket (SJ115 above). | The step in `deploy/README.md` now names both entries. Run on the host with the entry added by a single-entry command (above); the documented one-line form was not run. |
| Minor, not addressed here: after the G41 refusal the client appends its generic "no workspace slot" hint, which contradicts the message that says why. | Fixed in #23: the client no longer appends the no-slot hint to a refusal that sends the member to the operator, and gives advice that fits. |

## Observation: what `egress-out` can reach

From a container on the `egress-out` network, six TCP connections were tried: two public destinations were reachable; **two ports on the host's own private network were reachable at network level**; one address on the LAN and the network's own gateway were not. The service itself refused names that resolve to such addresses (SJ116 above), so the service's classifier held, but the network does not narrow where the service may connect: that is the host firewall's work, as the guide says. No firewall rule was tested.

## What the cases above do not show

- No rootful Docker host was run.
- The volume fix in this PR was not run on a host.
- SJ72 was not an in-place restore of the live node, and no job ran after the restore.
- SJ118 covers DNS rebinding with a local resolver only.
- The model upstream was a stand-in, so nothing here shows a real model request through the gateway.
- One host, one test member, one run of each case.
