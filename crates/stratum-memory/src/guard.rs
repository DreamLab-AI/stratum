//! Decisions that do not need a database: which calls are admitted, what a
//! tool result looks like, how the shared table's read rules are expressed.
//!
//! Everything here is a pure function so it can be tested without Postgres.
//! `main.rs` calls [`admit`] before any tool code runs, so a refused call can
//! never reach a query.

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

/// Turn a tool outcome into the MCP `tools/call` result object.
///
/// The structured body always carries `"success"`: `true` on `Ok`, `false` on
/// `Err` (with `"error"`, and `"refused": true` for a [`Refusal`]). It is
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
/// exclude, `$4` the limit.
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
                 AND NOT (namespace = ANY($3::text[]))) \
             SELECT {COLUMNS} FROM ns \
             ORDER BY embedding <=> $1::text::ruvector(384) LIMIT $4"
        )
    } else {
        // $2 and $3 are still bound by the caller; name them so the statement
        // has a type for each.
        format!(
            "SELECT {COLUMNS} FROM memory_entries \
             WHERE embedding IS NOT NULL AND {NOT_EXPIRED_SQL} \
               AND $2::text IS NULL AND cardinality($3::text[]) = 0 \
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
