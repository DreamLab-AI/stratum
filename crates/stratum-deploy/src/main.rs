//! `stratum-deploy`: the guided host deployment. Run it as root on the host.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, ValueEnum};
use stratum_deploy::claim::{self, ClaimOptions};
use stratum_deploy::error::DeployError;
use stratum_deploy::exchange::{self, ExchangeRoot};
use stratum_deploy::exec::RealExecutor;
use stratum_deploy::facts::HostFacts;
use stratum_deploy::instance::Instance;
use stratum_deploy::names::{secret_shaped, valid_account, valid_https_url, valid_path};
use stratum_deploy::node::HttpNode;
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
#[expect(
    clippy::struct_excessive_bools,
    reason = "a command line has one switch per option"
)]
struct Cli {
    /// The instance to deploy: the file `<instance dir>/<name>.env`.
    #[arg(long)]
    instance: String,
    /// The directory of instance files.
    #[arg(long, default_value = "/etc/stratum/instances")]
    instance_dir: PathBuf,
    /// The profile: `full`, or `pods-only` (node, signer, gate and pod, with
    /// no tenant account, runner or workspaces). `pods-only` needs
    /// `compose.pods-only.yml` named in `STRATUM_NODE_OVERRIDES`.
    #[arg(long, value_enum, default_value = "full")]
    profile: ProfileArg,
    /// Where the images come from. `build` is the default. `pull` is refused
    /// (no image is published). `archive` loads each `--image-archive` into
    /// the node account's daemon (pods-only profile only) after checking its
    /// digest.
    #[arg(long, value_enum, default_value = "build")]
    images: ImagesArg,
    /// An image archive (`docker save` output) to load, repeatable; each
    /// needs an `--image-archive-sha256` in the same order. It must sit in a
    /// directory that root owns and no one else can write.
    #[arg(long, value_name = "FILE")]
    image_archive: Vec<String>,
    /// The SHA-256 of the archive given at the same position.
    #[arg(long, value_name = "HEX")]
    image_archive_sha256: Vec<String>,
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
    /// After the host stages, start the node and make the host half of the
    /// split claim (stages S6, S8, S9 and S10). Off by default: the operator's
    /// machine command that signs the claim is a later slice, and nothing here
    /// has been run on a host.
    #[arg(long, conflicts_with = "preflight_only")]
    claim: bool,
    /// The initial `node.name` of the claim.
    #[arg(long, value_name = "NAME", requires = "claim")]
    node_name: Option<String>,
    /// The canonical origin of the claim (`https://...`). It is fixed when the
    /// first member joins, so choose the name you will serve from. Leave it
    /// out when there is no public name yet.
    #[arg(long, value_name = "ORIGIN", requires = "claim")]
    canonical_origin: Option<String>,
    /// Let stage S10 replace a signer recipient list that is not empty and is
    /// not the backup recipient. Without this the list is shown and left as it
    /// is; `--yes` does not stand in for it.
    #[arg(long, requires = "claim")]
    replace_signer_recipients: bool,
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

/// Pairs each `--image-archive` with the `--image-archive-sha256` at the same position.
fn archives(paths: Vec<String>, shas: Vec<String>) -> Result<Vec<Artifact>, DeployError> {
    if paths.len() != shas.len() {
        return Err(DeployError::refused(
            "give each --image-archive with its --image-archive-sha256, in the same order",
        ));
    }
    paths
        .into_iter()
        .zip(shas)
        .map(|(path, sha)| {
            artifact(Some(path), Some(sha), "an image archive")?
                .ok_or_else(|| DeployError::refused("an image archive needs a path"))
        })
        .collect()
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
    let archives = archives(cli.image_archive, cli.image_archive_sha256)?;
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
        archives,
        dry_run: cli.dry_run,
        preflight_only: cli.preflight_only,
    })
}

/// The operator's login, as `sudo` names it. The exchange directory is given
/// to this user, so the flow refuses to guess: without `sudo` there is no
/// operator login to give it to.
fn operator_login() -> Result<(String, u32, u32), DeployError> {
    let var = |name: &str| std::env::var(name).ok();
    match (var("SUDO_USER"), var("SUDO_UID"), var("SUDO_GID")) {
        (Some(login), Some(uid), Some(gid)) => match (uid.parse::<u32>(), gid.parse::<u32>()) {
            (Ok(uid), Ok(gid)) if uid != 0 && valid_account(&login) => Ok((login, uid, gid)),
            _ => Err(DeployError::refused(
                "SUDO_USER, SUDO_UID and SUDO_GID do not name an ordinary login, so there is no operator login to give the exchange directory to",
            )),
        },
        _ => Err(DeployError::refused(
            "the claim needs the operator's own login to own the exchange directory: run the flow with sudo from that login (not from a root shell)",
        )),
    }
}

/// `true` when any argument, or the value of a `--flag=value`, looks like a
/// secret key: such a value must never be echoed, not even by the parser's
/// own error message.
fn any_secret_shaped(args: &[String]) -> bool {
    args.iter()
        .any(|a| secret_shaped(a) || a.split_once('=').is_some_and(|(_, v)| secret_shaped(v)))
}

/// `stratum-deploy check-node`: exits 0 and prints one line when the checks
/// pass, 10 when they ran and refused, 11 when they could not be made. Run as the operator's own login by
/// `stratum connect`, over `ssh`, before it signs anything. It needs no root
/// and reads no instance file; see [`stratum_deploy::check`].
#[derive(Debug, Parser)]
#[command(name = "stratum-deploy check-node", no_binary_name = true)]
struct CheckCli {
    /// The node's loopback admin port.
    #[arg(long)]
    admin_port: u16,
    /// The node daemon account that must own that port.
    #[arg(long)]
    account: String,
    /// The node DID that must answer there.
    #[arg(long)]
    expect_node: String,
}

/// The status of `check-node` when its own arguments are refused (a usage error,
/// a secret-shaped argument, a DID that does not parse). Not 2: a host that has
/// no `check-node` at all answers 2 (clap's unknown subcommand), and the client
/// must tell the two apart. A client that does not know 12 still fails closed.
const CHECK_BAD_ARGUMENTS: u8 = 12;

fn check_node_main(args: &[String]) -> ExitCode {
    if any_secret_shaped(args) {
        let _written = writeln!(
            std::io::stderr(),
            "stratum-deploy check-node: an argument looks like a secret key, so no argument is repeated here. Give only a public DID"
        );
        return ExitCode::from(CHECK_BAD_ARGUMENTS);
    }
    let cli = match CheckCli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            let _written = err.print();
            return ExitCode::from(if err.use_stderr() {
                CHECK_BAD_ARGUMENTS
            } else {
                0
            });
        }
    };
    let Ok(expect) = cli.expect_node.parse() else {
        let _written = writeln!(
            std::io::stderr(),
            "--expect-node is not a did:nostr identity"
        );
        return ExitCode::from(CHECK_BAD_ARGUMENTS);
    };
    let node = HttpNode::new(cli.admin_port);
    match stratum_deploy::check::check_node(&HostFacts, &node, &cli.account, cli.admin_port, expect)
    {
        Ok(line) => {
            let _written = write!(std::io::stdout(), "{line}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            let _written = writeln!(std::io::stderr(), "{}", err.message());
            // 10 and 11 are this command's own, so that a host that has no
            // `check-node` (clap's 2, or the shell's 127) is told from a
            // check that ran and did not pass.
            ExitCode::from(if err.exit_code() == 2 { 10 } else { 11 })
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some(stratum_node_config::exchange::NODE_CHECK_COMMAND) {
        return check_node_main(&args[2..]);
    }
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
    let claim = cli.claim.then(|| {
        (
            cli.node_name.clone(),
            cli.canonical_origin.clone(),
            cli.replace_signer_recipients,
        )
    });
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
        runner::run(&facts, &mut exec, &mut ui, &store, &opts, &inst)?;
        let Some((node_name, canonical_origin, replace_signer_recipients)) = claim else {
            return Ok(());
        };
        let (login, uid, gid) = operator_login()?;
        let copts = ClaimOptions {
            node_name,
            canonical_origin,
            replace_signer_recipients,
            exchange: ExchangeRoot::new(Path::new(exchange::DEFAULT_BASE), 0, uid, gid),
            operator_login: login,
        };
        let node = HttpNode::new(inst.node_port);
        claim::run(
            &facts, &mut exec, &node, &mut ui, &store, &opts, &copts, &inst,
        )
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

#[cfg(test)]
mod tests {
    use super::archives;

    #[test]
    fn each_archive_needs_its_own_digest_in_the_same_order() {
        let sha = "ab".repeat(32);
        assert_eq!(
            archives(vec!["/srv/in/a.tar".into()], vec![sha.clone()])
                .unwrap()
                .len(),
            1
        );
        assert_eq!(archives(Vec::new(), Vec::new()).unwrap(), Vec::new());
        for (paths, shas) in [
            (vec!["/srv/in/a.tar".to_owned()], Vec::new()),
            (Vec::new(), vec![sha.clone()]),
            (
                vec!["/srv/in/a.tar".into(), "/srv/in/b.tar".into()],
                vec![sha.clone()],
            ),
        ] {
            assert_eq!(archives(paths, shas).unwrap_err().exit_code(), 2);
        }
        // A relative path or a malformed digest is refused too.
        assert!(archives(vec!["a.tar".into()], vec![sha]).is_err());
        assert!(archives(vec!["/srv/in/a.tar".into()], vec!["xyz".into()]).is_err());
    }
}
