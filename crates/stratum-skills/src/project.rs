//! `stratum-skills project`: on every attach, make each harness see the
//! node's MCP servers and its pinned (Tier 0) skills, without touching what
//! the owner configured themselves.
//!
//! - MCP: every server in the registry (`/etc/stratum/mcp.json`) is written
//!   into Claude Code (`~/.claude.json`), Codex (`~/.codex/config.toml`),
//!   Antigravity (`~/.gemini/settings.json`), `OpenCode`
//!   (`~/.config/opencode/opencode.json`) and a plain `~/.mcp.json`, each in
//!   that harness's own format. Servers the registry owns are replaced on
//!   every run (so a changed endpoint reaches an existing workspace); servers
//!   the owner added are left alone. Which names are the registry's is kept
//!   in a state file beside the configs, never as a key inside a harness's
//!   own schema (some harnesses refuse unknown keys). `${VAR}` in the
//!   registry is resolved from the environment at projection time, because
//!   not every harness expands it.
//! - Skills: each available Tier 0 skill is linked into every harness's
//!   skill directory (`~/.claude/skills`, `~/.codex/skills`,
//!   `~/.gemini/skills`, `~/.config/opencode/skill`) as a link into the
//!   read-only store. A real directory with the name of a catalogued skill
//!   (a copy made before the store existed) is moved aside to
//!   `<dir>.retired/`, never deleted; anything else is left alone.
//! - Instructions: a short managed block in `~/.claude/CLAUDE.md` and
//!   `~/.codex/AGENTS.md` says how to find the rest (`skills_search`).

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{json, Map, Value};

use crate::catalogue::Index;
use crate::check::{read_registry, Server};

const BLOCK_BEGIN: &str = "<!-- stratum:skills:begin -->";
const BLOCK_END: &str = "<!-- stratum:skills:end -->";

/// What one projection did.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    pub(crate) servers: usize,
    pub(crate) linked: Vec<String>,
    pub(crate) retired: Vec<String>,
    pub(crate) unavailable_tier0: Vec<String>,
}

/// Projects the registry and the Tier 0 skills into `home`.
///
/// `available` names the skills the caller found available (from `check`);
/// a Tier 0 skill not in it is not linked.
///
/// # Errors
///
/// When the registry or the store index cannot be read, or a config cannot
/// be written.
pub(crate) fn project(
    home: &Path,
    registry: &Path,
    store: &Path,
    state: &Path,
    available: &[String],
) -> Result<Outcome> {
    let servers = read_registry(registry)?;
    let index = Index::read(store)?;
    let mut out = Outcome {
        servers: servers.len(),
        ..Outcome::default()
    };

    // Names projected last time: removed from every config before this
    // run's are written, so a server dropped from the registry goes too.
    let previous = read_owned(state);
    write_claude(&home.join(".claude.json"), &servers, &previous)?;
    write_claude(&home.join(".mcp.json"), &servers, &previous)?;
    write_gemini(&home.join(".gemini/settings.json"), &servers, &previous)?;
    write_opencode(
        &home.join(".config/opencode/opencode.json"),
        &servers,
        &previous,
    )?;
    write_codex(&home.join(".codex/config.toml"), &servers, &previous)?;
    let owned: Vec<&String> = servers.keys().collect();
    write_file(
        state,
        &serde_json::to_string_pretty(&json!({ "servers": owned }))?,
    )?;

    let catalogued: Vec<&str> = index.skills.iter().map(|s| s.name.as_str()).collect();
    let tier0: Vec<&str> = index
        .skills
        .iter()
        .filter(|s| s.tier0)
        .map(|s| s.name.as_str())
        .collect();
    for dir in [
        ".claude/skills",
        ".codex/skills",
        ".gemini/skills",
        ".config/opencode/skill",
    ] {
        let dir = home.join(dir);
        fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        for entry in fs::read_dir(&dir)?.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let meta = path.symlink_metadata()?;
            if meta.file_type().is_symlink() {
                // Ours if it points into the store; drop it unless still pinned.
                let target = fs::read_link(&path).unwrap_or_default();
                if target.starts_with(store)
                    && !(tier0.contains(&name.as_str()) && available.contains(&name))
                {
                    fs::remove_file(&path)?;
                }
            } else if meta.is_dir() && catalogued.contains(&name.as_str()) {
                let retired = dir.with_extension("retired");
                fs::create_dir_all(&retired)?;
                let dest = unique(&retired.join(&name));
                fs::rename(&path, &dest).with_context(|| format!("retire {}", path.display()))?;
                out.retired.push(format!("{}", path.display()));
            }
        }
        for name in &tier0 {
            if !available.iter().any(|a| a == name) {
                continue;
            }
            let link = dir.join(name);
            if link.symlink_metadata().is_err() {
                symlink(store.join(name), &link)
                    .with_context(|| format!("link {}", link.display()))?;
            }
        }
    }
    for name in &tier0 {
        if available.iter().any(|a| a == name) {
            out.linked.push((*name).to_owned());
        } else {
            out.unavailable_tier0.push((*name).to_owned());
        }
    }

    let block = format!(
        "{BLOCK_BEGIN}\n## Skills in this workspace\n\n\
         {} skills are pinned here ({}). {} more are approved for this node: \
         find them with the `skills_search` tool and load one with `skills_load` before \
         following it. `skills_list` shows which work in this workspace and why others do not.\n\
         {BLOCK_END}\n",
        out.linked.len(),
        out.linked.join(", "),
        index.skills.len().saturating_sub(out.linked.len()),
    );
    write_block(&home.join(".claude/CLAUDE.md"), &block)?;
    write_block(&home.join(".codex/AGENTS.md"), &block)?;
    Ok(out)
}

fn unique(path: &Path) -> PathBuf {
    if path.symlink_metadata().is_err() {
        return path.to_path_buf();
    }
    (1..=u32::MAX)
        .map(|i| path.with_extension(format!("{i}")))
        .find(|p| p.symlink_metadata().is_err())
        .expect("an unused name")
}

/// The server names a previous run projected.
fn read_owned(state: &Path) -> Vec<String> {
    read_json(state)
        .ok()
        .and_then(|v| v.get("servers").cloned())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

fn read_json(path: &Path) -> Result<Value> {
    match fs::read_to_string(path) {
        Ok(t) if !t.trim().is_empty() => {
            serde_json::from_str(&t).with_context(|| format!("parse {}", path.display()))
        }
        _ => Ok(json!({})),
    }
}

/// Writes through any symlink (the harness homes are links into the
/// persistent auth directory), atomically, mode 0600.
fn write_file(path: &Path, text: &str) -> Result<()> {
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(parent) = real.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = real.with_extension("stratum-tmp");
    fs::write(&tmp, text).with_context(|| format!("write {}", tmp.display()))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    fs::rename(&tmp, &real).with_context(|| format!("place {}", real.display()))?;
    Ok(())
}

/// Replaces the registry-owned entries of one JSON object of servers:
/// drops the names projected last time, then writes this run's.
fn merge_servers(
    obj: &mut Map<String, Value>,
    servers: &BTreeMap<String, Server>,
    previous: &[String],
    shape: impl Fn(&Server) -> Option<Value>,
) {
    for name in previous {
        obj.remove(name);
    }
    for (name, server) in servers {
        if let Some(v) = shape(server) {
            obj.insert(name.clone(), v);
        }
    }
}

fn servers_obj<'a>(root: &'a mut Value, key: &str) -> &'a mut Map<String, Value> {
    if !root.is_object() {
        *root = json!({});
    }
    let slot = root
        .as_object_mut()
        .expect("object")
        .entry(key)
        .or_insert_with(|| json!({}));
    if !slot.is_object() {
        *slot = json!({});
    }
    slot.as_object_mut().expect("object")
}

fn write_claude(
    path: &Path,
    servers: &BTreeMap<String, Server>,
    previous: &[String],
) -> Result<()> {
    let mut root = read_json(path)?;
    merge_servers(
        servers_obj(&mut root, "mcpServers"),
        servers,
        previous,
        |s| {
            Some(match s {
                Server::Stdio { command, args, env } => {
                    json!({"type": "stdio", "command": command, "args": args, "env": env})
                }
                Server::Http { url, headers } => {
                    json!({"type": "http", "url": url, "headers": headers})
                }
                Server::Sse { url } => json!({"type": "sse", "url": url}),
            })
        },
    );
    write_file(path, &serde_json::to_string_pretty(&root)?)
}

fn write_gemini(
    path: &Path,
    servers: &BTreeMap<String, Server>,
    previous: &[String],
) -> Result<()> {
    let mut root = read_json(path)?;
    merge_servers(
        servers_obj(&mut root, "mcpServers"),
        servers,
        previous,
        |s| {
            Some(match s {
                Server::Stdio { command, args, env } => {
                    json!({"command": command, "args": args, "env": env})
                }
                Server::Http { url, headers } => json!({"httpUrl": url, "headers": headers}),
                Server::Sse { url } => json!({"url": url}),
            })
        },
    );
    write_file(path, &serde_json::to_string_pretty(&root)?)
}

fn write_opencode(
    path: &Path,
    servers: &BTreeMap<String, Server>,
    previous: &[String],
) -> Result<()> {
    let mut root = read_json(path)?;
    // OpenCode 2 keeps servers under `mcp.servers`, in the shape its own
    // `opencode mcp add` writes; entries this tool projected in the older
    // flat `mcp.<name>` shape are removed so they cannot shadow the new ones.
    let mcp = servers_obj(&mut root, "mcp");
    for name in previous {
        mcp.remove(name);
    }
    let slot = mcp.entry("servers").or_insert_with(|| json!({}));
    if !slot.is_object() {
        *slot = json!({});
    }
    let table = slot.as_object_mut().expect("object");
    merge_servers(table, servers, previous, |s| {
        let mut entry = Map::new();
        match s {
            Server::Stdio { command, args, env } => {
                let mut cmd = vec![command.clone()];
                cmd.extend(args.iter().cloned());
                entry.insert("type".into(), json!("local"));
                entry.insert("command".into(), json!(cmd));
                if !env.is_empty() {
                    entry.insert("environment".into(), json!(env));
                }
            }
            Server::Http { url, headers } => {
                entry.insert("type".into(), json!("remote"));
                entry.insert("url".into(), json!(url));
                if !headers.is_empty() {
                    entry.insert("headers".into(), json!(headers));
                }
            }
            Server::Sse { url } => {
                entry.insert("type".into(), json!("remote"));
                entry.insert("url".into(), json!(url));
            }
        }
        Some(Value::Object(entry))
    });
    write_file(path, &serde_json::to_string_pretty(&root)?)
}

fn write_codex(path: &Path, servers: &BTreeMap<String, Server>, previous: &[String]) -> Result<()> {
    let text = fs::read_to_string(path).unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .with_context(|| format!("parse {}", path.display()))?;
    let table = doc
        .entry("mcp_servers")
        .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()))
        .as_table_mut()
        .context("mcp_servers is not a table")?;
    table.set_implicit(true);
    for name in previous {
        table.remove(name);
    }
    for (name, server) in servers {
        let mut t = toml_edit::Table::new();
        match server {
            Server::Stdio { command, args, env } => {
                t["command"] = toml_edit::value(command.as_str());
                let mut a = toml_edit::Array::new();
                for x in args {
                    a.push(x.as_str());
                }
                t["args"] = toml_edit::value(a);
                if !env.is_empty() {
                    let mut e = toml_edit::InlineTable::new();
                    for (k, v) in env {
                        e.insert(k, v.as_str().into());
                    }
                    t["env"] = toml_edit::value(e);
                }
            }
            Server::Http { url, headers } => {
                t["url"] = toml_edit::value(url.as_str());
                if !headers.is_empty() {
                    let mut h = toml_edit::InlineTable::new();
                    for (k, v) in headers {
                        h.insert(k, v.as_str().into());
                    }
                    t["http_headers"] = toml_edit::value(h);
                }
            }
            // Codex speaks stdio and streamable HTTP, not the legacy SSE
            // transport.
            Server::Sse { .. } => continue,
        }
        table.insert(name, toml_edit::Item::Table(t));
    }
    write_file(path, &doc.to_string())
}

fn write_block(path: &Path, block: &str) -> Result<()> {
    let text = fs::read_to_string(path).unwrap_or_default();
    let new = match (text.find(BLOCK_BEGIN), text.find(BLOCK_END)) {
        (Some(b), Some(e)) if e > b => {
            format!(
                "{}{block}{}",
                &text[..b],
                text[e + BLOCK_END.len()..].trim_start_matches('\n')
            )
        }
        _ if text.is_empty() => block.to_owned(),
        _ => format!("{}\n\n{block}", text.trim_end()),
    };
    write_file(path, &new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> BTreeMap<String, Server> {
        BTreeMap::from([
            (
                "skills".to_owned(),
                Server::Stdio {
                    command: "stratum-skills".into(),
                    args: vec!["serve".into()],
                    env: BTreeMap::new(),
                },
            ),
            (
                "email-gateway".to_owned(),
                Server::Http {
                    url: "http://email-mcp-gateway:8765/mcp".into(),
                    headers: BTreeMap::from([("Authorization".into(), "Bearer x".into())]),
                },
            ),
            (
                "browser-gpu".to_owned(),
                Server::Sse {
                    url: "http://browsercontainer:8931/sse".into(),
                },
            ),
        ])
    }

    #[test]
    fn claude_config_keeps_owner_servers_and_replaces_its_own() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join(".claude.json");
        fs::write(
            &p,
            r#"{"mcpServers":{"mine":{"command":"x"},"old":{"command":"y"}},"other":1}"#,
        )
        .expect("write");
        write_claude(&p, &registry(), &["old".to_owned()]).expect("merge");
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).expect("read")).expect("json");
        let s = v["mcpServers"].as_object().expect("servers");
        assert!(s.contains_key("mine"), "the owner's server stays");
        assert!(!s.contains_key("old"), "a server the registry dropped goes");
        assert_eq!(s["email-gateway"]["type"], "http");
        assert_eq!(s["browser-gpu"]["type"], "sse");
        assert_eq!(v["other"], 1, "unrelated settings stay");
    }

    #[test]
    fn codex_config_skips_sse_and_keeps_owner_tables() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("config.toml");
        fs::write(&p, "model = \"o\"\n[mcp_servers.mine]\ncommand = \"x\"\n").expect("write");
        write_codex(&p, &registry(), &[]).expect("merge");
        let owned: Vec<String> = registry().keys().cloned().collect();
        write_codex(&p, &registry(), &owned).expect("idempotent");
        let doc: toml_edit::DocumentMut =
            fs::read_to_string(&p).expect("read").parse().expect("toml");
        assert_eq!(doc["model"].as_str(), Some("o"));
        assert!(doc["mcp_servers"]["mine"].is_table());
        assert_eq!(
            doc["mcp_servers"]["skills"]["command"].as_str(),
            Some("stratum-skills")
        );
        assert_eq!(
            doc["mcp_servers"]["email-gateway"]["url"].as_str(),
            Some("http://email-mcp-gateway:8765/mcp")
        );
        assert!(
            doc["mcp_servers"].get("browser-gpu").is_none(),
            "no SSE in Codex"
        );
    }

    #[test]
    fn opencode_entries_carry_no_unknown_keys() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("opencode.json");
        write_opencode(&p, &registry(), &[]).expect("merge");
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).expect("read")).expect("json");
        assert_eq!(v["mcp"]["servers"]["skills"]["type"], "local");
        assert_eq!(
            v.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()),
            Some(vec!["mcp".to_owned()]),
            "no key of ours at the top level"
        );
        // The shape `opencode mcp add` writes (OpenCode 2): no enabled or
        // disabled flag, and no empty environment.
        let keys: Vec<&String> = v["mcp"]["servers"]["skills"]
            .as_object()
            .expect("entry")
            .keys()
            .collect();
        assert_eq!(keys, ["command", "type"], "only OpenCode's own keys");
    }

    #[test]
    fn opencode_drops_entries_it_projected_in_the_old_flat_shape() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("opencode.json");
        fs::write(
            &p,
            r#"{"mcp":{"skills":{"type":"local","command":["x"],"enabled":true},"mine":{"type":"local","command":["y"]}}}"#,
        )
        .expect("seed");
        write_opencode(&p, &registry(), &["skills".to_owned()]).expect("merge");
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).expect("read")).expect("json");
        assert!(v["mcp"].get("skills").is_none(), "old flat entry removed");
        assert_eq!(
            v["mcp"]["mine"]["command"][0], "y",
            "operator's own entry kept"
        );
        assert_eq!(
            v["mcp"]["servers"]["skills"]["command"][0],
            "stratum-skills"
        );
    }

    #[test]
    fn the_managed_block_is_replaced_not_repeated() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("CLAUDE.md");
        fs::write(&p, "# Mine\n").expect("write");
        write_block(&p, &format!("{BLOCK_BEGIN}\none\n{BLOCK_END}\n")).expect("first");
        write_block(&p, &format!("{BLOCK_BEGIN}\ntwo\n{BLOCK_END}\n")).expect("second");
        let t = fs::read_to_string(&p).expect("read");
        assert!(t.starts_with("# Mine\n"));
        assert_eq!(t.matches(BLOCK_BEGIN).count(), 1);
        assert!(t.contains("two") && !t.contains("one"));
    }
}
