//! Dedicated team database. The broker alone holds the socket capability.
//! Member sockets and the Agentbox corpus never participate in this path.
//!
//! What is trusted, and by whom it can be reached: the store believes the
//! `actor`, `generation`, `dispatch`, `role`, `space` and `expires_at` of
//! every call, and checks only their form. It cannot verify any of them:
//! the member's NIP-98 signature is checked by the gate and the controller,
//! which pass the owner, generation and dispatch unsigned to an operator
//! broker over `--provider-socket`, and the broker adds the role, space and
//! expiry from its own policy. No such broker ships in this repository.
//! What the store does verify is its peer: [`admit`] refuses a connection
//! from any account other than the one that owns the socket, which is the
//! store's own and must be the broker's, so loosening the socket's mode
//! after start does not let a member assert a role.
use super::{fetch_embedding_with, parse_mode, Args, EmbedLimits, MemoryState, SchemaArg};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    os::unix::fs::{MetadataExt as _, PermissionsExt},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::net::UnixStream;
use tokio_postgres::{Row, Transaction};

/// The account that owns the store's socket: the store's own, since it
/// made the socket. Read once, right after binding.
pub(super) fn socket_owner(path: &Path) -> Result<u32> {
    Ok(std::fs::symlink_metadata(path)
        .context("team store socket")?
        .uid())
}

/// Admits a connection only from `owner`'s account, by the peer
/// credentials the kernel recorded at connect time. Root is refused too
/// unless the store itself runs as root.
pub(super) fn admit(stream: &UnixStream, owner: u32) -> Result<()> {
    let peer = stream
        .peer_cred()
        .context("no peer credentials on the team store socket")?
        .uid();
    ensure!(
        peer == owner,
        "uid {peer} is not the team store's account ({owner}); only the broker running as that account may call it"
    );
    Ok(())
}

pub(super) fn validate(args: &Args, space: &str) -> Result<()> {
    let dir = args.socket.parent().context("missing broker directory")?;
    ensure!(
        space.starts_with("team-")
            && (6..=32).contains(&space.len())
            && space.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'),
        "invalid team space"
    );
    ensure!(
        args.schema != SchemaArg::Agentbox
            && parse_mode(&args.mode)? == 0o600
            && dir.canonicalize()? == dir
            && dir.metadata()?.permissions().mode().trailing_zeros() >= 6,
        "team mode requires a dedicated database, private absolute directory and --mode 600"
    );
    Ok(())
}

pub(super) async fn init(tx: &Transaction<'_>, space: &str, pin: &str) -> Result<()> {
    let tables = tx
        .query(
            "SELECT schemaname, tablename FROM pg_catalog.pg_tables
         WHERE schemaname NOT IN ('pg_catalog','information_schema') ORDER BY tablename",
            &[],
        )
        .await?;
    if tables.is_empty() {
        tx.batch_execute(
            "CREATE TABLE public.team_identity(
                singleton boolean PRIMARY KEY CHECK(singleton),
                space text NOT NULL,
                pin text NOT NULL
            );
            CREATE TABLE public.team_entries(
                id text PRIMARY KEY,
                version text NOT NULL,
                author text NOT NULL,
                generation bigint NOT NULL,
                body text NOT NULL,
                embedding double precision[] NOT NULL CHECK(cardinality(embedding)=384),
                expires timestamptz
            )",
        )
        .await?;
        tx.execute(
            "INSERT INTO public.team_identity VALUES(true,$1,$2)",
            &[&space, &pin],
        )
        .await?;
    } else {
        ensure!(
            tables.len() == 2
                && tables.iter().all(|r| r.get::<_, &str>(0) == "public")
                && tables[0].get::<_, &str>(1) == "team_entries"
                && tables[1].get::<_, &str>(1) == "team_identity",
            "expected an empty or dedicated team database"
        );
        ensure!(
            tx.query_opt(
                "SELECT 1 FROM public.team_identity WHERE singleton AND space=$1 AND pin=$2",
                &[&space, &pin]
            )
            .await?
            .is_some(),
            "team space or embedding identity changed"
        );
    }
    Ok(())
}

pub(super) fn tools() -> Value {
    json!([{"name":"team_memory","description":"Private authenticated broker calls only","inputSchema":{"type":"object","required":["space","actor","generation","role","expires_at","dispatch","op","input"]}}])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    space: String,
    actor: String,
    generation: i64,
    role: String,
    expires_at: i64,
    dispatch: String,
    op: String,
    input: Value,
}

fn hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn entry(row: &Row) -> Value {
    json!({"id":row.get::<_,&str>(0),"version":row.get::<_,&str>(1),"author":row.get::<_,&str>(2),"generation":row.get::<_,i64>(3),"value":row.get::<_,&str>(4)})
}

impl Request {
    fn active(&self) -> Result<()> {
        ensure!(
            i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?
                < self.expires_at,
            "expired grant"
        );
        Ok(())
    }
    fn field(&self, k: &str) -> Result<&str> {
        self.input[k].as_str().context("missing string")
    }
    fn key(&self, k: &str) -> Result<&str> {
        let s = self.field(k)?;
        ensure!(hex(s, 32), "invalid id or version");
        Ok(s)
    }
    fn text(&self, k: &str) -> Result<&str> {
        let text = self.field(k)?;
        ensure!(
            !text.trim().is_empty()
                && text.len() <= 1800
                && !text
                    .chars()
                    .any(|c| c.is_control() && !c.is_ascii_whitespace()),
            "invalid text"
        );
        if k == "value" {
            // Five hits including JSON escapes and attribution must fit a 16 KiB reply.
            ensure!(
                serde_json::to_vec(text)?.len() <= 2402,
                "encoded value too large"
            );
        }
        Ok(text)
    }
    async fn vector(&self, s: &MemoryState, k: &str) -> Result<Vec<f64>> {
        let text = self.text(k)?;
        let vector = fetch_embedding_with(
            s.embed_url.as_deref().context("no embedder")?,
            &s.embed_model,
            Some(text),
            s.embed_fingerprint.as_deref(),
            EmbedLimits::CALL,
        )
        .await?;
        self.active()?;
        Ok(vector)
    }
}

pub(super) async fn call(s: &MemoryState, name: &str, args: Value) -> Result<Value> {
    let r: Request = serde_json::from_value(args)?;
    ensure!(
        name == "team_memory"
            && Some(&r.space) == s.team_space.as_ref()
            && hex(&r.actor, 64)
            && hex(&r.dispatch, 32)
            && r.generation >= 0
            && matches!(r.role.as_str(), "reader" | "contributor" | "curator"),
        "invalid broker call"
    );
    r.active()?;
    let fields: &[&str] = match r.op.as_str() {
        "access" => &[],
        "get" => &["id"],
        "lookup" => &["value"],
        "search" => &["query", "limit"],
        "put" if r.role != "reader" => &["id", "version", "value", "ttl"],
        "delete" if r.role != "reader" => &["id", "version"],
        _ => anyhow::bail!("operation denied"),
    };
    ensure!(
        r.input
            .as_object()
            .context("expected object")?
            .keys()
            .all(|k| fields.contains(&k.as_str())),
        "unexpected field"
    );
    let db = &s.db;
    match r.op.as_str() {
        "access" => Ok(json!({"space":r.space,"role":r.role})),
        "get" => {
            let row = db
                .query_opt(
                    "SELECT id,version,author,generation,body FROM public.team_entries
                 WHERE id=$1 AND (expires IS NULL OR expires>now())",
                    &[&r.key("id")?],
                )
                .await?;
            Ok(json!({"entry":row.as_ref().map(entry)}))
        }
        "lookup" => lookup(s, &r).await,
        "search" => {
            let limit = r
                .input
                .get("limit")
                .map_or(Some(5), Value::as_i64)
                .filter(|n| (1..=5).contains(n))
                .context("invalid limit")?;
            let v = r.vector(s, "query").await?;
            let rows = db.query(
                "SELECT id,version,author,generation,body,
                (SELECT sum(x*y)/sqrt(sum(x*x)*sum(y*y)) FROM unnest(embedding,$1::float8[]) AS pair(x,y)) AS score
                FROM public.team_entries WHERE expires IS NULL OR expires>now() ORDER BY score DESC,id LIMIT $2",
                &[&v, &limit],
            ).await?;
            let hits: Vec<_> = rows
                .iter()
                .map(|row| {
                    let mut hit = entry(row);
                    hit["score"] = json!(row.get::<_, f64>(5));
                    hit
                })
                .collect();
            Ok(json!({"hits":hits}))
        }
        "delete" => {
            let n = db
                .execute(
                    "DELETE FROM public.team_entries WHERE id=$1 AND version=$2
                 AND (expires IS NULL OR expires>now())
                 AND ((author=$3 AND generation=$4) OR $5)
                 AND clock_timestamp()<to_timestamp($6::bigint::float8)",
                    &[
                        &r.key("id")?,
                        &r.key("version")?,
                        &r.actor,
                        &r.generation,
                        &(r.role == "curator"),
                        &r.expires_at,
                    ],
                )
                .await?;
            ensure!(n == 1, "entry unavailable");
            Ok(json!({"deleted":true}))
        }
        _ => put(s, &r).await,
    }
}

async fn lookup(s: &MemoryState, r: &Request) -> Result<Value> {
    // A lost acknowledgement is ambiguous. Never pick among duplicates.
    let rows =
        s.db.query(
            "SELECT id,version FROM public.team_entries
                 WHERE author=$1 AND generation=$2 AND body COLLATE \"C\"=$3
                 AND (expires IS NULL OR expires>now()) LIMIT 2",
            &[&r.actor, &r.generation, &r.text("value")?],
        )
        .await?;
    r.active()?;
    Ok(match rows.as_slice() {
        [] => json!({"match":"none"}),
        [row] => {
            json!({"match":"one","id":row.get::<_, &str>(0),"version":row.get::<_, &str>(1)})
        }
        _ => json!({"match":"multiple"}),
    })
}

async fn put(s: &MemoryState, r: &Request) -> Result<Value> {
    let ttl: Option<i64> = r
        .input
        .get("ttl")
        .map(|v| {
            v.as_i64()
                .filter(|n| (1..=31_536_000).contains(n))
                .context("invalid ttl")
        })
        .transpose()?;
    let update = r.input.get("id").is_some() || r.input.get("version").is_some();
    let (id, version) = if update {
        (r.key("id")?, r.key("version")?)
    } else {
        (r.dispatch.as_str(), "")
    };
    let v = r.vector(s, "value").await?;
    let params: &[&(dyn tokio_postgres::types::ToSql + Sync)] = &[
        &id,
        &r.dispatch,
        &r.actor,
        &r.generation,
        &r.field("value")?,
        &v,
        &ttl,
        &r.expires_at,
        &version,
    ];
    let n = if update {
        s.db.execute(
            "UPDATE public.team_entries SET version=$2,body=$5,embedding=$6,
            expires=now()+$7::bigint*interval '1 second'
            WHERE id=$1 AND author=$3 AND generation=$4 AND version=$9
            AND (expires IS NULL OR expires>now())
            AND clock_timestamp()<to_timestamp($8::bigint::float8)",
            params,
        )
        .await?
    } else {
        s.db.execute(
            "INSERT INTO public.team_entries
             SELECT $1,$2,$3,$4,$5,$6,now()+$7::bigint*interval '1 second'
             WHERE clock_timestamp()<to_timestamp($8::bigint::float8)",
            &params[..8],
        )
        .await?
    };
    ensure!(n == 1, "entry unavailable");
    Ok(json!({"id":id,"version":r.dispatch}))
}

#[cfg(test)]
mod tests {
    use super::{admit, socket_owner};
    use tokio::net::{UnixListener, UnixStream};

    /// The socket's owner, the store's own account, is admitted; any other
    /// account is refused, whatever the socket's mode now allows.
    #[tokio::test]
    async fn only_the_socket_owners_account_may_call_the_team_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("store.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let owner = socket_owner(&path).expect("owner");
        let _client = UnixStream::connect(&path).await.expect("connect");
        let (stream, _) = listener.accept().await.expect("accept");

        admit(&stream, owner).expect("the store's own account is the broker's");
        let refused = admit(&stream, owner.wrapping_add(1)).expect_err("another account");
        assert!(
            refused.to_string().contains("not the team store's account"),
            "{refused}"
        );
    }
}
