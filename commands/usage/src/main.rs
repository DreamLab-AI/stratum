//! Member-local transcript accounting. Only counters and pseudonyms leave the parser.
mod patterns;
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Days, NaiveDate, Timelike, Utc};
use clap::Parser;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

#[derive(Parser)]
#[command(
    version,
    about = "Count Claude Code and Codex usage in selected local JSONL files"
)]
struct Options {
    /// JSONL files or directories to scan recursively, without following links.
    #[arg(required = true)]
    paths: Vec<PathBuf>,
    /// Inclusive UTC calendar days ending on --until.
    #[arg(long,default_value_t=7,default_value_if("patterns","true","90"),value_parser=clap::value_parser!(u32).range(1..=3660))]
    days: u32,
    /// Last included UTC date (YYYY-MM-DD). Defaults to today.
    #[arg(long)]
    until: Option<NaiveDate>,
    /// Number of rows per ranked table in the text view.
    #[arg(long,default_value_t=10,value_parser=clap::value_parser!(u32).range(1..=1000))]
    top: u32,
    /// Include all rows as JSON.
    #[arg(long)]
    json: bool,
    /// Emit private shell effectiveness patterns as JSON (default 90 days).
    #[arg(long, conflicts_with_all=["processes","top"])]
    patterns: bool,
    /// Match same-user local process names to observed project directories.
    #[arg(long)]
    processes: bool,
}

type Counts = BTreeMap<String, u64>;
type Table = BTreeMap<String, Bucket>;
#[derive(Default, Serialize)]
struct Bucket {
    events: u64,
    tokens: u128,
    uncached_input: u128,
    cache_read: u128,
    cache_write: u128,
    cache_read_basis_points: Option<u128>,
    output: u128,
    reasoning_in_output: u128,
    #[serde(skip)]
    ids: HashSet<String>,
    sessions: usize,
}

#[derive(Default, Serialize)]
struct Report {
    files: u64,
    invalid_records: u64,
    repeated_usage: u64,
    counter_decreases: u64,
    total: Bucket,
    by_day: Table,
    by_hour: Table,
    by_model: Table,
    by_project: Table,
    by_session: Table,
    by_source: Table,
    by_harness: Table,
    delegation_calls: u64,
    web_calls: u64,
    tools: Counts,
    mcp_servers: Counts,
    first_observed_input: u128,
    #[serde(skip_serializing_if = "Option::is_none")]
    live_processes: Option<BTreeMap<String, Counts>>,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Usage {
    input: u64,
    read: u64,
    write: u64,
    output: u64,
    reasoning: u64,
}
impl Usage {
    fn parse(v: &Value, codex: bool) -> Option<Self> {
        let optional = |key: &str| v.get(key).map_or(Some(0), Value::as_u64);
        let input = v["input_tokens"].as_u64()?;
        let output = v["output_tokens"].as_u64()?;
        let read = optional(if codex {
            "cached_input_tokens"
        } else {
            "cache_read_input_tokens"
        })?;
        let reasoning = optional("reasoning_output_tokens")?;
        if reasoning > output {
            return None;
        }
        Some(Self {
            input: if codex {
                input.checked_sub(read)?
            } else {
                input
            },
            read,
            write: optional("cache_creation_input_tokens")?,
            output,
            reasoning,
        })
    }
    fn context(self) -> u128 {
        self.input as u128 + self.read as u128 + self.write as u128
    }
}
impl Bucket {
    fn add(&mut self, id: &str, u: Usage) {
        self.events += 1;
        self.uncached_input += u.input as u128;
        self.cache_read += u.read as u128;
        self.cache_write += u.write as u128;
        let context = self.uncached_input + self.cache_read + self.cache_write;
        self.cache_read_basis_points = (self.cache_read * 10000).checked_div(context);
        self.output += u.output as u128;
        self.reasoning_in_output += u.reasoning as u128;
        self.tokens += u.context() + u.output as u128;
        self.ids.insert(id.into());
        self.sessions = self.ids.len();
    }
}

fn key(s: &str) -> String {
    format!("{:x}", Sha256::digest(s))[..20].to_owned()
}
fn project(path: Option<&str>) -> String {
    path.map(key).unwrap_or_else(|| "unknown".into())
}
fn label(s: &str) -> String {
    if !s.is_empty()
        && s.len() <= 96
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    {
        s.into()
    } else {
        "other".into()
    }
}
fn count(table: &mut Counts, name: &str) {
    *table.entry(label(name)).or_default() += 1
}

#[derive(Default)]
struct Scan {
    patterns: Option<patterns::Collector>,
    report: Report,
    seen_files: HashSet<(u64, u64)>,
    usage_ids: HashSet<(String, String)>,
    tool_ids: HashSet<(String, String)>,
    first: BTreeMap<String, (DateTime<Utc>, u128)>,
}

struct Stream {
    id: String,
    project: String,
    model: String,
    source: &'static str,
    previous: Option<u64>,
}
impl Scan {
    fn tool(&mut self, id: &str, name: &str, call: Option<&str>) {
        if let Some(c) = call {
            if !self.tool_ids.insert((id.into(), key(c))) {
                return;
            }
        }
        count(&mut self.report.tools, name);
        match name {
            "Task" | "Agent" | "spawn_agent" => self.report.delegation_calls += 1,
            "WebSearch" | "WebFetch" | "web_search_call" | "web_search" => {
                self.report.web_calls += 1
            }
            _ => (),
        }
        if let Some((server, _)) = name.strip_prefix("mcp__").and_then(|s| s.split_once("__")) {
            count(&mut self.report.mcp_servers, server);
        }
    }
    fn row(&mut self, st: &mut Stream, v: &Value, from: NaiveDate, to: NaiveDate) -> Result<()> {
        if let Some(patterns) = self.patterns.as_mut() {
            patterns.observe(&mut st.id, v);
            return Ok(());
        }
        let p = &v["payload"];
        let kind = v["type"].as_str().unwrap_or_default();
        let sub = p["type"].as_str().unwrap_or_default();
        match kind {
            "session_meta" => {
                if let Some(id) = p["id"].as_str() {
                    st.id = key(&format!("codex-{id}"))
                }
                st.project = project(p["cwd"].as_str());
                st.source = if p["source"].get("subagent").is_some() {
                    "subagent"
                } else {
                    match p["source"].as_str() {
                        Some("exec") => "exec",
                        Some("cli") => "cli",
                        Some("vscode") => "editor",
                        _ => "unspecified",
                    }
                };
                st.previous = None;
                st.model = "unknown".into();
                return Ok(());
            }
            "turn_context" => {
                st.model = label(p["model"].as_str().unwrap_or("unknown"));
                if let Some(c) = p["cwd"].as_str() {
                    st.project = key(c)
                }
                return Ok(());
            }
            "assistant" => {}
            "event_msg" if sub == "token_count" && !p["info"].is_null() => {}
            "response_item"
                if matches!(
                    sub,
                    "function_call" | "custom_tool_call" | "web_search_call"
                ) => {}
            _ => return Ok(()),
        }
        let at =
            DateTime::parse_from_rfc3339(v["timestamp"].as_str().context("timestamp")?)?.to_utc();
        let day = at.date_naive();
        let in_range = (from..=to).contains(&day);
        if kind == "response_item" {
            if in_range {
                self.tool(
                    &st.id,
                    p["name"].as_str().unwrap_or(sub),
                    p["call_id"].as_str().or(p["id"].as_str()),
                );
            }
            return Ok(());
        }
        let codex = kind != "assistant";
        let (usage, unique) = if codex {
            let info = &p["info"];
            let total = info["total_token_usage"]["total_tokens"]
                .as_u64()
                .context("missing cumulative count")?;
            let u = Usage::parse(&info["last_token_usage"], true).context("invalid usage")?;
            if st.previous.is_some_and(|last| total < last) {
                self.report.counter_decreases += 1
            }
            st.previous = Some(total);
            if total == 0 {
                return Ok(());
            }
            (u, Some(format!("total-{total}")))
        } else {
            let msg = &v["message"];
            if let Some(id) = v["sessionId"].as_str() {
                st.id = key(&format!("claude-{id}"))
            }
            st.project = project(v["cwd"].as_str());
            st.source = if v["isSidechain"] == true {
                "subagent"
            } else {
                "unspecified"
            };
            st.model = label(msg["model"].as_str().unwrap_or("unknown"));
            if in_range {
                for part in msg["content"].as_array().into_iter().flatten() {
                    if part["type"] == "tool_use" || part["type"] == "server_tool_use" {
                        self.tool(
                            &st.id,
                            part["name"].as_str().unwrap_or("unknown"),
                            part["id"].as_str(),
                        );
                    }
                }
            }
            if msg["usage"].is_null() {
                return Ok(());
            }
            (
                Usage::parse(&msg["usage"], false).context("invalid usage")?,
                msg["id"].as_str().or(v["requestId"].as_str()).map(key),
            )
        };
        if let Some(id) = unique {
            if !self.usage_ids.insert((st.id.clone(), id)) {
                if in_range {
                    self.report.repeated_usage += 1
                }
                return Ok(());
            }
        }
        let first = self
            .first
            .entry(st.id.clone())
            .or_insert((at, usage.context()));
        if at < first.0 {
            *first = (at, usage.context())
        }
        if !in_range {
            return Ok(());
        }
        let r = &mut self.report;
        r.total.add(&st.id, usage);
        for (table, name) in [
            (&mut r.by_day, day.to_string()),
            (&mut r.by_hour, format!("{:02}", at.hour())),
            (&mut r.by_model, st.model.clone()),
            (&mut r.by_project, st.project.clone()),
            (&mut r.by_session, st.id.clone()),
            (&mut r.by_source, st.source.into()),
            (
                &mut r.by_harness,
                if codex {
                    "codex".into()
                } else {
                    "claude".into()
                },
            ),
        ] {
            table.entry(name).or_default().add(&st.id, usage)
        }
        Ok(())
    }

    fn read(&mut self, path: &Path, from: NaiveDate, to: NaiveDate) -> Result<()> {
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            )
            .open(path)?;
        let metadata = file.metadata()?;
        ensure!(metadata.is_file(), "expected regular file");
        if !self.seen_files.insert((metadata.dev(), metadata.ino())) {
            return Ok(());
        }
        self.report.files += 1;
        let mut st = Stream {
            id: key(&format!("file-{}-{}", metadata.dev(), metadata.ino())),
            project: "unknown".into(),
            model: "unknown".into(),
            source: "unspecified",
            previous: None,
        };
        let mut reader = BufReader::new(file);
        let mut buf = Vec::new();
        const MAX: u64 = 16 * 1024 * 1024;
        loop {
            buf.clear();
            let n = reader.by_ref().take(MAX).read_until(b'\n', &mut buf)?;
            if n == 0 {
                break;
            }
            if n == MAX as usize && !buf.ends_with(b"\n") {
                reader.skip_until(b'\n')?;
                self.report.invalid_records += 1;
                continue;
            }
            if buf.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            if serde_json::from_slice::<Value>(&buf)
                .ok()
                .filter(Value::is_object)
                .and_then(|v| self.row(&mut st, &v, from, to).ok())
                .is_none()
            {
                self.report.invalid_records += 1;
            }
        }
        Ok(())
    }
}

fn live(projects: &Table) -> Result<BTreeMap<String, Counts>> {
    let mut result = BTreeMap::new();
    for entry in fs::read_dir("/proc")?.flatten() {
        if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        let path = entry.path();
        if !fs::metadata(&path).is_ok_and(|m| m.uid() == rustix::process::geteuid().as_raw()) {
            continue;
        }
        let Ok(cwd) = fs::read_link(path.join("cwd")) else {
            continue;
        };
        let Some(cwd) = cwd.to_str() else { continue };
        let id = key(cwd);
        if !projects.contains_key(&id) {
            continue;
        }
        if let Ok(name) = fs::read_to_string(path.join("comm")) {
            if matches!(
                name.trim(),
                "codex" | "claude" | "ruflo" | "claude-flow" | "stratum"
            ) {
                count(result.entry(id).or_default(), name.trim());
            }
        }
    }
    Ok(result)
}

/// Writes with `writeln!`, because `println!` panics when it cannot write.
fn display(out: &mut impl Write, r: &Report, top: usize) -> Result<()> {
    let total = &r.total;
    let percent = total
        .cache_read_basis_points
        .map_or("n/a".into(), |bp| format!("{}.{:02}%", bp / 100, bp % 100));
    writeln!(
        out,
        "Cache read share of input {percent}   Delegation calls {}   Web calls {}",
        r.delegation_calls, r.web_calls
    )?;
    writeln!(
        out,
        "{} tokens across {} sessions and {} calls",
        total.tokens, total.sessions, total.events
    )?;
    writeln!(
        out,
        "Uncached input {}   Cache reads {}   Cache writes {}   Output {} (includes {} reasoning)",
        total.uncached_input,
        total.cache_read,
        total.cache_write,
        total.output,
        total.reasoning_in_output
    )?;
    writeln!(out, "Input at first observed calls {}   Repeated usage {}   Counter decreases {}   Invalid records {}",r.first_observed_input,r.repeated_usage,r.counter_decreases,r.invalid_records)?;
    for (name, table) in [
        ("Harness", &r.by_harness),
        ("Source", &r.by_source),
        ("Model", &r.by_model),
        ("Project", &r.by_project),
        ("Session", &r.by_session),
        ("Day UTC", &r.by_day),
        ("Hour UTC", &r.by_hour),
    ] {
        let mut rows: Vec<_> = table.iter().collect();
        rows.sort_by_key(|(_, b)| std::cmp::Reverse(b.tokens));
        writeln!(out, "\n{name:<26}     Tokens  Sessions     Calls")?;
        for (k, b) in rows.into_iter().take(top) {
            writeln!(
                out,
                "{k:<26} {:>10} {:>9} {:>9}",
                b.tokens, b.sessions, b.events
            )?;
        }
    }
    for (name, table) in [("Tool", &r.tools), ("MCP server", &r.mcp_servers)] {
        let mut rows: Vec<_> = table.iter().collect();
        rows.sort_by_key(|(_, c)| std::cmp::Reverse(**c));
        writeln!(out, "\n{name:<26}      Calls")?;
        for (k, c) in rows.into_iter().take(top) {
            writeln!(out, "{k:<26} {c:>10}")?;
        }
    }
    if let Some(p) = &r.live_processes {
        writeln!(
            out,
            "\nLive local processes by project\n{}",
            serde_json::to_string_pretty(p).unwrap()
        )?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let opts = Options::parse();
    let to = opts.until.unwrap_or_else(|| Utc::now().date_naive());
    let from = to
        .checked_sub_days(Days::new(u64::from(opts.days - 1)))
        .context("invalid window")?;
    ensure!(
        !opts.patterns || opts.days <= 90,
        "pattern evidence expires after 90 days"
    );
    let mut scan = Scan {
        patterns: opts.patterns.then(patterns::Collector::default),
        ..Default::default()
    };
    for root in opts.paths {
        let meta = root.symlink_metadata()?;
        ensure!(
            meta.is_dir() || (meta.is_file() && root.extension().is_some_and(|x| x == "jsonl")),
            "supply JSONL files or directories"
        );
        for entry in WalkDir::new(&root)
            .follow_root_links(false)
            .sort_by_file_name()
        {
            let entry = entry.map_err(|_| anyhow::anyhow!("cannot traverse selected directory"))?;
            if entry.file_type().is_file() && entry.path().extension().is_some_and(|x| x == "jsonl")
            {
                scan.read(entry.path(), from, to)?;
            }
        }
    }
    let mut out = std::io::stdout().lock();
    let mut report = scan.report;
    ensure!(report.files > 0, "no JSONL files found");
    if let Some(patterns) = scan.patterns {
        let summary = patterns.report(from, to, report.files, report.invalid_records);
        serde_json::to_writer_pretty(&mut out, &summary)?;
        writeln!(out)?;
        return Ok(());
    }
    report.first_observed_input = scan
        .first
        .values()
        .filter(|(t, _)| (from..=to).contains(&t.date_naive()))
        .map(|(_, v)| v)
        .sum();
    if opts.processes {
        report.live_processes = Some(live(&report.by_project)?)
    }
    #[derive(Serialize)]
    struct Output {
        from: NaiveDate,
        until: NaiveDate,
        usage: Report,
    }
    if opts.json {
        serde_json::to_writer_pretty(
            &mut out,
            &Output {
                from,
                until: to,
                usage: report,
            },
        )?;
        writeln!(out)?;
    } else {
        writeln!(out, "{from} through {to} UTC   {} files", report.files)?;
        display(&mut out, &report, opts.top as usize)?;
    }
    Ok(())
}
