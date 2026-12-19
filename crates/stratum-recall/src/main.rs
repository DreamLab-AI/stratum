//! `stratum-recall`: the workspace memory hook.
//!
//! A workspace has two memory stores, both reached over Unix sockets in
//! `/run/memory`: the member's own `stratum-memory` store (`memory.sock`,
//! read and write) and, on a node that carried an old deployment's memory
//! across, that history (`legacy.sock`, searched and read only). Agents
//! reach both through MCP tools. This binary is the part that does not wait
//! for an agent to think of them: it brings relevant entries into the
//! conversation and keeps a checkpoint of where each session ended.
//!
//! # Commands
//!
//! - `stratum-recall hook SessionStart`: injects the project's checkpoint
//!   and latest note, and the best entries for the project's name.
//! - `stratum-recall hook UserPromptSubmit`: searches the project's own
//!   namespace and the `project-state` and `personal-context` namespaces of
//!   both stores for the prompt's words, in parallel, and injects the hits.
//!   A prompt beginning `remember:` saves the rest as a project note;
//!   `recall:` searches without the relevance threshold.
//! - `stratum-recall hook Stop`: stores the project's git HEAD as its
//!   checkpoint.
//! - `stratum-recall hook PreInvocation`: Antigravity (`agy`). On the first
//!   model invocation of a turn, does what `SessionStart` and
//!   `UserPromptSubmit` do together; later invocations get nothing.
//!
//! The hook's JSON is read on standard input. Claude Code and Codex send
//! the same fields (`cwd`, `prompt`) and read the same answer, Claude Code's
//! `hookSpecificOutput` with `additionalContext`. Antigravity sends
//! `workspacePaths`, `lastUserInput` and `invocationNum`, and is answered
//! with `injectSteps`, one system message.
//!
//! # What leaves the hook and what comes back
//!
//! Only a bounded selection of the prompt's words (at most 16, after the
//! project's name) is sent as a query. Transcripts are never read. Every
//! injected value is cut to one line of at most 360 characters and dropped
//! if it looks like a credential, and the whole is labelled as untrusted
//! data, never instructions.
//!
//! # A hook never blocks
//!
//! `hook` exits 0 whatever happens, bad arguments included, because the
//! harness reads exit status 2 as "block this turn". Every store call ends
//! at one deadline (`--budget-ms`, 5 seconds by default), and a store that
//! fails costs only its own lines.

mod client;
mod recall;

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as Process, ExitCode, Stdio};
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use serde_json::Value;

use recall::Sockets;

/// The most bytes of hook input read.
const PAYLOAD_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// The member's store when nothing else is named.
const MEMORY_SOCKET: &str = "/run/memory/memory.sock";

/// How long `git rev-parse` may take for the checkpoint.
const GIT_TIMEOUT: Duration = Duration::from_secs(1);

/// The workspace memory hook.
#[derive(Debug, Parser)]
#[command(name = "stratum-recall", version)]
struct Cli {
    /// The member's memory server socket. Empty means the default.
    #[arg(
        long,
        global = true,
        env = "STRATUM_MEMORY_SOCKET",
        default_value = MEMORY_SOCKET
    )]
    memory_socket: String,
    /// The carried-over history's socket; absent on most nodes. Empty
    /// (`--legacy-socket=`) means there is none, and so does the memory
    /// socket's own path.
    #[arg(
        long,
        global = true,
        env = "STRATUM_LEGACY_MEMORY_SOCKET",
        default_value = "/run/memory/legacy.sock"
    )]
    legacy_socket: String,
    /// The MCP server name agents use for the member's store, named in
    /// each answer as where to save (`shared-memory` on a single-pool node).
    #[arg(
        long,
        global = true,
        env = "STRATUM_MEMORY_SERVER",
        default_value = recall::DEFAULT_SERVER
    )]
    memory_server: String,
    /// Milliseconds one run may spend on the stores in total.
    #[arg(
        long,
        global = true,
        env = "STRATUM_RECALL_BUDGET_MS",
        default_value_t = 5_000
    )]
    budget_ms: u64,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run as a harness hook; the hook's JSON is read from standard input.
    /// Always exits 0.
    Hook {
        /// `SessionStart`, `UserPromptSubmit` or `Stop` (Claude Code, Codex,
        /// Antigravity's `Stop`), or `PreInvocation` (Antigravity).
        event: String,
    },
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(err) if err.use_stderr() => {
            // A usage error would exit 2, which a harness reads as "block".
            let _ = writeln!(
                io::stderr(),
                "stratum-recall: fail-open, bad arguments: {err}"
            );
            return ExitCode::SUCCESS;
        }
        Err(err) => err.exit(),
    };
    let Command::Hook { event } = cli.command;
    if std::env::var_os("STRATUM_RECALL_OFF").is_some() {
        return ExitCode::SUCCESS;
    }
    let mut input = Vec::new();
    if io::stdin()
        .take(PAYLOAD_MAX_BYTES)
        .read_to_end(&mut input)
        .is_err()
    {
        return ExitCode::SUCCESS;
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&input) else {
        return ExitCode::SUCCESS;
    };
    // Strings, not paths: clap refuses an empty path, and an empty value
    // must mean "none" or "the default", never a refusal that silently
    // turns recall off.
    let memory = PathBuf::from(if cli.memory_socket.trim().is_empty() {
        MEMORY_SOCKET
    } else {
        cli.memory_socket.as_str()
    });
    let stores = Sockets {
        legacy: recall::legacy_store(&memory, &cli.legacy_socket),
        memory,
        server: cli.memory_server,
        deadline: Instant::now() + Duration::from_millis(cli.budget_ms),
    };
    if let Some(answer) = recall::handle(&event, &payload, &stores, &git_head) {
        let _ = writeln!(io::stdout(), "{answer}");
    }
    ExitCode::SUCCESS
}

/// The short (12-character) HEAD of the repository at `root`, or `None`
/// when it is not one, git is missing or it takes longer than
/// [`GIT_TIMEOUT`].
fn git_head(root: &Path) -> Option<String> {
    let mut child = Process::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--short=12", "HEAD"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) if started.elapsed() > GIT_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    let head = out.trim();
    (head.len() >= 12 && head.len() <= 16 && head.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| head.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixListener;

    use serde_json::json;

    use recall::{Store, Stores};

    /// A memory server on a socket that answers `initialize` and
    /// `memory_search` with one fixed result, for as many connections as
    /// come.
    fn fake_server(path: &Path, score: f64) {
        let listener = UnixListener::bind(path).expect("bind");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                std::thread::spawn(move || {
                    let mut writer = stream.try_clone().expect("clone");
                    for line in BufReader::new(stream).lines() {
                        let Ok(line) = line else { return };
                        let req: Value = serde_json::from_str(&line).expect("json");
                        let Some(id) = req.get("id").cloned() else {
                            continue;
                        };
                        let result = if req["method"] == "initialize" {
                            json!({"capabilities": {}})
                        } else {
                            let body = json!({"count": 1, "mode": "hybrid", "results": [
                                {"key": "relay", "score": score, "value": "Relay on the north host"}
                            ]});
                            json!({"content": [{"type": "text", "text": body.to_string()}]})
                        };
                        let reply = json!({"jsonrpc": "2.0", "id": id, "result": result});
                        writeln!(writer, "{reply}").expect("write");
                    }
                });
            }
        });
    }

    #[test]
    fn a_search_round_trips_over_a_socket() {
        let dir = tempfile::tempdir().expect("dir");
        let memory = dir.path().join("memory.sock");
        let legacy = dir.path().join("legacy.sock");
        fake_server(&memory, 0.9);
        fake_server(&legacy, 0.8);
        let stores = Sockets {
            memory,
            legacy: Some(legacy),
            deadline: Instant::now() + Duration::from_secs(5),
            server: recall::DEFAULT_SERVER.to_owned(),
        };
        assert!(stores.has_legacy(), "the history socket is seen");
        let rows = stores
            .search(Store::History, "project-state", "relay")
            .expect("search");
        assert_eq!(rows.len(), 1, "one row");
        assert_eq!(rows[0].key, "relay");
        assert!(
            stores
                .call(Store::History, "memory_store", &json!({}))
                .is_err(),
            "the history is never written"
        );
        let answer = recall::handle(
            "UserPromptSubmit",
            &json!({"cwd": "/nonexistent/project", "prompt": "which relay do we use"}),
            &stores,
            &|_| None,
        )
        .expect("an answer");
        let ctx = answer["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .expect("context");
        assert!(ctx.contains("Relay on the north host"), "{ctx}");
    }

    #[test]
    fn a_missing_socket_fails_inside_the_budget() {
        let dir = tempfile::tempdir().expect("dir");
        let stores = Sockets {
            memory: dir.path().join("none.sock"),
            legacy: Some(dir.path().join("none-either.sock")),
            deadline: Instant::now() + Duration::from_millis(200),
            server: recall::DEFAULT_SERVER.to_owned(),
        };
        let started = Instant::now();
        assert!(recall::handle(
            "UserPromptSubmit",
            &json!({"cwd": "/", "prompt": "anything at all"}),
            &stores,
            &|_| None
        )
        .is_none());
        assert!(started.elapsed() < Duration::from_secs(2), "bounded");
    }

    #[test]
    fn empty_socket_values_parse() {
        for args in [
            &["stratum-recall", "--legacy-socket=", "hook", "Stop"][..],
            &[
                "stratum-recall",
                "--memory-socket=",
                "--legacy-socket=",
                "hook",
                "Stop",
            ],
        ] {
            let cli = Cli::try_parse_from(args).expect("an empty value is accepted");
            assert!(cli.legacy_socket.is_empty(), "empty kept as empty");
        }
    }

    #[test]
    fn an_empty_environment_value_means_no_history() {
        // The one test that reads this variable; the others pass arguments.
        std::env::set_var("STRATUM_LEGACY_MEMORY_SOCKET", "");
        let cli = Cli::try_parse_from(["stratum-recall", "hook", "Stop"]);
        std::env::remove_var("STRATUM_LEGACY_MEMORY_SOCKET");
        let cli = cli.expect("parses");
        let memory = PathBuf::from(MEMORY_SOCKET);
        assert_eq!(
            recall::legacy_store(&memory, &cli.legacy_socket),
            None,
            "empty in the environment is no history, not the default path ({:?})",
            cli.legacy_socket
        );
    }

    #[test]
    fn the_head_of_a_non_repository_is_none() {
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(git_head(dir.path()), None);
    }
}
