//! `stratumd`: the Stratum node controller binary.
//!
//! `serve` runs the loopback API (`--bind-private-network` lets a container
//! bind its own interface; see `ServeOptions::with_bind_private_network`); `restore`, `verify-restore` and
//! `audit verify` act on a state directory with no server running. See the
//! `stratum_controller` crate documentation for each procedure.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use clap::{Parser, Subcommand};
use stratum_controller::{
    Clock as _, PodOptions, RestoreError, RestoreReport, ServeOptions, SystemClock,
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

#[derive(Debug, Parser)]
#[command(name = "stratumd", version, about = "Stratum node controller")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Serve the loopback API and setup page.
    Serve {
        /// The state directory.
        #[arg(long)]
        state_dir: PathBuf,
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
    },
    /// Restore a backup into an absent or empty state directory.
    Restore {
        /// The backup directory.
        #[arg(long)]
        from: PathBuf,
        /// The destination state directory.
        #[arg(long)]
        state_dir: PathBuf,
        /// A 0600 file holding the AGE-SECRET-KEY-PQ-1 identity.
        #[arg(long)]
        identity_file: PathBuf,
        /// The node DID the backup must belong to.
        #[arg(long)]
        expect_node_did: DidNostr,
        /// The empty pod data directory to install the backup's pod archive
        /// into. Required for a backup with pods; run with the node, gate
        /// and pod server stopped.
        #[arg(long)]
        pod_data_dir: Option<PathBuf>,
    },
    /// Prove a restored state directory holds the node key and extends the
    /// backup's audit checkpoint.
    VerifyRestore {
        /// The restored state directory.
        #[arg(long)]
        state_dir: PathBuf,
        /// The node DID expected.
        #[arg(long)]
        expect_node_did: DidNostr,
        /// The backup directory the state was restored from.
        #[arg(long)]
        backup: PathBuf,
        /// The restored pod data directory: every provisioned or active
        /// member must have its pod directory and root ACL there. Required
        /// when the backup has a pod archive or the restored store has
        /// provisioned or active members.
        #[arg(long)]
        pod_data_dir: Option<PathBuf>,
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

fn image_digests() -> Result<Option<BTreeMap<String, String>>> {
    match std::env::var(IMAGE_DIGESTS_ENV) {
        Ok(text) => Ok(Some(serde_json::from_str(&text).with_context(|| {
            format!("{IMAGE_DIGESTS_ENV} is not a JSON object of strings")
        })?)),
        Err(_) => Ok(None),
    }
}

async fn shutdown_signal() -> Result<()> {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("installing the SIGTERM handler")?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result.context("waiting for ctrl-c")?,
        _ = term.recv() => {}
    }
    Ok(())
}

fn serve(
    state_dir: PathBuf,
    listen: Option<SocketAddr>,
    scope: ListenScope,
    pods: Option<PodOptions>,
) -> Result<()> {
    let mut options = ServeOptions::new(state_dir).with_image_digests(image_digests()?);
    if let Some(pods) = pods {
        options = options.with_pods(pods);
    }
    if let Some(addr) = listen {
        options = options.with_listen(addr);
    }
    if scope == ListenScope::PrivateNetwork {
        options = options.with_bind_private_network();
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the async runtime")?;
    runtime.block_on(async move {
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
        shutdown_signal().await?;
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
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Command::Serve {
            state_dir,
            listen,
            bind_private_network,
            run_dir,
            control_dir,
            pod_upstream,
            pod_data_dir,
        } => {
            let scope = if bind_private_network {
                ListenScope::PrivateNetwork
            } else {
                ListenScope::LoopbackOnly
            };
            let pods = match (run_dir, control_dir, pod_upstream, pod_data_dir) {
                (Some(run), Some(control), Some(upstream), Some(data)) => {
                    Some(PodOptions::new(run, control, upstream, data))
                }
                (None, None, None, None) => None,
                _ => anyhow::bail!(
                    "--run-dir, --control-dir, --pod-upstream and --pod-data-dir go together"
                ),
            };
            serve(state_dir, listen, scope, pods).map(|()| ExitCode::SUCCESS)
        }
        Command::Restore {
            from,
            state_dir,
            identity_file,
            expect_node_did,
            pod_data_dir,
        } => match stratum_controller::restore_with_pods(
            &from,
            &state_dir,
            pod_data_dir.as_deref(),
            &identity_file,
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
        },
        Command::VerifyRestore {
            state_dir,
            expect_node_did,
            backup,
            pod_data_dir,
        } => {
            let report = stratum_controller::verify_restore_with_pods(
                &state_dir,
                &expect_node_did,
                &backup,
                pod_data_dir.as_deref(),
                SystemClock.now(),
            )
            .context("verify-restore failed")?;
            out(&format!("verified {}", report.node_did));
            out(&format!(
                "extends backup checkpoint {}",
                report.backup_checkpoint
            ));
            out(&format!("checkpoint {}", report.checkpoint));
            Ok(ExitCode::SUCCESS)
        }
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
