# stratum-start-gate

The launcher that holds a job's original command until the runner releases the container (issue 129), and its binary, `stratum-start-gate`. Internal to the node: it is not published to crates.io (`publish = false`). It uses the standard library only, so it builds as a static binary for scratch and distroless images. The runner's side is in [`stratum-runner`](stratum-runner.md#the-start-gate-issue-129).

**Not run on a host.** The gate is merged and off by default. It is tested against the fake engines only. Issue 129 stays open until the real-engine runs listed under [Known limits](#known-limits) have passed.

## What it is for

On a rootless daemon with the systemd driver, a very short job can be gone, with its scope, before the runner reads its cgroup limits, and the attempt is then counted `limits_not_applied`. With the gate on, the container's first process is this program. The runner reads the real limits while the program waits, the controller opens the signing window, and only then does the runner release the job.

## Command

| Command | Arguments | What it does |
|---|---|---|
| `stratum-start-gate` | The job's original command: the image's entrypoint, then its command. No flags. | Polls for the file `/.stratum/release/go` every 20 ms. When it exists, replaces itself (`exec`, searching `PATH`, no shell) with the command, so the payload is the container's first process. |

The release directory is a constant of the shipped binary. The job controls its environment and the image controls the command line, so neither can name another place for the marker. The runner mounts the directory read-only from a host directory that only the runner writes.

## Public surface

`RELEASE_DIR` (`/.stratum/release`), `RELEASE_MARKER` (`go`), `POLL_INTERVAL` (20 ms), `EXIT_NOT_FOUND` (127), `EXIT_NOT_EXECUTABLE` (126), `is_released(dir)`, `wait_for_release(dir)` and `run(dir, command)`. The library takes the directory as an argument so tests can use another one; the binary never does.

## Invariants it holds

- **It never exits by itself while the marker is absent.** `wait_for_release` has no timeout. A container the runner kills while it is held ends without having run any payload code. The gate alone never produces an exit code.
- **The marker is looked up by name.** A file called `go.tmp` does not release the job. The runner writes `go` through a temporary file and a rename.
- **No shell, no image code before release.** The command is run with `exec` and its own arguments. The runner refuses a shim that is not a static ELF executable, so the image's loader does not run before release (a check on the runner's side).
- **Exit codes only for a command that cannot run.** 127 for an empty command or a missing program, 126 for any other failure to run it.

## What it deliberately does not do

- It does not verify limits or decide anything: the runner reads the cgroup files and writes the marker.
- It does not handle SIGTERM. The runner kills a held container instead of stopping it, so no stop waits the 10 s grace.
- It does not read its environment or arguments for the release directory.

## Proven and not proven

**Proven by tests** (`cargo test -p stratum-start-gate`, in `tests/gate.rs`, which re-executes the test binary as the gate with a temporary directory): the command is not run, and the gate stays alive, while the marker is absent, and nothing runs after a kill; the command runs with `PATH` lookup after the marker appears and its own exit code is the container's; no command exits 127; a missing program exits 127; `go.tmp` is not `go`. The two doc examples compile and run. The runner side (shim checks, create body, verify, release, resume) is tested against the in-process backend and `stratum-fake-docker`.

**Not run on a host**, so unproven (see also [the deployment guide](../../deploy/README.md#the-job-start-gate-issue-129)):

- The shim as PID 1 of a container, with no SIGTERM handler. The fake engine does not show PID 1 behaviour.
- An image with `/.stratum` in its own layers or as a symlink, whose bind targets resolve through the image.
- The rootless daemon binding the shim file and the release directory.
- The shim under a read-only root, all capabilities dropped and no-new-privileges, in scratch, distroless and musl images.
- The scope staying in place with the final limits while the job is held, and the 2 s limit poll being enough.
- A fast successful exit, failed verification with no payload side effect, and an interrupted start (the runner killed between start and release, and again after the marker was written), each on a real rootless daemon.

## Known limits

- The marker's presence is the only signal. The gate cannot tell a release from a stale marker; the runner makes a fresh per-lease directory for each lease.
- Poll granularity is 20 ms, so a release is seen up to 20 ms late.
- The flags stay off by default until the host runs above have passed.
