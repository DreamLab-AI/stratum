//! `stratum-skills tool-filter`: start a stdio MCP server and let a harness
//! reach only the tools a profile grants.
//!
//! A profile names this command where it would name the server:
//!
//! ```toml
//! [feature.mcp.notes]
//! command = "/usr/local/bin/stratum-skills"
//! args = ["tool-filter", "--tools", "/etc/stratum/notes-tools.toml",
//!         "--grant", "read", "--", "notes-mcp"]
//! ```
//!
//! The groups file ([`Groups`]) puts each of the server's tools in one named
//! group, and each `--grant` names a group. The filter sits between the
//! harness and the server, which both speak JSON-RPC, one message per line:
//!
//! - An answer to `tools/list` is passed with only the granted tools in it.
//! - A `tools/call` for any other tool is answered here, as a failed call,
//!   and never reaches the server.
//! - Everything else passes.
//!
//! The grant is an allow list, so a tool that no group names is hidden: a
//! server that gains a tool gives a harness nothing new until somebody puts
//! the tool in a group. That holds in every harness alike, because it is
//! decided in the server's own process tree and not in a harness's settings.
//!
//! What the server receives is the message this filter parsed, written out
//! again, never the client's bytes. A line the filter and the server could
//! read differently (a repeated key, say) therefore cannot be judged as one
//! thing and run as another.
//!
//! It is not a sandbox. An agent with a shell can start the server's own
//! command line tools; the filter decides only what is offered through MCP.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitCode, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::text::{escaped_line, one_line_error, toml_error};

/// The only groups-file schema string this build reads.
const SCHEMA: &str = "stratum-tool-groups/1";

/// JSON-RPC: the line is not JSON.
const PARSE_ERROR: i32 = -32700;
/// JSON-RPC: the line is JSON and not a request this filter passes.
const INVALID_REQUEST: i32 = -32600;

/// How long `--audit` waits for each of the server's answers. A server that
/// takes longer to list its tools would time out in a harness too.
const AUDIT_WAIT: Duration = Duration::from_secs(10);

/// What `stratum-skills tool-filter` takes.
#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// The groups file (TOML): each of the server's tools in one group.
    #[arg(long)]
    tools: PathBuf,
    /// A group whose tools are passed (repeat). With none, no tool is.
    #[arg(long = "grant", value_name = "GROUP")]
    grants: Vec<String>,
    /// An environment variable the server needs (repeat): the filter
    /// refuses to start while it is unset or empty.
    #[arg(long = "need-env", value_name = "NAME")]
    need_env: Vec<String>,
    /// Check the groups file and the grants, print a summary and exit.
    #[arg(long, conflicts_with = "audit")]
    check: bool,
    /// Start the server, list its tools and compare them with the groups
    /// file; exit 1 when a tool is offered and not listed, or listed and
    /// not offered.
    #[arg(long)]
    audit: bool,
    /// The server to start, after `--`.
    #[arg(last = true, value_name = "COMMAND")]
    command: Vec<OsString>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGroups {
    schema: String,
    #[serde(default)]
    group: BTreeMap<String, RawGroup>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGroup {
    tools: Vec<String>,
}

/// A validated groups file: every tool is in exactly one group.
#[derive(Debug)]
pub(crate) struct Groups {
    /// Group → its tools.
    groups: BTreeMap<String, BTreeSet<String>>,
    /// Hex sha256 of the file's bytes.
    sha256: String,
}

/// `[a-z0-9][a-z0-9-]{0,62}`, as a feature name.
fn valid_group_name(name: &str) -> bool {
    crate::profile::valid_feature_name(name)
}

/// An MCP tool name as this file may list it: ASCII letters, digits, `_`,
/// `-`, `.` and `/`, at most 128 bytes.
fn valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'))
}

impl Groups {
    /// Parses and validates a groups file.
    ///
    /// # Errors
    ///
    /// On bad TOML, an unknown key, another schema string, a malformed group
    /// or tool name, or a tool that is in two groups.
    pub(crate) fn parse(text: &str) -> Result<Self> {
        let raw: RawGroups = toml::from_str(text)
            .map_err(|e| toml_error(&e))
            .context("parse tool groups")?;
        Self::from_raw(raw, text).map_err(|e| one_line_error(&e))
    }

    /// Validates `raw`, which was read from `text`. An error quotes what it
    /// refuses as it was written.
    fn from_raw(raw: RawGroups, text: &str) -> Result<Self> {
        ensure!(
            raw.schema == SCHEMA,
            "tool groups schema is `{}`, this build reads `{SCHEMA}`",
            raw.schema
        );
        let mut owner: BTreeMap<&str, &str> = BTreeMap::new();
        for (group, def) in &raw.group {
            ensure!(
                valid_group_name(group),
                "group name `{group}` is not [a-z0-9][a-z0-9-]{{0,62}}"
            );
            for tool in &def.tools {
                ensure!(
                    valid_tool_name(tool),
                    "group `{group}`: tool name `{tool}` is not a plain tool name"
                );
                if let Some(other) = owner.insert(tool, group) {
                    bail!("tool `{tool}` is in group `{other}` and in group `{group}`");
                }
            }
        }
        Ok(Self {
            sha256: hex::encode(Sha256::digest(text.as_bytes())),
            groups: raw
                .group
                .into_iter()
                .map(|(name, def)| (name, def.tools.into_iter().collect()))
                .collect(),
        })
    }

    /// Reads and validates the groups file at `path`.
    ///
    /// # Errors
    ///
    /// When the file cannot be read or does not validate.
    pub(crate) fn read(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("tool groups {}", path.display()))
    }

    /// Every tool the file lists, with its group.
    fn listed(&self) -> BTreeMap<String, String> {
        self.groups
            .iter()
            .flat_map(|(group, tools)| tools.iter().map(move |t| (t.clone(), group.clone())))
            .collect()
    }

    /// The grant of the named groups.
    ///
    /// # Errors
    ///
    /// When a name is no group of this file: a mistyped grant would
    /// otherwise silently grant less than was meant.
    pub(crate) fn grant(&self, names: &[String]) -> Result<Grant> {
        let mut granted = BTreeSet::new();
        for name in names {
            ensure!(
                self.groups.contains_key(name),
                "`--grant {name}` names no group of the file (it has {})",
                join(self.groups.keys())
            );
            granted.insert(name.clone());
        }
        Ok(Grant {
            listed: self.listed(),
            granted,
        })
    }
}

fn join<'a>(names: impl IntoIterator<Item = &'a String>) -> String {
    let names: Vec<&str> = names.into_iter().map(String::as_str).collect();
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

/// Which tools pass.
#[derive(Debug)]
pub(crate) struct Grant {
    /// Every listed tool → its group.
    listed: BTreeMap<String, String>,
    /// The groups granted.
    granted: BTreeSet<String>,
}

impl Grant {
    fn allows(&self, tool: &str) -> bool {
        self.listed
            .get(tool)
            .is_some_and(|group| self.granted.contains(group))
    }

    fn allowed_count(&self) -> usize {
        self.listed
            .values()
            .filter(|group| self.granted.contains(*group))
            .count()
    }

    /// Why a call to `tool` is refused, for the agent that made it.
    fn refusal(&self, tool: &str) -> String {
        let granted = join(&self.granted);
        match self.listed.get(tool) {
            Some(group) => format!(
                "tool `{tool}` is not granted in this workspace: it is in the group `{group}`, \
                 and the workspace profile grants {granted}. Nothing was run."
            ),
            None => format!(
                "tool `{tool}` is not granted in this workspace: it is in no group of the \
                 workspace's tool groups file (the profile grants {granted}). Nothing was run."
            ),
        }
    }
}

/// What to do with one line from the client.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FromClient {
    /// Send this line to the server.
    Forward(String),
    /// Answer the client with this line; the server sees nothing.
    Reply(String),
    /// A refused call that asked for no answer.
    Drop,
}

/// One line from the server, as the client is to get it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FromServer {
    /// The line to send.
    pub(crate) line: String,
    /// Differences between what the server offered and the groups file, for
    /// standard error.
    pub(crate) notes: Vec<String>,
}

/// The filter's state: the grant, and the `tools/list` requests whose
/// answers are still to come.
#[derive(Debug)]
pub(crate) struct Filter {
    grant: Grant,
    /// Request id (as JSON text) → whether the request carried a cursor.
    pending: Mutex<BTreeMap<String, bool>>,
}

fn error_line(id: &Value, code: i32, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}

/// A request's id, when it has one that is not `null`.
fn request_id(msg: &Map<String, Value>) -> Option<&Value> {
    msg.get("id").filter(|id| !id.is_null())
}

impl Filter {
    pub(crate) fn new(grant: Grant) -> Self {
        Self {
            grant,
            pending: Mutex::new(BTreeMap::new()),
        }
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, bool>> {
        self.pending
            .lock()
            .expect("the pending-list lock is never held across a panic")
    }

    /// Whether any `tools/list` answer is outstanding. While none is, no
    /// line from the server needs reading.
    pub(crate) fn expects_listing(&self) -> bool {
        !self.pending().is_empty()
    }

    /// Judges one line from the client.
    pub(crate) fn client_line(&self, line: &str) -> FromClient {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return FromClient::Reply(error_line(
                &Value::Null,
                PARSE_ERROR,
                "the line is not JSON",
            ));
        };
        let Value::Object(msg) = &value else {
            return FromClient::Reply(error_line(
                &Value::Null,
                INVALID_REQUEST,
                "one JSON object per line; a batch is not passed on",
            ));
        };
        match msg.get("method").and_then(Value::as_str) {
            Some("tools/call") => {
                let tool = msg
                    .get("params")
                    .and_then(|p| p.get("name"))
                    .and_then(Value::as_str);
                if tool.is_some_and(|t| self.grant.allows(t)) {
                    return FromClient::Forward(value.to_string());
                }
                let Some(id) = request_id(msg) else {
                    return FromClient::Drop;
                };
                let text = self.grant.refusal(tool.unwrap_or("(no name)"));
                FromClient::Reply(
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {"content": [{"type": "text", "text": text}], "isError": true},
                    })
                    .to_string(),
                )
            }
            Some("tools/list") => {
                if let Some(id) = request_id(msg) {
                    let cursor = msg
                        .get("params")
                        .and_then(|p| p.get("cursor"))
                        .is_some_and(|c| !c.is_null());
                    self.pending().insert(id.to_string(), cursor);
                }
                FromClient::Forward(value.to_string())
            }
            _ => FromClient::Forward(value.to_string()),
        }
    }

    /// Rewrites one line from the server: an answer to a `tools/list` this
    /// filter passed loses the tools that are not granted, and anything else
    /// is returned as it came.
    pub(crate) fn server_line(&self, line: &str) -> FromServer {
        let mut notes = Vec::new();
        let rewritten = match serde_json::from_str::<Value>(line) {
            Ok(Value::Object(mut msg)) => self
                .filter_answer(&mut msg, &mut notes)
                .then(|| Value::Object(msg).to_string()),
            Ok(Value::Array(mut items)) => {
                let mut changed = false;
                for item in &mut items {
                    if let Value::Object(msg) = item {
                        changed |= self.filter_answer(msg, &mut notes);
                    }
                }
                changed.then(|| Value::Array(items).to_string())
            }
            _ => None,
        };
        FromServer {
            line: rewritten.unwrap_or_else(|| line.to_owned()),
            notes,
        }
    }

    /// Filters `msg` in place if it answers a pending `tools/list`; says
    /// whether it did.
    fn filter_answer(&self, msg: &mut Map<String, Value>, notes: &mut Vec<String>) -> bool {
        let Some(id) = request_id(msg).map(Value::to_string) else {
            return false;
        };
        if msg.contains_key("method") {
            // A request of the server's own that happens to share an id.
            return false;
        }
        let Some(had_cursor) = self.pending().remove(&id) else {
            return false;
        };
        let Some(result) = msg.get_mut("result").and_then(Value::as_object_mut) else {
            return false;
        };
        let last_page = result.get("nextCursor").is_none_or(Value::is_null);
        let Some(tools) = result.get_mut("tools").and_then(Value::as_array_mut) else {
            return false;
        };
        let offered: BTreeSet<String> = tools
            .iter()
            .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_owned))
            .collect();
        tools.retain(|t| {
            t.get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| self.grant.allows(name))
        });
        let unlisted: Vec<&String> = offered
            .iter()
            .filter(|t| !self.grant.listed.contains_key(*t))
            .collect();
        if !unlisted.is_empty() {
            notes.push(format!(
                "the server offers {} tool(s) that no group names, hidden: {}",
                unlisted.len(),
                join(unlisted)
            ));
        }
        // Only a listing that came whole says what the server lacks.
        if last_page && !had_cursor {
            let missing: Vec<&String> = self
                .grant
                .listed
                .keys()
                .filter(|t| !offered.contains(*t))
                .collect();
            if !missing.is_empty() {
                notes.push(format!(
                    "the groups file lists {} tool(s) the server does not offer: {}",
                    missing.len(),
                    join(missing)
                ));
            }
        }
        true
    }
}

/// Writes one line to standard output, whole, and flushes it.
fn to_client(line: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(line.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}

/// Tells the log one thing. It can quote the names a server gave its tools.
fn note(text: &str) {
    // Standard error may be closed; there is nobody else to tell.
    let _ = writeln!(
        io::stderr().lock(),
        "stratum-skills tool-filter: {}",
        escaped_line(text)
    );
}

/// Reads one line without its line ending; `None` at the end of input.
fn read_line(reader: &mut impl BufRead, buf: &mut Vec<u8>) -> io::Result<Option<()>> {
    buf.clear();
    if reader.read_until(b'\n', buf)? == 0 {
        return Ok(None);
    }
    while buf.last().is_some_and(|b| matches!(b, b'\n' | b'\r')) {
        buf.pop();
    }
    Ok(Some(()))
}

/// Client to server, until the client's input ends or the server's closes.
/// Dropping `server` at the end is what tells the server to stop.
fn pump_client(filter: &Filter, mut client: impl BufRead, mut server: ChildStdin) {
    let mut buf = Vec::new();
    while let Ok(Some(())) = read_line(&mut client, &mut buf) {
        if buf.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let verdict = match std::str::from_utf8(&buf) {
            Ok(line) => filter.client_line(line),
            Err(_) => FromClient::Reply(error_line(
                &Value::Null,
                PARSE_ERROR,
                "the line is not UTF-8",
            )),
        };
        let sent = match verdict {
            FromClient::Forward(line) => server
                .write_all(line.as_bytes())
                .and_then(|()| server.write_all(b"\n"))
                .and_then(|()| server.flush()),
            FromClient::Reply(line) => to_client(&line),
            FromClient::Drop => Ok(()),
        };
        if sent.is_err() {
            break;
        }
    }
}

/// Server to client, until the server's output ends.
fn pump_server(filter: &Filter, mut server: impl BufRead) -> io::Result<()> {
    let mut buf = Vec::new();
    while read_line(&mut server, &mut buf)?.is_some() {
        // Only an answer to a listing is ever rewritten, so with none
        // outstanding the line is copied through unread.
        let line = String::from_utf8_lossy(&buf);
        if filter.expects_listing() {
            let out = filter.server_line(&line);
            for text in &out.notes {
                note(text);
            }
            to_client(&out.line)?;
        } else {
            to_client(&line)?;
        }
    }
    Ok(())
}

fn spawn(command: &[OsString]) -> Result<Child> {
    let (program, args) = command
        .split_first()
        .context("no server command: give it after `--`")?;
    Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .with_context(|| format!("start {}", program.to_string_lossy()))
}

/// The server's exit status as ours; a server killed by a signal is 1.
fn exit_code(child: &mut Child) -> Result<ExitCode> {
    let status = child.wait().context("wait for the server")?;
    Ok(status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from))
}

fn serve(filter: Filter, command: &[OsString]) -> Result<ExitCode> {
    let mut child = spawn(command)?;
    let to_server = child.stdin.take().context("the server's input")?;
    let from_server = child.stdout.take().context("the server's output")?;
    let filter = Arc::new(filter);
    // Not joined: it ends when our input does, which may be never, and the
    // process ends when the server has.
    let _client = {
        let filter = Arc::clone(&filter);
        thread::spawn(move || pump_client(&filter, io::stdin().lock(), to_server))
    };
    let pumped = pump_server(&filter, BufReader::new(from_server));
    if pumped.is_err() {
        // The client is gone; a server left running would outlive us.
        let _ = child.kill();
    }
    let code = exit_code(&mut child)?;
    pumped.context("write to the client")?;
    Ok(code)
}

/// Waits for the answer to request `id` on `lines`.
fn await_answer(lines: &mpsc::Receiver<String>, id: u64) -> Result<Value> {
    loop {
        let line = lines
            .recv_timeout(AUDIT_WAIT)
            .ok()
            .with_context(|| format!("the server did not answer request {id} in time"))?;
        let Ok(Value::Object(msg)) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if msg.get("id").and_then(Value::as_u64) != Some(id) || msg.contains_key("method") {
            continue;
        }
        if let Some(error) = msg.get("error") {
            bail!("the server refused request {id}: {error}");
        }
        return msg
            .get("result")
            .cloned()
            .with_context(|| format!("the answer to request {id} has no result"));
    }
}

/// Lists every tool the server offers, following its cursors.
fn list_tools(child: &mut Child) -> Result<BTreeSet<String>> {
    let mut to_server = child.stdin.take().context("the server's input")?;
    let from_server = BufReader::new(child.stdout.take().context("the server's output")?);
    let (tx, lines) = mpsc::channel();
    thread::spawn(move || {
        for line in from_server.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut send = |msg: Value| -> Result<()> {
        writeln!(to_server, "{msg}")
            .and_then(|()| to_server.flush())
            .context("write to the server")
    };
    send(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {"name": "stratum-skills-tool-filter", "version": "1"},
        },
    }))?;
    await_answer(&lines, 1)?;
    send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
    let mut offered = BTreeSet::new();
    let mut cursor: Option<Value> = None;
    for id in 2u64.. {
        let params = cursor
            .take()
            .map_or_else(|| json!({}), |c| json!({"cursor": c}));
        send(json!({"jsonrpc": "2.0", "id": id, "method": "tools/list", "params": params}))?;
        let result = await_answer(&lines, id)?;
        let tools = result
            .get("tools")
            .and_then(Value::as_array)
            .context("the tools/list answer has no `tools` list")?;
        offered.extend(
            tools
                .iter()
                .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_owned)),
        );
        match result.get("nextCursor").filter(|c| !c.is_null()) {
            Some(next) => cursor = Some(next.clone()),
            None => break,
        }
    }
    Ok(offered)
}

/// `--audit`: compares what the server offers with what the file lists.
fn audit(groups: &Groups, command: &[OsString]) -> Result<ExitCode> {
    let mut child = spawn(command)?;
    let offered = list_tools(&mut child);
    let _ = child.kill();
    let _ = child.wait();
    let offered = offered?;
    let listed = groups.listed();
    let unlisted: Vec<&String> = offered
        .iter()
        .filter(|t| !listed.contains_key(*t))
        .collect();
    let missing: Vec<&String> = listed.keys().filter(|t| !offered.contains(*t)).collect();
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "the server offers {} tool(s); the groups file lists {}",
        offered.len(),
        listed.len()
    )?;
    if !unlisted.is_empty() {
        writeln!(
            out,
            "offered and in no group: {}",
            escaped_line(&join(unlisted.clone()))
        )?;
    }
    if !missing.is_empty() {
        writeln!(out, "listed and not offered: {}", join(missing.clone()))?;
    }
    if unlisted.is_empty() && missing.is_empty() {
        writeln!(out, "tool groups match the server")?;
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}

/// Runs `stratum-skills tool-filter`.
///
/// # Errors
///
/// When the groups file or a grant is invalid, a needed variable is unset,
/// the server cannot be started, or the client stops reading.
pub(crate) fn run(args: &Args) -> Result<ExitCode> {
    let groups = Groups::read(&args.tools)?;
    let grant = groups.grant(&args.grants)?;
    if args.check {
        writeln!(
            io::stdout().lock(),
            "tool groups ok: {} group(s), {} tool(s), sha256 {}; granted: {} ({} tool(s))",
            groups.groups.len(),
            grant.listed.len(),
            groups.sha256,
            join(&grant.granted),
            grant.allowed_count()
        )?;
        return Ok(ExitCode::SUCCESS);
    }
    for name in &args.need_env {
        ensure!(
            std::env::var_os(name).is_some_and(|v| !v.is_empty()),
            "the server needs the environment variable {name}, which is not set"
        );
    }
    if args.audit {
        return audit(&groups, &args.command);
    }
    serve(Filter::new(grant), &args.command)
}

#[cfg(test)]
mod tests;
