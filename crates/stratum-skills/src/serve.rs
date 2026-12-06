//! `stratum-skills serve`: the Tier 1 skill discovery MCP server, over
//! standard input and output (newline-delimited JSON-RPC).
//!
//! Every harness in a workspace registers it, so all of them share one
//! discovery surface over the read-only store:
//!
//! - `skills_search(query, limit?, include_unavailable?)`: ranked matches by
//!   TF-IDF over each skill's name, description and `SKILL.md` text. Skills
//!   that cannot work here are left out unless asked for, and then say why.
//! - `skills_load(name, file?)`: the skill's `SKILL.md` (or one file inside
//!   the skill), stamped with its digest and provenance. Refused for a skill
//!   that is unavailable, with the reason.
//! - `skills_list(include_unavailable?)`: every skill and whether it works.
//!
//! Availability is the cheap part of `check` (commands, sidecar sockets and
//! bridge, credentials), recomputed at most every 30 seconds, so a sidecar
//! that goes away takes its skills out of discovery on the next call without
//! restarting anything. Nothing here leaves the workspace: no prompt or
//! query is sent anywhere.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::catalogue::{Index, IndexEntry};
use crate::check::{probe_command, probe_sidecar};

const AVAILABILITY_TTL: Duration = Duration::from_secs(30);
const DESCRIPTION_CHARS: usize = 400;
/// Largest file `skills_load` returns.
const MAX_LOAD_BYTES: u64 = 512 * 1024;

struct Doc {
    entry: IndexEntry,
    /// Term frequencies, field-weighted.
    tf: HashMap<String, f64>,
    len: f64,
}

/// Whether to include skills that cannot work in this workspace.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Listing {
    AvailableOnly,
    All,
}

/// Whether a tool call succeeded.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Success,
    Failure,
}

struct Server {
    store: PathBuf,
    sidecars: PathBuf,
    docs: Vec<Doc>,
    idf: HashMap<String, f64>,
    avg_len: f64,
    cache: Option<(Instant, BTreeMap<String, Vec<String>>)>,
}

fn tokens(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() > 1)
        .map(str::to_lowercase)
}

impl Server {
    fn open(store: &Path, sidecars: &Path) -> Result<Self> {
        let index = Index::read(store)?;
        let mut docs = Vec::new();
        let mut df: HashMap<String, f64> = HashMap::new();
        for entry in index.skills {
            let body =
                fs::read_to_string(store.join(&entry.name).join("SKILL.md")).unwrap_or_default();
            let mut tf: HashMap<String, f64> = HashMap::new();
            for (text, weight) in [
                (entry.name.replace('-', " "), 4.0),
                (entry.description.clone(), 2.0),
                (body, 1.0),
            ] {
                for t in tokens(&text) {
                    *tf.entry(t).or_default() += weight;
                }
            }
            for t in tf.keys() {
                *df.entry(t.clone()).or_default() += 1.0;
            }
            let len = tf.values().sum();
            docs.push(Doc { entry, tf, len });
        }
        let n = f64::from(u32::try_from(docs.len().max(1)).unwrap_or(u32::MAX));
        let idf = df
            .into_iter()
            .map(|(t, d)| (t, ((n - d + 0.5) / (d + 0.5) + 1.0).ln()))
            .collect();
        let avg_len = docs.iter().map(|d| d.len).sum::<f64>() / n;
        Ok(Self {
            store: store.to_path_buf(),
            sidecars: sidecars.to_path_buf(),
            docs,
            idf,
            avg_len,
            cache: None,
        })
    }

    /// Skill name to its missing requirements (empty: available).
    fn availability(&mut self) -> &BTreeMap<String, Vec<String>> {
        let stale = self
            .cache
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() > AVAILABILITY_TTL);
        if stale {
            let mut commands = HashMap::new();
            let mut sidecars = HashMap::new();
            let mut map = BTreeMap::new();
            for d in &self.docs {
                let mut missing = Vec::new();
                for c in &d.entry.commands {
                    let p = commands
                        .entry(c.clone())
                        .or_insert_with(|| probe_command(c));
                    if !p.ok {
                        missing.push(format!("command {c}: {}", p.detail));
                    }
                }
                for s in &d.entry.sidecars {
                    let p = sidecars
                        .entry(s.clone())
                        .or_insert_with(|| probe_sidecar(&self.sidecars, s));
                    if !p.ok {
                        missing.push(format!("sidecar {s}: {}", p.detail));
                    }
                }
                for v in &d.entry.credentials {
                    if std::env::var(v).map_or(true, |x| x.is_empty()) {
                        missing.push(format!("credential {v}: not set"));
                    }
                }
                map.insert(d.entry.name.clone(), missing);
            }
            self.cache = Some((Instant::now(), map));
        }
        &self.cache.as_ref().expect("filled above").1
    }

    fn search(&mut self, query: &str, limit: usize, listing: Listing) -> Value {
        let q: Vec<String> = tokens(query).collect();
        let (k1, b) = (1.2, 0.75);
        let mut scored: Vec<(f64, usize)> = self
            .docs
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let s = q
                    .iter()
                    .map(|t| {
                        let f = d.tf.get(t).copied().unwrap_or(0.0);
                        let idf = self.idf.get(t).copied().unwrap_or(0.0);
                        idf * f * (k1 + 1.0) / (f + k1 * (1.0 - b + b * d.len / self.avg_len))
                    })
                    .sum();
                (s, i)
            })
            .filter(|(s, _)| *s > 0.0)
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let avail = self.availability().clone();
        let results: Vec<Value> = scored
            .into_iter()
            .filter_map(|(score, i)| {
                let e = &self.docs[i].entry;
                let missing = avail.get(&e.name).cloned().unwrap_or_default();
                (listing == Listing::All || missing.is_empty()).then(|| {
                    json!({
                        "name": e.name,
                        "score": (score * 100.0).round() / 100.0,
                        "available": missing.is_empty(),
                        "missing": missing,
                        "description": e.description.chars().take(DESCRIPTION_CHARS).collect::<String>(),
                        "load": format!("skills_load(name=\"{}\")", e.name),
                    })
                })
            })
            .take(limit)
            .collect();
        json!({ "query": query, "results": results })
    }

    fn load(&mut self, name: &str, file: Option<&str>) -> Result<String, String> {
        let entry = self
            .docs
            .iter()
            .find(|d| d.entry.name == name)
            .map(|d| d.entry.clone())
            .ok_or_else(|| format!("no skill named {name:?}; use skills_search"))?;
        let missing = self.availability().get(name).cloned().unwrap_or_default();
        if !missing.is_empty() {
            return Err(format!(
                "{name} is unavailable here: {}",
                missing.join("; ")
            ));
        }
        let rel = file.unwrap_or("SKILL.md");
        let rel_path = Path::new(rel);
        if rel_path.is_absolute()
            || rel_path
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(format!("{rel:?} is not a path inside the skill"));
        }
        let path = self.store.join(name).join(rel_path);
        let meta = fs::metadata(&path).map_err(|_| format!("{name} has no file {rel:?}"))?;
        if !meta.is_file() || meta.len() > MAX_LOAD_BYTES {
            return Err(format!(
                "{rel:?} is not a loadable file (at most {MAX_LOAD_BYTES} bytes)"
            ));
        }
        let text = fs::read_to_string(&path).map_err(|_| format!("{rel:?} is not UTF-8 text"))?;
        Ok(format!(
            "<!-- skill {name} · {} · {} · /run/skills/{name}/{rel} -->\n{text}",
            entry.digest, entry.provenance
        ))
    }

    fn list(&mut self, listing: Listing) -> Value {
        let avail = self.availability().clone();
        let skills: Vec<Value> = self
            .docs
            .iter()
            .filter_map(|d| {
                let missing = avail.get(&d.entry.name).cloned().unwrap_or_default();
                (listing == Listing::All || missing.is_empty()).then(|| {
                    json!({"name": d.entry.name, "tier0": d.entry.tier0, "available": missing.is_empty(), "missing": missing})
                })
            })
            .collect();
        json!({ "skills": skills })
    }
}

fn tools() -> Value {
    json!([
        {
            "name": "skills_search",
            "description": "Search the workspace's approved skills by what you want to do. Returns ranked skills that work here (name, description, how to load). Load one with skills_load before following it.",
            "inputSchema": {"type": "object", "properties": {
                "query": {"type": "string", "description": "What you want to do, in words."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 25, "default": 8},
                "include_unavailable": {"type": "boolean", "default": false, "description": "Also list skills that cannot work here, with the reason."}
            }, "required": ["query"]}
        },
        {
            "name": "skills_load",
            "description": "Load a skill's SKILL.md (or one file inside it, such as references/x.md) to follow it. Stamped with digest and provenance.",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string"},
                "file": {"type": "string", "description": "A path inside the skill; default SKILL.md."}
            }, "required": ["name"]}
        },
        {
            "name": "skills_list",
            "description": "List every approved skill and whether it works in this workspace.",
            "inputSchema": {"type": "object", "properties": {
                "include_unavailable": {"type": "boolean", "default": false}
            }}
        }
    ])
}

fn text_result(text: &str, outcome: Outcome) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": outcome == Outcome::Failure})
}

/// Serves until standard input closes.
///
/// # Errors
///
/// When the store index cannot be read, or standard output fails.
pub(crate) fn serve(store: &Path, sidecars: &Path) -> Result<()> {
    let mut server = Server::open(store, sidecars)?;
    let stdin = io::stdin();
    let mut out = io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.context("read stdin")?;
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = msg.get("id").cloned() else {
            continue;
        }; // notification
        let method = msg["method"].as_str().unwrap_or("");
        let p = &msg["params"];
        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": p["protocolVersion"].as_str().unwrap_or("2025-03-26"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "stratum-skills", "version": env!("CARGO_PKG_VERSION")}
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools()})),
            "tools/call" => {
                let args = &p["arguments"];
                let listing = if args["include_unavailable"].as_bool().unwrap_or(false) {
                    Listing::All
                } else {
                    Listing::AvailableOnly
                };
                Ok(match p["name"].as_str().unwrap_or("") {
                    "skills_search" => {
                        let limit =
                            usize::try_from(args["limit"].as_u64().unwrap_or(8).clamp(1, 25))
                                .unwrap_or(25);
                        let v = server.search(args["query"].as_str().unwrap_or(""), limit, listing);
                        text_result(&serde_json::to_string_pretty(&v)?, Outcome::Success)
                    }
                    "skills_load" => match server
                        .load(args["name"].as_str().unwrap_or(""), args["file"].as_str())
                    {
                        Ok(t) => text_result(&t, Outcome::Success),
                        Err(e) => text_result(&e, Outcome::Failure),
                    },
                    "skills_list" => text_result(
                        &serde_json::to_string_pretty(&server.list(listing))?,
                        Outcome::Success,
                    ),
                    other => text_result(&format!("unknown tool {other}"), Outcome::Failure),
                })
            }
            other => Err(json!({"code": -32601, "message": format!("method not found: {other}")})),
        };
        let reply = match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
        };
        writeln!(out, "{reply}")?;
        out.flush()?;
    }
    Ok(())
}
