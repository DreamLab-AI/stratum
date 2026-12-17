//! Decisions that do not need a database: which calls are admitted, what a
//! tool result looks like, how the shared table's read rules are expressed.
//!
//! Everything here is a pure function so it can be tested without Postgres.
//! `main.rs` calls [`admit`] before any tool code runs, so a refused call can
//! never reach a query. On the grant socket it calls [`admit_grant`] instead,
//! which admits two read tools and nothing else.

use std::fmt;

use serde_json::{json, Value};

/// Namespaces the governed memory server keeps out of an "all namespaces"
/// read. Override with `--protected-namespaces` / `STRATUM_MEMORY_PROTECTED_NAMESPACES`.
pub(crate) const DEFAULT_PROTECTED_NAMESPACES: [&str; 2] = ["ruvnet-kb", "governance-precedents"];

/// The namespace argument that means "every namespace except the protected ones".
pub(crate) const ALL_NAMESPACES: &str = "*";

/// Which table layout the server is talking to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SchemaMode {
    /// This server's own per-tenant `memory_entries` table.
    Stratum,
    /// The table shared with the governed memory server.
    AgentBox,
}

impl SchemaMode {
    /// Name used in logs, health output and refusals.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Stratum => "stratum",
            Self::AgentBox => "agentbox",
        }
    }
}

/// Whether the operator opted in to writing the shared table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SharedWrites {
    /// Default: the shared schema is read-only.
    Refused,
    /// `--unsafe-shared-writes`: decision D16 bypassed, unsupported.
    Unsafe,
    /// `--own-database`: the operator states that this database is this
    /// server's own and nothing else writes it, so the table's layout says
    /// nothing about who governs it. Decision D16 holds: one writer.
    Owned,
}

/// A call refused by policy before any query ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    /// The tool that was refused.
    pub(crate) tool: String,
    /// Schema mode in force.
    pub(crate) schema_mode: SchemaMode,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} refused: the shared {} schema is read-only in this server (decision D16). \
             Write through the governed memory service instead. If this database is this \
             server's own and nothing else writes it, the operator starts it with --own-database.",
            self.tool,
            self.schema_mode.as_str()
        )
    }
}

impl std::error::Error for Refusal {}

/// Whether `tool` mutates the table.
pub(crate) fn is_write_tool(tool: &str) -> bool {
    matches!(tool, "memory_store" | "memory_delete")
}

/// Whether writes are enabled for this mode and flag.
pub(crate) const fn writes_enabled(mode: SchemaMode, shared: SharedWrites) -> bool {
    match mode {
        SchemaMode::Stratum => true,
        SchemaMode::AgentBox => matches!(shared, SharedWrites::Unsafe | SharedWrites::Owned),
    }
}

/// Decide whether a call may run. Called before any argument is read or query built.
///
/// # Errors
///
/// A [`Refusal`] when `tool` writes and the shared schema is read-only.
pub(crate) fn admit(mode: SchemaMode, shared: SharedWrites, tool: &str) -> Result<(), Refusal> {
    if is_write_tool(tool) && !writes_enabled(mode, shared) {
        return Err(Refusal {
            tool: tool.to_owned(),
            schema_mode: mode,
        });
    }
    Ok(())
}

/// The two tools the grant socket offers. Every other tool is refused there.
pub(crate) const GRANT_TOOLS: [&str; 2] = ["memory_search", "memory_retrieve"];

/// Most rows a search on the grant socket returns, and its default.
pub(crate) const GRANT_MAX_LIMIT: i64 = 10;

/// Most characters of a value a search row on the grant socket carries.
/// The same number as `MAX_MEMORY_SNIPPET_CHARS` in `stratum-node-core`.
pub(crate) const GRANT_SNIPPET_CHARS: usize = 300;

/// Most bytes of a value a retrieve on the grant socket carries. The same
/// number as `MAX_MEMORY_VALUE_BYTES` in `stratum-node-core`, sized so one
/// value fits a single federation message.
pub(crate) const GRANT_VALUE_BYTES: usize = 3000;

/// Why a call on the grant socket was refused before any query ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GrantRefusalReason {
    /// The tool is not one of [`GRANT_TOOLS`].
    ToolNotOffered,
    /// No `namespace`, an empty one, or one that is not a string.
    NamespaceRequired,
    /// The namespace is `"*"`, which would read every namespace.
    Wildcard,
    /// A required string argument is absent or empty.
    MissingArgument(&'static str),
}

/// A call refused on the grant socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GrantRefusal {
    /// The tool that was refused.
    pub(crate) tool: String,
    /// Why.
    pub(crate) reason: GrantRefusalReason,
}

impl fmt::Display for GrantRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tool = &self.tool;
        match self.reason {
            GrantRefusalReason::ToolNotOffered => write!(
                f,
                "{tool} refused: the grant socket offers memory_search and memory_retrieve only"
            ),
            GrantRefusalReason::NamespaceRequired => {
                write!(f, "{tool} refused: the grant socket requires a namespace")
            }
            GrantRefusalReason::Wildcard => write!(
                f,
                "{tool} refused: the grant socket never reads every namespace (\"*\")"
            ),
            GrantRefusalReason::MissingArgument(field) => {
                write!(f, "{tool} refused: missing required string field '{field}'")
            }
        }
    }
}

impl std::error::Error for GrantRefusal {}

/// A call admitted on the grant socket, holding only the arguments it may
/// use. The tool code is given these and nothing else the caller sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GrantCall {
    /// `memory_search` within one named namespace.
    Search {
        /// The search text.
        query: String,
        /// The one namespace searched; never `"*"`.
        namespace: String,
        /// Rows asked for, 1 to [`GRANT_MAX_LIMIT`].
        limit: i64,
    },
    /// `memory_retrieve` of one key in one named namespace.
    Retrieve {
        /// The key.
        key: String,
        /// The one namespace read; never `"*"`.
        namespace: String,
    },
}

/// Decide whether a call on the grant socket may run, and with what.
///
/// The tool is judged first, so a tool that is not offered is refused before
/// any argument is read. Then the namespace must be a non-empty string other
/// than `"*"`; `limit` is clamped to 1 to [`GRANT_MAX_LIMIT`]. Any other
/// argument the caller sent is dropped.
///
/// # Errors
///
/// A [`GrantRefusal`] naming the tool and the rule it broke.
pub(crate) fn admit_grant(tool: &str, args: &Value) -> Result<GrantCall, GrantRefusal> {
    let refuse = |reason| GrantRefusal {
        tool: tool.to_owned(),
        reason,
    };
    if !GRANT_TOOLS.contains(&tool) {
        return Err(refuse(GrantRefusalReason::ToolNotOffered));
    }
    let namespace = match args.get("namespace").and_then(Value::as_str) {
        None | Some("") => return Err(refuse(GrantRefusalReason::NamespaceRequired)),
        Some(ALL_NAMESPACES) => return Err(refuse(GrantRefusalReason::Wildcard)),
        Some(name) => name.to_owned(),
    };
    let required = |field: &'static str| {
        args.get(field)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| refuse(GrantRefusalReason::MissingArgument(field)))
    };
    if tool == "memory_search" {
        let limit = args
            .get("limit")
            .and_then(Value::as_i64)
            .unwrap_or(GRANT_MAX_LIMIT)
            .clamp(1, GRANT_MAX_LIMIT);
        Ok(GrantCall::Search {
            query: required("query")?,
            namespace,
            limit,
        })
    } else {
        Ok(GrantCall::Retrieve {
            key: required("key")?,
            namespace,
        })
    }
}

/// Whether a grant socket may be opened at all.
///
/// A table in the `agentbox` layout is taken to be a corpus another server
/// governs unless the operator states otherwise with `--own-database`. A
/// shared corpus is not one member's to grant, so the grant socket is
/// refused there (decision D16).
///
/// # Errors
///
/// A message for the operator when the schema is `agentbox` and the
/// database was not declared the server's own.
pub(crate) fn grant_socket_permitted(mode: SchemaMode, shared: SharedWrites) -> Result<(), String> {
    if mode == SchemaMode::AgentBox && shared != SharedWrites::Owned {
        return Err(
            "--grant-socket refused: the schema is agentbox and --own-database is not set. \
             A shared corpus is not one member's to grant (decision D16). Start with \
             --own-database only if this database is this member's own and nothing else \
             writes it."
                .to_owned(),
        );
    }
    Ok(())
}

/// The first [`GRANT_SNIPPET_CHARS`] characters of `value`.
pub(crate) fn grant_snippet(value: &str) -> String {
    value.chars().take(GRANT_SNIPPET_CHARS).collect()
}

/// At most [`GRANT_VALUE_BYTES`] bytes of `value`, cut on a character
/// boundary, and whether anything was cut.
pub(crate) fn grant_value(value: &str) -> (&str, bool) {
    if value.len() <= GRANT_VALUE_BYTES {
        return (value, false);
    }
    let mut end = GRANT_VALUE_BYTES;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    (&value[..end], true)
}

/// Shape a search result for the grant socket.
///
/// `raw` is what the search tool returned. Each row keeps its namespace, its
/// key, its score if it has one, and a snippet in place of the value; tags,
/// metadata and source type are dropped. A row from any namespace but the one
/// asked for is dropped, and at most [`GRANT_MAX_LIMIT`] rows are kept, so
/// neither rule depends on the query that ran.
pub(crate) fn grant_search_result(raw: &Value, namespace: &str) -> Value {
    let rows: Vec<Value> = raw
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|row| row.get("namespace").and_then(Value::as_str) == Some(namespace))
        .filter_map(|row| {
            let key = row.get("key").and_then(Value::as_str)?;
            let value = row.get("value").and_then(Value::as_str).unwrap_or_default();
            let mut shaped = json!({
                "namespace": namespace,
                "key": key,
                "snippet": grant_snippet(value),
            });
            if let Some(score) = row.get("score").and_then(Value::as_f64) {
                shaped["score"] = json!(score);
            }
            Some(shaped)
        })
        .take(usize::try_from(GRANT_MAX_LIMIT).unwrap_or(usize::MAX))
        .collect();
    json!({ "count": rows.len(), "results": rows })
}

/// Shape a retrieve result for the grant socket.
///
/// `raw` is what the retrieve tool returned. A found entry in the namespace
/// asked for keeps its key and at most [`GRANT_VALUE_BYTES`] bytes of its
/// value, with `truncated` and `value_bytes` (the stored length); tags,
/// metadata and source type are dropped. Anything else is a miss.
pub(crate) fn grant_retrieve_result(raw: &Value, namespace: &str, key: &str) -> Value {
    let found = raw.get("found").and_then(Value::as_bool) == Some(true)
        && raw.get("namespace").and_then(Value::as_str) == Some(namespace);
    let Some(value) = raw.get("value").and_then(Value::as_str).filter(|_| found) else {
        return json!({ "found": false, "namespace": namespace, "key": key });
    };
    let (kept, truncated) = grant_value(value);
    json!({
        "found": true,
        "namespace": namespace,
        "key": key,
        "value": kept,
        "truncated": truncated,
        "value_bytes": value.len(),
    })
}

/// Turn a tool outcome into the MCP `tools/call` result object.
///
/// The structured body always carries `"success"`: `true` on `Ok`, `false` on
/// `Err` (with `"error"`, and `"refused": true` for a [`Refusal`] or a
/// [`GrantRefusal`]). It is
/// emitted both as `structuredContent` and as the JSON text content, because
/// callers differ in which they read. Failures also set `isError`.
pub(crate) fn tool_result(outcome: anyhow::Result<Value>) -> Value {
    let (body, is_error) = match outcome {
        Ok(Value::Object(mut map)) => {
            map.insert("success".to_owned(), Value::Bool(true));
            (Value::Object(map), false)
        }
        Ok(other) => (json!({ "success": true, "result": other }), false),
        Err(err) => {
            let mut body = json!({ "success": false, "error": err.to_string() });
            if let Some(refusal) = err.downcast_ref::<Refusal>() {
                body["refused"] = Value::Bool(true);
                body["tool"] = Value::String(refusal.tool.clone());
                body["schema_mode"] = Value::String(refusal.schema_mode.as_str().to_owned());
                body["writes_enabled"] = Value::Bool(false);
            }
            if let Some(refusal) = err.downcast_ref::<GrantRefusal>() {
                body["refused"] = Value::Bool(true);
                body["tool"] = Value::String(refusal.tool.clone());
                body["socket"] = Value::String("grant".to_owned());
            }
            (body, true)
        }
    };
    let text = serde_json::to_string_pretty(&body).unwrap_or_default();
    let mut result = json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": body,
    });
    if is_error {
        result["isError"] = Value::Bool(true);
    }
    result
}

/// The protected list in force: the override with blanks removed, or the
/// default when the override is empty (an empty override never means
/// "nothing is protected").
pub(crate) fn effective_protected(configured: Vec<String>) -> Vec<String> {
    let cleaned: Vec<String> = configured
        .into_iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        DEFAULT_PROTECTED_NAMESPACES
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    } else {
        cleaned
    }
}

/// How a namespace argument binds to the fixed read predicate
/// `($ns::text IS NULL OR namespace = $ns) AND NOT (namespace = ANY($excl::text[]))`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NamespaceBind {
    /// Exact namespace to match, or `None` for no equality constraint.
    pub(crate) exact: Option<String>,
    /// Namespaces to exclude.
    pub(crate) exclude: Vec<String>,
}

/// Resolve a namespace argument. `"*"` is every namespace except `protected`;
/// a name (protected or not) is matched exactly; absent means no constraint,
/// as before.
pub(crate) fn namespace_bind(ns: Option<&str>, protected: &[String]) -> NamespaceBind {
    match ns {
        Some(ALL_NAMESPACES) => NamespaceBind {
            exact: None,
            exclude: protected.to_vec(),
        },
        Some(name) => NamespaceBind {
            exact: Some(name.to_owned()),
            exclude: Vec::new(),
        },
        None => NamespaceBind {
            exact: None,
            exclude: Vec::new(),
        },
    }
}

/// SQL predicate (over the `metadata` column) that is true for rows not
/// expired. It is the governed server's rule, copied so both readers hide the
/// same rows: a row is hidden only when `metadata.expires_at` starts
/// `YYYY-MM-DDT`, Postgres accepts it as a `timestamptz`
/// (`pg_input_is_valid`, PostgreSQL 16 or later), and that moment is not
/// after `now()`. Anything else (absent, not text, date-only, a value the
/// cast would reject) is shown, and the `CASE` orders the guards before the
/// cast, so one bad row cannot fail a read.
pub(crate) const NOT_EXPIRED_SQL: &str = "(CASE \
WHEN (metadata->>'expires_at') IS NULL THEN TRUE \
WHEN (metadata->>'expires_at') !~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T' THEN TRUE \
WHEN NOT pg_input_is_valid(metadata->>'expires_at', 'timestamptz') THEN TRUE \
ELSE (metadata->>'expires_at')::timestamptz > now() END)";

/// The semantic search query for the shared schema. Parameters: `$1` the
/// query vector as text, `$2` an exact namespace or NULL, `$3` namespaces to
/// exclude, `$4` the limit and `$5` the optional source type.
///
/// The vector index returns a fixed candidate set and a `WHERE` clause only
/// thins it, so a filter that removes most of the corpus returns almost
/// nothing. A filtered search therefore selects its rows first in a
/// `MATERIALIZED` subquery and ranks them exactly; only the unfiltered search
/// uses the index order, with the expiry predicate alone. This is the
/// governed server's pair of forms.
pub(crate) fn vector_search_sql(bind: &NamespaceBind) -> String {
    const COLUMNS: &str = "namespace, key, value::text, COALESCE(source_type, ''), \
        (1.0 - (embedding <=> $1::text::ruvector(384)))::float8 AS score";
    if bind.filtered() {
        format!(
            "WITH ns AS MATERIALIZED (\
               SELECT namespace, key, value, source_type, embedding FROM memory_entries \
               WHERE embedding IS NOT NULL AND {NOT_EXPIRED_SQL} \
                 AND ($2::text IS NULL OR namespace = $2) \
                 AND NOT (namespace = ANY($3::text[])) AND ($5::text IS NULL OR source_type = $5)) \
             SELECT {COLUMNS} FROM ns \
             ORDER BY embedding <=> $1::text::ruvector(384) LIMIT $4"
        )
    } else {
        // $2 and $3 are still bound by the caller; name them so the statement
        // has a type for each.
        format!(
            "SELECT {COLUMNS} FROM memory_entries \
             WHERE embedding IS NOT NULL AND {NOT_EXPIRED_SQL} \
               AND $5::text IS NULL AND $2::text IS NULL AND cardinality($3::text[]) = 0 \
             ORDER BY embedding <=> $1::text::ruvector(384) LIMIT $4"
        )
    }
}

impl NamespaceBind {
    /// Whether this bind narrows the corpus (a named namespace or exclusions).
    pub(crate) fn filtered(&self) -> bool {
        self.exact.is_some() || !self.exclude.is_empty()
    }
}

/// Whether a required embedding was obtained.
///
/// `attempt` is `None` when no embedder is configured (behaviour unchanged:
/// the caller proceeds without a vector), `Some(Ok(v))` for a vector, and
/// `Some(Err(e))` when a configured embedder failed, which refuses the store.
///
/// # Errors
///
/// When a configured embedder failed.
pub(crate) fn require_embedding<E: fmt::Display>(
    attempt: Option<Result<String, E>>,
) -> anyhow::Result<Option<String>> {
    match attempt {
        None => Ok(None),
        Some(Ok(vector)) => Ok(Some(vector)),
        Some(Err(err)) => anyhow::bail!("embedding failed, nothing was stored: {err}"),
    }
}

/// Reference model of [`NOT_EXPIRED_SQL`] in Rust, used to test the rule
/// (hidden, shown, absent, unparsable) without a database. It covers the
/// shapes the governed writer produces (`toISOString`, with or without an
/// offset); Postgres accepts more spellings than this model does.
#[cfg(test)]
pub(crate) mod expiry {
    use serde_json::Value;

    fn digits(b: &[u8], from: usize, n: usize) -> Option<i64> {
        let s = b.get(from..from + n)?;
        if !s.iter().all(u8::is_ascii_digit) {
            return None;
        }
        Some(s.iter().fold(0_i64, |a, d| a * 10 + i64::from(d - b'0')))
    }

    fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
        let y = if month <= 2 { year - 1 } else { year };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = (month + 9) % 12;
        let doy = (153 * mp + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    /// Unix seconds for an in-grammar timestamp, else `None`.
    pub(crate) fn parse(s: &str) -> Option<i64> {
        let b = s.as_bytes();
        let year = digits(b, 0, 4).filter(|y| *y >= 1)?;
        (*b.get(4)? == b'-').then_some(())?;
        let month = digits(b, 5, 2).filter(|m| (1..=12).contains(m))?;
        (*b.get(7)? == b'-').then_some(())?;
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let dim = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            _ if leap => 29,
            _ => 28,
        };
        let day = digits(b, 8, 2).filter(|d| (1..=dim).contains(d))?;
        let (hh, mm, mut ss, mut offset);
        (ss, offset) = (0, 0);
        {
            // The governed rule needs the `T`: date-only and space-separated
            // values are left visible.
            (*b.get(10)? == b'T').then_some(())?;
            hh = digits(b, 11, 2).filter(|v| *v <= 23)?;
            (*b.get(13)? == b':').then_some(())?;
            mm = digits(b, 14, 2).filter(|v| *v <= 59)?;
            let mut pos = 16;
            if b.get(pos) == Some(&b':') {
                ss = digits(b, 17, 2).filter(|v| *v <= 59)?;
                pos = 19;
                if b.get(pos) == Some(&b'.') {
                    pos += 1;
                    let start = pos;
                    while b.get(pos).is_some_and(u8::is_ascii_digit) {
                        pos += 1;
                    }
                    (pos > start).then_some(())?;
                }
            }
            match b.get(pos) {
                None => {}
                Some(b'Z') => pos += 1,
                Some(sign @ (b'+' | b'-')) => {
                    let oh = digits(b, pos + 1, 2).filter(|v| *v <= 15)?;
                    pos += 3;
                    let mut om = 0;
                    if b.get(pos) == Some(&b':') {
                        om = digits(b, pos + 1, 2).filter(|v| *v <= 59)?;
                        pos += 3;
                    }
                    let secs = oh * 3600 + om * 60;
                    offset = if *sign == b'+' { secs } else { -secs };
                }
                Some(_) => return None,
            }
            (pos == b.len()).then_some(())?;
        }
        Some(days_from_civil(year, month, day) * 86_400 + hh * 3600 + mm * 60 + ss - offset)
    }

    /// True when `metadata.expires_at` is a parsable string not after `now`.
    pub(crate) fn is_expired(metadata: &Value, now_unix: i64) -> bool {
        metadata
            .get("expires_at")
            .and_then(Value::as_str)
            .and_then(parse)
            .is_some_and(|at| at <= now_unix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000; // 2027-01-15T08:00:00Z

    fn text_of(result: &Value) -> Value {
        let text = result["content"][0]["text"].as_str().expect("text content");
        serde_json::from_str(text).expect("text content is JSON")
    }

    #[test]
    fn agentbox_refuses_store_and_delete_by_default() {
        for tool in ["memory_store", "memory_delete"] {
            let refusal =
                admit(SchemaMode::AgentBox, SharedWrites::Refused, tool).expect_err("must refuse");
            assert_eq!(refusal.tool, tool, "refusal names the tool");
        }
    }

    #[test]
    fn agentbox_reads_are_admitted() {
        for tool in [
            "memory_search",
            "memory_retrieve",
            "memory_list",
            "memory_health",
        ] {
            assert!(
                admit(SchemaMode::AgentBox, SharedWrites::Refused, tool).is_ok(),
                "{tool} must stay readable"
            );
        }
    }

    #[test]
    fn unsafe_flag_admits_agentbox_writes() {
        for tool in ["memory_store", "memory_delete"] {
            assert!(
                admit(SchemaMode::AgentBox, SharedWrites::Unsafe, tool).is_ok(),
                "{tool} admitted with the flag"
            );
        }
        assert!(
            writes_enabled(SchemaMode::AgentBox, SharedWrites::Unsafe),
            "flag enables"
        );
        assert!(
            writes_enabled(SchemaMode::AgentBox, SharedWrites::Owned),
            "a database declared the server's own takes writes"
        );
        assert!(
            admit(SchemaMode::AgentBox, SharedWrites::Owned, "memory_store").is_ok(),
            "and a store is admitted there"
        );
        assert!(
            !writes_enabled(SchemaMode::AgentBox, SharedWrites::Refused),
            "default off"
        );
    }

    #[test]
    fn stratum_writes_are_unchanged() {
        for flag in [
            SharedWrites::Refused,
            SharedWrites::Unsafe,
            SharedWrites::Owned,
        ] {
            for tool in ["memory_store", "memory_delete"] {
                assert!(
                    admit(SchemaMode::Stratum, flag, tool).is_ok(),
                    "{tool} allowed in stratum mode"
                );
            }
        }
    }

    #[test]
    fn refusal_result_is_success_false_and_is_error() {
        let refusal = admit(SchemaMode::AgentBox, SharedWrites::Refused, "memory_store")
            .expect_err("refused");
        let result = tool_result(Err(refusal.into()));
        assert_eq!(result["isError"], json!(true), "isError set");
        assert_eq!(result["structuredContent"]["success"], json!(false));
        assert_eq!(result["structuredContent"]["refused"], json!(true));
        assert_eq!(result["structuredContent"]["writes_enabled"], json!(false));
        let body = text_of(&result);
        assert_eq!(body["success"], json!(false), "text body carries success");
        let message = body["error"].as_str().expect("error message");
        assert!(message.contains("read-only"), "message says read-only");
        assert!(
            message.contains("governed memory service"),
            "message names the supported route"
        );
    }

    #[test]
    fn every_error_path_is_success_false() {
        for err in [
            anyhow::anyhow!("missing required string field 'key'"),
            anyhow::anyhow!("unknown tool: nope"),
            anyhow::anyhow!("db error: connection closed"),
            anyhow::anyhow!("embedding failed, nothing was stored: refused"),
        ] {
            let message = err.to_string();
            let result = tool_result(Err(err));
            assert_eq!(result["isError"], json!(true), "isError for {message}");
            assert_eq!(text_of(&result)["success"], json!(false), "{message}");
            assert_eq!(text_of(&result)["error"], json!(message), "{message}");
        }
    }

    #[test]
    fn every_success_path_is_success_true_and_keeps_fields() {
        let result = tool_result(Ok(json!({ "stored": true, "key": "k" })));
        assert!(result.get("isError").is_none(), "no isError on success");
        let body = text_of(&result);
        assert_eq!(body["success"], json!(true), "success true");
        assert_eq!(body["stored"], json!(true), "existing field kept");
        assert_eq!(body["key"], json!("k"), "existing field kept");
        assert_eq!(result["structuredContent"]["success"], json!(true));
        let found = tool_result(Ok(json!({ "found": false })));
        assert_eq!(text_of(&found)["success"], json!(true), "a miss is success");
    }

    #[test]
    fn star_expands_to_all_but_protected() {
        let protected = effective_protected(Vec::new());
        assert_eq!(protected, ["ruvnet-kb", "governance-precedents"]);
        let bind = namespace_bind(Some("*"), &protected);
        assert_eq!(bind.exact, None, "no equality constraint for *");
        assert_eq!(bind.exclude, protected, "protected names excluded");
    }

    #[test]
    fn named_protected_namespace_still_works() {
        let protected = effective_protected(Vec::new());
        let bind = namespace_bind(Some("ruvnet-kb"), &protected);
        assert_eq!(bind.exact.as_deref(), Some("ruvnet-kb"), "matched by name");
        assert!(bind.exclude.is_empty(), "nothing excluded when named");
        let none = namespace_bind(None, &protected);
        assert!(
            none.exact.is_none() && none.exclude.is_empty(),
            "absent unchanged"
        );
    }

    #[test]
    fn protected_override_replaces_and_blank_falls_back() {
        let custom = effective_protected(vec![" a ".into(), String::new(), "b".into()]);
        assert_eq!(custom, ["a", "b"], "trimmed, blanks dropped");
        assert_eq!(
            effective_protected(vec![String::new(), "  ".into()]),
            ["ruvnet-kb", "governance-precedents"],
            "empty override means defaults, not unprotected"
        );
    }

    #[test]
    fn expiry_hides_past_shows_future() {
        let past = json!({ "expires_at": "2026-12-31T23:59:59Z" });
        let future = json!({ "expires_at": "2027-06-01T00:00:00.000Z" });
        assert!(expiry::is_expired(&past, NOW), "past hidden");
        assert!(!expiry::is_expired(&future, NOW), "future shown");
    }

    #[test]
    fn expiry_missing_or_unparsable_is_shown() {
        for meta in [
            json!({}),
            json!(null),
            json!({ "expires_at": null }),
            json!({ "expires_at": 12345 }),
            json!({ "expires_at": "never" }),
            json!({ "expires_at": "2026-13-01T00:00:00Z" }),
            json!({ "expires_at": "2026-02-30T00:00:00Z" }),
            json!({ "expires_at": "2020-01-01" }),
            json!({ "expires_at": "2020-01-01 00:00:00Z" }),
            json!({ "expires_at": "0000-01-01T00:00:00Z" }),
        ] {
            assert!(!expiry::is_expired(&meta, NOW), "{meta} must be shown");
        }
    }

    #[test]
    fn expiry_parser_handles_offsets_and_date_only() {
        assert_eq!(expiry::parse("1970-01-01T00:00:00Z"), Some(0), "epoch");
        assert_eq!(expiry::parse("1970-01-01"), None, "date only stays visible");
        assert_eq!(
            expiry::parse("1970-01-01T01:00:00+01:00"),
            Some(0),
            "offset applied"
        );
        assert_eq!(
            expiry::parse("2027-01-15T08:00:00Z"),
            Some(NOW),
            "known instant"
        );
        assert!(
            expiry::parse("2028-02-29T10:00:00.000Z").is_some(),
            "a real leap day is a date"
        );
        assert_eq!(
            expiry::parse("2027-02-29T10:00:00.000Z"),
            None,
            "29 February in a common year is not"
        );
    }

    #[test]
    fn expiry_sql_guards_the_cast() {
        let valid = NOT_EXPIRED_SQL
            .find("pg_input_is_valid")
            .expect("validity guard");
        let prefix = NOT_EXPIRED_SQL.find("!~").expect("prefix guard");
        let cast = NOT_EXPIRED_SQL.find("::timestamptz").expect("cast");
        assert!(
            prefix < valid && valid < cast,
            "guards come before the cast"
        );
        assert!(NOT_EXPIRED_SQL.contains("> now()"), "future shown");
    }

    #[test]
    fn a_filtered_vector_search_ranks_a_materialised_subset() {
        let protected = effective_protected(Vec::new());
        for ns in [Some("*"), Some("project-state")] {
            let bind = namespace_bind(ns, &protected);
            assert!(bind.filtered(), "{ns:?} narrows the corpus");
            let sql = vector_search_sql(&bind);
            assert!(sql.contains("AS MATERIALIZED"), "{ns:?}: subset first");
            let subset_end = sql.find("FROM ns").expect("ranks the subset");
            assert!(
                sql.find("source_type = $5").expect("source predicate") < subset_end,
                "{ns:?}: source selection precedes nearest neighbours"
            );
            assert!(
                sql.find("ANY($3").expect("exclusion") < subset_end,
                "{ns:?}: the filter is inside the subset"
            );
        }
        let none = namespace_bind(None, &protected);
        assert!(!none.filtered(), "no namespace is unfiltered");
        let sql = vector_search_sql(&none);
        assert!(!sql.contains("MATERIALIZED"), "unfiltered keeps the index");
        assert!(sql.contains(NOT_EXPIRED_SQL), "expiry still applies");
    }

    /// MG25: every tool but the two reads is refused on the grant socket,
    /// whatever its arguments are, including arguments that are not an
    /// object at all: the tool is judged before any argument is read.
    #[test]
    fn mg25_grant_socket_refuses_every_other_tool_before_reading_arguments() {
        let arguments = [
            Value::Null,
            json!("not an object"),
            json!([1, 2, 3]),
            json!({}),
            json!({ "namespace": "notes", "key": "k", "value": "v", "query": "q" }),
            json!({ "namespace": "*" }),
        ];
        for tool in [
            "memory_store",
            "memory_delete",
            "memory_list",
            "memory_health",
            "memory_search ",
            "MEMORY_SEARCH",
            "",
            "anything_else",
        ] {
            for args in &arguments {
                let refusal = admit_grant(tool, args).expect_err("must refuse");
                assert_eq!(
                    refusal.reason,
                    GrantRefusalReason::ToolNotOffered,
                    "{tool:?} with {args}: refused for the tool, not for an argument"
                );
                assert_eq!(refusal.tool, tool, "the refusal names the tool");
            }
        }
        assert_eq!(
            GRANT_TOOLS,
            ["memory_search", "memory_retrieve"],
            "the two reads"
        );
        assert!(
            GRANT_TOOLS.iter().all(|tool| !is_write_tool(tool)),
            "neither is a write"
        );
    }

    #[test]
    fn mg25_a_grant_refusal_is_success_false_and_names_the_socket() {
        let refusal =
            admit_grant("memory_store", &json!({ "key": "k", "value": "v" })).expect_err("refused");
        let result = tool_result(Err(refusal.into()));
        assert_eq!(result["isError"], json!(true), "isError set");
        let body = text_of(&result);
        assert_eq!(body["success"], json!(false), "success false");
        assert_eq!(body["refused"], json!(true), "refused");
        assert_eq!(body["tool"], json!("memory_store"), "tool");
        assert_eq!(body["socket"], json!("grant"), "names the grant socket");
        assert!(
            body["error"]
                .as_str()
                .expect("message")
                .contains("memory_search and memory_retrieve only"),
            "says what is offered"
        );
    }

    /// MG26: a namespace is required, non-empty and never `"*"`.
    #[test]
    fn mg26_grant_socket_requires_a_named_namespace() {
        for tool in GRANT_TOOLS {
            for (namespace, reason) in [
                (None, GrantRefusalReason::NamespaceRequired),
                (Some(json!("")), GrantRefusalReason::NamespaceRequired),
                (Some(json!(null)), GrantRefusalReason::NamespaceRequired),
                (Some(json!(7)), GrantRefusalReason::NamespaceRequired),
                (
                    Some(json!(["notes"])),
                    GrantRefusalReason::NamespaceRequired,
                ),
                (Some(json!("*")), GrantRefusalReason::Wildcard),
            ] {
                let mut args = json!({ "query": "q", "key": "k" });
                if let Some(value) = &namespace {
                    args["namespace"] = value.clone();
                }
                assert_eq!(
                    admit_grant(tool, &args).map_err(|refusal| refusal.reason),
                    Err(reason),
                    "{tool} with namespace {namespace:?}"
                );
            }
        }
        assert_eq!(
            admit_grant(
                "memory_retrieve",
                &json!({ "key": "k", "namespace": "a*b" })
            ),
            Ok(GrantCall::Retrieve {
                key: "k".to_owned(),
                namespace: "a*b".to_owned()
            }),
            "only the bare wildcard is refused"
        );
        // The member socket's rule is unchanged: there `"*"` still means
        // every namespace but the protected ones.
        let bind = namespace_bind(Some("*"), &effective_protected(Vec::new()));
        assert_eq!(bind.exact, None, "member socket unchanged");
    }

    /// MG26: `limit` above 10 is clamped, and nothing else the caller sent
    /// survives admission.
    #[test]
    fn mg26_grant_socket_clamps_the_limit_and_drops_other_arguments() {
        for (limit, admitted) in [
            (json!(11), 10),
            (json!(50), 10),
            (json!(i64::MAX), 10),
            (json!(10), 10),
            (json!(3), 3),
            (json!(0), 1),
            (json!(-5), 1),
            (json!("many"), 10),
            (json!(null), 10),
        ] {
            let args = json!({
                "query": "q", "namespace": "notes", "limit": limit,
                "key": "ignored", "tags": ["x"], "value": "ignored",
            });
            assert_eq!(
                admit_grant("memory_search", &args),
                Ok(GrantCall::Search {
                    query: "q".to_owned(),
                    namespace: "notes".to_owned(),
                    limit: admitted
                }),
                "limit {limit}"
            );
        }
        assert_eq!(
            admit_grant(
                "memory_search",
                &json!({ "query": "q", "namespace": "notes" })
            ),
            Ok(GrantCall::Search {
                query: "q".to_owned(),
                namespace: "notes".to_owned(),
                limit: GRANT_MAX_LIMIT
            }),
            "no limit means 10, not the member socket's 50"
        );
        assert_eq!(
            admit_grant("memory_search", &json!({ "namespace": "notes" }))
                .map_err(|refusal| refusal.reason),
            Err(GrantRefusalReason::MissingArgument("query")),
            "a search needs a query"
        );
        assert_eq!(
            admit_grant(
                "memory_retrieve",
                &json!({ "namespace": "notes", "key": "" })
            )
            .map_err(|refusal| refusal.reason),
            Err(GrantRefusalReason::MissingArgument("key")),
            "a retrieve needs a key"
        );
    }

    /// MG26: a search row carries at most 300 characters and never the value.
    #[test]
    fn mg26_grant_search_rows_carry_a_snippet_and_stay_in_the_namespace() {
        let long = "é".repeat(1000);
        let raw = json!({
            "count": 4,
            "mode": "fulltext",
            "results": [
                { "namespace": "notes", "key": "a", "value": long, "tags": ["t"], "score": 0.5 },
                { "namespace": "other", "key": "b", "value": "leak", "score": 0.9 },
                { "namespace": "notes", "key": "c", "value": "short", "source_type": "s", "metadata": { "m": 1 } },
                { "namespace": "notes", "value": "no key" },
            ],
        });
        let shaped = grant_search_result(&raw, "notes");
        assert_eq!(shaped["count"], json!(2), "two rows of the namespace");
        let rows = shaped["results"].as_array().expect("rows");
        assert_eq!(
            rows[0],
            json!({ "namespace": "notes", "key": "a", "snippet": "é".repeat(300), "score": 0.5 }),
            "300 characters, not bytes, and no value or tags"
        );
        assert_eq!(
            rows[1],
            json!({ "namespace": "notes", "key": "c", "snippet": "short" }),
            "a row without a score has none; metadata and source type are dropped"
        );
        assert!(
            !shaped.to_string().contains("leak"),
            "a row from another namespace is dropped even if the query returned it"
        );
        assert!(
            shaped.get("mode").is_none(),
            "the search mode is not exposed"
        );

        let many: Vec<Value> = (0..40)
            .map(|index| json!({ "namespace": "notes", "key": format!("k{index}"), "value": "v" }))
            .collect();
        let shaped = grant_search_result(&json!({ "results": many }), "notes");
        assert_eq!(shaped["count"], json!(10), "never more than 10 rows");
        assert_eq!(
            grant_search_result(&json!({}), "notes"),
            json!({ "count": 0, "results": [] }),
            "no results"
        );
    }

    /// MG26: a retrieve carries at most 3,000 bytes, cut on a character
    /// boundary, with `truncated` and `value_bytes`.
    #[test]
    fn mg26_grant_retrieve_cuts_a_long_value_on_a_character_boundary() {
        let short = json!({ "found": true, "namespace": "notes", "key": "k", "value": "hello", "tags": ["t"] });
        assert_eq!(
            grant_retrieve_result(&short, "notes", "k"),
            json!({
                "found": true, "namespace": "notes", "key": "k", "value": "hello",
                "truncated": false, "value_bytes": 5,
            }),
            "a short value is whole, and tags are dropped"
        );

        let exact = "a".repeat(GRANT_VALUE_BYTES);
        let (kept, truncated) = grant_value(&exact);
        assert_eq!(
            (kept.len(), truncated),
            (3000, false),
            "exactly 3,000 bytes"
        );

        // 3,001 bytes of ASCII, then two-byte and three-byte characters that
        // straddle the cut.
        for (value, kept_bytes) in [
            ("a".repeat(3001), 3000),
            (format!("a{}", "é".repeat(1500)), 2999),
            ("€".repeat(1001), 3000),
            (format!("a{}", "€".repeat(1000)), 2998),
        ] {
            let raw = json!({ "found": true, "namespace": "notes", "key": "k", "value": value });
            let shaped = grant_retrieve_result(&raw, "notes", "k");
            let kept = shaped["value"].as_str().expect("value");
            assert_eq!(kept.len(), kept_bytes, "{} bytes in", value.len());
            assert!(kept.len() <= GRANT_VALUE_BYTES, "at most 3,000 bytes");
            assert!(value.starts_with(kept), "a prefix, so valid text");
            assert_eq!(shaped["truncated"], json!(true), "marked");
            assert_eq!(shaped["value_bytes"], json!(value.len()), "stored length");
        }

        for raw in [
            json!({ "found": false, "namespace": "notes", "key": "k" }),
            json!({ "found": true, "namespace": "other", "key": "k", "value": "leak" }),
            json!({ "found": true, "namespace": "notes", "key": "k" }),
            json!({}),
        ] {
            assert_eq!(
                grant_retrieve_result(&raw, "notes", "k"),
                json!({ "found": false, "namespace": "notes", "key": "k" }),
                "{raw} is a miss"
            );
        }
    }

    /// MG27: a shared corpus is not one member's to grant.
    #[test]
    fn mg27_grant_socket_is_refused_on_a_shared_agentbox_schema() {
        for shared in [SharedWrites::Refused, SharedWrites::Unsafe] {
            let message = grant_socket_permitted(SchemaMode::AgentBox, shared)
                .expect_err("agentbox without --own-database must refuse");
            assert!(
                message.contains("--own-database"),
                "names the flag: {message}"
            );
            assert!(message.contains("D16"), "names the decision: {message}");
        }
        assert!(
            grant_socket_permitted(SchemaMode::AgentBox, SharedWrites::Owned).is_ok(),
            "a database declared the member's own may be granted from"
        );
        for shared in [
            SharedWrites::Refused,
            SharedWrites::Unsafe,
            SharedWrites::Owned,
        ] {
            assert!(
                grant_socket_permitted(SchemaMode::Stratum, shared).is_ok(),
                "the per-tenant schema is always the member's own"
            );
        }
    }

    #[test]
    fn configured_embedder_failure_refuses_store() {
        let err = require_embedding::<&str>(Some(Err("connection refused"))).expect_err("refused");
        assert!(err.to_string().contains("nothing was stored"), "says why");
        assert_eq!(
            require_embedding::<&str>(Some(Ok("[1,2]".to_owned()))).expect("ok"),
            Some("[1,2]".to_owned()),
            "vector passed through"
        );
        assert_eq!(
            require_embedding::<&str>(None).expect("unchanged"),
            None,
            "no embedder configured: unchanged"
        );
    }
}
