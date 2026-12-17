//! `stratum-skills serve`: the Tier 1 skill discovery MCP server, over
//! standard input and output (newline-delimited JSON-RPC).
//!
//! Every harness in a workspace registers it, so all of them share one
//! discovery surface over the read-only reviewed store and, when one is
//! configured, the member store layered over it ([`crate::layer`]):
//!
//! - `skills_search(query, limit?, include_unavailable?)`: ranked matches by
//!   BM25 over each skill's name, description and `SKILL.md` text. Skills
//!   that cannot work here are left out unless asked for, and then say why.
//! - `skills_load(name, file?)`: the skill's `SKILL.md` (or one file inside
//!   the skill), stamped with its digest and provenance. Refused for a skill
//!   that is unavailable, with the reason.
//! - `skills_list(include_unavailable?)`: every skill and whether it works,
//!   and, with a member store, how many skills and bytes that store holds.
//!
//! Every result says whether the skill is `reviewed` or `member` (made on
//! this node, reviewed by nobody), and loading a member skill puts a notice
//! on the first line. A member skill with a reviewed skill's name is hidden
//! and listed under `clashes`.
//!
//! Availability is the cheap part of `check` (commands, sidecar sockets and
//! bridge, local hub health, pod discovery and credentials). Search and list
//! cache it for 30 seconds. Loading a pod-backed skill rechecks that skill
//! immediately, including after an installation stops or resumes. A full
//! refresh reads any changes to the member index, so additions and removals
//! appear within 30 seconds. Nothing here leaves the workspace: no prompt or query
//! is sent anywhere.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::build::STORE_MOUNT;
use crate::catalogue::{IndexEntry, Origin};
use crate::check::{probe_command, probe_sidecar};
use crate::layer::{self, Layered};
use crate::member::{self, Usage};

const AVAILABILITY_TTL: Duration = Duration::from_secs(30);
const DESCRIPTION_CHARS: usize = 400;
/// Largest file `skills_load` returns.
const MAX_LOAD_BYTES: u64 = 512 * 1024;

struct Doc {
    entry: IndexEntry,
    /// The store holding the skill's files.
    store: PathBuf,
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
    reviewed: PathBuf,
    member: Option<PathBuf>,
    sidecars: PathBuf,
    apps: PathBuf,
    discovery: crate::profile::Discovery,
    corpus: Corpus,
    /// The member index as last read, to tell when it changes.
    member_seen: Option<String>,
    /// What the member store held when its index was last read; `None`
    /// when there is no member store.
    member_usage: Option<Usage>,
    cache: Option<(Instant, BTreeMap<String, Vec<String>>)>,
}

/// The searchable skills of both stores.
struct Corpus {
    docs: Vec<Doc>,
    idf: HashMap<String, f64>,
    avg_len: f64,
    /// One line per member skill hidden by a reviewed skill of its name.
    clashes: Vec<String>,
}

fn tokens(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() > 1)
        .map(str::to_lowercase)
}

impl Corpus {
    fn new(layered: Layered) -> Self {
        let clashes = layered.clash_lines();
        let mut docs = Vec::new();
        let mut df: HashMap<String, f64> = HashMap::new();
        for layer::Layer { entry, store } in layered.skills {
            let body =
                fs::read_to_string(store.join(&entry.name).join("SKILL.md")).unwrap_or_default();
            let mut tf: HashMap<String, f64> = HashMap::new();
            // A long guide can mention many neighbouring workflows. Keep those
            // mentions searchable without drowning out a stated purpose.
            for (text, weight) in [
                (entry.name.replace('-', " "), 4.0),
                (entry.description.clone(), 2.0),
                (body, 0.1),
            ] {
                for t in tokens(&text) {
                    *tf.entry(t).or_default() += weight;
                }
            }
            for t in tf.keys() {
                *df.entry(t.clone()).or_default() += 1.0;
            }
            let len = tf.values().sum();
            docs.push(Doc {
                entry,
                store,
                tf,
                len,
            });
        }
        let n = f64::from(u32::try_from(docs.len().max(1)).unwrap_or(u32::MAX));
        let idf = df
            .into_iter()
            .map(|(t, d)| (t, ((n - d + 0.5) / (d + 0.5) + 1.0).ln()))
            .collect();
        let avg_len = docs.iter().map(|d| d.len).sum::<f64>() / n;
        Self {
            docs,
            idf,
            avg_len,
            clashes,
        }
    }
}

/// Tells the workspace's log (standard error; standard output is the
/// protocol) what the member store has that is not being served.
fn log_member_store(layered: &Layered) {
    let mut err = io::stderr().lock();
    for name in &layered.clashes {
        writeln!(
            err,
            "stratum-skills: clash: {name} is in both stores; the reviewed one is used"
        )
        .ok();
    }
    for note in &layered.notes {
        writeln!(err, "stratum-skills: {note}").ok();
    }
}

impl Server {
    fn open(
        reviewed: &Path,
        member: Option<&Path>,
        sidecars: &Path,
        apps: &Path,
        profile: Option<&Path>,
        registry: Option<&Path>,
    ) -> Result<Self> {
        let layered = layer::read(reviewed, member)?;
        log_member_store(&layered);
        let mut discovery = crate::profile::Discovery::load(reviewed, profile)?;
        let path = registry.unwrap_or_else(|| Path::new("/etc/stratum/mcp.json"));
        if registry.is_some() || path.try_exists()? {
            discovery.declare(crate::check::read_registry(path)?.keys());
        }
        Ok(Self {
            discovery,
            reviewed: reviewed.to_path_buf(),
            member: member.map(Path::to_path_buf),
            sidecars: sidecars.to_path_buf(),
            apps: apps.to_path_buf(),
            corpus: Corpus::new(layered),
            member_seen: member.and_then(member_index_text),
            member_usage: member.and_then(member::usage),
            cache: None,
        })
    }

    /// Reads both stores again if the member index is not the one last
    /// seen. A reviewed index that cannot be read now leaves the skills
    /// already being served.
    fn refresh(&mut self) {
        let Some(member) = self.member.as_deref() else {
            return;
        };
        let now = member_index_text(member);
        if now == self.member_seen {
            return;
        }
        if let Ok(layered) = layer::read(&self.reviewed, Some(member)) {
            log_member_store(&layered);
            self.corpus = Corpus::new(layered);
            self.member_seen = now;
            self.member_usage = member::usage(member);
        }
    }

    /// Skill name to its missing requirements (empty: available).
    fn availability(&mut self, loading: Option<&str>) -> &BTreeMap<String, Vec<String>> {
        let stale = self
            .cache
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() > AVAILABILITY_TTL);
        if stale {
            self.refresh();
        }
        // A warm search result is not a live capability. Refresh only the
        // requested entry without extending the TTL of the other skills.
        let selected = loading.and_then(|name| {
            self.corpus.docs.iter().find(|d| {
                d.entry.name == name
                    && d.entry
                        .mcp
                        .iter()
                        .any(|n| crate::profile::pod_server(n).is_some())
            })
        });
        if stale || selected.is_some() {
            let mut commands = HashMap::new();
            let mut sidecars = HashMap::new();
            let hub = crate::hub::Snapshot::default();
            let mut applications = HashMap::new();
            let mut map = BTreeMap::new();
            let docs = if stale {
                self.corpus.docs.as_slice()
            } else {
                std::slice::from_ref(selected.expect("selected above"))
            };
            for d in docs {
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
                for name in &d.entry.mcp {
                    if let Some(app) = name.strip_prefix("app:") {
                        missing.push(format!("application {app} is not bound for this member"));
                    } else if self.discovery.duplicates.contains(name) {
                        missing.push(format!("MCP server {name} has conflicting definitions"));
                    } else if self.discovery.residents.contains(name) {
                        if let Err(reason) = hub.require(&self.sidecars, name) {
                            missing.push(reason);
                        }
                    } else if let Some(status) = self.discovery.workspace(name, &self.sidecars) {
                        if let Err(reason) = status {
                            missing.push(reason);
                        }
                    } else if let Some(id) = crate::profile::pod_server(name) {
                        let check = applications
                            .entry(name.clone())
                            .or_insert_with(|| crate::reach::capability(&self.apps, id));
                        if let Err(reason) = check {
                            missing.push(reason.clone());
                        }
                    } else if !self.discovery.declared.contains(name) {
                        missing.push(format!(
                            "MCP server {name} is absent from the profile and registry"
                        ));
                    }
                }
                for v in &d.entry.credentials {
                    if std::env::var(v).map_or(true, |x| x.is_empty()) {
                        missing.push(format!("credential {v}: not set"));
                    }
                }
                map.insert(d.entry.name.clone(), missing);
            }
            if stale {
                self.cache = Some((Instant::now(), map));
            } else {
                self.cache.as_mut().expect("warm cache").1.extend(map);
            }
        }
        &self.cache.as_ref().expect("filled above").1
    }

    fn search(&mut self, query: &str, limit: usize, listing: Listing) -> Value {
        // First, because it may re-read the stores.
        let avail = self.availability(None).clone();
        let q: Vec<String> = tokens(query).collect();
        let (k1, b) = (1.2, 0.75);
        let mut scored: Vec<(f64, usize)> = self
            .corpus
            .docs
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let s = q
                    .iter()
                    .map(|t| {
                        let f = d.tf.get(t).copied().unwrap_or(0.0);
                        let idf = self.corpus.idf.get(t).copied().unwrap_or(0.0);
                        idf * f * (k1 + 1.0)
                            / (f + k1 * (1.0 - b + b * d.len / self.corpus.avg_len))
                    })
                    .sum();
                (s, i)
            })
            .filter(|(s, _)| *s > 0.0)
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let results: Vec<Value> = scored
            .into_iter()
            .filter_map(|(score, i)| {
                let e = &self.corpus.docs[i].entry;
                let missing = avail.get(&e.name).cloned().unwrap_or_default();
                (listing == Listing::All || missing.is_empty()).then(|| {
                    with_origin(
                        json!({
                            "name": e.name,
                            "score": (score * 100.0).round() / 100.0,
                            "available": missing.is_empty(),
                            "missing": missing,
                            "description": e.description.chars().take(DESCRIPTION_CHARS).collect::<String>(),
                            "load": format!("skills_load(name=\"{}\")", e.name),
                        }),
                        e,
                    )
                })
            })
            .take(limit)
            .collect();
        self.with_clashes(json!({ "query": query, "results": results }))
    }

    fn load(&mut self, name: &str, file: Option<&str>) -> Result<String, String> {
        // First, because it may re-read the stores.
        let missing = self
            .availability(Some(name))
            .get(name)
            .cloned()
            .unwrap_or_default();
        let (entry, store) = self
            .corpus
            .docs
            .iter()
            .find(|d| d.entry.name == name)
            .map(|d| (d.entry.clone(), d.store.clone()))
            .ok_or_else(|| format!("no skill named {name:?}; use skills_search"))?;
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
        let path = store.join(name).join(rel_path);
        let meta = fs::metadata(&path).map_err(|_| format!("{name} has no file {rel:?}"))?;
        if !meta.is_file() || meta.len() > MAX_LOAD_BYTES {
            return Err(format!(
                "{rel:?} is not a loadable file (at most {MAX_LOAD_BYTES} bytes)"
            ));
        }
        let text = fs::read_to_string(&path).map_err(|_| format!("{rel:?} is not UTF-8 text"))?;
        Ok(match entry.origin {
            Origin::Reviewed => format!(
                "<!-- skill {name} · {} · {} · {STORE_MOUNT}/{name}/{rel} -->\n{text}",
                entry.digest, entry.provenance
            ),
            Origin::Member => format!(
                "> Notice: {name} is a member-made skill, added on this node{} and not reviewed by its administrator. Check what it asks for before you follow it.\n\
                 <!-- skill {name} · {} · {} · {} -->\n{text}",
                entry
                    .added
                    .as_deref()
                    .map(|at| format!(" at {at}"))
                    .unwrap_or_default(),
                entry.digest,
                entry.provenance,
                path.display()
            ),
        })
    }

    fn list(&mut self, listing: Listing) -> Value {
        let avail = self.availability(None).clone();
        let skills: Vec<Value> = self.corpus.docs
            .iter()
            .filter_map(|d| {
                let missing = avail.get(&d.entry.name).cloned().unwrap_or_default();
                (listing == Listing::All || missing.is_empty()).then(|| {
                    with_origin(
                        json!({"name": d.entry.name, "tier0": d.entry.tier0, "available": missing.is_empty(), "missing": missing}),
                        &d.entry,
                    )
                })
            })
            .collect();
        let mut result = json!({ "skills": skills });
        if let Some(usage) = self.member_usage {
            result["member_store"] = json!(usage);
        }
        self.with_clashes(result)
    }

    /// `result` with a `clashes` list, when there is a clash to show.
    fn with_clashes(&self, mut result: Value) -> Value {
        if !self.corpus.clashes.is_empty() {
            result["clashes"] = json!(self.corpus.clashes);
        }
        result
    }
}

/// `result` with the skill's `origin` and, for a member skill, when it was
/// `added`.
fn with_origin(mut result: Value, entry: &IndexEntry) -> Value {
    result["origin"] = json!(entry.origin.as_str());
    if let (Origin::Member, Some(at)) = (entry.origin, &entry.added) {
        result["added"] = json!(at);
    }
    result
}

/// The member store's index as text; `None` when it cannot be read.
fn member_index_text(member: &Path) -> Option<String> {
    fs::read_to_string(member.join("index.json")).ok()
}

fn tools() -> Value {
    json!([
        {
            "name": "skills_search",
            "description": "Search the workspace's skills by what you want to do. Returns ranked skills that work here (name, description, origin, how to load). origin is \"reviewed\" (approved by the node's administrator) or \"member\" (made on this node, reviewed by nobody). Load one with skills_load before following it.",
            "inputSchema": {"type": "object", "properties": {
                "query": {"type": "string", "description": "What you want to do, in words."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 25, "default": 8},
                "include_unavailable": {"type": "boolean", "default": false, "description": "Also list skills that cannot work here, with the reason."}
            }, "required": ["query"]}
        },
        {
            "name": "skills_load",
            "description": "Load a skill's SKILL.md (or one file inside it, such as references/x.md) to follow it. Stamped with digest and provenance; a member-made, unreviewed skill starts with a notice saying so.",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string"},
                "file": {"type": "string", "description": "A path inside the skill; default SKILL.md."}
            }, "required": ["name"]}
        },
        {
            "name": "skills_list",
            "description": "List every skill, whether it works in this workspace, and its origin (reviewed, or member-made and unreviewed).",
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
/// When the reviewed store's index cannot be read, or standard output fails.
pub(crate) fn serve(
    store: &Path,
    member: Option<&Path>,
    sidecars: &Path,
    apps: &Path,
    profile: Option<&Path>,
    registry: Option<&Path>,
) -> Result<()> {
    let mut server = Server::open(store, member, sidecars, apps, profile, registry)?;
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

#[cfg(test)]
mod tests;
