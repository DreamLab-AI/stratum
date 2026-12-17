//! A fake of the Docker Engine API subset the runner uses, for tests only.
//!
//! **Unpublished, test support.** It is never put in an image or in the
//! deployment workspace.
//!
//! The fake listens on a Unix socket and answers the requests the runner's
//! real `bollard` backend makes, so the runner's request building (bind
//! `Mounts` and never `Binds`, no `StorageOpt`, logging `none`, network
//! `none`) is recorded and compared with the expected profile without a
//! container daemon. A started "container" is the job image's binary run as
//! a host process in its own process group, so it outlives a killed runner.
//! The fake writes each container's cgroup limit files under its
//! `--cgroup-root` from the create request, or withholds them in its
//! ignore-limits mode. Behaviour switches (create delay, create timeout,
//! ignored limits, a daemon restart that exits everything with 137) are set
//! through a control route under `/_fake/v1/` on the same socket. Any API
//! call outside the pinned subset is answered 501, so an unexpected call
//! fails loudly.
//!
//! # The Docker API subset
//!
//! The subset is exactly the calls the runner's `DockerBackend` makes, as
//! its module documentation lists them (`crates/stratum-runner/src/docker.rs`,
//! copied in `docs/evidence/step-3/step-3b2-runner-docker-calls.md`).
//! Paths are as `bollard` 0.22.0 sends them: prefixed with the pinned API
//! version (`/v1.47/…` from the runner), which the fake strips whatever its
//! number. Query parameters are as `bollard-stubs` 1.57.0-rc.29.10.0
//! serialises them, with defaults present where bollard writes them
//! (`platform=` on create); unknown parameters are ignored, as the daemon
//! ignores them.
//!
//! | Method | Path | `bollard` call | Answer |
//! |---|---|---|---|
//! | `GET` | `/info` | `info` | 200 `SystemInfo`: `CgroupVersion` `"2"`, `CgroupDriver` `systemd`, `LiveRestoreEnabled` false, `SecurityOptions` with `name=seccomp,profile=builtin` (each switchable) |
//! | `GET` | `/images/json` | `list_images` | 200 `[ImageSummary]` |
//! | `GET` | `/images/{id}/json` | `inspect_image` | 200 `ImageInspect` with `Config.Volumes` as an object; 404 |
//! | `POST` | `/containers/create?name=` | `create_container` | 201 `{Id, Warnings}`; 400 `Binds`, missing bind source (a directory or a file), bad name or swap; 404 image; 409 name in use |
//! | `GET` | `/containers/json?all=&limit=&filters=` | `list_containers` | 200 `[ContainerSummary]`; filters `label` (`k` or `k=v`, all must match), `name`, `id`, `status` |
//! | `GET` | `/containers/{id}/json` | `inspect_container` | 200 `ContainerInspectResponse`, with `HostConfig` echoed from the create, `Config.Env` included as the daemon includes it, and non-empty `ResolvConfPath`, `HostnamePath`, `HostsPath`; 404 |
//! | `POST` | `/containers/{id}/start` | `start_container` | 204; 304 running; 400 exec or mount failure; 404 |
//! | `POST` | `/containers/{id}/stop?t=&signal=` | `stop_container` | 204 after exit (SIGTERM, then SIGKILL after `t`, default 10 s); 304 not running; 404 |
//! | `POST` | `/containers/{id}/kill?signal=` | `kill_container` | 204 (waits for exit after SIGKILL); 409 not running; 404 |
//! | `DELETE` | `/containers/{id}?force=` | `remove_container` | 204; 409 running without `force`; 404 |
//!
//! Anything else is 501 `{"message": …}`, including `/_ping`, `/version`
//! (so a version negotiation fails loudly), pulls, logs, exec, wait and
//! events. Errors are always
//! `{"message": …}`, as `bollard` decodes them. `{id}` is a full ID, a
//! name with or without its leading `/`, or a unique ID prefix.
//!
//! # Containers
//!
//! A container of image `<id>` (given as `--image <id>=<binary>…`) runs
//! `<binary>` with the image's `arg=` values, or the create's `Cmd` if it
//! has one, then, in this order, the source of each bind mount the process
//! must find, since a host process sees no mount:
//!
//! | Bind target | Appended | So that |
//! |---|---|---|
//! | `/run/stratum` | `--lease-dir <source>` | the job finds its lease socket at `<source>/pod.sock` |
//! | `/workspace` | `--workspace-dir <source>` | a job, or `stratum-runner wipe-slot` and `check-slot`, acts on the slot's directory |
//! | `/run/stratum-egress` | `--egress-dir <source>` | the job finds its egress socket at `<source>/egress.sock` (Step 4f, slice 3) |
//! | `/run/stratum-wipe/report.json` | `--report <source>` | `wipe-slot` and `check-slot` write the report file the runner made |
//! | `/run/stratum-wipe/member/auth`, `…/cache`, `…/member-skills` | `--auth-dir <source>`, `--cache-dir <source>`, `--member-skills-dir <source>` | `wipe-slot` and `check-slot` act on the slot's member directories the runner named in `Cmd` with `--member-dirs` |
//!
//! A job image whose container mounts a slot must therefore accept
//! `--workspace-dir`. A bind source may be a directory or a regular file;
//! either must exist. The two slot targets repeat the runner's
//! `WORKSPACE_TARGET` and `WIPE_REPORT_TARGET`, and the member directory
//! targets its `MemberDir::target`: this crate does not depend on the ones
//! that define them.
//!
//! The environment is exactly the create's `Env`, plus any entries a test
//! queued for that create with `inject-env`. The process runs in its
//! own process group, with output in `<state-dir>/containers/<id>/stdout`
//! and `stderr` (kept after removal). It is not run as user `65532`, and
//! no namespace, mount or network isolation is applied: the fake proves
//! routing and recovery, not isolation.
//!
//! When the first process exits, the rest of its group is killed and the
//! container is `exited` with the process's code, or 128 plus the signal
//! that ended it. While it runs, its process group is recorded in
//! `<state-dir>/containers/<id>/pgid`. The fake kills every group on
//! SIGTERM or SIGINT, and at start kills any group a previous instance
//! left recorded, so no job outlives the fake.
//!
//! # Cgroup files
//!
//! When a container starts, `<cgroup-root>/docker-<full id>.scope/` gets
//! `cpu.max` (`<NanoCpus / 10000> 100000`), `memory.max` (`Memory`),
//! `memory.swap.max` (`MemorySwap − Memory`; as much as `Memory` if
//! `MemorySwap` is unset; `max` if it is −1) and `pids.max` (`PidsLimit`),
//! each `max` when unset. The directory goes when the container exits.
//!
//! # Control routes
//!
//! | Method | Path | Body | Answer |
//! |---|---|---|---|
//! | `GET` | `/_fake/v1/requests` | — | `{requests: [{seq, method, path, route, query: [[k, v]], body, status}]}`; an `Env` value whose name contains `SECRET` is recorded as `<redacted>` |
//! | `DELETE` | `/_fake/v1/requests` | — | `{}` |
//! | `GET`, `PUT` | `/_fake/v1/behaviour` | `{create_delay_ms, start_delay_ms, holds: ["create_before" \| "create_after" \| "start_before" \| "start_after"], limits: "applied" \| "withheld" \| "unlimited", info: {server_version, cgroup_version, cgroup_driver, live_restore, security_options}}`, every member optional, replaced whole | the behaviour |
//! | `GET` | `/_fake/v1/containers` | — | `{containers: [{id, name, image, state, pid, exit_code, labels, lease_dir, workspace_dir, report, injected_env, dir, stdout, stderr}]}` |
//! | `GET` | `/_fake/v1/held` | — | `{held: [{seq, point, name}]}` |
//! | `POST` | `/_fake/v1/release` | `{point?, abort?}` | `{released: n}` |
//! | `POST` | `/_fake/v1/daemon-restart` | — | `{ended: [id]}`: held requests aborted, every running container killed and left `exited` 137 |
//! | `POST` | `/_fake/v1/inject-env` | `{name_contains, env: ["NAME=value"]}` | `{waiting: n}`: the entries are added to the environment of the next create whose name contains `name_contains`, once; they reach the process, win over the create's own entry of the same name, and are not shown by `inspect`. 400 for an empty `name_contains` or `env`, or an entry without a name |
//!
//! A delayed or held create or start runs in a task of its own, so it takes
//! effect even after its caller has given up: the dangerous case of a
//! create whose call timed out.

mod control;
mod docker;
mod engine;
mod options;

use std::io::Write as _;
use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
use std::sync::Arc;

use anyhow::{bail, Context as _, Result};
use axum::Router;
use tokio::net::UnixListener;
use tokio::signal::unix::{signal, SignalKind};

pub use engine::HOLD_FLAG;
pub use options::{Args, ImageSpec, ImageSpecError};

/// Runs this process as the start gate of one held container when it was
/// started with [`HOLD_FLAG`], the release directory and the command, as
/// the engine starts a gated job. Returns the exit code if it did (the
/// gate returns only when it could not run the command) and `None` for any
/// other command line.
#[must_use]
pub fn hold_entry(args: &[std::ffi::OsString]) -> Option<u8> {
    let [_, flag, release, command @ ..] = args else {
        return None;
    };
    if flag.to_str() != Some(HOLD_FLAG) {
        return None;
    }
    Some(stratum_start_gate::run(
        std::path::Path::new(release),
        command,
    ))
}

/// Runs the fake engine until SIGTERM or SIGINT, then kills every
/// container's process group and removes its socket.
///
/// Writes `stratum-fake-docker listening socket=<path>` to standard error
/// once the socket accepts connections.
///
/// # Errors
///
/// The state or cgroup directory cannot be created, the socket path holds
/// something other than a stale socket, or the socket cannot be bound.
pub async fn run(args: Args) -> Result<()> {
    std::fs::create_dir_all(args.state_dir.join("containers"))
        .with_context(|| format!("create {}", args.state_dir.display()))?;
    std::fs::create_dir_all(&args.cgroup_root)
        .with_context(|| format!("create {}", args.cgroup_root.display()))?;
    engine::sweep_leftovers(&args.state_dir);
    match std::fs::symlink_metadata(&args.socket) {
        Ok(meta) if meta.file_type().is_socket() => std::fs::remove_file(&args.socket)
            .with_context(|| format!("remove stale {}", args.socket.display()))?,
        Ok(_) => bail!("{} exists and is not a socket", args.socket.display()),
        Err(_) => {}
    }
    let listener = UnixListener::bind(&args.socket)
        .with_context(|| format!("bind {}", args.socket.display()))?;
    std::fs::set_permissions(&args.socket, std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("chmod {}", args.socket.display()))?;
    let engine = Arc::new(engine::Engine::new(
        args.images.clone(),
        args.state_dir.clone(),
        args.cgroup_root.clone(),
    ));
    let app = Router::new()
        .fallback(docker::dispatch)
        .with_state(Arc::clone(&engine));
    let mut terminate = signal(SignalKind::terminate()).context("SIGTERM handler")?;
    let mut interrupt = signal(SignalKind::interrupt()).context("SIGINT handler")?;
    let _ = writeln!(
        std::io::stderr(),
        "stratum-fake-docker listening socket={}",
        args.socket.display()
    );
    let outcome = tokio::select! {
        served = axum::serve(listener, app) => served.context("serve"),
        _ = terminate.recv() => Ok(()),
        _ = interrupt.recv() => Ok(()),
    };
    engine.kill_all();
    let _ = std::fs::remove_file(&args.socket);
    outcome
}
