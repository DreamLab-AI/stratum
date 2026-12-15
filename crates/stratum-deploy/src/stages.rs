//! The stages built in this slice: what each one checks, shows and runs.
//!
//! A stage's check is read-only. Its action is shown as commands first and
//! runs only after the runner has the operator's answer. Stages wrap the
//! existing scripts; none reimplements what `stratum-host.sh` does.

use crate::error::DeployError;
use crate::exec::{Command, Executor, Outcome};
use crate::facts::Facts;
use crate::images;
use crate::instance::Instance;
use crate::names::{valid_sha256, AgeRecipient, OperatorKey};
use crate::preflight::{self, account_warnings, Artifact, ImageSource, Profile, Severity};
use crate::sanitize::last_line;
use crate::state::{Record, Store};
use crate::ui::Ui;

/// What the operator asked for on the command line.
#[derive(Debug, Clone)]
pub struct Options {
    /// The instance name.
    pub instance: String,
    /// The directory of instance files.
    pub instance_dir: std::path::PathBuf,
    /// The chosen profile.
    pub profile: Profile,
    /// Where images come from.
    pub images: ImageSource,
    /// The rootless extras archive and its digest.
    pub extras: Option<Artifact>,
    /// The `slirp4netns` binary and its digest.
    pub slirp: Option<Artifact>,
    /// A URL to download the extras archive from.
    pub extras_url: Option<String>,
    /// A URL to download `slirp4netns` from.
    pub slirp_url: Option<String>,
    /// The operator's public key as given (a DID or `npub`).
    pub operator: Option<String>,
    /// The operator's public `age` recipient as given.
    pub age_recipient: Option<String>,
    /// Image archives given with `--image-archive`, each with its digest.
    pub archives: Vec<Artifact>,
    /// Check and print, change nothing.
    pub dry_run: bool,
    /// Stop after preflight.
    pub preflight_only: bool,
}

/// A stage's check result.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Check {
    /// The stage's goal already holds.
    Done,
    /// It does not; the text says which fact failed.
    Pending(String),
    /// The goal cannot be read through the release's scripts, so it is offered
    /// on every run, with no claim of drift. The text says why.
    Unknown(String),
}

/// A stage that failed: what to show the operator.
#[derive(Debug, Clone)]
pub struct Failure {
    /// The command, or the fact, that failed.
    pub what: String,
    /// Its output.
    pub output: String,
}

/// The stages implemented, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stage {
    /// S1: the operator's public key and `age` recipient, the instance file.
    Inputs,
    /// S2: the node daemon account.
    Accounts,
    /// Optional downloads of the extras archive and `slirp4netns`.
    Download,
    /// S3: the node account's own rootless Docker daemon, by
    /// `stratum-host.sh node-daemon`, through `stratum-instance`.
    NodeDaemon,
    /// S4: `stratum-host.sh prepare`, through `stratum-instance`.
    HostPrepare,
    /// S5: the images, built on the host.
    Images,
}

/// Every implemented stage of the full profile, in order.
pub const BUILT: [Stage; 6] = [
    Stage::Inputs,
    Stage::Accounts,
    Stage::Download,
    Stage::NodeDaemon,
    Stage::HostPrepare,
    Stage::Images,
];

/// The stages of the pods-only profile: no host preparation, because
/// `stratum-host.sh prepare` makes the tenant account, its daemon and the
/// bridge directories, none of which a node without a work plane has. The
/// node account's own daemon (S3) is the one thing both profiles need.
pub const BUILT_PODS_ONLY: [Stage; 5] = [
    Stage::Inputs,
    Stage::Accounts,
    Stage::Download,
    Stage::NodeDaemon,
    Stage::Images,
];

/// The stages that run for `profile`, in order.
#[must_use]
pub fn stages_for(profile: Profile) -> &'static [Stage] {
    match profile {
        Profile::PodsOnly => &BUILT_PODS_ONLY,
        _ => &BUILT,
    }
}

/// The stages of the design that are not built yet, named in the closing text.
pub const NOT_BUILT: &str = "an undo for the node account's daemon (stratum-host.sh undo never touches it), loading image archives into the tenant account's daemon, S7 work plane, S11 and S12 on the operator's machine (S6 node start and the host half of S8 claim, S9 restart for the origin and S10 signer recipients run only with --claim), S13 public name; the small-host profile's settings";

/// The items of `stratum-host.sh` that `prepare` owns and `check` reports as
/// PASS or FAIL: 0 (the node account it reads) and 1 to 6. Item 8 is
/// information only and never PASS. `check` also evaluates item 7 (workspace
/// slots, which only `add-slots` makes) and items 9 and 10 whenever the
/// instance file configures them, so a passing `prepare` can still leave
/// `check` exiting 1.
const PREPARE_ITEMS: std::ops::RangeInclusive<u8> = 0..=6;

/// Reads the `PASS  item N ...` and `FAIL  item N ...` lines of `host check`
/// and says whether every item `prepare` owns has a PASS and none has a FAIL.
/// `check` exits 0 or 1; any other status is a script error, not a verdict.
///
/// # Errors
/// The first failing owned item's line, or the items that have no PASS line.
pub fn owned_items_ok(code: i32, output: &str) -> Result<(), String> {
    if code != 0 && code != 1 {
        return Err(format!(
            "the check exited with status {code}, which is an error and not a verdict (it exits 0 or 1)"
        ));
    }
    let mut passed = std::collections::BTreeSet::new();
    for line in output.lines() {
        let mut words = line.split_whitespace();
        let (Some(verdict), Some("item"), Some(number)) =
            (words.next(), words.next(), words.next())
        else {
            continue;
        };
        let Ok(number) = number.parse::<u8>() else {
            continue;
        };
        if !PREPARE_ITEMS.contains(&number) {
            continue;
        }
        match verdict {
            "FAIL" => return Err(line.trim().to_owned()),
            "PASS" => {
                passed.insert(number);
            }
            _ => {}
        }
    }
    let missing: Vec<String> = PREPARE_ITEMS
        .filter(|n| !passed.contains(n))
        .map(|n| n.to_string())
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the check printed no PASS line for item(s) {}",
            missing.join(", ")
        ))
    }
}

/// The checks of `stratum-host.sh node-daemon check` that must each print a
/// `PASS` line before the node account's daemon counts as ready.
const NODE_DAEMON_ITEMS: [&str; 4] = ["linger", "cgroups", "files", "daemon"];

/// Reads the `PASS  node-daemon <item>: ...` and `FAIL  node-daemon <item>: ...`
/// lines of `host node-daemon check` and says whether every item has a `PASS`
/// line and none has a `FAIL`. The verdict is the lines and the exit status,
/// together: `check` exits 0 or 1, and any other status is a script error. A
/// `WARN` line (a file that differs on a daemon someone else made) is not a
/// failure.
///
/// # Errors
/// The first failing line, or the items that have no `PASS` line.
pub fn node_daemon_ok(code: i32, output: &str) -> Result<(), String> {
    if code != 0 && code != 1 {
        return Err(format!(
            "the check exited with status {code}, which is an error and not a verdict (it exits 0 or 1)"
        ));
    }
    let mut passed = std::collections::BTreeSet::new();
    for line in output.lines() {
        let mut words = line.split_whitespace();
        let (Some(verdict), Some("node-daemon"), Some(item)) =
            (words.next(), words.next(), words.next())
        else {
            continue;
        };
        let item = item.trim_end_matches(':');
        match verdict {
            "FAIL" => return Err(line.trim().to_owned()),
            "PASS" => {
                passed.insert(item.to_owned());
            }
            _ => {}
        }
    }
    let missing: Vec<&str> = NODE_DAEMON_ITEMS
        .iter()
        .copied()
        .filter(|i| !passed.contains(*i))
        .collect();
    if code == 1 && missing.is_empty() {
        return Err("the check exited 1 though no line failed".to_owned());
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the check printed no PASS line for: {}",
            missing.join(", ")
        ))
    }
}

/// What a stage can read and run.
pub struct Env<'a, 'u> {
    /// Host facts.
    pub facts: &'a dyn Facts,
    /// The command runner.
    pub exec: &'a mut dyn Executor,
    /// Output and questions.
    pub ui: &'a mut Ui<'u>,
    /// The instance.
    pub inst: &'a Instance,
    /// The command line.
    pub opts: &'a Options,
    /// The state record.
    pub rec: &'a mut Record,
    /// Where the record is saved.
    pub store: &'a Store,
}

impl std::fmt::Debug for Env<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Env")
            .field("instance", &self.inst.name)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Effect {
    Reads,
    Changes,
}

pub(crate) fn wrapper(env: &Env<'_, '_>, args: &[&str], effect: Effect) -> Command {
    let mut all: Vec<&str> = vec![&env.inst.name];
    all.extend_from_slice(args);
    let cmd = if effect == Effect::Changes {
        Command::changing(&env.inst.wrapper(), &all)
    } else {
        Command::reading(&env.inst.wrapper(), &all)
    };
    cmd.with_env("STRATUM_INSTANCE_DIR", &env.inst.dir.to_string_lossy())
}

fn host_command(env: &Env<'_, '_>, sub: &str, extra: &[&str], effect: Effect) -> Command {
    let mut args: Vec<String> = vec!["host".into(), sub.into()];
    for (flag, art) in [
        ("--rootless-extras", &env.opts.extras),
        ("--slirp4netns", &env.opts.slirp),
    ] {
        if let Some(art) = art {
            args.extend([
                flag.to_owned(),
                art.path.to_string_lossy().into_owned(),
                format!("{flag}-sha256"),
                art.sha256.clone(),
            ]);
        }
    }
    args.extend(extra.iter().map(|e| (*e).to_owned()));
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    wrapper(env, &refs, effect)
}

/// `stratum-instance <instance> host node-daemon <sub> [the two inputs] [extra...]`.
/// The wrapper passes the script only the instance's node user, state
/// directory and socket; the flow adds the two inputs and what the call needs.
pub(crate) fn node_daemon_command(
    env: &Env<'_, '_>,
    sub: &str,
    extra: &[&str],
    effect: Effect,
) -> Command {
    let mut args: Vec<String> = vec!["host".into(), "node-daemon".into(), sub.into()];
    // `load-image` is given its file and digest, and needs no installer input.
    if sub != "load-image" {
        for (flag, art) in [
            ("--rootless-extras", &env.opts.extras),
            ("--slirp4netns", &env.opts.slirp),
        ] {
            if let Some(art) = art {
                args.extend([
                    flag.to_owned(),
                    art.path.to_string_lossy().into_owned(),
                    format!("{flag}-sha256"),
                    art.sha256.clone(),
                ]);
            }
        }
    }
    args.extend(extra.iter().map(|e| (*e).to_owned()));
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    wrapper(env, &refs, effect)
}

pub(crate) fn run(env: &mut Env<'_, '_>, cmd: &Command) -> Result<Outcome, Failure> {
    env.exec.run(cmd).map_err(|err| Failure {
        what: cmd.display(),
        output: err.to_string(),
    })
}

pub(crate) fn run_ok(env: &mut Env<'_, '_>, cmd: &Command) -> Result<Outcome, Failure> {
    let out = run(env, cmd)?;
    if out.success() {
        Ok(out)
    } else {
        Err(Failure {
            what: format!("{} (exit {})", cmd.display(), out.code),
            output: format!("{}{}", out.stdout, out.stderr),
        })
    }
}

impl Stage {
    /// The id used in the state file.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Inputs => "inputs",
            Self::Accounts => "accounts",
            Self::Download => "download",
            Self::NodeDaemon => "node_daemon",
            Self::HostPrepare => "host_prepare",
            Self::Images => "images",
        }
    }

    /// A short title.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::Inputs => "S1 inputs: the operator's public key and age recipient",
            Self::Accounts => "S2 accounts: the node daemon account",
            Self::Download => "Downloads: the rootless extras archive and slirp4netns",
            Self::NodeDaemon => "S3 rootless Docker for the node account",
            Self::HostPrepare => "S4 host preparation: stratum-host.sh prepare",
            Self::Images => "S5 images: build them on this host, or load archives",
        }
    }

    /// What the stage does and why.
    #[must_use]
    pub fn what(self) -> &'static str {
        match self {
            Self::Inputs => "Takes your public key and your public age recipient. Both are public. A secret key (`nsec1...`, `AGE-SECRET-KEY-...`) is refused and not echoed. The claim, in a later stage, is made for that key, and the first backups are encrypted to that recipient. The operator seat cannot be moved to another key: a lost key, or a claim made with the wrong key, means a new node.",
            Self::Accounts => "Creates the node daemon account if it does not exist, as an ordinary account (so that it gets subordinate ID ranges, which `prepare` needs and never adds) with no login shell, a locked password and no authorized_keys, because until the node is claimed this account can read the bootstrap token. An account that already exists is never changed: it is checked, and any exposure is shown for you to acknowledge.",
            Self::Download => "Downloads the files you named with --rootless-extras-url or --slirp4netns-url, after showing each URL and the SHA-256 you gave and asking. A file whose digest differs is deleted and the stage stops.",
            Self::NodeDaemon => "Gives the node account (not the tenant account) a rootless Docker daemon, by `stratum-host.sh node-daemon`: lingering, so its user manager and /run/user/<id> stay up with no login, the rootless extras and slirp4netns installed into the account's own bin directory by the account itself, and Docker's own setup tool run as that account. **A daemon the account already has is never reinstalled, reconfigured, enabled or restarted**: if it works the stage is already done (with warnings for what it cannot fix), and if it does not the stage refuses and says why. The one exception is the command's own unfinished install, which it finishes. It reads the user manager's cgroup and the daemon's live-restore setting and changes neither. It writes what it made into its own record, `stratum-node-daemon.state`; there is no undo for it (`host undo` does not know it).",
            Self::HostPrepare => "Runs `stratum-host.sh prepare` through `stratum-instance`: the tenant daemon account, subordinate ID ranges, lingering, the rootless daemon files, the bridge directories and the state directory. It creates only what is missing, and `undo` reverses what it records.",
            Self::Images => "With `--images archive`, loads each verified archive into the node account's daemon (`stratum-instance <instance> host node-daemon load-image`), and the script copies each file once into a root-private file, checks the digest of the copy and loads that copy (the copy needs the archive's size free beside its state file), reports any tag the load moved, and fails a tag outside the images the node project resolves to. Otherwise builds the images from the release's checksummed sources, by `stratum-instance <instance> node build` (and `tenant build` for the full profile's runner), as the node and tenant accounts. First it asks Compose which images the node project resolves to and refuses a set that lacks one of the profile's images or, for pods-only, still holds the proxy's, which is what shows that the pods-only overlay took effect (other overlays may add images; they are listed). The build downloads pinned inputs, listed first, and takes a long time. Nothing caps its memory.",
        }
    }

    /// Runs the stage's read-only check.
    ///
    /// # Errors
    /// When the check itself cannot run.
    pub fn check(self, env: &mut Env<'_, '_>) -> Result<Check, DeployError> {
        match self {
            Self::Inputs => check_inputs(env),
            Self::Accounts => {
                let name = &env.inst.node_user;
                if env.facts.account(name).is_none() {
                    return Ok(Check::Pending(format!("account {name} does not exist")));
                }
                let ids = warning_ids(env.facts, name);
                if ids.is_empty() || env.rec.input("ack_node_account") == Some(ids.as_str()) {
                    Ok(Check::Done)
                } else {
                    Ok(Check::Pending(format!(
                        "account {name} exists with exposure ({ids}) that is not acknowledged"
                    )))
                }
            }
            Self::Download => {
                for (art, url) in [
                    (&env.opts.extras, &env.opts.extras_url),
                    (&env.opts.slirp, &env.opts.slirp_url),
                ] {
                    if let (Some(art), Some(_)) = (art, url) {
                        match env.facts.file_sha256(&art.path) {
                            Ok(Some(sha)) if sha == art.sha256 => {}
                            Ok(Some(_)) => {
                                return Ok(Check::Pending(format!(
                                    "{} exists with a different digest",
                                    art.path.display()
                                )))
                            }
                            Ok(None) => {
                                return Ok(Check::Pending(format!(
                                    "{} is not downloaded yet",
                                    art.path.display()
                                )))
                            }
                            Err(err) => {
                                return Ok(Check::Pending(format!(
                                    "{} cannot be read: {err}",
                                    art.path.display()
                                )))
                            }
                        }
                    }
                }
                Ok(Check::Done)
            }
            Self::Images => images::check(env).map(Check::Unknown),
            Self::NodeDaemon => {
                let name = env.inst.node_user.clone();
                // On a dry run of a fresh host the node account is not made yet (S2
                // only shows its command), and the script cannot look at an account
                // that is not there.
                if env.facts.account(&name).is_none() {
                    return Ok(Check::Pending(format!(
                        "the node account {name} does not exist yet, so it has no daemon"
                    )));
                }
                let out = run(env, &node_daemon_command(env, "check", &[], Effect::Reads))
                    .map_err(|f| DeployError::failed(format!("{}: {}", f.what, f.output)))?;
                Ok(match node_daemon_ok(out.code, &out.stdout) {
                    Ok(()) => Check::Done,
                    Err(why) => Check::Pending(format!(
                        "stratum-host.sh node-daemon check: {}",
                        last_line(&why)
                    )),
                })
            }
            Self::HostPrepare => {
                let out = run(env, &host_command(env, "check", &[], Effect::Reads))
                    .map_err(|f| DeployError::failed(format!("{}: {}", f.what, f.output)))?;
                Ok(match owned_items_ok(out.code, &out.stdout) {
                    Ok(()) => Check::Done,
                    Err(why) => {
                        Check::Pending(format!("stratum-host.sh check: {}", last_line(&why)))
                    }
                })
            }
        }
    }

    /// The commands the stage would run, as the operator would read them.
    #[must_use]
    pub fn preview(self, env: &Env<'_, '_>) -> Vec<String> {
        match self {
            Self::Inputs => vec!["(no command: asks for two public values and records them in the state file)".to_owned()],
            Self::Accounts => match env.facts.account(&env.inst.node_user) {
                None => vec![create_account(&env.inst.node_user).display()],
                Some(_) => vec!["(no command: an existing account is never changed; you acknowledge what is shown)".to_owned()],
            },
            Self::Download => downloads(env).iter().flat_map(|d| [format!("mkdir -m 0700 -- {}   (if it does not exist)", d.staging), d.fetch().display(), format!("(verify SHA-256 {}; on a mismatch delete {})", d.sha, d.part), format!("mv -T -- {} {}", d.part, d.dest)]).collect(),
            Self::Images => {
                let mut lines = images::briefing(env);
                lines.push("commands:".to_owned());
                lines.extend(images::commands(env).iter().map(Command::display));
                lines
            }
            Self::NodeDaemon => vec![
                node_daemon_command(env, "prepare", &["--dry-run"], Effect::Reads).display(),
                node_daemon_command(env, "prepare", &[], Effect::Changes).display(),
                node_daemon_command(env, "check", &[], Effect::Reads).display(),
            ],
            Self::HostPrepare => vec![
                host_command(env, "prepare", &["--dry-run"], Effect::Reads).display(),
                host_command(env, "prepare", &[], Effect::Changes).display(),
                host_command(env, "check", &[], Effect::Reads).display(),
            ],
        }
    }

    /// Asks the confirmations the stage needs after the general yes: the
    /// typed names, the public inputs. Returns `false` when declined.
    ///
    /// # Errors
    /// When a question cannot be answered, or an input is refused.
    pub fn confirm(self, env: &mut Env<'_, '_>) -> Result<bool, DeployError> {
        match self {
            Self::Inputs => confirm_inputs(env),
            Self::Accounts => {
                let name = env.inst.node_user.clone();
                if env.facts.account(&name).is_none() {
                    env.ui.line(&format!("This creates the account `{name}`. The flow never modifies or deletes an account. It then checks that the account has the subordinate ID ranges that `prepare` needs, and stops with the commands to add them if it has none."))?;
                    env.ui.typed(
                        &format!("Type the account name `{name}` to create it:"),
                        &name,
                    )
                } else {
                    for f in account_warnings(env.facts, &name) {
                        env.ui.line(&format!("WARNING {}: {}", f.id, f.found))?;
                        env.ui.line(&format!("  why: {}", f.why))?;
                        env.ui
                            .block(2, &format!("what you can do:\n{}", f.remedy.join("\n")))?;
                    }
                    let phrase = format!("acknowledge {name}");
                    env.ui.typed(&format!("This account can claim the node until the claim stage. Type `{phrase}` to go on:"), &phrase)
                }
            }
            Self::Download => {
                for d in downloads(env) {
                    d.require_safe_destination(env.facts)?;
                    env.ui.line(&format!("Download {}", d.url))?;
                    env.ui.line(&format!(
                        "  expected SHA-256 (the value you gave): {}",
                        d.sha
                    ))?;
                    env.ui.line(&format!("  saved as {}", d.dest))?;
                    if !env.ui.yes_no("Download this file, and check its digest?")? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Self::Images if env.opts.images == ImageSource::Archive => {
                env.ui.line("Each archive is copied once into a root-private file by the script, which checks the digest of the copy and loads only that copy into the node account's daemon.")?;
                env.ui.yes_no("Load those archives?")
            }
            Self::Images => {
                env.ui.line("This build runs for a long time, fetches the inputs listed above, and nothing limits its memory.")?;
                env.ui.yes_no("Fetch those inputs and build?")
            }
            Self::NodeDaemon => confirm_node_daemon(env),
            Self::HostPrepare => {
                let tenant = env.inst.tenant_user.clone();
                if env.opts.profile != Profile::Full {
                    return Ok(true);
                }
                // `prepare` creates the tenant account (item 2), adds its subordinate
                // ranges with `usermod` (item 3) and enables lingering (item 4). Its own
                // dry run says which of these it would do on this host.
                let dry = env
                    .exec
                    .run(&host_command(env, "prepare", &["--dry-run"], Effect::Reads))
                    .map_err(|e| {
                        DeployError::failed(format!("the dry run of prepare could not start: {e}"))
                    })?;
                if !dry.success() {
                    return Err(DeployError::failed(format!(
                        "the dry run of prepare failed (exit {}): {}",
                        dry.code,
                        last_line(&format!("{}\n{}", dry.stdout, dry.stderr))
                    )));
                }
                let changes: Vec<&str> = dry
                    .stdout
                    .lines()
                    .filter(|l| changes_an_account(l))
                    .map(str::trim)
                    .collect();
                if changes.is_empty() {
                    return Ok(true);
                }
                env.ui.line(&format!("`prepare` would create or change the tenant daemon account `{tenant}` (the home and the default login shell /bin/bash come from the instance file and the script):"))?;
                env.ui.external(4, &changes.join("\n"))?;
                if changes.iter().any(|l| l.starts_with("would run: useradd")) {
                    env.ui.line("  The dry run does not show the next two changes, because it skips them while the account does not exist. After the account is made, `prepare` also adds subordinate ID ranges to it (`usermod --add-subuids ... --add-subgids ...`, item 3) and turns on lingering for it (`loginctl enable-linger`, item 4). The script makes these changes, after you type the name.")?;
                }
                env.ui.typed(
                    &format!("Type the account name `{tenant}` to allow that:"),
                    &tenant,
                )
            }
        }
    }

    /// Runs the stage's commands.
    ///
    /// # Errors
    /// A [`Failure`] naming the command and its output.
    pub fn execute(self, env: &mut Env<'_, '_>) -> Result<(), Failure> {
        match self {
            Self::Inputs => Ok(()),
            Self::Accounts => {
                let name = env.inst.node_user.clone();
                if env.facts.account(&name).is_none() {
                    run_ok(env, &create_account(&name))?;
                    // Saved at once: a kill before the stage ends must not lose the
                    // note that this flow made the account.
                    env.rec.set_input("created_node_account", &name);
                    env.store.save(env.rec).map_err(|e| Failure {
                        what: "saving the state file".into(),
                        output: e.to_string(),
                    })?;
                    let Some(made) = env.facts.account(&name) else {
                        return Err(Failure {
                            what: format!("account {name} was not found after useradd"),
                            output: "useradd reported success but the account cannot be read back from the password database; nothing further was done. Check it by hand: getent passwd".into(),
                        });
                    };
                    if !env.facts.has_subid_ranges(&name, made.uid) {
                        return Err(Failure {
                            what: format!("account {name} was created without subordinate ID ranges"),
                            output: format!(
                                "useradd on this host gave it no single range of 65536 in /etc/subuid and /etc/subgid (SUB_UID_COUNT and SUB_GID_COUNT in /etc/login.defs may be 0), and `prepare` stops at item 3 for it and never adds one. The flow does not run usermod. Add the ranges yourself:\n{}",
                                preflight::subid_remedy(&name).join("\n")
                            ),
                        });
                    }
                    // `-m` copies /etc/skel, and the password default is the
                    // distribution's: read the new account back like any other.
                    let exposed = account_warnings(env.facts, &name);
                    if !exposed.is_empty() {
                        let lines: Vec<String> = exposed
                            .iter()
                            .map(|f| format!("{}: {}", f.id, f.found))
                            .collect();
                        return Err(Failure {
                            what: format!("the new account {name} is exposed"),
                            output: format!(
                                "the account was made, and this host's defaults left it open to login or to the bootstrap token:\n{}\nFix it by hand (for example passwd -l {name}; remove ~/.ssh/authorized_keys of {name}), or remove the account with userdel -r {name}, then run the flow again",
                                lines.join("\n")
                            ),
                        });
                    }
                } else {
                    let ids = warning_ids(env.facts, &name);
                    if !ids.is_empty() {
                        env.rec.set_input("ack_node_account", &ids);
                    }
                }
                Ok(())
            }
            Self::Download => download_all(env),
            Self::Images => images::execute(env),
            Self::NodeDaemon => execute_node_daemon(env),
            Self::HostPrepare => {
                let dry = run_ok(
                    env,
                    &host_command(env, "prepare", &["--dry-run"], Effect::Reads),
                )?;
                env.ui.external(4, &dry.stdout).map_err(|e| Failure {
                    what: "output".into(),
                    output: e.to_string(),
                })?;
                let done = run_ok(env, &host_command(env, "prepare", &[], Effect::Changes))?;
                env.ui.external(4, &done.stdout).map_err(|e| Failure {
                    what: "output".into(),
                    output: e.to_string(),
                })?;
                let after = run(env, &host_command(env, "check", &[], Effect::Reads))?;
                owned_items_ok(after.code, &after.stdout).map_err(|why| Failure {
                    what: format!(
                        "{} (exit {})",
                        host_command(env, "check", &[], Effect::Reads).display(),
                        after.code
                    ),
                    output: format!("{why}\n{}{}", after.stdout, after.stderr),
                })
            }
        }
    }
}

/// S3: the dry run, the change, then the check that judges it.
fn execute_node_daemon(env: &mut Env<'_, '_>) -> Result<(), Failure> {
    let node = env.inst.node_user.clone();
    let dry = run_ok(
        env,
        &node_daemon_command(env, "prepare", &["--dry-run"], Effect::Reads),
    )
    .map_err(|f| with_linger_hint(f, &node))?;
    env.ui.external(4, &dry.stdout).map_err(|e| Failure {
        what: "output".into(),
        output: e.to_string(),
    })?;
    let done = run_ok(
        env,
        &node_daemon_command(env, "prepare", &[], Effect::Changes),
    )
    .map_err(|f| with_linger_hint(f, &node))?;
    env.ui.external(4, &done.stdout).map_err(|e| Failure {
        what: "output".into(),
        output: e.to_string(),
    })?;
    let check = node_daemon_command(env, "check", &[], Effect::Reads);
    let after = run(env, &check)?;
    node_daemon_ok(after.code, &after.stdout).map_err(|why| Failure {
        what: format!("{} (exit {})", check.display(), after.code),
        output: format!("{why}\n{}{}", after.stdout, after.stderr),
    })
}

/// What to do when `prepare` refused a daemon this command made because lingering
/// is off for the node account: it never turns lingering back on for a daemon that
/// is already there, so without this the stage would only say it refused. Empty
/// when the output has no such line.
fn linger_hint(output: &str, node: &str) -> String {
    // Only for "lingering is off": "lingering is on but user@N.service is not running" is
    // not cured by enabling lingering.
    if output.contains("FAIL  node-daemon linger: lingering is off") {
        format!("\nLingering is off for `{node}`, so its user manager and rootless daemon stop with its last session. `node-daemon prepare` does not change a daemon that is there. As root run `loginctl enable-linger {node}` (it changes the logind state of that account only), then run the flow again.")
    } else {
        String::new()
    }
}

fn with_linger_hint(mut f: Failure, node: &str) -> Failure {
    let hint = linger_hint(&f.output, node);
    f.output.push_str(&hint);
    f
}

/// S3's confirmation: the script's own dry run says what it would do on this
/// host, and the node account's name is typed when it would change lingering.
fn confirm_node_daemon(env: &mut Env<'_, '_>) -> Result<bool, DeployError> {
    let node = env.inst.node_user.clone();
    // The script's own dry run says what it would do on this host, and
    // refuses (exit 1) a daemon that is there and not as it should be.
    let dry = env
        .exec
        .run(&node_daemon_command(
            env,
            "prepare",
            &["--dry-run"],
            Effect::Reads,
        ))
        .map_err(|e| {
            DeployError::failed(format!(
                "the dry run of node-daemon prepare could not start: {e}"
            ))
        })?;
    if !dry.success() {
        // The refusal's reason is in the lines before the last one, which only
        // says that nothing was changed: show it all, escaped.
        env.ui
            .external(4, &format!("{}\n{}", dry.stdout, dry.stderr))?;
        let reason = dry
            .stdout
            .lines()
            .find(|l| l.contains("REFUSED"))
            .or_else(|| dry.stdout.lines().find(|l| l.starts_with("FAIL")))
            .map_or_else(
                || last_line(&format!("{}\n{}", dry.stdout, dry.stderr)),
                last_line,
            );
        let hint = linger_hint(&dry.stdout, &node);
        return Err(DeployError::failed(format!(
            "the dry run of node-daemon prepare failed (exit {}): {reason}{hint}",
            dry.code
        )));
    }
    // Lingering changes the account's logind state (it keeps a user manager
    // running for an account that never logs in), so it is typed, like an
    // account change.
    let changes: Vec<&str> = dry
        .stdout
        .lines()
        .filter(|l| changes_an_account(l))
        .map(str::trim)
        .collect();
    if changes.is_empty() {
        return Ok(true);
    }
    env.ui.line(&format!("`node-daemon prepare` would change the logind state of the node account `{node}` (the account itself is not modified):"))?;
    env.ui.external(4, &changes.join("\n"))?;
    env.ui.line("  Lingering keeps this account's user manager and its /run/user directory running with no login, which is what a rootless daemon needs. It does not give the account a shell: the account stays nologin.")?;
    env.ui.typed(
        &format!("Type the account name `{node}` to allow that:"),
        &node,
    )
}

/// Fetches each pending download into the flow's own directory, checks its
/// digest there, and only then moves it to its destination.
fn download_all(env: &mut Env<'_, '_>) -> Result<(), Failure> {
    let todo = downloads(env);
    if let Some(first) = todo.first() {
        let staging = first.staging.clone();
        if !env.facts.exists_in_any_form(std::path::Path::new(&staging)) {
            run_ok(
                env,
                &Command::changing("mkdir", &["-m", "0700", "--", &staging]),
            )?;
        }
        if let Some(why) = env
            .facts
            .untrusted_component(std::path::Path::new(&staging))
        {
            return Err(Failure {
                what: format!("the staging directory {staging}"),
                output: format!("{why}; nothing was downloaded"),
            });
        }
    }
    for d in todo {
        if let Err(err) = d.require_safe_destination(env.facts) {
            return Err(Failure {
                what: d.dest,
                output: err.message().to_owned(),
            });
        }
        if env.facts.exists_in_any_form(std::path::Path::new(&d.dest)) {
            return Err(Failure { what: d.dest, output: "something already exists at the destination (a file with another digest, a directory or a link); the flow does not overwrite or follow it. Move it aside and run again".into() });
        }
        run_ok(env, &d.fetch())?;
        let got = env
            .facts
            .file_sha256(std::path::Path::new(&d.part))
            .ok()
            .flatten();
        if got.as_deref() != Some(d.sha.as_str()) {
            let removed = run(env, &Command::changing("rm", &["-f", "--", &d.part]));
            let kept = match removed {
                    Ok(out) if out.success() => "the download was deleted and nothing was kept".to_owned(),
                    Ok(out) => format!("the download could NOT be deleted (rm exit {}); remove it yourself: rm -f -- {}", out.code, d.part),
                    Err(err) => format!("the download could NOT be deleted ({}); remove it yourself: rm -f -- {}", err.output, d.part),
                };
            return Err(Failure {
                what: format!("digest of {}", d.url),
                output: format!(
                    "expected {}\n     got {}\n{kept}",
                    d.sha,
                    got.unwrap_or_else(|| "nothing".into())
                ),
            });
        }
        run_ok(
            env,
            &Command::changing("mv", &["-T", "--", &d.part, &d.dest]),
        )?;
    }
    // The digest says the bytes are the publisher's; it does not say
    // they are for this host's architecture.
    let bad: Vec<_> = preflight::artifact_findings_for(
        env.facts,
        env.opts.extras.as_ref(),
        env.opts.slirp.as_ref(),
    )
    .into_iter()
    .filter(|f| f.severity == Severity::Fail)
    .collect();
    match bad.first() {
        Some(f) => Err(Failure {
            what: format!("the downloaded file ({})", f.id),
            output: f.found.clone(),
        }),
        None => Ok(()),
    }
}

/// The inputs stage's check: the recorded public values belong to this
/// instance and match what was given now.
fn check_inputs(env: &mut Env<'_, '_>) -> Result<Check, DeployError> {
    if let Some(recorded) = env.rec.input("instance") {
        if recorded != env.inst.name {
            return Err(DeployError::refused(format!(
                    "the state file in {} was written for the instance `{recorded}`, and this run is for `{}`. The recorded public key and recipient belong to the other instance and are not adopted. Use a state directory of its own for each instance, or move the state file aside",
                    env.inst.state_dir.display(),
                    env.inst.name
                )));
        }
    } else if env.rec.input("operator_did").is_some() {
        return Ok(Check::Pending(
            "the state file holds a key but not the instance it was for, so it is not adopted"
                .into(),
        ));
    }
    let given = |opt: &Option<String>, key: &str, f: &dyn Fn(&str) -> Option<String>| -> bool {
        match (opt, env.rec.input(key)) {
            (_, None) => false,
            (Some(v), Some(rec)) => f(v).as_deref() == Some(rec),
            (None, Some(_)) => true,
        }
    };
    let key_ok = given(&env.opts.operator, "operator_did", &|v| {
        OperatorKey::parse(v).ok().map(|k| k.did())
    });
    let age_ok = given(&env.opts.age_recipient, "age_recipient", &|v| {
        AgeRecipient::parse(v).ok().map(|a| a.as_str().to_owned())
    });
    if key_ok && age_ok {
        if let (Some(did), Some(age)) = (
            env.rec.input("operator_did"),
            env.rec.input("age_recipient"),
        ) {
            let npub = OperatorKey::parse(did).map_or_else(|_| "?".to_owned(), |k| k.npub());
            env.ui.line(&format!("  recorded operator DID:  {did}"))?;
            env.ui.line(&format!("  recorded operator npub: {npub}"))?;
            env.ui.line(&format!("  recorded age recipient: {age}"))?;
        }
        Ok(Check::Done)
    } else {
        Ok(Check::Pending("the operator key and age recipient are not recorded, or differ from the ones given now".into()))
    }
}

/// `true` for a line of `prepare --dry-run` that creates or changes an
/// account or its logind state.
fn changes_an_account(line: &str) -> bool {
    let line = line.trim();
    [
        "would run: useradd",
        "would run: usermod",
        "would run: loginctl enable-linger",
    ]
    .iter()
    .any(|p| line.starts_with(p))
}

fn warning_ids(facts: &dyn Facts, name: &str) -> String {
    account_warnings(facts, name)
        .iter()
        .map(|f| f.id)
        .collect::<Vec<_>>()
        .join(",")
}

fn create_account(name: &str) -> Command {
    // No `-p`: an account made without a password has a locked password. No
    // home `.ssh`, so no authorized_keys. The shell cannot log in. No `-r`: a
    // system account gets no subordinate ID ranges, which `prepare` (item 3)
    // needs for the node account and never adds.
    Command::changing("useradd", &["-U", "-m", "-s", "/usr/sbin/nologin", name])
}

struct Download {
    url: String,
    sha: String,
    dest: String,
    /// The directory the flow owns, under the state directory, where the
    /// file is fetched and its digest checked before it is moved.
    staging: String,
    /// The file in the staging directory.
    part: String,
}

impl Download {
    /// Every directory above the destination must be root-owned and closed to
    /// group and others, and not a link: the move runs as root, and anyone who
    /// could swap a directory for a link could redirect it.
    fn require_safe_destination(&self, facts: &dyn Facts) -> Result<(), DeployError> {
        let dir = std::path::Path::new(&self.dest)
            .parent()
            .unwrap_or_else(|| std::path::Path::new("/"));
        match facts.untrusted_component(dir) {
            None => Ok(()),
            Some(why) => Err(DeployError::refused(format!(
                "the flow will not move a download into {}, because {why}. Use a destination in a directory root owns, such as /var/lib/stratum-deploy-downloads (sudo install -d -m 0700 -o root -g root), or fix that directory",
                dir.display()
            ))),
        }
    }

    fn fetch(&self) -> Command {
        // `-q` first: without it curl reads root's own ~/.curlrc.
        Command::changing(
            "curl",
            &[
                "-q",
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--tlsv1.2",
                "--max-filesize",
                "2147483648",
                "--output",
                &self.part,
                "--",
                &self.url,
            ],
        )
    }
}

fn downloads(env: &Env<'_, '_>) -> Vec<Download> {
    [
        (&env.opts.extras, &env.opts.extras_url),
        (&env.opts.slirp, &env.opts.slirp_url),
    ]
    .into_iter()
    .filter_map(|(art, url)| {
        let (art, url) = (art.as_ref()?, url.as_ref()?);
        let pending =
            env.facts.file_sha256(&art.path).ok().flatten().as_deref() != Some(art.sha256.as_str());
        let staging = env.inst.state_dir.join("downloads");
        let base = art.path.file_name().map_or_else(
            || "download".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        pending.then(|| Download {
            url: url.clone(),
            sha: art.sha256.clone(),
            dest: art.path.to_string_lossy().into_owned(),
            staging: staging.to_string_lossy().into_owned(),
            part: staging
                .join(format!("{base}.part"))
                .to_string_lossy()
                .into_owned(),
        })
    })
    .collect()
}

fn confirm_inputs(env: &mut Env<'_, '_>) -> Result<bool, DeployError> {
    env.ui.line("The operator seat cannot be moved to another key. If the key is lost, or the wrong key makes the claim, the remedy is a new node. Keep a copy of your key file under your own custody.")?;
    let given = match env.opts.operator.clone() {
        Some(v) => v,
        None => env
            .ui
            .text("Your public key (a did:nostr: DID or an npub1...):")?,
    };
    let key = OperatorKey::parse(&given)?;
    env.ui.line(&format!("Operator DID:  {}", key.did()))?;
    env.ui.line(&format!("Operator npub: {}", key.npub()))?;
    // Not `yes_no`: `--yes` never answers this. The seat cannot be moved later.
    if !env.ui.strict_yes_no("Is this your public key?")? {
        return Ok(false);
    }
    let given = match env.opts.age_recipient.clone() {
        Some(v) => v,
        None => env.ui.text("Your public age recipient (age1...):")?,
    };
    let age = AgeRecipient::parse(&given)?;
    env.ui
        .line(&format!("Backup recipient: {}", age.as_str()))?;
    if !env.ui.strict_yes_no("Is this your public age recipient?")? {
        return Ok(false);
    }
    env.rec.set_input("instance", &env.inst.name);
    env.rec.set_input("operator_did", &key.did());
    env.rec.set_input("age_recipient", age.as_str());
    Ok(true)
}

/// Checks that an artifact's digest argument is well formed.
///
/// # Errors
/// A refusal when it is not 64 lower-case hex digits.
pub fn check_digest(text: &str) -> Result<String, DeployError> {
    if valid_sha256(text) {
        Ok(text.to_owned())
    } else {
        Err(DeployError::refused(
            "a SHA-256 must be 64 lower-case hexadecimal digits",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{linger_hint, node_daemon_ok, owned_items_ok};

    #[test]
    fn the_enable_linger_hint_is_only_for_lingering_that_is_off() {
        let off = "FAIL  node-daemon linger: lingering is off for stratum-node: the daemon stops\n";
        assert!(linger_hint(off, "stratum-node").contains("loginctl enable-linger stratum-node"));
        let not_running =
            "FAIL  node-daemon linger: lingering is on but user@901.service is not running\n";
        assert_eq!(linger_hint(not_running, "stratum-node"), "");
        assert_eq!(linger_hint("PASS  node-daemon linger: ok\n", "n"), "");
    }

    fn nd(lines: &[(&str, &str)]) -> String {
        use std::fmt::Write as _;
        let mut text = String::new();
        for (v, i) in lines {
            let _ = writeln!(text, "{v}  node-daemon {i}: detail");
        }
        text
    }

    #[test]
    fn the_node_daemon_verdict_needs_every_item_to_pass_and_the_exit_status_to_agree() {
        let all = [
            ("PASS", "linger"),
            ("PASS", "cgroups"),
            ("PASS", "files"),
            ("PASS", "daemon"),
        ];
        assert_eq!(node_daemon_ok(0, &nd(&all)), Ok(()));
        // A WARN line (files that differ on a daemon someone else made) is not a failure.
        let mut warned = nd(&all);
        warned.push_str("WARN  node-daemon files: differs\n");
        assert_eq!(node_daemon_ok(0, &warned), Ok(()));
        // A FAIL line is named, whatever the exit status says.
        let failing = nd(&[("PASS", "linger"), ("FAIL", "daemon")]);
        assert_eq!(
            node_daemon_ok(1, &failing),
            Err("FAIL  node-daemon daemon: detail".to_owned())
        );
        assert!(node_daemon_ok(0, &failing).is_err());
        // A missing item is not a pass: four lines are not four items.
        let two_files = nd(&[
            ("PASS", "linger"),
            ("PASS", "cgroups"),
            ("PASS", "files"),
            ("PASS", "files"),
        ]);
        assert!(node_daemon_ok(0, &two_files)
            .unwrap_err()
            .contains("daemon"));
        // A name the flow does not know does not stand in for one it does.
        let other = nd(&[
            ("PASS", "linger"),
            ("PASS", "cgroups"),
            ("PASS", "files"),
            ("PASS", "tenant-daemon"),
        ]);
        assert!(node_daemon_ok(0, &other).is_err());
        // Exit 1 with nothing failing, and any other status, are errors and not verdicts.
        assert!(node_daemon_ok(1, &nd(&all)).is_err());
        for code in [2, 127, -1] {
            assert!(node_daemon_ok(code, &nd(&all))
                .unwrap_err()
                .contains("error"));
        }
        assert!(node_daemon_ok(0, "").is_err());
    }

    fn lines(items: &[(&str, u8)]) -> String {
        items
            .iter()
            .map(|(v, n)| [v, "  item ", &n.to_string(), " x: detail\n"].concat())
            .collect()
    }

    fn all_pass() -> [(&'static str, u8); 7] {
        [
            ("PASS", 0),
            ("PASS", 1),
            ("PASS", 2),
            ("PASS", 3),
            ("PASS", 4),
            ("PASS", 5),
            ("PASS", 6),
        ]
    }

    #[test]
    fn items_prepare_does_not_own_are_ignored() {
        let mut text = lines(&all_pass());
        text.push_str("FAIL  item 7 workspace slots: none\nFAIL  item 9 member directories: x\nFAIL  item 10 relay: x\nINFO  item 8 bridge: y\n");
        assert_eq!(owned_items_ok(1, &text), Ok(()));
        assert_eq!(owned_items_ok(0, &lines(&all_pass())), Ok(()));
    }

    #[test]
    fn a_failing_owned_item_is_named() {
        let text = lines(&[("PASS", 1), ("FAIL", 5)]);
        assert_eq!(
            owned_items_ok(1, &text),
            Err("FAIL  item 5 x: detail".to_owned())
        );
    }

    #[test]
    fn every_owned_item_needs_its_own_pass_line_not_just_six_lines() {
        // Item 5 prints twice in the real check; six lines must not stand for six items.
        let mut items = all_pass().to_vec();
        items.retain(|(_, n)| *n != 3);
        items.push(("PASS", 5));
        let why = owned_items_ok(0, &lines(&items)).unwrap_err();
        assert!(why.contains("item(s) 3"), "{why}");
    }

    #[test]
    fn an_exit_status_other_than_0_or_1_is_an_error_not_a_verdict() {
        let text = lines(&all_pass());
        for code in [2, 127, -1] {
            assert!(owned_items_ok(code, &text).unwrap_err().contains("error"));
        }
    }

    #[test]
    fn output_with_no_items_is_not_a_pass() {
        assert!(owned_items_ok(1, "").is_err());
        assert!(owned_items_ok(1, "stratum-host.sh: option --slots needs a value\n").is_err());
    }
}
