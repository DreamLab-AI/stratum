//! The stage runner: root and container refusal, preflight, then each stage
//! in order. It checks every stage on every run, records outcomes, and ends
//! after the last implemented stage, saying plainly what is not built.

use crate::error::DeployError;
use crate::exec::{CheckedScript, Command, Executor};
use crate::facts::{Facts, MountSuid};
use crate::instance::Instance;
use crate::names::{AgeRecipient, OperatorKey};
use crate::preflight::{self, ImageSource, Profile, Severity};
use crate::stages::{stages_for, Check, Env, Options, Stage, NOT_BUILT};
use crate::state::{Record, Status, Store};
use crate::ui::Ui;

/// Refuses to run without root or inside a container.
///
/// # Errors
/// A refusal naming the reason.
pub fn guard(facts: &dyn Facts) -> Result<(), DeployError> {
    if facts.in_container() {
        return Err(DeployError::refused(
            "stratum-deploy refuses to run inside a container: it prepares the host itself (accounts, systemd user services, cgroups), and a container is not the host. Run it on the host.",
        ));
    }
    if facts.euid() != 0 {
        return Err(DeployError::refused(
            "stratum-deploy must run as root (for example with sudo): it creates accounts, reads the shadow file and runs the host preparation script, which write under /etc, /var and /run.",
        ));
    }
    Ok(())
}

/// Runs the flow.
///
/// # Errors
/// The error carries the exit status: 1 for a failed check or command, 2 for
/// a refusal, 3 when the flow stopped for want of an answer.
pub fn run(
    facts: &dyn Facts,
    exec: &mut dyn Executor,
    ui: &mut Ui<'_>,
    store: &Store,
    opts: &Options,
    inst: &Instance,
) -> Result<(), DeployError> {
    // Refuse a secret-shaped input given as an option before anything runs.
    if let Some(v) = &opts.operator {
        OperatorKey::parse(v)?;
    }
    if let Some(v) = &opts.age_recipient {
        AgeRecipient::parse(v)?;
    }
    ui.line(&format!(
        "stratum-deploy: instance {} (state directory {})",
        inst.name,
        inst.state_dir.display()
    ))?;
    if opts.dry_run {
        ui.line("DRY RUN: every check runs and every command is shown; nothing is changed, the state file included.")?;
    }
    // Before anything is executed: root runs the release's script, so the script
    // and every directory above it must be safe from everyone else. Then the
    // script validates the instance files, before preflight uses a value from them.
    let _checked = verify_release(facts, inst)?;
    verify_instance_files(exec, ui, inst)?;
    report_preflight(facts, ui, opts, inst)?;
    if opts.preflight_only {
        return Ok(());
    }
    match opts.images {
        ImageSource::Build => {}
        ImageSource::Pull => return refuse_pull(ui),
        ImageSource::Archive => return check_archives(facts, ui, opts),
    }
    // One run at a time on a state directory; a dry run writes nothing and takes no lock.
    let _lock = if opts.dry_run {
        None
    } else {
        Some(store.lock()?)
    };
    let mut rec = store.load()?;
    for stage in stages_for(opts.profile).iter().copied() {
        run_stage(stage, facts, exec, ui, store, opts, inst, &mut rec)?;
    }
    ui.line("")?;
    ui.line("Every stage built so far is done. Not built yet, so not done: ")?;
    if opts.profile == Profile::PodsOnly {
        ui.line("  (the pods-only profile skips host preparation on purpose: it has no tenant account, no tenant daemon and no bridge directories)")?;
    }
    ui.block(2, NOT_BUILT)?;
    Ok(())
}

/// Checks everything root will run or write on the strength of the instance
/// file: the release's two scripts and every directory above them, and the
/// state directory and its ancestors. The returned proof is what the real
/// executor needs before it will run `stratum-instance`.
///
/// # Errors
/// A refusal naming the component that cannot be trusted, with commands.
pub fn verify_release(facts: &dyn Facts, inst: &Instance) -> Result<CheckedScript, DeployError> {
    if let Some(why) = facts.untrusted_component(&inst.state_dir) {
        return Err(DeployError::refused(format!(
            "the state directory {} is where root writes the record, so every part of its path must be owned by root, closed to group and others, and free of links, and {why}. Nothing was written. Fix it, for example: sudo chown root:root <that path>; sudo chmod go-w <that path>",
            inst.state_dir.display()
        )));
    }
    match facts.mount_suid(&inst.release_dir) {
        MountSuid::Suid => {}
        MountSuid::NoSuid => {
            return Err(DeployError::refused(format!(
                "the release directory {} is on a file system mounted nosuid (removable media and FUSE mounts are), where the owner and mode the system reports cannot be believed. Nothing was run. Install the release tree on the host's own root-owned file system, for example under /opt/stratum",
                inst.release_dir.display()
            )));
        }
        MountSuid::Unknown => {
            return Err(DeployError::refused(format!(
                "cannot tell how the file system holding the release directory {} is mounted, so its owner and mode cannot be believed. Nothing was run. Check that the path exists and can be read, or install the release tree on the host's own root-owned file system, for example under /opt/stratum",
                inst.release_dir.display()
            )));
        }
    }
    for name in ["stratum-instance", "stratum-host.sh"] {
        let path = inst.release_dir.join("deploy/host").join(name);
        if let Some(why) = facts.untrusted_component(&path) {
            return Err(DeployError::refused(format!(
                "root would run {}, so every part of its path must be owned by root, closed to group and others, and free of links, and {why}. Nothing was run. Install the release tree under a root-owned directory and point STRATUM_RELEASE_DIR in {}/{}.env at it, for example: sudo install -d -m 0755 -o root -g root /opt/stratum; sudo cp -a <your clone> /opt/stratum/release; sudo chown -R root:root /opt/stratum/release. A clone made as an ordinary user, as the quick start does, is refused by this flow for that reason: it is meant to run the scripts as root from a tree only root can change",
                path.display(),
                inst.dir.display(),
                inst.name
            )));
        }
    }
    Ok(CheckedScript::new(inst.wrapper()))
}

fn verify_instance_files(
    exec: &mut dyn Executor,
    ui: &mut Ui<'_>,
    inst: &Instance,
) -> Result<(), DeployError> {
    let check = Command::reading(&inst.wrapper(), &["check"])
        .with_env("STRATUM_INSTANCE_DIR", &inst.dir.to_string_lossy());
    let out = exec
        .run(&check)
        .map_err(|e| DeployError::failed(format!("{} could not run: {e}", check.display())))?;
    if out.success() {
        return Ok(());
    }
    ui.line(&format!(
        "stratum-instance check refused the instance files (exit {}); its output, last lines:",
        out.code
    ))?;
    ui.external(4, &format!("{}\n{}", out.stdout, out.stderr))?;
    Err(DeployError::failed(
        "the instance files are refused; nothing was changed. Fix the instance file, then run the flow again",
    ))
}

fn report_preflight(
    facts: &dyn Facts,
    ui: &mut Ui<'_>,
    opts: &Options,
    inst: &Instance,
) -> Result<(), DeployError> {
    let input = preflight::Input {
        profile: opts.profile,
        images: opts.images,
        node_port: inst.node_port,
        gate_port: inst.gate_port,
        release_dir: &inst.release_dir,
        node_overrides: &inst.node_overrides,
        state_dir: &inst.state_dir,
        node_user: &inst.node_user,
        tenant_user: &inst.tenant_user,
        tenant_home: inst.tenant_home.as_deref(),
        extras: opts.extras.as_ref(),
        slirp: opts.slirp.as_ref(),
        extras_download: opts.extras_url.is_some(),
        slirp_download: opts.slirp_url.is_some(),
    };
    let findings = preflight::run(facts, &input);
    ui.line("S0 preflight (read-only):")?;
    for f in &findings {
        let tag = if f.severity == Severity::Fail {
            "FAIL"
        } else {
            "WARN"
        };
        ui.line(&format!("  {tag} {}: {}", f.id, f.found))?;
        ui.line(&format!("       why: {}", f.why))?;
        for r in &f.remedy {
            ui.line(&format!("       remedy: {r}"))?;
        }
    }
    let failed = findings
        .iter()
        .filter(|f| f.severity == Severity::Fail)
        .count();
    if failed > 0 {
        ui.line(&format!(
            "Preflight found {failed} failure(s). Fix them and run again; nothing was changed."
        ))?;
        return Err(DeployError::failed("preflight failed"));
    }
    ui.line(if findings.is_empty() {
        "  all checks passed"
    } else {
        "  no failures (warnings are dealt with by the stage that names them)"
    })?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "one runner step needs the whole environment; a wrapper struct would only rename these"
)]
fn run_stage(
    stage: Stage,
    facts: &dyn Facts,
    exec: &mut dyn Executor,
    ui: &mut Ui<'_>,
    store: &Store,
    opts: &Options,
    inst: &Instance,
    rec: &mut Record,
) -> Result<(), DeployError> {
    let mut env = Env {
        facts,
        exec,
        ui,
        inst,
        opts,
        rec,
        store,
    };
    ui_line(&mut env, &format!("\n{}", stage.title()))?;
    let recorded = env.rec.stage(stage.id());
    match stage.check(&mut env)? {
        Check::Done => {
            ui_line(&mut env, "  already done")?;
            if recorded != Some(Status::Done) && !opts.dry_run {
                env.rec
                    .set_stage(stage.id(), Status::Done, facts.now_unix());
                store.save(env.rec)?;
            }
            return Ok(());
        }
        Check::Unknown(reason) => {
            ui_line(&mut env, &format!("  cannot be checked: {reason}"))?;
            show_plan(stage, &mut env)?;
            if opts.dry_run {
                return Ok(());
            }
        }
        Check::Pending(reason) => {
            if recorded == Some(Status::Done) {
                ui_line(
                    &mut env,
                    &format!("  DRIFT: recorded as done, but now: {reason}"),
                )?;
            } else {
                ui_line(&mut env, &format!("  to do: {reason}"))?;
            }
            show_plan(stage, &mut env)?;
            if opts.dry_run {
                return Ok(());
            }
            if recorded == Some(Status::Done)
                && !env.ui.strict_yes_no(
                    "The host has drifted from what was recorded. Do this stage again?",
                )?
            {
                return Err(DeployError::stopped(
                    "stopped at your answer; nothing further was done",
                ));
            }
        }
    }
    if !env.ui.yes_no("Run these commands?")? {
        return Err(DeployError::stopped(
            "stopped at your answer; nothing further was done",
        ));
    }
    if !stage.confirm(&mut env)? {
        return Err(DeployError::stopped(
            "not confirmed; this stage changed nothing and the flow stopped",
        ));
    }
    match stage.execute(&mut env) {
        Ok(()) => {
            env.rec
                .set_stage(stage.id(), Status::Done, facts.now_unix());
            store.save(env.rec)?;
            ui_line(&mut env, "  done")
        }
        Err(failure) => {
            env.rec
                .set_stage(stage.id(), Status::Failed, facts.now_unix());
            store.save(env.rec)?;
            report_failure(&mut env, stage, &failure.what, &failure.output)
        }
    }
}

fn ui_line(env: &mut Env<'_, '_>, text: &str) -> Result<(), DeployError> {
    env.ui.line(text)
}

fn show_plan(stage: Stage, env: &mut Env<'_, '_>) -> Result<(), DeployError> {
    env.ui.block(2, "what and why:")?;
    env.ui.block(4, stage.what())?;
    env.ui.block(2, "commands:")?;
    for line in stage.preview(env) {
        env.ui.line(&format!("    {line}"))?;
    }
    Ok(())
}

fn report_failure(
    env: &mut Env<'_, '_>,
    stage: Stage,
    what: &str,
    output: &str,
) -> Result<(), DeployError> {
    ui_line(env, &format!("  FAILED: {what}"))?;
    env.ui.external(4, output)?;
    ui_line(env, &format!("  Remedy: {}", remedy(stage)))?;
    let undo = Command::changing(
        &env.inst.wrapper(),
        &[&env.inst.name, "host", "undo", "--dry-run"],
    )
    .with_env("STRATUM_INSTANCE_DIR", &env.inst.dir.to_string_lossy());
    ui_line(env, "  To reverse what earlier stages created, read the plan first, then run it without --dry-run:")?;
    ui_line(env, &format!("    {}", undo.display()))?;
    if let Some(account) = env.rec.input("created_node_account") {
        ui_line(env, &format!("  `undo` does not cover the node account `{account}`, which this flow created, and the flow never deletes an account. To remove it yourself: userdel -r {account}"))?;
    }
    Err(DeployError::failed(format!(
        "stage {} failed; nothing further was done",
        stage.id()
    )))
}

fn remedy(stage: Stage) -> &'static str {
    match stage {
        Stage::Inputs => "fix the instance file or the value named above, then run the flow again",
        Stage::Accounts => "read the error above (for example the account name is taken by a different kind of entry, or the new account has no subordinate ID ranges and the commands to add them are shown), fix it by hand and run the flow again",
        Stage::Download => "check the URL and the digest against the publisher's page, then run the flow again",
        Stage::HostPrepare => "read the item the script stopped at (deploy/host/README.md explains each), fix it, and run the flow again: it resumes at this stage",
        Stage::Images => "read the build's output above. A refusal at the daemon's socket means the node account has no running rootless Docker daemon, which this flow does not make yet (deploy/host/README.md), or that STRATUM_NODE_DOCKER_SOCKET or STRATUM_TENANT_DOCKER_SOCKET in the instance file names a socket that is not the account's (the example file's value is for another user ID); a resolved image set that is not the profile's means the instance file's STRATUM_NODE_OVERRIDES and the profile disagree. Then run the flow again: a cached rebuild is quick",
    }
}

/// `--images pull`: refused before anything is fetched. No image is
/// published (decision D1), the Compose files name images by an unqualified
/// tag, and `docker compose pull` on such a name would ask the default public
/// registry for a name Stratum does not own.
fn refuse_pull(ui: &mut Ui<'_>) -> Result<(), DeployError> {
    ui.line("--images pull is refused. No Stratum image is published anywhere (decision D1), and the release carries no list of image digests to pull by. The Compose files name images by an unqualified tag (for example stratum-node:<version>), so a pull would ask the default public registry for a name Stratum does not own. Nothing was fetched and nothing was changed.")?;
    ui.line(
        "Build the images on this host (--images build, the default), or on a larger machine.",
    )?;
    Err(DeployError::refused(
        "pulled images do not exist yet; use --images build",
    ))
}

/// `--images archive`: each archive's SHA-256 is checked against the digest
/// given with it, and then the flow stops. Loading an archive into the node
/// account's daemon needs an entry in `stratum-host.sh` that does not exist,
/// and the flow runs no `docker` of its own.
fn check_archives(facts: &dyn Facts, ui: &mut Ui<'_>, opts: &Options) -> Result<(), DeployError> {
    if opts.archives.is_empty() {
        return Err(DeployError::refused(
            "--images archive needs at least one --image-archive FILE with its --image-archive-sha256",
        ));
    }
    ui.line("Image archives (checked by SHA-256 against the digest you gave; the release publishes no list to compare with):")?;
    crate::images::verify_archives(facts, &opts.archives)?;
    for a in &opts.archives {
        ui.line(&format!("  {} matches {}", a.path.display(), a.sha256))?;
    }
    ui.line("Loading them is not built: no script entry loads images into the node account's rootless daemon, and this flow runs no docker of its own. Nothing was loaded and nothing was changed.")?;
    Err(DeployError::stopped(
        "image archives are verified but cannot be loaded by this flow yet",
    ))
}
