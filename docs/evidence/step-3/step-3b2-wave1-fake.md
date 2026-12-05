# Step 3b-2, wave 1, engineer B: the fake Docker engine and the e2e work stack

Date: 2026-12-05. Contract: `docs/expectations/step-3b.md` revision 2 ("Containers and limits", "Container lifecycle", E3b.13–E3b.15, E3b.18, E3b.23, E3b.28a). Plan: `docs/evidence/step-3/step-3b2-plan.md` §2.1, §3.8–§3.10, §3.13, §5.2 row B, §5.3, §7, §9. Reconciled with engineer A's list, `docs/evidence/step-3/step-3b2-runner-docker-calls.md`.

Status: **the fake engine is done and tested**, and is driven by engineer A's real bollard `DockerBackend` through `stratum-runner serve`: create, a repeated create matched through the inspect echo, list, stop, remove, and withheld limits leading to a kill. **The work stack is written, and every part that can run without other engineers' work is tested.** The whole stack has been run once with the other engineers' binaries as they stand: the fake, the runner and the proxy start; the runner's `/v1/info` names the node; the fake records the runner's start-up calls. It stops at approval, because the controller does not serve `POST /api/v1/applications` yet (engineer D). One shared file I do not own, `support/stack.rs`, needs a small change before the controller runs work in the stack ("Needs the lead" 1).

---

## What other crates see

### 1. `stratum-fake-docker` (bin + lib, `publish = false`, test support only)

The full description, including the API table and the control routes, is the crate documentation in `crates/stratum-fake-docker/src/lib.rs`.

**Binary flags** (plan §3.9):

```
stratum-fake-docker --socket <path> --state-dir <dir> --cgroup-root <dir>
                    [--image sha256:<64 hex>=<binary>[,volume=<abs path>]...[,arg=<value>]...]...
```

- **Socket.** A stale socket is replaced; any other file at the path is refused. The socket is mode 0600 after bind. Once it accepts connections, the fake writes `stratum-fake-docker listening socket=<path>` to standard error. Each request is logged as `stratum-fake-docker <METHOD> <path> -> <status>`: never a body, never an environment value.
- **Signals.** SIGTERM or SIGINT kills every container's process group and removes the socket.
- **Leftovers.** At start, the fake kills any group that an earlier instance over the same `--state-dir` left recorded.

**Library** (used only by `main.rs`): `pub async fn run(args: Args) -> anyhow::Result<()>`, `pub struct Args { socket, state_dir, cgroup_root, images: Vec<ImageSpec> }` (clap), `pub struct ImageSpec { hex, binary, volumes, args }` with `id() -> String` and `FromStr<Err = ImageSpecError>`.

**Docker API subset.** These are exactly A's ten calls. The `/vN.M` prefix is stripped whatever the version; the runner pins `/v1.47`.

| Method | Path | Answer |
|---|---|---|
| `GET` | `/info` | `ID`, `ServerVersion`, `CgroupVersion` `"2"`, `CgroupDriver` `"systemd"`, `LiveRestoreEnabled` false, `SecurityOptions` `["name=seccomp,profile=builtin","name=rootless","name=cgroupns"]`. Each can be switched through the behaviour |
| `GET` | `/images/json` | every image, with every member bollard requires (`Id`, `ParentId`, `RepoTags`, `RepoDigests`, `Created`, `Size`, `SharedSize`, `Labels`, `Containers`) |
| `GET` | `/images/{id}/json` | `Id`, `Config.Volumes` as an object `{"/data":{}}` or `null`; 404 if absent |
| `POST` | `/containers/create?name=&platform=` | 201 `{Id, Warnings: []}`. Refusals: 400 for non-empty `HostConfig.Binds`; 400 `invalid mount config for type "bind": bind source path does not exist: <src>` (the source is not created); 400 bad name; 400 swap below memory; 404 image; 409 name in use |
| `GET` | `/containers/json?all=&limit=&filters=` | `label` (`k` or `k=v`, all must match), `name`, `id`, `status`; another filter key 400. Without `all`, only running containers |
| `GET` | `/containers/{id}/json` | `HostConfig` echoed exactly as sent; `Mounts` (a bind shows as `{"Type":"bind","Source","Destination","Mode":"","RW":false,"Propagation":"rprivate"}`); `Config` (the create body's members, `Env` included as Docker includes it); `State` (`Status`, `Running`, `Pid`, `ExitCode`, `StartedAt` and `FinishedAt`, zero time `0001-01-01T00:00:00Z`); non-empty `ResolvConfPath`, `HostnamePath`, `HostsPath`; `Name` with a leading `/` |
| `POST` | `/containers/{id}/start` | 204 once the process runs and its cgroup files are written; 304 if running; 400 exec or missing bind source; 404 |
| `POST` | `/containers/{id}/stop?t=&signal=` | SIGTERM (or `signal`) to the group, then SIGKILL after `t` (default 10 s); 204 after the exit; 304 if not running |
| `POST` | `/containers/{id}/kill?signal=` | default SIGKILL; waits for the exit after SIGKILL; 409 if not running |
| `DELETE` | `/containers/{id}?force=` | 204; 409 while running without `force`; output files kept |

Everything else gets 501 `{"message":…}`, including `/_ping` and `/version`, so a version negotiation fails loudly. `{id}` can be a full ID, a name with or without its `/`, or a unique ID prefix.

**Containers.**

- **What runs.** Image `<id>` runs `<binary>` with its `arg=` values (or the create's `Cmd`), then `--lease-dir <Source>` for a bind mount whose `Target` is `/run/stratum`.
- **Environment and process group.** The environment is exactly the create's `Env`. The process runs in its own process group (`process_group(0)`).
- **Files.** Output goes to `<state-dir>/containers/<id>/{stdout,stderr}`, kept after removal. The group is recorded in `<state-dir>/containers/<id>/pgid` while it runs.
- **Exit.** When the first process exits, the rest of its group is killed. The exit code is the process's own, or 128 plus the signal that ended it.
- **Cgroup files.** At start the fake writes `<cgroup-root>/docker-<full id>.scope/` from the create, before the start answer:
  - `cpu.max` `<NanoCpus/10000> 100000`
  - `memory.max` `Memory`
  - `memory.swap.max` `MemorySwap − Memory` (equal to `Memory` if unset; `max` if −1)
  - `pids.max`

  The directory goes when the container exits.
- **Volumes.** An image's declared volume that no mount covers appears in inspect `Mounts` as an anonymous writable `volume`, as on the daemon.

**Control routes** (same socket, never recorded):

| Route | Body → answer |
|---|---|
| `GET /_fake/v1/requests` | `{requests: [{seq, method, path, route, query: [[k,v]], body, status}]}`. Any `Env` value whose name contains `SECRET` is recorded as `<redacted>` |
| `DELETE /_fake/v1/requests` | clears the record |
| `GET`/`PUT /_fake/v1/behaviour` | `{create_delay_ms, start_delay_ms, holds: [create_before\|create_after\|start_before\|start_after], limits: applied\|withheld\|unlimited, info: {server_version, cgroup_version, cgroup_driver, live_restore, security_options}}`. Each member is optional, unknown ones are refused, and a `PUT` replaces the whole behaviour |
| `GET /_fake/v1/containers` | `{containers: [{id, name, image, state, pid, exit_code, labels, lease_dir, dir, stdout, stderr}]}` |
| `GET /_fake/v1/held` | `{held: [{seq, point, name}]}` |
| `POST /_fake/v1/release` | `{point?, abort?}` → `{released: n}`. An aborted request answers 503 without its effect |
| `POST /_fake/v1/daemon-restart` | `{ended: [id]}`. Held requests are aborted; every running group is killed and left `exited` 137, still listed |

A delayed or held create or start runs in its own task, so it still takes effect after its caller has given up (the E3b.23 case).

### 2. e2e support (`crates/stratum-e2e/tests/e2e/support/`)

`mod.rs` gains `pub(crate) mod work;`. **`binaries.rs`** gains the following; the existing `binaries()` is unchanged:

```rust
pub(crate) fn work_binaries() -> &'static WorkBinaries;   // built once, apart from binaries(), only when asked
impl WorkBinaries {
    pub(crate) fn fake_docker(&self) -> &PathBuf;   // must build, else panic with cargo's output
    pub(crate) fn runner(&self) -> &PathBuf;        // these four panic with cargo's output if their crates did not build
    pub(crate) fn proxy(&self) -> &PathBuf;
    pub(crate) fn report(&self) -> &PathBuf;
    pub(crate) fn probe(&self) -> &PathBuf;
}
```

**`work.rs`**:

```rust
pub(crate) enum Part { Signer, Controller, Pod, Gate, Proxy, Runner, Fake }
pub(crate) enum Point<'a> {
    FakeRequest { method: &'a str, route_suffix: &'a str }, // e.g. ("POST", "/containers/create"), ("POST", "/start")
    Held(&'a str),                                          // a fake hold point
    LeaseSocket(Option<&'a str>),                           // <lease bridge>/<lease>/pod.sock exists (any, or that lease)
    Log { part: Part, text: &'a str },                      // any instance's log of `part` contains `text`
}
pub(crate) enum JobBinary { Report, Probe, Path(PathBuf) }
pub(crate) struct JobImage { name, binary, args, volumes }
impl JobImage { report(); probe(name, &[args]); stand_in(name, &Path); with_volume(self, &str) }
pub(crate) fn image_id(name: &str) -> String;            // "sha256:" + SHA-256("stratum-e2e image <name>")
pub(crate) fn report_manifest(image: &str) -> Value;     // reports-input/ Read GET HEAD; reports/ Read Write GET HEAD PUT; timeout 300
pub(crate) fn probe_manifest(name: &str, image: &str) -> Value; // reports-input/ Read; probe/ Read Write
pub(crate) fn unix_call(socket, method, target, body: Option<&Value>) -> Option<(u16, Value)>;
pub(crate) fn runner_command(dirs: &WorkDirs, docker_socket: &Path, node: &str) -> Command; // `stratum-runner serve …`

pub(crate) struct FakeDocker { pub socket, pub state, pub cgroup, .. }
impl FakeDocker {
    start(dir, cgroup, Vec<JobImage>); restart(); kill(); stop();
    call(method, target, body) -> Option<(u16, Value)>;
    requests() -> Vec<Value>; creates() -> Vec<Value>; clear_requests();
    behaviour(&Value); held() -> Vec<Value>; release(Option<&str>) -> u64; daemon_restart() -> Vec<String>;
    containers() -> Vec<Value>; job_output() -> String; log() -> String;
}   // Drop: SIGTERM, then kills any job group still recorded

pub(crate) struct Service;   // one restartable process; logs of every instance kept: new, start(Command), running, pid, kill, stop, wait_line, log

pub(crate) struct WorkDirs { pub leases, pub runner, pub proxy, pub cgroup, pub docker, pub logs, .. }
impl WorkDirs { new(); runner_socket(); proxy_socket(); controller_args() -> Vec<OsString>; lease_socket(&str); lease_sockets() -> Vec<String> }

pub(crate) struct WorkStack { pub fake: FakeDocker, pub node: Stack, pub dirs: WorkDirs, .. }
impl WorkStack {
    fresh(sets) ; fresh_with(Vec<JobImage>, sets);       // images "report" and "probe" (plan mode) by default
    start(Part); stop(Part); kill(Part); restart(Part);
    reached(Point) -> bool; wait_for(Point, Duration); kill_at(Part, Point, Duration);
    approve(&Value manifest) -> String;                  // `stratum --json application add <file> --yes` as administrator
    runner_client() -> RunnerClient;
    log(Part) -> String; all_logs() -> String;           // every instance of every part, plus every job's output
}
```

How the stack is wired:

- **Directories.** The lease bridge is one host path: it is both the proxy's `--lease-dir` and the runner's `--lease-bridge`. `--cgroup-root` is shared by the fake and the runner.
- **Runner.** `serve --socket <runner>/runner.sock --docker-socket <docker>/docker.sock --node <node DID> --lease-bridge <leases> --cgroup-root <cgroup>`, with the default ceilings. It is ready when `RunnerClient::info` answers.
- **Proxy.** `--controller-socket <proxy>/proxy.sock --signer-socket <node signer-app.sock> --gate <gate proxy listener> --lease-dir <leases>`. It is ready when it is still alive after 200 ms; it has no socket of its own. A test waits for `Point::LeaseSocket` for the real thing.
- **Gate restarts.** `start(Part::Gate)` asserts that a running proxy's `--gate` address is still the gate's. `Stack` gives a restarted gate a new proxy-listener port, so a running proxy would otherwise forward to a dead port; the assertion fails loudly instead ("Needs the lead" 1).
- **Socket paths.** Every socket path, including `<leases>/<32 hex>/pod.sock`, is asserted to fit in 107 bytes.

## Decisions I took

1. **Images declare their arguments with `,arg=<value>`** in `--image`. A probe subcommand needs one image per probe (`JobImage::probe("head-loop", &["head-loop"])`), and the runner sends no `Cmd`. The probe's `--lease-dir` is global, so `stratum-probe head-loop --lease-dir X` parses.
2. **The record redacts every `Env` value whose name contains `SECRET`.** The fake has no `sha2` dependency, so the recorded secret is `<redacted>`, not its hash. Inspect returns `Env` as the daemon does, and A's runner drops it on parse. Nothing in the state directory holds `Env`.
3. **The subset is exactly A's list.** `/_ping` and `/version`, which I first served, now get 501 so that a negotiation fails loudly.
4. **Delays and timeouts are holds.** There are four hold points plus `create_delay_ms` and `start_delay_ms`. "Timed out" means a create held at `create_before` that the test releases after the caller has gone; a hold never released is a hang. Every effect runs in a spawned task, so a caller that disconnects does not cancel it.
5. **Three limit modes.** `applied`, `withheld` (no directory: the runner sees missing files) and `unlimited` (`max` everywhere: the runner sees different values). Both are failure modes the contract names.
6. **Two kinds of restart.** The control route's daemon restart keeps the containers, exited 137, as the real daemon does. A killed and restarted fake starts empty, after killing the groups the dead instance left. Its in-memory state is gone; this is documented.
7. **Killing a recorded group is guarded against PID reuse.** A group is killed only if its leader is gone (no new process can take a PID that is still a group's ID) or its leader's command line names the recorded binary. The same guard runs in `FakeDocker`'s `Drop`, as a backstop when a test SIGKILLs the fake.
8. **A container ends with its first process.** The rest of the group is killed, as a PID namespace teardown would.
9. **The bind source is checked at create and again at start**, as the daemon does.
10. **The work binaries are built apart from `binaries()`.** So the Step 2 and 3a scenarios never build or need the 3b-2 crates. The fake must build. If the other three crates fail to build, only the binary actually asked for panics.
11. **`WorkStack::kill` refuses SIGKILL for the signer, the controller and the gate.** `Stack` can only SIGTERM them, and its `stop_controller` asserts a clean exit. The refusal is a panic naming `WorkStack::stop`, not a silent SIGTERM.
12. **Points are observed from outside.** Fake requests, holds, lease sockets and log text. A deterministic kill point for "after the runner's create" or "after start, before `started`" is a hold (`create_after`, `start_after`) plus `wait_for(Point::Held(..))`, then `kill`, then `release`.
13. **Harness-only tests are named `work_*`.** The two support tests that prove an expectation are named `e3b_*`.
14. **A gate restart under a running proxy fails loudly.** It does not quietly restart the proxy, which would change what a "gate restarted" scenario tests.

## Expectations

| ID | Tests | Mutation that fails them (run, then reverted) |
|---|---|---|
| E3b.13 (fake half: what bollard sends is recorded; refusals as the rootless daemon) | `engine.rs`: `e3b_13_a_create_is_recorded_as_sent_and_inspect_echoes_its_profile`, `e3b_13_binds_are_refused_and_nothing_is_created`, `e3b_13_a_bind_mount_whose_source_is_missing_is_refused_and_not_created`; e2e `e3b_13_the_runners_bollard_backend_drives_the_fake_engine` (A's real `DockerBackend`: the recorded create has bind `Mounts` only, no `Binds`, no `StorageOpt`, logging and network `none`; limits verified; withheld limits mean `limits_verified: false` and a recorded kill; no secret in the runner's or the fake's logs) | Accepting `Binds` fails `e3b_13_binds_…`. Recording `Env` unredacted fails `e3b_13_a_create_…` (canary search). Inspect answering `HostConfig: {}` instead of the echo fails `e3b_13_the_runners_…` with the runner's `container_identity_conflict` on the repeated create |
| E3b.14 (label filters for two node DIDs on one daemon) | `e3b_14_label_filters_select_one_nodes_containers`; unit `e3b_14_label_filters_and_their_values` | A `label` filter that passes everything fails `e3b_14_label_filters_select_…` |
| E3b.15 (limit files from the request; withheld or ignored) | `e3b_15_cgroup_files_are_written_at_start_from_the_request_and_removed_at_exit`, `e3b_15_limits_withheld_or_ignored_are_not_written_as_requested`; unit `e3b_15_*` (3) | Writing files in `withheld` mode fails `e3b_15_limits_withheld_…` |
| E3b.18 (jobs outlive a killed runner, never the fake; daemon restart 137) | `e3b_18_a_job_runs_in_its_own_group_with_only_its_environment_and_the_lease_dir`, `e3b_18_a_daemon_restart_exits_every_running_container_with_137_and_keeps_it`, `e3b_18_the_fake_kills_its_process_groups_when_it_exits`, `e3b_18_a_restarted_fake_kills_the_groups_a_killed_instance_left`; e2e `e3b_18_the_fake_engine_runs_a_stand_in_job_and_acts_at_named_points` | Skipping the kill on exit fails `e3b_18_the_fake_kills_…`. Skipping the leftover sweep at start fails `e3b_18_a_restarted_fake_…` |
| E3b.23 (delayed, held and timed-out creates) | `e3b_23_a_held_create_takes_effect_after_its_caller_has_gone`, `e3b_23_a_create_held_after_its_effect_leaves_the_container_while_the_caller_waits` | Ignoring an abort at `create_before` fails `e3b_23_a_held_create_…` |
| E3b.28a (an image declaring a volume) | `e3b_28a_an_image_declaring_a_volume_shows_it_on_the_image_and_the_container` | — (not run as a mutation) |
| E3b.30 (no secret in the fake's record or logs) | unit `e3b_30_a_recorded_create_never_holds_the_lease_secret`; the canary checks in `e3b_13_a_create_…` and `work_fake_engine_…` | Recording `Env` unredacted fails both |

Other fake tests: stop (143 after TERM, 137 after KILL on a TERM-ignoring job, 304, 409), remove (409 unless forced), 501 for calls outside the subset (`/_ping`, `/version`, pause, networks, pull, exec), `info` switches, a non-socket path refused, ID and name lookups, version-prefix stripping, image spec parsing.

The e2e support tests:
- `e3b_13_the_runners_bollard_backend_drives_the_fake_engine`: see the table.
- `e3b_18_the_fake_engine_runs_a_stand_in_job_and_acts_at_named_points`: a stand-in job gets `--lease-dir`; the canary is absent from the record; a held start is released; the daemon restart gives 137; a killed fake leaves the job running and the restarted fake kills it; dropping `FakeDocker` ends the jobs.
- `work_service_kills_and_restarts_a_stand_in_child_keeping_every_log`.
- `work_image_ids_are_stable_and_well_formed`.
- `work_stack_starts_every_part_and_restarts_each_at_a_named_point`, `#[ignore]` for wave 2: it touches every `WorkStack` helper.

## Checks (CARGO_TARGET_DIR per the brief)

| Check | Result |
|---|---|
| `cargo fmt -p stratum-fake-docker -- --check` | clean |
| `rustfmt --check` on `support/{work,binaries,mod}.rs` | clean. **Disclosure:** early on I ran `cargo fmt -p stratum-e2e` (twice, in one check command each), which reformats every file of the package. It can only have changed formatting, and only in files that were not already formatted. Of the files I do not own, the one modified in the tree is engineer H's `tests/e2e/compose.rs`, which H was editing at the time; I cannot tell whether my run changed it. From then on I formatted my own files alone with `rustfmt` |
| `cargo clippy -p stratum-fake-docker --all-targets --locked -- -D warnings` | clean |
| `cargo clippy -p stratum-e2e --all-targets --locked -- -D warnings` | clean on the final run (the two findings earlier reported in engineer H's `compose.rs`, `too_many_lines` and `similar_names`, are gone in H's current tree) |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-fake-docker --no-deps` | clean |
| `cargo test -p stratum-fake-docker --locked` | 10 unit + 17 integration passed, 0 failed |
| `cargo test -p stratum-e2e --locked --test e2e -- e3b_13_the_runners e3b_18_the_fake work_` | 4 passed, 1 ignored |
| `cargo test -p stratum-e2e --locked --test e2e work_stack -- --ignored` | runs as far as `approve`: fake, runner and proxy started, runner `info.node` matched, the fake recorded `GET /info`. Then 404 `no such route` from `POST /api/v1/applications` (engineer D's route not yet present) |
| `cargo test -p stratum-e2e --locked --no-fail-fast` (whole suite) | 78 passed, 0 failed, 2 ignored (one is my whole-stack test, which waits on D's routes); exit 0 |

## Not done

1. **The controller does not get its work flags in the stack.** `WorkStack::fresh_with` starts the node with `Stack::fresh(sets)`. `Stack` cannot pass extra flags to `stratumd serve`, so the node runs no work until "Needs the lead" 1 lands. Once it does, the call in `work.rs` becomes `Stack::fresh_with_controller_args(dirs.controller_args(), sets)`, a one-line change by B (or by whoever the lead names).
2. **SIGKILL of the signer, the controller and the gate** (the E3b.18 points "controller killed …" and "signer restarted") needs `Stack` kill methods ("Needs the lead" 1). After that, the three `WorkStack::kill` arms call them, and `restart` uses `kill` for them.
3. **Nothing past approval has run.** That covers install, consent, a job, a result and the job points: they need D's routes and G's `stratum app` commands. Wave 2 calls:
   - `let mut s = WorkStack::fresh(&[]); let app = s.approve(&report_manifest(&image_id("report")));`
   - then the client (`s.node.tenant(&t, &["--json", "app", "install", &app, "--yes"])`, G's names);
   - then, for a kill point: `s.fake.behaviour(&json!({"holds":["start_after"]})); s.wait_for(Point::Held("start_after"), d); s.stop(Part::Controller); s.fake.release(None); s.start(Part::Controller);`
   - the secret search: `assert!(!s.all_logs().contains(secret_hex))`. The secret comes from the job's view (the probe can print a hash). The fake's record and logs never hold it.
4. **The pause-file and result-PUT points** (E3b.18 "after the result `PUT` and before it is reported") use H's pause file in `reports-input/`; the stack adds nothing for them beyond `Point::Log` and the pod data directory under `s.node.dirs.pods`.
5. **A gate restart under a running proxy** fails the assertion in `start(Part::Gate)` until `Stack` keeps the proxy-listener port ("Needs the lead" 1); the ignored whole-stack test restarts the gate after the proxy, and will hit it.
6. **The proxy's readiness is a liveness check** (alive after 200 ms). If C adds a ready line, `start(Part::Proxy)` should wait for it with `Service::wait_line`.

## Needs the lead

1. **`crates/stratum-e2e/tests/e2e/support/stack.rs`** (not mine) needs, for the work stack:
   - a field `pub(crate) controller_args: Vec<std::ffi::OsString>`, empty in `Stack::on`, appended by `start_controller` with `command.args(&self.controller_args)`;
   - a constructor that sets it before anything starts, e.g. `pub(crate) fn fresh_with_controller_args(args: Vec<OsString>, sets: &[&str]) -> Self` (as `fresh_with`, with the field set right after `Stack::on`);
   - `pub(crate) fn kill_controller(&mut self)`, `kill_signer(&mut self)` and `kill_gate(&mut self)`: `Proc::kill` (SIGKILL and reap), then clear `api`, or `gate_addr` and `proxy_gate_addr`, exactly as the matching `stop_*` does, without asserting a clean exit;
   - **a proxy-listener port kept across gate restarts**, chosen once as `pod_port` is (`free_port()`, passed as `--proxy-listen` on loopback). Otherwise every gate restart moves the listener and the proxy, which resolves `--gate` at each connection, is left pointing at a closed port.

   This blocks the stack from running work (Not done 1 and 2); nothing else in my part depends on it.
2. **`SendMessage` is not available to me in this session**, so I could not raise item 1 with you as it arose; it is here and in my final reply.
3. No dependency is missing. Recording the lease secret's hash, not `<redacted>`, would need `sha2` in `stratum-fake-docker`; I chose not to need it.
