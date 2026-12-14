# Guided deployment and the operator terminal UI: expectations

Roadmap: [guided deployment](../design/roadmap.md). Related: [guided setup](guided-setup.md) (GS rows), [public origin](public-origin.md), [Step 5](step-5.md) (backups, the restore hold). Operator guides: [quick start](../quick-start.md), [deploy guide](../../deploy/README.md), [host preparation](../../deploy/host/README.md). Crates: [`stratum-node-cli`](../crates/stratum-node-cli.md), and a new unpublished crate, `stratum-deploy`.

**Guided deployment is not guided setup.** Guided deployment takes a fresh host to a claimed, healthy node with one member able to sign in. Guided setup (`stratum guide`) lets a model propose configuration for a node that is already claimed. The guided deployment's last screen points at `stratum guide` for further tuning, and neither one calls the other.

## Status of this contract

Revision 2 (14 December 2026): design, revised after a security review of the split claim. Slice G0 is merged: the aarch64 CI job covers GD1 and GD2. Slice G2a (the core of the host flow, [`stratum-deploy`](../crates/stratum-deploy.md)) is built for rows GD10 to GD19 and GD25 to GD29, as the rows below say. The rest is not built, and nothing has been run on a host. The decision record lists the open decisions with a recommendation for each. Rows that depend on a decision say which one.

Slices: G0 (aarch64 build), G1 (client library split), G2 (guided deployment on the host), G3 (`stratum connect`), G4 (TUI, read-only), G5 (audit tail route), G6 (TUI operations), G7 (small-host profile), G8 (cloud quick-start pages), G9 (prebuilt images, only if D1 allows). Each slice merges on its own.

Cases marked **tests** are automated (`cargo test` on the crate named, or the shell tests under `deploy/host/tests/`). **e2e** runs real binaries on loopback with the stand-in container engine and, where SSH is involved, a stand-in `ssh` on `PATH` that runs the remote command locally. **host** needs a run on a real Linux host and is recorded under `docs/evidence/guided-deployment/`. **cloud** needs a run on a cloud VM in the operator's own account, recorded the same way. No host or cloud case has been run.

## Decision record

Open. Each row gives the recommendation the design makes.

| # | Question | Recommendation | Rows affected |
|---|---|---|---|
| D1 | Publish prebuilt images? | Not at first. Later, image archives attached to a release and checked by SHA-256, then possibly a registry. Build from source stays the default | GD30 to GD33 |
| D2 | Is ARM64 supported? | Best-effort until the aarch64 CI job is green and one ARM64 host run passes, then supported | GD1 to GD4 |
| D3 | Which cloud is documented first? | A generic "any Linux VM" page, then one free-tier ARM64 VM page with its limits stated first | GD60 to GD62 |
| D4 | Is the TUI part of the published client? | Yes, as a default-on cargo feature, `tui` | TU1 |
| D5 | Windows support for the client | Through WSL2 at first. Native Windows needs its own key-file custody check and a security review | TU3 |
| D6 | Where does the guided flow run? | On the host for root work; on the operator's own machine for the key, the claim and everything after | GD10, GD40 |
| D7 | Audit tail | A new read-only, signed, bounded admin route | TU30 to TU32 |
| D8 | A pods-only profile | Yes | GD20 to GD22 |
| D9 | How the claim crosses from the host to the operator's machine | A split claim. The host requests the challenge and submits the claim with the bootstrap token. The operator's machine re-derives the initial configuration from the change list, checks the claim against it, and signs. The token never leaves the host and is never written to a file | GD40 to GD45 |

## What this delivers, and what it leaves out

| Left out | Why |
|---|---|
| A web installer, or any installer reachable over the network | A new attack surface on a host that is not yet claimed |
| Cloud provider APIs: creating VMs, accounts, security lists or DNS records | Stratum stores no cloud credential and changes nothing outside the host |
| Opening ports, editing a firewall or a cloud security list, starting a tunnel | Exposure is the operator's decision. The flow prints the steps and runs none of them |
| Switching on federation egress, job egress, the LAN class or actuation | A fresh node keeps them off. They are separate decisions, documented elsewhere |
| An SSH or TLS implementation of Stratum's own, or a new listener on the node | The TUI uses the system `ssh` and the existing loopback API |
| Upgrading a node from the TUI | Upgrades are host actions, described in the deploy guide |
| A full node, or a build, on a 1 GB VM | Reasoned, not measured: two rootless daemons, the build's link step and a job's memory ceiling each exceed what is left. A pods-only node with prebuilt images may fit. That will be stated only after a measurement |
| The workspace image with coding harnesses on ARM64 | Its build stages binaries from the build host. Left for later |

## Terms

- **The host flow**: `stratum-deploy`, run as root on the host.
- **The operator's machine**: where the operator's key file lives. It may be the host itself (the local path).
- **Stage**: one step of the host flow, with a check, an action and a record.
- **The state file**: `stratum-deploy.state` in the host-preparation state directory.
- **The split claim**: the host flow requests a claim challenge for the operator's DID, the operator's machine signs the claim body, and the host submits the signed claim with the bootstrap token.
- **The exchange directory**: a directory on the host, created by the host flow, owned by the operator's own login (the user who ran the flow with `sudo`) and mode 0700. It holds three public files, and nothing secret:
  - `challenge.json`: the node's challenge response, the change list and the clock reading;
  - `authorization`: the signed request header written back by the operator's machine;
  - `result.json`: the node's answer to the claim.
- **The signed request**: the `Authorization` header value Stratum already uses for every signed request (a NIP-98 Nostr event). The split claim adds no new signature, token or envelope format.
- **Profiles**: *pods-only* (node, signer, gate, pod: no jobs, applications, sessions or workspaces) and *full* (adds the proxy, the tenant daemon and the runner).
- **The forward**: an `ssh -L` local forward that `stratum` starts, from a Unix socket in a new private directory (mode 0700) on the operator's machine to the node's loopback admin port. A TCP forward is a fallback only, used when the server refuses socket forwarding (TU15).
- **Known nodes**: a file on the operator's machine (mode 0600) recording the node DID seen for each SSH destination.
- **What the DID pin is**: a label check. The node's `/readyz` is public and proves nothing about who answers. Comparing its DID with `--expect-node` catches a different node, a different port or a mix-up between hosts. It does not authenticate the host. **The trust anchor is the SSH host key**, which the operator's own `ssh` verifies. A signed claim names its node, and the node refuses a claim that names another.

## G0: aarch64

| # | Expectation | Checked by |
|---|---|---|
| GD1 | `cargo test --workspace --locked` passes on aarch64 Linux, except the web bundle's optimiser step, which runs on x86-64 only and is named in the job | tests (CI, arm64 runner) |
| GD2 | Every node-project and tenant-project target in `deploy/Dockerfile` builds for `linux/arm64` with the same pins. Each base image reference resolves for both `linux/amd64` and `linux/arm64`, or the build fails naming the reference | tests (CI, buildx, no push) |
| GD3 | No document or unit file names `x86_64` as the only target where an aarch64 build exists | tests (doc lint) |
| GD4 | A node built on ARM64 reaches `ready` with the full profile, admits one member and makes a backup that verifies | host |

## G2: the host flow

### Running and resuming

| # | Expectation | Checked by |
|---|---|---|
| GD10 | `stratum-deploy` refuses to run without root, naming why root is needed. It refuses to run inside a container | tests (deploy) (G2a: `gd10_refuses_without_root_and_names_why`, `gd10_refuses_inside_a_container`. Covered: both refusals, with a fake host that says it is not root or is in a container, and that no command and no file follows. Not covered: the real container markers (`/.dockerenv`, `/run/.containerenv`, `container=` in the first process's environment) and the real user ID are read by `HostFacts`, which no test runs) |
| GD11 | Before each stage it prints what the stage does, why, and every command it will run. It runs them only after the operator answers yes. With no terminal and without `--yes`, it stops before the first stage that changes anything and exits non-zero | tests (deploy) (G2a: `gd11_every_command_is_printed_before_the_question_that_lets_it_run`, `gd11_with_no_terminal_and_no_yes_it_stops_before_the_first_change`, `gd11_yes_does_not_answer_a_typed_confirmation_without_a_terminal`, `gd11_instance_files_the_wrapper_refuses_stop_the_flow_before_anything_changes` (a non-zero `stratum-instance check` ends the run at once, exit 1, with `--yes` or without; no account is made and no state is written). Covered: the stage text, the commands with their environment, then the question; exit status 3 with nothing changed when nothing can answer; `--yes` answers plain yes or no and never a typed name, drift or a public key. Not covered: the stages of the design that are not built; a real terminal) |
| GD12 | Every stage records its outcome in the state file (root-owned, 0600). A second run checks every stage again: a stage whose check passes is reported as `already done` and not repeated; a recorded stage whose check now fails is reported as `drift` with the failing fact, and is not redone without a question | tests (deploy): fake executors, a run killed between each pair of stages, then rerun (G2a: `gd12_a_second_run_repeats_nothing_and_says_so`, `gd12_the_state_file_is_private_and_holds_only_stage_outcomes_and_public_values`, `gd12_a_recorded_stage_whose_check_now_fails_is_drift_and_is_not_redone_without_a_question`, `gd19_a_changed_exposure_asks_again`, and the `state` unit tests: link, mode, owner and unreadable-file refusals. Covered: `already done`, `drift` with the failing fact, no redo without a person's yes, 0600 and atomic write. `gd12_host_preparation_is_done_when_the_items_prepare_owns_pass_whatever_item_7_says`: the host-preparation stage is judged by the `PASS` and `FAIL` lines of items 0 to 6 and 8 only, because `host check` also evaluates item 7 (workspace slots, which only `add-slots` makes) and exits 1 on a fresh host that has slots configured. Not covered: root ownership (tests substitute the test user's ID for root's); the file's behaviour on a real state directory; the real `host check` output, which the fake imitates from the script's source) |
| GD13 | An interrupted run, resumed, finishes with the same host state as an uninterrupted one | tests (deploy); host (G2a: `gd13_a_run_killed_anywhere_and_resumed_ends_where_an_uninterrupted_run_does`. Covered: a run cut before every command, then run again, ends with the same accounts, preparation and files as an uninterrupted one, on the fake host. Not covered: a killed real process; any host) |
| GD14 | A failed stage changes nothing further. It prints the failing command's output, the stage's remedy, and the exact `undo` command that reverses what earlier stages created | tests (deploy) (G2a: `gd14_a_failed_stage_stops_with_the_output_the_remedy_and_the_undo_command`, `gd14_an_owned_item_that_still_fails_after_prepare_fails_the_stage`. Covered: the failing command, its escaped output, the remedy, `stratum-instance <instance> host undo --dry-run`, nothing run after it, and the failed outcome recorded. **Disagreement with the script:** `undo` cannot reverse the node account, which `stratum-host.sh` reads and never creates, and GD25 forbids this flow deleting an account, so the flow prints `userdel -r <name>` as text for the operator and runs nothing) |
| GD15 | `stratum-deploy --dry-run` runs every check and prints every command of every remaining stage, and changes nothing, the state file included | tests (deploy) (G2a: `gd15_a_dry_run_shows_every_command_and_changes_nothing`, `gd28_a_dry_run_downloads_nothing`. Covered: no command that changes the host runs, no state directory or file is made, every remaining stage's commands are printed. A dry run still runs the read-only `stratum-instance check` and `host check`, as the scripts define them; that they change nothing is the scripts' own contract, not tested here) |

### Preflight

| # | Expectation | Checked by |
|---|---|---|
| GD16 | Preflight is read-only and writes nothing, the state file included. Each failed check prints what was found, why Stratum needs it, and a remedy as commands | tests (deploy) (G2a: `gd16_preflight_alone_writes_nothing_and_runs_no_command`, `gd16_a_failing_preflight_prints_what_why_and_remedy_and_runs_nothing`, and every `tests/preflight.rs` failure case, each asserting what, why and a remedy) |
| GD17 | Preflight fails, with the remedy, on: a host that is not Linux with systemd; cgroups that are not v2 unified; an architecture with no build; memory or disk below the chosen profile's minimum; a Docker engine that is missing or outside the tested range; a rootless extras archive or `slirp4netns` binary that is missing, fails its checksum, or is built for another architecture; a loopback port of the instance already in use; a listener already on a non-loopback address at the instance's ports; an unsynchronised clock | tests (deploy): one case per failure (G2a: `tests/preflight.rs`, `gd17_*`: not Linux with systemd, cgroups not v2, an architecture with no build, memory, disk, Docker missing, Docker outside the tested range, extras missing, checksum and architecture, `slirp4netns` missing, checksum and architecture, a loopback port in use, a non-loopback listener, an unsynchronised clock, and `gd17_listeners_that_cannot_be_listed_fail_closed`: if `ss` cannot list the sockets, preflight fails rather than passing the two listener checks. Facts are injected. **Not measured:** the memory and disk minimums are placeholders from the design, and the "tested range" is major version 29 only, because 29.9.2 is the only engine recorded on a host. The extras archive's architecture is read from its `rootlesskit` member with `tar`; the real read is not tested) |
| GD18 | Preflight refuses to build images on a host below the build minimum, and says which profile and image source would work there | tests (deploy) (G2a: `gd18_a_source_build_is_refused_below_the_build_minimum_and_the_remedy_is_honest`. The remedy names the pods-only profile with pulled images and says that neither exists yet: GD20 to GD24 and GD31 are not built) |
| GD19 | Until the node is claimed, the node daemon account can read the bootstrap token. The host flow creates that account with no login shell, a locked password and no `authorized_keys`. If the account already exists, it is not changed: preflight warns on a login shell, a usable password, an `authorized_keys` file, other members of its group, or a runtime directory not at mode 0700. Each warning says that this account can claim the node until the claim stage, and the operator acknowledges it by typing | tests (deploy): one case per warning (G2a: `tests/preflight.rs` `gd19_warns_on_*` for each of the five, and in `tests/flow.rs` `gd19_an_existing_account_is_never_changed_and_its_exposure_must_be_acknowledged_by_typing`, `gd19_a_wrong_acknowledgement_stops_the_flow_and_changes_nothing`, `gd19_a_changed_exposure_asks_again`, `gd25_an_account_is_created_with_no_login_and_only_that_command`. The new account is made with `useradd -r -U -m -s /usr/sbin/nologin`, which leaves the password locked and makes no `authorized_keys`; that the real `useradd` does so is not tested here) |

### Profiles

| # | Expectation | Checked by |
|---|---|---|
| GD20 | The pods-only profile starts node, signer, gate and pod, and no proxy, tenant daemon or runner. It creates no tenant account. The node reports `ready`. Its Compose form passes the same mount checks as the full one | e2e (`stratum-e2e compose` and a readiness case); host |
| GD21 | On a pods-only node, a command that needs the work plane (application install, run, attach, workspace) gets the node's existing refusal. When `/readyz` reports no runner, the client adds one line saying the node runs the pods-only profile. The node itself does not change | e2e |
| GD22 | The full profile reaches `ready` with every work member reachable, and the runner's node DID is read from the node's `/readyz` and never typed or copied from logs | tests (deploy); host |
| GD23 | The small-host profile (2 vCPU, 12 GB, ARM64) sets the job concurrency, the per-job memory ceiling, the number and size of workspace slots and the number of concurrent sessions to the measured values in the profile page, and prints them before applying | tests (deploy) for the values; cloud for the measurement |
| GD24 | Below the full profile's memory minimum, the host flow offers only the pods-only profile and says why | tests (deploy) |

### Never silently

| # | Expectation | Checked by |
|---|---|---|
| GD25 | An account is created only after the operator types its name back. The flow never modifies or deletes an account | tests (deploy) (G2a: `gd25_a_wrong_typed_name_creates_nothing`, `gd25_the_tenant_name_is_typed_before_prepare_runs`, `gd25_an_account_is_created_with_no_login_and_only_that_command`, `gd11_yes_does_not_answer_a_typed_confirmation_without_a_terminal`. `gd25_an_existing_tenant_account_that_prepare_would_change_needs_the_typed_name_too`, `gd25_no_typed_name_is_asked_when_prepare_would_change_no_account`. **Disagreement with the script:** the flow itself never runs `usermod` or `userdel`, and the real executor would refuse them, but `stratum-host.sh prepare` runs `useradd` (item 2), `usermod --add-subuids` (item 3) and `loginctl enable-linger` (item 4) on the tenant account, also when it already exists. The flow reads the script's own `prepare --dry-run`, and asks for the tenant name to be typed whenever that output holds one of those commands. That reads the dry run's wording (`would run: usermod`), which a test imitates and no host has produced) |
| GD26 | The flow never opens a port, never binds a non-loopback address, never edits a host firewall or cloud security list, and never starts a tunnel or reverse proxy. After the last stage the published ports are the instance's loopback pair only | tests (deploy): fake `nft`, `ufw`, `firewall-cmd` and `cloudflared` on `PATH` record no call; host: the `ss` and remote-address checks in the deploy guide (G2a: `gd26_no_command_reaches_a_firewall_a_tunnel_or_a_proxy`, `gd26_the_real_executor_never_starts_a_firewall_tool_even_with_one_on_its_path`, and the `exec` unit test. The second runs the real process executor against recording stubs on a restricted path, and a direct request for each tool is refused before it spawns. Not covered: the published ports after the last stage, which needs the node-start stage and a host) |
| GD27 | The flow leaves every egress, LAN and actuation switch and `federation.egress_enabled` at their defaults, and does not offer them | tests (deploy) (G2a: `gd27_nothing_offers_or_sets_an_egress_lan_or_actuation_switch`: no prompt or command mentions egress, actuation or federation, and no argument or environment variable names egress) |
| GD28 | Nothing is downloaded before its URL and expected digest are printed and confirmed. A digest mismatch stops the stage and keeps nothing it downloaded | tests (deploy) (G2a: `gd28_nothing_is_downloaded_until_the_url_and_digest_are_shown_and_confirmed`, `gd28_a_confirmed_download_with_the_right_digest_is_kept`, `gd28_a_digest_mismatch_stops_the_stage_and_keeps_nothing`, `gd28_a_dry_run_downloads_nothing`, `gd28_a_download_into_a_directory_others_can_write_is_refused_before_anything_is_fetched`. The destination's directory must be root-owned and closed to group and others, because `curl` runs as root and writes `<file>.part` there. The digest shown is the one the operator gave, because the repository pins neither file; `curl` is run through the executor and the SHA-256 is computed in Rust with `sha2`. The only downloads in this slice are the extras archive and `slirp4netns`; build inputs are in the image stage, which is not built) |
| GD29 | The host flow never generates, reads or asks for the operator's secret key or the backup `age` identity. It asks only for the operator's public key and the public `age` recipient, and shows both back for confirmation. Input shaped like a secret key (`nsec1…`, `AGE-SECRET-KEY-…`) is refused without being echoed | tests (deploy) (G2a: `gd29_a_secret_key_given_as_an_option_is_refused_and_never_echoed`, `gd29_a_secret_key_typed_at_the_prompt_is_refused_and_never_echoed`, `gd29_the_public_key_is_shown_back_in_both_forms_for_confirmation_and_the_seat_warning_comes_first`, and the `names` unit tests (upper case, padding, the post-quantum identity prefix). Not covered: the terminal's own echo of what the operator types; the flow does not print it back. The recipient is checked for shape only: its checksum is the node's and the signer's to check) |

### Images

| # | Expectation | Checked by |
|---|---|---|
| GD30 | By default images are built on the host from the checksummed sources with `--locked`, as the deploy guide describes, inside a memory-capped scope, and the flow prints an estimate of time and memory first | tests (deploy); host |
| GD31 | (D1) Pulled images are used only with `--images pull` and only by digest. Each digest is listed in the release notes and in the repository. Each pulled binary must carry its `cargo auditable` section, or the stage fails | tests (deploy); host |
| GD32 | (D1) Images given as archives are loaded only if their SHA-256 matches the release's list | tests (deploy) |
| GD33 | The `/readyz` `build` value after start matches the release the flow was run from | host |

## G3: the operator's machine

| # | Expectation | Checked by |
|---|---|---|
| GD40 | The host flow requests a claim challenge for the operator's DID, carrying the initial `node.name`, `node.canonical_origin` and `backup.age_recipients`, and checks the returned body as `stratum setup` does before showing it | e2e |
| GD40a | Immediately before requesting the challenge, and again immediately before submitting, the host flow checks that `/readyz` reports `unconfigured` at revision 0 with the node DID recorded when the node first started. If either check fails, it stops: it says the node has been claimed by someone else and is not the operator's, and it prints the commands that start again from a fresh state volume. It runs none of them | e2e: a claim made by another key between the two checks |
| GD41 | The bootstrap token never leaves the host. The host flow reads it from the node's state volume into its own memory, through a pipe from a process running as the node daemon account, and sends it only to the node's loopback admin API. It is never written to any file (the state file, the resume record and the exchange directory included), never placed in a command's arguments or environment, and never shown on a terminal or in a log | tests (deploy): every file the flow writes, the arguments and environment of every process it starts (recorded by fake executors), and its output are searched for the token; e2e |
| GD41a | The host flow creates the exchange directory itself and refuses an existing one it did not create. It writes its files without following links and without overwriting, and reads the returned `authorization` only if it is a regular file owned by the operator's login and no larger than 4 KiB. A refusal names the check that failed and never echoes the file's contents | tests (deploy): a symbolic link, a hard link, a file of another owner, an oversized file and a directory planted before the flow starts |
| GD42 | `stratum connect --ssh <destination> --expect-node <DID>` reads `challenge.json` from the exchange directory over the system `ssh`. Before signing, it does four things:<br>1. derives the initial configuration itself from the change list, using the client's own seed configuration;<br>2. checks the claim body against that derivation and against this key, `--expect-node` and the expiry;<br>3. checks that the URL to sign is the host's loopback admin URL with method `POST`;<br>4. shows the configuration change and the claim, and asks.<br>It then signs that URL and body with the local key file and writes `authorization` back. No remote command it runs needs root. A login that cannot read or write the exchange directory, or a host that refuses forwarding, fails with a remedy within the SSH timeout and does not hang | e2e (stand-in `ssh`) |
| GD42a | If the claim body's configuration hash differs from the client's own derivation of the change list, `stratum connect` refuses before signing anything. The refusal says that the host and the client may be different versions | e2e: a host that changes `backup.age_recipients` in the challenge but not in the change list; a host built from another seed |
| GD43 | The host submits a signed request only if it verifies with the existing request verifier for exactly the request the host will send, is by the DID given at the start, is over exactly the body it wrote, is within the challenge's expiry, and is **within the signed-request clock window of 60 seconds**. Anything else is refused, names the reason and is not sent. A stale value prompts for a fresh signature. A value pasted at the host's prompt is held to the same checks, and the prompt says it must arrive within 60 seconds of signing | e2e: another key, another body, another URL, an expired challenge, a value older than the window, a truncated value |
| GD43a | `stratum connect` compares its clock with the host's before signing. If they differ by more than 30 seconds, it refuses and prints both times | e2e (stand-in `ssh` reporting a skewed clock) |
| GD43b | When the node answers `too_many_challenges`, the host flow does not retry on its own. It says that something else on this host is requesting challenges from the unclaimed node, and prints the command that lists connections to the admin port. It offers one retry, after the oldest challenge has expired | e2e: challenges requested by another client up to the cap |
| GD43c | After a lost response, the host resends its saved request and shows the node's stored answer. The saved request (URL, signed header and body) is kept in the host's root-only state directory, mode 0600, and holds no token | e2e: response dropped after the claim commits |
| GD44 | If the claim body, or the node at the end of the forward, names a DID other than `--expect-node`, `stratum connect` refuses before signing anything | e2e |
| GD44a | The operator seat cannot be moved to another key: there is no rebind. If the key is lost, or the wrong key made the claim, the remedy is a new node. The host flow says so before it asks for the operator's DID. `stratum connect --prepare` says so and tells the operator to keep a copy of the key file under their own custody. `stratum connect` says so on the screen where it asks before signing | tests (deploy); tests (cli) |
| GD44b | After a successful claim the host writes `result.json` (administrator DID, node DID, revision, public configuration hash). `stratum connect` reports the claim as done only after checking that file against its own key and the node's `/readyz` | e2e |
| GD44c | Re-running `stratum connect` against a claimed node never requests a challenge. If this key is the administrator (from `result.json`, or from one signed read-only request), it continues with the first backup. Otherwise it refuses and names both DIDs. If the connection drops before the signature arrives, the host offers a new challenge once the old one has expired, and replaces the exchange files rather than adding to them | e2e |
| GD45 | The signer's backup recipients are set on the host to the same public recipient as `backup.age_recipients`. The first backup is then made from the operator's machine through the tunnel, its manifest verified, and the command to copy it off the host printed | e2e; host |
| GD46 | The canonical origin is asked for with the warning that it is fixed when the first member joins. After the claim the host flow restarts the node and waits until `/readyz` shows the pod server reachable | e2e; host |
| GD47 | A first invitation is created through the tunnel for a DID the operator gives. The `stratum join` line is printed with the origin and, if there is no public name, the SSH forward the member needs | e2e |
| GD48 | `stratum connect --local` on the host warns, before generating anything, that a key made on the host can be read by root and by anyone with console access, and asks for a typed confirmation | tests (cli) |
| GD49 | The last screen prints one command that opens the TUI against this node (`stratum tui --ssh <destination> --expect-node <DID>`), and the `stratum guide` pointer | e2e |

## G8: cloud pages

| # | Expectation | Checked by |
|---|---|---|
| GD60 | Each cloud page states first, before any step: the architecture and size it was measured on, what the free tier does not promise (capacity, reclamation of idle instances, region), and that backups must be kept off the VM | doc review |
| GD61 | The pages contain no step that creates a cloud credential for Stratum, and every port opening is a step the operator takes in the provider's console | doc review |
| GD62 | A walk-through of the page on a fresh VM reaches GD4 and GD47, and is recorded | cloud |

## TUI: G1, G4, G5, G6

### Building and starting

| # | Expectation | Checked by |
|---|---|---|
| TU1 | (D4) `stratum tui` is built with the default-on `tui` feature. `--no-default-features` builds a client without it, and every other command is unchanged | tests (CI: both feature sets) |
| TU2 | The TUI's dependencies pass `cargo deny check` under the repository's policy, and the client builds on the workspace's minimum Rust version | tests (CI) |
| TU3 | (D5) The client builds and its tests pass on Linux and macOS. Windows is through WSL2. A native Windows build is refused at compile time, with the reason, until a Windows key-file check exists | tests (CI) |
| TU4 | On a terminal smaller than 80 by 24, the TUI shows only the size it needs | tests (cli: test backend) |
| TU5 | With `TERM=dumb`, with no terminal on standard input or standard output, or with `--json`, `stratum tui` exits 1 without drawing, and names the commands that show the same information | tests (cli: pty) |

### One implementation

| # | Expectation | Checked by |
|---|---|---|
| TU6 | Every view and operation in the TUI calls the same library function as the matching CLI command. The confirmation text comes from that function, so both show the same words | tests (cli): a list mapping each TUI action to its library function, checked for completeness (G1: `tui_map` unit tests in `stratum-node-cli`: `tu6_every_view_calls_its_data_function_and_passes_its_line_builder_to_emit`, `tu6_every_confirmation_text_is_made_inside_its_operation`, `tu6_the_notices_an_operation_prints_come_from_the_shared_functions`, `tu6_every_entry_names_a_command_that_exists`, `tu6_the_operations_are_the_contracts_in_both_directions`. Covered: the eight read-only views; the confirmation text of every operation that asks one; the waiver, grants and quarantine notices; and, in both directions, the operations TU40 and TU41 list against the map (the two rows are held to a literal sentence). Not covered: the execution of an operation is still inside its CLI command and is not yet a function a TUI can call; the test checks by source text that a command calls the shared function, not by running a TUI) |
| TU7 | After the library split, the output of every existing CLI command, in text and in JSON, is byte-identical to before for the same node responses | tests (cli): the existing suite, unchanged (G1: the whole existing suite, unchanged, plus `render_golden` for the eight read-only views in text and JSON, with outputs recorded before the split. Covered: status in each state, members, member show, invitations, backups, peers, workspace slots, audit checkpoint. Also covered: a 401, a server error, a garbled body, a contract failure, a missing key and hostile text in `member show`, recorded before the split. Not covered by an exact-bytes test: the operations; they are covered only by the existing `contains` assertions, and only their confirmation text moved) |

### Connection and custody

| # | Expectation | Checked by |
|---|---|---|
| TU10 | `--ssh <destination>` starts the system `ssh` with `-N`, `ExitOnForwardFailure=yes` and a local forward from a Unix socket in a new directory that only the operator can open (mode 0700), and sends no request until that socket exists and is the operator's. The forward is ended, and the directory removed, when the TUI exits, also on a signal. If `ssh` ends, the TUI shows `disconnected` and reconnects only when asked. The same holds for `stratum connect` | e2e (stand-in `ssh`) |
| TU11 | On every connection the TUI reads `/readyz` and compares the node DID with `--expect-node` or the known-nodes record. A mismatch is refused before any signed request, and names both DIDs. A first connection without either asks for confirmation and records the DID. The screen says that this is a label check and that the SSH host key is what identifies the host | e2e |
| TU12 | The operator key is loaded only from the key file, with the client's existing ownership and mode checks. No screen accepts a secret key as input, and no screen shows one | tests (cli) |
| TU13 | The TUI writes no file by default. `--debug-log FILE` writes request lines with every `Authorization` value and the bootstrap token redacted | tests (cli) |
| TU14 | `--ssh-option` values that switch off SSH host-key checking (`StrictHostKeyChecking=no` or `off`, `UserKnownHostsFile=/dev/null`) are refused by `stratum tui` and `stratum connect`, with the reason | tests (cli) |
| TU15 | A TCP forward is used only when the server refuses socket forwarding, and only after the operator agrees. Before any request, the client proves that the listening port belongs to the `ssh` process it started. If the port is already taken, or the proof cannot be made, it refuses, and no request (signed or unsigned) is sent | e2e: the port bound by another process before `ssh` starts |

### Views (G4)

| # | Expectation | Checked by |
|---|---|---|
| TU20 | Status shows readiness, node DID, signer, pod server, proxy and runner reachability, the restore hold and the build. Each state is a word, not only a colour, and `NO_COLOR` is honoured | tests (cli: test backend) |
| TU21 | Members, invitations, backups (with whether each manifest verifies), federation peers, workspace slots and the audit checkpoint are shown from the same responses as their CLI commands | tests (cli) |
| TU22 | Upgrade state compares the node's reported build with the client's own release and shows the deploy guide's section for the gap. It changes nothing | tests (cli) |
| TU23 | Every string that came from the node passes through the client's sanitiser before it is drawn. Control characters, escape sequences, format characters (including bidirectional overrides) and separators are shown escaped, and long values are cut with a marker | tests (cli): ESC, OSC 8, U+202E and over-long names in a member name, a peer name, an error message and an audit field |
| TU24 | Every action has a key shown in the footer and in the help screen. No action needs a mouse | tests (cli) |

### Audit tail (G5)

| # | Expectation | Checked by |
|---|---|---|
| TU30 | `GET /api/v1/audit/records?after=<seq>&limit=<n>` answers an administrator-signed request with at most `n` records (capped by the node) after `seq`, oldest first, with each record's sequence, time, kind, actor and subject. It changes nothing | tests (controller) |
| TU31 | Unsigned requests, requests signed by another key, and a limit outside the allowed range are refused. No record carries a secret value, a token or a key | tests (controller) |
| TU32 | `stratum audit tail` and the TUI's audit view call the same library function. The TUI follows new records at the status refresh interval | tests (cli); e2e |

### Operations (G6)

| # | Expectation | Checked by |
|---|---|---|
| TU40 | Resume, repair, invitation create and revoke, backup make and workspace reinstate ask yes or no in the TUI. The CLI asks a plain yes or no for resume, repair and workspace reinstate, and nothing for invitation create, invitation revoke and backup make; whether the CLI should ask for those three too is a decision for G6, not changed in G1 | tests (cli) |
| TU41 | Suspend, archive, remove, the remove waiver, backup delete, the restore-hold release, peer withdrawal and workspace wipe or release need the operator to type the target's name or the last 8 characters of its DID. Anything else cancels, and nothing is sent | tests (cli): a wrong entry sends no request |
| TU42 | Before sending, each operation shows its operation ID and the same warnings as the CLI. After a lost answer, retrying in the TUI reuses that ID and shows the stored answer | e2e |
| TU43 | Refusals from the node (conflict, not held, in use, no capacity) are shown with the CLI's message for the same exit code. The view is refreshed, and no operation is retried on its own | tests (cli) |
