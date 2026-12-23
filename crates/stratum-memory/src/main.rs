//! `stratum-memory`: per-tenant MCP memory server over a Unix domain socket,
//! backed by `RuVector` Postgres (Step 4c / R13).
//!
//! Supports both Stratum's standalone per-tenant `memory_entries` schema and
//! shared `AgentBox` `ruvector-postgres` databases (`id`, `value jsonb`,
//! `metadata jsonb`, `embedding ruvector(384)`), with optional OpenAI-compatible
//! `/v1/embeddings` (e.g. local Xinference `bge-small-en-v1.5`) for HNSW vector
//! search.
//!
//! # Schema modes and write policy
//!
//! * `stratum`: this server's own per-tenant table. Reads and writes are allowed.
//! * `agentbox`: a table **shared** with the older, governed memory server. Under
//!   decision D16 it is **read-only** here: `memory_store` and `memory_delete`
//!   are refused before any SQL runs (`success: false`, `isError: true`) and the
//!   message points to the governed memory service. `--unsafe-shared-writes`
//!   (`STRATUM_MEMORY_UNSAFE_SHARED_WRITES`) bypasses the decision; it is
//!   unsupported. `--schema auto` resolves to `agentbox` whenever
//!   `public.memory_entries.embedding` exists.
//!
//! Every tool result carries `"success": true` or `"success": false`.
//!
//! In `agentbox` mode reads also follow two of the governed server's rules:
//! rows whose `metadata.expires_at` (ISO-8601) is not in the future are hidden
//! (absent or unparsable means shown), and the namespace `"*"` means every
//! namespace except the protected list (`ruvnet-kb`, `governance-precedents`;
//! override with `STRATUM_MEMORY_PROTECTED_NAMESPACES`, comma-separated). A
//! protected namespace is still readable when named.
//!
//! # The grant socket
//!
//! `--grant-socket <path>` opens a second listener on the same database
//! connection, for the node's controller alone (Step 4e, memory access from a
//! federated node). It offers `memory_search` and `memory_retrieve` and
//! refuses every other tool before any argument is read. A namespace is
//! required and is never `"*"`; a search returns at most 10 rows, each with a
//! 300-character snippet in place of the value; a retrieve returns at most
//! 3,000 bytes of the value with `truncated` and `value_bytes`. Its mode is
//! `--grant-socket-mode`, 600 by default, and it is never mounted into a
//! workspace. The server refuses to start with it when the schema is
//! `agentbox` and `--own-database` is not set: a shared corpus is not one
//! member's to grant.
//!
//! # Known gaps against the governed server (deliberately not closed)
//!
//! Writes are refused by default, so these matter only with the unsafe flag or
//! for reads: a store can write a row with no embedding when no embedder is
//! configured; an upsert replaces `metadata` wholesale and, without an
//! embedder, keeps the old vector against the new value; delete removes every
//! row for (namespace, key) whatever wrote it; an omitted namespace still reads
//! protected namespaces; none of the
//! governed server's other rules (access control, retention, audit) exist here.

mod compact;
mod guard;
mod identity;
mod team;
mod tenant_vectors;

/// The longest request line a client may send, in bytes. A longer one closes
/// the connection.
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
/// Clients served at once on each socket; the next is closed unanswered.
const MAX_CONNECTIONS: usize = 32;
/// Pause after a failed `accept`, so a descriptor shortage is waited out.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clap::{Parser, ValueEnum};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpStream, UnixListener, UnixStream};
use tokio::sync::Semaphore;
use tokio_postgres::{Client, NoTls};

use guard::{
    admit, admit_grant, effective_protected, grant_retrieve_result, grant_search_result,
    grant_socket_permitted, namespace_bind, require_embedding, tool_result, vector_search_sql,
    writes_enabled, GrantCall, SchemaMode, SharedWrites, GRANT_MAX_LIMIT, NOT_EXPIRED_SQL,
};

const SERVER_NAME: &str = "stratum-memory";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum SchemaArg {
    /// Detect `AgentBox` (`embedding ruvector`) vs Stratum standalone schema.
    Auto,
    /// Stratum standalone per-tenant `memory_entries` table.
    Stratum,
    /// Existing `AgentBox` `ruvector-postgres` `public.memory_entries` table.
    Agentbox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum TenantVectors {
    /// Embed new writes and queries. Leave historical text alone.
    New,
    /// Also index existing visible tenant values before listening. Resumes after interruption.
    Backfill,
}

#[derive(Debug, Parser)]
#[command(
    version,
    name = "stratum-memory",
    about = "Per-tenant external memory MCP sidecar backed by RuVector Postgres"
)]
struct Args {
    /// Use compact Agentbox reads in a read-only shared-schema session.
    #[arg(long, conflicts_with_all=["own_database","unsafe_shared_writes","grant_socket","team_space","tenant_vectors"])]
    compact_search: bool,
    /// Add pinned semantic recall to a standalone tenant. Sends values and queries to the embedder.
    #[arg(long, requires="embed_fingerprint",conflicts_with_all=["team_space","own_database","unsafe_shared_writes"])]
    tenant_vectors: Option<TenantVectors>,
    /// Private broker-only team store. Requires an empty dedicated database and mode 600.
    #[arg(long,requires="embed_fingerprint",conflicts_with_all=["grant_socket","own_database","unsafe_shared_writes"])]
    team_space: Option<String>,
    /// Team mode: the controller's provider attestation key (64 hex digits
    /// or npub). With `--team-grants`, a call is accepted only with the
    /// controller's attestation of its actor, generation, dispatch and
    /// operation, and its role and expiry are narrowed to the member's grant.
    #[arg(long, requires_all = ["team_space", "team_grants"])]
    team_controller: Option<String>,
    /// Team mode: the operator's grants file, JSON
    /// `{"grants":[{"actor","generation","role","expires_at"}]}`, read on
    /// every call. It and its directory must not be writable by the store's
    /// account.
    #[arg(long, requires_all = ["team_space", "team_controller"])]
    team_grants: Option<PathBuf>,
    /// Unix socket path to bind (e.g. `/var/lib/stratum-memory/<owner>/memory.sock`).
    #[arg(long)]
    socket: PathBuf,
    /// Octal permissions for the Unix socket (default 0666; directory is owner-scoped).
    #[arg(long, default_value = "666")]
    mode: String,
    /// Second Unix socket for the node's controller, offering `memory_search`
    /// and `memory_retrieve` only, within a named namespace and with bounded
    /// output (e.g. `/srv/stratum-mg/<owner>/memory-grant.sock`).
    /// Never mount it into a workspace. Refused in the directory of --socket
    /// or below it, which the runner mounts into the workspace, and when the
    /// schema is `agentbox` and `--own-database` is not set.
    #[arg(long)]
    grant_socket: Option<PathBuf>,
    /// Octal permissions for the grant socket (default 0600: the owner alone).
    #[arg(long, default_value = "600", requires = "grant_socket")]
    grant_socket_mode: String,
    /// Postgres host (on the internal memory network).
    #[arg(
        long,
        env = "STRATUM_MEMORY_PG_HOST",
        default_value = "ruvector-postgres"
    )]
    pg_host: String,
    /// Postgres port.
    #[arg(long, env = "STRATUM_MEMORY_PG_PORT", default_value_t = 5432)]
    pg_port: u16,
    /// Postgres database name.
    #[arg(long, env = "STRATUM_MEMORY_PG_DB")]
    pg_db: String,
    /// Postgres user.
    #[arg(long, env = "STRATUM_MEMORY_PG_USER")]
    pg_user: String,
    /// Path to a 0600 file containing the Postgres password.
    #[arg(long, env = "STRATUM_MEMORY_PG_PASSWORD_FILE")]
    pg_password_file: PathBuf,
    /// Table schema mode (`auto`, `stratum`, or `agentbox`).
    #[arg(long, env = "STRATUM_MEMORY_SCHEMA", value_enum, default_value_t = SchemaArg::Auto)]
    schema: SchemaArg,
    /// Optional HTTP OpenAI-compatible embeddings endpoint
    /// (e.g. `http://127.0.0.1:9997/v1/embeddings`).
    #[arg(long, env = "STRATUM_MEMORY_EMBED_URL")]
    embed_url: Option<String>,
    /// Require this effective 384-dimensional model fingerprint on every embedding request.
    #[arg(long, env = "STRATUM_MEMORY_EMBED_FINGERPRINT", requires="embed_url", value_parser=identity::parse_pin)]
    embed_fingerprint: Option<String>,
    /// Embedding model name sent to `--embed-url`.
    #[arg(
        long,
        env = "STRATUM_MEMORY_EMBED_MODEL",
        default_value = "bge-small-en-v1.5"
    )]
    embed_model: String,
    /// `source_type` tag written on inserts in `agentbox` schema mode.
    #[arg(long, env = "STRATUM_MEMORY_SOURCE_TYPE", default_value = "stratum")]
    source_type: String,
    /// Bypass decision D16 and allow `memory_store` / `memory_delete` against the
    /// shared `agentbox` table. Unsupported: the governed memory service is the
    /// supported write route.
    #[arg(
        long,
        env = "STRATUM_MEMORY_UNSAFE_SHARED_WRITES",
        value_parser = clap::builder::FalseyValueParser::new()
    )]
    unsafe_shared_writes: bool,
    /// State that this database is this server's own: nothing else writes it.
    /// A table in the `agentbox` layout is otherwise taken to be a corpus
    /// another server governs and is read-only (decision D16); the layout
    /// alone cannot say who owns it. For a member's private database.
    #[arg(
        long,
        env = "STRATUM_MEMORY_OWN_DATABASE",
        value_parser = clap::builder::FalseyValueParser::new(),
        conflicts_with = "unsafe_shared_writes"
    )]
    own_database: bool,
    /// Comma-separated namespaces that `"*"` excludes in `agentbox` mode
    /// (default `ruvnet-kb,governance-precedents`; an empty value means the default).
    #[arg(
        long,
        env = "STRATUM_MEMORY_PROTECTED_NAMESPACES",
        value_delimiter = ','
    )]
    protected_namespaces: Vec<String>,
}

/// Which socket a connection arrived on. The socket is the caller's role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Surface {
    /// The member's own socket: every tool, under the write policy.
    Member,
    /// The grant socket: two read tools, a named namespace, bounded output.
    Grant,
}

struct MemoryState {
    compact_search: bool,
    tenant_vectors: bool,
    team_space: Option<String>,
    /// Set by `--team-controller` and `--team-grants`.
    team_verifier: Option<team::Verifier>,
    db: Client,
    pg_db: String,
    ruvector_available: bool,
    schema_mode: SchemaMode,
    embed_url: Option<String>,
    embed_fingerprint: Option<String>,
    embed_model: String,
    source_type: String,
    shared_writes: SharedWrites,
    protected_namespaces: Vec<String>,
}

/// SIGTERM and SIGINT, with their handlers already installed when it is made.
/// `main` makes it just before the first socket is bound, so a stop at any later
/// time is held for the accept loop and never kills the process.
struct StopSignals {
    term: tokio::signal::unix::Signal,
    interrupt: tokio::signal::unix::Signal,
}

impl StopSignals {
    fn install() -> std::io::Result<Self> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Self {
            term: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }

    /// Cancel-safe, so the accept loop may select on it.
    async fn wait(&mut self) {
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.interrupt.recv() => {}
        }
    }
}

#[tokio::main]
#[expect(
    clippy::too_many_lines,
    reason = "start-up reads in order: flags, signals, database, sockets, serve loop"
)]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();
    // The checks that need only the paths come first: a refused start leaves
    // no lock file behind, and a grant path that is the member path (one
    // inode, one lock) is told so rather than reported as a served socket.
    check_grant_path(&args)?;
    if let Some(space) = &args.team_space {
        team::validate(&args, space)?;
    }
    let team_verifier = match (&args.team_controller, &args.team_grants) {
        (Some(controller), Some(grants)) => {
            // /proc/self belongs to the process's effective account.
            let store_uid = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata("/proc/self")?);
            Some(team::Verifier::new(controller, grants.clone(), store_uid)?)
        }
        _ => None,
    };
    // Before the database is opened and before any socket path is
    // touched: a second instance must not unlink the sockets a running one
    // serves. Held to the end of `main`, past the removal of the sockets.
    let _locks = lock_sockets(&args)?;
    if let (Some(url), Some(pin)) = (&args.embed_url, &args.embed_fingerprint) {
        fetch_embedding_with(url, &args.embed_model, None, Some(pin), EmbedLimits::CALL).await?;
    }
    let password = std::fs::read_to_string(&args.pg_password_file)?
        .trim()
        .to_owned();
    let mut cfg = tokio_postgres::Config::new();
    cfg.host(&args.pg_host)
        .port(args.pg_port)
        .dbname(&args.pg_db)
        .user(&args.pg_user)
        .password(&password);

    let (mut client, connection) = cfg.connect(NoTls).await?;
    tokio::spawn(async move {
        if let Err(err) = connection.await {
            tracing::error!(error = %err, "postgres connection ended");
        }
    });

    if args.compact_search {
        anyhow::ensure!(
            args.schema != SchemaArg::Stratum,
            "compact search requires an existing shared schema"
        );
        client
            .batch_execute(
                "SET default_transaction_read_only = on; SET search_path = pg_catalog, public",
            )
            .await?;
    }
    // Serialise competing first starts on an empty database, even on different sockets.
    let tx = client.transaction().await?;
    tx.batch_execute("SELECT pg_advisory_xact_lock(1937011309, 1)")
        .await?;
    let (ruvector_available, schema_mode) = if let Some(space) = &args.team_space {
        team::init(
            &tx,
            space,
            args.embed_fingerprint.as_deref().unwrap_or_default(),
        )
        .await?;
        (false, SchemaMode::Stratum)
    } else {
        // The compact reader must never attempt standalone schema creation,
        // even when detection sees an empty database.
        let schema = if args.compact_search {
            SchemaArg::Agentbox
        } else {
            args.schema
        };
        init_schema(&tx, schema).await?
    };
    if args.compact_search {
        compact::validate(&tx).await?;
    }
    if args.tenant_vectors.is_some() {
        anyhow::ensure!(
            schema_mode == SchemaMode::Stratum,
            "tenant vectors require the standalone schema"
        );
        tenant_vectors::init(&tx).await?;
    }
    tx.commit().await?;
    let state = Arc::new(MemoryState {
        compact_search: args.compact_search,
        tenant_vectors: args.tenant_vectors.is_some(),
        team_space: args.team_space,
        team_verifier,
        db: client,
        pg_db: args.pg_db,
        ruvector_available,
        schema_mode,
        embed_url: args.embed_url,
        embed_model: args.embed_model,
        embed_fingerprint: args.embed_fingerprint,
        source_type: args.source_type,
        shared_writes: if args.unsafe_shared_writes {
            SharedWrites::Unsafe
        } else if args.own_database {
            SharedWrites::Owned
        } else {
            SharedWrites::Refused
        },
        protected_namespaces: effective_protected(args.protected_namespaces),
    });
    if args.tenant_vectors == Some(TenantVectors::Backfill) {
        tenant_vectors::backfill(&state).await?;
    }
    if state.schema_mode == SchemaMode::AgentBox && state.shared_writes == SharedWrites::Unsafe {
        tracing::warn!(
            "--unsafe-shared-writes: writes to the shared table are enabled; unsupported"
        );
    }

    // Decided before either socket exists, so a refused start leaves nothing
    // listening.
    if args.grant_socket.is_some() {
        grant_socket_permitted(state.schema_mode, state.shared_writes)
            .map_err(anyhow::Error::msg)?;
    }
    let mode = parse_mode(&args.mode)?;
    let grant_mode = parse_mode(&args.grant_socket_mode)?;

    // Just before the first bind, so the unbounded database connect above
    // keeps the default action: a stop there ends the process at once.
    let mut stop = StopSignals::install()?;
    let listener = bind_socket(&args.socket, mode)?;
    let team_owner = match state.team_space {
        Some(_) => Some(team::socket_owner(&args.socket)?),
        None => None,
    };
    let grant_listener = args
        .grant_socket
        .as_deref()
        .map(|path| bind_socket(path, grant_mode))
        .transpose()?;
    if let Some(path) = &args.grant_socket {
        tracing::info!(
            socket = %path.display(),
            mode = %format_args!("{grant_mode:o}"),
            "grant socket listening: memory_search and memory_retrieve only"
        );
    }
    tracing::info!(
        socket = %args.socket.display(),
        db = %state.pg_db,
        schema = if state.team_space.is_some() { "team" } else {state.schema_mode.as_str()},
        ruvector = state.ruvector_available,
        writes_enabled = writes_enabled(state.schema_mode, state.shared_writes),
        embed_url = state.embed_url.as_deref().unwrap_or("none"),
        "stratum-memory MCP sidecar listening"
    );

    let member_slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let grant_slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        tokio::select! {
            () = stop.wait() => {
                tracing::info!("shutting down stratum-memory");
                break;
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => {
                        if let Some(owner) = team_owner {
                            if let Err(err) = team::admit(&stream, owner) {
                                tracing::warn!(error = %err, "team store connection refused");
                                continue;
                            }
                        }
                        spawn_connection(stream, &state, Surface::Member, &member_slots);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "accept failed; retrying");
                        tokio::time::sleep(ACCEPT_BACKOFF).await;
                    }
                }
            }
            accepted = accept_optional(grant_listener.as_ref()) => {
                match accepted {
                    Ok(stream) => spawn_connection(stream, &state, Surface::Grant, &grant_slots),
                    Err(err) => {
                        tracing::warn!(error = %err, "grant accept failed; retrying");
                        tokio::time::sleep(ACCEPT_BACKOFF).await;
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_file(&args.socket);
    if let Some(path) = &args.grant_socket {
        let _ = std::fs::remove_file(path);
    }
    Ok(())
}

/// Refuses a `--grant-socket` that is the member socket, or in its directory
/// or below it: the runner mounts that directory into the member's workspace.
fn check_grant_path(args: &Args) -> anyhow::Result<()> {
    let Some(grant_socket) = &args.grant_socket else {
        return Ok(());
    };
    if same_path(grant_socket, &args.socket)? {
        anyhow::bail!("--grant-socket must not be the path given to --socket");
    }
    if inside_socket_dir(grant_socket, &args.socket)? {
        anyhow::bail!(
            "--grant-socket must not be in the directory of --socket, or below it: the \
             runner mounts that directory into the member's workspace"
        );
    }
    Ok(())
}

/// Takes `<socket>.lock` for the member socket, and for the grant socket when
/// there is one (it lives in another directory). A lock held by another
/// process ends the process with the documented exit status.
fn lock_sockets(args: &Args) -> anyhow::Result<Vec<stratum_instance_lock::InstanceLock>> {
    use stratum_instance_lock::{lock_path_for, InstanceLock};
    let mut locks = Vec::new();
    for socket in std::iter::once(&args.socket).chain(args.grant_socket.as_ref()) {
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent)?;
        }
        locks.push(InstanceLock::acquire_or_exit(&lock_path_for(socket))?);
    }
    Ok(locks)
}

/// `path` made absolute and resolved as the kernel would: component by
/// component, each existing component canonicalised (symbolic links
/// followed) before a following `..` applies to it. Components that do
/// not exist yet are kept as written, so the socket and its directory
/// need not exist.
fn resolved(path: &Path) -> std::io::Result<PathBuf> {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in std::path::absolute(path)?.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => {
                out.push(name);
                if out.exists() {
                    out = out.canonicalize()?;
                }
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

/// Whether two socket paths name the same file once resolved.
fn same_path(a: &Path, b: &Path) -> std::io::Result<bool> {
    Ok(resolved(a)? == resolved(b)?)
}

/// Whether `grant`, once resolved, lies in the directory of `socket` or
/// below it. The runner mounts the directory holding a member's
/// `memory.sock` into their workspace, so a grant socket there would be
/// reachable from the workspace.
fn inside_socket_dir(grant: &Path, socket: &Path) -> std::io::Result<bool> {
    let socket = resolved(socket)?;
    let Some(dir) = socket.parent() else {
        return Ok(false);
    };
    Ok(resolved(grant)?.starts_with(dir))
}

/// Parses socket permissions written in octal, with or without `0o`.
fn parse_mode(text: &str) -> anyhow::Result<u32> {
    let mode = u32::from_str_radix(text.trim_start_matches("0o"), 8)
        .map_err(|_| anyhow::anyhow!("socket mode must be octal, such as 600: {text}"))?;
    if mode > 0o777 {
        anyhow::bail!("socket mode must be at most 777: {text}");
    }
    Ok(mode)
}

/// Binds a Unix socket at `path`, replacing a stale one, and sets its mode.
///
/// The mode is set after the bind, so between the two the socket has the
/// permissions the process umask gives it. Keep the directory owner-scoped.
fn bind_socket(path: &Path, mode: u32) -> anyhow::Result<UnixListener> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    Ok(listener)
}

/// Accepts on `listener`, or never resolves when there is none.
async fn accept_optional(listener: Option<&UnixListener>) -> std::io::Result<UnixStream> {
    match listener {
        Some(listener) => listener.accept().await.map(|(stream, _)| stream),
        None => std::future::pending().await,
    }
}

fn spawn_connection(
    stream: UnixStream,
    state: &Arc<MemoryState>,
    surface: Surface,
    slots: &Arc<Semaphore>,
) {
    let Ok(permit) = Arc::clone(slots).try_acquire_owned() else {
        tracing::warn!(
            ?surface,
            cap = MAX_CONNECTIONS,
            "too many clients; one closed"
        );
        return;
    };
    let state = Arc::clone(state);
    tokio::spawn(async move {
        if let Err(err) = serve_connection(stream, state, surface).await {
            tracing::debug!(error = %err, ?surface, "memory MCP client closed");
        }
        drop(permit);
    });
}

/// What one capped line read found.
#[derive(Debug, PartialEq, Eq)]
enum LineRead {
    /// The stream ended with nothing more.
    End,
    /// A line, without its newline, is in the buffer.
    Line,
    /// More than the cap arrived with no newline.
    TooLong,
}

/// Reads one `\n`-terminated line into `buf` (cleared first) without ever
/// holding more than `cap` bytes of it: a client cannot grow the buffer by
/// not sending a newline.
async fn read_capped_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    cap: usize,
) -> std::io::Result<LineRead> {
    buf.clear();
    let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
    let read = reader.take(limit).read_until(b'\n', buf).await?;
    if read == 0 {
        return Ok(LineRead::End);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
        return Ok(LineRead::Line);
    }
    if buf.len() > cap {
        return Ok(LineRead::TooLong);
    }
    // The stream ended in the middle of a line: that is the last line.
    Ok(LineRead::Line)
}

async fn init_schema(
    db: &tokio_postgres::Transaction<'_>,
    requested: SchemaArg,
) -> anyhow::Result<(bool, SchemaMode)> {
    let team: bool = db
        .query_one(
            "SELECT to_regclass('public.team_identity') IS NOT NULL
             OR to_regclass('public.team_entries') IS NOT NULL",
            &[],
        )
        .await?
        .get(0);
    anyhow::ensure!(!team, "dedicated team database");
    let ruvector_available: bool = db
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'ruvector')",
            &[],
        )
        .await
        .is_ok_and(|row| row.get(0));

    let has_agentbox_embedding: bool = db
        .query_one(
            "SELECT EXISTS (
                SELECT 1 FROM information_schema.columns
                WHERE table_schema = 'public'
                  AND table_name = 'memory_entries'
                  AND column_name = 'embedding'
             )",
            &[],
        )
        .await?
        .get(0);

    let mode = match requested {
        SchemaArg::Auto => {
            if has_agentbox_embedding {
                SchemaMode::AgentBox
            } else {
                SchemaMode::Stratum
            }
        }
        SchemaArg::Stratum if has_agentbox_embedding => {
            anyhow::bail!("refusing tenant schema changes on an agentbox table")
        }
        SchemaArg::Stratum => SchemaMode::Stratum,
        SchemaArg::Agentbox => SchemaMode::AgentBox,
    };

    if mode == SchemaMode::Stratum {
        db.batch_execute(
            "CREATE TABLE IF NOT EXISTS memory_entries (
                namespace  TEXT NOT NULL DEFAULT 'default',
                key        TEXT NOT NULL,
                value      TEXT NOT NULL,
                tags       TEXT[] NOT NULL DEFAULT '{}',
                created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
                updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
                tsv        tsvector GENERATED ALWAYS AS (
                    to_tsvector('english', coalesce(key, '') || ' ' || coalesce(value, ''))
                ) STORED,
                PRIMARY KEY (namespace, key)
            );
            ALTER TABLE memory_entries ADD COLUMN IF NOT EXISTS expires_at TIMESTAMPTZ;
            CREATE INDEX IF NOT EXISTS memory_entries_tsv_idx ON memory_entries USING GIN (tsv);
            CREATE INDEX IF NOT EXISTS memory_entries_updated_idx ON memory_entries (namespace, updated_at DESC);",
        )
        .await?;
    }
    Ok((ruvector_available, mode))
}

async fn serve_connection(
    stream: UnixStream,
    state: Arc<MemoryState>,
    surface: Surface,
) -> anyhow::Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = Vec::new();
    loop {
        match read_capped_line(&mut reader, &mut line, MAX_LINE_BYTES).await? {
            LineRead::End => break,
            LineRead::TooLong => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {
                        "code": -32600,
                        "message": format!("request line is over {MAX_LINE_BYTES} bytes")
                    }
                });
                write_json_line(&mut write_half, &resp).await?;
                anyhow::bail!("request line over {MAX_LINE_BYTES} bytes");
            }
            LineRead::Line => {}
        }
        let Ok(text) = std::str::from_utf8(&line) else {
            let resp = json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": "parse error: the request is not UTF-8" }
            });
            write_json_line(&mut write_half, &resp).await?;
            continue;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("parse error: {err}") }
                });
                write_json_line(&mut write_half, &resp).await?;
                continue;
            }
        };
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        if id.is_none() {
            // Notification (e.g. notifications/initialized) expects no reply.
            continue;
        }
        let id = id.unwrap_or(Value::Null);
        let resp = handle_rpc(&state, surface, id, method, req.get("params")).await;
        write_json_line(&mut write_half, &resp).await?;
    }
    Ok(())
}

async fn write_json_line(
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    value: &Value,
) -> anyhow::Result<()> {
    let mut line = serde_json::to_string(value)?;
    line.push('\n');
    writer.write_all(line.as_bytes()).await?;
    writer.flush().await?;
    Ok(())
}

async fn handle_rpc(
    state: &MemoryState,
    surface: Surface,
    id: Value,
    method: &str,
    params: Option<&Value>,
) -> Value {
    match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION }
            }
        }),
        "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": match surface {
                Surface::Member if state.team_space.is_some() => team::tools(),
                Surface::Member if state.compact_search => compact::tools(),
                Surface::Member => tool_definitions(state.schema_mode),
                Surface::Grant => grant_tool_definitions(),
            } }
        }),
        "tools/call" => {
            let name = params
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let args = params
                .and_then(|p| p.get("arguments"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            let outcome = match surface {
                Surface::Member if state.team_space.is_some() => {
                    team::call(state, name, args).await
                }
                Surface::Member => call_tool(state, name, &args).await,
                Surface::Grant => call_grant_tool(state, name, &args).await,
            };
            let result = tool_result(outcome);
            json!({ "jsonrpc": "2.0", "id": id, "result": result })
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("method not found: {method}") }
        }),
    }
}

fn tool_definitions(mode: SchemaMode) -> Value {
    let mut tools = json!([
        {
            "name": "memory_store",
            "description": "Store or update a durable memory entry in RuVector Postgres.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string" },
                    "value": { "type": "string" },
                    "namespace": { "type": "string", "default": "default" },
                    "tags": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["key", "value"]
            }
        },
        {
            "name": "memory_search",
            "description": "Search memory entries semantically (when embeddings are enabled) or by keywords.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "namespace": { "type": "string" },
                    "limit": { "type": "integer", "default": 10 }
                },
                "required": ["query"]
            }
        },
        {
            "name": "memory_retrieve",
            "description": "Retrieve one memory entry by exact key and namespace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string" },
                    "namespace": { "type": "string", "default": "default" }
                },
                "required": ["key"]
            }
        },
        {
            "name": "memory_list",
            "description": "List recent memory entries in the connected RuVector database.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "namespace": { "type": "string" },
                    "limit": { "type": "integer", "default": 20 }
                }
            }
        },
        {
            "name": "memory_delete",
            "description": "Delete a memory entry by key and namespace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string" },
                    "namespace": { "type": "string", "default": "default" }
                },
                "required": ["key"]
            }
        },
        {
            "name": "memory_health",
            "description": "Report memory database status, schema mode, entry count, RuVector extension state, and embedding status.",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ]);
    if mode == SchemaMode::Stratum {
        tools[0]["inputSchema"]["properties"]["ttl"] = json!({
            "type":"integer","minimum":1,"maximum":i32::MAX,
            "description":"Seconds until the entry becomes unreadable. Omitting ttl on replacement clears the deadline."
        });
    }
    tools
}

/// The tools the grant socket lists: the two it admits, with the namespace
/// required.
fn grant_tool_definitions() -> Value {
    json!([
        {
            "name": "memory_search",
            "description": "Search one named namespace. Returns at most 10 rows, each with a snippet of the value.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "namespace": { "type": "string" },
                    "limit": { "type": "integer", "default": GRANT_MAX_LIMIT, "maximum": GRANT_MAX_LIMIT }
                },
                "required": ["query", "namespace"]
            }
        },
        {
            "name": "memory_retrieve",
            "description": "Retrieve one entry by exact key from one named namespace. A long value is cut and marked truncated.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string" },
                    "namespace": { "type": "string" }
                },
                "required": ["key", "namespace"]
            }
        }
    ])
}

/// A call on the grant socket. [`admit_grant`] decides first; the tool then
/// runs with the arguments it admitted and no others, and its output is cut
/// to the grant socket's bounds.
async fn call_grant_tool(state: &MemoryState, name: &str, args: &Value) -> anyhow::Result<Value> {
    match admit_grant(name, args)? {
        GrantCall::Search {
            query,
            namespace,
            limit,
        } => {
            let admitted = json!({ "query": query, "namespace": namespace, "limit": limit });
            let raw = tool_search(state, &admitted).await?;
            Ok(grant_search_result(&raw, &namespace))
        }
        GrantCall::Retrieve { key, namespace } => {
            let admitted = json!({ "key": key, "namespace": namespace });
            let raw = tool_retrieve(state, &admitted).await?;
            Ok(grant_retrieve_result(&raw, &namespace, &key))
        }
    }
}

async fn call_tool(state: &MemoryState, name: &str, args: &Value) -> anyhow::Result<Value> {
    // Policy first: a refused call never reaches argument parsing or a query.
    admit(state.schema_mode, state.shared_writes, name)?;
    match name {
        "memory_usage" if state.compact_search => match compact::Usage::read(args)? {
            compact::Usage::Retrieve(input) => tool_retrieve(state, &input).await,
            compact::Usage::List(input) => tool_list(state, &input).await,
            compact::Usage::Search(input) => tool_search(state, &input).await,
        },
        "memory_store" => tool_store(state, args).await,
        "memory_retrieve" => tool_retrieve(state, args).await,
        "memory_search" => tool_search(state, args).await,
        "memory_list" => tool_list(state, args).await,
        "memory_delete" => tool_delete(state, args).await,
        "memory_health" => tool_health(state).await,
        other => anyhow::bail!("unknown tool: {other}"),
    }
}

fn store_ttl(mode: SchemaMode, args: &Value) -> anyhow::Result<Option<i32>> {
    let seconds = match (args.get("ttl"), args.get("ttl_seconds")) {
        (None, None) => return Ok(None),
        (Some(_), Some(_)) => anyhow::bail!("supply only one of ttl and ttl_seconds"),
        (Some(v), None) | (None, Some(v)) => v,
    };
    anyhow::ensure!(
        mode == SchemaMode::Stratum,
        "TTL requires the native tenant schema"
    );
    match seconds.as_i64().and_then(|v| i32::try_from(v).ok()) {
        Some(v) if v > 0 => Ok(Some(v)),
        _ => anyhow::bail!("ttl must be a positive integer number of seconds up to 2147483647"),
    }
}

async fn tool_store(state: &MemoryState, args: &Value) -> anyhow::Result<Value> {
    let key = req_str(args, "key")?;
    let value = req_str(args, "value")?;
    let ttl = store_ttl(state.schema_mode, args)?;
    let ns = args
        .get("namespace")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let tags: Vec<String> = args
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    match state.schema_mode {
        SchemaMode::Stratum => {
            if state.tenant_vectors {
                tenant_vectors::store(state, ns, key, value, &tags, ttl).await?;
            } else {
                state
                .db
                .execute(
                    "INSERT INTO memory_entries (namespace, key, value, tags, expires_at) \
                     VALUES ($1, $2, $3, $4, now() + $5::int * interval '1 second') \
                     ON CONFLICT (namespace, key) DO UPDATE SET \
                       value = EXCLUDED.value, tags = EXCLUDED.tags, expires_at = EXCLUDED.expires_at, updated_at = now()",
                    &[&ns, &key, &value, &tags, &ttl],
                )
                .await?;
            }
            Ok(json!({ "stored": true, "namespace": ns, "key": key }))
        }
        SchemaMode::AgentBox => {
            let id = format!("{}:{ns}:{key}", state.source_type);
            let value_json = encode_jsonb_value(value);
            let metadata_json = if tags.is_empty() {
                "{}".to_owned()
            } else {
                serde_json::to_string(&json!({ "tags": tags }))?
            };
            let embed_input = format!("{ns} {key} {value}");
            // A configured embedder that fails refuses the store; nothing is written.
            let embedding_literal = require_embedding(embed_text(state, &embed_input).await)?;
            let embedded = embedding_literal.is_some();

            if let Some(vec_str) = embedding_literal {
                state
                    .db
                    .execute(
                        "INSERT INTO memory_entries (id, namespace, key, value, source_type, metadata, embedding) \
                         VALUES ($1, $2, $3, $4::text::jsonb, $5, $6::text::jsonb, $7::text::ruvector(384)) \
                         ON CONFLICT (id) DO UPDATE SET \
                           value = EXCLUDED.value, \
                           metadata = EXCLUDED.metadata, \
                           embedding = EXCLUDED.embedding, \
                           updated_at = NOW()",
                        &[&id, &ns, &key, &value_json, &state.source_type, &metadata_json, &vec_str],
                    )
                    .await?;
            } else {
                state
                    .db
                    .execute(
                        "INSERT INTO memory_entries (id, namespace, key, value, source_type, metadata) \
                         VALUES ($1, $2, $3, $4::text::jsonb, $5, $6::text::jsonb) \
                         ON CONFLICT (id) DO UPDATE SET \
                           value = EXCLUDED.value, \
                           metadata = EXCLUDED.metadata, \
                           updated_at = NOW()",
                        &[&id, &ns, &key, &value_json, &state.source_type, &metadata_json],
                    )
                    .await?;
            }
            Ok(json!({
                "stored": true,
                "id": id,
                "namespace": ns,
                "key": key,
                "embedded": embedded,
            }))
        }
    }
}

async fn tool_retrieve(state: &MemoryState, args: &Value) -> anyhow::Result<Value> {
    let key = req_str(args, "key")?;
    let ns = args
        .get("namespace")
        .and_then(Value::as_str)
        .unwrap_or("default");

    match state.schema_mode {
        SchemaMode::Stratum => {
            let row = state
                .db
                .query_opt(
                    "SELECT namespace, key, value, tags FROM memory_entries WHERE namespace = $1 AND key = $2 AND (expires_at IS NULL OR expires_at > now())",
                    &[&ns, &key],
                )
                .await?;
            Ok(match row {
                Some(r) => json!({
                    "found": true,
                    "namespace": r.get::<_, String>(0),
                    "key": r.get::<_, String>(1),
                    "value": r.get::<_, String>(2),
                    "tags": r.get::<_, Vec<String>>(3),
                }),
                None => json!({ "found": false, "namespace": ns, "key": key }),
            })
        }
        SchemaMode::AgentBox => {
            let bind = compact::lookup(state, Some(ns));
            let sql = format!(
                "SELECT namespace, key, value::text, COALESCE(metadata::text, '{{}}'), COALESCE(source_type, '') \
                 FROM memory_entries \
                 WHERE key = $1 AND ($2::text IS NULL OR namespace = $2) \
                   AND NOT (namespace = ANY($3::text[])) AND {NOT_EXPIRED_SQL} \
                 ORDER BY updated_at DESC LIMIT 1"
            );
            let row = state
                .db
                .query_opt(&sql, &[&key, &bind.exact, &bind.exclude])
                .await?;
            Ok(match row {
                Some(r) => {
                    let meta = parse_json_or_null(&r.get::<_, String>(3));
                    if state.compact_search {
                        return Ok(compact::retrieved(state, &r, &meta));
                    }
                    json!({
                        "found": true,
                        "namespace": r.get::<_, String>(0),
                        "key": r.get::<_, String>(1),
                        "value": decode_jsonb_text(&r.get::<_, Option<String>>(2).unwrap_or_default()),
                        "source_type": r.get::<_, String>(4),
                        "metadata": meta,
                    })
                }
                None if state.compact_search => {
                    json!({"action":"retrieve","found":false,"value":null,"namespace":ns,"key":key})
                }
                None => json!({ "found": false, "namespace": ns, "key": key }),
            })
        }
    }
}

async fn tool_search(state: &MemoryState, args: &Value) -> anyhow::Result<Value> {
    let query = req_str(args, "query")?;
    if state.compact_search {
        let opts = compact::Options::read(args)?;
        let raw = tool_search_agentbox(
            state,
            query,
            Some(&opts.namespace),
            opts.limit,
            opts.source_type.as_deref(),
        )
        .await?;
        let mut result = opts.shape(raw, query)?;
        if opts.namespace == "*" {
            result["excluded_namespaces"] = json!(state.protected_namespaces);
        }
        return Ok(result);
    }
    let ns = args.get("namespace").and_then(Value::as_str);
    let limit = args
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(10)
        .clamp(1, 50);

    match state.schema_mode {
        SchemaMode::Stratum => tool_search_stratum(state, query, ns, limit).await,
        SchemaMode::AgentBox => tool_search_agentbox(state, query, ns, limit, None).await,
    }
}

async fn tool_search_stratum(
    state: &MemoryState,
    query: &str,
    ns: Option<&str>,
    limit: i64,
) -> anyhow::Result<Value> {
    let like = format!("%{query}%");
    let rows = if state.tenant_vectors {
        tenant_vectors::search(state, query, ns, limit).await?
    } else if let Some(ns) = ns {
        state
            .db
            .query(
                "SELECT namespace, key, value, tags, \
                        ts_rank(tsv, plainto_tsquery('english', $1))::float8 AS rank \
                 FROM memory_entries \
                 WHERE namespace = $2 AND (expires_at IS NULL OR expires_at > now()) \
                   AND (tsv @@ plainto_tsquery('english', $1) OR key ILIKE $3 OR value ILIKE $3) \
                 ORDER BY rank DESC, updated_at DESC LIMIT $4",
                &[&query, &ns, &like, &limit],
            )
            .await?
    } else {
        state
            .db
            .query(
                "SELECT namespace, key, value, tags, \
                        ts_rank(tsv, plainto_tsquery('english', $1))::float8 AS rank \
                 FROM memory_entries \
                 WHERE (expires_at IS NULL OR expires_at > now()) AND (tsv @@ plainto_tsquery('english', $1) OR key ILIKE $2 OR value ILIKE $2) \
                 ORDER BY rank DESC, updated_at DESC LIMIT $3",
                &[&query, &like, &limit],
            )
            .await?
    };
    let results: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "namespace": r.get::<_, String>(0),
                "key": r.get::<_, String>(1),
                "value": r.get::<_, String>(2),
                "tags": r.get::<_, Vec<String>>(3),
                "score": r.get::<_, f64>(4),
            })
        })
        .collect();
    let mode = if state.tenant_vectors {
        "hybrid"
    } else {
        "fulltext"
    };
    Ok(json!({ "count": results.len(), "mode": mode, "results": results }))
}

async fn tool_search_agentbox(
    state: &MemoryState,
    query: &str,
    ns: Option<&str>,
    limit: i64,
    source: Option<&str>,
) -> anyhow::Result<Value> {
    let bind = namespace_bind(ns, &state.protected_namespaces);
    let scope = format!(
        "($2::text IS NULL OR namespace = $2) AND NOT (namespace = ANY($3::text[])) AND ($5::text IS NULL OR source_type=$5) AND {NOT_EXPIRED_SQL}"
    );
    let prefix = state.compact_search.then(|| compact::prefix(query, 2000));
    if let Some(vec_str) = maybe_embed(state, prefix.as_deref().unwrap_or(query)).await? {
        let sql = vector_search_sql(&bind);
        let rows = state
            .db
            .query(
                &sql,
                &[&vec_str, &bind.exact, &bind.exclude, &limit, &source],
            )
            .await?;
        let results: Vec<Value> = rows
            .into_iter()
            .map(|r| {
                json!({
                    "namespace": r.get::<_, String>(0),
                    "key": r.get::<_, String>(1),
                    "value": compact::value(state, &r.get::<_, Option<String>>(2).unwrap_or_default()),
                    "source_type": r.get::<_, String>(3),
                    "score": r.get::<_, f64>(4),
                })
            })
            .collect();
        return Ok(json!({ "count": results.len(), "mode": "vector-hnsw", "results": results }));
    }

    let like = format!("%{query}%");
    let order = if state.compact_search {
        "created_at"
    } else {
        "updated_at"
    };
    let sql = format!(
        "SELECT namespace, key, value::text, COALESCE(source_type, '') \
         FROM memory_entries \
         WHERE (key ILIKE $1 OR value::text ILIKE $1) AND {scope} \
         ORDER BY {order} DESC LIMIT $4"
    );
    // `$1` is the pattern here; `$2`/`$3` stay the namespace binds shared with the vector query.
    let rows = state
        .db
        .query(&sql, &[&like, &bind.exact, &bind.exclude, &limit, &source])
        .await?;
    let results: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "namespace": r.get::<_, String>(0),
                "key": r.get::<_, String>(1),
                "value": compact::value(state, &r.get::<_, Option<String>>(2).unwrap_or_default()),
                "source_type": r.get::<_, String>(3),
            })
        })
        .collect();
    Ok(json!({ "count": results.len(), "mode": "keyword-fallback", "results": results }))
}

async fn tool_list(state: &MemoryState, args: &Value) -> anyhow::Result<Value> {
    let ns = args.get("namespace").and_then(Value::as_str);
    let limit = args
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(if state.compact_search { 100 } else { 20 })
        .clamp(1, 100);

    match state.schema_mode {
        SchemaMode::Stratum => {
            let rows = if let Some(ns) = ns {
                state
                    .db
                    .query(
                        "SELECT namespace, key, value, tags FROM memory_entries \
                         WHERE namespace = $1 AND (expires_at IS NULL OR expires_at > now()) ORDER BY updated_at DESC LIMIT $2",
                        &[&ns, &limit],
                    )
                    .await?
            } else {
                state
                    .db
                    .query(
                        "SELECT namespace, key, value, tags FROM memory_entries \
                         WHERE expires_at IS NULL OR expires_at > now() ORDER BY updated_at DESC LIMIT $1",
                        &[&limit],
                    )
                    .await?
            };
            let entries: Vec<Value> = rows
                .into_iter()
                .map(|r| {
                    json!({
                        "namespace": r.get::<_, String>(0),
                        "key": r.get::<_, String>(1),
                        "value": r.get::<_, String>(2),
                        "tags": r.get::<_, Vec<String>>(3),
                    })
                })
                .collect();
            Ok(json!({ "count": entries.len(), "entries": entries }))
        }
        SchemaMode::AgentBox => {
            let bind = compact::lookup(state, ns);
            let order = if state.compact_search {
                "created_at"
            } else {
                "updated_at"
            };
            let sql = format!(
                "SELECT namespace, key, value::text, COALESCE(source_type, '') \
                 FROM memory_entries \
                 WHERE ($1::text IS NULL OR namespace = $1) \
                   AND NOT (namespace = ANY($2::text[])) AND {NOT_EXPIRED_SQL} \
                 ORDER BY {order} DESC LIMIT $3"
            );
            let rows = state
                .db
                .query(&sql, &[&bind.exact, &bind.exclude, &limit])
                .await?;
            let entries: Vec<Value> = rows
                .into_iter()
                .map(|r| {
                    json!({
                        "namespace": r.get::<_, String>(0),
                        "key": r.get::<_, String>(1),
                        "value": compact::value(state,&r.get::<_, Option<String>>(2).unwrap_or_default()),
                        "source_type": r.get::<_, String>(3),
                    })
                })
                .collect();
            if state.compact_search {
                return Ok(
                    json!({"action":"list","namespace":bind.exact,"count":entries.len(),"entries":entries,"storage":"ruvector-postgres"}),
                );
            }
            Ok(json!({ "count": entries.len(), "entries": entries }))
        }
    }
}

async fn tool_delete(state: &MemoryState, args: &Value) -> anyhow::Result<Value> {
    let key = req_str(args, "key")?;
    let ns = args
        .get("namespace")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let deleted = state
        .db
        .execute(
            "DELETE FROM memory_entries WHERE namespace = $1 AND key = $2",
            &[&ns, &key],
        )
        .await?;
    Ok(json!({ "deleted": deleted > 0, "namespace": ns, "key": key }))
}

async fn tool_health(state: &MemoryState) -> anyhow::Result<Value> {
    let count_sql = match state.schema_mode {
        SchemaMode::Stratum => {
            "SELECT count(*) FROM memory_entries WHERE expires_at IS NULL OR expires_at > now()"
        }
        SchemaMode::AgentBox => "SELECT count(*) FROM memory_entries",
    };
    let count: i64 = state.db.query_one(count_sql, &[]).await?.get(0);
    // Asked, not assumed: a configured endpoint that does not answer is
    // reported as unreachable, not as active.
    let embeddings = match &state.embed_url {
        Some(url) => {
            match fetch_embedding_with(
                url,
                &state.embed_model,
                None,
                state.embed_fingerprint.as_deref(),
                EmbedLimits::PROBE,
            )
            .await
            {
                Ok(_) => format!("active ({} via {url})", state.embed_model),
                Err(err) => format!("unreachable ({} via {url}: {err})", state.embed_model),
            }
        }
        None => "degraded (full-text/keyword active; no embedding endpoint configured)".to_owned(),
    };
    Ok(json!({
        "status": "ok",
        "database": state.pg_db,
        "schema_mode": state.schema_mode.as_str(),
        "entries": count,
        "ruvector_extension": state.ruvector_available,
        "embeddings": embeddings,
        "compact_search": state.compact_search,
        "tenant_vectors": state.tenant_vectors,
        "tenant_indexed": if state.tenant_vectors { Some(tenant_vectors::indexed(state).await?) } else { None },
        "expected_embedding_fingerprint": state.embed_fingerprint,
        "writes_enabled": writes_enabled(state.schema_mode, state.shared_writes),
        "read_only": !writes_enabled(state.schema_mode, state.shared_writes),
        "unsafe_shared_writes": state.shared_writes == SharedWrites::Unsafe,
        "own_database": state.shared_writes == SharedWrites::Owned,
        "protected_namespaces": if state.schema_mode == SchemaMode::AgentBox {
            json!(state.protected_namespaces)
        } else {
            Value::Null
        },
    }))
}

fn encode_jsonb_value(raw: &str) -> String {
    if serde_json::from_str::<Value>(raw).is_ok() {
        raw.to_owned()
    } else {
        serde_json::to_string(&Value::String(raw.to_owned())).unwrap_or_else(|_| "\"\"".to_owned())
    }
}

fn decode_jsonb_text(raw: &str) -> String {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::String(s)) => s,
        _ => raw.to_owned(),
    }
}

fn parse_json_or_null(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or(Value::Null)
}

/// Embed `text` if an endpoint is configured: `None` when none is, otherwise
/// the vector literal or the failure.
async fn embed_text(state: &MemoryState, text: &str) -> Option<anyhow::Result<String>> {
    let url = state.embed_url.as_deref()?;
    Some(
        fetch_embedding_with(
            url,
            &state.embed_model,
            Some(text),
            state.embed_fingerprint.as_deref(),
            EmbedLimits::CALL,
        )
        .await
        .map(|vec| {
            let mut out = String::with_capacity(vec.len() * 12 + 2);
            out.push('[');
            for (i, v) in vec.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&v.to_string());
            }
            out.push(']');
            out
        }),
    )
}

/// A pinned search must not silently change retrieval mode.
async fn maybe_embed(state: &MemoryState, text: &str) -> anyhow::Result<Option<String>> {
    match embed_text(state, text).await {
        None => Ok(None),
        Some(Ok(vec)) => Ok(Some(vec)),
        Some(Err(err)) if state.embed_fingerprint.is_some() => Err(err),
        Some(Err(err)) => {
            tracing::warn!(error = %err, "embedding request failed; falling back to keyword mode");
            Ok(None)
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct EmbedLimits {
    /// Time to open the connection.
    connect: Duration,
    /// Time for the whole call, connect included.
    total: Duration,
    /// Most response bytes read, head and body together.
    response_bytes: usize,
}

impl EmbedLimits {
    /// A store or a search: an embedding of 4096 numbers is about 100 KB.
    const CALL: Self = Self {
        connect: Duration::from_secs(10),
        total: Duration::from_secs(30),
        response_bytes: 1024 * 1024,
    };
    /// The health probe: short, so a dead endpoint does not stall a health
    /// check.
    const PROBE: Self = Self {
        connect: Duration::from_secs(2),
        total: Duration::from_secs(3),
        response_bytes: 1024 * 1024,
    };
}

/// Minimal HTTP/1.1 POST client for local OpenAI-compatible `/v1/embeddings`
/// endpoints (such as Xinference on `http://127.0.0.1:9997/v1/embeddings`).
async fn fetch_embedding_with(
    url: &str,
    model: &str,
    text: Option<&str>,
    pin: Option<&str>,
    limits: EmbedLimits,
) -> anyhow::Result<Vec<f64>> {
    tokio::time::timeout(
        limits.total,
        fetch_embedding_inner(url, model, text, pin, limits),
    )
    .await
    .map_err(|_| anyhow::anyhow!("embedding endpoint did not answer in {:?}", limits.total))?
}

async fn fetch_embedding_inner(
    url: &str,
    model: &str,
    text: Option<&str>,
    pin: Option<&str>,
    limits: EmbedLimits,
) -> anyhow::Result<Vec<f64>> {
    let stripped = url
        .strip_prefix("http://")
        .ok_or_else(|| anyhow::anyhow!("only http:// embed URLs are supported: {url}"))?;
    let (host_port, path) = match stripped.find('/') {
        Some(idx) => (&stripped[..idx], &stripped[idx..]),
        None => (stripped, "/v1/embeddings"),
    };
    let (input, expected) = match (pin, text) {
        (Some(pin), Some(t)) => (json!([identity::PROBE, t]), identity::Expected::Paired(pin)),
        (Some(pin), None) => (json!(identity::PROBE), identity::Expected::Probe(pin)),
        (None, t) => (json!(t.unwrap_or("health")), identity::Expected::Single),
    };
    let body = serde_json::to_string(&json!({ "model": model, "input": input }))?;
    let req = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: {host_port}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {body}",
        body.len()
    );

    let mut stream = tokio::time::timeout(limits.connect, TcpStream::connect(host_port))
        .await
        .map_err(|_| anyhow::anyhow!("connecting to {host_port} timed out"))??;
    stream.write_all(req.as_bytes()).await?;
    stream.flush().await?;

    let cap = u64::try_from(limits.response_bytes).unwrap_or(u64::MAX);
    let mut raw = Vec::new();
    (&mut stream)
        .take(cap.saturating_add(1))
        .read_to_end(&mut raw)
        .await?;
    if raw.len() > limits.response_bytes {
        anyhow::bail!("embedding response is over {} bytes", limits.response_bytes);
    }
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| anyhow::anyhow!("malformed HTTP response from {url}"))?;
    let head = std::str::from_utf8(&raw[..split])
        .map_err(|_| anyhow::anyhow!("the response head from {url} is not text"))?;
    let body_raw = &raw[split + 4..];
    let status = head.lines().next().unwrap_or("");
    if !status.contains(" 200 ") {
        anyhow::bail!("embedding endpoint returned {status}");
    }
    let decoded;
    let body_bytes: &[u8] = if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        decoded = decode_chunked(body_raw)?;
        &decoded
    } else {
        body_raw
    };
    let parsed: Value = serde_json::from_slice(body_bytes)?;
    identity::decode(&parsed, expected)
}

/// Decodes a chunked body, on bytes: a chunk size counts bytes, and a chunk
/// may end inside a multi-byte character. Every size line must be hex, every
/// chunk must be whole and followed by its CRLF, and the body must end with
/// the zero chunk.
fn decode_chunked(input: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut rem = input;
    loop {
        let eol = rem
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| anyhow::anyhow!("truncated chunked HTTP response"))?;
        let size_line = std::str::from_utf8(&rem[..eol])
            .map_err(|_| anyhow::anyhow!("chunk size is not text"))?;
        let size_text = size_line.split(';').next().unwrap_or("").trim();
        let len = usize::from_str_radix(size_text, 16)
            .map_err(|_| anyhow::anyhow!("chunk size {size_text:?} is not hexadecimal"))?;
        rem = &rem[eol + 2..];
        if len == 0 {
            return Ok(out);
        }
        let data = rem
            .get(..len)
            .ok_or_else(|| anyhow::anyhow!("truncated chunked HTTP response"))?;
        out.extend_from_slice(data);
        rem = rem[len..]
            .strip_prefix(b"\r\n")
            .ok_or_else(|| anyhow::anyhow!("chunk is not followed by CRLF"))?;
    }
}

fn req_str<'a>(args: &'a Value, field: &str) -> anyhow::Result<&'a str> {
    args.get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing required string field '{field}'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ttl_is_explicit_and_only_offered_on_native_tenant_storage() {
        let mode = SchemaMode::Stratum;
        assert_eq!(store_ttl(mode, &json!({})).expect("absent"), None);
        for name in ["ttl", "ttl_seconds"] {
            assert_eq!(
                store_ttl(mode, &json!({(name):42})).expect("seconds"),
                Some(42)
            );
            for bad in [
                json!(null),
                json!(0),
                json!(-1),
                json!(1.2),
                json!("1"),
                json!(2_147_483_648_u64),
            ] {
                assert!(store_ttl(mode, &json!({(name):bad})).is_err());
            }
        }
        assert!(store_ttl(mode, &json!({"ttl":1,"ttl_seconds":2})).is_err());
        assert!(store_ttl(SchemaMode::AgentBox, &json!({"ttl":42})).is_err());
        assert_eq!(
            tool_definitions(mode)[0]["inputSchema"]["properties"]["ttl"]["minimum"],
            1
        );
        assert!(
            tool_definitions(SchemaMode::AgentBox)[0]["inputSchema"]["properties"]
                .get("ttl")
                .is_none()
        );
    }

    const BASE: [&str; 9] = [
        "stratum-memory",
        "--socket",
        "s",
        "--pg-db",
        "d",
        "--pg-user",
        "u",
        "--pg-password-file",
        "p",
    ];

    #[test]
    fn team_requires_pin_and_excludes_other_surfaces() {
        let args = BASE.into_iter().chain([
            "--team-space",
            "team-alpha",
            "--embed-url",
            "http://localhost",
        ]);
        assert!(Args::try_parse_from(args.clone()).is_err());
        let pinned = args.chain(["--embed-fingerprint", "emb1-384-cfcd5063880d0b44"]);
        assert!(Args::try_parse_from(pinned.clone()).is_ok());
        for extra in [
            vec!["--grant-socket", "other"],
            vec!["--own-database"],
            vec!["--unsafe-shared-writes"],
            // The controller key and the grants file come together.
            vec!["--team-controller", "ab"],
            vec!["--team-grants", "/etc/team/grants.json"],
        ] {
            assert!(Args::try_parse_from(pinned.clone().chain(extra)).is_err());
        }
        let verified = pinned.clone().chain([
            "--team-controller",
            "ab",
            "--team-grants",
            "/etc/team/grants.json",
        ]);
        assert!(Args::try_parse_from(verified).is_ok());
        // Neither is accepted outside team mode.
        assert!(Args::try_parse_from(BASE.into_iter().chain([
            "--team-controller",
            "ab",
            "--team-grants",
            "/etc/team/grants.json",
        ]))
        .is_err());
    }

    #[test]
    fn unsafe_flag_defaults_off_and_parses_on() {
        let off = Args::try_parse_from(BASE).expect("base args parse");
        assert!(!off.unsafe_shared_writes, "default is read-only");
        let on = Args::try_parse_from(BASE.into_iter().chain(["--unsafe-shared-writes"]))
            .expect("flag parses");
        assert!(on.unsafe_shared_writes, "flag turns it on");
    }

    #[test]
    fn own_database_defaults_off_parses_on_and_excludes_the_unsafe_flag() {
        let off = Args::try_parse_from(BASE).expect("base args parse");
        assert!(!off.own_database, "default: an agentbox table is not ours");
        let on =
            Args::try_parse_from(BASE.into_iter().chain(["--own-database"])).expect("flag parses");
        assert!(on.own_database && !on.unsafe_shared_writes);
        assert!(
            Args::try_parse_from(
                BASE.into_iter()
                    .chain(["--own-database", "--unsafe-shared-writes"])
            )
            .is_err(),
            "the two statements contradict each other"
        );
    }

    #[test]
    fn protected_namespaces_split_on_commas() {
        let args = Args::try_parse_from(BASE.into_iter().chain(["--protected-namespaces", "a,b"]))
            .expect("parses");
        assert_eq!(args.protected_namespaces, ["a", "b"], "two names");
    }

    /// MG28: the grant socket is off unless asked for, and 600 by default.
    #[test]
    fn mg28_grant_socket_is_optional_and_defaults_to_mode_600() {
        let off = Args::try_parse_from(BASE).expect("base args parse");
        assert_eq!(off.grant_socket, None, "no grant socket by default");
        let on = Args::try_parse_from(BASE.into_iter().chain(["--grant-socket", "g"]))
            .expect("flag parses");
        assert_eq!(on.grant_socket, Some(PathBuf::from("g")), "path");
        assert_eq!(on.grant_socket_mode, "600", "the owner alone by default");
        assert_eq!(
            parse_mode(&on.grant_socket_mode).expect("mode"),
            0o600,
            "0600"
        );
        assert_eq!(on.mode, "666", "the member socket's default is unchanged");
        let wider = Args::try_parse_from(BASE.into_iter().chain([
            "--grant-socket",
            "g",
            "--grant-socket-mode",
            "660",
        ]))
        .expect("mode parses");
        assert_eq!(
            parse_mode(&wider.grant_socket_mode).expect("mode"),
            0o660,
            "0660"
        );
        assert!(
            Args::try_parse_from(BASE.into_iter().chain(["--grant-socket-mode", "660"])).is_err(),
            "a mode without the socket means nothing"
        );
    }

    /// MG28: a grant socket beside the member socket, below its directory,
    /// or reached there through a symbolic link or a `..` detour, would be
    /// in the workspace's mount of that directory and is refused; one in
    /// a directory of its own is not.
    #[test]
    fn a_grant_socket_in_the_member_sockets_directory_is_refused() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let base = dir.path().canonicalize().expect("canonical");
        std::fs::create_dir(base.join("run")).expect("run directory");
        std::os::unix::fs::symlink(base.join("run"), base.join("link")).expect("link");
        // A link into a directory below the socket's, followed by `..`:
        // the kernel follows the link first, so `elsewhere/deep/..` is
        // the socket's directory, not `elsewhere`.
        std::fs::create_dir(base.join("run").join("deep")).expect("deep directory");
        std::fs::create_dir(base.join("elsewhere")).expect("elsewhere directory");
        std::os::unix::fs::symlink(
            base.join("run").join("deep"),
            base.join("elsewhere").join("deep"),
        )
        .expect("deep link");
        let socket = base.join("run").join("memory.sock");
        for inside in [
            base.join("elsewhere")
                .join("deep")
                .join("..")
                .join("memory-grant.sock"),
            base.join("run").join("memory-grant.sock"),
            base.join("run").join("grant").join("memory-grant.sock"),
            base.join("link").join("memory-grant.sock"),
            base.join("other")
                .join("..")
                .join("run")
                .join("memory-grant.sock"),
        ] {
            assert!(
                inside_socket_dir(&inside, &socket).expect("resolves"),
                "{}",
                inside.display()
            );
        }
        for outside in [
            base.join("grant").join("memory-grant.sock"),
            base.join("run-grant").join("memory-grant.sock"),
            base.join("elsewhere").join("memory-grant.sock"),
        ] {
            assert!(
                !inside_socket_dir(&outside, &socket).expect("resolves"),
                "positive control: {}",
                outside.display()
            );
        }
    }

    /// L5: the grant socket may not be the member socket under another
    /// spelling: `./x` and `x`, a `..` detour, or a symbolic link to the
    /// directory.
    #[test]
    fn the_same_socket_under_another_spelling_is_the_same_path() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let base = dir.path().canonicalize().expect("canonical");
        std::fs::create_dir(base.join("run")).expect("run directory");
        std::os::unix::fs::symlink(base.join("run"), base.join("link")).expect("link");
        let socket = base.join("run").join("memory.sock");
        for alias in [
            base.join("run").join(".").join("memory.sock"),
            base.join("run").join("..").join("run").join("memory.sock"),
            base.join("link").join("memory.sock"),
        ] {
            assert!(
                same_path(&socket, &alias).expect("resolves"),
                "{}",
                alias.display()
            );
        }
        assert!(
            same_path(Path::new("./x.sock"), Path::new("x.sock")).expect("resolves"),
            "relative spellings"
        );
        assert!(
            !same_path(&socket, &base.join("run").join("memory-grant.sock")).expect("resolves"),
            "positive control: another file (refused by inside_socket_dir instead)"
        );
        assert!(
            !same_path(&socket, &base.join("other").join("memory.sock")).expect("resolves"),
            "positive control: another directory, not yet made"
        );
    }

    #[test]
    fn socket_modes_are_octal_and_bounded() {
        assert_eq!(parse_mode("666").expect("mode"), 0o666, "octal");
        assert_eq!(parse_mode("0o600").expect("mode"), 0o600, "prefix");
        for bad in ["", "rw", "888", "1777", "-1"] {
            assert!(parse_mode(bad).is_err(), "{bad:?} is refused");
        }
    }

    /// MG28: the socket file itself is created with the mode asked for.
    #[tokio::test]
    async fn mg28_a_bound_socket_has_the_mode_asked_for() {
        use std::os::unix::fs::FileTypeExt as _;

        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("owner").join("memory-grant.sock");
        let first = bind_socket(&path, 0o600).expect("bind");
        let meta = std::fs::metadata(&path).expect("socket exists");
        assert!(meta.file_type().is_socket(), "a socket");
        assert_eq!(meta.permissions().mode() & 0o777, 0o600, "mode 600");

        // A stale socket from an earlier run is replaced.
        drop(first);
        let _again = bind_socket(&path, 0o660).expect("bind over the stale file");
        let mode = std::fs::metadata(&path)
            .expect("socket")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o660, "the new mode");
    }

    /// MG25, at the listing: the grant socket shows two tools, each with the
    /// namespace required; the member socket still shows six.
    #[test]
    fn grant_socket_lists_two_tools_with_the_namespace_required() {
        let names = |tools: &Value| -> Vec<String> {
            tools
                .as_array()
                .expect("tools")
                .iter()
                .map(|tool| tool["name"].as_str().expect("name").to_owned())
                .collect()
        };
        let grant = grant_tool_definitions();
        assert_eq!(
            names(&grant),
            ["memory_search", "memory_retrieve"],
            "only the two reads"
        );
        for tool in grant.as_array().expect("tools") {
            let required = tool["inputSchema"]["required"]
                .as_array()
                .expect("required");
            assert!(
                required.contains(&json!("namespace")),
                "{} requires a namespace",
                tool["name"]
            );
        }
        assert_eq!(
            names(&tool_definitions(SchemaMode::Stratum)).len(),
            6,
            "member socket unchanged"
        );
    }

    #[tokio::test]
    async fn without_a_grant_socket_nothing_is_ever_accepted_on_it() {
        let waited =
            tokio::time::timeout(std::time::Duration::from_millis(20), accept_optional(None)).await;
        assert!(waited.is_err(), "no grant listener: the branch never fires");
    }

    #[test]
    fn jsonb_value_roundtrip() {
        assert_eq!(encode_jsonb_value("hello world"), "\"hello world\"");
        assert_eq!(decode_jsonb_text("\"hello world\""), "hello world");
        assert_eq!(encode_jsonb_value("{\"k\":1}"), "{\"k\":1}");
        assert_eq!(decode_jsonb_text("{\"k\":1}"), "{\"k\":1}");
    }

    #[test]
    fn chunked_decoder_parses_chunks() {
        let decoded = decode_chunked(b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n").unwrap();
        assert_eq!(decoded, b"hello world");
    }

    /// Serves one canned HTTP answer on a local port and returns its URL.
    async fn serve_once(answer: Vec<u8>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = format!(
            "http://{}/v1/embeddings",
            listener.local_addr().expect("addr")
        );
        tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.expect("accept");
            let mut head = [0u8; 1024];
            let _ = conn.read(&mut head).await;
            let _ = conn.write_all(&answer).await;
            let _ = conn.shutdown().await;
        });
        url
    }

    #[tokio::test]
    async fn pinned_http_checks_the_probe_again_on_every_batch() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("address"));
        let endpoint = tokio::spawn(async move {
            for attempt in 0..3 {
                let (stream, _) = listener.accept().await.expect("connection");
                let mut reader = BufReader::new(stream);
                let mut length = None;
                loop {
                    let mut line = String::new();
                    assert!(
                        reader.read_line(&mut line).await.expect("header") > 0,
                        "missing headers"
                    );
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(n) = line.strip_prefix("Content-Length: ") {
                        length = Some(n.trim().parse::<usize>().expect("length"));
                    }
                }
                let mut bytes = vec![0; length.expect("body length")];
                reader.read_exact(&mut bytes).await.expect("read body");
                let body: Value = serde_json::from_slice(&bytes).expect("JSON");
                assert_eq!(body["model"], "renamed");
                let mut probe = [1., 0.].repeat(192);
                if attempt == 2 {
                    probe.swap(0, 1);
                }
                let data = if attempt == 0 {
                    assert_eq!(body["input"], identity::PROBE);
                    json!([{"index":8,"embedding":probe}])
                } else {
                    assert_eq!(body["input"], json!([identity::PROBE, "query"]));
                    json!([{"index":9,"embedding":vec![0.1;384]},{"index":8,"embedding":probe}])
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{}",
                    json!({"data":data})
                );
                reader
                    .get_mut()
                    .write_all(reply.as_bytes())
                    .await
                    .expect("response");
            }
        });
        let call = |text| {
            fetch_embedding_with(
                &url,
                "renamed",
                text,
                Some("emb1-384-cfcd5063880d0b44"),
                EmbedLimits::PROBE,
            )
        };
        call(None).await.expect("matching startup probe");
        assert_eq!(
            call(Some("query")).await.expect("matching batch"),
            vec![0.1; 384]
        );
        let error = call(Some("query")).await.expect_err("swapped model");
        assert!(error.to_string().contains("identity"), "{error}");
        endpoint.await.expect("endpoint assertions");
    }

    fn quick() -> EmbedLimits {
        EmbedLimits {
            connect: Duration::from_millis(500),
            total: Duration::from_millis(500),
            response_bytes: 1024,
        }
    }

    /// A chunk boundary inside a multi-byte character used to panic the
    /// whole process (`panic = "abort"`); it now decodes.
    #[test]
    fn a_chunk_boundary_inside_a_multibyte_character_decodes_without_panicking() {
        let text = "é".as_bytes();
        assert_eq!(text.len(), 2);
        let mut body = Vec::new();
        body.extend_from_slice(b"1\r\n");
        body.push(text[0]);
        body.extend_from_slice(b"\r\n1\r\n");
        body.push(text[1]);
        body.extend_from_slice(b"\r\n0\r\n\r\n");
        assert_eq!(decode_chunked(&body).expect("decodes"), text);
    }

    #[test]
    fn a_malformed_chunked_body_is_an_error() {
        // A chunk larger than the data.
        assert!(decode_chunked(b"ff\r\nshort\r\n0\r\n\r\n").is_err());
        // A size line that is not hexadecimal.
        assert!(decode_chunked(b"zz\r\nhello\r\n0\r\n\r\n").is_err());
        // No CRLF after the data.
        assert!(decode_chunked(b"5\r\nhelloXX0\r\n\r\n").is_err());
        // No zero chunk.
        assert!(decode_chunked(b"5\r\nhello\r\n").is_err());
        // A chunk extension is ignored.
        assert_eq!(
            decode_chunked(b"5;ext=1\r\nhello\r\n0\r\n\r\n").expect("decodes"),
            b"hello"
        );
    }

    #[tokio::test]
    async fn an_embedding_answer_with_a_multibyte_name_split_across_chunks_is_read() {
        let body = json!({"model":"é","data":[{"embedding":vec![0.5;384]}]}).to_string();
        let json = body.as_bytes();
        let cut = json.iter().position(|b| *b == 0xC3).expect("é") + 1;
        let mut answer = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        for part in [&json[..cut], &json[cut..]] {
            answer.extend_from_slice(format!("{:x}\r\n", part.len()).as_bytes());
            answer.extend_from_slice(part);
            answer.extend_from_slice(b"\r\n");
        }
        answer.extend_from_slice(b"0\r\n\r\n");
        let url = serve_once(answer).await;
        let vec = fetch_embedding_with(&url, "m", Some("t"), None, EmbedLimits::CALL)
            .await
            .expect("embedding");
        assert_eq!(vec, [0.5; 384]);
    }

    /// An endpoint that accepts and never answers is given up on.
    #[tokio::test]
    async fn an_embedding_endpoint_that_never_answers_is_given_up_on() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = format!("http://{}/", listener.local_addr().expect("addr"));
        let holder = tokio::spawn(async move {
            let (_held, _) = listener.accept().await.expect("accept");
            std::future::pending::<()>().await;
        });
        let started = std::time::Instant::now();
        let err = fetch_embedding_with(&url, "m", Some("t"), None, quick())
            .await
            .expect_err("times out");
        assert!(err.to_string().contains("did not answer"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));
        holder.abort();
    }

    /// A body over the response cap is refused, not buffered.
    #[tokio::test]
    async fn an_embedding_response_over_the_byte_cap_is_refused() {
        let mut answer = b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\n\r\n".to_vec();
        answer.extend(std::iter::repeat_n(b'a', 4096));
        let url = serve_once(answer).await;
        let err = fetch_embedding_with(&url, "m", Some("t"), None, quick())
            .await
            .expect_err("too large");
        assert!(err.to_string().contains("over 1024 bytes"), "{err}");
    }

    /// The health probe reports an endpoint that does not answer as such.
    #[tokio::test]
    async fn an_unreachable_endpoint_is_an_error_the_health_report_can_show() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = format!("http://{}/", listener.local_addr().expect("addr"));
        drop(listener);
        assert!(fetch_embedding_with(&url, "m", Some("t"), None, quick())
            .await
            .is_err());
    }

    #[tokio::test]
    async fn a_request_line_is_read_up_to_the_cap_and_no_further() {
        async fn read(input: &[u8], cap: usize) -> (LineRead, Vec<u8>) {
            let mut reader = BufReader::new(input);
            let mut buf = Vec::new();
            let outcome = read_capped_line(&mut reader, &mut buf, cap)
                .await
                .expect("read");
            (outcome, buf)
        }
        assert_eq!(
            read(b"abc\nrest", 8).await,
            (LineRead::Line, b"abc".to_vec())
        );
        assert_eq!(read(b"abcd\n", 4).await, (LineRead::Line, b"abcd".to_vec()));
        assert_eq!(read(b"abcde\n", 4).await.0, LineRead::TooLong);
        assert_eq!(
            read(&[b'x'; 100], 4).await.0,
            LineRead::TooLong,
            "no newline"
        );
        assert_eq!(read(b"tail", 8).await, (LineRead::Line, b"tail".to_vec()));
        assert_eq!(read(b"", 8).await.0, LineRead::End);

        // Two lines in turn, the second after the first on one reader.
        let mut reader = BufReader::new(&b"one\ntwo\n"[..]);
        let mut buf = Vec::new();
        for want in [&b"one"[..], b"two"] {
            assert_eq!(
                read_capped_line(&mut reader, &mut buf, 8)
                    .await
                    .expect("read"),
                LineRead::Line
            );
            assert_eq!(buf, want);
        }
        assert_eq!(
            read_capped_line(&mut reader, &mut buf, 8)
                .await
                .expect("read"),
            LineRead::End
        );
    }
}
