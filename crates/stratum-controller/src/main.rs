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
use std::net::{SocketAddr, ToSocketAddrs as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;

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
    /// Listen address override: `IP:PORT`, `[IPv6]:PORT` or `HOST:PORT`. A host
    /// name is resolved once, at start, and must give exactly one address
    /// (in Compose, the alias of the network that carries the published
    /// port). The address must be loopback unless --bind-private-network
    /// is given.
    #[arg(long)]
    listen: Option<ListenAt>,
    /// Allow --listen to be a non-loopback address, such as the node's
    /// address on one container network.
    ///
    /// For containers, where a published port reaches the container's own
    /// interface and never its loopback. Giving this flag states that the
    /// network namespace is private and the port is published only on the
    /// host's loopback address. It does not make the listener safe on a
    /// namespace that other services share: the listener answers every
    /// peer that can reach the address it is bound to, and the Host check
    /// does not tell peers apart. Bind one network's address (HOST:PORT
    /// with an alias on that network only); an unspecified address
    /// (`0.0.0.0`, `[::]`) binds every network of the namespace and is
    /// warned about. Requests must still name a loopback Host; nothing
    /// else is relaxed. Requires --listen.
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
    /// Private operator broker for signed shared tools. Disabled by default.
    #[arg(long, env = "STRATUM_PROVIDER_SOCKET", requires_all = ["runner_socket", "proxy_socket_dir"])]
    provider_socket: Option<PathBuf>,
    /// Owner-only file holding a secret key (64 hex digits or nsec) with
    /// which every provider dispatch is signed, so a team memory store can
    /// verify the member, generation and operation (`--team-controller`).
    /// Without it the frame sent to the broker is unchanged.
    #[arg(
        long,
        env = "STRATUM_PROVIDER_ATTESTATION_KEY",
        requires = "provider_socket"
    )]
    provider_attestation_key: Option<PathBuf>,
    /// Write a signed checkpoint of the audit log's end into this existing
    /// directory once a day (UTC), as `audit-checkpoint-YYYY-MM-DD.json`.
    /// It is of use on storage another machine holds. Check a log against
    /// one with `stratumd audit verify --checkpoint-file`.
    #[arg(long, env = "STRATUM_AUDIT_CHECKPOINT_DIR")]
    audit_checkpoint_dir: Option<PathBuf>,
    /// Allow private session voice for `REVISION:SPEECH_APP:TRANSCRIPTION_APP`.
    #[arg(long, env = "STRATUM_SESSION_VOICE", requires = "provider_socket")]
    session_voice: Option<stratum_controller::SessionVoice>,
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
    Serve(Box<ServeArgs>),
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
        /// A signed checkpoint file, as `serve --audit-checkpoint-dir`
        /// writes one a day: its signature must be this node's, its name
        /// that of the day it was signed for, and the chain must extend the
        /// position in it.
        #[arg(long, conflicts_with = "checkpoint")]
        checkpoint_file: Option<PathBuf>,
        /// The directory of those files: checks every one, that none is
        /// missing from between them, and names the days without one.
        #[arg(long, conflicts_with_all = ["checkpoint", "checkpoint_file"])]
        checkpoint_dir: Option<PathBuf>,
    },
}

/// Where `--listen` binds: a literal address, or a host name that is
/// resolved once at start.
///
/// The grammar and the rejections mirror the gate's `ProxyListen`: no port,
/// an underscore in the name, a port above 65535, a name of digits and dots
/// only (a malformed IPv4 address) are all refused.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ListenAt {
    /// Bind exactly this address.
    Addr(SocketAddr),
    /// Resolve `host` at start and bind the one address it names.
    Host { host: String, port: u16 },
}

/// Why a `--listen` value did not parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("expected IP:PORT, [IPv6]:PORT or HOST:PORT with a DNS host name")]
struct ListenParseError;

impl FromStr for ListenAt {
    type Err = ListenParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if let Ok(addr) = text.parse::<SocketAddr>() {
            return Ok(Self::Addr(addr));
        }
        let (host, port) = text.rsplit_once(':').ok_or(ListenParseError)?;
        let port: u16 = port.parse().map_err(|_| ListenParseError)?;
        let valid = !host.is_empty()
            && host.len() <= 253
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
            && !host.starts_with(['-', '.'])
            && !host.ends_with(['-', '.'])
            && !host.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        if !valid {
            return Err(ListenParseError);
        }
        Ok(Self::Host {
            host: host.to_owned(),
            port,
        })
    }
}

/// Turns `--listen` into the one address the controller binds, using the
/// system resolver. See [`resolve_listen_with`].
fn resolve_listen(at: &ListenAt, scope: ListenScope) -> Result<SocketAddr> {
    resolve_listen_with(at, scope, |host, port| {
        Ok((host, port).to_socket_addrs()?.collect())
    })
}

/// Turns `--listen` into the one address the controller binds.
///
/// An address is returned as it is: the boot sequence applies the loopback
/// rule to it, as it always has. A host name is looked up through `lookup`
/// and must give exactly one address, which must be loopback unless
/// `scope` is [`ListenScope::PrivateNetwork`]. A name that gave several
/// would leave the choice of network to the resolver's ordering, so it is
/// refused with the count.
fn resolve_listen_with(
    at: &ListenAt,
    scope: ListenScope,
    lookup: impl FnOnce(&str, u16) -> std::io::Result<Vec<SocketAddr>>,
) -> Result<SocketAddr> {
    let (host, port) = match at {
        ListenAt::Addr(addr) => return Ok(*addr),
        ListenAt::Host { host, port } => (host.as_str(), *port),
    };
    let found = lookup(host, port).with_context(|| format!("--listen: resolving {host:?}"))?;
    let addr = match found.as_slice() {
        [] => anyhow::bail!("--listen: {host:?} resolves to no address"),
        [one] => *one,
        many => anyhow::bail!(
            "--listen: {host:?} resolves to {} addresses ({}); it must name exactly one, \
             so give an alias that is on one network only",
            many.len(),
            many.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    if scope == ListenScope::LoopbackOnly && !addr.ip().is_loopback() {
        anyhow::bail!(
            "--listen: {host:?} resolves to {addr}, which is not a loopback address; \
             --bind-private-network states that the network is private"
        );
    }
    Ok(addr)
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
    if let Some(path) = args.provider_socket {
        anyhow::ensure!(
            path.is_absolute(),
            "provider socket requires an absolute path"
        );
        options = options.with_provider_socket(path);
        if let Some(voice) = args.session_voice {
            options = options.with_session_voice(voice);
        }
    }
    if let Some(path) = args.provider_attestation_key {
        anyhow::ensure!(
            path.is_absolute(),
            "provider attestation key requires an absolute path"
        );
        options = options.with_provider_attestation_key(path);
    }
    if let Some(dir) = args.audit_checkpoint_dir {
        anyhow::ensure!(
            dir.is_absolute(),
            "the audit checkpoint directory must be an absolute path"
        );
        options = options.with_audit_checkpoint_dir(dir);
    }
    #[cfg(debug_assertions)]
    if let Some(path) = args.test_clock_file {
        let clock = stratum_controller::FileClock::open(&path)
            .with_context(|| format!("opening test clock file {}", path.display()))?;
        options = options.with_clock(clock);
    }
    if let Some(pods) = pods {
        options = options.with_pods(pods);
    }
    // Resolved here, once, before the runtime and the state lock: a name
    // that is refused binds and locks nothing.
    if let Some(at) = &args.listen {
        options = options.with_listen(resolve_listen(at, scope)?);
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
    let (report, recorded) = stratum_controller::verify_restore_and_record(
        state_dir,
        signer_admin_socket,
        node,
        backup,
        pod_data_dir,
        SystemClock.now(),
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
    if let Some(sequence) = recorded {
        out(&format!(
            "recorded {sequence}: the restore hold can now be released"
        ));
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
    if let Some(record) = &report.owner_record {
        out(&format!("deleted {record}"));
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

/// `audit verify --checkpoint-dir`: prints everything found, and fails when
/// any of it is a problem or there is nothing to hold the log to.
fn verify_checkpoint_dir(state_dir: &Path, dir: &Path) -> Result<ExitCode> {
    let (report, tail) = stratum_controller::audit_verify_dir(state_dir, dir)
        .context("audit verification failed")?;
    out(&format!("audit chain verified; checkpoint {tail}"));
    out(&format!("signed checkpoints {}", report.checkpoints.len()));
    let days = || report.checkpoints.iter().map(|signed| signed.date);
    if let (Some(first), Some(last)) = (days().min(), days().max()) {
        out(&format!("from {first} to {last}"));
    }
    for gap in &report.gaps {
        out(&format!("gap: {gap}"));
    }
    for note in &report.clock {
        out(&format!("clock: {note}"));
    }
    for fork in &report.forks {
        out(&format!("fork: {fork}"));
    }
    for problem in &report.problems {
        out(&format!("problem: {problem}"));
    }
    anyhow::ensure!(
        !report.checkpoints.is_empty(),
        "the directory holds no signed checkpoint of this node"
    );
    anyhow::ensure!(
        report.problems.is_empty() && report.forks.is_empty(),
        "the checkpoints show {} problem(s) and {} fork(s)",
        report.problems.len(),
        report.forks.len()
    );
    Ok(ExitCode::SUCCESS)
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Command::Serve(args) => serve(*args).map(|()| ExitCode::SUCCESS),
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
                    checkpoint_file,
                    checkpoint_dir,
                },
        } => {
            if let Some(dir) = checkpoint_dir {
                return verify_checkpoint_dir(&state_dir, &dir);
            }
            if let Some(file) = checkpoint_file {
                let (kept, tail) = stratum_controller::audit_verify_signed(&state_dir, &file)
                    .context("audit verification failed")?;
                out(&format!(
                    "extends signed checkpoint {} of {}",
                    kept.position, kept.date
                ));
                out(&format!("audit chain verified; checkpoint {tail}"));
                return Ok(ExitCode::SUCCESS);
            }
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

    #[test]
    fn provider_is_opt_in_and_requires_isolated_work() {
        let command = <Cli as clap::CommandFactory>::command();
        let arg = command
            .find_subcommand("serve")
            .expect("serve")
            .get_arguments()
            .find(|arg| arg.get_id() == "provider_socket")
            .expect("provider");
        assert_eq!(
            arg.get_env(),
            Some(std::ffi::OsStr::new("STRATUM_PROVIDER_SOCKET"))
        );
        let none: &[std::ffi::OsString] = &[];
        assert_eq!(arg.get_default_values(), none);
        assert!(Cli::try_parse_from([
            "stratumd",
            "serve",
            "--state-dir",
            "state",
            "--provider-socket",
            "/run/provider/broker.sock"
        ])
        .is_err());
        // The attestation key is opt-in and only means something with a broker.
        let attestation = command
            .find_subcommand("serve")
            .expect("serve")
            .get_arguments()
            .find(|arg| arg.get_id() == "provider_attestation_key")
            .expect("attestation key");
        assert_eq!(attestation.get_default_values(), none);
        assert!(Cli::try_parse_from([
            "stratumd",
            "serve",
            "--state-dir",
            "state",
            "--provider-attestation-key",
            "/run/provider/attest.key"
        ])
        .is_err());
    }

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

    use super::{resolve_listen_with, ListenAt, ListenScope};
    use std::net::{SocketAddr, ToSocketAddrs as _};

    fn listen_of(extra: &[&str]) -> Result<Option<ListenAt>, clap::Error> {
        let mut line = vec!["stratumd", "serve", "--state-dir", "state"];
        line.extend_from_slice(extra);
        Cli::try_parse_from(line).map(|cli| {
            let super::Command::Serve(args) = cli.command else {
                unreachable!("the line names serve")
            };
            args.listen
        })
    }

    /// `--listen` takes an address as before, or `HOST:PORT`; a value that is
    /// neither does not parse.
    #[test]
    fn listen_flag_takes_an_address_or_a_host_name() {
        for (text, want) in [
            (
                "127.0.0.1:7460",
                ListenAt::Addr("127.0.0.1:7460".parse().unwrap()),
            ),
            ("[::1]:7460", ListenAt::Addr("[::1]:7460".parse().unwrap())),
            (
                "0.0.0.0:7460",
                ListenAt::Addr("0.0.0.0:7460".parse().unwrap()),
            ),
            (
                "node-admin-listener:7460",
                ListenAt::Host {
                    host: "node-admin-listener".to_owned(),
                    port: 7460,
                },
            ),
        ] {
            assert_eq!(
                listen_of(&["--listen", text]).expect("parses"),
                Some(want),
                "{text}"
            );
        }
        assert_eq!(listen_of(&[]).expect("default"), None);
        for bad in [
            "node-admin-listener",
            "under_score:7460",
            "x:99999",
            "-x:1",
            "x-:1",
            "1.2.3:4",
        ] {
            assert!(listen_of(&["--listen", bad]).is_err(), "{bad:?} refused");
        }
    }

    fn one(ip: &str) -> impl Fn(&str, u16) -> std::io::Result<Vec<SocketAddr>> + '_ {
        move |_, port| Ok(vec![SocketAddr::new(ip.parse().unwrap(), port)])
    }

    /// An address argument is returned untouched: no lookup is made, and the
    /// loopback rule is left to the boot sequence exactly as before.
    #[test]
    fn an_address_is_not_resolved() {
        let never = |_: &str, _: u16| -> std::io::Result<Vec<SocketAddr>> {
            panic!("no lookup for an address")
        };
        let addr: SocketAddr = "0.0.0.0:7460".parse().unwrap();
        assert_eq!(
            resolve_listen_with(&ListenAt::Addr(addr), ListenScope::LoopbackOnly, never)
                .expect("passes"),
            addr
        );
    }

    /// A name that resolves to one loopback address is used, with no flag.
    #[test]
    fn a_name_resolving_to_loopback_is_used() {
        let at = ListenAt::Host {
            host: "edge".to_owned(),
            port: 7460,
        };
        let got =
            resolve_listen_with(&at, ListenScope::LoopbackOnly, one("127.0.0.2")).expect("ok");
        assert_eq!(got, "127.0.0.2:7460".parse().unwrap());
    }

    /// A name that resolves to nothing is refused, naming the name.
    #[test]
    fn a_name_resolving_to_nothing_is_refused() {
        let at = ListenAt::Host {
            host: "gone.invalid".to_owned(),
            port: 7460,
        };
        let err = resolve_listen_with(&at, ListenScope::PrivateNetwork, |_, _| Ok(Vec::new()))
            .expect_err("refused");
        let text = format!("{err:#}");
        assert!(
            text.contains("gone.invalid") && text.contains("no address"),
            "{text}"
        );
        let err = resolve_listen_with(&at, ListenScope::PrivateNetwork, |_, _| {
            Err(std::io::Error::other("lookup failed"))
        })
        .expect_err("refused");
        assert!(format!("{err:#}").contains("gone.invalid"));
    }

    /// A name that resolves to several addresses is refused, naming the count.
    #[test]
    fn a_name_resolving_to_several_addresses_is_refused() {
        let at = ListenAt::Host {
            host: "edge".to_owned(),
            port: 7460,
        };
        let two = |_: &str, port: u16| {
            Ok(vec![
                SocketAddr::new("127.0.0.1".parse().unwrap(), port),
                SocketAddr::new("::1".parse().unwrap(), port),
            ])
        };
        let err = resolve_listen_with(&at, ListenScope::PrivateNetwork, two).expect_err("refused");
        let text = format!("{err:#}");
        assert!(
            text.contains("edge") && text.contains("2 addresses"),
            "{text}"
        );
    }

    /// A name that resolves to a non-loopback address is refused without
    /// `--bind-private-network` and used with it.
    #[test]
    fn a_non_loopback_name_needs_the_private_network_flag() {
        let at = ListenAt::Host {
            host: "edge".to_owned(),
            port: 7460,
        };
        let err = resolve_listen_with(&at, ListenScope::LoopbackOnly, one("192.0.2.5"))
            .expect_err("refused");
        let text = format!("{err:#}");
        assert!(
            text.contains("edge") && text.contains("--bind-private-network"),
            "{text}"
        );
        let got =
            resolve_listen_with(&at, ListenScope::PrivateNetwork, one("192.0.2.5")).expect("ok");
        assert_eq!(got, "192.0.2.5:7460".parse().unwrap());
    }

    /// The operating system's own resolver is used for a name: `localhost`
    /// gives a loopback address that needs no flag, or, where it gives both
    /// `127.0.0.1` and `::1`, is refused with the count. A host that cannot
    /// resolve it at all skips the case, loudly.
    #[test]
    fn localhost_goes_through_the_system_resolver() {
        let at = ListenAt::Host {
            host: "localhost".to_owned(),
            port: 0,
        };
        let found = ("localhost", 0u16)
            .to_socket_addrs()
            .map_or(0, Iterator::count);
        let result = super::resolve_listen(&at, ListenScope::LoopbackOnly);
        match found {
            0 => eprintln!("skipped: localhost does not resolve on this host"),
            1 => assert!(result.expect("serves").ip().is_loopback()),
            n => {
                let text = format!("{:#}", result.expect_err("refused"));
                assert!(text.contains(&format!("{n} addresses")), "{text}");
            }
        }
        if found > 1 {
            eprintln!("localhost resolves to {found} addresses here: the refusal was checked");
        }
    }
}
