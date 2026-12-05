# Step 3b-2, wave 1, engineer A: the runner

Date: 2026-12-05. Contract: `docs/expectations/step-3b.md` revision 2. Plan: `docs/evidence/step-3/step-3b2-plan.md` §3.3, §3.8, §3.9, §3.13, §3.14, Q8, Q12, Q14, Q15, Q21, §5.2 row A, §5.6, §7 risks 1–3.
Scope: `crates/stratum-runner/**` only. No manifest or lock file was edited.
The Docker API call list for engineer B is in `docs/evidence/step-3/step-3b2-runner-docker-calls.md`, copied from the module documentation of `src/docker.rs`.

Status: **done.** The crate is complete. It passes 59 tests, 6 of them against engineer B's `stratum-fake-docker` through the real bollard backend. fmt, clippy (`--locked`, all targets, with and without `fake`) and doc are clean. The real tenant daemon has not been exercised; that is the host trial's job (wave 3).

---

## What other crates see

### Binary `stratum-runner`

| Subcommand | Flags (defaults) | Behaviour |
|---|---|---|
| `serve` | `--socket /run/runner/runner.sock`, `--docker-socket /var/run/docker.sock`, `--node <did:nostr:…>` (required), `--lease-bridge <path as the tenant daemon sees it>` (required), `--cgroup-root /sys/fs/cgroup-tenant`, `--max-cpus 4` (whole CPUs), `--max-memory-bytes 4294967296`, `--max-pids 512`, `--max-tmp-bytes 1073741824` | Refuses to start unless every ceiling is above zero, `--cgroup-root` is a directory and the daemon passes the start checks (below). Then it binds the socket (mode 0660 after `bind()`) and serves until SIGTERM or SIGINT. Logs go to stderr (`tracing`, info level). Exit status 1 with an `anyhow` chain on refusal. |
| `normalise-profile` | none | Reads `docker inspect` JSON (an array of one, or one object) on stdin and prints the `job/1` normalised profile as pretty JSON on stdout. It never prints `Config.Env`, and an error never quotes the input. |

### `runner.sock` routes

These are exactly `stratum_work_wire::runner`'s, served by axum on a Unix listener. Every error is `{"error":{"code","message","field"?}}` with fixed text.

| Route | 200 answer | Refusals |
|---|---|---|
| `GET /v1/info` | `Info { boot, node, daemon, images, slots: [] }` | 503 `daemon_unavailable`, 502 `daemon_error` |
| `GET /v1/images/{image_id}` | `ImageFacts { image_id, volumes }` (sorted) | 400 `bad_request` field `image_id`; **404** `image_absent`; 503 / 502 |
| `POST /v1/containers` | `Created { name, id, state, limits_verified }` | 400 `bad_request` with `field` (see "Validation"); 409 `create_expired`, `container_identity_conflict`, `image_absent`, `image_has_volumes`; 503 `daemon_unavailable` or 502 `daemon_error` (outcome may be unknown: treat as an unknown create); 500 `internal` if the create task panicked |
| `POST /v1/containers/{lease}/stop` | `Stopped { state, exit_code }`. A running container gets SIGTERM (named in the call, so an image's `STOPSIGNAL` cannot replace it), 10 s, then SIGKILL. **A container created and never started is removed** and reported `absent`. | 400 field `lease`; 404 `not_found`; 503 / 502 |
| `POST /v1/owners/{pk}/stop` | `OwnerStopped { remaining }`: every container of the owner, of every generation, ended at once, then listed in any state | 400 field `owner`; 503 / 502 (then nothing is known to have stopped) |
| `GET /v1/containers[?owner=<64 hex>]` | `ContainerList`. Without `owner`: every container carrying this node's label (Q8). Any other query is 400 field `owner`. | 503 / 502: a list never answers empty when it could not ask |
| `DELETE /v1/containers/{lease}` | `{}`; also `{}` when the container is already gone | 400 field `lease`; 409 `conflict` while `running`; 503 / 502 |
| any other path | — | 404 `not_found`; a known path with the wrong method is 405 `bad_request` |

**Start checks** (E3b.14). The runner refuses to start if the daemon reports `live_restore` on, a cgroup version other than 2, a cgroup driver other than `systemd`, or no security option equal to `seccomp` or containing `name=seccomp`. It also refuses if the daemon does not answer `info`.

### Library `stratum_runner` (unpublished)

```rust
// backend.rs: the runtime boundary (E3b.34)
pub trait RuntimeBackend: Send + Sync + 'static {            // exactly plan §3.13
    fn info(&self) -> impl Future<Output = Result<DaemonInfo, BackendError>> + Send;
    fn image(&self, id: &ImageId) -> impl Future<Output = Result<Option<ImageFacts>, BackendError>> + Send;
    fn images(&self) -> impl Future<Output = Result<Vec<ImageId>, BackendError>> + Send;
    fn create(&self, spec: &ContainerSpec) -> impl Future<Output = Result<ContainerHandle, BackendError>> + Send;
    fn start(&self, id: &ContainerId) -> impl Future<Output = Result<(), BackendError>> + Send;
    fn inspect(&self, name: &str) -> impl Future<Output = Result<Option<ContainerFacts>, BackendError>> + Send;
    fn list(&self, node: &DidNostr) -> impl Future<Output = Result<Vec<ContainerFacts>, BackendError>> + Send;
    fn stop(&self, id: &ContainerId, grace: Duration) -> impl Future<Output = Result<(), BackendError>> + Send;
    fn kill(&self, id: &ContainerId) -> impl Future<Output = Result<(), BackendError>> + Send;
    fn remove(&self, id: &ContainerId) -> impl Future<Output = Result<(), BackendError>> + Send;
}
pub struct ContainerId;      // 64 lower hex; ContainerId::parse(&str) -> Option<Self>; as_str()
pub struct SpecEnv;          // NAME=value strings, zeroised; Debug prints names only; names(), expose()
pub struct BindMount { pub source: String, pub target: String, pub read_only: bool }
pub struct ContainerSpec { name, image, labels, env: SpecEnv, user, readonly_rootfs, cap_drop, security_opt,
                           network_mode, ipc_mode, pid_mode, cgroupns_mode, mounts: Vec<BindMount>,
                           tmpfs, memory, memory_swap, pids_limit, nano_cpus, log_driver, restart_policy }
pub struct ContainerHandle { pub id: ContainerId }
pub struct ContainerFacts { id, name, labels, state, exit_code, started_at, profile: NormalisedProfile } // never Env
pub enum BackendError { Unreachable, Refused { status: u16 }, Malformed }   // #[non_exhaustive]; no daemon text

// docker.rs: the only bollard user
pub const DOCKER_API_VERSION: bollard::ClientVersion;      // 1.47
pub struct DockerBackend; impl DockerBackend { pub fn connect(socket: &Path) -> Result<Self, BackendError>; pub fn socket(&self) -> &Path; }

// profile.rs (E3b.13)
pub const JOB_USER: &str = "65532:65532"; pub const LEASE_DIR_TARGET: &str = "/run/stratum";
pub const TMP_TARGET: &str = "/tmp"; pub const STOP_GRACE: Duration = 10 s;
pub fn build_spec(node: &DidNostr, lease_bridge: &str, request: &CreateRequest) -> ContainerSpec;
pub fn expected(spec: &ContainerSpec) -> NormalisedProfile;
pub fn normalise(inspect: &serde_json::Value) -> Result<NormalisedProfile, NormaliseError>;
pub struct NormalisedProfile { version, image, user, readonly_rootfs, cap_add, cap_drop, security_opt, privileged,
    devices, network_mode, pid_mode, ipc_mode, cgroupns_mode, mounts, effective_mounts, binds, storage_opt, tmpfs,
    memory, memory_swap, pids_limit, nano_cpus, log_driver, restart_policy, runtime_mounts }  // Serialize + Deserialize
impl NormalisedProfile { pub fn differences(&self, other: &Self) -> Vec<&'static str>; }   // ignores runtime_mounts
pub struct ProfileMount { kind, source, target, read_only }  pub struct RuntimeMount { target, kind }

// cgroup.rs (E3b.15)
pub trait CgroupReader: Send + Sync + 'static { fn read(&self, full_id: &ContainerId) -> Result<CgroupLimits, CgroupError>; }
pub struct FsCgroupReader; // new(root); reads <root>/docker-<full id>.scope/{cpu.max,memory.max,memory.swap.max,pids.max}
pub struct CgroupLimits { cpu_max, memory_max, memory_swap_max, pids_max }  // expected(&RunLimits), mismatches(&Self)
pub enum CgroupError { Missing { file }, Unreadable { file, source } }

// validate.rs (E3b.14)
pub const MAX_CREATE_BYTES: usize = 65536;
pub struct Ceilings { cpus_milli: u32, memory_bytes, pids, tmp_bytes }   // Ceilings::DEFAULT = 4000, 4 GiB, 512, 1 GiB
pub fn parse_create(body: &[u8]) -> Result<CreateRequest, Refusal>;
pub fn validate(request: &CreateRequest, ceilings: &Ceilings) -> Result<(), Refusal>;

// service.rs
pub struct RunnerConfig { pub node: DidNostr, pub lease_bridge: String, pub ceilings: Ceilings }
pub enum StartError { DaemonUnavailable, LiveRestoreOn, CgroupVersion(u32), CgroupDriver(String), NoSeccomp, NoRandom }
pub fn check_daemon(daemon: &DaemonInfo) -> Result<(), StartError>;
pub struct Runner<B, C>;   // start(config, backend, cgroup).await; info, image, create, stop, stop_owner, list, remove; node(), boot(), backend()

// server.rs
pub const SOCKET_MODE: u32 = 0o660;
pub fn router<B, C>(runner: Arc<Runner<B, C>>) -> axum::Router;
pub fn bind_socket(path: &Path) -> io::Result<tokio::net::UnixListener>; // stale socket replaced, other file refused, chmod after bind
pub async fn serve<B, C>(listener, runner, shutdown) -> io::Result<()>;

// refusal.rs
pub struct Refusal { pub status: u16, pub code: &'static str, pub message: &'static str, pub field: Option<&'static str> }
pub const DAEMON_UNAVAILABLE: &str = "daemon_unavailable";  // 503
pub const DAEMON_ERROR: &str = "daemon_error";              // 502

// time.rs
pub fn parse_rfc3339(text: &str) -> Option<UnixTime>;       // None before 1970 (Docker's "never started")

// fake.rs: #[cfg(any(test, feature = "fake"))]
pub struct FakeBackend;  // new(), good_daemon(), set_daemon, go_down/come_up, add_image(&ImageId, &[&str]),
                         // set_limits(LimitsMode), set_create_delay, ignore_label_filter, adopt(spec, state),
                         // exit(name, code), calls(), created_specs(), state_of(name), container_count()
pub enum LimitsMode { Apply, Withhold, SwapUnlimited }
pub enum FakeCall { Info, Images, Image, Create(Box<ContainerSpec>), Start, Inspect, List, Stop, Kill, Remove }
pub struct FakeCgroup;   // new(&FakeBackend)
```

### Labels and name (Q14)

The labels are `org.stratum.node` (`did:nostr:<hex>`), `org.stratum.owner` (64 hex), `org.stratum.generation`, `org.stratum.installation` (32 hex), `org.stratum.lease` (32 hex) and `org.stratum.profile` (`job/1`). The name is `stratum-<first 16 hex of the node key>-<lease>`.

### Files and sockets

- `runner.sock`, created by `bind_socket`. A stale socket is unlinked, any other file refuses, then `bind`, then `chmod 0660`.
- The runner reads `<cgroup-root>/docker-<full id>.scope/{cpu.max, memory.max, memory.swap.max, pids.max}`.
- The job's only host-sourced mount is `<lease-bridge>/<lease>`, at `/run/stratum`, read-only, `HostConfig.Mounts` type `bind`.

---

## Decisions I took

1. **Docker API pinned to 1.47.** Docker 29 accepts 1.44 and later, and bollard's default (1.57) would be refused as too new by the target host's 29.9.2. Every member the runner sends and reads exists at 1.47.
2. **The `/tmp` tmpfs is `HostConfig.Tmpfs`**, with `size=<tmp_bytes>,noexec,nosuid,nodev`, not a `Mounts` entry. The contract's `Mounts` rule is about bind mounts (a missing source must be refused), and `TmpfsOptions.Options` (for `noexec` in `Mounts`) needs API 1.46 or later. `HostConfig.Mounts` holds only the lease bind. A `tmpfs` entry at `/tmp` in inspect's top-level `Mounts` is moved to `runtime_mounts`.
3. **Normalised profile.** Besides E3b.13's members it compares `image` and `effective_mounts`, the inspect top-level `Mounts`, so "any unexpected writable or host-sourced mount fails" is checked on what the daemon actually made. `runtime_mounts`, which is listed and never compared, holds Docker's standard OCI mounts (`/proc`, `/dev`, `/dev/pts`, `/dev/mqueue`, `/dev/shm`, `/sys`, `/sys/fs/cgroup`) and the generated files (`/etc/resolv.conf`, `/etc/hostname`, `/etc/hosts`), so the host trial can match `mountinfo` against it. Spellings are normalised: an empty `PidMode` reads `private`, an empty restart name reads `no`, `CAP_` prefixes are dropped, and `no-new-privileges:true` reads as `no-new-privileges`.
4. **Identity check.** A container with the name must carry this node's label, each of the six `org.stratum.*` labels with the request's value (Docker merges image labels into the container's, so extra labels are ignored), and a profile with no differences. Otherwise the answer is 409 `container_identity_conflict`, and the container is neither started, stopped nor removed.
5. **An existing container with the same identity.** If it is `created`, the runner starts it and verifies it. If it is `running`, the runner reads its cgroup files again. If it is `exited`, the answer is `limits_verified: false`, because the scope is gone and nothing can be verified.
6. **Stopping a `created` container removes it** and reports `absent`. It never ran, has no exit code, and would otherwise read as `may_run()` for ever.
7. **`DELETE` is idempotent** (`{}` when already gone) and refused only while `running`.
8. **An unscoped list is ordered too.** Every owner call holds a shared lock, and the unscoped list takes it exclusively, so it waits for every create already begun (rule 2 extended to reconcile's list).
9. **A stop or remove for a lease waits for that lease's create.** The owner of every arriving create is registered by lease before it queues, so `stop(lease)` takes the right owner's lock even before the container exists. Without this, a stop racing its create would answer 404 and the create would then land.
10. **When a create is "begun", and disconnects.** `not_after` is read once the owner's lock is held, on `CLOCK_MONOTONIC` (`MonoNanos::now`). From then on the create runs in its own task holding the locks, so a disconnect cannot leave a container half made. A create still waiting for the owner's lock when its caller disconnects is never begun: hyper drops the request's future on the closed connection, and the wait goes with it. The contract's "or whose caller has disconnected" is met and tested (`e3b_23_a_create_whose_caller_disconnected_while_queued_is_never_begun`). As the contract says, this alone does not close the race; `not_after` does.
11. **Daemon failures** are 503 `daemon_unavailable` (unreachable or timed out: the outcome is unknown) and 502 `daemon_error` (refused or malformed). These codes are new and are not in `stratum_work_wire::runner::codes`. A daemon's message text is never kept, because it could echo the request.
12. **A failed kill after a limits mismatch is an error answer** (503 or 502), not `limits_verified: false`, so the controller cannot take the container as already killed.
13. **After a failed create or start,** the runner kills and removes whatever the daemon made under that name, if it is this node's, as a best effort. Anything left carries its labels and shows in the next list.
14. **Two consistency checks beyond the contract's list.** `env.STRATUM_INSTALLATION` must equal `installation`, and `env.STRATUM_POD` must equal `/pods/<owner>/`. Each failure is a 400 naming the variable.
15. **A refusal never quotes the body.** `parse_create` tries the typed parse first. On failure it walks a `serde_json::Value` to name the member (`lease`, `limits.pids`, `env.STRATUM_LEASE_SECRET`, `env` for an unknown name, `body` for an unknown top-level member, a repeat or non-JSON), never passes on serde's message, and zeroises every string of the walked document. Every refusal message is a `&'static str`.
16. **`GET /images/{id}/json` must answer with the same `Id`,** or the image is treated as absent, because Docker also accepts prefixes and references.
17. **bollard's per-request timeout is 60 s,** above the 10 s stop grace.
18. **`--max-cpus` takes whole CPUs** (× 1000 for millicpus), like `limits.job_max_cpus` in wave 0.
19. **An owner stop ends all of the owner's containers concurrently.** If any end fails, the answer is that failure, so nothing is claimed stopped.
20. **`State.StartedAt` is parsed by a small RFC 3339 reader** in `time.rs`, because `time` is not a runner dependency. `0001-01-01T00:00:00Z` reads as never started.
21. **Stop names its signal.** The stop call sends `signal=SIGTERM&t=10`, so an image's `STOPSIGNAL` cannot replace the contract's SIGTERM.
22. **No `log` logger and no `tracing-log` bridge.** bollard logs request and response bodies (including `Env`) through `log` at debug and trace level; with no logger those records go nowhere. `cargo tree -p stratum-runner -e normal,features` shows no `tracing-log`, `env_logger` or similar, and no TLS crate.

---

## Expectations

| ID | Tests | Mutation that fails them (tried and reverted where marked ✔) |
|---|---|---|
| E3b.13 | `docker::tests::e3b_13_the_create_body_uses_mounts_of_type_bind_and_never_binds_or_storage_opt`; `tests::profile::e3b_13_the_spec_is_the_fixed_profile`, `…_the_only_host_sourced_mount_is_the_lease_directory_read_only`, `…_docker_inspect_normalises_to_the_expected_profile`, `…_normalise_never_includes_the_environment`, `…_each_profile_member_is_compared` (16 members, one at a time), `…_an_unexpected_writable_or_host_sourced_mount_fails`, `…_normalise_refuses_anything_but_one_container`; `tests::service::e3b_13_the_created_spec_matches_the_expected_profile`, `…_the_same_identity_returns_the_existing_container`, `…_a_reused_name_with_other_labels_is_an_identity_conflict`, `…_a_reused_name_with_another_profile_is_an_identity_conflict`; `tests/fake_docker.rs` `e3b_13_bollard_builds_the_fixed_profile_and_the_fake_echoes_it`; `tests/normalise_profile.rs` `e3b_13_normalise_profile_prints_the_profile_without_the_environment` | ✔ adding `binds: Some(vec![])` to the create body fails the docker unit test. Dropping any member from `differences` fails `…_each_profile_member_is_compared`. Mounting the bridge root fails `…_the_only_host_sourced_mount…` |
| E3b.14 | `tests::validate::e3b_14_*` (9 tests: extra name, repeated name, zero / negative / over-ceiling limits, tmp ≥ memory, malformed lease, slot, inconsistent environment, each malformed member named); `tests::service::e3b_14_an_absent_image_is_refused`, `…_a_create_past_its_not_after_is_refused_before_anything`, `…_a_create_whose_not_after_passes_in_the_queue_is_refused`, `…_two_runners_for_two_nodes_on_one_daemon_see_only_their_own`, `…_the_runner_checks_the_node_label_even_if_the_daemon_filter_fails`, `…_the_runner_refuses_to_start_on_a_daemon_it_cannot_trust`; `tests/fake_docker.rs` `e3b_14_two_runners_for_two_nodes_on_one_daemon`, `e3b_14_the_runner_refuses_a_daemon_with_live_restore_or_without_seccomp` | ✔ checking `not_after` before taking the owner lock fails `…_passes_in_the_queue…`. ✔ trusting the daemon's label filter (dropping `self.ours`) fails `…_even_if_the_daemon_filter_fails` |
| E3b.15 | `tests::service::e3b_15_a_create_with_applied_limits_is_verified_and_running`, `…_limits_not_applied_are_killed_and_reported` (no files; `memory.swap.max` = `max`); `tests/fake_docker.rs` `e3b_15_limits_ignored_by_the_daemon_are_killed_and_reported` (B's fake in withheld mode, real `FsCgroupReader`) | ✔ treating every read as verified fails `…_limits_not_applied_are_killed_and_reported` |
| E3b.28a (runner half) | `tests::service::e3b_28a_an_image_declaring_a_volume_is_refused_at_create` (also the images route's volumes and its 404); `tests/fake_docker.rs` `e3b_28a_an_image_declaring_a_volume_is_refused_at_create` | Skipping the volume check sends the create and fails both |
| E3b.34 | `tests/boundary.rs` `e3b_34_bollard_is_named_only_in_the_docker_backend`; wave 0's `stratum-work-wire/tests/boundary.rs` (workspace `cargo tree -i bollard`) | A `use bollard` in any other runner file fails the boundary test |
| Risk 1 (secret) / E3b.30 runner part | `tests::secret::e3b_30_the_lease_secret_never_appears_in_answers_logs_or_debug_output`: nine bodies carrying the canary over the real socket (an extra name holding it, upper case, too long, as the lease, over-ceiling, expired, identity conflict, truncated, accepted); every answer, the `Debug` of the request, spec and recorded calls, a normalised profile, and every log line of the test binary at trace level, searched case-insensitively. A positive control shows the secret did reach the container's `Env`. Also `tests/normalise_profile.rs` `e3b_30_bad_input_fails_without_quoting_it`. | ✔ a `tracing::debug!` of the create body fails it. ✔ a `SpecEnv` `Debug` that prints values fails it |
| E3b.23 (runner half: rule 2, the disconnect, a created container) | `tests::service::e3b_23_rule_2_a_list_for_an_owner_waits_for_a_create_begun`, `…_rule_2_an_unscoped_list_waits_for_every_create_begun`, `…_rule_2_a_stop_for_a_lease_whose_create_is_running_waits_and_stops_it`, `…_rule_2_another_owner_is_not_held_up`, `…_a_created_container_that_never_started_is_removed_by_a_stop`; `tests::server::e3b_23_a_create_whose_caller_disconnected_while_queued_is_never_begun` | ✔ removing the owner lock from the owner-scoped list fails `…_a_list_for_an_owner_waits…`. ✔ detaching the whole create, queue wait included, into a spawned task fails the disconnect test |
| E3b.22 / E3b.25 (runner half) | `tests::service::e3b_22_an_unreachable_daemon_is_never_reported_as_stopped` (503, never an empty list); `…::e3b_25_owner_stop_ends_every_generation_and_lists_what_remains` | Answering an empty list when the daemon is down fails the first. Filtering the owner stop by generation fails the second |
| E3b.33 / risk 2 (socket mode, mounts) | `tests/socket_mode.rs` `e3b_33_the_socket_is_0660_after_bind_under_umask_077` (also a stale socket replaced), `e3b_33_a_file_that_is_not_a_socket_refuses`; the lease-mount tests under E3b.13 | Removing the `chmod` leaves the socket at 0700 under umask 077 and fails the test (predicted, not tried) |

Further tests:
- `tests::service::e3b_19_remove_is_refused_while_running_and_idempotent_after`: a container is removed only once exited, which supports E3b.19's "not before its container is stopped".
- `tests::server::e3b_35a_the_client_drives_every_route`: wave 0's `RunnerClient` against this server, including `/v1/info`'s boot, cgroup version and `live_restore` for readiness.
- `tests::server::e3b_14_refusals_are_wire_errors` and `e3b_14_a_create_body_over_64_kib_is_refused`.
- `tests/fake_docker.rs` `e3b_35a_the_controller_client_drives_the_runner_over_runner_sock_on_the_fake`: `RunnerClient` → `runner.sock` → `DockerBackend` → B's fake. It covers info, create, stop, list (with `started_at` read) and remove.

The fake-engine integration test also asserts that no call answered 501 and that every path carries `/v1.47/`. So the call list B serves and the calls bollard makes agree.

---

## Check results

All checks ran with `CARGO_TARGET_DIR` set to this engineer's own target directory.

| Command | Result |
|---|---|
| `cargo fmt -p stratum-runner -- --check` | clean |
| `cargo clippy -p stratum-runner --all-targets --locked -- -D warnings` | clean |
| `cargo clippy -p stratum-runner --all-targets --locked --features fake -- -D warnings` | clean |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-runner --no-deps --locked` (also with `--features fake`) | clean |
| `cargo test -p stratum-runner --locked --no-fail-fast` | **59 passed, 0 failed**: lib 43, `boundary` 1, `fake_docker` 6, `normalise_profile` 2, `socket_mode` 2, doc-tests 5 |
| `cargo tree --locked -e normal -i bollard --workspace` | `stratum-runner` is the only dependent |
| `cargo tree --locked -p stratum-runner -e normal,features` | no `tracing-log` or other `log` backend; no `rustls`, `ring`, `openssl` or `native-tls` |
| Mutations | 8 tried (the ✔ rows above), each failed its named test, each reverted and checked by SHA-256 against a saved copy |

`tests/fake_docker.rs` builds `stratum-fake-docker` with `cargo build -p stratum-fake-docker --bins --message-format=json`, as the e2e target builds its binaries. It builds with `--locked`, so the lock file is never rewritten. It finds `sleep` on the test's own `PATH`, because a fake container's environment is exactly the create's `Env` and holds no `PATH`. After the full run, no fake engine or job process was left running.

---

## Not done

- **The real tenant daemon.** The real daemon is not exercised here (no Docker, by instruction). E3b.13, E3b.15 and E3b.16 against it belong to the host trial, which will run `stratum-runner normalise-profile` on `docker inspect` output.
- **`cargo +1.89 build -p stratum-runner --locked`** was not run: no 1.89 toolchain is installed (as in wave 0).
- **Two things to watch in the host trial**, because they can only be seen on the real daemon:
  - Under the containerd snapshotter, inspect's top-level `Image` might not equal the image ID the runner asked for. If it differs, every repeated create of the same lease answers `container_identity_conflict`, and E3b.13 shows a mismatch on `image`.
  - The rootless daemon might add `SecurityOpt` entries of its own.

  `stratum-runner normalise-profile` on the host shows both. Either would need a normalisation rule in `profile.rs`, not a change to the profile.

## Needs the lead

1. **The controller's runner timeout and stop.** `RunnerClient`'s default timeout is 10 s, and a stop of a container that ignores SIGTERM takes 10 s plus the kill, as do owner stops. So such a stop will regularly time out on the client side. That is safe (an I/O error leaves `work` at `stopping`), but it never confirms. Engineers E and F should call `stop` and `stop_owner` with `RunnerClient::with_timeout` of about 30 s, and keep 10 s for the rest.
2. **Limits the daemon cannot represent exactly.** The kernel rounds `memory.max` down to the page size, so a `memory_bytes` that is not a multiple of 4096 always fails verification (`limits_not_applied`). Docker also refuses `Memory` below 6 MiB, which the runner answers 502 `daemon_error`. Manifest validation in `stratum-node-core` (published, wave 0's file) could require `memory_bytes` to be a multiple of 4096 and at least 6 MiB, so that approval refuses what can never run.
3. **The new runner codes** `daemon_unavailable` (503), `daemon_error` (502) and `internal` (500) could be named in `stratum_work_wire::runner::codes` (wave 0's file). Callers should treat 503 `daemon_unavailable` and any I/O error on a create as a create of unknown outcome (rule 3).
4. **Run `cargo +1.89 build -p stratum-runner --locked`, `cargo deny check` and `cargo audit` in CI** before wave 5 (E3b.34; repeated from wave 0).
