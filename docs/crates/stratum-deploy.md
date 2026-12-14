# stratum-deploy

The guided host deployment: a root-only command that takes a fresh host towards a prepared one, one stage at a time. Unpublished (`publish = false`), because it prepares a host and has no place on an operator's laptop. The contract is [guided deployment](../expectations/guided-deployment.md), rows GD10 to GD19 and GD25 to GD29. **Nothing here has been run on a host.** Every test uses a fake host; read "What was and was not run" below before relying on it.

## What it is, and what it is not

`stratum-deploy` orchestrates the scripts that already exist: `deploy/host/stratum-instance` and, through it, `deploy/host/stratum-host.sh`. It does not reimplement an item of either. For each stage it prints what the stage does and why, prints every command with its arguments and environment, and runs them only after you answer. A second run checks every stage again and trusts nothing it recorded.

It never opens a port, edits a firewall or a cloud security list, starts a tunnel or a reverse proxy, switches on federation egress, job egress, the LAN class or actuation, or takes a secret key. The flow's own commands are the four programs `useradd`, `curl`, `mv` and `rm`, plus `mkdir`, by bare name on a fixed path, and the one `stratum-instance` script, by its full path; the real executor refuses any other program, and any other path whatever its file name, before it spawns. **`stratum-instance` then runs what `stratum-host.sh` runs** (`useradd`, `usermod`, `loginctl`, `setfacl`, `systemctl`, `runuser`): the allow-list limits the flow's argv, not what the scripts do. Under `--dry-run` the executor also refuses any command marked as changing the host.

## What root trusts

The flow runs the release's scripts as root, so it checks first, and runs nothing until the checks pass (also under `--yes`, `--dry-run` and `--preflight-only`):

- The instance file is opened without following a link and must be a regular file owned by root that no one else can write, and every directory from `/` down to it must be root-owned, not writable by group or others, and not a link. A refusal says which component and gives the `chown` and `chmod` commands.
- The same holds for `<release>/deploy/host/stratum-instance` and `stratum-host.sh` and every directory above them. **The quick start's pattern, a `git clone` made as an ordinary user and run with `sudo`, is refused by this flow**, because anyone who can write that tree gets root. Install the release tree under a root-owned directory instead (for example `sudo install -d -m 0755 -o root -g root /opt/stratum; sudo cp -a <your clone> /opt/stratum/release; sudo chown -R root:root /opt/stratum/release`) and set `STRATUM_RELEASE_DIR` to it. The default `/etc/stratum/instances` is root-owned and passes.
- `stratum-instance check` then validates the instance files, before preflight uses a value from them. The flow's own parser refuses a key set twice, but it skips a line with leading spaces, which the script refuses; the script's check runs first, so the safety rests on the script's check and not on the two parsers agreeing.
- The state directory and every directory above it get the same walk before anything is written there.
- **Unknown mounts fail closed.** When the mount flags of the release directory or the instance file cannot be read (a failed `statvfs`, or no existing ancestor), the flow refuses and names the path, as it does for `nosuid`.
- **What this cannot see.** The walk believes the owner and mode the file system reports. A file system whose metadata a user controls would pass it: removable media, a FUSE mount with `allow_other`, NFS without `root_squash`. The flow refuses the release directory and the instance file when their file system is mounted `nosuid` (removable media and FUSE usually are), but an NFS export or a FUSE mount without that flag is not caught: keep the release and the instance files on the host's own root-owned file system. A POSIX ACL with a named entry that grants write sets the group bits of the mode, so the walk refuses it too.
- The executor can run `stratum-instance` only for a path the runner has checked (the proof is a value only the runner can make).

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
| `--yes` | Answer plain yes or no questions with yes. It never answers a typed confirmation, a question about drift, a request for a public key, or the two questions that confirm one. So a first run, which must record the key and recipient, needs a terminal even with `--yes`; only a rerun with the inputs already recorded can run without one |
| `--preflight-only` | Stop after preflight |

Exit status: 0 done, 1 a check or command failed, 2 refused (no root, a container, a bad or secret-shaped input), 3 stopped because nobody could answer (no terminal and no `--yes`, a typed confirmation with no terminal, or an answer of no).

## Stages built

| Stage | What it does | Executor |
|---|---|---|
| S0 preflight | Read-only: GD17 to GD19. Writes nothing | Rust checks over a `Facts` trait |
| S1 inputs | Your public key and age recipient, shown back in both forms, with the warning that the operator seat cannot be moved to another key; `--yes` never answers the two confirmations. The state records the instance the values were for | none (records public values) |
| S2 accounts | Creates the node daemon account if it is missing: an ordinary account (not `-r`, because a system account gets no subordinate ID ranges and `stratum-host.sh` item 3 stops without them and never adds them), no login shell, locked password, no `authorized_keys`. It then reads `/etc/subuid` and `/etc/subgid` and stops with commands if the account has not exactly one range of each. An existing account is never changed: its exposure is shown and you acknowledge it by typing | `useradd -U -m -s /usr/sbin/nologin <name>` |
| Downloads | The extras archive and `slirp4netns`, only when a URL was given | `mkdir -m 0700` of `downloads/` under the state directory, `curl -q` (https only, also after redirects) into it, SHA-256 checked in Rust there, then `mv -T`; a mismatch deletes the part and stops, and a failed delete is reported. The staging directory and the destination are usually on different file systems, so the move is a copy and a delete: a kill in the middle can leave a partial file under the final name, which the next run refuses ("something already exists") and the operator removes by hand. Every directory above the destination must be root-owned, closed to group and others and not a link, and nothing may exist at the destination |
| S4 host preparation | `prepare --dry-run` (shown), `prepare`, `check`. If the dry run holds `useradd`, `usermod` or `loginctl enable-linger` (the script creates the tenant account, adds its subordinate ranges, enables lingering), the tenant account name is typed first. When it shows `useradd` for the tenant account, the prompt also says that items 3 and 4 add subordinate ranges and enable lingering, which the dry run hides while the account does not exist. Done means each of items 0 to 6 of `check` has a `PASS` line, none has a `FAIL`, and `check` exits 0 or 1. Item 8 is information only, and item 7 (workspace slots) and items 9 and 10 are not made by `prepare`, so the flow ignores them | `stratum-instance <name> host …` |

**Read-only probes outside the executor.** `HostFacts` itself runs `dockerd --version`, `ss -H -ltn`, `timedatectl show` and `tar -xzOf` (to read the architecture of `rootlesskit` inside the extras archive, and only when the archive's SHA-256 matched), with an empty environment and the fixed path. They are not on the executor's list and are not stopped by `--dry-run`, because they change nothing. A dry run is not entirely free of writes either: `stratum-host.sh check` stages copies of the artifacts in a temporary directory and removes them on exit.

**One run at a time.** A run that writes takes an exclusive lock (`stratum-deploy.lock` in the state directory, opened without following a link) and a second run exits 1 saying so, so the clean-up of a killed run's temporary file cannot remove a live run's. A dry run takes no lock.

**Not built, so not done when the flow ends** (it says so on its last lines): S3 rootless Docker for the node account (it needs a new item in `stratum-host.sh`), S5 images, S6 node start, S7 work plane, S8 claim, S9 restart for the origin, S10 signer recipients, S11 and S12 on the operator's machine, S13 public name, and the profiles with the pods-only overlay. `prepare` stops at item 3 when the node account has no subordinate range, and never adds one: the flow therefore makes the account as an ordinary one and checks the range itself (see S2). Whether `prepare` also stops at a later item that needs the node account's own daemon was not run on a host; the flow shows what the script said.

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
| `tenant-home-unset`, `tenant-home-exists` | the tenant account is to be created and `STRATUM_TENANT_HOME` is not set (`prepare` stops at item 2 asking for `--tenant-home`, which the flow cannot pass), or the path already exists |
| `account-root` | the existing node account is user ID 0, or another name for root |
| `account-subids` | the existing node account has not exactly one UID range and one GID range of 65536 or more (remedy as commands; the flow never runs `usermod`) |
| `listeners-unknown` | `ss` cannot list the listening sockets (the two listener checks then could not be trusted) |

The new account is read back after `useradd` (a failed lookup is an error) and checked with the GD19 warnings, because `-m` copies `/etc/skel` and the password default is the distribution's: an exposed new account fails the stage. `tenant-home-parent-missing` fails when the parent of `STRATUM_TENANT_HOME` is not a directory.

Warnings (GD19), for an **existing** node account only: `account-shell`, `account-password` (an empty or unreadable field counts as usable), `account-authorized-keys` (a custom `AuthorizedKeysFile` in `sshd_config` is not inspected), `account-privileged-group` (membership of, or a primary group of, `docker`, `sudo`, `wheel`, `lxd`, `incus`, `libvirt`, `disk` or `root`), `account-group` (the group's member list and every account whose primary group it is), `account-runtime-dir` (`/run/user/<uid>` not at 0700). Each says that this account can claim the node until the claim stage.

**The figures are not measured.** The memory and disk minimums (`FULL_MIN_MEMORY`, `PODS_MIN_MEMORY`, `BUILD_MIN_MEMORY`, `FULL_MIN_DISK`, `PODS_MIN_DISK`) are named constants in `preflight.rs`, documented there as reasoned placeholders from the design, to be replaced by the measurement the cloud slice makes. The one tested Docker range is major version 29, because 29.9.2 is the only engine the deploy guide records on a host. Neither the extras archive's nor `slirp4netns`'s digest is pinned in the repository: they come from you.

## The state file

`stratum-deploy.state` in the instance's host-preparation state directory, beside `stratum-host.state`. Lines are `stage <id> done|failed <unix time>` and `input <key> <public value>` (your DID, your age recipient, and what you acknowledged). It holds no secret. It is written to a temporary file made with `O_EXCL` (which does not follow a link), mode 0600, synced, renamed over the old one, and the directory synced. The directory must be a real directory owned by root and closed to group and others, and an existing file must be a regular file owned by root at mode 0600, or nothing is read or written. It records the instance name and refuses a run for another instance. If the directory is missing it is made with mode 0700 from the start, as `stratum-host.sh` makes it, and a stale `stratum-deploy.state.<pid>.tmp` from a killed run is removed. The flow makes the directory before the script does, so the script never records creating it: **`undo` will not remove a state directory the flow created**, and the extra files in it block a later `rmdir`. A dry run and preflight write nothing. A file the flow does not understand is refused and left alone.

## When a stage fails

The flow prints the failing command and the end of its output (escaped, indented, at most 40 lines of 200 characters, with a marker for what was cut; every line of it is prefixed `| ` so it cannot pass for one of the flow's own lines), the stage's remedy, and the exact undo command: `stratum-instance <instance> host undo --dry-run` (read the plan, then run it without `--dry-run`). **Known gap:** `undo` reverses what `prepare` recorded and never touches the node account, because `stratum-host.sh` reads that account and does not create it. The flow never deletes an account, so it prints `userdel -r <name>` as text for you to run if you want the account it created gone.

## How it is tested

The flow reads the host through the `Facts` trait, runs commands through `Executor`, and asks through `Prompter`; output goes through one writer that escapes control, format and separator characters. `testing::FakeHost` implements `Facts` and `Executor` over one shared world, so a command changes what the next check reads: that is what lets a test kill a run after any command and run it again, or inject a failure into one command. `testing::ScriptedPrompter` answers from a list, or agrees to everything. One test runs the real process executor against a directory of recording stubs (`nft`, `ufw`, `firewall-cmd`, `cloudflared`, `iptables`, plus stand-ins for `useradd` and `stratum-instance`) and checks that no firewall or tunnel stub was called. **That stub replaces `stratum-instance`, so it proves nothing about what the real scripts run.** The real path checks (`untrusted_below`) are unit-tested against a temporary directory for links, owners and writable components.

`cargo test -p stratum-deploy`: unit tests in each module, `tests/preflight.rs` (one case per GD17 failure, GD18, one per GD19 warning), `tests/flow.rs` (the runner, including the review cases `b1_`, `b2_` and `n1_` to `n5_`) and `tests/cli.rs` (the binary's argument errors). The fake `prepare` stops at item 2 without `STRATUM_TENANT_HOME` and at item 3 without a node range, as the script's source does; the real script was not run, so those behaviours are read from its source and not observed.

## What was and was not run

Run: the tests above, on x86-64 Linux, as an unprivileged user, against fake hosts; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo doc`. **Not run: any of it on a host.** `HostFacts`, the real reads of `/proc`, `/etc/passwd`, `/etc/shadow`, `ss`, `timedatectl`, `dockerd --version` and `tar`, has no test, because a test must not read this machine's accounts and sockets. The real executor ran only against stubs. Ownership checks use the test user's ID in place of root's, and the real `read_trusted` and `has_subid_ranges` reads have no test beyond their parsing. No `stratum-host.sh` run was made by this crate's tests. The workspace's minimum Rust version was not compiled with a 1.89 toolchain on the machine that wrote this (CI's `msrv` job does).
