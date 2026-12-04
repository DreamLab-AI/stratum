# stratum-e2e

The end-to-end test crate for Steps 2, 3a and 3b-1. Unpublished (`publish = false`) and holding no library code: its one test target, `e2e`, runs the real programs together.

Diagrams: none of its own; see [the Step 2 system](../diagrams/flows/03-step2-system.md) and [the Step 3 system](../diagrams/flows/06-step3-system.md), and, for what the compose-file scenario checks, [the container deployment](../diagrams/deploy/01-container-deployment.md).

## What it is for

Each test starts a whole node of its own on loopback ports and in temporary directories, then drives it the way an operator and tenants would. Nothing is faked: the programs under test are the real ones.

| Program | Role in a test |
|---|---|
| `stratum-signer` | Holds the node key and every application key; started first, with its keys directory and two socket directories |
| `stratumd` | The controller, started with the pod flags and the signer's administration socket |
| `stratum-gate` | The ingress gate in front of the pod server, with its member listener and, in the Step 3b-1 scenarios, its proxy listener |
| `stratum-pod-launch` | Starts the pod server |
| the pod server (`solid-pod-rs-server`) | The upstream binary, started by the launcher |
| `stratum` | The client, used for the administrator and for every tenant |

Every child process is killed when its test ends, whatever the outcome. Each scenario maps to expectations in `docs/expectations/step-2.md`, `docs/expectations/step-3a.md` or the Step 3b-1 part of `docs/expectations/step-3b.md`. The build reports are [`e2e-build.md`](../evidence/step-3/e2e-build.md) for Step 3a and [`step-3b1-build.md`](../evidence/step-3/step-3b1-build.md) for Step 3b-1.

## Finding the binaries

The five Stratum programs are built once per test process with `cargo build` over the controller, signer, gate, client and launcher packages, and their paths are read from cargo's own JSON output, not guessed from the layout of the target directory. The pod server is not built here: the environment variable `STRATUM_TEST_POD_SERVER` must name the binary, at the pinned pre-release version.

The target fails, and does not skip, when that variable is unset or names no file, so a run without the pod server is a red run and not a silent pass.

## Running it

From the repository root:

```sh
STRATUM_TEST_POD_SERVER=<path to solid-pod-rs-server> cargo test -p stratum-e2e --no-fail-fast
```

The `launcher` scenario reads process details from `/proc`, so the suite assumes Linux. No scenario starts a container. The one that checks the deployment reads `deploy/compose.yml` as text and asserts its networks, mounts, ports and profiles; the images, the isolation Docker gives and the offline one-off services are not run here.

## What it covers

Step 2:

| Test module | Area |
|---|---|
| `lifecycle` | A fresh node through bootstrap, claim, setting the canonical origin, restart, invitations and two tenants joining |
| `admission` | Refusals at the door: another key, a revoked or expired invitation, a full node, invitations disabled, a repeated join |
| `isolation` | Each tenant refused on the other's pod, a non-member refused everywhere, a read grant given and withdrawn |
| `refusals` | The gate's refusal table sent as raw bytes, and the pod data directory gaining nothing |
| `launcher` | Registration stays closed with opening variables in the launcher's environment, the pod server holds exactly eight variables, and the readiness route reports the pod |
| `restart` | The controller stopped and restarted without interrupting tenant traffic |
| `backup` | Backup under write traffic, then restore into fresh directories, and a backup with no gate failing cleanly |
| `export` | An owner's export holds their bytes and ACLs and nothing of another tenant's |
| `repair` | A removed root ACL repaired, and a member that cannot be provisioned cancelled so the slot is reused |
| `nonce` | The experiment behind the client's nonce: whether every verifier accepts a signed request carrying an extra nonce tag, and whether two requests that differ only in the nonce are distinct events |

Step 3a (one scenario per end-to-end check in the contract):

| Test module | Area |
|---|---|
| `suspension` | A suspended member refused in both roles although a grant names them, suspension needing no key of the member's and sending nothing to the pod server, uploads in flight refused after their body, resume returning the remembered state |
| `restore3a` | Suspension surviving a restart and a backup and restore, and a restore reinstating the membership exactly as the backup held it |
| `profile` | `join` writing the profile card and ACL, `profile init` and `show`, the card served unsigned for listed owners and refused as 404 otherwise, the upstream request fixed byte for byte |
| `removal` | An archive holding exactly what the tenant wrote, removal needing an archive or a recorded waiver, purge deleting one pod and a purged key being admitted again |
| `quota` | A pod over its limit refusing writes with 507 until cleared, while reads continue |

Step 3b-1 (all in `step3b1`):

| Scenario | Area |
|---|---|
| E3b.3 | `stratum-signer keymove` moving a version 1 keystore into the keys directory, a second run changing nothing, and `stratumd` refusing to start while a legacy key file or temporary secret remains in the state directory |
| E3b.4 and E3b.30 | Backup, restore and `verify-restore` with two application keys, restored keys installed disabled, and a search for the node key's and application keys' secret bytes in every service log, offline output and audit record |
| E3b.8a and E3b.9 | A direct-signing application client through the gate's proxy listener to the real pod server: container grants honoured, a read-only grant refused for writes, outside-grant and ACL and cross-pod requests refused, and each listener confined to its own role |
| E3b.11a | The gate's signed-pod rate limits, scaled down, against a pod server whose replay cache is made small: a control run shows the cache exhausted without limits, and the limited run shows no 401 and some 429 |
| E3b.33 | The compose file read as text: `proxy-gate` internal, the signer and the offline one-offs with no network and no ports, the one-offs behind profiles, only the signer mounting `keys` among the always-on services, only the node (read-only) and the signer mounting `signer-admin`, the gate with three networks and one loopback port |
| E3b.35a | Stopping the real signer degrading `/readyz` while the gate keeps serving members |

Shared helpers live under `tests/e2e/support/`: locating the binaries (`binaries.rs`), starting and stopping a whole node including the signer (`stack.rs`), a small HTTP client (`http.rs`), child-process handling (`process.rs`), a recording proxy that shows what reached the pod server (`proxy.rs`), running the controller's offline commands (`offline.rs`) and a signed upload sent in parts so a scenario can hold a body while something else lands (`upload.rs`).

## What it deliberately does not do

- It does not run Docker, so the networks, the read-only mounts and the isolation of the signer are checked only as text in the compose file.
- It does not exercise Step 3b-2 or 3b-3: there is no application proxy, runner, job or workspace slot in the suite.
- It does not build the pod server; a run without `STRATUM_TEST_POD_SERVER` fails.
