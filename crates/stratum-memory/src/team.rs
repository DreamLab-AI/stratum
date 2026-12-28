//! Dedicated team database. The broker alone holds the socket capability.
//! Member sockets and the shared governed corpus never participate in this path.
//!
//! What is trusted, and by whom it can be reached. The store verifies its
//! peer: [`admit`] refuses a connection from any account other than the one
//! that owns the socket, which is the store's own and must be the broker's,
//! so loosening the socket's mode after start does not let a member in.
//!
//! Without `--team-controller` and `--team-grants` the store believes the
//! `actor`, `generation`, `dispatch`, `role` and `expires_at` of every call
//! and checks only their form: the member's NIP-98 signature is checked by
//! the gate and the controller, which pass the owner, generation and
//! dispatch to an operator broker over `--provider-socket`, and the broker
//! adds the role and expiry from its own policy. No broker ships here.
//!
//! With both set, [`Verifier`] takes the identity from what the host side
//! verifies instead: the `actor`, `generation`, `dispatch` and `op` must be
//! the ones the controller signed in the call's `attestation`
//! ([`stratum_work_wire::attest`]), fresh and not seen before, and the role
//! and expiry are narrowed to the member's grant in an operator file the
//! store's own account cannot write. The broker's `role` and `expires_at`
//! become upper bounds; they can lower what a member may do, never raise it.
use super::{fetch_embedding_with, parse_mode, Args, EmbedLimits, MemoryState, SchemaArg};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::Read as _,
    os::unix::fs::{MetadataExt as _, PermissionsExt},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use stratum_node_core::{DidNostr, UnixTime};
use stratum_work_wire::attest;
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

/// The largest grants file read, in bytes.
const MAX_GRANTS_BYTES: u64 = 1024 * 1024;

/// One member's grant in the operator's grants file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    actor: String,
    generation: u64,
    role: String,
    expires_at: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grants {
    grants: Vec<Grant>,
}

fn rank(role: &str) -> Option<u8> {
    match role {
        "reader" => Some(0),
        "contributor" => Some(1),
        "curator" => Some(2),
        _ => None,
    }
}

/// Checks a team call's identity against the controller's attestation and
/// the operator's grants (`--team-controller`, `--team-grants`).
pub(super) struct Verifier {
    controller: DidNostr,
    grants: PathBuf,
    store_uid: u32,
    /// Dispatches accepted within the attestation window, with their time.
    seen: Mutex<HashMap<String, u64>>,
    /// When this process started, in Unix seconds. `seen` is not
    /// persisted, so an attestation the previous process could have
    /// accepted is refused: see [`Verifier::authorise`].
    started: u64,
}

impl Verifier {
    /// Takes the controller's key (hex or npub) and the grants file, which
    /// must be readable now and not writable by `store_uid`, the store's
    /// own account (and so the broker's).
    pub(super) fn new(controller: &str, grants: PathBuf, store_uid: u32) -> Result<Self> {
        let controller = DidNostr::from_hex(controller)
            .or_else(|_| DidNostr::from_npub(controller))
            .map_err(|_| anyhow::anyhow!("--team-controller is not a public key"))?;
        let v = Self {
            controller,
            grants,
            store_uid,
            seen: Mutex::new(HashMap::new()),
            started: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        };
        v.load()?;
        Ok(v)
    }

    /// Reads the grants file, refusing one the store's account could have
    /// written: owned by it, writable by group or others, or in a directory
    /// that is. A symbolic link is refused, and the file opened is the one
    /// checked.
    fn load(&self) -> Result<Vec<Grant>> {
        let path = &self.grants;
        let safe = |m: &std::fs::Metadata| m.uid() != self.store_uid && m.mode() & 0o022 == 0;
        let dir = path.parent().context("grants file has no directory")?;
        ensure!(
            path.is_absolute() && safe(&std::fs::metadata(dir).context("grants directory")?),
            "team grants directory must be absolute and not writable by the store's account"
        );
        let link = std::fs::symlink_metadata(path).context("team grants file")?;
        ensure!(
            link.file_type().is_file() && safe(&link),
            "team grants file must be a regular file the store's account cannot write"
        );
        let file = std::fs::File::open(path).context("team grants file")?;
        let open = file.metadata()?;
        ensure!(
            (open.dev(), open.ino()) == (link.dev(), link.ino()),
            "team grants file changed while it was opened"
        );
        let mut bytes = Vec::new();
        file.take(MAX_GRANTS_BYTES + 1).read_to_end(&mut bytes)?;
        ensure!(
            u64::try_from(bytes.len())? <= MAX_GRANTS_BYTES,
            "team grants file too large"
        );
        let grants: Grants = serde_json::from_slice(&bytes).context("team grants file")?;
        for g in &grants.grants {
            ensure!(
                hex(&g.actor, 64) && rank(&g.role).is_some(),
                "invalid grant in the team grants file"
            );
        }
        Ok(grants.grants)
    }

    /// Accepts `r` only if the controller attested its actor, generation,
    /// dispatch, operation, space and input within the window and the
    /// dispatch is new,
    /// and narrows its role and expiry to the member's grant for that
    /// generation. The grants file is read on every call, so a removed
    /// grant takes effect at once.
    ///
    /// Replay across a restart. The record of used dispatches lives in
    /// memory only, so an attestation signed (by the controller's clock)
    /// before `started` + [`attest::MAX_SKEW_SECS`] is refused: a previous
    /// process could only have accepted it at a store time before
    /// `started`, which bounds its signing time below that by the skew
    /// `verify` allows, while every attestation signed after it can only
    /// ever have been seen by this process. The cost is that calls signed
    /// in the first five seconds after a start, or in flight across it,
    /// are refused and must be retried. This assumes the store's clock
    /// does not step backwards across the restart and that one process
    /// serves the team database, as the guide requires.
    fn authorise(&self, r: &mut Request, now: UnixTime) -> Result<()> {
        let json = r
            .attestation
            .as_deref()
            .context("no controller attestation on the call")?;
        let a = attest::verify(json, &self.controller, now)?;
        ensure!(
            a.created_at.as_secs() >= self.started.saturating_add(attest::MAX_SKEW_SECS),
            "attestation signed before this store's restart; retry the call"
        );
        ensure!(a.tool == "shared_memory", "attestation is for another tool");
        ensure!(
            a.actor == r.actor,
            "actor is not the one the controller attested"
        );
        ensure!(
            u64::try_from(r.generation).ok() == Some(a.generation),
            "generation is not the one the controller attested"
        );
        ensure!(a.dispatch == r.dispatch, "dispatch is not the attested one");
        ensure!(
            a.op.as_deref() == Some(r.op.as_str()),
            "operation is not the attested one"
        );
        // What the call does: the space and the input, byte for byte in
        // canonical form, must be what the member signed.
        let bound = attest::call_digest(&r.space, Some(&r.op), &r.input);
        ensure!(
            bound.is_some() && a.call == bound,
            "space or input is not the attested one"
        );
        let grants = self.load()?;
        let grant = grants
            .iter()
            .find(|g| g.actor == r.actor)
            .context("no team grant for this member")?;
        ensure!(
            grant.generation == a.generation,
            "stale generation: the member's grant is for another generation"
        );
        let held = rank(&grant.role).context("invalid grant")?;
        let asserted = rank(&r.role).context("invalid role")?;
        if held < asserted {
            r.role.clone_from(&grant.role);
        }
        r.expires_at = r.expires_at.min(grant.expires_at);
        r.active_at(now)?;
        let mut seen = self
            .seen
            .lock()
            .map_err(|_| anyhow::anyhow!("dispatch record poisoned"))?;
        let horizon = now
            .as_secs()
            .saturating_sub(attest::MAX_AGE_SECS + attest::MAX_SKEW_SECS);
        seen.retain(|_, at| *at >= horizon);
        ensure!(
            seen.insert(a.dispatch, a.created_at.as_secs()).is_none(),
            "dispatch already used"
        );
        Ok(())
    }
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

#[derive(Debug, Deserialize)]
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
    /// The controller's signed attestation, forwarded by the broker.
    /// Required, and checked, only when the store runs with a [`Verifier`].
    #[serde(default)]
    attestation: Option<String>,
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
        self.active_at(UnixTime::from_secs(
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        ))
    }
    fn active_at(&self, now: UnixTime) -> Result<()> {
        ensure!(
            i64::try_from(now.as_secs())? < self.expires_at,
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
    let mut r: Request = serde_json::from_value(args)?;
    ensure!(
        name == "team_memory"
            && Some(&r.space) == s.team_space.as_ref()
            && hex(&r.actor, 64)
            && hex(&r.dispatch, 32)
            && r.generation >= 0
            && matches!(r.role.as_str(), "reader" | "contributor" | "curator"),
        "invalid broker call"
    );
    if let Some(v) = &s.team_verifier {
        v.authorise(
            &mut r,
            UnixTime::from_secs(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs()),
        )?;
    }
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
    use super::{admit, socket_owner, Request, Verifier};
    use serde_json::json;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    use stratum_node_core::{NostrSecretKey, UnixTime};
    use stratum_work_wire::attest;
    use tokio::net::{UnixListener, UnixStream};

    const NOW: u64 = 1_800_000_000;

    fn key(n: u8) -> NostrSecretKey {
        NostrSecretKey::from_hex(&format!("{n:02x}").repeat(32)).expect("test key")
    }

    /// The controller's attestation of `actor`, `generation` and `op` on
    /// `dispatch`, for a call on `team-alpha` with an empty input, signed
    /// by `signer` at `at`.
    fn attestation(
        signer: u8,
        actor: &str,
        generation: u64,
        dispatch: &str,
        op: &str,
        at: u64,
    ) -> String {
        signed(
            signer,
            actor,
            generation,
            dispatch,
            op,
            at,
            ("team-alpha", &json!({})),
        )
    }

    /// As [`attestation`], for a call on `space` with `input`.
    fn signed(
        signer: u8,
        actor: &str,
        generation: u64,
        dispatch: &str,
        op: &str,
        at: u64,
        (space, input): (&str, &serde_json::Value),
    ) -> String {
        let call = attest::call_digest(space, Some(op), input).expect("canonical");
        attest::sign(
            &key(signer),
            &attest::Dispatch {
                actor,
                generation,
                dispatch,
                tool: "shared_memory",
                op: Some(op),
                call: Some(&call),
            },
            UnixTime::from_secs(at),
            &[3; 32],
        )
        .expect("sign")
    }

    /// The controller's attestation of Alice-style facts on a call with
    /// `space` and `input`, signed now by the controller's key.
    fn attestation_of(
        actor: &str,
        generation: u64,
        dispatch: &str,
        op: &str,
        space: &str,
        input: &serde_json::Value,
    ) -> String {
        signed(1, actor, generation, dispatch, op, NOW, (space, input))
    }

    const ALICE: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
    const MALLORY: &str = "e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5";

    /// What the broker asserts: actor, generation, role and operation.
    struct Asserted<'a>(&'a str, i64, &'a str, &'a str);

    /// One call through the verifier: the broker's assertion on dispatch
    /// `n`, with `att` as the forwarded attestation. Returns the call with
    /// its narrowed role and expiry.
    fn call(v: &Verifier, a: &Asserted<'_>, n: u8, att: Option<&str>) -> anyhow::Result<Request> {
        let mut r: Request = serde_json::from_value(json!({
            "space":"team-alpha","actor":a.0,"generation":a.1,"role":a.2,
            "expires_at": NOW + 3600,"dispatch":dispatch(n),"op":a.3,"input":{},
            "attestation": att,
        }))
        .expect("request");
        v.authorise(&mut r, UnixTime::from_secs(NOW)).map(|()| r)
    }

    /// Alice's call on dispatch `n` (generation 4, role contributor) with
    /// `space`, `op` and `input` as the broker forwards them.
    fn call_on(
        v: &Verifier,
        space: &str,
        op: &str,
        n: u8,
        att: &str,
        input: &serde_json::Value,
    ) -> anyhow::Result<Request> {
        let mut r: Request = serde_json::from_value(json!({
            "space":space,"actor":ALICE,"generation":4,"role":"contributor",
            "expires_at": NOW + 3600,"dispatch":dispatch(n),"op":op,"input":input,
            "attestation": att,
        }))
        .expect("request");
        v.authorise(&mut r, UnixTime::from_secs(NOW)).map(|()| r)
    }

    fn dispatch(n: u8) -> String {
        format!("{n:02x}").repeat(16)
    }

    /// A grants file the store's account cannot write: the test runs as
    /// one account, so the store is told it runs as another.
    fn verifier(dir: &std::path::Path, grants: &serde_json::Value) -> Verifier {
        let path = dir.join("grants.json");
        std::fs::write(&path, grants.to_string()).expect("grants");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("mode");
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).expect("mode");
        let other = std::fs::metadata(dir).expect("dir").uid().wrapping_add(1);
        let mut v = Verifier::new(&key(1).public().to_hex(), path, other).expect("verifier");
        // The store has been running for an hour at the test's time.
        v.started = NOW - 3600;
        v
    }

    /// Alice holds reader at generation 4; Mallory curator at generation 2.
    fn grants(dir: &std::path::Path) -> Verifier {
        verifier(
            dir,
            &json!({"grants":[
                {"actor":ALICE,"generation":4,"role":"reader","expires_at":NOW + 600},
                {"actor":MALLORY,"generation":2,"role":"curator","expires_at":NOW + 600},
            ]}),
        )
    }

    /// The legitimate path: the attested actor, generation and operation
    /// with the held role pass, with the grant's expiry; the same dispatch
    /// a second time does not.
    #[test]
    fn the_attested_and_granted_call_passes_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let v = grants(dir.path());
        let att = attestation(1, ALICE, 4, &dispatch(1), "search", NOW);
        let ok = call(&v, &Asserted(ALICE, 4, "reader", "search"), 1, Some(&att))
            .expect("the legitimate call passes");
        assert_eq!(
            (ok.role.as_str(), ok.expires_at),
            ("reader", i64::try_from(NOW).expect("time") + 600)
        );
        let err =
            call(&v, &Asserted(ALICE, 4, "reader", "search"), 1, Some(&att)).expect_err("replay");
        assert!(err.to_string().contains("dispatch"), "{err}");
    }

    /// Another member's actor: under someone else's attestation, under a
    /// key that is not the controller's, or with none (today's broker).
    #[test]
    fn a_caller_asserting_another_members_actor_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let v = grants(dir.path());
        let alices = attestation(1, ALICE, 4, &dispatch(2), "search", NOW);
        let err = call(
            &v,
            &Asserted(MALLORY, 2, "reader", "search"),
            2,
            Some(&alices),
        )
        .expect_err("another member's actor");
        assert!(err.to_string().contains("actor"), "{err}");
        let forged = attestation(9, ALICE, 4, &dispatch(3), "search", NOW);
        let err = call(
            &v,
            &Asserted(ALICE, 4, "reader", "search"),
            3,
            Some(&forged),
        )
        .expect_err("not the controller's key");
        assert!(err.to_string().contains("controller"), "{err}");
        assert!(
            call(&v, &Asserted(ALICE, 4, "reader", "search"), 4, None).is_err(),
            "an unattested call"
        );
        let bob = "b0".repeat(32);
        let bobs = attestation(1, &bob, 1, &dispatch(5), "access", NOW);
        let err =
            call(&v, &Asserted(&bob, 1, "reader", "access"), 5, Some(&bobs)).expect_err("no grant");
        assert!(err.to_string().contains("grant"), "{err}");
    }

    /// A stale generation: asserted against the attested one, attested but
    /// superseded in the grants, or in an attestation an hour old.
    #[test]
    fn a_stale_generation_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let v = grants(dir.path());
        let current = attestation(1, ALICE, 4, &dispatch(6), "search", NOW);
        let err = call(
            &v,
            &Asserted(ALICE, 3, "reader", "search"),
            6,
            Some(&current),
        )
        .expect_err("asserted generation");
        assert!(err.to_string().contains("generation"), "{err}");
        let superseded = attestation(1, ALICE, 3, &dispatch(7), "search", NOW);
        let err = call(
            &v,
            &Asserted(ALICE, 3, "reader", "search"),
            7,
            Some(&superseded),
        )
        .expect_err("superseded generation");
        assert!(err.to_string().contains("stale generation"), "{err}");
        let old = attestation(1, ALICE, 4, &dispatch(8), "search", NOW - 3600);
        let err = call(&v, &Asserted(ALICE, 4, "reader", "search"), 8, Some(&old))
            .expect_err("an hour-old attestation");
        assert!(err.to_string().contains("stale"), "{err}");
    }

    /// A role the member does not hold is narrowed to the held one (so a
    /// write is then refused by the role rule in `call`), and an operation
    /// other than the attested one is refused.
    #[test]
    fn a_role_not_held_is_narrowed_and_the_operation_is_bound() {
        let dir = tempfile::tempdir().expect("tempdir");
        let v = grants(dir.path());
        let put = attestation(1, ALICE, 4, &dispatch(9), "put", NOW);
        let narrowed = call(&v, &Asserted(ALICE, 4, "curator", "put"), 9, Some(&put))
            .expect("narrowed, not refused");
        assert_eq!(narrowed.role, "reader");
        // A broker may still narrow below the grant.
        let lower = attestation(1, MALLORY, 2, &dispatch(10), "get", NOW);
        let kept = call(&v, &Asserted(MALLORY, 2, "reader", "get"), 10, Some(&lower))
            .expect("narrower than held");
        assert_eq!(kept.role, "reader");
        let search = attestation(1, ALICE, 4, &dispatch(11), "search", NOW);
        let err = call(
            &v,
            &Asserted(ALICE, 4, "reader", "delete"),
            11,
            Some(&search),
        )
        .expect_err("unattested operation");
        assert!(err.to_string().contains("operation"), "{err}");
    }

    /// What the call does is bound as well as who makes it: a party
    /// holding a member's live attestation cannot rewrite the value, the
    /// delete target or the space and spend the dispatch first.
    #[test]
    fn a_rewritten_input_or_space_is_refused_and_the_dispatch_is_not_spent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let v = grants(dir.path());
        let put = json!({"value":"meet at ten"});
        let att = attestation_of(ALICE, 4, &dispatch(12), "put", "team-alpha", &put);
        for (space, input, what) in [
            ("team-alpha", json!({"value":"meet at noon"}), "value"),
            (
                "team-alpha",
                json!({"value":"meet at ten","ttl":1}),
                "added field",
            ),
            ("team-alpha", json!({}), "removed field"),
            ("team-bravo", put.clone(), "space"),
        ] {
            let err = call_on(&v, space, "put", 12, &att, &input).expect_err(what);
            assert!(err.to_string().contains("attested"), "{what}: {err}");
        }
        let target = json!({"id":"0a".repeat(16),"version":"0b".repeat(16)});
        let del = attestation_of(ALICE, 4, &dispatch(13), "delete", "team-alpha", &target);
        let other = json!({"id":"0c".repeat(16),"version":"0b".repeat(16)});
        let err = call_on(&v, "team-alpha", "delete", 13, &del, &other).expect_err("target");
        assert!(err.to_string().contains("attested"), "{err}");
        // The refusals did not spend the dispatches: the member's own
        // calls, unchanged, still pass, and member order is immaterial.
        let reordered = json!({"version":"0b".repeat(16),"id":"0a".repeat(16)});
        call_on(&v, "team-alpha", "delete", 13, &del, &reordered).expect("the member's delete");
        call_on(&v, "team-alpha", "put", 12, &att, &put).expect("the member's put");
    }

    /// An attestation that binds no call (the controller could not read the
    /// input as canonical JSON, or a controller from before the binding)
    /// is refused, and so is an input with a fraction, which cannot be
    /// bound.
    #[test]
    fn an_unbound_attestation_or_a_non_canonical_input_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let v = grants(dir.path());
        let unbound = attest::sign(
            &key(1),
            &attest::Dispatch {
                actor: ALICE,
                generation: 4,
                dispatch: &dispatch(14),
                tool: "shared_memory",
                op: Some("access"),
                call: None,
            },
            UnixTime::from_secs(NOW),
            &[3; 32],
        )
        .expect("sign");
        let err = call_on(&v, "team-alpha", "access", 14, &unbound, &json!({}))
            .expect_err("no call bound");
        assert!(err.to_string().contains("attested"), "{err}");
        let search = attestation_of(ALICE, 4, &dispatch(15), "search", "team-alpha", &json!({}));
        let err = call_on(
            &v,
            "team-alpha",
            "search",
            15,
            &search,
            &json!({"query":"x","limit":2.5}),
        )
        .expect_err("not canonical");
        assert!(err.to_string().contains("attested"), "{err}");
    }

    /// A restart forgets the dispatches seen, so the restarted store must
    /// not accept an attestation the previous process could have accepted.
    #[test]
    fn a_restart_does_not_reopen_a_used_dispatch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = grants(dir.path());
        let att = attestation(1, ALICE, 4, &dispatch(16), "search", NOW - 10);
        call(
            &first,
            &Asserted(ALICE, 4, "reader", "search"),
            16,
            Some(&att),
        )
        .expect("first use");
        drop(first);
        // Restarted 5 seconds before the test's time.
        let mut restarted = grants(dir.path());
        restarted.started = NOW - 5;
        let err = call(
            &restarted,
            &Asserted(ALICE, 4, "reader", "search"),
            16,
            Some(&att),
        )
        .expect_err("replayed after a restart");
        assert!(err.to_string().contains("restart"), "{err}");
        // Within the skew of the start, a fresh dispatch is refused too
        // (the previous process could have seen one signed then).
        let edge = attestation(1, ALICE, 4, &dispatch(17), "search", NOW - 1);
        let err = call(
            &restarted,
            &Asserted(ALICE, 4, "reader", "search"),
            17,
            Some(&edge),
        )
        .expect_err("signed within the skew of the start");
        assert!(err.to_string().contains("restart"), "{err}");
        // From the start plus the skew, the restarted store accepts, once.
        let fresh = attestation(1, ALICE, 4, &dispatch(18), "search", NOW);
        call(
            &restarted,
            &Asserted(ALICE, 4, "reader", "search"),
            18,
            Some(&fresh),
        )
        .expect("signed after the restart window");
        let err = call(
            &restarted,
            &Asserted(ALICE, 4, "reader", "search"),
            18,
            Some(&fresh),
        )
        .expect_err("then a replay");
        assert!(err.to_string().contains("already used"), "{err}");
    }

    /// The store refuses a grants file its own account could rewrite.
    #[test]
    fn a_grants_file_the_store_can_write_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("grants.json");
        std::fs::write(&path, r#"{"grants":[]}"#).expect("grants");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("mode");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).expect("mode");
        let me = std::fs::metadata(&path).expect("meta").uid();
        let controller = key(1).public().to_hex();
        assert!(
            Verifier::new(&controller, path.clone(), me).is_err(),
            "owned by the store"
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).expect("mode");
        assert!(
            Verifier::new(&controller, path.clone(), me.wrapping_add(1)).is_err(),
            "world-writable"
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("mode");
        assert!(
            Verifier::new(&controller, path, me.wrapping_add(1)).is_ok(),
            "control"
        );
    }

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
