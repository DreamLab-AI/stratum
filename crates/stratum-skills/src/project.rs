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
//!   the owner added are left alone. `${VAR}` in the registry is resolved
//!   from the environment at projection time, because not every harness
//!   expands it.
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

/// The key under which a registry-owned server is recorded in each JSON
/// config, so later runs know which entries are theirs to replace.
const OWNED_KEY: &str = "_stratumManaged";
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
    available: &[String],
) -> Result<Outcome> {
    let servers = read_registry(registry)?;
    let index = Index::read(store)?;
    let mut out = Outcome {
        servers: servers.len(),
        ..Outcome::default()
    };

    write_claude(&home.join(".claude.json"), &servers)?;
    write_plain(&home.join(".mcp.json"), &servers)?;
    write_gemini(&home.join(".gemini/settings.json"), &servers)?;
    write_opencode(&home.join(".config/opencode/opencode.json"), &servers)?;
    write_codex(&home.join(".codex/config.toml"), &servers)?;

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

/// Replaces the registry-owned entries of one JSON object of servers.
fn merge_servers(
    obj: &mut Map<String, Value>,
    servers: &BTreeMap<String, Server>,
    shape: impl Fn(&Server) -> Option<Value>,
) {
    obj.retain(|_, v| v.get(OWNED_KEY).is_none());
    for (name, server) in servers {
        if let Some(mut v) = shape(server) {
            v[OWNED_KEY] = json!(true);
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

fn write_claude(path: &Path, servers: &BTreeMap<String, Server>) -> Result<()> {
    let mut root = read_json(path)?;
    merge_servers(servers_obj(&mut root, "mcpServers"), servers, |s| {
        Some(match s {
            Server::Stdio { command, args, env } => {
                json!({"type": "stdio", "command": command, "args": args, "env": env})
            }
            Server::Http { url, headers } => {
                json!({"type": "http", "url": url, "headers": headers})
            }
            Server::Sse { url } => json!({"type": "sse", "url": url}),
        })
    });
    write_file(path, &serde_json::to_string_pretty(&root)?)
}

fn write_plain(path: &Path, servers: &BTreeMap<String, Server>) -> Result<()> {
    write_claude(path, servers)
}

fn write_gemini(path: &Path, servers: &BTreeMap<String, Server>) -> Result<()> {
    let mut root = read_json(path)?;
    merge_servers(servers_obj(&mut root, "mcpServers"), servers, |s| {
        Some(match s {
            Server::Stdio { command, args, env } => {
                json!({"command": command, "args": args, "env": env})
            }
            Server::Http { url, headers } => json!({"httpUrl": url, "headers": headers}),
            Server::Sse { url } => json!({"url": url}),
        })
    });
    write_file(path, &serde_json::to_string_pretty(&root)?)
}

fn write_opencode(path: &Path, servers: &BTreeMap<String, Server>) -> Result<()> {
    let mut root = read_json(path)?;
    merge_servers(servers_obj(&mut root, "mcp"), servers, |s| {
        Some(match s {
            Server::Stdio { command, args, env } => {
                let mut cmd = vec![command.clone()];
                cmd.extend(args.iter().cloned());
                json!({"type": "local", "command": cmd, "environment": env, "enabled": true})
            }
            Server::Http { url, headers } => {
                json!({"type": "remote", "url": url, "headers": headers, "enabled": true})
            }
            Server::Sse { url } => json!({"type": "remote", "url": url, "enabled": true}),
        })
    });
    // OpenCode rejects unknown keys inside a server entry, so the ownership
    // marker lives in a list beside them instead.
    let owned: Vec<String> = servers.keys().cloned().collect();
    if let Some(mcp) = root.get_mut("mcp").and_then(Value::as_object_mut) {
        for v in mcp.values_mut() {
            if let Some(o) = v.as_object_mut() {
                o.remove(OWNED_KEY);
            }
        }
    }
    let previous: Vec<String> = root
        .get("_stratumManagedMcp")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if let Some(mcp) = root.get_mut("mcp").and_then(Value::as_object_mut) {
        for name in previous.iter().filter(|n| !owned.contains(n)) {
            mcp.remove(name);
        }
    }
    root["_stratumManagedMcp"] = json!(owned);
    write_file(path, &serde_json::to_string_pretty(&root)?)
}

fn write_codex(path: &Path, servers: &BTreeMap<String, Server>) -> Result<()> {
    let text = fs::read_to_string(path).unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .with_context(|| format!("parse {}", path.display()))?;
    let owned_key = "_stratum_managed";
    let table = doc
        .entry("mcp_servers")
        .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()))
        .as_table_mut()
        .context("mcp_servers is not a table")?;
    table.set_implicit(true);
    let stale: Vec<String> = table
        .iter()
        .filter(|(_, v)| v.as_table().is_some_and(|t| t.contains_key(owned_key)))
        .map(|(k, _)| k.to_owned())
        .collect();
    for k in stale {
        table.remove(&k);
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
        t[owned_key] = toml_edit::value(true);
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
        fs::write(&p, r#"{"mcpServers":{"mine":{"command":"x"},"old":{"command":"y","_stratumManaged":true}},"other":1}"#).expect("write");
        write_claude(&p, &registry()).expect("merge");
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
        write_codex(&p, &registry()).expect("merge");
        write_codex(&p, &registry()).expect("idempotent");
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
        write_opencode(&p, &registry()).expect("merge");
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).expect("read")).expect("json");
        assert!(v["mcp"]["skills"].get(OWNED_KEY).is_none());
        assert_eq!(v["mcp"]["skills"]["type"], "local");
        assert_eq!(v["_stratumManagedMcp"].as_array().map(Vec::len), Some(3));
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
