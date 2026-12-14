# stratum-deploy

The guided host deployment: a root-only command that takes a fresh host towards a prepared one, one stage at a time. Unpublished (`publish = false`), because it prepares a host and has no place on an operator's laptop. The contract is [guided deployment](../expectations/guided-deployment.md), rows GD10 to GD19 and GD25 to GD29. **Nothing here has been run on a host.** Every test uses a fake host; read "What was and was not run" below before relying on it.

## What it is, and what it is not

`stratum-deploy` orchestrates the scripts that already exist: `deploy/host/stratum-instance` and, through it, `deploy/host/stratum-host.sh`. It does not reimplement an item of either. For each stage it prints what the stage does and why, prints every command with its arguments and environment, and runs them only after you answer. A second run checks every stage again and trusts nothing it recorded.

It never opens a port, edits a firewall or a cloud security list, starts a tunnel or a reverse proxy, switches on federation egress, job egress, the LAN class or actuation, or takes a secret key. The real executor runs only `useradd`, `stratum-instance`, `curl`, `mv` and `rm`, and refuses any other program before it spawns.

## Running it

```
sudo stratum-deploy --instance forum \
  --rootless-extras /srv/in/docker-rootless-extras-<engine version>.tgz --rootless-extras-sha256 <hex> \
  --slirp4netns /srv/in/slirp4netns --slirp4netns-sha256 <hex>
```

The instance file `/etc/stratum/instances/<instance>.env` (see `deploy/examples/instance.env.example`) names the users, ports, release and state directory. The flow reads those and validates each. Options:

| Option | Meaning |
|---|---|
| `--instance NAME`, `--instance-dir DIR` | The instance, and the directory of instance files (default `/etc/stratum/instances`) |
| `--profile full\|pods-only`, `--images build\|pull\|archive` | Only the minimums differ in this release. The pods-only profile and pulled or archived images have no stages: the flow runs preflight and stops, saying so |
| `--rootless-extras`, `--slirp4netns` with `…-sha256` | The two host inputs and the digests you took from the publisher |
| `--rootless-extras-url`, `--slirp4netns-url` | Download a file, after showing its URL and the digest you gave and asking. An https URL only |
| `--operator`, `--age-recipient` | Your public key (a `did:nostr:` DID or an `npub1…`) and your public `age1…` recipient. Asked for when absent. A secret key is refused |
| `--dry-run` | Run every check, print every command, change nothing, the state file included |
| `--yes` | Answer plain yes or no questions with yes. It never answers a typed confirmation, a question about drift, or a request for a public key |
| `--preflight-only` | Stop after preflight |

Exit status: 0 done, 1 a check or command failed, 2 refused (no root, a container, a bad or secret-shaped input), 3 stopped because nobody could answer (no terminal and no `--yes`, a typed confirmation with no terminal, or an answer of no).

## Stages built

| Stage | What it does | Executor |
|---|---|---|
| S0 preflight | Read-only: GD17 to GD19. Writes nothing | Rust checks over a `Facts` trait |
| S1 inputs | `stratum-instance check` (a refusal ends the run: every later command goes through the wrapper), then your public key and age recipient, shown back in both forms, with the warning that the operator seat cannot be moved to another key | none (records two public values) |
| S2 accounts | Creates the node daemon account if it is missing: no login shell, locked password, no `authorized_keys`. An existing account is never changed: its exposure is shown and you acknowledge it by typing | `useradd -r -U -m -s /usr/sbin/nologin <name>` |
| Downloads | The extras archive and `slirp4netns`, only when a URL was given | `curl` to `<file>.part`, SHA-256 checked in Rust, then `mv`; a mismatch deletes the part and stops. The destination's directory must be root-owned and closed to group and others, or the stage is refused |
| S4 host preparation | `prepare --dry-run` (shown), `prepare`, `check`. If the dry run holds `useradd`, `usermod` or `loginctl enable-linger` (the script creates the tenant account, adds its subordinate ranges, enables lingering), the tenant account name is typed first. Done means items 0 to 6 and 8 of `check` pass: item 7 (workspace slots) and items 9 and 10 are not made by `prepare`, so the flow ignores them | `stratum-instance <name> host …` |

**Not built, so not done when the flow ends** (it says so on its last lines): S3 rootless Docker for the node account (it needs a new item in `stratum-host.sh`), S5 images, S6 node start, S7 work plane, S8 claim, S9 restart for the origin, S10 signer recipients, S11 and S12 on the operator's machine, S13 public name, and the profiles with the pods-only overlay. Until S3 exists, `prepare` may stop at an item that needs the node account's own daemon; the flow shows what it said.

## Preflight

Each failure prints **what was found**, **why Stratum needs it** and **a remedy as commands**. A failure ends the run before any stage. Warnings do not block; the stage that names them asks for an acknowledgement.

| Id | Fails when |
|---|---|
| `os` | not Linux with systemd as process 1 |
| `cgroup` | the cgroup v2 unified hierarchy is not mounted |
| `arch` | not x86_64 or aarch64 |
| `memory`, `disk` | below the chosen profile's minimum |
| `build-memory` | a source build on a host below the build minimum (GD18): the remedy names the pods-only profile with pulled images and says plainly that neither is built yet |
| `docker-missing`, `docker-version` | no `dockerd`; a major version other than 29 |
| `extras-missing`, `extras-checksum`, `extras-arch` | the extras archive is absent, its SHA-256 differs from the one given, or its `rootlesskit` is for another architecture |
| `slirp-missing`, `slirp-checksum`, `slirp-arch` | the same for `slirp4netns` |
| `port-in-use` | something listens on a loopback port of the instance |
| `public-listener` | something listens on a non-loopback address at one of the instance's ports |
| `clock` | the clock is not synchronised |
| `listeners-unknown` | `ss` cannot list the listening sockets (the two listener checks then could not be trusted) |

Warnings (GD19), for an **existing** node account only: `account-shell`, `account-password` (an empty or unreadable field counts as usable), `account-authorized-keys`, `account-group` (the group's member list and every account whose primary group it is), `account-runtime-dir` (`/run/user/<uid>` not at 0700). Each says that this account can claim the node until the claim stage.

**The figures are not measured.** The memory and disk minimums (`FULL_MIN_MEMORY`, `PODS_MIN_MEMORY`, `BUILD_MIN_MEMORY`, `FULL_MIN_DISK`, `PODS_MIN_DISK`) are named constants in `preflight.rs`, documented there as reasoned placeholders from the design, to be replaced by the measurement the cloud slice makes. The one tested Docker range is major version 29, because 29.9.2 is the only engine the deploy guide records on a host. Neither the extras archive's nor `slirp4netns`'s digest is pinned in the repository: they come from you.

## The state file

`stratum-deploy.state` in the instance's host-preparation state directory, beside `stratum-host.state`. Lines are `stage <id> done|failed <unix time>` and `input <key> <public value>` (your DID, your age recipient, and what you acknowledged). It holds no secret. It is written to a temporary file made with `O_EXCL` (which does not follow a link), mode 0600, synced, renamed over the old one, and the directory synced. The directory must be a real directory owned by root and closed to group and others, and an existing file must be a regular file owned by root at mode 0600, or nothing is read or written. If the directory is missing it is made (root, 0700) as `stratum-host.sh` makes it. A dry run and preflight write nothing. A file the flow does not understand is refused and left alone.

## When a stage fails

The flow prints the failing command and the end of its output (escaped), the stage's remedy, and the exact undo command: `stratum-instance <instance> host undo --dry-run` (read the plan, then run it without `--dry-run`). **Known gap:** `undo` reverses what `prepare` recorded and never touches the node account, because `stratum-host.sh` reads that account and does not create it. The flow never deletes an account, so it prints `userdel -r <name>` as text for you to run if you want the account it created gone.

## How it is tested

The flow reads the host through the `Facts` trait, runs commands through `Executor`, and asks through `Prompter`; output goes through one writer that escapes control, format and separator characters. `testing::FakeHost` implements `Facts` and `Executor` over one shared world, so a command changes what the next check reads: that is what lets a test kill a run after any command and run it again, or inject a failure into one command. `testing::ScriptedPrompter` answers from a list, or agrees to everything. One test runs the real process executor against a directory of recording stubs (`nft`, `ufw`, `firewall-cmd`, `cloudflared`, `iptables`, plus stand-ins for `useradd` and `stratum-instance`) and checks that no firewall or tunnel stub was called.

`cargo test -p stratum-deploy`: unit tests in each module, `tests/preflight.rs` (one case per GD17 failure, GD18, one per GD19 warning) and `tests/flow.rs` (the runner).

## What was and was not run

Run: the tests above, on x86-64 Linux, as an unprivileged user, against fake hosts; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo doc`. **Not run: any of it on a host.** `HostFacts`, the real reads of `/proc`, `/etc/passwd`, `/etc/shadow`, `ss`, `timedatectl`, `dockerd --version` and `tar`, has no test, because a test must not read this machine's accounts and sockets. The real executor ran only against stubs. Ownership checks use the test user's ID in place of root's. No `stratum-host.sh` run was made by this crate's tests. The workspace's minimum Rust version was not compiled with a 1.89 toolchain on the machine that wrote this (CI's `msrv` job does).
