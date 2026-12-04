# Step 2 build: `stratum-pod-launch`

Date: 4 December 2026. Branch `step2-pod-launch`. Covers E2.17 (launcher half) and the launcher's side of E2.18 (the key is never logged).

## What was built

`crates/stratum-pod-launch` (`publish = false`, workspace version, licence and lints). It is a library holding all the logic, a 20-line `main`, and a test-only stand-in binary.

- **Settings come from flags only:** `--control-dir`, `--pod-root`, `--listen-host` (default `0.0.0.0`), `--listen-port` (3000), `--server` (`/usr/local/bin/solid-pod-rs-server`), `--wait-secs` (0, meaning wait for ever) and `--log-level` (`info`; one of error, warn, info, debug, trace). No flag has an `env =` attribute, so clap reads nothing from the environment even though the workspace turns clap's `env` feature on for `stratum-node-cli`. Any argument the launcher does not define is refused with exit status 2.
- **Control files.** `CanonicalOrigin::from_file_contents` and `AdminKey::from_file_contents` validate the two files. `ControlWatcher::poll(now)` makes one look at the directory, and `wait_for_control_files` loops it about once a second. Each file is opened with `O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC | O_NOCTTY` through `rustix`, and its type and mode are checked with `fstat` on the open handle, so the file checked is the file read and a FIFO cannot hang the open. The rules:
  - absent file: wait;
  - empty file: retry for `EMPTY_FILE_GRACE` (5 s), then refuse;
  - symbolic link (dangling ones included), non-regular file, or file over 4096 bytes: refuse;
  - `admin-key` with any group or other permission bit set: refuse;
  - invalid contents: refuse at once, even while the other file is still absent.
- **Environment.** `ServerEnv::new` builds an ordered list of exactly the eight names in `SERVER_ENV_NAMES`. `exec_server` calls `Command::new(server).env_clear().envs(..).exec()`, with no arguments.
- **Progress lines** go to stderr, because stdout belongs to the server after `exec`. One line is written if the launcher has to wait (`waiting for ever for canonical-origin and admin-key in <dir>`) and one when it proceeds (`control files ready; starting <server> on <host>:<port> for <origin>`).
- **Secrecy.** `AdminKey` wraps `Zeroizing<String>`. Its `Debug` prints `AdminKey(<redacted>)` and it has no `Display`. `ServerEnv`'s `Debug` redacts `SOLID_ADMIN_KEY`, and the read buffer is `Zeroizing` and never reallocates. No error variant carries file contents. Tests check every refusal message for the key.
- **Exit statuses:**

  | Status | Meaning |
  |---|---|
  | 1 | refused or unreadable control file |
  | 2 | bad flag or setting |
  | 3 | `--wait-secs` ran out |
  | 126 | `execve` failed |

- **Dependencies:** `clap`, `rustix`, `thiserror` and `zeroize`, with `serde_json` and `tempfile` for development. All were already in `[workspace.dependencies]`, so the root manifest is unchanged. `Cargo.lock` gains only the new package entry. There is no `unsafe` and no async runtime.

## Contract problems found

1. **E2.17's "`--open-registration` on its own command line" cannot be shown as written.** The launcher refuses every argument it does not define, `--open-registration` included, with exit status 2, so the server never starts. I chose refusal over silently ignoring unknown arguments. The `launcher_refuses_arguments_it_does_not_know` test checks this: exit 2, and the stand-in never runs, for `--open-registration`, `-- --open-registration`, `--open-registration=true` and a bare `serve`. The clause should read: "passing `--open-registration` to the launcher is refused; the server is never started with it".
2. **`JSS_OPEN_REGISTRATION=1` does not open registration on this server version. It stops the server from starting.** Observed with `solid-pod-rs-server` 0.5.0-alpha.26 started directly under `env -i`: `error: invalid value '1' for '--open-registration' [possible values: true, false]`. clap's boolean `env` accepts only `true` and `false`. With `JSS_OPEN_REGISTRATION=true`, the same direct start reported `"openRegistrations":true` and `POST /.pods` answered 201. With `JSS_INVITE_ONLY=false`, it reported `"openRegistrations":true`. The opening value is therefore `true`, not `1`. The stand-in test uses `=1` as the brief says; the value is irrelevant there because everything is discarded. `real_pod` uses `true`, so that if the variable leaked, the test would see open registration rather than a crash. The E2.17 text should name `JSS_OPEN_REGISTRATION=true`, or both values.
3. **`POST /.pods` with no body answers 400, not 403.** The handler parses `{"name": …}` before it reaches the registration gate (`solid-pod-rs-server/src/lib.rs:3919-3924`). The 403 check needs a valid body. `real_pod` sends `{"name":"intruder"}` and also checks that no `intruder` directory appears.

## Decisions the contract did not settle

- **Canonical origin form.** The origin is accepted only in its canonical serialisation and is never normalised:
  - the scheme is lowercase;
  - the host is a lowercase DNS name (labels of at most 63 characters, at most 253 characters in all, no trailing dot, no leading or trailing hyphen) or a dotted IPv4 address in `Ipv4Addr` display form;
  - a host whose last label is all digits must be a valid IPv4 address;
  - IPv6 literals are refused;
  - the port is 1 to 65535, has no leading zero and is not the scheme's default, so `https://x:443` is refused while `http://x:443` is accepted;
  - backslash, `?`, `#` and `/` anywhere after the scheme are refused.

  The reason is that the gate and the pod server compare these bytes exactly.
- **The file must end in exactly one `\n`.** A missing newline is refused, not retried. This assumes the controller writes the file atomically (temporary file, then rename). `\r` anywhere is refused.
- **Key file mode.** Any group or other bit (`0o077`) is refused, not only the read bits, because a key file writable by others could be swapped. `0600` and `0400` are accepted. The owner UID is not checked; the contract runs everything as 65532.
- **Size cap** of 4096 bytes on either file.
- **An absent control directory** is treated like absent files: the launcher waits. The waiting line names the directory, so a wrong mount is visible.
- **`--server` must be absolute.** With no `PATH`, nothing could be looked up. `argv[0]` is the server path, as a shell would set it; "no arguments" means nothing after `argv[0]`.
- **`--pod-root` must be absolute and valid UTF-8.** Its existence is not checked; the server owns it.
- **`--listen-port 0`** is refused. clap rejects `--listen-host` values that are not IP literals.
- **`--wait-secs N`:** the last look happens at about N seconds, then the launcher gives up with status 3.
- **The waiting line** is written only if a file is not ready at the first look.
- **The stand-in binary** (`stratum-pod-launch-stand-in`, `src/bin/stand_in.rs`, `test = false`, `doc = false`) is built with the package, because Cargo exposes `CARGO_BIN_EXE_*` only for binary targets. It is a Rust program rather than a shell script, because a shell adds `PWD`, `SHLVL` and `_`, and needs `PATH`. The image must copy only `stratum-pod-launch`.

## Tests (31 tests and 4 doctests)

| Target | Count | What |
|---|---|---|
| `validation` | 7 | Origins: 8 accepted and 38 refused. The refused cases include a trailing slash, a path, user info, an uppercase scheme, an uppercase host, a missing newline, two lines, CRLF, IPv6, ports that are default, zero, zero-padded or out of range, and non-ASCII text. Keys: with and without a newline; length, case, non-hex and CRLF refusals; `Debug` and error text never contain the key; every error type is `Error + Send + Sync + 'static`. |
| `control_files` | 15 | Ready; `0400`/`0444` accepted; missing-file lists, including an absent directory; 9 group and other modes refused; a bad key refused while the origin is absent; an invalid origin refused, not waited for; a symlink for each file and a dangling symlink; a directory and a FIFO for each file (no hang); an oversized file; the empty-file grace for each file, using synthetic instants; an empty file filled within the grace is accepted; refusal text names the file and mode but not the key; `wait_for_control_files` times out after the limit and announces once; no announcement when the files are ready. |
| `launch` | 8 | The stand-in sees exactly the eight variables with the right values and no `arg=` lines. The launcher was given `JSS_OPEN_REGISTRATION=1`, `JSS_INVITE_ONLY=false`, `JSS_CONFIG=/x`, `SOLID_ADMIN_KEY=wrong`, `JSS_TRUST_PROXY`, `RUST_LOG=trace`, `HOME` and the whole inherited test environment, `PATH` included. Unknown arguments are refused. The launcher waits, says so once, is still running 1.5 s later, then proceeds when the files appear (written by rename). `--wait-secs 2` gives up with status 3. Refusals exit 1 at once without starting the server, and the key is not in stderr. Bad settings exit 2. A missing server exits 126. Nothing is read from the launcher's environment. |
| `real_pod` | 1 | Real `solid-pod-rs-server` 0.5.0-alpha.26 through the launcher on a loopback port chosen by the test, with `JSS_OPEN_REGISTRATION=true`, `JSS_INVITE_ONLY=false`, `JSS_CONFIG=/x`, `SOLID_ADMIN_KEY=wrong`, `JSS_TRUST_PROXY=true`, `JSS_MCP=true` and `HOME` in the launcher's environment. It checks: `/proc/<pid>/exe` is the server and `cmdline` has one entry; `/proc/<pid>/environ` names exactly the eight variables; NodeInfo has `"openRegistrations":false`; `POST /.pods` answers 403 and creates nothing; provisioning with `wrong` answers 403; provisioning with the control-file key answers 200 with `podUrl` `https://stratum.visionclaw.pro/pods/<pk>/`; the key is absent from the combined launcher and server log. A drop guard kills the server. The target fails with a clear message when `STRATUM_TEST_POD_SERVER` is unset (observed: `STRATUM_TEST_POD_SERVER is not set. This test needs the real pod server: …`). |
| doctests | 4 | Crate root, `CanonicalOrigin`, `AdminKey`, `ServerEnv`. |

The HTTP client in `real_pod` is about 40 lines of HTTP/1.0 over `std::net::TcpStream`. It adds no dependency.

## Gates

Run in the worktree with `CARGO_TARGET_DIR=/home/devuser/workspace/.tmp/target-launch`:

```
$ cargo fmt --all -- --check
(no output, exit 0)

$ cargo clippy --workspace --all-targets -- -D warnings
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 7.28s

$ STRATUM_TEST_POD_SERVER=/home/devuser/workspace/solid-pod-rs/target/debug/solid-pod-rs-server cargo test -p stratum-pod-launch
     Running tests/control_files.rs
test result: ok. 15 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.50s
     Running tests/launch.rs
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.06s
     Running tests/real_pod.rs
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.26s
     Running tests/validation.rs
test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
   Doc-tests stratum_pod_launch
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.20s

$ RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-pod-launch --no-deps
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.86s
```

Without `STRATUM_TEST_POD_SERVER`, every target except `real_pod` passes, and `real_pod` fails with the message above.

## Step 1 crate rules

Checked against `step-1.md` "Rules for every crate":
- Edition 2021, `unsafe_code = "deny"` and the workspace lint table: met.
- Secrets: `AdminKey` has a hand-written redacting `Debug`, is zeroised on drop and implements neither `Clone` nor `Serialize`. `ServerEnv` and `ControlFiles` follow the same rules.
- Errors: typed with `thiserror`, lowercase messages, `Send + Sync + 'static` (pinned by a test).
- Dependencies: all come from `[workspace.dependencies]`.
- `main` does not use `anyhow`: it prints the library's typed error and maps it to a specific exit status, and an `anyhow` wrapper would add nothing.
- No cryptography.
- The secret-search test that E2.18 names (as E1.12) covers the controller and the Compose mounts. It belongs to the controller and deployment work, not to this crate. The launcher's part is that it never logs the key, and `real_pod` checks the combined launcher and server log for it.

## Not done

- No Dockerfile or Compose change. Those belong to the deployment work, which must copy only `stratum-pod-launch` and use it as the pod container's entrypoint.
- Only the debug binary from the local checkout at `v0.5.0-alpha.26` was exercised, not a `cargo install` of the published crate.
