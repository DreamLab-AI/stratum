//! The stages built in this slice: what each one checks, shows and runs.
//!
//! A stage's check is read-only. Its action is shown as commands first and
//! runs only after the runner has the operator's answer. Stages wrap the
//! existing scripts; none reimplements what `stratum-host.sh` does.

use crate::error::DeployError;
use crate::exec::{Command, Executor, Outcome};
use crate::facts::Facts;
use crate::instance::Instance;
use crate::names::{valid_sha256, AgeRecipient, OperatorKey};
use crate::preflight::{self, account_warnings, Artifact, ImageSource, Profile, Severity};
use crate::state::Record;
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
    /// S4: `stratum-host.sh prepare`, through `stratum-instance`.
    HostPrepare,
}

/// Every implemented stage, in order.
pub const BUILT: [Stage; 4] = [
    Stage::Inputs,
    Stage::Accounts,
    Stage::Download,
    Stage::HostPrepare,
];

/// The stages of the design that are not built yet, named in the closing text.
pub const NOT_BUILT: &str = "S3 rootless Docker for the node account (needs a new host script item), S5 images, S6 node start, S7 work plane, S8 claim, S9 restart for the origin, S10 signer recipients, S11 and S12 on the operator's machine, S13 public name; the profiles and the pods-only overlay";

/// The items of `stratum-host.sh` that `prepare` owns: 0 (the node account it
/// reads), 1 to 6 and 8. `check` also evaluates item 7 (workspace slots, which
/// only `add-slots` makes), 9 and 10 whenever the instance file configures them,
/// so a passing `prepare` can still leave `check` exiting 1.
const PREPARE_ITEMS: [u8; 8] = [0, 1, 2, 3, 4, 5, 6, 8];

/// Reads the `PASS  item N …` and `FAIL  item N …` lines of `host check` and
/// says whether every item `prepare` owns passes.
///
/// # Errors
/// The first failing owned item's line, or a note that the output had none of
/// the items `prepare` owns (a script error rather than a check).
pub fn owned_items_ok(output: &str) -> Result<(), String> {
    let mut passed = 0_usize;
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
            "PASS" => passed += 1,
            _ => {}
        }
    }
    if passed >= 6 {
        Ok(())
    } else {
        Err("the check printed no PASS lines for the items that prepare owns".to_owned())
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
}

impl std::fmt::Debug for Env<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Env")
            .field("instance", &self.inst.name)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    Reads,
    Changes,
}

fn wrapper(env: &Env<'_, '_>, args: &[&str], effect: Effect) -> Command {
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

fn run(env: &mut Env<'_, '_>, cmd: &Command) -> Result<Outcome, Failure> {
    env.exec.run(cmd).map_err(|err| Failure {
        what: cmd.display(),
        output: err.to_string(),
    })
}

fn run_ok(env: &mut Env<'_, '_>, cmd: &Command) -> Result<Outcome, Failure> {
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
            Self::HostPrepare => "host_prepare",
        }
    }

    /// A short title.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::Inputs => "S1 inputs: the operator's public key and age recipient",
            Self::Accounts => "S2 accounts: the node daemon account",
            Self::Download => "Downloads: the rootless extras archive and slirp4netns",
            Self::HostPrepare => "S4 host preparation: stratum-host.sh prepare",
        }
    }

    /// What the stage does and why.
    #[must_use]
    pub fn what(self) -> &'static str {
        match self {
            Self::Inputs => "Checks the instance files with `stratum-instance check`, then takes your public key and your public age recipient. Both are public. A secret key (`nsec1...`, `AGE-SECRET-KEY-...`) is refused and not echoed. The claim, in a later stage, is made for that key, and the first backups are encrypted to that recipient. The operator seat cannot be moved to another key: a lost key, or a claim made with the wrong key, means a new node.",
            Self::Accounts => "Creates the node daemon account if it does not exist, with no login shell, a locked password and no authorized_keys, because until the node is claimed this account can read the bootstrap token. An account that already exists is never changed: it is checked, and any exposure is shown for you to acknowledge.",
            Self::Download => "Downloads the files you named with --rootless-extras-url or --slirp4netns-url, after showing each URL and the SHA-256 you gave and asking. A file whose digest differs is deleted and the stage stops.",
            Self::HostPrepare => "Runs `stratum-host.sh prepare` through `stratum-instance`: the tenant daemon account, subordinate ID ranges, lingering, the rootless daemon files, the bridge directories and the state directory. It creates only what is missing, and `undo` reverses what it records.",
        }
    }

    /// Runs the stage's read-only check.
    ///
    /// # Errors
    /// When the check itself cannot run.
    pub fn check(self, env: &mut Env<'_, '_>) -> Result<Check, DeployError> {
        match self {
            Self::Inputs => {
                let check = Command::reading(&env.inst.wrapper(), &["check"])
                    .with_env("STRATUM_INSTANCE_DIR", &env.inst.dir.to_string_lossy());
                let out = run(env, &check)
                    .map_err(|f| DeployError::failed(format!("{}: {}", f.what, f.output)))?;
                if !out.success() {
                    // Not a stage to run: the wrapper refuses these instance files, and
                    // every later command goes through it.
                    let all: Vec<&str> = out.stdout.lines().chain(out.stderr.lines()).collect();
                    let tail = all[all.len().saturating_sub(20)..].join("\n");
                    return Err(DeployError::failed(format!(
                        "stratum-instance check refused the instance files (exit {}); nothing was changed. Fix the instance file, then run the flow again:\n{tail}",
                        out.code
                    )));
                }
                let given =
                    |opt: &Option<String>, key: &str, f: &dyn Fn(&str) -> Option<String>| -> bool {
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
                Ok(if key_ok && age_ok {
                    Check::Done
                } else {
                    Check::Pending("the operator key and age recipient are not recorded, or differ from the ones given now".into())
                })
            }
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
            Self::HostPrepare => {
                let out = run(env, &host_command(env, "check", &[], Effect::Reads))
                    .map_err(|f| DeployError::failed(format!("{}: {}", f.what, f.output)))?;
                Ok(match owned_items_ok(&out.stdout) {
                    Ok(()) => Check::Done,
                    Err(why) => Check::Pending(format!("stratum-host.sh check: {why}")),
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
            Self::Download => downloads(env).iter().flat_map(|d| [d.fetch().display(), format!("(verify SHA-256 {}; on a mismatch delete {})", d.sha, d.part()), format!("mv -- {} {}", d.part(), d.dest)]).collect(),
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
                    env.ui.line(&format!("This creates the account `{name}`. The flow never modifies or deletes an account."))?;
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
                    d.require_private_dir(env.facts)?;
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
                        dry.stdout
                            .lines()
                            .chain(dry.stderr.lines())
                            .last()
                            .unwrap_or("")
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
                for line in changes {
                    env.ui.line(&format!("    {line}"))?;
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
                    env.rec.set_input("created_node_account", &name);
                } else {
                    let ids = warning_ids(env.facts, &name);
                    if !ids.is_empty() {
                        env.rec.set_input("ack_node_account", &ids);
                    }
                }
                Ok(())
            }
            Self::Download => {
                for d in downloads(env) {
                    if env
                        .facts
                        .file_sha256(std::path::Path::new(&d.dest))
                        .ok()
                        .flatten()
                        .is_some()
                    {
                        return Err(Failure { what: d.dest, output: "the destination exists with a different digest; the flow does not overwrite it. Move it aside and run again".into() });
                    }
                    run_ok(env, &d.fetch())?;
                    let got = env
                        .facts
                        .file_sha256(std::path::Path::new(&d.part()))
                        .ok()
                        .flatten();
                    if got.as_deref() != Some(d.sha.as_str()) {
                        let _removed = run(env, &Command::changing("rm", &["-f", "--", &d.part()]));
                        return Err(Failure {
                            what: format!("digest of {}", d.url),
                            output: format!("expected {}, got {}; the download was deleted and nothing was kept", d.sha, got.unwrap_or_else(|| "nothing".into())),
                        });
                    }
                    run_ok(env, &Command::changing("mv", &["--", &d.part(), &d.dest]))?;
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
            Self::HostPrepare => {
                let dry = run_ok(
                    env,
                    &host_command(env, "prepare", &["--dry-run"], Effect::Reads),
                )?;
                env.ui.block(4, &dry.stdout).map_err(|e| Failure {
                    what: "output".into(),
                    output: e.to_string(),
                })?;
                let done = run_ok(env, &host_command(env, "prepare", &[], Effect::Changes))?;
                env.ui.block(4, &done.stdout).map_err(|e| Failure {
                    what: "output".into(),
                    output: e.to_string(),
                })?;
                let after = run(env, &host_command(env, "check", &[], Effect::Reads))?;
                owned_items_ok(&after.stdout).map_err(|why| Failure {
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
    // home `.ssh`, so no authorized_keys. The shell cannot log in.
    Command::changing(
        "useradd",
        &["-r", "-U", "-m", "-s", "/usr/sbin/nologin", name],
    )
}

struct Download {
    url: String,
    sha: String,
    dest: String,
}

impl Download {
    /// The destination's directory must be root-owned and closed to group and
    /// others: `curl` runs as root and writes `<dest>.part`, so anyone who could
    /// plant a link there could redirect the write.
    fn require_private_dir(&self, facts: &dyn Facts) -> Result<(), DeployError> {
        let dir = std::path::Path::new(&self.dest)
            .parent()
            .unwrap_or_else(|| std::path::Path::new("/"));
        if facts.dir_private(dir) {
            Ok(())
        } else {
            Err(DeployError::refused(format!(
                "the directory {} is not a real directory owned by root and closed to group and others, so the flow will not download into it as root. Use a destination in a directory such as /var/lib/stratum-deploy-downloads (mkdir -m 0700), or fix the directory",
                dir.display()
            )))
        }
    }

    fn part(&self) -> String {
        format!("{}.part", self.dest)
    }

    fn fetch(&self) -> Command {
        Command::changing(
            "curl",
            &[
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--proto",
                "=https",
                "--tlsv1.2",
                "--max-filesize",
                "2147483648",
                "--output",
                &self.part(),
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
        pending.then(|| Download {
            url: url.clone(),
            sha: art.sha256.clone(),
            dest: art.path.to_string_lossy().into_owned(),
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
    if !env.ui.yes_no("Is this your public key?")? {
        return Ok(false);
    }
    let given = match env.opts.age_recipient.clone() {
        Some(v) => v,
        None => env.ui.text("Your public age recipient (age1...):")?,
    };
    let age = AgeRecipient::parse(&given)?;
    env.ui
        .line(&format!("Backup recipient: {}", age.as_str()))?;
    if !env.ui.yes_no("Is this your public age recipient?")? {
        return Ok(false);
    }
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
    use super::owned_items_ok;

    fn lines(items: &[(&str, u8)]) -> String {
        items
            .iter()
            .map(|(v, n)| [v, "  item ", &n.to_string(), " x: detail\n"].concat())
            .collect()
    }

    #[test]
    fn items_prepare_does_not_own_are_ignored() {
        let all_pass = [
            ("PASS", 0),
            ("PASS", 1),
            ("PASS", 2),
            ("PASS", 3),
            ("PASS", 4),
            ("PASS", 5),
            ("PASS", 6),
        ];
        let mut text = lines(&all_pass);
        text.push_str("FAIL  item 7 workspace slots: none\nFAIL  item 9 member directories: x\nFAIL  item 10 relay: x\n");
        assert_eq!(owned_items_ok(&text), Ok(()));
    }

    #[test]
    fn a_failing_owned_item_is_named() {
        let text = lines(&[("PASS", 1), ("FAIL", 5)]);
        assert_eq!(
            owned_items_ok(&text),
            Err("FAIL  item 5 x: detail".to_owned())
        );
    }

    #[test]
    fn output_with_no_items_is_not_a_pass() {
        assert!(owned_items_ok("").is_err());
        assert!(owned_items_ok("stratum-host.sh: option --slots needs a value\n").is_err());
    }
}
