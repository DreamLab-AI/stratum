//! `stratumd`: the Stratum node controller binary.
//!
//! `serve` runs the loopback API (`--bind-private-network` lets a container
//! bind its own interface; see `ServeOptions::with_bind_private_network`);
//! `restore`, `verify-restore`, `purge` and `audit verify` act on a state
//! directory with no server running, and `verify-archive` checks an
//! administrator's archive. `serve`, `restore` and `purge` take the state
//! directory's exclusive lock. See the `stratum_controller` crate
//! documentation for each procedure.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use clap::{Parser, Subcommand};
use stratum_controller::{
    Clock as _, MemberSummary, PodOptions, PurgeRun, RestoreError, RestoreReport,
    RestoredKeySummary, ServeOptions, SystemClock, WorkOptions, DEFAULT_SIGNER_ADMIN_SOCKET,
};
use stratum_node_core::DidNostr;
use stratum_store::Checkpoint;

/// Environment variable holding a JSON object of image name to digest,
/// reported by `/readyz`.
const IMAGE_DIGESTS_ENV: &str = "STRATUM_IMAGE_DIGESTS";

/// Exit status of `stratumd restore` when the restored state directory was
/// installed but the final directory sync failed
/// (`RestoreError::InstalledUnconfirmed`). Distinct from 1 (refused,
/// destination untouched) and 2 (usage error).
const EXIT_INSTALLED_UNCONFIRMED: u8 = 3;

/// `stratumd purge --help`.
const PURGE_ABOUT: &str = "Delete a removed or cancelled member's pod data, offline.

Run it with the controller, the gate and the pod server all stopped: it \
takes the state directory's lock, which serve and restore also take. It \
refuses unless the member is removed or cancelled, its purge_not_before \
has passed and the clock is not behind the last audit entry. It prints the \
archive reference or the waiver, records purge.begun, deletes exactly that \
key's pod data (pods/<pk>/ and pods/<pk>.<suffix>) without following links \
or crossing mounts, syncs, and records purge.done. A run that was \
interrupted is finished by running it again. Backups and archives keep \
their copies.";

/// `stratumd verify-archive --help`.
const VERIFY_ARCHIVE_ABOUT: &str = "Check an administrator's archive of one member.

Checks that the directory holds exactly pod.tar.zst.age and manifest.json, \
that the manifest is signed by the expected node, that the encrypted file \
decrypts with the identity as one complete, authenticated stream whose \
hash and size are the manifest's, that every entry passes the restore \
extraction limits and lies within the member's pod data, and that the \
entry and byte counts match. Nothing is written to disk.";

#[derive(Debug, Parser)]
#[command(name = "stratumd", version, about = "Stratum node controller")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, clap::Args)]
struct ServeArgs {
    /// The state directory.
    #[arg(long)]
    state_dir: PathBuf,
    /// Path to `stratum-signer`'s administration socket.
    #[arg(long, default_value = DEFAULT_SIGNER_ADMIN_SOCKET)]
    signer_admin_socket: PathBuf,
    /// Listen address override; must be a loopback address unless
    /// --bind-private-network is given.
    #[arg(long)]
    listen: Option<SocketAddr>,
    /// Allow --listen to be a non-loopback address such as 0.0.0.0:7460.
    ///
    /// For containers, where a published port reaches the container's own
    /// interface and never its loopback. Giving this flag states that the
    /// network namespace is private and the port is published only on the
    /// host's loopback address. Use it only where the port cannot be
    /// reached from other machines. Requests must still name a loopback
    /// Host; nothing else is relaxed. Requires --listen.
    #[arg(long, requires = "listen")]
    bind_private_network: bool,
    /// Run directory for tenant.sock and gate.sock. Running with pods
    /// needs all four of --run-dir, --control-dir, --pod-upstream and
    /// --pod-data-dir; without them the node runs without pods.
    #[arg(long, requires_all = ["control_dir", "pod_upstream", "pod_data_dir"])]
    run_dir: Option<PathBuf>,
    /// Control directory shared read-only with the pod container: the
    /// pod admin key and the canonical origin.
    #[arg(long, requires_all = ["run_dir", "pod_upstream", "pod_data_dir"])]
    control_dir: Option<PathBuf>,
    /// The pod server's host:port, reached over plain HTTP.
    #[arg(long, requires_all = ["run_dir", "control_dir", "pod_data_dir"])]
    pod_upstream: Option<String>,
    /// The pod server's data directory, mounted read-only, for backups
    /// and free space.
    #[arg(long, requires_all = ["run_dir", "control_dir", "pod_upstream"])]
    pod_data_dir: Option<PathBuf>,
    /// The runner's socket (in Compose, /run/runner/runner.sock).
    /// Running isolated work needs both --runner-socket and
    /// --proxy-socket-dir, and the four pod flags; without them the
    /// node runs no work.
    #[arg(long, requires_all = ["proxy_socket_dir", "run_dir"])]
    runner_socket: Option<PathBuf>,
    /// The directory, shared read-only with the proxy, in which
    /// proxy.sock is bound alone (in Compose, /run/proxy). It must be
    /// apart from the run, control and state directories.
    #[arg(long, requires_all = ["runner_socket", "run_dir"])]
    proxy_socket_dir: Option<PathBuf>,
    /// The directory, shared read-only with the egress service, in which
    /// egress.sock is bound alone (in Compose, /run/egress). It must be
    /// apart from the run, control, state and proxy socket directories.
    /// Without it the node offers no egress to jobs.
    #[arg(
        long,
        env = "STRATUM_EGRESS_SOCKET_DIR",
        requires_all = ["runner_socket", "proxy_socket_dir"]
    )]
    egress_socket_dir: Option<PathBuf>,
    /// PEM CA bundle trusted for TLS 1.3 LAN federation relays (Step 4a).
    #[arg(long)]
    federation_ca_file: Option<PathBuf>,
    /// The directory of the members' read-only memory grant sockets, each
    /// at DIR/MEMBER-HEX/memory-grant.sock (Step 4e). Without it,
    /// memory grants are refused and federated memory requests answer
    /// unavailable. At most 24 bytes long (for example /run/stratum-mg), so
    /// the socket path fits a Unix socket address. Never mount it into a
    /// workspace.
    #[arg(long)]
    memory_grant_dir: Option<PathBuf>,
    /// An address the node host holds, as a CIDR (`192.0.2.7/32`); repeat
    /// for each, or give them comma-separated in
    /// `STRATUM_EGRESS_HOST_ADDRESSES`. A configuration change whose
    /// `egress.lan_cidrs` covers one is refused. The egress service is given
    /// the same list.
    #[arg(long = "host-address", value_name = "CIDR", value_delimiter = ',')]
    host_addresses: Vec<String>,
    /// Debug-only file-backed test clock for end-to-end suites.
    #[cfg(debug_assertions)]
    #[arg(long, hide = true)]
    test_clock_file: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Serve the loopback API and setup page.
    Serve(ServeArgs),
    /// Restore a backup into an absent or empty state directory and keys
    /// directory.
    ///
    /// Prints every member the backup held, with state and generation: the
    /// membership is restored exactly as it was, so re-apply any later
    /// suspension or removal before starting the gate.
    Restore {
        /// The backup directory.
        #[arg(long)]
        from: PathBuf,
        /// The destination state directory.
        #[arg(long)]
        state_dir: PathBuf,
        /// The destination signer keys directory (version 2 keystore).
        #[arg(long)]
        keys_dir: PathBuf,
        /// A 0600 file holding the AGE-SECRET-KEY-PQ-1 identity of the
        /// backup recipients: it decrypts the store snapshot, the
        /// configuration and the pod archive. Required.
        #[arg(long)]
        identity_file: PathBuf,
        /// A 0600 file holding the AGE-SECRET-KEY-PQ-1 identity of the
        /// signer's export recipients: it decrypts the keystore export.
        /// Required, even when it is the same file as --identity-file.
        #[arg(long)]
        signer_identity_file: PathBuf,
        /// The node DID the backup must belong to.
        #[arg(long)]
        expect_node_did: DidNostr,
        /// The empty pod data directory to install the backup's pod archive
        /// into. Required for a backup with pods; run with the node, signer,
        /// gate and pod server stopped.
        #[arg(long)]
        pod_data_dir: Option<PathBuf>,
    },
    /// Prove a restored signer holds the node key and every application key
    /// and that the restored store extends the backup's audit checkpoint.
    ///
    /// Also prints every member with state and generation, and every
    /// restored installation / application key with its state and reasons.
    VerifyRestore {
        /// The restored state directory.
        #[arg(long)]
        state_dir: PathBuf,
        /// Path to `stratum-signer`'s administration socket.
        #[arg(long, default_value = DEFAULT_SIGNER_ADMIN_SOCKET)]
        signer_admin_socket: PathBuf,
        /// The node DID expected.
        #[arg(long)]
        expect_node_did: DidNostr,
        /// The backup directory the state was restored from.
        #[arg(long)]
        backup: PathBuf,
        /// The restored pod data directory: every provisioned, active or
        /// suspended member must have its pod directory and root ACL there.
        /// Required when the backup has a pod archive or the restored store
        /// has such members.
        #[arg(long)]
        pod_data_dir: Option<PathBuf>,
    },
    /// Delete a removed or cancelled member's pod data, offline.
    #[command(long_about = PURGE_ABOUT)]
    Purge {
        /// The state directory.
        #[arg(long)]
        state_dir: PathBuf,
        /// The pod server's data directory, mounted read-write.
        #[arg(long)]
        pod_data_dir: PathBuf,
        /// The member whose pod data to delete.
        #[arg(long, help = "The member whose pod data to delete, as did:nostr:<hex>")]
        member: DidNostr,
    },
    /// Check an administrator's archive of one member.
    #[command(long_about = VERIFY_ARCHIVE_ABOUT)]
    VerifyArchive {
        /// The archive directory.
        #[arg(long, help = "The archive directory (archive-<time>-<hex>)")]
        archive: PathBuf,
        /// A 0600 file holding the AGE-SECRET-KEY-PQ-1 identity.
        #[arg(long)]
        identity_file: PathBuf,
        /// The node DID that must have signed the manifest.
        #[arg(long)]
        expect_node_did: DidNostr,
        /// The member the archive must hold.
        #[arg(long)]
        member: Option<DidNostr>,
    },
    /// Audit log commands.
    Audit {
        #[command(subcommand)]
        command: AuditCommand,
    },
}

#[derive(Debug, Subcommand)]
enum AuditCommand {
    /// Verify the audit chain, optionally against a kept checkpoint.
    Verify {
        /// The state directory.
        #[arg(long)]
        state_dir: PathBuf,
        /// A checkpoint `<seq>:<hex>` the chain must extend.
        #[arg(long)]
        checkpoint: Option<Checkpoint>,
    },
}

/// Whether `--listen` may name a non-loopback address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListenScope {
    LoopbackOnly,
    PrivateNetwork,
}

fn out(line: &str) {
    let _ = writeln!(std::io::stdout().lock(), "{line}");
}

/// Prints `line` and flushes it, failing if it could not be written: for
/// a line that must be on the console before an irreversible step.
fn say(line: &str) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{line}")
        .and_then(|()| stdout.flush())
        .context("standard output could not be written")
}

fn image_digests() -> Result<Option<BTreeMap<String, String>>> {
    match std::env::var(IMAGE_DIGESTS_ENV) {
        Ok(text) => Ok(Some(serde_json::from_str(&text).with_context(|| {
            format!("{IMAGE_DIGESTS_ENV} is not a JSON object of strings")
        })?)),
        Err(_) => Ok(None),
    }
}

/// The two signals that stop `stratumd`, with their handlers already
/// installed.
///
/// The handlers are installed when this value is made, not when it is waited
/// on. `serve` makes it before the server starts, so a SIGTERM or SIGINT that
/// arrives at any time after that — during start-up, or in the instant after
/// the `listening on` line is printed — is held and leads to the graceful
/// shutdown, instead of killing the process by the signal's default action.
struct ShutdownSignals {
    term: tokio::signal::unix::Signal,
    interrupt: tokio::signal::unix::Signal,
}

impl ShutdownSignals {
    fn install() -> Result<Self> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Self {
            term: signal(SignalKind::terminate()).context("installing the SIGTERM handler")?,
            interrupt: signal(SignalKind::interrupt()).context("installing the SIGINT handler")?,
        })
    }

    async fn wait(mut self) {
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.interrupt.recv() => {}
        }
    }
}

fn serve(args: ServeArgs) -> Result<()> {
    let scope = if args.bind_private_network {
        ListenScope::PrivateNetwork
    } else {
        ListenScope::LoopbackOnly
    };
    let pods = pod_options(
        (
            args.run_dir,
            args.control_dir,
            args.pod_upstream,
            args.pod_data_dir,
        ),
        args.runner_socket,
        args.proxy_socket_dir,
        args.egress_socket_dir,
    )?;
    let mut options = ServeOptions::new(args.state_dir, args.signer_admin_socket)
        .with_image_digests(image_digests()?);
    #[cfg(debug_assertions)]
    if let Some(path) = args.test_clock_file {
        let clock = stratum_controller::FileClock::open(&path)
            .with_context(|| format!("opening test clock file {}", path.display()))?;
        options = options.with_clock(clock);
    }
    if let Some(pods) = pods {
        options = options.with_pods(pods);
    }
    if let Some(addr) = args.listen {
        options = options.with_listen(addr);
    }
    if scope == ListenScope::PrivateNetwork {
        options = options.with_bind_private_network();
    }
    if let Some(ca_file) = args.federation_ca_file {
        options = options.with_federation_ca_file(ca_file);
    }
    // The flags and the variable are unioned, as `stratum-egress-jobs` does
    // for the same list: clap's own `env` fallback would drop the variable
    // whenever one flag was given, and the controller would check LAN
    // ranges against a shorter list than the egress service enforces.
    let host_addresses = host_addresses_of(
        &args.host_addresses,
        std::env::var(stratum_node_core::HOST_ADDRESSES_ENV)
            .ok()
            .as_deref(),
    )?;
    options = options.with_host_addresses(host_addresses);
    if let Some(dir) = args.memory_grant_dir {
        options = options.with_memory_grant_dir(dir);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the async runtime")?;
    runtime.block_on(async move {
        // Before anything is started or printed: see `ShutdownSignals`.
        let signals = ShutdownSignals::install()?;
        let handle = stratum_controller::start(options)
            .await
            .context("stratumd refused to start")?;
        // The node DID is printed so the operator can pin it with
        // `stratum setup --expect-node <did>`.
        out(&format!(
            "listening on http://{} node {}",
            handle.local_addr(),
            handle.node_did()
        ));
        signals.wait().await;
        handle
            .shutdown()
            .await
            .context("server stopped with an error")
    })
}

fn print_restore_report(report: &RestoreReport) {
    out(&format!("restored {}", report.node_did));
    out(&format!("backup checkpoint {}", report.backup_checkpoint));
    out(&format!("checkpoint {}", report.checkpoint));
    print_members(&report.members);
}

/// One line per member, then the reminder E3a.9 asks for.
fn print_members(members: &[MemberSummary]) {
    out(&format!("members {}", members.len()));
    for member in members {
        out(&format!("member {member}"));
    }
    out("membership is as the backup held it: re-apply any later suspension or removal before starting the gate");
}

/// One line per restored application key / installation (E3b.4).
fn print_installations(installations: &[RestoredKeySummary]) {
    out(&format!("installations {}", installations.len()));
    for key in installations {
        out(&format!("{key}"));
    }
}

fn verify_restore(
    state_dir: &Path,
    signer_admin_socket: &Path,
    node: &DidNostr,
    backup: &Path,
    pod_data_dir: Option<&Path>,
) -> Result<ExitCode> {
    let report = stratum_controller::verify_restore_with_pods(
        state_dir,
        signer_admin_socket,
        node,
        backup,
        pod_data_dir,
    )
    .context("verify-restore failed")?;
    out(&format!("verified {}", report.node_did));
    out(&format!(
        "extends backup checkpoint {}",
        report.backup_checkpoint
    ));
    out(&format!("checkpoint {}", report.checkpoint));
    print_members(&report.members);
    print_installations(&report.installations);
    out(&format!(
        "installation records {}",
        report.installation_records.len()
    ));
    for record in &report.installation_records {
        out(&format!("{record}"));
    }
    Ok(ExitCode::SUCCESS)
}

fn verify_archive(
    archive: &Path,
    identity_file: &Path,
    node: &DidNostr,
    member: Option<&DidNostr>,
) -> Result<ExitCode> {
    let report = stratum_controller::verify_archive(archive, identity_file, node, member)
        .context("verify-archive failed")?;
    let manifest = &report.manifest;
    out(&format!("verified archive {}", report.reference));
    out(&format!(
        "member {} generation {} suspension {}",
        manifest.member, manifest.generation, manifest.suspension
    ));
    out(&format!(
        "entries {} bytes {} ciphertext {} bytes sha256 {}",
        manifest.entries, manifest.bytes, manifest.archive.size, manifest.archive.sha256
    ));
    Ok(ExitCode::SUCCESS)
}

fn purge(state_dir: &Path, pod_data_dir: &Path, member: &DidNostr) -> Result<ExitCode> {
    let run = PurgeRun::begin(state_dir, pod_data_dir, member, SystemClock.now())
        .context("purge refused")?;
    // What the purge rests on must be on the console before anything is
    // deleted; if it cannot be written, stop here (review R24). The purge
    // stays begun and a later run resumes it.
    say(&format!(
        "purge {member} generation {}{}",
        run.generation(),
        if run.is_resumed() {
            " (resuming an interrupted purge)"
        } else {
            ""
        }
    ))
    .context("purge stopped before deleting anything")?;
    say(&format!("rests on {}", run.basis())).context("purge stopped before deleting anything")?;
    let report = run.finish(SystemClock.now()).context("purge failed")?;
    for entry in &report.deleted {
        out(&format!("deleted pods/{entry}"));
    }
    out(&format!(
        "purged {} generation {}; backups and archives still hold their copies",
        report.did, report.generation
    ));
    Ok(ExitCode::SUCCESS)
}

/// The node's pod and work settings from `serve`'s flags: the four pod
/// flags go together, and the two work flags go together and need them.
fn pod_options(
    (run_dir, control_dir, pod_upstream, pod_data_dir): (
        Option<PathBuf>,
        Option<PathBuf>,
        Option<String>,
        Option<PathBuf>,
    ),
    runner_socket: Option<PathBuf>,
    proxy_socket_dir: Option<PathBuf>,
    egress_socket_dir: Option<PathBuf>,
) -> Result<Option<PodOptions>> {
    let pods = match (run_dir, control_dir, pod_upstream, pod_data_dir) {
        (Some(run), Some(control), Some(upstream), Some(data)) => {
            Some(PodOptions::new(run, control, upstream, data))
        }
        (None, None, None, None) => None,
        _ => {
            anyhow::bail!("--run-dir, --control-dir, --pod-upstream and --pod-data-dir go together")
        }
    };
    Ok(match (pods, runner_socket, proxy_socket_dir) {
        (pods, None, None) => pods,
        (Some(pods), Some(runner), Some(proxy)) => {
            let mut work = WorkOptions::new(runner, proxy);
            if let Some(dir) = egress_socket_dir {
                work = work.with_egress(dir);
            }
            Some(pods.with_work(work))
        }
        _ => anyhow::bail!(
            "--runner-socket and --proxy-socket-dir go together, and need the four pod flags"
        ),
    })
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Command::Serve(args) => serve(args).map(|()| ExitCode::SUCCESS),
        Command::Restore {
            from,
            state_dir,
            keys_dir,
            identity_file,
            signer_identity_file,
            expect_node_did,
            pod_data_dir,
        } => {
            match stratum_controller::restore_with_pods(
                &from,
                &state_dir,
                &keys_dir,
                pod_data_dir.as_deref(),
                &identity_file,
                &signer_identity_file,
                &expect_node_did,
                SystemClock.now(),
            ) {
                Ok(report) => {
                    print_restore_report(&report);
                    Ok(ExitCode::SUCCESS)
                }
                Err(RestoreError::InstalledUnconfirmed { report, source }) => {
                    print_restore_report(&report);
                    let _ = writeln!(
                        std::io::stderr().lock(),
                        "stratumd: warning: the restored state directory is installed, but syncing \
                         its parent directory failed ({source}); run sync, then check it with \
                         stratumd verify-restore"
                    );
                    Ok(ExitCode::from(EXIT_INSTALLED_UNCONFIRMED))
                }
                Err(err) => Err(anyhow::Error::new(err).context("restore refused")),
            }
        }
        Command::VerifyRestore {
            state_dir,
            signer_admin_socket,
            expect_node_did,
            backup,
            pod_data_dir,
        } => verify_restore(
            &state_dir,
            &signer_admin_socket,
            &expect_node_did,
            &backup,
            pod_data_dir.as_deref(),
        ),
        Command::Purge {
            state_dir,
            pod_data_dir,
            member,
        } => purge(&state_dir, &pod_data_dir, &member),
        Command::VerifyArchive {
            archive,
            identity_file,
            expect_node_did,
            member,
        } => verify_archive(&archive, &identity_file, &expect_node_did, member.as_ref()),
        Command::Audit {
            command:
                AuditCommand::Verify {
                    state_dir,
                    checkpoint,
                },
        } => {
            let tail = stratum_controller::audit_verify(&state_dir, checkpoint)
                .context("audit verification failed")?;
            out(&format!("audit chain verified; checkpoint {tail}"));
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// The node host's addresses: every `--host-address` and every entry of
/// `STRATUM_EGRESS_HOST_ADDRESSES`, together.
fn host_addresses_of(flags: &[String], env: Option<&str>) -> Result<Vec<stratum_node_core::Cidr>> {
    stratum_node_core::parse_host_addresses(flags, env).map_err(|err| anyhow::anyhow!(err))
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(tracing::Level::INFO)
        .init();
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(err) => {
            let _ = writeln!(std::io::stderr().lock(), "stratumd: error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::{host_addresses_of, Cli};

    fn cidrs(flags: &[&str], env: Option<&str>) -> Vec<String> {
        let flags: Vec<String> = flags.iter().map(|flag| (*flag).to_owned()).collect();
        host_addresses_of(&flags, env)
            .expect("parses")
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    /// Finding (v4 2.5): a flag does not hide the variable, nor the variable
    /// a flag; both are kept, in the order flags then variable, and a blank
    /// entry is skipped.
    #[test]
    fn host_address_flags_and_the_environment_are_unioned() {
        assert_eq!(
            cidrs(&["192.0.2.9/32"], Some("192.0.2.7/32, 192.0.2.8/32,")),
            ["192.0.2.9/32", "192.0.2.7/32", "192.0.2.8/32"]
        );
        assert_eq!(cidrs(&[], Some("192.0.2.7/32")), ["192.0.2.7/32"]);
        assert_eq!(cidrs(&["192.0.2.9/32"], None), ["192.0.2.9/32"]);
        assert!(host_addresses_of(&["192.0.2.9".to_owned()], None).is_err());
    }

    /// The flag itself takes no value from the environment, so the union
    /// above is the only place the variable is read.
    #[test]
    fn the_host_address_flag_has_no_environment_fallback_of_its_own() {
        let cli = Cli::try_parse_from([
            "stratumd",
            "serve",
            "--state-dir",
            "state",
            "--host-address",
            "192.0.2.9/32",
        ])
        .expect("parses");
        let rendered = format!("{cli:?}");
        assert!(rendered.contains("192.0.2.9/32"), "{rendered}");
        let command = <Cli as clap::CommandFactory>::command();
        let serve = command.find_subcommand("serve").expect("serve");
        let arg = serve
            .get_arguments()
            .find(|arg| arg.get_id() == "host_addresses")
            .expect("the flag");
        assert!(arg.get_env().is_none(), "no clap env on the flag");
    }
}
