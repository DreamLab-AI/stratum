# stratum-deploy

The guided host deployment: a root-only command that takes a fresh host towards a prepared one, one stage at a time. Unpublished (`publish = false`), because it prepares a host and has no place on an operator's laptop. The contract is [guided deployment](../expectations/guided-deployment.md), rows GD10 to GD20 and GD24 to GD32 as the rows say. GD21 to GD23 and GD33 are not built. **Nothing here has been run on a host.** Every test uses a fake host; read "What was and was not run" below before relying on it.

## What it is, and what it is not

`stratum-deploy` orchestrates the scripts that already exist: `deploy/host/stratum-instance` and, through it, `deploy/host/stratum-host.sh`. It does not reimplement an item of either. For each stage it prints what the stage does and why, prints every command with its arguments and environment, and runs them only after you answer. A second run checks every stage again and trusts nothing it recorded.

It never opens a port, edits a firewall or a cloud security list, starts a tunnel or a reverse proxy, switches on federation egress, job egress, the LAN class or actuation, or takes a secret key. The flow's own commands are the four programs `useradd`, `curl`, `mv` and `rm`, plus `mkdir`, by bare name on a fixed path, and the one `stratum-instance` script, by its full path; the real executor refuses any other program, and any other path whatever its file name, before it spawns. **`stratum-instance` then runs what `stratum-host.sh` runs** (`useradd`, `usermod`, `loginctl`, `setfacl`, `systemctl`, `runuser`) **and, from the image stage, `docker compose config` and `docker compose build` as the node account and (full profile) the tenant account**: the allow-list limits the flow's argv, not what the scripts do, and a build runs the release's Dockerfile with those accounts' daemons. Under `--dry-run` the executor also refuses any command marked as changing the host.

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
| `--profile full\|pods-only` | `full` (default) or `pods-only`: node, signer, gate and pod, with no tenant account, runner or workspaces. `pods-only` needs `compose.pods-only.yml` named in `STRATUM_NODE_OVERRIDES` in the instance file, and `full` needs it absent: preflight refuses a mismatch either way and says which line to change. The flow never edits the instance file |
| `--images build\|pull\|archive` | `build` (default) builds on the host. `pull` is **refused** before anything is fetched: no image is published (decision D1), the release carries no digest list, and the Compose files name images by an unqualified tag a pull would ask the default public registry for. `archive` checks each archive's SHA-256 and stops, saying that **loading is not built** |
| `--image-archive FILE`, `--image-archive-sha256 HEX` | With `--images archive`, repeatable and paired by position. The digest is the one you give, because the release publishes no list of archive digests to compare with |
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
| S5 images | Builds the images on this host. For the full profile: `stratum-instance <name> node build`, then `tenant build` (the runner). For pods-only: `node build` only. Before building it runs `node config --images` and refuses a resolved image set that lacks one of the profile's images or, for pods-only, still holds `stratum-pod-proxy` (which is what shows the overlay took effect under the real Compose). Other overlays the instance names, such as the memory sidecar or the egress service, may add images: they are allowed and listed. It prints the build's pinned inputs first (the `# syntax=` frontend and each `FROM ...@sha256:` line of `deploy/Dockerfile`, and the three `deploy/*.sha256` source digests, all read through the trusted-read path), a time and memory estimate, and that **nothing caps the build's memory**: the compile runs inside the node account's Docker daemon, a service of that account's user manager and not a child of the command this flow starts, so a `systemd-run --scope` around the command would limit the client and not the build (a disagreement with the design, which asked for a capped scope). The only guard is preflight's refusal below `BUILD_MIN_MEMORY`. The stage cannot list the images a daemon holds through the release's scripts, so it is `cannot be checked` and offered on every run (a repeat is a cached rebuild; it never reports drift). The node account's own rootless daemon must already run: **no stage makes it yet** | `stratum-instance <name> node\|tenant config --images` (read), `node build`, `tenant build` |

**Pods-only skips S4.** `stratum-host.sh prepare` has no node-only mode: it makes the tenant account, its subordinate ranges, lingering, its rootless daemon and the bridge directories. The pods-only profile has none of those, so the flow does not run it (GD20: no tenant account is created). The instance file still carries the tenant and bridge lines, because `stratum-instance` requires them; they are placeholders that nothing creates or mounts. The flow's own read of the instance file also still requires `STRATUM_TENANT_USER`.

**Read-only probes outside the executor.** `HostFacts` itself runs `dockerd --version`, `docker compose version --short`, `ss -H -ltn`, `timedatectl show` and `tar -xzOf` (to read the architecture of `rootlesskit` inside the extras archive, and only when the archive's SHA-256 matched), with an empty environment and the fixed path. They are not on the executor's list and are not stopped by `--dry-run`, because they change nothing. A dry run is not entirely free of writes either: `stratum-host.sh check` stages copies of the artifacts in a temporary directory and removes them on exit.

**One run at a time.** A run that writes takes an exclusive lock (`stratum-deploy.lock` in the state directory, opened without following a link) and a second run exits 1 saying so, so the clean-up of a killed run's temporary file cannot remove a live run's. A dry run takes no lock.

**Not built, so not done when the flow ends** (it says so on its last lines): S3 rootless Docker for the node account (it needs a new item in `stratum-host.sh`, proposed and not written), loading image archives into that daemon (the same missing entry), S6 node start, S7 work plane, S8 claim, S9 restart for the origin, S10 signer recipients, S11 and S12 on the operator's machine, S13 public name, and the small-host profile's settings (GD23, whose measured values do not exist). `prepare` stops at item 3 when the node account has no subordinate range, and never adds one: the flow therefore makes the account as an ordinary one and checks the range itself (see S2). Whether `prepare` also stops at a later item that needs the node account's own daemon was not run on a host; the flow shows what the script said.

## Preflight

Each failure prints **what was found**, **why Stratum needs it** and **a remedy as commands**. A failure ends the run before any stage. Warnings do not block; the stage that names them asks for an acknowledgement.

| Id | Fails when |
|---|---|
| `os` | not Linux with systemd as process 1 |
| `cgroup` | the cgroup v2 unified hierarchy is not mounted |
| `arch` | not x86_64 or aarch64 |
| `memory`, `disk` | below the chosen profile's minimum |
| `build-memory` | a source build on a host below the build minimum (GD18): the remedy says plainly that no image is published and that loading archives is not built, so a small host cannot be deployed by this flow today |
| `memory` (GD24) | below the chosen profile's minimum. For the full profile on a host that still meets the pods-only minimum, the remedy says that only pods-only is offered, what it is, and the two things to change; below that, that no profile fits |
| `overlay-missing`, `overlay-unexpected` | the profile and `STRATUM_NODE_OVERRIDES` disagree: pods-only without `compose.pods-only.yml`, or full with it |
| `overlay-unreadable` | pods-only, and `deploy/compose.pods-only.yml` in the release is not a file root can trust |
| `compose-missing`, `compose-old` | pods-only, and `docker compose version` does not answer or is below 2.24.4, the first release that reads the overlay's `!override` tag (from Docker's documentation, not run) |
| `docker-missing`, `docker-version` | no `dockerd`; a major version other than 29 |
| `extras-missing`, `extras-checksum`, `extras-arch` | the extras archive is absent, its SHA-256 differs from the one given, or its `rootlesskit` is for another architecture |
| `slirp-missing`, `slirp-checksum`, `slirp-arch` | the same for `slirp4netns` |
| `port-in-use` | something listens on a loopback port of the instance |
| `public-listener` | something listens on a non-loopback address at one of the instance's ports |
| `clock` | the clock is not synchronised |
| `tenant-home-unset`, `tenant-home-exists` | (full profile only) the tenant account is to be created and `STRATUM_TENANT_HOME` is not set (`prepare` stops at item 2 asking for `--tenant-home`, which the flow cannot pass), or the path already exists |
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

`cargo test -p stratum-deploy`: unit tests in each module, `tests/preflight.rs` (one case per GD17 failure, GD18, GD24 and the overlay and Compose checks, one per GD19 warning), `tests/flow.rs` (the runner, including the review cases `b1_`, `b2_` and `n1_` to `n5_`), `tests/profiles.rs` (the pods-only and full flows, the image stage, pull and archive), `tests/overlay.rs` (the real `compose.yml` and `compose.pods-only.yml`, read as YAML) and `tests/cli.rs` (the binary's argument errors). Flows run one at a time in the test process (`one_flow_at_a_time`): a test that starts real processes forks the whole process, and the child holds a copy of another test's `flock` until it execs, which made a repeat run in `gd12_a_second_run_repeats_nothing_and_says_so` find the lock held once in about ten full runs. The fake `prepare` stops at item 2 without `STRATUM_TENANT_HOME` and at item 3 without a node range, as the script's source does; the real script was not run, so those behaviours are read from its source and not observed.

## Behaviour modelled from reading, never run

The fake host answers these as the source says they behave; no test observed any of them, and nothing was run on a host:

- **`stratum-instance <i> node config --images`** lists the images of the services a project starts by default. The fake answers five for the full project and four for pods-only (no `stratum-pod-proxy`). This is read from `deploy/compose.yml` (every service without `profiles`) and from the overlay, which puts `proxy` behind a profile no one starts. `tests/overlay.rs` computes the same sets from the two real files and requires the fake to agree, so the fake cannot drift from them. Whether Docker Compose resolves the pair that way is checked by `deploy/host/tests/stratum-instance-test.sh` in CI (`STRATUM_INSTANCE_TEST_COMPOSE=1`), not here.
- **The overlay's `!override` tags** replace the lists they sit on, from Docker's Compose documentation. The test reads the tags as text, because the YAML parser keeps the value and drops the tag, and would otherwise read the lists as appended. The 2.24.4 minimum is from third-party pages quoting the Compose release notes, not from a host. The plugin version preflight reads is root's (`docker compose version --short`, run with an empty environment), which may not be the plugin the node account's `runuser` session uses; the resolved image set read by the stage, through the node account's own Compose, is the real guard, and it refuses a pods-only project that still holds the proxy's image.
- **A user that does not exist.** `as_user` in `stratum-instance` runs `getent passwd <user> || die "user <user> does not exist"` (exit 2) before Compose, so `node config` and `node build` fail on a host where S2 has not made the node account, and `tenant ...` fails before `prepare` made the tenant account. The fake does the same.
- **A socket the instance file names.** `STRATUM_NODE_DOCKER_SOCKET` and `STRATUM_TENANT_DOCKER_SOCKET` are honoured when set (else `/run/user/<uid>/docker.sock`), and the example file hard-codes a tenant socket for user ID 990. A value for another account's ID leaves nothing listening there, which the fake models as Docker's "Cannot connect" message, and the stage's remedy names the two keys.
- **`node build` without a daemon** fails with Docker's usual message ("Cannot connect to the Docker daemon at ... Is the docker daemon running?"). `tenant build` fails before `prepare` (the tenant daemon is made by item 5). Both are modelled so that a fake build cannot succeed where the real one stops.
- **`/readyz` of a node without the work flags** has no `runner` or `proxy` member and is not degraded by them: read from `readiness_work::respond` and `pod_options` in `crates/stratum-controller`. Read, not tested: the Step 2 readiness tests start a node without the flags and assert `ready`, but none asserts that the `runner` member is absent. The pods-only start was not run.
- **`stratum-host.sh prepare` has no node-only mode**: read from its argument list and `prep_item2` to `prep_item6`, which all need the tenant user.
- **The gate without `--proxy-listen`**: the option is `Option<ProxyListen>` in `stratum-gate`; the gate then has no proxy listener.
- Everything already listed in earlier sections: `prepare` stopping at items 2 and 3, the dry run's `would run:` wording, `useradd`'s defaults.

## What was and was not run

Run: the tests above, on x86-64 Linux, as an unprivileged user, against fake hosts (Docker is not available where they ran, so neither `docker compose config` nor any build was run: the overlay has not been resolved by a real Compose until CI's `deploy-scripts` job does it); `cargo clippy --workspace --all-targets -- -D warnings`; `cargo doc`. **Not run: any of it on a host.** `HostFacts`, the real reads of `/proc`, `/etc/passwd`, `/etc/shadow`, `ss`, `timedatectl`, `dockerd --version` and `tar`, has no test, because a test must not read this machine's accounts and sockets. The real executor ran only against stubs. Ownership checks use the test user's ID in place of root's, and the real `read_trusted` and `has_subid_ranges` reads have no test beyond their parsing. No `stratum-host.sh` run was made by this crate's tests. The workspace's minimum Rust version was not compiled with a 1.89 toolchain on the machine that wrote this (CI's `msrv` job does).
