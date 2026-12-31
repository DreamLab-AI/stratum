//! `stratum-skills audit`: read a directory of skills and record, per skill,
//! what it appears to need: the commands it runs, the MCP servers and network
//! endpoints it names, the third-party Python and Node packages its code
//! imports, paths that only exist on the host it came from, and credential
//! variables.
//!
//! Every field is a *candidate* found by pattern. The output is the input to
//! a human-reviewed table; nothing builds or installs
//! from the audit directly.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{Context, Result};
use regex::Regex;
use serde::Serialize;
use walkdir::WalkDir;

use crate::build::quoted;
use crate::stdlib::PYTHON_STDLIB;

/// What the audit found for one skill directory.
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct SkillAudit {
    /// Directory name, which is the skill's name on disk.
    pub(crate) dir: String,
    /// `name` from the `SKILL.md` front matter.
    pub(crate) name: String,
    /// `description` from the front matter, as written.
    pub(crate) description: String,
    /// Top-level front-matter keys present.
    pub(crate) frontmatter_keys: Vec<String>,
    /// Size of `SKILL.md` in bytes: what loading the skill costs in prompt.
    pub(crate) skill_md_bytes: u64,
    /// Files and bytes, excluding dotfiles, `node_modules` and `.git`.
    pub(crate) files: u64,
    /// Total bytes of those files.
    pub(crate) bytes: u64,
    /// Files whose names start with a dot (never copied into a store).
    pub(crate) dotfiles: Vec<String>,
    /// Bundled `node_modules` directories, relative to the skill.
    pub(crate) node_modules: Vec<String>,
    /// Count of code files by language.
    pub(crate) code: BTreeMap<String, u64>,
    /// Commands found at the start of shell lines, in code blocks and scripts.
    pub(crate) commands: BTreeSet<String>,
    /// `mcp__<server>__` prefixes and `mcp_server` front matter.
    pub(crate) mcp_servers: BTreeSet<String>,
    /// URLs and `host:port` pairs that point at a local, LAN or container
    /// address rather than a public site.
    pub(crate) local_endpoints: BTreeSet<String>,
    /// Hosts of public `http(s)` URLs.
    pub(crate) public_hosts: BTreeSet<String>,
    /// Third-party Python top-level modules imported by code.
    pub(crate) python_imports: BTreeSet<String>,
    /// Node packages required or imported by code, or declared in a
    /// `package.json`.
    pub(crate) node_packages: BTreeSet<String>,
    /// Paths that exist only on an Agentbox host.
    pub(crate) host_paths: BTreeSet<String>,
    /// Environment variables whose names suggest a credential.
    pub(crate) credential_vars: BTreeSet<String>,
}

/// Audits every immediate subdirectory of `root` that holds a `SKILL.md`.
///
/// # Errors
///
/// When `root` cannot be listed or a `SKILL.md` cannot be read.
pub(crate) fn audit_root(root: &Path) -> Result<Vec<SkillAudit>> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(root)
        .with_context(|| format!("list {}", root.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("SKILL.md").is_file())
        .collect();
    dirs.sort();
    dirs.iter().map(|d| audit_skill(d)).collect()
}

/// Audits one skill directory.
///
/// # Errors
///
/// When its `SKILL.md` cannot be read.
pub(crate) fn audit_skill(dir: &Path) -> Result<SkillAudit> {
    let skill_md = dir.join("SKILL.md");
    let text =
        fs::read_to_string(&skill_md).with_context(|| format!("read {}", quoted(&skill_md)))?;
    let mut a = SkillAudit {
        dir: dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        skill_md_bytes: u64::try_from(text.len()).unwrap_or(u64::MAX),
        ..SkillAudit::default()
    };
    let fm = frontmatter(&text);
    a.name = fm.get("name").cloned().unwrap_or_default();
    a.description = fm.get("description").cloned().unwrap_or_default();
    a.frontmatter_keys = fm.keys().cloned().collect();
    if let Some(server) = fm.get("mcp_server") {
        let server = server.trim_matches(['"', '\'', ' ']);
        // Many skills write `mcp_server: true`, a flag rather than a name.
        if !server.is_empty() && !matches!(server, "true" | "false" | "yes" | "no") {
            a.mcp_servers.insert(server.to_owned());
        }
    }

    for entry in WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            let n = e.file_name().to_string_lossy();
            if e.depth() > 0 && e.file_type().is_dir() && n == "node_modules" {
                return true; // recorded below, not descended
            }
            n != ".git"
        })
    {
        let Ok(entry) = entry else { continue };
        let rel = entry
            .path()
            .strip_prefix(dir)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .into_owned();
        if entry.file_type().is_dir() {
            continue;
        }
        if rel.split('/').any(|c| c == "node_modules") {
            let nm = rel.split("/node_modules").next().unwrap_or("").to_owned();
            let nm = if nm.is_empty() {
                "node_modules".to_owned()
            } else {
                format!("{nm}/node_modules")
            };
            if !a.node_modules.contains(&nm) {
                a.node_modules.push(nm);
            }
            continue;
        }
        if rel.split('/').any(|c| c.starts_with('.')) {
            a.dotfiles.push(rel);
            continue;
        }
        a.files += 1;
        a.bytes += entry.metadata().map_or(0, |m| m.len());
        let path = entry.path();
        let lang = language(path);
        let Ok(body) = fs::read_to_string(path) else {
            continue;
        };
        if let Some(lang) = lang {
            *a.code.entry(lang.to_owned()).or_default() += 1;
            scan_code(lang, &body, &mut a);
        } else if has_extension(&rel, "md") {
            scan_markdown(&body, &mut a);
        } else if rel.ends_with("package.json") {
            scan_package_json(&body, &mut a);
        } else if rel.ends_with("requirements.txt") {
            for line in body.lines() {
                let pkg = line
                    .split(['=', '<', '>', '~', '!', '[', ';', ' '])
                    .next()
                    .unwrap_or("")
                    .trim();
                if !pkg.is_empty() && !pkg.starts_with('#') && !pkg.starts_with('-') {
                    a.python_imports.insert(pkg.to_ascii_lowercase());
                }
            }
        }
        scan_common(&body, &mut a);
    }
    a.dotfiles.sort();
    a.node_modules.sort();
    Ok(a)
}

/// Top-level `key: value` pairs of a leading `---` front-matter block. Folded
/// (`>`) and literal (`|`) values are joined into one line.
pub(crate) fn frontmatter(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return out;
    }
    let mut key: Option<String> = None;
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        let top = !line.starts_with(' ') && !line.starts_with('\t');
        if top {
            if let Some((k, v)) = line.split_once(':') {
                let k = k.trim();
                if !k.is_empty()
                    && k.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                {
                    let v = v.trim();
                    let v = if v == ">" || v == "|" || v == ">-" || v == "|-" {
                        ""
                    } else {
                        v
                    };
                    out.insert(k.to_owned(), v.trim_matches(['"', '\'']).to_owned());
                    key = Some(k.to_owned());
                    continue;
                }
            }
            key = None;
        } else if let Some(k) = &key {
            if let Some(v) = out.get_mut(k) {
                if !v.is_empty() {
                    v.push(' ');
                }
                v.push_str(line.trim());
            }
        }
    }
    out
}

fn language(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    Some(match ext {
        "py" => "python",
        "sh" | "bash" => "shell",
        "js" | "mjs" | "cjs" => "javascript",
        "ts" | "tsx" => "typescript",
        "rs" => "rust",
        _ => return None,
    })
}

static FENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?ms)^\s*```([A-Za-z0-9_+-]*)[^\n]*\n(.*?)^\s*```").expect("regex")
});
static MCP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"mcp__([A-Za-z0-9-]+(?:_[A-Za-z0-9-]+)*?)__[A-Za-z0-9_]").expect("regex")
});
static URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:https?|wss?)://([A-Za-z0-9._-]+)(?::(\d{2,5}))?").expect("regex")
});
static HOSTPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(localhost|127\.0\.0\.1|0\.0\.0\.0|192\.168\.\d{1,3}\.\d{1,3}|10\.\d{1,3}\.\d{1,3}\.\d{1,3}|172\.(?:1[6-9]|2\d|3[01])\.\d{1,3}\.\d{1,3}|[a-z][a-z0-9-]{2,}):(\d{2,5})\b").expect("regex")
});
static HOST_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(/opt/agentbox[/A-Za-z0-9._-]*|/home/devuser[/A-Za-z0-9._-]*|~/workspace[/A-Za-z0-9._-]*|~/\.claude[/A-Za-z0-9._-]*|\$HOME/\.claude[/A-Za-z0-9._-]*|/mnt/[a-z][/A-Za-z0-9._-]*|/var/lib/agentbox[/A-Za-z0-9._-]*)").expect("regex")
});
static CRED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b([A-Z][A-Z0-9]*_(?:[A-Z0-9]+_)*(?:API_KEY|KEY|TOKEN|SECRET|PASSWORD|PASS|PAT|CREDENTIALS?))\b").expect("regex")
});
static PY_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*(?:from\s+([A-Za-z_][A-Za-z0-9_]*)[A-Za-z0-9_.]*\s+import|import\s+([A-Za-z_][A-Za-z0-9_]*))").expect("regex")
});
static JS_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:require\(\s*|from\s+|import\(\s*|import\s+)['"]([^'"./][^'"]*)['"]"#)
        .expect("regex")
});
static SPAWN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:subprocess\.(?:run|call|check_output|check_call|Popen)\(\s*\[\s*|shutil\.which\(\s*|execSync\(\s*|execFileSync\(\s*|spawnSync\(\s*|spawn\(\s*|execFile\(\s*|exec\(\s*|Command::new\(\s*)['"`]([A-Za-z0-9._+-]+)"#).expect("regex")
});

/// Shell words that are never a command to install.
const NOT_COMMANDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "do", "done", "while", "until", "case", "esac",
    "in", "function", "return", "local", "export", "set", "unset", "source", ".", "cd", "echo",
    "printf", "read", "exit", "true", "false", "test", "[", "[[", "eval", "exec", "shift", "trap",
    "wait", "sleep", "kill", "time", "sudo", "env", "nohup", "command", "builtin", "declare",
    "readonly", "let", "alias", "type", "which", "pwd", "pushd", "popd", "break", "continue",
    "select", "then:", "#", "//", "{", "}", "(", ")", "-", "--", ">", "<", "|", "&&", "||", "!",
    "@", "$", "mkdir", "rm", "cp", "mv", "ls", "cat", "head", "tail", "chmod", "chown", "ln",
    "touch", "grep", "sed", "awk", "sort", "uniq", "wc", "cut", "tr", "tee", "xargs", "find",
    "basename", "dirname", "date", "mktemp", "realpath", "readlink", "stat", "du", "df", "ps",
    "id", "whoami", "uname", "hostname", "seq", "yes", "printenv", "tput", "clear", "bash", "sh",
    "fish", "zsh", "else:", "def", "class", "import", "from", "const", "let:", "var", "await",
    "async", "new", "use", "fn", "pub", "mod", "impl", "struct",
];

fn looks_like_command(word: &str) -> bool {
    word.len() >= 2
        && word.len() <= 40
        && word.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.' | '+')
        })
        && word.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && !word.ends_with('.')
        && !word.contains("..")
        && !NOT_COMMANDS.contains(&word)
        && !has_extension(word, "md")
        && !has_extension(word, "json")
}

/// The command at the start of each segment of a shell line.
fn shell_commands(body: &str, out: &mut BTreeSet<String>) {
    for raw in body.lines() {
        let line = raw.trim();
        let line = line.strip_prefix("$ ").unwrap_or(line);
        let line = line.strip_prefix("> ").unwrap_or(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        for seg in line
            .split(['|', ';'])
            .flat_map(|s| s.split("&&"))
            .flat_map(|s| s.split("||"))
        {
            let mut words = seg.split_whitespace().skip_while(|w| {
                w.contains('=') && !w.starts_with('-')
                    || *w == "sudo"
                    || *w == "env"
                    || *w == "time"
                    || *w == "nohup"
                    || *w == "exec"
                    || *w == "command"
                    || *w == "("
                    || *w == "!"
            });
            let Some(first) = words.next() else { continue };
            let first = first.trim_start_matches(['(', '`', '"', '\'']);
            let first = first.rsplit('/').next().unwrap_or(first);
            if looks_like_command(first) {
                out.insert(first.to_owned());
            }
        }
    }
}

fn scan_markdown(body: &str, a: &mut SkillAudit) {
    for cap in FENCE.captures_iter(body) {
        let lang = cap.get(1).map_or("", |m| m.as_str()).to_ascii_lowercase();
        let code = cap.get(2).map_or("", |m| m.as_str());
        match lang.as_str() {
            "bash" | "sh" | "shell" | "console" | "fish" | "zsh" | "shellsession" => {
                shell_commands(code, &mut a.commands);
            }
            "python" | "py" => scan_code("python", code, a),
            "javascript" | "js" | "typescript" | "ts" | "mjs" => scan_code("javascript", code, a),
            _ => {}
        }
    }
}

fn scan_code(lang: &str, body: &str, a: &mut SkillAudit) {
    match lang {
        "shell" => shell_commands(body, &mut a.commands),
        "python" => {
            for cap in PY_IMPORT.captures_iter(body) {
                let m = cap.get(1).or_else(|| cap.get(2)).map_or("", |m| m.as_str());
                if !m.is_empty() && PYTHON_STDLIB.binary_search(&m).is_err() {
                    a.python_imports.insert(m.to_owned());
                }
            }
        }
        "javascript" | "typescript" => {
            for cap in JS_IMPORT.captures_iter(body) {
                let spec = cap.get(1).map_or("", |m| m.as_str());
                if spec.starts_with("node:") || is_node_builtin(spec) {
                    continue;
                }
                let pkg = if spec.starts_with('@') {
                    spec.splitn(3, '/').take(2).collect::<Vec<_>>().join("/")
                } else {
                    spec.split('/').next().unwrap_or(spec).to_owned()
                };
                if !pkg.is_empty() {
                    a.node_packages.insert(pkg);
                }
            }
        }
        _ => {}
    }
    for cap in SPAWN.captures_iter(body) {
        let c = cap.get(1).map_or("", |m| m.as_str());
        if looks_like_command(c) {
            a.commands.insert(c.to_owned());
        }
    }
}

fn is_node_builtin(spec: &str) -> bool {
    const BUILTIN: &[&str] = &[
        "fs",
        "path",
        "os",
        "child_process",
        "http",
        "https",
        "url",
        "util",
        "crypto",
        "events",
        "stream",
        "net",
        "readline",
        "zlib",
        "assert",
        "buffer",
        "process",
        "querystring",
        "tls",
        "dns",
        "worker_threads",
        "timers",
        "module",
        "perf_hooks",
        "string_decoder",
        "vm",
        "cluster",
        "dgram",
        "v8",
        "async_hooks",
        "inspector",
        "tty",
    ];
    let head = spec.split('/').next().unwrap_or(spec);
    BUILTIN.contains(&head)
}

fn scan_package_json(body: &str, a: &mut SkillAudit) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return;
    };
    for key in ["dependencies", "peerDependencies", "optionalDependencies"] {
        if let Some(obj) = v.get(key).and_then(|d| d.as_object()) {
            a.node_packages.extend(obj.keys().cloned());
        }
    }
}

/// Is `host` a loopback, private, link-local or bare container name?
fn is_local_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "localhost"
        || h.starts_with("127.")
        || h == "0.0.0.0"
        || h.starts_with("192.168.")
        || h.starts_with("10.")
        || h.starts_with("169.254.")
        || (h.starts_with("172.")
            && h.split('.')
                .nth(1)
                .and_then(|o| o.parse::<u8>().ok())
                .is_some_and(|o| (16..=31).contains(&o)))
        || (!h.contains('.')
            && h.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        || has_extension(&h, "local")
        || has_extension(&h, "internal")
}

fn scan_common(body: &str, a: &mut SkillAudit) {
    for cap in MCP.captures_iter(body) {
        a.mcp_servers.insert(cap[1].to_owned());
    }
    for cap in URL.captures_iter(body) {
        let host = &cap[1];
        if is_local_host(host) {
            let ep = match cap.get(2) {
                Some(p) => format!("{host}:{}", p.as_str()),
                None => host.to_owned(),
            };
            a.local_endpoints.insert(ep);
        } else if host.contains('.') && !host.ends_with('.') {
            a.public_hosts.insert(host.to_ascii_lowercase());
        }
    }
    for cap in HOSTPORT.captures_iter(body) {
        let host = &cap[1];
        let port: u32 = cap[2].parse().unwrap_or(0);
        // A bare word before a colon is only a container name when it is
        // followed by a plausible service port.
        let known_word = host.contains('.') || host == "localhost";
        if (known_word || (1024..=65535).contains(&port))
            && is_local_host(host)
            && !NOT_HOSTS.contains(&host)
        {
            a.local_endpoints.insert(format!("{host}:{port}"));
        }
    }
    for cap in HOST_PATH.captures_iter(body) {
        a.host_paths
            .insert(cap[1].trim_end_matches(['.', ',']).to_owned());
    }
    for cap in CRED.captures_iter(body) {
        a.credential_vars.insert(cap[1].to_owned());
    }
}

/// Words that appear before `:<digits>` without being hosts.
const NOT_HOSTS: &[&str] = &[
    "line", "lines", "port", "step", "page", "version", "level", "phase", "item", "row", "col",
    "column", "chapter", "section", "slide", "frame", "time", "timeout", "year", "id", "issue",
    "pr", "adr", "rfc", "width", "height", "size", "range", "offset", "limit", "max", "min",
];

/// Whether `name` has exactly the extension `ext` (case-sensitive, no dot).
fn has_extension(name: &str, ext: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|e| e == std::ffi::OsStr::new(ext))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_reads_folded_values() {
        let fm = frontmatter(
            "---\nname: x\ndescription: >\n  one\n  two\nmcp_server: browser-gpu\n---\nbody",
        );
        assert_eq!(fm["name"], "x");
        assert_eq!(fm["description"], "one two");
        assert_eq!(fm["mcp_server"], "browser-gpu");
    }

    #[test]
    fn shell_lines_yield_their_commands() {
        let mut out = BTreeSet::new();
        shell_commands(
            "$ FOO=1 sudo ffmpeg -i a | jq . && cd x; /usr/bin/pandoc in.md\n# not this",
            &mut out,
        );
        assert_eq!(
            out.into_iter().collect::<Vec<_>>(),
            ["ffmpeg", "jq", "pandoc"]
        );
    }

    #[test]
    fn local_and_public_endpoints_are_told_apart() {
        let mut a = SkillAudit::default();
        scan_common("see http://browsercontainer:8931/sse and https://docs.rs/x and 127.0.0.1:9997, line:42", &mut a);
        assert!(a.local_endpoints.contains("browsercontainer:8931"));
        assert!(a.local_endpoints.contains("127.0.0.1:9997"));
        assert!(!a.local_endpoints.iter().any(|e| e.starts_with("line")));
        assert!(a.public_hosts.contains("docs.rs"));
    }

    #[test]
    fn mcp_prefixes_keep_hyphenated_server_names() {
        let mut a = SkillAudit::default();
        scan_common(
            "call mcp__browser-gpu__new_page then mcp__claude-flow__memory_store",
            &mut a,
        );
        assert!(a.mcp_servers.contains("browser-gpu"));
        assert!(a.mcp_servers.contains("claude-flow"));
    }

    #[test]
    fn python_stdlib_imports_are_ignored() {
        let mut a = SkillAudit::default();
        scan_code(
            "python",
            "import os\nimport numpy as np\nfrom PIL import Image\nfrom json import x",
            &mut a,
        );
        assert_eq!(
            a.python_imports.into_iter().collect::<Vec<_>>(),
            ["PIL", "numpy"]
        );
    }
}
