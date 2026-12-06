//! `stratum-memory`: per-tenant MCP memory server over a Unix domain socket,
//! backed by that tenant's dedicated database and role in `RuVector` Postgres
//! (Step 4c / R13).

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio_postgres::{Client, NoTls};

const SERVER_NAME: &str = "stratum-memory";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Parser)]
#[command(
    name = "stratum-memory",
    about = "Per-tenant external memory MCP sidecar backed by RuVector Postgres"
)]
struct Args {
    /// Unix socket path to bind (e.g. /var/lib/stratum-memory/<owner>/memory.sock).
    #[arg(long)]
    socket: PathBuf,
    /// Octal permissions for the Unix socket (default 0666; directory is owner-scoped).
    #[arg(long, default_value = "666")]
    mode: String,
    /// Postgres host (on the internal memory network).
    #[arg(long, env = "STRATUM_MEMORY_PG_HOST", default_value = "ruvector-postgres")]
    pg_host: String,
    /// Postgres port.
    #[arg(long, env = "STRATUM_MEMORY_PG_PORT", default_value_t = 5432)]
    pg_port: u16,
    /// Tenant's dedicated Postgres database name.
    #[arg(long, env = "STRATUM_MEMORY_PG_DB")]
    pg_db: String,
    /// Tenant's dedicated least-privilege Postgres user.
    #[arg(long, env = "STRATUM_MEMORY_PG_USER")]
    pg_user: String,
    /// Path to a 0600 file containing the tenant role's Postgres password.
    #[arg(long, env = "STRATUM_MEMORY_PG_PASSWORD_FILE")]
    pg_password_file: PathBuf,
}

struct MemoryState {
    db: Client,
    pg_db: String,
    ruvector_available: bool,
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

    let ruvector_available = init_schema(&client).await?;
    let state = Arc::new(MemoryState {
        db: client,
        pg_db: args.pg_db,
        ruvector_available,
    });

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
        ruvector = state.ruvector_available,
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

async fn init_schema(db: &Client) -> anyhow::Result<bool> {
    let ruvector_available: bool = db
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'ruvector')",
            &[],
        )
        .await
        .is_ok_and(|row| row.get(0));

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
    Ok(ruvector_available)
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

async fn handle_rpc(
    state: &MemoryState,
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
            match call_tool(state, name, &args).await {
                Ok(payload) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": serde_json::to_string_pretty(&payload).unwrap_or_default() }]
                    }
                }),
                Err(err) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "isError": true,
                        "content": [{ "type": "text", "text": err.to_string() }]
                    }
                }),
            }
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
            "description": "Store or update a durable memory entry in this tenant's isolated RuVector Postgres database.",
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
            "description": "Search this tenant's isolated memory entries by keywords.",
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
            "description": "List recent memory entries in this tenant's database.",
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
            "description": "Report tenant memory database status, entry count, RuVector extension state, and embedding status.",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

async fn call_tool(state: &MemoryState, name: &str, args: &Value) -> anyhow::Result<Value> {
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

async fn tool_retrieve(state: &MemoryState, args: &Value) -> anyhow::Result<Value> {
    let key = req_str(args, "key")?;
    let ns = args
        .get("namespace")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let row = state
        .db
        .query_opt(
            "SELECT namespace, key, value, tags FROM memory_entries WHERE namespace = $1 AND key = $2",
            &[&ns, &key],
        )
        .await?;
    match row {
        Some(r) => Ok(json!({
            "found": true,
            "namespace": r.get::<_, String>(0),
            "key": r.get::<_, String>(1),
            "value": r.get::<_, String>(2),
            "tags": r.get::<_, Vec<String>>(3),
        })),
        None => Ok(json!({ "found": false, "namespace": ns, "key": key })),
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
    Ok(json!({ "count": results.len(), "results": results }))
}

async fn tool_list(state: &MemoryState, args: &Value) -> anyhow::Result<Value> {
    let ns = args.get("namespace").and_then(Value::as_str);
    let limit = args
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(20)
        .clamp(1, 100);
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
    Ok(json!({
        "status": "ok",
        "database": state.pg_db,
        "entries": count,
        "ruvector_extension": state.ruvector_available,
        "embeddings": "degraded (full-text active; no external embedding endpoint configured)"
    }))
}

fn req_str<'a>(args: &'a Value, field: &str) -> anyhow::Result<&'a str> {
    args.get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing required string field '{field}'"))
}
