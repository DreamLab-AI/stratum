# stratum-sandbox

A small library that confines a program before starting it. The add-on commands that run somebody else's program use it: [shapes](../shapes/README.md) for Bob, [electronics](../electronics/README.md) for ngspice and [video](../video/README.md) for `ffmpeg` and `ffprobe`. It provides no command of its own.

A command that uses it re-runs itself with a hidden first argument, `__jail`. That second process applies the box to itself and then becomes the program, so the box is in place before the program's first instruction, and no `unsafe` code is needed.

## What the box does

| Mechanism | Effect |
|---|---|
| Landlock (Linux 6.12 or newer) | Files are limited to the paths given: directories to read and run from, directories to read only, single files, and directories to write. TCP bind and connect are refused. The program cannot signal, or reach abstract Unix sockets of, processes outside the box |
| seccomp | Creating a socket of any family, `ptrace`, reading or writing another process's memory, io_uring, System V and POSIX message objects, and every change to a file's mode, owner, times or extended attributes fail with `EPERM` |
| Parent-death signal | The program is killed if the command that started it dies |
| Environment | Cleared. The program gets `PATH`, `LANG`, `TERM`, a `HOME` set to its working directory, and the variables the caller names |
| File size limit (optional) | A write past the limit fails |

If either Landlock or seccomp cannot be applied in full, the program is not started.

## What it does not do

- It does not hide the names and metadata of files elsewhere: `stat` still answers.
- It does not close descriptors the caller left open and inheritable. Start it from a process that holds nothing the program should not see.
- It sets no CPU or memory limit. The caller applies a timeout.
- It is not a container: there is no private process table or mount table.

## Use

The crate documentation has a complete example. In short: check for `stratum_sandbox::ENTRY` first in `main` and hand the remaining arguments to `parse` and `enter`; elsewhere, build the call with `command`. A command should decide in its entry which programs it will start, so that it cannot be used as a general launcher.

## Check

```sh
cargo test --locked --manifest-path commands/sandbox/Cargo.toml
```

These tests cover the argument format only. The box itself is tested by the three commands that use it, behind their `open-jail` feature, with a shell as the confined program; `video` also tests it with FFmpeg itself, without that feature:

```sh
cargo test --locked --features open-jail --manifest-path commands/shapes/Cargo.toml -- --include-ignored
cargo test --locked --features open-jail --manifest-path commands/electronics/Cargo.toml -- --include-ignored
cargo test --locked --features open-jail --manifest-path commands/video/Cargo.toml -- --include-ignored
```

## Licence

`AGPL-3.0-only`, as the repository. `publish = false`: it is built from this tree at a full commit id.
