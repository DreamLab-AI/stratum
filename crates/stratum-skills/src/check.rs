//! `stratum-skills check`: inside a workspace, decide for every skill in the
//! store whether it can work here, and why not when it cannot.
//!
//! A skill is available when every command it needs resolves on `PATH`,
//! every sidecar it names answers (the relay socket accepts a connection, and
//! the sidecar's name and port connect end to end through the in-container
//! bridge), every declared hub resident is running, registry MCP servers answer
//! their probes, and every credential variable it needs is set. Each probe
//! runs once and is shared by all skills that need it.
//!
//! Where there is a member store, its skills are read over the reviewed
//! ones ([`crate::layer`]) and judged by the same probes. Every skill then
//! carries its origin, and the report says what the member store holds and
//! which of its skills are hidden or left out. Without one (none named, or
//! nothing at the path named), the report is what it was before member
//! stores existed.

use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::{json, Value};

use crate::catalogue::Origin;
use crate::layer;
use crate::member::{self, Usage};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const MCP_TIMEOUT: Duration = Duration::from_secs(30);

/// One probe's outcome.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Probe {
    pub(crate) ok: bool,
    pub(crate) detail: String,
}

/// One skill's outcome.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct SkillResult {
    pub(crate) name: String,
    pub(crate) digest: String,
    pub(crate) tier0: bool,
    pub(crate) available: bool,
    /// Why not, one line per missing requirement.
    pub(crate) missing: Vec<String>,
    /// The store the skill was read from; present on every skill when
    /// there is a member store, and on none otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) origin: Option<Origin>,
    /// When a member skill was added, as its index says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) added: Option<String>,
}

/// The member store, as `check` found it.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct MemberStore {
    /// What it holds.
    #[serde(flatten)]
    pub(crate) usage: Usage,
    /// One line per member skill hidden by a reviewed skill of its name.
    pub(crate) clashes: Vec<String>,
    /// Entries left out, or why the whole store was ignored.
    pub(crate) notes: Vec<String>,
}

/// The whole report.
#[derive(Debug, Serialize)]
pub(crate) struct Report {
    pub(crate) commands: BTreeMap<String, Probe>,
    pub(crate) sidecars: BTreeMap<String, Probe>,
    pub(crate) mcp: BTreeMap<String, Probe>,
    pub(crate) credentials: BTreeMap<String, Probe>,
    pub(crate) skills: Vec<SkillResult>,
    /// Present when there is a member store ([`member::present`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) member_store: Option<MemberStore>,
}

/// The stores `check` reads.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Stores<'a> {
    /// The reviewed store.
    pub(crate) reviewed: &'a Path,
    /// The member store layered over it, if one is configured.
    pub(crate) member: Option<&'a Path>,
}

fn readiness(status: Result<(), String>, success: &str) -> Probe {
    match status {
        Ok(()) => Probe {
            ok: true,
            detail: success.into(),
        },
        Err(detail) => Probe { ok: false, detail },
    }
}

/// Runs every probe the skills of both stores need, and judges each skill.
///
/// # Errors
///
/// When the reviewed store's index or the MCP registry cannot be read. The
/// member store never fails the check.
pub(crate) fn check(
    stores: &Stores<'_>,
    sidecar_dir: &Path,
    apps: &Path,
    mcp_registry: &Path,
    profile: Option<&Path>,
) -> Result<Report> {
    let mut discovery = crate::profile::Discovery::load(stores.reviewed, profile)?;
    let hub = crate::hub::Snapshot::default();
    let member = stores.member;
    let layered = layer::read(stores.reviewed, member)?;
    let registry = read_registry(mcp_registry)?;
    discovery.declare(registry.keys());
    let applications = crate::reach::Applications::default();
    let mut report = Report {
        commands: BTreeMap::new(),
        sidecars: BTreeMap::new(),
        mcp: BTreeMap::new(),
        credentials: BTreeMap::new(),
        skills: Vec::new(),
        member_store: member.and_then(member::usage).map(|usage| MemberStore {
            usage,
            clashes: layered.clash_lines(),
            notes: layered.notes.clone(),
        }),
    };
    let entries = || layered.skills.iter().map(|l| &l.entry);
    for s in entries() {
        for c in &s.commands {
            report
                .commands
                .entry(c.clone())
                .or_insert_with(|| probe_command(c));
        }
        for sc in &s.sidecars {
            report
                .sidecars
                .entry(sc.clone())
                .or_insert_with(|| probe_sidecar(sidecar_dir, sc));
        }
        for spec in &s.mcp {
            if !report.mcp.contains_key(spec) {
                let (m, tool) = crate::profile::dependency(spec);
                let p = if let Some(app) = m.strip_prefix("app:") {
                    Probe {
                        ok: false,
                        detail: format!("application {app} is not bound for this member"),
                    }
                } else if discovery.duplicates.contains(m) {
                    Probe {
                        ok: false,
                        detail: "conflicting MCP server definitions".into(),
                    }
                } else if discovery.residents.contains(m) {
                    readiness(hub.require(sidecar_dir, m), "hub resident running")
                } else if let Some(status) = discovery.workspace(m, sidecar_dir) {
                    readiness(status, "workspace prerequisites present")
                } else if let Some(id) = crate::profile::pod_server(m) {
                    readiness(
                        applications.require(apps, id, tool),
                        "pod application ready",
                    )
                } else {
                    match registry.get(m) {
                        Some(server) => probe_mcp(server),
                        None => Probe {
                            ok: false,
                            detail: "not in the MCP registry".into(),
                        },
                    }
                };
                report.mcp.insert(spec.clone(), p);
            }
        }
        for v in &s.credentials {
            report
                .credentials
                .entry(v.clone())
                .or_insert_with(|| probe_credential(v));
        }
    }
    report.skills = entries().map(|s| skill_status(s, &report)).collect();
    Ok(report)
}

fn skill_status(s: &crate::catalogue::IndexEntry, report: &Report) -> SkillResult {
    let mut missing = Vec::new();
    let mut need = |kind: &str, names: &[String], probes: &BTreeMap<String, Probe>| {
        for n in names {
            if let Some(p) = probes.get(n) {
                if !p.ok {
                    missing.push(format!("{kind} {n}: {}", p.detail));
                }
            }
        }
    };
    need("command", &s.commands, &report.commands);
    need("sidecar", &s.sidecars, &report.sidecars);
    need("mcp", &s.mcp, &report.mcp);
    need("credential", &s.credentials, &report.credentials);
    SkillResult {
        name: s.name.clone(),
        digest: s.digest.clone(),
        tier0: s.tier0,
        available: missing.is_empty(),
        missing,
        origin: report.member_store.is_some().then_some(s.origin),
        added: s.added.clone(),
    }
}

fn probe_credential(name: &str) -> Probe {
    let set = env::var(name).is_ok_and(|x| !x.is_empty());
    Probe {
        ok: set,
        detail: if set { "set".into() } else { "not set".into() },
    }
}

/// Is `name` an executable file on `PATH`?
pub(crate) fn probe_command(name: &str) -> Probe {
    match which(name) {
        Some(p) => Probe {
            ok: true,
            detail: p.display().to_string(),
        },
        None => Probe {
            ok: false,
            detail: "not on PATH".into(),
        },
    }
}

pub(crate) fn which(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

/// Every `<name>-<port>.sock` in the sidecar directory: the socket accepts,
/// and `<name>:<port>` connects through the bridge.
pub(crate) fn probe_sidecar(dir: &Path, name: &str) -> Probe {
    let prefix = format!("{name}-");
    let mut ports: Vec<(u16, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|e| {
            let f = e.file_name().to_string_lossy().into_owned();
            if crate::profile::pod_server(f.strip_suffix(".sock")?).is_some() {
                return None;
            }
            let port = f
                .strip_prefix(&prefix)?
                .strip_suffix(".sock")?
                .parse()
                .ok()?;
            Some((port, e.path()))
        })
        .collect();
    ports.sort();
    if ports.is_empty() {
        return Probe {
            ok: false,
            detail: format!("no relay socket {name}-<port>.sock in {}", dir.display()),
        };
    }
    let mut notes = Vec::new();
    let mut ok = true;
    for (port, sock) in &ports {
        match UnixStream::connect(sock) {
            Ok(_) => {}
            Err(e) => {
                ok = false;
                notes.push(format!("{port}: relay socket refuses ({e})"));
                continue;
            }
        }
        match tcp(name, *port) {
            Ok(()) => notes.push(format!("{port}: ok")),
            Err(e) => {
                ok = false;
                notes.push(format!("{port}: {e}"));
            }
        }
    }
    Probe {
        ok,
        detail: notes.join("; "),
    }
}

fn tcp(host: &str, port: u16) -> Result<()> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .with_context(|| format!("{host} does not resolve (no /etc/hosts entry)"))?
        .collect();
    let addr = addrs.first().context("no address")?;
    TcpStream::connect_timeout(addr, CONNECT_TIMEOUT)
        .with_context(|| format!("bridge not listening on {addr}"))?;
    Ok(())
}

/// An MCP server as the registry describes it.
#[derive(Debug, Clone)]
pub(crate) enum Server {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
    },
    Sse {
        url: String,
    },
}

/// Reads a standard `mcpServers` file; `${VAR}` in strings is expanded from
/// the environment.
pub(crate) fn read_registry(path: &Path) -> Result<BTreeMap<String, Server>> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let v: Value =
        serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
    let mut out = BTreeMap::new();
    let Some(servers) = v.get("mcpServers").and_then(Value::as_object) else {
        return Ok(out);
    };
    let s = |x: &Value| expand(x.as_str().unwrap_or_default());
    let map = |x: Option<&Value>| -> BTreeMap<String, String> {
        x.and_then(Value::as_object)
            .map(|o| o.iter().map(|(k, v)| (k.clone(), s(v))).collect())
            .unwrap_or_default()
    };
    for (name, def) in servers {
        anyhow::ensure!(
            name != crate::profile::RESERVED_SERVER_NAME,
            "{}: the server name `{name}` is reserved (OpenCode keeps its servers in a table of that name)",
            path.display()
        );
        let kind = def.get("type").and_then(Value::as_str).unwrap_or("stdio");
        let server = match kind {
            "http" | "streamable-http" => Server::Http {
                url: s(&def["url"]),
                headers: map(def.get("headers")),
            },
            "sse" => Server::Sse {
                url: s(&def["url"]),
            },
            _ => Server::Stdio {
                command: s(&def["command"]),
                args: def
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().map(s).collect())
                    .unwrap_or_default(),
                env: map(def.get("env")),
            },
        };
        out.insert(name.clone(), server);
    }
    Ok(out)
}

/// Expands `${VAR}` from the environment (an unset variable becomes empty).
pub(crate) fn expand(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        if let Some(j) = rest[i + 2..].find('}') {
            let var = &rest[i + 2..i + 2 + j];
            out.push_str(&env::var(var).unwrap_or_default());
            rest = &rest[i + 3 + j..];
        } else {
            out.push_str(&rest[i..]);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

pub(crate) const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"stratum-skills-check","version":"1"}}}"#;
pub(crate) const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
pub(crate) const LIST: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#;

/// `initialize`, then `tools/list`; reports the server name and tool count.
pub(crate) fn probe_mcp(server: &Server) -> Probe {
    let result = match server {
        Server::Stdio { command, args, env } => mcp_stdio(command, args, env),
        Server::Http { url, headers } => mcp_http(url, headers),
        Server::Sse { url } => mcp_sse(url),
    };
    match result {
        Ok(detail) => Probe { ok: true, detail },
        Err(e) => Probe {
            ok: false,
            detail: format!("{e:#}"),
        },
    }
}

fn summary(init: &Value, list: &Value) -> String {
    let name = init["result"]["serverInfo"]["name"].as_str().unwrap_or("?");
    let tools = list["result"]["tools"].as_array().map_or(0, Vec::len);
    format!("{name}: {tools} tools")
}

fn mcp_stdio(command: &str, args: &[String], envs: &BTreeMap<String, String>) -> Result<String> {
    let mut child = Command::new(command)
        .args(args)
        .envs(envs)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("spawn {command}"))?;
    let mut stdin = child.stdin.take().context("stdin")?;
    let stdout = child.stdout.take().context("stdout")?;
    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                if v.get("id").is_some() && tx.send(v).is_err() {
                    break;
                }
            }
        }
    });
    let wait = |id: i64| -> Result<Value> {
        let deadline = std::time::Instant::now() + MCP_TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let v = rx.recv_timeout(left).context("no answer in time")?;
            if v["id"] == json!(id) {
                if let Some(err) = v.get("error") {
                    anyhow::bail!("error: {err}");
                }
                return Ok(v);
            }
        }
    };
    let outcome = (|| {
        writeln!(stdin, "{INIT}")?;
        let init = wait(1)?;
        writeln!(stdin, "{INITIALIZED}")?;
        writeln!(stdin, "{LIST}")?;
        let list = wait(2)?;
        Ok(summary(&init, &list))
    })();
    let _ = child.kill();
    let _ = child.wait();
    outcome
}

/// Streamable HTTP through `curl` (it already speaks the proxy and TLS).
fn mcp_http(url: &str, headers: &BTreeMap<String, String>) -> Result<String> {
    let post = |body: &str, session: Option<&str>| -> Result<(Value, Option<String>)> {
        let mut cmd = Command::new("curl");
        cmd.args(["-sS", "-m", "30", "-D", "-", "-X", "POST", url])
            .args(["-H", "content-type: application/json"])
            .args(["-H", "accept: application/json, text/event-stream"]);
        for (k, v) in headers {
            cmd.args(["-H", &format!("{k}: {v}")]);
        }
        if let Some(s) = session {
            cmd.args(["-H", &format!("mcp-session-id: {s}")]);
        }
        let out = cmd
            .args(["--data-binary", body])
            .output()
            .context("run curl")?;
        if !out.status.success() {
            anyhow::bail!("curl: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or(("", &text));
        let status = head.lines().next().unwrap_or("").to_owned();
        if !status.contains(" 200") && !status.contains(" 202") {
            anyhow::bail!("{status}");
        }
        let session = head
            .lines()
            .find_map(|l| {
                l.split_once(':')
                    .filter(|(k, _)| k.eq_ignore_ascii_case("mcp-session-id"))
            })
            .map(|(_, v)| v.trim().to_owned());
        let json_text = body
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(str::trim)
            .find(|l| l.starts_with('{'))
            .map_or_else(|| body.trim().to_owned(), str::to_owned);
        let v: Value = serde_json::from_str(&json_text).context("answer is not JSON-RPC")?;
        if let Some(err) = v.get("error") {
            anyhow::bail!("error: {err}");
        }
        Ok((v, session))
    };
    let (init, session) = post(INIT, None)?;
    let _ = post(INITIALIZED, session.as_deref());
    let (list, _) = post(LIST, session.as_deref())?;
    Ok(summary(&init, &list))
}

/// Legacy SSE: the stream must open and announce its message endpoint.
fn mcp_sse(url: &str) -> Result<String> {
    let out = Command::new("curl")
        .args(["-sS", "-N", "-m", "5", url])
        .output()
        .context("run curl")?;
    let text = String::from_utf8_lossy(&out.stdout);
    match text.lines().find_map(|l| l.strip_prefix("data:")) {
        Some(endpoint) if text.contains("event: endpoint") => Ok(format!(
            "stream open, endpoint {}",
            endpoint.trim().split('?').next().unwrap_or("")
        )),
        _ => anyhow::bail!(
            "no endpoint event ({})",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    }
}

/// `text` for one cell of a table. A requirement is written as its catalogue
/// or a server gave it, so nothing in it may end the row or reach the terminal
/// as a control character.
fn cell(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '|' => '/',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

/// The report as a Markdown table, unavailable skills first.
pub(crate) fn markdown(r: &Report) -> String {
    let mut s = String::new();
    let avail = r.skills.iter().filter(|x| x.available).count();
    let _ = write!(
        s,
        "# Skill check\n\n{avail} of {} skills available.\n\n",
        r.skills.len()
    );
    if let Some(m) = &r.member_store {
        member_section(&mut s, r, m);
    }
    for (title, probes) in [
        ("Sidecars", &r.sidecars),
        ("MCP servers", &r.mcp),
        ("Credentials", &r.credentials),
        ("Commands", &r.commands),
    ] {
        let _ = write!(s, "## {title}\n\n| name | ok | detail |\n|---|---|---|\n");
        for (n, p) in probes {
            let _ = writeln!(
                s,
                "| {} | {} | {} |",
                cell(n),
                if p.ok { "yes" } else { "**no**" },
                cell(&p.detail)
            );
        }
        s.push('\n');
    }
    let with_origin = r.member_store.is_some();
    s.push_str(if with_origin {
        "## Skills\n\n| skill | origin | tier 0 | available | missing |\n|---|---|---|---|---|\n"
    } else {
        "## Skills\n\n| skill | tier 0 | available | missing |\n|---|---|---|---|\n"
    });
    let mut rows: Vec<&SkillResult> = r.skills.iter().collect();
    rows.sort_by_key(|x| (x.available, x.name.clone()));
    for x in rows {
        let _ = write!(s, "| {} |", cell(&x.name));
        if let Some(origin) = x.origin.filter(|_| with_origin) {
            let _ = write!(s, " {} |", origin.as_str());
        }
        let _ = writeln!(
            s,
            " {} | {} | {} |",
            if x.tier0 { "yes" } else { "" },
            if x.available { "yes" } else { "**no**" },
            cell(&x.missing.join("; "))
        );
    }
    s
}

/// The member store's part of the Markdown report. Clash lines and notes
/// can quote what a member wrote in their index, so each is flattened to one
/// line of text that cannot start a table row or a heading.
fn member_section(s: &mut String, r: &Report, m: &MemberStore) {
    let listed = r
        .skills
        .iter()
        .filter(|x| x.origin == Some(Origin::Member))
        .count();
    let _ = write!(
        s,
        "## Member store\n\n{listed} of the skills below are member-made: added on this node and \
         not reviewed by its administrator. The member store holds {} skill(s) in {} bytes.\n\n",
        m.usage.skills, m.usage.bytes
    );
    let one_line = |text: &str| -> String {
        text.chars()
            .map(|c| if c.is_control() || c == '|' { ' ' } else { c })
            .collect()
    };
    for line in m.clashes.iter().chain(&m.notes) {
        let _ = writeln!(s, "- {}", one_line(line));
    }
    if !(m.clashes.is_empty() && m.notes.is_empty()) {
        s.push('\n');
    }
}

#[cfg(test)]
mod stores_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_substitutes_and_blanks_unknown_variables() {
        // SAFETY of the test: set_var is safe in edition 2021.
        env::set_var("STRATUM_SKILLS_TEST_TOKEN", "abc");
        assert_eq!(expand("Bearer ${STRATUM_SKILLS_TEST_TOKEN}"), "Bearer abc");
        assert_eq!(expand("x${STRATUM_SKILLS_NOPE}y"), "xy");
        assert_eq!(expand("${unterminated"), "${unterminated");
    }

    #[test]
    fn a_missing_sidecar_socket_is_reported() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = probe_sidecar(dir.path(), "comfyui");
        assert!(!p.ok);
        assert!(p.detail.contains("no relay socket"));
    }

    #[test]
    fn a_stdio_server_that_answers_passes() {
        // A shell MCP stand-in: answers id 1 and id 2.
        let script = r#"read a; echo '{"jsonrpc":"2.0","id":1,"result":{"serverInfo":{"name":"fake"}}}'; read b; read c; echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"t"}]}}'"#;
        let p = probe_mcp(&Server::Stdio {
            command: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: BTreeMap::new(),
        });
        assert!(p.ok, "{}", p.detail);
        assert_eq!(p.detail, "fake: 1 tools");
    }
}
