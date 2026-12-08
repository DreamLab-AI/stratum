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
//! # Known gaps against the governed server (deliberately not closed)
//!
//! Writes are refused by default, so these matter only with the unsafe flag or
//! for reads: a store can write a row with no embedding when no embedder is
//! configured; an upsert replaces `metadata` wholesale and, without an
//! embedder, keeps the old vector against the new value; delete removes every
//! row for (namespace, key) whatever wrote it; an omitted namespace still reads
//! protected namespaces; none of the
//! governed server's other rules (access control, retention, audit) exist here.

mod guard;

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::Arc;

use clap::{Parser, ValueEnum};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpStream, UnixListener, UnixStream};
use tokio_postgres::{Client, NoTls};

use guard::{
    admit, effective_protected, namespace_bind, require_embedding, tool_result, vector_search_sql,
    writes_enabled, SchemaMode, SharedWrites, NOT_EXPIRED_SQL,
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

#[derive(Debug, Parser)]
#[command(
    version,
    name = "stratum-memory",
    about = "Per-tenant external memory MCP sidecar backed by RuVector Postgres"
)]
struct Args {
    /// Unix socket path to bind (e.g. `/var/lib/stratum-memory/<owner>/memory.sock`).
    #[arg(long)]
    socket: PathBuf,
    /// Octal permissions for the Unix socket (default 0666; directory is owner-scoped).
    #[arg(long, default_value = "666")]
    mode: String,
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

struct MemoryState {
    db: Client,
    pg_db: String,
    ruvector_available: bool,
    schema_mode: SchemaMode,
    embed_url: Option<String>,
    embed_model: String,
    source_type: String,
    shared_writes: SharedWrites,
    protected_namespaces: Vec<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();

    let args = Args::parse();
    let password = std::fs::read_to_string(&args.pg_password_file)?
        .trim()
        .to_owned();
    let mut cfg = tokio_postgres::Config::new();
    cfg.host(&args.pg_host)
        .port(args.pg_port)
        .dbname(&args.pg_db)
        .user(&args.pg_user)
        .password(&password);

    let (client, connection) = cfg.connect(NoTls).await?;
    tokio::spawn(async move {
        if let Err(err) = connection.await {
            tracing::error!(error = %err, "postgres connection ended");
        }
    });

    let (ruvector_available, schema_mode) = init_schema(&client, args.schema).await?;
    let state = Arc::new(MemoryState {
        db: client,
        pg_db: args.pg_db,
        ruvector_available,
        schema_mode,
        embed_url: args.embed_url,
        embed_model: args.embed_model,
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
    if state.schema_mode == SchemaMode::AgentBox && state.shared_writes == SharedWrites::Unsafe {
        tracing::warn!(
            "--unsafe-shared-writes: writes to the shared table are enabled; unsupported"
        );
    }

    if let Some(parent) = args.socket.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if args.socket.exists() {
        let _ = std::fs::remove_file(&args.socket);
    }
    let listener = UnixListener::bind(&args.socket)?;
    let mode = u32::from_str_radix(args.mode.trim_start_matches("0o"), 8)?;
    std::fs::set_permissions(&args.socket, std::fs::Permissions::from_mode(mode))?;
    tracing::info!(
        socket = %args.socket.display(),
        db = %state.pg_db,
        schema = state.schema_mode.as_str(),
        ruvector = state.ruvector_available,
        writes_enabled = writes_enabled(state.schema_mode, state.shared_writes),
        embed_url = state.embed_url.as_deref().unwrap_or("none"),
        "stratum-memory MCP sidecar listening"
    );

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("shutting down stratum-memory");
                break;
            }
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let st = Arc::clone(&state);
                tokio::spawn(async move {
                    if let Err(err) = serve_connection(stream, st).await {
                        tracing::debug!(error = %err, "memory MCP client closed");
                    }
                });
            }
        }
    }
    let _ = std::fs::remove_file(&args.socket);
    Ok(())
}

async fn init_schema(db: &Client, requested: SchemaArg) -> anyhow::Result<(bool, SchemaMode)> {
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
        .await
        .is_ok_and(|row| row.get(0));

    let mode = match requested {
        SchemaArg::Auto => {
            if has_agentbox_embedding {
                SchemaMode::AgentBox
            } else {
                SchemaMode::Stratum
            }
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
            CREATE INDEX IF NOT EXISTS memory_entries_tsv_idx ON memory_entries USING GIN (tsv);
            CREATE INDEX IF NOT EXISTS memory_entries_updated_idx ON memory_entries (namespace, updated_at DESC);",
        )
        .await?;
    }
    Ok((ruvector_available, mode))
}

async fn serve_connection(stream: UnixStream, state: Arc<MemoryState>) -> anyhow::Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut lines = BufReader::new(read_half).lines();
    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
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
        let resp = handle_rpc(&state, id.unwrap_or(Value::Null), method, req.get("params")).await;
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

async fn handle_rpc(state: &MemoryState, id: Value, method: &str, params: Option<&Value>) -> Value {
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
            "result": { "tools": tool_definitions() }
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
            let result = tool_result(call_tool(state, name, &args).await);
            json!({ "jsonrpc": "2.0", "id": id, "result": result })
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("method not found: {method}") }
        }),
    }
}

fn tool_definitions() -> Value {
    json!([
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
    ])
}

async fn call_tool(state: &MemoryState, name: &str, args: &Value) -> anyhow::Result<Value> {
    // Policy first: a refused call never reaches argument parsing or a query.
    admit(state.schema_mode, state.shared_writes, name)?;
    match name {
        "memory_store" => tool_store(state, args).await,
        "memory_retrieve" => tool_retrieve(state, args).await,
        "memory_search" => tool_search(state, args).await,
        "memory_list" => tool_list(state, args).await,
        "memory_delete" => tool_delete(state, args).await,
        "memory_health" => tool_health(state).await,
        other => anyhow::bail!("unknown tool: {other}"),
    }
}

async fn tool_store(state: &MemoryState, args: &Value) -> anyhow::Result<Value> {
    let key = req_str(args, "key")?;
    let value = req_str(args, "value")?;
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
            state
                .db
                .execute(
                    "INSERT INTO memory_entries (namespace, key, value, tags) \
                     VALUES ($1, $2, $3, $4) \
                     ON CONFLICT (namespace, key) DO UPDATE SET \
                       value = EXCLUDED.value, tags = EXCLUDED.tags, updated_at = now()",
                    &[&ns, &key, &value, &tags],
                )
                .await?;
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
                    "SELECT namespace, key, value, tags FROM memory_entries WHERE namespace = $1 AND key = $2",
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
            let bind = namespace_bind(Some(ns), &state.protected_namespaces);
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
                    json!({
                        "found": true,
                        "namespace": r.get::<_, String>(0),
                        "key": r.get::<_, String>(1),
                        "value": decode_jsonb_text(&r.get::<_, Option<String>>(2).unwrap_or_default()),
                        "source_type": r.get::<_, String>(4),
                        "metadata": meta,
                    })
                }
                None => json!({ "found": false, "namespace": ns, "key": key }),
            })
        }
    }
}

async fn tool_search(state: &MemoryState, args: &Value) -> anyhow::Result<Value> {
    let query = req_str(args, "query")?;
    let ns = args.get("namespace").and_then(Value::as_str);
    let limit = args
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(10)
        .clamp(1, 50);

    match state.schema_mode {
        SchemaMode::Stratum => tool_search_stratum(state, query, ns, limit).await,
        SchemaMode::AgentBox => tool_search_agentbox(state, query, ns, limit).await,
    }
}

async fn tool_search_stratum(
    state: &MemoryState,
    query: &str,
    ns: Option<&str>,
    limit: i64,
) -> anyhow::Result<Value> {
    let like = format!("%{query}%");
    let rows = if let Some(ns) = ns {
        state
            .db
            .query(
                "SELECT namespace, key, value, tags, \
                        ts_rank(tsv, plainto_tsquery('english', $1))::float8 AS rank \
                 FROM memory_entries \
                 WHERE namespace = $2 \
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
                 WHERE tsv @@ plainto_tsquery('english', $1) OR key ILIKE $2 OR value ILIKE $2 \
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
    Ok(json!({ "count": results.len(), "mode": "fulltext", "results": results }))
}

async fn tool_search_agentbox(
    state: &MemoryState,
    query: &str,
    ns: Option<&str>,
    limit: i64,
) -> anyhow::Result<Value> {
    let bind = namespace_bind(ns, &state.protected_namespaces);
    let scope = format!(
        "($2::text IS NULL OR namespace = $2) AND NOT (namespace = ANY($3::text[])) AND {NOT_EXPIRED_SQL}"
    );
    if let Some(vec_str) = maybe_embed(state, query).await {
        let sql = vector_search_sql(&bind);
        let rows = state
            .db
            .query(&sql, &[&vec_str, &bind.exact, &bind.exclude, &limit])
            .await?;
        let results: Vec<Value> = rows
            .into_iter()
            .map(|r| {
                json!({
                    "namespace": r.get::<_, String>(0),
                    "key": r.get::<_, String>(1),
                    "value": decode_jsonb_text(&r.get::<_, Option<String>>(2).unwrap_or_default()),
                    "source_type": r.get::<_, String>(3),
                    "score": r.get::<_, f64>(4),
                })
            })
            .collect();
        return Ok(json!({ "count": results.len(), "mode": "vector-hnsw", "results": results }));
    }

    let like = format!("%{query}%");
    let sql = format!(
        "SELECT namespace, key, value::text, COALESCE(source_type, '') \
         FROM memory_entries \
         WHERE (key ILIKE $1 OR value::text ILIKE $1) AND {scope} \
         ORDER BY updated_at DESC LIMIT $4"
    );
    // `$1` is the pattern here; `$2`/`$3` stay the namespace binds shared with the vector query.
    let rows = state
        .db
        .query(&sql, &[&like, &bind.exact, &bind.exclude, &limit])
        .await?;
    let results: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "namespace": r.get::<_, String>(0),
                "key": r.get::<_, String>(1),
                "value": decode_jsonb_text(&r.get::<_, Option<String>>(2).unwrap_or_default()),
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
        .unwrap_or(20)
        .clamp(1, 100);

    match state.schema_mode {
        SchemaMode::Stratum => {
            let rows = if let Some(ns) = ns {
                state
                    .db
                    .query(
                        "SELECT namespace, key, value, tags FROM memory_entries \
                         WHERE namespace = $1 ORDER BY updated_at DESC LIMIT $2",
                        &[&ns, &limit],
                    )
                    .await?
            } else {
                state
                    .db
                    .query(
                        "SELECT namespace, key, value, tags FROM memory_entries \
                         ORDER BY updated_at DESC LIMIT $1",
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
            let bind = namespace_bind(ns, &state.protected_namespaces);
            let sql = format!(
                "SELECT namespace, key, value::text, COALESCE(source_type, '') \
                 FROM memory_entries \
                 WHERE ($1::text IS NULL OR namespace = $1) \
                   AND NOT (namespace = ANY($2::text[])) AND {NOT_EXPIRED_SQL} \
                 ORDER BY updated_at DESC LIMIT $3"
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
                        "value": decode_jsonb_text(&r.get::<_, Option<String>>(2).unwrap_or_default()),
                        "source_type": r.get::<_, String>(3),
                    })
                })
                .collect();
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
    let count: i64 = state
        .db
        .query_one("SELECT count(*) FROM memory_entries", &[])
        .await?
        .get(0);
    let embeddings = match &state.embed_url {
        Some(url) => format!("active ({} via {url})", state.embed_model),
        None => "degraded (full-text/keyword active; no embedding endpoint configured)".to_owned(),
    };
    Ok(json!({
        "status": "ok",
        "database": state.pg_db,
        "schema_mode": state.schema_mode.as_str(),
        "entries": count,
        "ruvector_extension": state.ruvector_available,
        "embeddings": embeddings,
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
        fetch_embedding_http(url, &state.embed_model, text)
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

/// Search-side embedding: a failure falls back to keyword mode.
async fn maybe_embed(state: &MemoryState, text: &str) -> Option<String> {
    match embed_text(state, text).await? {
        Ok(vec) => Some(vec),
        Err(err) => {
            tracing::warn!(error = %err, "embedding request failed; falling back to keyword mode");
            None
        }
    }
}

/// Minimal HTTP/1.1 POST client for local OpenAI-compatible `/v1/embeddings`
/// endpoints (such as Xinference on `http://127.0.0.1:9997/v1/embeddings`).
async fn fetch_embedding_http(url: &str, model: &str, text: &str) -> anyhow::Result<Vec<f64>> {
    let stripped = url
        .strip_prefix("http://")
        .ok_or_else(|| anyhow::anyhow!("only http:// embed URLs are supported: {url}"))?;
    let (host_port, path) = match stripped.find('/') {
        Some(idx) => (&stripped[..idx], &stripped[idx..]),
        None => (stripped, "/v1/embeddings"),
    };
    let body = serde_json::to_string(&json!({ "model": model, "input": text }))?;
    let req = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: {host_port}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {body}",
        body.len()
    );

    let mut stream = TcpStream::connect(host_port).await?;
    stream.write_all(req.as_bytes()).await?;
    stream.flush().await?;

    let mut raw_bytes = Vec::new();
    stream.read_to_end(&mut raw_bytes).await?;
    let text_resp = String::from_utf8(raw_bytes)?;
    let (head, body_raw) = text_resp
        .split_once("\r\n\r\n")
        .ok_or_else(|| anyhow::anyhow!("malformed HTTP response from {url}"))?;
    let status = head.lines().next().unwrap_or("");
    if !status.contains(" 200 ") {
        anyhow::bail!("embedding endpoint returned {status}");
    }
    let body_json = if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        decode_chunked(body_raw)?
    } else {
        body_raw.to_owned()
    };
    let parsed: Value = serde_json::from_str(&body_json)?;
    let arr = parsed
        .pointer("/data/0/embedding")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow::anyhow!("missing data[0].embedding in response"))?;
    let mut vec = Vec::with_capacity(arr.len());
    for v in arr {
        let f = v
            .as_f64()
            .ok_or_else(|| anyhow::anyhow!("non-numeric embedding value"))?;
        vec.push(f);
    }
    Ok(vec)
}

fn decode_chunked(input: &str) -> anyhow::Result<String> {
    let mut out = String::new();
    let mut rem = input;
    while let Some((len_line, after_len)) = rem.split_once("\r\n") {
        let len = usize::from_str_radix(len_line.trim(), 16)?;
        if len == 0 {
            break;
        }
        if after_len.len() < len {
            anyhow::bail!("truncated chunked HTTP response");
        }
        out.push_str(&after_len[..len]);
        rem = after_len[len..].strip_prefix("\r\n").unwrap_or("");
    }
    Ok(out)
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

    #[test]
    fn jsonb_value_roundtrip() {
        assert_eq!(encode_jsonb_value("hello world"), "\"hello world\"");
        assert_eq!(decode_jsonb_text("\"hello world\""), "hello world");
        assert_eq!(encode_jsonb_value("{\"k\":1}"), "{\"k\":1}");
        assert_eq!(decode_jsonb_text("{\"k\":1}"), "{\"k\":1}");
    }

    #[test]
    fn chunked_decoder_parses_chunks() {
        let decoded = decode_chunked("5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n").unwrap();
        assert_eq!(decoded, "hello world");
    }
}
