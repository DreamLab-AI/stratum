//! Shared set-up: a fake host whose state directory is a temporary directory.

#![allow(dead_code, reason = "each test binary uses part of this shared set-up")]

#[cfg(test)]
pub(crate) mod claim_rig;

use std::path::{Path, PathBuf};

use stratum_deploy::error::DeployError;
use stratum_deploy::instance::Instance;
use stratum_deploy::preflight::{Artifact, ImageSource, Profile};
use stratum_deploy::runner;
use stratum_deploy::stages::Options;
use stratum_deploy::state::Store;
use stratum_deploy::testing::{instance_text_in, FakeHost, ScriptedPrompter};
use stratum_deploy::ui::Ui;

pub(crate) const DID: &str =
    "did:nostr:0000000000000000000000000000000000000000000000000000000000000001";

pub(crate) fn recipient() -> String {
    format!("age1{}", "q".repeat(58))
}

pub(crate) fn me() -> u32 {
    rustix::process::geteuid().as_raw()
}

pub(crate) fn options() -> Options {
    Options {
        instance: "forum".into(),
        instance_dir: PathBuf::from("/etc/stratum/instances"),
        profile: Profile::Full,
        images: ImageSource::Build,
        extras: Some(Artifact {
            path: "/srv/in/docker-rootless-extras-29.9.2.tgz".into(),
            sha256: "aa".repeat(32),
        }),
        slirp: Some(Artifact {
            path: "/srv/in/slirp4netns".into(),
            sha256: "bb".repeat(32),
        }),
        extras_url: None,
        slirp_url: None,
        operator: Some(DID.into()),
        age_recipient: Some(recipient()),
        archives: Vec::new(),
        dry_run: false,
        preflight_only: false,
    }
}

/// A healthy fake host whose instance file names `root/state` and `root/release`.
pub(crate) fn host(root: &Path) -> FakeHost {
    let host = FakeHost::healthy();
    let text = instance_text_in(
        &root.join("state").to_string_lossy(),
        &root.join("release").to_string_lossy(),
    );
    host.with(|w| {
        w.texts
            .insert("/etc/stratum/instances/forum.env".into(), text);
    });
    host
}

pub(crate) struct Run {
    pub(crate) result: Result<(), DeployError>,
    pub(crate) out: String,
}

/// Flows run one at a time. A flow holds a `flock` on its state directory's
/// lock file, and a test that starts real processes forks the whole test
/// process: until the child execs, it holds a copy of every open descriptor,
/// including another test's lock, so that test's next run could find the lock
/// still held. Taking this mutex around every flow keeps the two apart.
///
/// Any future test that spawns a real process (a `std::process::Command`, the
/// real executor, a shell) must take this mutex too, for as long as another
/// flow in the same binary could be holding or taking the lock; a test that
/// forks without it brings the race back.
pub(crate) static ONE_FLOW_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn one_flow_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    ONE_FLOW_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Assume {
    Nothing,
    Yes,
}

fn go(host: &FakeHost, opts: &Options, mut prompter: ScriptedPrompter, assume: Assume) -> Run {
    let _serial = one_flow_at_a_time();
    let inst =
        Instance::load(host, &opts.instance_dir, &opts.instance).expect("the instance file loads");
    let store = Store::new(&inst.state_dir, me());
    let mut out = Vec::new();
    let mut exec = host.clone();
    let result = {
        let mut ui = Ui::new(&mut out, &mut prompter);
        if assume == Assume::Yes {
            ui = ui.assuming_yes();
        }
        runner::guard(host)
            .and_then(|()| runner::run(host, &mut exec, &mut ui, &store, opts, &inst))
    };
    Run {
        result,
        out: String::from_utf8_lossy(&out).into_owned(),
    }
}

/// Runs the whole flow once against `host`; the state lives under the
/// instance file's state directory.
pub(crate) fn run_with(
    host: &FakeHost,
    _root: &Path,
    opts: &Options,
    prompter: ScriptedPrompter,
) -> Run {
    go(host, opts, prompter, Assume::Nothing)
}

/// The same with `--yes`.
pub(crate) fn run_with_yes(
    host: &FakeHost,
    _root: &Path,
    opts: &Options,
    prompter: ScriptedPrompter,
) -> Run {
    go(host, opts, prompter, Assume::Yes)
}

/// Runs with a person who agrees to everything.
pub(crate) fn run_agreeing(host: &FakeHost, root: &Path, opts: &Options) -> Run {
    run_with(host, root, opts, ScriptedPrompter::agreeing())
}

pub(crate) fn state_path(root: &Path) -> PathBuf {
    root.join("state").join("stratum-deploy.state")
}
