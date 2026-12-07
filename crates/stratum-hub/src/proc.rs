//! Starting and stopping child processes: the cleared environment, one
//! process group per child, and a stop that leaves nothing behind.

use std::collections::BTreeMap;
use std::io;
use std::process::Stdio;
use std::time::Duration;

use rustix::process::{kill_process_group, Pid, Signal};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use crate::config::{read_env_file, Server};

/// `PATH` for a child when the daemon has none (systemd services often do not).
const DEFAULT_PATH: &str = "/usr/local/bin:/usr/bin:/bin";
/// `LANG` for a child when the daemon has none.
const DEFAULT_LANG: &str = "C.UTF-8";

/// Why a child could not be started.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SpawnError {
    /// The `env_file` failed its checks; the text names the file, never a value.
    #[error("{0}")]
    EnvFile(String),
    /// The operating system refused to start the command.
    #[error("cannot start the command: {0}")]
    Os(io::Error),
}

/// A started child and the pipes the hub uses to talk to it.
#[derive(Debug)]
pub(crate) struct Spawned {
    /// The process. Its group id equals `pid`.
    pub(crate) child: Child,
    /// The child's process id, which is also its process group id.
    pub(crate) pid: u32,
    /// Where requests go.
    pub(crate) stdin: ChildStdin,
    /// Where answers come from.
    pub(crate) stdout: ChildStdout,
}

/// The whole environment of a child, in the order it is built: a fixed
/// allowlist, then the server's `env` table, then its `env_file`. A later
/// layer overrides an earlier one. Nothing else of the daemon's environment
/// is inherited.
///
/// `PATH` and `LANG` come from the daemon when it has them. `HOME` is the
/// server's `working_dir`, or `/`; the daemon's own home is never passed on.
pub(crate) fn child_env(server: &Server) -> Result<BTreeMap<String, String>, SpawnError> {
    let mut env = BTreeMap::new();
    env.insert(
        "PATH".to_owned(),
        std::env::var("PATH").unwrap_or_else(|_| DEFAULT_PATH.to_owned()),
    );
    env.insert(
        "LANG".to_owned(),
        std::env::var("LANG").unwrap_or_else(|_| DEFAULT_LANG.to_owned()),
    );
    env.insert(
        "HOME".to_owned(),
        server
            .working_dir
            .as_ref()
            .map_or_else(|| "/".to_owned(), |dir| dir.display().to_string()),
    );
    env.extend(server.env.clone());
    if let Some(file) = &server.env_file {
        env.extend(read_env_file(file).map_err(SpawnError::EnvFile)?);
    }
    Ok(env)
}

/// Starts `server`'s command in a process group of its own with a cleared
/// environment and piped stdin and stdout. Its stderr goes to the hub's.
pub(crate) fn spawn(server: &Server) -> Result<Spawned, SpawnError> {
    let env = child_env(server)?;
    let mut command = Command::new(&server.command);
    command
        .args(&server.args)
        .env_clear()
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .process_group(0);
    if let Some(dir) = &server.working_dir {
        command.current_dir(dir);
    }
    let mut child = command.spawn().map_err(SpawnError::Os)?;
    let pid = child.id().ok_or_else(|| {
        SpawnError::Os(io::Error::other(
            "the child exited before it could be tracked",
        ))
    })?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        signal_group(pid, Signal::KILL);
        return Err(SpawnError::Os(io::Error::other(
            "the child's pipes are missing",
        )));
    };
    Ok(Spawned {
        child,
        pid,
        stdin,
        stdout,
    })
}

/// Sends `signal` to every process of group `pgid`, ignoring a group that is
/// already gone.
pub(crate) fn signal_group(pgid: u32, signal: Signal) {
    if let Some(group) = i32::try_from(pgid).ok().and_then(Pid::from_raw) {
        // ESRCH means the group has no members left, which is the goal.
        let _ = kill_process_group(group, signal);
    }
}

/// Stops a child whose stdin the caller has already closed, then sweeps its
/// group.
///
/// Closing stdin is the polite request and the only one that reaches a
/// process outside the group (`docker exec -i`). If the child outlives
/// `grace`, the group gets `SIGTERM`, and after another `grace`, `SIGKILL`.
/// Whatever happened, the group is sent `SIGKILL` last so a grandchild the
/// child left behind does not survive it.
pub(crate) async fn stop(child: &mut Child, pgid: u32, grace: Duration) {
    if tokio::time::timeout(grace, child.wait()).await.is_err() {
        signal_group(pgid, Signal::TERM);
        if tokio::time::timeout(grace, child.wait()).await.is_err() {
            signal_group(pgid, Signal::KILL);
            // A process in uninterruptible sleep may not reap at once; do not
            // wait on it for ever.
            let _ = tokio::time::timeout(grace, child.wait()).await;
        }
    }
    signal_group(pgid, Signal::KILL);
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::config::ServerKind;

    use super::*;

    fn server(env: &[(&str, &str)]) -> Server {
        Server {
            name: "t".to_owned(),
            kind: ServerKind::Resident,
            command: PathBuf::from("/bin/sh"),
            args: Vec::new(),
            env: env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            env_file: None,
            working_dir: None,
        }
    }

    #[test]
    fn the_environment_is_the_allowlist_plus_the_table() {
        let env = child_env(&server(&[("LOG_LEVEL", "warn")])).expect("env");
        let keys: Vec<&str> = env.keys().map(String::as_str).collect();
        assert_eq!(keys, ["HOME", "LANG", "LOG_LEVEL", "PATH"]);
        assert_eq!(env["HOME"], "/", "never the daemon's home");
    }

    #[test]
    fn the_table_overrides_the_allowlist() {
        let env = child_env(&server(&[("PATH", "/only/this")])).expect("env");
        assert_eq!(env["PATH"], "/only/this");
    }

    #[test]
    fn home_is_the_working_directory() {
        let mut spec = server(&[]);
        spec.working_dir = Some(PathBuf::from("/var/lib/x"));
        assert_eq!(child_env(&spec).expect("env")["HOME"], "/var/lib/x");
    }

    #[test]
    fn the_env_file_overrides_the_table() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("e.env");
        std::fs::write(&path, "TOKEN=from-file\nOTHER=file\n").expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        let mut spec = server(&[("OTHER", "table"), ("KEPT", "table")]);
        spec.env_file = Some(path);
        let env = child_env(&spec).expect("env");
        assert_eq!(env["OTHER"], "file", "the file wins over the table");
        assert_eq!(env["KEPT"], "table");
        assert_eq!(env["TOKEN"], "from-file");
    }
}
