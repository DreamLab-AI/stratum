# stratum-e2e

The end-to-end test crate for Steps 2, 3a, 3b-1, 3b-2 and 3b-3, with later scenarios for Step 4f (secrets and egress), Step 5b (vault sync) and the administrator listener's bind (E1.1). Unpublished (`publish = false`) and holding no library code: its one test target, `e2e`, runs the real programs together.

Diagrams: none of its own; see [Step 3b-2 end to end](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-07-step3b2-system.md), [the Step 2 system](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-03-step2-system.md) and [the Step 3 system](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-06-step3-system.md), and, for what the compose-file scenario checks, [the container deployment](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/deploy-01-container-deployment.md).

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

The `launcher` scenario reads process details from `/proc`, so the suite assumes Linux. No scenario starts a container. The one that checks the deployment parses `deploy/compose.yml` with a YAML parser (the dev-dependency `yaml-rust2`, pinned and declared in this crate's own manifest) and reads `deploy/Dockerfile` for the volumes each image declares; the images, the isolation Docker gives and the offline one-off services are not run here.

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

Step 3b-1 (in `step3b1`, except E3b.33 in `compose`):

| Scenario | Area |
|---|---|
| E3b.3 | `stratum-signer keymove` moving a version 1 keystore into the keys directory, a second run changing nothing, and `stratumd` refusing to start while a legacy key file or temporary secret remains in the state directory |
| E3b.4 and E3b.30 | Backup, restore and `verify-restore` with two application keys, restored keys installed disabled, and a search for the node key's and application keys' secret bytes in every service log, offline output and audit record |
| E3b.8a | A direct-signing application client through the gate's proxy listener to the real pod server: container grants honoured, a read-only grant refused for writes, outside-grant and ACL and cross-pod requests refused, and each listener confined to its own role |
| E3b.9 | A Step 3a gate as built, from the Step 3a commit, refusing an application key that is not a member and still serving members. The test takes the gate's source from this repository's history with `git archive` and builds it with `cargo build --locked` in cargo's temporary directory, or uses a prebuilt one named by `STRATUM_TEST_STEP3A_GATE`; a checkout without history fails this test with a message saying why |
| E3b.11a | The gate's signed-pod rate limits against a pod server whose replay guard is made small: a control phase shows the guard full without limits (the pod server's own 429), and the limited phase shows none of those and some 429 from the gate. Two tests: `e3b_11a_rate_limits_hold_under_short_scaled_load` runs in the default suite with two 15 s phases, and `e3b_11a_rate_limits_hold_for_the_specified_200_s` is ignored by default and runs the contract's two 200 s phases with `--ignored`. Three more show the pod server's replay accounting as Stratum relies on it, each with small shares: `e3b_11a_members_behind_the_gate_have_partitions_of_their_own`, `e3b_11a_a_forged_forwarding_header_is_ignored` and `e3b_11a_an_event_signed_before_a_pod_restart_is_refused_for_a_minute` |
| E3b.33 | Now its own module, `compose`, as `e3b_33_compose_networks_mounts_and_identity_match_contract`: the compose file parsed and every service's mounts, networks, image, user and hardening compared with an exact table, `proxy-gate` internal, the signer and the offline one-offs with no network and no ports, only the signer mounting `keys` among the always-on services, the gate's proxy listener bound through its `proxy-gate` alias, the `restore` service passing both identity files, and the volumes each image declares. Further `e3b_33_check_*` tests apply one change each to the real file and require the check to refuse it |
| E3b.35a | Stopping the real signer degrading `/readyz` while the gate keeps serving members |

Shared helpers live under `tests/e2e/support/`: locating the binaries (`binaries.rs`), starting and stopping a whole node including the signer (`stack.rs`), a small HTTP client (`http.rs`), child-process handling (`process.rs`), a recording proxy that shows what reached the pod server (`proxy.rs`), running the controller's offline commands, restore with both identity files (`offline.rs`), building or locating the Step 3a gate for E3b.9 (`step3a_gate.rs`) and a signed upload sent in parts so a scenario can hold a body while something else lands (`upload.rs`).

## What it deliberately does not do

- It does not run Docker, so the networks, the read-only mounts and the isolation of the signer and worker containers are checked here as text in the compose files and against `stratum-fake-docker`; real container isolation and cgroup attribution are proven in the host trial.
- The `step3b3_workspace` and `step3b3_restore` suites exercise workspace and restore flows with the fake engine. Host mount and filesystem checks are recorded in the [real-slot trial](../evidence/step-3/step-3b3-host-trial.md).
- It does not build the pod server; a run without `STRATUM_TEST_POD_SERVER` fails.

## Step 3b-2 scenarios

Step 3b-2 end-to-end scenarios run against the real `stratumd`, `stratum-signer`, `stratum-gate`, `stratum-pod-proxy`, `stratum-runner`, `stratum-report`, `stratum-probe`, `stratum` and `solid-pod-rs-server` binaries with `stratum-fake-docker` (the host trial covers real rootless Docker isolation and cgroups):

| Test module | Area |
|---|---|
| `step3b2_work` | Application approval, consent, manual and scheduled runs (via the debug-only `--test-clock-file`), three-attempt backoff failure (E3b.19), scheduled period trigger (E3b.20), slow-start cross-member isolation (E3b.23), and secret search (E3b.30) |
| `step3b2_enforce` | Disabling an application with a job running (E3b.5), proxy refusal matrix in plan mode (E3b.10), member writes during a proxy flood (E3b.11), two concurrent jobs flat out (E3b.11b), withdrawal stopping work (E3b.21), three-place key-destroy refusal and stopped runner (E3b.22), ACL cleanup across restarts and suspension (E3b.24), suspension stopping work (E3b.25), suspend/remove/purge/rejoin clearing installations and destroying keys (E3b.27), and readiness degradation when proxy or runner stops (E3b.35a) |
| `step3b2_restore` | Backup, restore, `verify-restore`, and resume with active and withdrawn installations (E3b.4a), plus seven crash/restart points across controller, runner, daemon, proxy, and signer (E3b.18) |
| `compose` | Checks `deploy/compose.yml` and `deploy/tenant-compose.yml` against the contract (E3b.33), verifies every Dockerfile stage builds an existing binary, and confirms loopback binding for the member listener |

- **The work stack** (`tests/e2e/support/work.rs`): the node stack plus `stratum-pod-proxy`, `stratum-runner` and `stratum-fake-docker`, with `stratum-report` and `stratum-probe` as job images the fake engine runs as host processes. Every process can be started, killed and restarted by name, optionally once a named point in a job's life is reached, and every log any of them wrote, killed instances included, can be read back for the secret searches. It proves routing, authorisation, recovery and enforcement with real binaries; it does not prove isolation, because jobs run as host processes of the test user.

## Later scenarios

Four more modules are compiled into the `e2e` target (`tests/e2e/main.rs`):

| Test module | Area |
|---|---|
| `secrets` | Step 4f, slice 2: secrets held by the signer and released per lease, with the real binaries on the fake engine and the real client (`stratum app secret …`); the job is `stratum-probe` in plan mode with its `secret` step |
| `egress` | Step 4f, slice 3: approved egress for jobs, adding `stratum-egress-jobs` to the work stack; the job is `stratum-probe` in plan mode with its `egress` step |
| `vault` | Step 5b, vault sync, against the real gate and pod server: rows VS1 to VS23 of `docs/expectations/step-5.md` |
| `listen_bind` | E1.1 (issue 123): the administrator listener is bound to one address, not every interface; two loopback addresses stand in for two container networks, and a connection to the one not bound must be refused at the TCP level |
