# stratum-fake-docker

A stand-in for the tenant daemon's Docker API, and its binary, `stratum-fake-docker`. Unpublished (`publish = false`) and test-only: it is never shipped in an image.

Step 3b-2 shipped in alpha.4. The [two-daemon trial](../evidence/step-3/step-3b2-host-trial.md) records the host checks. This crate is part of how it is proven here, without Docker.

Diagrams: [NODE-06.9, the fake container engine](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/node-06-runner.md#node-069-the-fake-container-engine)

## What it is for

The runner and the controller's work engine have to be tested against a daemon whose timing a test controls: a create that hangs, a start that fails, limits that are not applied, a daemon restart in the middle of a launch. The fake engine serves exactly the Docker calls the runner makes, runs each "container" as a host process, writes the cgroup files the runner reads, and records every request with secret environment values redacted, so a test can show where the lease secret went.

## Command

| Command | Flags | What it does |
|---|---|---|
| `stratum-fake-docker` | `--socket <path>` (required; a stale socket is replaced, any other file refused); `--state-dir <dir>` (required); `--cgroup-root <dir>` (required); `--image <sha256:hex>=<binary>[,volume=<abs path>][,arg=<a>]` (repeatable) | Sweeps process groups left by an earlier instance, binds the socket with mode 0600, and serves until SIGTERM or SIGINT, when it kills every running container and removes the socket. |

## What it serves

- **Docker subset:** `GET /info`, `GET /images/json`, `GET /images/{id}/json`, `POST /containers/create`, `GET /containers/json`, `GET /containers/{id}/json`, `POST /containers/{id}/start`, `/stop`, `/kill`, and `DELETE /containers/{id}`. A version prefix is stripped; any other call is 501 naming it. Errors are `{"message": ...}`.
- **Control routes** on the same socket under `/_fake/v1/`: `requests` (read or clear the record), `behaviour` (read or replace: create and start delays, hold points, limits mode, daemon facts), `containers`, `held`, `release` (continue or abort a held call, which then answers 503), `daemon-restart` (aborts held calls and kills running containers, left exited 137), `inject-env` (`POST {name_contains, env}`: adds the entries, once, to the environment of the next create whose name contains `name_contains`; they win over the create's own entry of the same name and are not shown by `inspect`; 400 for an empty `name_contains` or `env`, or an entry without a name).

## Invariants it holds

- **It refuses what a rootless daemon would get wrong silently:** `HostConfig.Binds` outright, `MemorySwap` below `Memory`, a relative mount target, a bind source that does not exist, an invalid container name, a duplicate name (409).
- **A container is a real process.** Start runs the image's binary in its own process group with exactly the create's environment plus any entries queued for it with `inject-env`, adding, for each bind mount the process must find, `--lease-dir <source>` (target `/run/stratum`), `--workspace-dir` (`/workspace`), `--egress-dir` (`/run/stratum-egress`), `--report` (`/run/stratum-wipe/report.json`), and `--auth-dir`, `--cache-dir` or `--member-skills-dir` (the member directories under `/run/stratum-wipe/member/`); the first process to exit ends the group.
- **Its cgroup files follow the create**, unless a test asks for limits to be withheld or unlimited.
- **Secrets are redacted in the record:** any environment value whose name contains `SECRET`.

## What it deliberately does not do

- No isolation: containers run as the test's user with no namespace, mount or network isolation, so it cannot prove what the real profile confines.
- No image building or pulling; images are host binaries named on the command line.

## Known limits

- Everything the runner's fixed profile promises about confinement is unproven until the host trial with a real tenant daemon.
