//! Optional shared-reader behaviour for the existing MCP recall workflow.
//! All SQL access stays in the shared reader. This module only shapes results.
use super::{decode_jsonb_text, tool_definitions, MemoryState, SchemaMode};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use tokio_postgres::Row;

pub(super) async fn validate(tx: &tokio_postgres::Transaction<'_>) -> Result<()> {
    tx.query(
        &format!(
            "SELECT namespace,key,value,source_type,embedding,metadata,updated_at,created_at
                  FROM public.memory_entries WHERE {} LIMIT 0",
            super::NOT_EXPIRED_SQL
        ),
        &[],
    )
    .await
    .context("compact search requires the existing shared memory layout")?;
    Ok(())
}

pub(super) fn tools() -> Value {
    let mut tools = tool_definitions(SchemaMode::Shared);
    if let Some(list) = tools.as_array_mut() {
        list.retain(|t| {
            matches!(
                t["name"].as_str(),
                Some("memory_search" | "memory_retrieve" | "memory_list" | "memory_health")
            )
        });
        for tool in list.iter_mut() {
            if tool["name"] == "memory_list" {
                let p = &mut tool["inputSchema"]["properties"];
                p["namespace"]["default"] = json!("default");
                p["limit"] = json!({"type":"integer","minimum":1,"maximum":100,"default":100});
            }
            if tool["name"] == "memory_search" {
                let p = &mut tool["inputSchema"]["properties"];
                p["limit"] = json!({"type":"integer","minimum":1,"maximum":200,"default":5});
                p["namespace"]["default"] = json!("default");
                p["min_score"] = json!({"type":"number","default":0.55});
                p["full"] = json!({"type":"boolean","default":false});
                p["source_type"] = json!({"type":"string"});
                p["snippet_chars"] = json!({"type":"integer","minimum":1,"default":300});
                tool["description"]=json!("Search one namespace or * for unprotected namespaces. Retrieve the whole entry by namespace and key before relying on a snippet.");
            }
        }
        list.push(json!({
            "name":"memory_usage",
            "description":"Read-only action alias. Search uses value or key as the query. List returns up to 100 entries.",
            "inputSchema":{"type":"object","required":["action"],"properties":{
                "action":{"type":"string","enum":["retrieve","list","search"]},
                "namespace":{"type":"string","default":"default"},
                "key":{"type":"string"},"value":{"type":"string"},
                "limit":{"type":"integer","minimum":1,"maximum":200},
                "min_score":{"type":"number"},"snippet_chars":{"type":"integer","minimum":1},
                "full":{"type":"boolean"},"source_type":{"type":"string"}
            }}
        }));
    }
    tools
}

// Keep the alias closed over read operations. Never dispatch an arbitrary
// client-supplied action as a tool name, even on a private operator socket.
#[derive(Debug, PartialEq)]
pub(super) enum Usage {
    Retrieve(Value),
    List(Value),
    Search(Value),
}

impl Usage {
    pub(super) fn read(args: &Value) -> Result<Self> {
        let namespace = match args.get("namespace") {
            None => "default",
            Some(Value::String(ns)) if ns.is_empty() => "default",
            Some(Value::String(ns)) => ns,
            _ => anyhow::bail!("invalid namespace"),
        };
        let mut input = json!({"namespace":namespace});
        match super::req_str(args, "action")? {
            "retrieve" => {
                input["key"] = json!(super::req_str(args, "key")?);
                Ok(Self::Retrieve(input))
            }
            "list" => {
                input["limit"] = json!(100);
                Ok(Self::List(input))
            }
            "search" => {
                let query = match args.get("value") {
                    None => super::req_str(args, "key")?,
                    Some(Value::String(v)) if v.is_empty() => super::req_str(args, "key")?,
                    Some(Value::String(v)) => v,
                    _ => anyhow::bail!("invalid search value"),
                };
                input["query"] = json!(query);
                for field in ["limit", "min_score", "snippet_chars", "full", "source_type"] {
                    if let Some(v) = args.get(field) {
                        input[field] = v.clone();
                    }
                }
                Ok(Self::Search(input))
            }
            _ => anyhow::bail!("memory_usage only supports retrieve, list and search"),
        }
    }
}

pub(super) fn value(state: &MemoryState, raw: &str) -> Value {
    let text = decode_jsonb_text(raw);
    if state.compact_search {
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    } else {
        Value::String(text)
    }
}

pub(super) fn retrieved(state: &MemoryState, r: &Row, meta: &Value) -> Value {
    let mut out = json!({"found":true,"action":"retrieve","namespace":r.get::<_,&str>(0),
        "key":r.get::<_,&str>(1),"value":value(state,r.get::<_,Option<&str>>(2).unwrap_or_default()),
        "source_type":r.get::<_,&str>(4),"storage":"ruvector-postgres"});
    if meta["evidence"].as_array().is_some_and(|a| !a.is_empty()) {
        out["evidence"] = meta["evidence"].clone();
        out["evidence_state"] = json!(meta["evidence_state"].as_str().unwrap_or("complete"));
    }
    out
}

// The reference measures lengths in UTF-16 code units and drops a trailing
// high surrogate. Never split a Unicode scalar when slicing Rust text.
pub(super) fn prefix(text: &str, mut remaining: usize) -> String {
    text.chars()
        .take_while(|c| {
            if let Some(n) = remaining.checked_sub(c.len_utf16()) {
                remaining = n;
                true
            } else {
                false
            }
        })
        .collect()
}

fn snippet(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.to_owned();
    }
    if v.is_null() {
        return String::new();
    }
    if let Some(text) = v["text"].as_str() {
        let file = v["path"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or(v["file"].as_str());
        let path = [v["repo"].as_str(), file]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(":");
        if path.is_empty() {
            return text.to_owned();
        }
        return format!("{path}: {text}");
    }
    v.to_string()
}

pub(super) struct Options {
    pub(super) namespace: String,
    pub(super) source_type: Option<String>,
    pub(super) limit: i64,
    full: bool,
    chars: usize,
    floor: f64,
}

impl Options {
    pub(super) fn read(args: &Value) -> Result<Self> {
        let string = |k: &str| -> Result<Option<String>> {
            args.get(k)
                .map(|v| v.as_str().map(str::to_owned).context("invalid filter"))
                .transpose()
        };
        Ok(Self {
            namespace: string("namespace")?
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "default".into()),
            source_type: string("source_type")?.filter(|s| !s.is_empty() && s != "*"),
            limit: args["limit"]
                .as_i64()
                .filter(|n| *n > 0)
                .unwrap_or(5)
                .min(200),
            full: args["full"] == true,
            chars: args["snippet_chars"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n > 0)
                .unwrap_or(300),
            floor: args["min_score"].as_f64().unwrap_or(0.55),
        })
    }

    pub(super) fn shape(&self, mut raw: Value, query: &str) -> Result<Value> {
        let degraded = raw["mode"] == "keyword-fallback";
        let rows = raw["results"]
            .as_array_mut()
            .context("missing search results")?;
        let mut dropped = 0;
        if degraded {
            for row in &mut *rows {
                row["score"] = json!(0.5);
            }
        } else {
            let score = |v: &Value| v["score"].as_f64().unwrap_or(f64::NEG_INFINITY);
            rows.sort_by(|a, b| score(b).total_cmp(&score(a)));
            let n = rows.len();
            rows.retain(|r| score(r) >= self.floor);
            dropped = n - rows.len();
        }
        rows.truncate(usize::try_from(self.limit)?);
        let mut truncated = 0;
        if !self.full {
            for row in &mut *rows {
                let text = snippet(&row["value"]);
                let chars = text.encode_utf16().count();
                if chars > self.chars {
                    row["value"] = json!(format!("{}…", prefix(&text, self.chars)));
                    row["chars"] = json!(chars);
                    row["truncated"] = json!(true);
                    truncated += 1;
                }
            }
        }
        let count = rows.len();
        raw["count"] = json!(count);
        raw["action"] = json!("search");
        raw["namespace"] = json!(self.namespace);
        raw["query"] = json!(query);
        raw["min_score"] = json!(self.floor);
        if degraded {
            raw["degraded"] = json!(true);
        }
        if !self.full {
            raw["snippet_chars"] = json!(self.chars);
        }
        if dropped > 0 {
            raw["below_min_score"] = json!(dropped);
        }
        if truncated > 0 {
            raw["hint"] =
                json!("Use memory_retrieve with key and namespace for the complete value.");
        } else if count == 0 && dropped > 0 {
            raw["hint"] = json!("Lower min_score to include weaker matches.");
        }
        Ok(raw)
    }
}

// The governed memory server expands "*" only on search. List and retrieve are exact.
pub(super) fn lookup(state: &MemoryState, ns: Option<&str>) -> super::guard::NamespaceBind {
    if state.compact_search {
        super::guard::NamespaceBind {
            exact: Some(ns.filter(|s| !s.is_empty()).unwrap_or("default").to_owned()),
            exclude: Vec::new(),
        }
    } else {
        super::namespace_bind(ns, &state.protected_namespaces)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    #[test]
    fn isolated_surface() {
        let base = [
            "stratum-memory",
            "--socket",
            "member",
            "--pg-db",
            "db",
            "--pg-user",
            "u",
            "--pg-password-file",
            "p",
            "--compact-search",
        ];
        assert!(
            super::super::Args::try_parse_from(base).is_ok(),
            "read-only options"
        );
        for extra in [
            vec!["--unsafe-shared-writes"],
            vec!["--own-database"],
            vec!["--grant-socket", "grant"],
        ] {
            assert!(
                super::super::Args::try_parse_from(base.into_iter().chain(extra)).is_err(),
                "incompatible surface"
            );
        }
        let list = tools();
        assert_eq!(list.as_array().expect("tools").len(), 5);
        assert_eq!(list[4]["name"], "memory_usage");
        assert_eq!(
            list[4]["inputSchema"]["properties"]["action"]["enum"],
            json!(["retrieve", "list", "search"])
        );
        assert_eq!(list[0]["name"], "memory_search");
        assert_eq!(list[0]["inputSchema"]["properties"]["limit"]["default"], 5);
        let defaults = Options::read(&json!({})).expect("defaults");
        assert_eq!(defaults.namespace, "default");
        assert_eq!(defaults.limit, 5);
        assert_eq!(defaults.chars, 300);
        let opts = Options::read(&json!({"namespace":"*","source_type":"agent","limit":999}))
            .expect("filter");
        assert_eq!(opts.source_type.as_deref(), Some("agent"));
        assert_eq!(opts.limit, 200);
        assert!(
            Options::read(&json!({"source_type":{}})).is_err(),
            "never silently widen filter"
        );
    }

    #[test]
    fn action_alias_only_builds_read_requests() {
        for bad in [
            json!({}),
            json!({"action":"store","key":"k","value":"x"}),
            json!({"action":"delete","key":"k"}),
            json!({"action":"memory_store"}),
            json!({"action":"search","query":"wrong field"}),
            json!({"action":"search","value":false,"key":"k"}),
            json!({"action":"retrieve","key":""}),
            json!({"action":"list","namespace":[]}),
        ] {
            assert!(Usage::read(&bad).is_err());
        }
        assert_eq!(
            Usage::read(&json!({"action":"list","namespace":"*","limit":2})).unwrap(),
            Usage::List(json!({"namespace":"*","limit":100}))
        );
        assert_eq!(
            Usage::read(&json!({"action":"retrieve","namespace":"","key":"k","value":"ignored"}))
                .unwrap(),
            Usage::Retrieve(json!({"namespace":"default","key":"k"}))
        );
        for (value, expected) in [("query", "query"), ("", "fallback")] {
            let Usage::Search(input) = Usage::read(
                &json!({"action":"search","namespace":"*","value":value,"key":"fallback",
                "source_type":"agent","full":true,"limit":3,"snippet_chars":14,"min_score":0.2}),
            )
            .unwrap() else {
                panic!("expected search")
            };
            assert_eq!(input["query"], expected);
            let opts = Options::read(&input).unwrap();
            assert_eq!(opts.namespace, "*");
            assert_eq!(opts.source_type.as_deref(), Some("agent"));
            assert!(opts.full);
            assert_eq!((opts.limit, opts.chars, opts.floor), (3, 14, 0.2));
        }
    }

    fn rows() -> Value {
        json!([
            {"key":"weak","value":"weak","score":0.23},
            {"key":"edge","value":"a🌙b","score":0.55},
            {"key":"long","value":"x".repeat(304),"score":0.95},
            {"key":"chunk","value":{"repo":"r","path":"p","text":"body"},"score":0.82},
            {"key":"file","value":{"file":"f","text":"file"},"score":0.62},
            {"key":"null","value":null,"score":0.64},
            {"key":"data","value":[1,2,3],"score":0.60}
        ])
    }

    #[test]
    fn floor_order_and_unicode() {
        let opts = Options::read(&json!({"snippet_chars":2,"limit":20})).expect("opts");
        let out = opts
            .shape(json!({"results":rows()}), "query")
            .expect("shape");
        assert_eq!(out["below_min_score"], 1);
        assert_eq!(out["results"][0]["key"], "long");
        assert_eq!(out["results"][5]["value"], "a…");
        assert_eq!(out["results"][5]["chars"], 4);
        let fallback = opts
            .shape(
                json!({"mode":"keyword-fallback","results":[{"key":"k","value":"v"}]}),
                "query",
            )
            .expect("fallback");
        assert_eq!(fallback["degraded"], true);
        assert_eq!(fallback["count"], 1);
    }

    #[test]
    #[ignore = "requires Node and STRATUM_TEST_MEMORY_TOOLS pointing to the trusted reference module"]
    fn compare_agentbox_shaping() {
        let mut cases = vec![];
        let mut actual = vec![];
        for limit in [1, 5, 10, 200] {
            for chars in [1, 2, 5, 300] {
                for floor in [0.0, 0.55, 0.99] {
                    for full in [false, true] {
                        let opts=Options::read(&json!({"limit":limit,"snippet_chars":chars,"min_score":floor,"full":full})).expect("opts");
                        let input = json!({"success":true,"results":rows()});
                        cases.push(json!([input,{"limit":limit,"snippetChars":chars,"minScore":floor,"full":full}]));
                        actual.push(opts.shape(input, "query").expect("shape"));
                    }
                }
            }
        }
        let mut child = Command::new("node")
            .args([
                "-e",
                r"
            const {shapeSearchResponse}=require(process.argv[1]);
            const cases=JSON.parse(require('fs').readFileSync(0,'utf8'));
            process.stdout.write(JSON.stringify(cases.map(([r,o])=>shapeSearchResponse(r,o))));
        ",
            ])
            .arg(std::env::var_os("STRATUM_TEST_MEMORY_TOOLS").expect("reference path"))
            .env_remove("NODE_OPTIONS")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("node");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(&serde_json::to_vec(&cases).expect("cases"))
            .expect("write");
        let out = child.wait_with_output().expect("reference");
        assert!(out.status.success(), "reference module failed");
        let expected: Vec<Value> = serde_json::from_slice(&out.stdout).expect("reference results");
        assert_eq!(expected.len(), actual.len());
        for (i, (a, b)) in actual.iter().zip(expected).enumerate() {
            assert_eq!(
                a["min_score"].as_f64(),
                b["min_score"].as_f64(),
                "case {i}, floor"
            );
            for field in ["results", "count", "below_min_score", "snippet_chars"] {
                assert_eq!(a[field], b[field], "case {i}, {field}");
            }
        }
    }
}
