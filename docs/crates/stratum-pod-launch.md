# stratum-pod-launch

The entrypoint of the pod container, and its binary of the same name. Unpublished (`publish = false`): it exists to start the node's own pod server, so it is built from this repository and never installed from crates.io. Unix only.

Diagrams and the findings recorded against this crate: [NODE-05, the pod server's entrypoint](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/node-05-pod-launch.md) · [the Step 2 system](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-03-step2-system.md) · [the Step 3 system](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-06-step3-system.md) · [the pod image and its mounts](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/deploy-01-container-deployment.md)

## What it is for

The pod server will open registration to anyone if it is told to. This program is the only thing that starts it, and it starts it under a fixed environment that it builds from nothing, so closed registration is a property of how the server is started and not a setting someone could change. It waits for the node to be ready, checks the two files that make it ready, and then replaces itself with the pod server. It stays in memory for no longer than that, and it does not supervise the server.

## Where it runs

In the compose project it is the entrypoint of the `pod` service, whose image holds only this binary and the unmodified pod server at an exact pinned version (checked against a committed archive hash before it is built). The service passes the flags above as its command and has no `environment:`, because anything set there would be discarded. It mounts the control volume read-only and the pod data volume read-write, and sits on the two internal networks that carry the gate's and the node's requests, with no published port. Step 3a and Step 3b-1 add no behaviour to this crate; the node, signer and gate changes of those steps sit around it.

## How it is invoked

`stratum-pod-launch --control-dir <dir> --pod-root <dir> [options]`. Every setting is a flag, and nothing is read from the environment. A flag or argument it does not define is refused with exit status 2.

| Flag | Meaning | Default |
|---|---|---|
| `--control-dir` | Directory holding `canonical-origin` and `admin-key` | required |
| `--pod-root` | Absolute path of the pod data root, passed as `JSS_ROOT` | required |
| `--listen-host` | Address the pod server listens on | all IPv4 interfaces |
| `--listen-port` | Port the pod server listens on, 1 to 65535 | 3000 |
| `--server` | Absolute path of the pod server executable | `/usr/local/bin/solid-pod-rs-server` |
| `--wait-secs` | Seconds to wait for the control files; 0 waits for ever | 0 |
| `--log-level` | `error`, `warn`, `info`, `debug` or `trace`, passed as `RUST_LOG` | `info` |

The server path and the pod root must be absolute: the server is started with no `PATH`, so nothing is looked up.

## The control directory it reads

The controller writes the directory and the pod container reads it, read-only. The launcher looks at it about once a second.

| File | Must hold | Refused when |
|---|---|---|
| `canonical-origin` | One origin in its canonical written form, then one newline | not ASCII, no newline, more than one line, an uppercase scheme or host, user information, a path, query, fragment or trailing slash, an IPv6 host, a numeric last label that is not a dotted IPv4 address, a port that is zero, zero-padded, out of range or the scheme's default |
| `admin-key` | 64 lowercase hex characters and an optional newline | wrong length, any other character, or any group or other permission bit set on the file |

Both must be regular files and not symbolic links, at most 4096 bytes. An absent file, or an absent directory, is waited for. A file that stays empty for five seconds is refused. Any other fault is refused at once, even while the other file is still absent.

## The eight variables

The pod server's whole environment, and nothing else, not even `PATH` or `HOME`:

| Variable | Value |
|---|---|
| `JSS_HOST` | `--listen-host` |
| `JSS_PORT` | `--listen-port` |
| `JSS_ROOT` | `--pod-root` |
| `JSS_BASE_URL` | the canonical origin |
| `JSS_PUBLIC_BASE_URL` | the canonical origin |
| `SOLID_ADMIN_KEY` | the admin key |
| `SOLID_ALLOWED_ORIGINS` | the canonical origin |
| `RUST_LOG` | `--log-level` |

The pod server gets no command-line arguments.

## Exit status

| Status | Meaning |
|---|---|
| 1 | A control file is refused or could not be read |
| 2 | A flag or setting is invalid |
| 3 | `--wait-secs` ran out before both files were ready |
| 126 | The pod server could not be executed |

On success the process becomes the pod server and there is no status of its own. Progress lines go to standard error, one when it first has to wait and one when it proceeds.

## Invariants it holds

- **An environment built from nothing.** The base environment is cleared and only the eight variables are applied, so `JSS_OPEN_REGISTRATION`, `JSS_INVITE_ONLY` and `JSS_CONFIG`, or a stray admin key, cannot be inherited.
- **Nothing on the command line reaches the server.** Unknown flags and arguments are refused, and the server is started with no arguments of any kind.
- **The files checked are the files read.** Type and mode are read from the open file handle, links are not followed, and a FIFO cannot hang the open.
- **The admin key stays secret.** It is held in memory that is wiped on drop, its debug form is redacted, and no error message carries either file's contents.

## What it deliberately does not do

- It does not create the control files or the admin key; the controller does.
- It does not normalise the origin. It accepts the canonical form or refuses.
- It does not supervise, restart or health-check the pod server.
- It does not check that the pod root exists; the pod server owns it.
- It does not check who owns the admin-key file, only its mode.

## Known limits

- The refusal of unknown arguments is the argument parser's default behaviour, with no separate check in this crate.
- Values are paired with variable names by position in one list.
- A `canonical-origin` file without its trailing newline is refused, not retried, so the controller must write it whole.
- A second binary, `stratum-pod-launch-stand-in`, is built with the package for tests only; it prints its arguments and environment. The container image must copy only `stratum-pod-launch`.

The findings above are marked in place in [NODE-05](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/node-05-pod-launch.md).
