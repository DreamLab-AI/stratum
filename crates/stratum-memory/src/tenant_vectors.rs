//! Exact semantic recall for an opted-in, single-member database.
//! Keep the standalone schema backwards compatible. An older writer may leave
//! vector columns untouched, so check the value digest and model on every read.
use super::{fetch_embedding_with, EmbedLimits, MemoryState};
use anyhow::{Context, Result};
use tokio_postgres::{Row, Transaction};

pub(super) async fn init(tx: &Transaction<'_>) -> Result<()> {
    tx.batch_execute(
        "ALTER TABLE memory_entries
            ADD COLUMN IF NOT EXISTS tenant_vector double precision[]
                CHECK(cardinality(tenant_vector)=384),
            ADD COLUMN IF NOT EXISTS tenant_pin text,
            ADD COLUMN IF NOT EXISTS tenant_digest bytea",
    )
    .await?;
    Ok(())
}

fn pin(state: &MemoryState) -> Result<&str> {
    state
        .embed_fingerprint
        .as_deref()
        .context("missing tenant fingerprint")
}

async fn vector(state: &MemoryState, text: &str) -> Result<Vec<f64>> {
    // Cap the embedded prefix, retaining the complete value for lexical search.
    let prefix: String = text.chars().take(2500).collect();
    fetch_embedding_with(
        state
            .embed_url
            .as_deref()
            .context("missing tenant endpoint")?,
        &state.embed_model,
        Some(&prefix),
        Some(pin(state)?),
        EmbedLimits::CALL,
    )
    .await
}

pub(super) async fn store(
    state: &MemoryState,
    ns: &str,
    key: &str,
    value: &str,
    tags: &[String],
    ttl: Option<i32>,
) -> Result<()> {
    let v = vector(state, value).await?;
    state.db.execute(
        "INSERT INTO memory_entries(namespace,key,value,tags,expires_at,tenant_vector,tenant_pin,tenant_digest)
         VALUES($1,$2,$3,$4,now()+$5::int*interval '1 second',$6,$7,sha256(convert_to($3,'UTF8')))
         ON CONFLICT(namespace,key) DO UPDATE SET
            value=EXCLUDED.value,tags=EXCLUDED.tags,expires_at=EXCLUDED.expires_at,updated_at=now(),
            tenant_vector=EXCLUDED.tenant_vector,tenant_pin=EXCLUDED.tenant_pin,
            tenant_digest=EXCLUDED.tenant_digest",
        &[&ns,&key,&value,&tags,&ttl,&v,&pin(state)?],
    ).await?;
    Ok(())
}

pub(super) async fn indexed(state: &MemoryState) -> Result<i64> {
    Ok(state.db.query_one(
        "SELECT count(*) FROM memory_entries WHERE (expires_at IS NULL OR expires_at>now())
         AND tenant_vector IS NOT NULL AND tenant_pin=$1 AND tenant_digest=sha256(convert_to(value,'UTF8'))",
        &[&pin(state)?],
    ).await?.get(0))
}

/// Process a bounded page at a time. Recheck the exact value and expiry after
/// the HTTP round trip and never reset a deadline or change recency.
pub(super) async fn backfill(state: &MemoryState) -> Result<()> {
    let model = pin(state)?;
    let mut last: Option<(String, String)> = None;
    let mut count = 0;
    loop {
        let rows = state
            .db
            .query(
                "SELECT namespace,key
             FROM memory_entries WHERE (expires_at IS NULL OR expires_at>now())
             AND ($2::text IS NULL OR (namespace,key)>($2,$3))
             AND (tenant_vector IS NULL OR tenant_pin IS DISTINCT FROM $1
                  OR tenant_digest IS DISTINCT FROM sha256(convert_to(value,'UTF8')))
             ORDER BY namespace,key LIMIT 32",
                &[
                    &model,
                    &last.as_ref().map(|p| &p.0),
                    &last.as_ref().map(|p| &p.1),
                ],
            )
            .await?;
        if rows.is_empty() {
            break;
        }
        for row in rows {
            let ns: String = row.get(0);
            let key: String = row.get(1);
            // An earlier row may have consumed the entire HTTP timeout.
            // Fetch text only when it is this key's turn to leave the database.
            let Some(current) = state
                .db
                .query_opt(
                    "SELECT left(value,2500),sha256(convert_to(value,'UTF8'))
                 FROM memory_entries WHERE namespace=$1 AND key=$2
                 AND (expires_at IS NULL OR expires_at>now())",
                    &[&ns, &key],
                )
                .await?
            else {
                last = Some((ns, key));
                continue;
            };
            let v = vector(state, current.get(0)).await?;
            count += state
                .db
                .execute(
                    "UPDATE memory_entries SET tenant_vector=$1,tenant_pin=$2,tenant_digest=$3
                 WHERE namespace=$4 AND key=$5 AND sha256(convert_to(value,'UTF8'))=$3
                 AND (expires_at IS NULL OR expires_at>now())",
                    &[&v, &model, &current.get::<_, Vec<u8>>(1), &ns, &key],
                )
                .await?;
            last = Some((ns, key));
        }
    }
    tracing::info!(count, "tenant indexing finished");
    Ok(())
}

pub(super) async fn search(
    state: &MemoryState,
    query: &str,
    ns: Option<&str>,
    limit: i64,
) -> Result<Vec<Row>> {
    let v = vector(state, query).await?;
    let like = format!("%{query}%");
    // Apply the exact grant boundary before ranking. Lexical hits (including
    // historical rows without vectors) precede semantic-only matches.
    Ok(state.db.query(
        "WITH visible AS MATERIALIZED (
            SELECT namespace,key,value,tags,updated_at,
                (tsv @@ plainto_tsquery('english',$1) OR key ILIKE $2 OR value ILIKE $2) AS literal,
                ts_rank(tsv,plainto_tsquery('english',$1))::float8 AS rank,
                CASE WHEN tenant_pin=$3 AND tenant_digest=sha256(convert_to(value,'UTF8'))
                     THEN tenant_vector END AS vec
            FROM memory_entries WHERE ($4::text IS NULL OR namespace=$4)
                AND (expires_at IS NULL OR expires_at>now())
         ), scored AS MATERIALIZED (
            SELECT *, CASE WHEN vec IS NOT NULL THEN
                (SELECT sum(x*y)/sqrt(sum(x*x)*sum(y*y)) FROM unnest(vec,$5::float8[]) AS pair(x,y))
                END AS similarity FROM visible
         )
         SELECT namespace,key,value,tags,greatest(rank,similarity) FROM scored
         WHERE literal OR similarity>=0.55
         ORDER BY literal DESC,rank DESC,similarity DESC NULLS LAST,updated_at DESC,namespace,key LIMIT $6",
        &[&query,&like,&pin(state)?,&ns,&v,&limit],
    ).await?)
}
