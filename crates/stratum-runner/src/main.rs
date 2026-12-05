//! `stratum-runner`: serves `runner.sock` in front of the tenant daemon,
//! or normalises a `docker inspect` document.
//!
//! - `stratum-runner serve`: checks the daemon (live-restore off, cgroup
//!   v2 with the systemd driver, seccomp) and refuses to start otherwise,
//!   then serves the runner socket until SIGTERM or SIGINT.
//! - `stratum-runner normalise-profile`: reads `docker inspect` JSON on
//!   standard input and prints the normalised profile (`job/1`), which
//!   never includes `Config.Env`. The host trial uses it so that no
//!   evidence file can carry a lease secret.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{bail, Context};
use clap::{Parser, Subcommand};
use stratum_node_core::DidNostr;
use stratum_runner::cgroup::FsCgroupReader;
use stratum_runner::docker::DockerBackend;
use stratum_runner::profile::normalise;
use stratum_runner::server::{bind_socket, serve};
use stratum_runner::service::{Runner, RunnerConfig};
use stratum_runner::validate::Ceilings;
use stratum_work_wire::runner::RUNNER_SOCKET_PATH;

#[derive(Debug, Parser)]
#[command(name = "stratum-runner", version, about = "The Stratum runner")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Serve runner.sock in front of the tenant daemon.
    Serve(ServeArgs),
    /// Read `docker inspect` JSON on stdin and print the normalised profile,
    /// without `Config.Env`.
    NormaliseProfile,
}

#[derive(Debug, clap::Args)]
struct ServeArgs {
    /// The runner socket to bind (mode 0660 after bind).
    #[arg(long, default_value = RUNNER_SOCKET_PATH)]
    socket: PathBuf,
    /// The tenant daemon's API socket.
    #[arg(long, default_value = "/var/run/docker.sock")]
    docker_socket: PathBuf,
    /// The node DID, `did:nostr:<64 hex>`; every container carries it.
    #[arg(long)]
    node: DidNostr,
    /// The lease bridge directory, as the tenant daemon resolves it.
    #[arg(long)]
    lease_bridge: String,
    /// The read-only mount of the tenant user manager's container slice.
    #[arg(long, default_value = "/sys/fs/cgroup-tenant")]
    cgroup_root: PathBuf,
    /// The CPU ceiling, whole CPUs.
    #[arg(long, default_value_t = 4)]
    max_cpus: u32,
    /// The memory ceiling, bytes.
    #[arg(long, default_value_t = 4_294_967_296)]
    max_memory_bytes: u64,
    /// The process ceiling.
    #[arg(long, default_value_t = 512)]
    max_pids: u64,
    /// The `/tmp` ceiling, bytes.
    #[arg(long, default_value_t = 1_073_741_824)]
    max_tmp_bytes: u64,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::NormaliseProfile => normalise_profile(),
        Command::Serve(args) => {
            tracing_subscriber::fmt()
                .with_writer(io::stderr)
                .with_target(false)
                .init();
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .context("start the async runtime")?;
            runtime.block_on(run(args))
        }
    }
}

fn normalise_profile() -> anyhow::Result<()> {
    let mut input = Vec::new();
    io::stdin()
        .read_to_end(&mut input)
        .context("read standard input")?;
    // The input holds `Config.Env`; no error below quotes it.
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&input) else {
        bail!("standard input is not JSON");
    };
    let profile = normalise(&value).context("normalise the inspect document")?;
    let text = serde_json::to_string_pretty(&profile).context("write the profile")?;
    let mut out = io::stdout().lock();
    writeln!(out, "{text}").context("write standard output")?;
    Ok(())
}

async fn run(args: ServeArgs) -> anyhow::Result<()> {
    let cpus_milli = args
        .max_cpus
        .checked_mul(1000)
        .context("--max-cpus is too large")?;
    let ceilings = Ceilings {
        cpus_milli,
        memory_bytes: args.max_memory_bytes,
        pids: args.max_pids,
        tmp_bytes: args.max_tmp_bytes,
    };
    if ceilings.cpus_milli == 0
        || ceilings.memory_bytes == 0
        || ceilings.pids == 0
        || ceilings.tmp_bytes == 0
    {
        bail!("every ceiling must be above zero");
    }
    if !args.cgroup_root.is_dir() {
        bail!(
            "the cgroup slice mount {} is not a directory",
            args.cgroup_root.display()
        );
    }
    let backend = DockerBackend::connect(&args.docker_socket)
        .context("the tenant daemon socket is missing")?;
    let config = RunnerConfig {
        node: args.node,
        lease_bridge: args.lease_bridge,
        ceilings,
    };
    let runner = Runner::start(config, backend, FsCgroupReader::new(args.cgroup_root))
        .await
        .context("the runner refuses to start")?;
    let runner = Arc::new(runner);
    let listener =
        bind_socket(&args.socket).with_context(|| format!("bind {}", args.socket.display()))?;
    tracing::info!(
        node = %runner.node(),
        boot = %runner.boot(),
        socket = %args.socket.display(),
        "runner serving"
    );
    serve(listener, runner, shutdown())
        .await
        .context("serve the runner socket")?;
    tracing::info!("runner stopped");
    Ok(())
}

async fn shutdown() {
    let mut term = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(term) => term,
        Err(err) => {
            tracing::warn!(error = %err, "no SIGTERM handler; stopping on SIGINT only");
            let _ = tokio::signal::ctrl_c().await;
            return;
        }
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
