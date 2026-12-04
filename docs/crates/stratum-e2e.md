# stratum-e2e

The end-to-end test crate for Step 2. Unpublished (`publish = false`) and holding no library code: its one test target, `e2e`, runs the real programs together.

Diagrams: none of its own; see [the Step 2 system](../diagrams/flows/03-step2-system.md).

## What it is for

Each test starts a whole node of its own on loopback ports and in temporary directories, then drives it the way an operator and tenants would. Nothing is faked: the programs under test are the real ones.

| Program | Role in a test |
|---|---|
| `stratumd` | The controller, started with the pod flags |
| `stratum-gate` | The ingress gate in front of the pod server |
| `stratum-pod-launch` | Starts the pod server |
| the pod server (`solid-pod-rs-server`) | The upstream binary, started by the launcher |
| `stratum` | The client, used for the administrator and for every tenant |

Every child process is killed when its test ends, whatever the outcome. Each scenario maps to expectations in `docs/expectations/step-2.md`.

## Finding the binaries

The four Stratum programs are built once per test process with `cargo build` over the controller, gate, client and launcher packages, and their paths are read from cargo's own JSON output, not guessed from the layout of the target directory. The pod server is not built here: the environment variable `STRATUM_TEST_POD_SERVER` must name the binary, at the pinned pre-release version.

The target fails, and does not skip, when that variable is unset or names no file, so a run without the pod server is a red run and not a silent pass.

## Running it

From the repository root:

```sh
STRATUM_TEST_POD_SERVER=<path to solid-pod-rs-server> cargo test -p stratum-e2e --no-fail-fast
```

The `launcher` scenario reads process details from `/proc`, so the suite assumes Linux. Scenarios that need containers (mounts, the network split, the deployment) are not covered here.

## What it covers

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

Shared helpers live under `tests/e2e/support/`: locating the binaries (`binaries.rs`), starting and stopping a whole node (`stack.rs`), a small HTTP client (`http.rs`) and child-process handling (`process.rs`).
