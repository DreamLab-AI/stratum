//! `stratum-deploy`: the guided host deployment. Run it as root on the host.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, ValueEnum};
use stratum_deploy::error::DeployError;
use stratum_deploy::exec::RealExecutor;
use stratum_deploy::facts::HostFacts;
use stratum_deploy::instance::Instance;
use stratum_deploy::names::{secret_shaped, valid_https_url, valid_path};
use stratum_deploy::preflight::{Artifact, ImageSource, Profile};
use stratum_deploy::runner;
use stratum_deploy::stages::{check_digest, Options};
use stratum_deploy::state::Store;
use stratum_deploy::ui::{StdinPrompter, Ui};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ProfileArg {
    Full,
    PodsOnly,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ImagesArg {
    Build,
    Pull,
    Archive,
}

/// Takes a fresh host to a prepared one, a stage at a time. It prints every
/// command before it runs it, and asks first.
#[derive(Debug, Parser)]
#[command(name = "stratum-deploy", version)]
struct Cli {
    /// The instance to deploy: the file `<instance dir>/<name>.env`.
    #[arg(long)]
    instance: String,
    /// The directory of instance files.
    #[arg(long, default_value = "/etc/stratum/instances")]
    instance_dir: PathBuf,
    /// The profile. Only the minimums differ in this release.
    #[arg(long, value_enum, default_value = "full")]
    profile: ProfileArg,
    /// Where the images come from. Only `build` has stages.
    #[arg(long, value_enum, default_value = "build")]
    images: ImagesArg,
    /// Docker's `docker-rootless-extras-<engine version>.tgz`.
    #[arg(long, value_name = "FILE")]
    rootless_extras: Option<String>,
    /// Its SHA-256, from the publisher.
    #[arg(long, value_name = "HEX")]
    rootless_extras_sha256: Option<String>,
    /// An https URL to download it from, after you confirm it.
    #[arg(long, value_name = "URL")]
    rootless_extras_url: Option<String>,
    /// A static `slirp4netns` binary.
    #[arg(long, value_name = "FILE")]
    slirp4netns: Option<String>,
    /// Its SHA-256, from the publisher.
    #[arg(long, value_name = "HEX")]
    slirp4netns_sha256: Option<String>,
    /// An https URL to download it from, after you confirm it.
    #[arg(long, value_name = "URL")]
    slirp4netns_url: Option<String>,
    /// Your public key (a did:nostr: DID or an npub). Asked for when absent.
    #[arg(long, value_name = "DID_OR_NPUB")]
    operator: Option<String>,
    /// Your public age recipient (`age1...`). Asked for when absent.
    #[arg(long, value_name = "RECIPIENT")]
    age_recipient: Option<String>,
    /// Run every check and print every command, and change nothing.
    #[arg(long)]
    dry_run: bool,
    /// Answer plain yes/no questions with yes. Never answers a typed
    /// confirmation, a question about drift, a request for a public key or the
    /// two questions that confirm one.
    #[arg(long)]
    yes: bool,
    /// Stop after preflight.
    #[arg(long)]
    preflight_only: bool,
}

fn artifact(
    path: Option<String>,
    sha: Option<String>,
    what: &str,
) -> Result<Option<Artifact>, DeployError> {
    match (path, sha) {
        (None, None) => Ok(None),
        (Some(path), Some(sha)) => {
            if !valid_path(&path) {
                return Err(DeployError::refused(format!(
                    "the path of {what} must be absolute, with plain characters"
                )));
            }
            Ok(Some(Artifact {
                path: PathBuf::from(path),
                sha256: check_digest(&sha)?,
            }))
        }
        _ => Err(DeployError::refused(format!(
            "give the path and the SHA-256 of {what} together"
        ))),
    }
}

fn url(
    value: Option<String>,
    art: Option<&Artifact>,
    what: &str,
) -> Result<Option<String>, DeployError> {
    match value {
        None => Ok(None),
        Some(u) if !valid_https_url(&u) => Err(DeployError::refused(format!(
            "the URL of {what} must be a plain https URL"
        ))),
        Some(_) if art.is_none() => Err(DeployError::refused(format!(
            "a URL for {what} needs its destination path and SHA-256 too"
        ))),
        Some(u) => Ok(Some(u)),
    }
}

fn build(cli: Cli) -> Result<Options, DeployError> {
    let extras = artifact(
        cli.rootless_extras,
        cli.rootless_extras_sha256,
        "the rootless extras archive",
    )?;
    let slirp = artifact(cli.slirp4netns, cli.slirp4netns_sha256, "slirp4netns")?;
    Ok(Options {
        instance: cli.instance,
        instance_dir: cli.instance_dir,
        profile: match cli.profile {
            ProfileArg::Full => Profile::Full,
            ProfileArg::PodsOnly => Profile::PodsOnly,
        },
        images: match cli.images {
            ImagesArg::Build => ImageSource::Build,
            ImagesArg::Pull => ImageSource::Pull,
            ImagesArg::Archive => ImageSource::Archive,
        },
        extras_url: url(
            cli.rootless_extras_url,
            extras.as_ref(),
            "the extras archive",
        )?,
        slirp_url: url(cli.slirp4netns_url, slirp.as_ref(), "slirp4netns")?,
        extras,
        slirp,
        operator: cli.operator,
        age_recipient: cli.age_recipient,
        dry_run: cli.dry_run,
        preflight_only: cli.preflight_only,
    })
}

/// `true` when any argument, or the value of a `--flag=value`, looks like a
/// secret key: such a value must never be echoed, not even by the parser's
/// own error message.
fn any_secret_shaped(args: &[String]) -> bool {
    args.iter()
        .any(|a| secret_shaped(a) || a.split_once('=').is_some_and(|(_, v)| secret_shaped(v)))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            if any_secret_shaped(&args) {
                let _written = writeln!(std::io::stderr(), "stratum-deploy: the arguments were not understood, and one of them looks like a secret key, so no argument is repeated here. Give only public keys (a did:nostr: DID, an npub, an age1 recipient). See --help");
                return ExitCode::from(2);
            }
            let _written = err.print();
            return ExitCode::from(if err.use_stderr() { 2 } else { 0 });
        }
    };
    let assume_yes = cli.yes;
    let facts = HostFacts;
    let mut stdout = std::io::stdout();
    let mut prompter = StdinPrompter;
    let mut ui = Ui::new(&mut stdout, &mut prompter);
    if assume_yes {
        ui = ui.assuming_yes();
    }
    let result = (|| {
        runner::guard(&facts)?;
        let opts = build(cli)?;
        let inst = Instance::load(&facts, &opts.instance_dir, &opts.instance)?;
        let store = Store::new(&inst.state_dir, 0);
        // The one script the flow runs by path; `run` checks it and every
        // directory above it before the first command.
        let checked = runner::verify_release(&facts, &inst)?;
        let mut exec = RealExecutor::default().trusting_script(&checked);
        if opts.dry_run {
            exec = exec.in_dry_run();
        }
        runner::run(&facts, &mut exec, &mut ui, &store, &opts, &inst)
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let _ignored = ui.line(&format!("stratum-deploy: {}", err.message()));
            let _flushed = stdout.flush();
            ExitCode::from(err.exit_code())
        }
    }
}
