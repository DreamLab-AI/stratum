//! `stratumd`: the Stratum node controller binary.
//!
//! `serve` runs the loopback API; `restore`, `verify-restore` and
//! `audit verify` act on a state directory with no server running. See the
//! `stratum_controller` crate documentation for each procedure.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use clap::{Parser, Subcommand};
use stratum_controller::{Clock as _, ServeOptions, SystemClock};
use stratum_node_core::DidNostr;
use stratum_store::Checkpoint;

/// Environment variable holding a JSON object of image name to digest,
/// reported by `/readyz`.
const IMAGE_DIGESTS_ENV: &str = "STRATUM_IMAGE_DIGESTS";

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
        /// Listen address override; must be a loopback address.
        #[arg(long)]
        listen: Option<SocketAddr>,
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

fn serve(state_dir: PathBuf, listen: Option<SocketAddr>) -> Result<()> {
    let mut options = ServeOptions::new(state_dir).with_image_digests(image_digests()?);
    if let Some(addr) = listen {
        options = options.with_listen(addr);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the async runtime")?;
    runtime.block_on(async move {
        let handle = stratum_controller::start(options)
            .await
            .context("stratumd refused to start")?;
        out(&format!("listening on http://{}", handle.local_addr()));
        shutdown_signal().await?;
        handle
            .shutdown()
            .await
            .context("server stopped with an error")
    })
}

fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Serve { state_dir, listen } => serve(state_dir, listen),
        Command::Restore {
            from,
            state_dir,
            identity_file,
            expect_node_did,
        } => {
            let report = stratum_controller::restore(
                &from,
                &state_dir,
                &identity_file,
                &expect_node_did,
                SystemClock.now(),
            )
            .context("restore refused")?;
            out(&format!("restored {}", report.node_did));
            out(&format!("backup checkpoint {}", report.backup_checkpoint));
            out(&format!("checkpoint {}", report.checkpoint));
            Ok(())
        }
        Command::VerifyRestore {
            state_dir,
            expect_node_did,
            backup,
        } => {
            let report = stratum_controller::verify_restore(
                &state_dir,
                &expect_node_did,
                &backup,
                SystemClock.now(),
            )
            .context("verify-restore failed")?;
            out(&format!("verified {}", report.node_did));
            out(&format!(
                "extends backup checkpoint {}",
                report.backup_checkpoint
            ));
            out(&format!("checkpoint {}", report.checkpoint));
            Ok(())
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
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(tracing::Level::INFO)
        .init();
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(std::io::stderr().lock(), "stratumd: error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
