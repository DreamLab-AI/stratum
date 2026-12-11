//! `stratum-signer`: the process that holds every node-held key, and its
//! one-offs.
//!
//! `serve` runs the signer: no network, two Unix sockets. `recipients` is
//! the `signer-recipients` one-off that sets the export recipients.
//! `keymove` is the one-off that moves a version 1 keystore from the
//! `state` volume into the `keys` volume.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::Context as _;
use clap::{Parser, Subcommand};
use stratum_signer::server::{bind_socket, Server};
use stratum_signer::wire::{ADMIN_SOCKET_NAME, APP_SOCKET_NAME};
use stratum_signer::{keymove, recipients, set_recipients, Custody, PqRecipient};

/// The `keys` volume's mount point in the signer's container.
const DEFAULT_KEYS_DIR: &str = "/keys";

/// The `secrets` volume's mount point in the signer's container.
const DEFAULT_SECRETS_DIR: &str = "/secrets";

/// The `signer-admin` volume's mount point in the signer's container.
const DEFAULT_ADMIN_DIR: &str = "/run/signer-admin";

/// The `signer-app` volume's mount point in the signer's container.
const DEFAULT_APP_DIR: &str = "/run/signer-app";

/// Holds every node-held key and signs only for named purposes, behind two
/// Unix sockets and no network.
#[derive(Debug, Parser)]
#[command(name = "stratum-signer", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Serve `signer-admin.sock` (for the controller) and `signer-app.sock`
    /// (for the pod proxy).
    ///
    /// On an empty keys directory a fresh node key is made. Leftover
    /// temporary files are removed and unusable files listed as damaged.
    /// Stops on SIGTERM or SIGINT.
    Serve {
        /// The keys directory (the `keys` volume).
        #[arg(long, default_value = DEFAULT_KEYS_DIR)]
        keys: PathBuf,
        /// The secrets directory (the `secrets` volume): the signer's own
        /// post-quantum `age` identity and one record per secret. Only
        /// the signer mounts it.
        #[arg(long, default_value = DEFAULT_SECRETS_DIR)]
        secrets: PathBuf,
        /// The administration socket.
        #[arg(long, default_value_t = format!("{DEFAULT_ADMIN_DIR}/{ADMIN_SOCKET_NAME}"))]
        admin_socket: String,
        /// The application socket.
        #[arg(long, default_value_t = format!("{DEFAULT_APP_DIR}/{APP_SOCKET_NAME}"))]
        app_socket: String,
    },
    /// Show or set the post-quantum `age` recipients exports are encrypted
    /// to (the `signer-recipients` one-off). A running signer reads them at
    /// its next export.
    Recipients {
        /// The keys directory (the `keys` volume).
        #[arg(long, default_value = DEFAULT_KEYS_DIR)]
        keys: PathBuf,
        #[command(subcommand)]
        action: RecipientsAction,
    },
    /// Move the version 1 keystore from the state directory into the keys
    /// directory as keystore version 2. Run with the controller stopped.
    /// Running it again changes nothing.
    Keymove {
        /// The controller's state directory (the `state` volume).
        #[arg(long)]
        state: PathBuf,
        /// The keys directory (the `keys` volume).
        #[arg(long, default_value = DEFAULT_KEYS_DIR)]
        keys: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum RecipientsAction {
    /// Print the configured recipients, one per line.
    Show,
    /// Replace the recipients with the given ones (1 to 32, each
    /// `age1pq1…`).
    Set {
        /// The recipients.
        #[arg(required = true)]
        recipients: Vec<String>,
    },
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!("{err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        Command::Serve {
            keys,
            secrets,
            admin_socket,
            app_socket,
        } => serve(
            &keys,
            &secrets,
            &PathBuf::from(admin_socket),
            &PathBuf::from(app_socket),
        ),
        Command::Recipients { keys, action } => {
            let mut out = std::io::stdout().lock();
            match action {
                RecipientsAction::Show => {
                    for recipient in recipients(&keys).context("reading the recipients")? {
                        writeln!(out, "{recipient}")?;
                    }
                }
                RecipientsAction::Set { recipients } => {
                    let parsed = recipients
                        .iter()
                        .map(|text| text.parse::<PqRecipient>())
                        .collect::<Result<Vec<_>, _>>()
                        .context("every recipient must be an age1pq1 recipient")?;
                    set_recipients(&keys, &parsed).context("writing the recipients")?;
                    writeln!(out, "set {} recipient(s)", parsed.len())?;
                }
            }
            Ok(())
        }
        Command::Keymove { state, keys } => {
            let report = keymove(&state, &keys).context("keymove")?;
            writeln!(std::io::stdout().lock(), "{report}")?;
            Ok(())
        }
    }
}

/// SIGTERM and SIGINT with their handlers installed; see `serve`.
struct StopSignals {
    term: tokio::signal::unix::Signal,
    interrupt: tokio::signal::unix::Signal,
}

impl StopSignals {
    /// Installs both handlers. Call it with the runtime entered.
    fn install() -> anyhow::Result<Self> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Self {
            term: signal(SignalKind::terminate()).context("installing the SIGTERM handler")?,
            interrupt: signal(SignalKind::interrupt()).context("installing the SIGINT handler")?,
        })
    }

    async fn wait(&mut self) {
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.interrupt.recv() => {}
        }
    }
}

fn serve(
    keys: &std::path::Path,
    secrets: &std::path::Path,
    admin: &std::path::Path,
    app: &std::path::Path,
) -> anyhow::Result<()> {
    let custody = Arc::new(
        Custody::open(keys)
            .context("opening the keys directory")?
            .with_secrets(secrets)
            .context("opening the secrets directory")?,
    );
    let listing = custody.list_keys();
    for name in &listing.damaged {
        tracing::warn!(file = %name, "damaged keystore entry; it is not used");
    }
    // The handlers go in before the first socket is bound or any line says the
    // signer is serving: a stop at any later time is held until `wait`, so it
    // always reaches `server.shutdown()` and the sockets are removed.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .context("building the signal runtime")?;
    let mut stop = {
        let _entered = runtime.enter();
        StopSignals::install()?
    };
    let admin_listener = bind_socket(admin).context("binding the administration socket")?;
    let app_listener = bind_socket(app).context("binding the application socket")?;
    let server =
        Server::start(&custody, admin_listener, app_listener).context("starting the sockets")?;
    tracing::info!(
        node = %custody.node_did(),
        boot = %custody.boot(),
        app_keys = listing.keys.len(),
        "signer serving"
    );
    runtime.block_on(stop.wait());
    tracing::info!("signer stopping");
    server.shutdown();
    Ok(())
}
