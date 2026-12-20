//! Starting and stopping child processes: the cleared environment, one
//! process group per child, an optional user and group, a bounded reader for
//! standard error, and a stop that leaves nothing behind.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use rustix::process::{kill_process_group, Pid, Signal};
use tokio::io::AsyncReadExt as _;
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;

use crate::config::{read_env_file, IdSpec, Server, StderrMode};

/// `PATH` for a child when the daemon has none (systemd services often do not).
const DEFAULT_PATH: &str = "/usr/local/bin:/usr/bin:/bin";
/// `LANG` for a child when the daemon has none.
const DEFAULT_LANG: &str = "C.UTF-8";
/// The `StateDirectory=` entry whose per-server subdirectories become `HOME`.
const STATE_DIR_NAME: &str = "stratum-hub";
/// How often the totals of a child's discarded standard error are logged.
const STDERR_REPORT: Duration = Duration::from_secs(60);
/// Longest line the `journal` mode copies; the rest of a longer line is cut.
const STDERR_LINE: usize = 8 * 1024;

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
    /// Reads the child's standard error to its end; finishes after the child
    /// and its group are gone.
    pub(crate) stderr_task: JoinHandle<()>,
}

/// The `StateDirectory=` entry the hub keeps its servers' home directories
/// in, from the `STATE_DIRECTORY` variable systemd sets (a colon-separated
/// list of every entry the unit names).
///
/// The entry called `stratum-hub` is chosen. A lone entry with another name is
/// used too. The unit also lists the socket directory the workspace can see;
/// that one is never a home.
pub(crate) fn state_dir(variable: Option<&str>) -> Option<PathBuf> {
    let entries: Vec<&str> = variable?.split(':').filter(|e| !e.is_empty()).collect();
    let chosen = entries
        .iter()
        .find(|e| {
            Path::new(e)
                .file_name()
                .is_some_and(|n| n == STATE_DIR_NAME)
        })
        .or_else(|| (entries.len() == 1).then(|| &entries[0]))?;
    let path = PathBuf::from(chosen);
    path.is_absolute().then_some(path)
}

/// `HOME` for a server: its `working_dir`, else a directory of its own under
/// the state directory, else `/`.
fn home(server: &Server, state: Option<&Path>) -> PathBuf {
    server
        .working_dir
        .clone()
        .or_else(|| state.map(|dir| dir.join(&server.name)))
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// The whole environment of a child, in the order it is built: a fixed
/// allowlist, then the server's `env` table, then its `env_file`. A later
/// layer overrides an earlier one. Nothing else of the daemon's environment
/// is inherited.
///
/// `PATH` and `LANG` come from the daemon when it has them. `HOME` is the
/// server's `working_dir`, else a directory under `state` named for the
/// server, else `/`; the daemon's own home is never passed on.
pub(crate) fn child_env(
    server: &Server,
    state: Option<&Path>,
) -> Result<BTreeMap<String, String>, SpawnError> {
    let mut env = BTreeMap::new();
    env.insert(
        "PATH".to_owned(),
        std::env::var("PATH").unwrap_or_else(|_| DEFAULT_PATH.to_owned()),
    );
    env.insert(
        "LANG".to_owned(),
        std::env::var("LANG").unwrap_or_else(|_| DEFAULT_LANG.to_owned()),
    );
    env.insert("HOME".to_owned(), home(server, state).display().to_string());
    env.extend(server.env.clone());
    if let Some(file) = &server.env_file {
        env.extend(read_env_file(file).map_err(SpawnError::EnvFile)?);
    }
    Ok(env)
}

/// The user and group a child runs as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Identity {
    pub(crate) uid: u32,
    pub(crate) gid: u32,
}

/// The `uid` and primary `gid` of a `/etc/passwd` entry, by name or by uid.
fn passwd_entry(text: &str, who: &IdSpec) -> Option<(u32, u32)> {
    text.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let uid: u32 = fields.nth(1)?.parse().ok()?;
        let gid: u32 = fields.next()?.parse().ok()?;
        match who {
            IdSpec::Name(wanted) if wanted == name => Some((uid, gid)),
            IdSpec::Id(wanted) if *wanted == uid => Some((uid, gid)),
            _ => None,
        }
    })
}

/// The gid of a `/etc/group` entry, by name.
fn group_gid(text: &str, name: &str) -> Option<u32> {
    text.lines().find_map(|line| {
        let mut fields = line.split(':');
        (fields.next()? == name).then_some(())?;
        fields.nth(1)?.parse().ok()
    })
}

/// Works out the user and group `server` runs as, from `passwd` and `group`
/// (the contents of `/etc/passwd` and `/etc/group`) and the hub's own ids.
///
/// `user` alone gives the user's primary group, so a child is never left in
/// the hub's group. Only the primary group is set: the standard library can
/// set supplementary groups on this toolchain only through `unsafe`, so they
/// are cleared. A numeric id needs no entry when `group` is given.
fn resolve_in(
    server: &Server,
    passwd: &str,
    group: &str,
    own: Identity,
) -> Result<Option<Identity>, String> {
    let Some(user) = &server.user else {
        return Ok(None);
    };
    let entry = passwd_entry(passwd, user);
    let uid = match (user, entry) {
        (_, Some((uid, _))) => uid,
        (IdSpec::Id(uid), None) => *uid,
        (IdSpec::Name(name), None) => {
            return Err(format!(
                "user {name:?} is not in /etc/passwd (users known only to NSS or userdb need a numeric id)"
            ))
        }
    };
    let gid = match &server.group {
        Some(IdSpec::Id(gid)) => *gid,
        Some(IdSpec::Name(name)) => group_gid(group, name).ok_or_else(|| {
            format!("group {name:?} is not in /etc/group (a group known only to NSS needs a numeric id)")
        })?,
        None => match entry {
            Some((_, gid)) => gid,
            None if uid == own.uid => own.gid,
            None => {
                return Err(format!(
                    "uid {uid} has no /etc/passwd entry, so its primary group is unknown; set group"
                ))
            }
        },
    };
    Ok(Some(Identity { uid, gid }))
}

/// The hub's own effective user and group.
fn own_identity() -> Identity {
    Identity {
        uid: rustix::process::geteuid().as_raw(),
        gid: rustix::process::getegid().as_raw(),
    }
}

/// `CAP_SETGID`, in the capability bit mask.
const CAP_SETGID: u32 = 6;
/// `CAP_SETUID`, in the capability bit mask.
const CAP_SETUID: u32 = 7;

/// The effective capability mask, from the text of `/proc/self/status`.
fn effective_capabilities(status: &str) -> Option<u64> {
    let line = status.lines().find_map(|l| l.strip_prefix("CapEff:"))?;
    u64::from_str_radix(line.trim(), 16).ok()
}

/// Whether a hub with the effective capabilities `caps` (`None` if they could
/// not be read, when only root is trusted to have them) and user `own` may
/// start a child as `target`.
///
/// Changing user needs `CAP_SETUID`, and `CAP_SETGID` is needed too: the
/// standard library clears the child's supplementary groups, but ignores a
/// refusal of that for want of `CAP_SETGID`, which would leave the child in
/// the hub's own groups, so the hub does not start without it.
fn may_become(caps: Option<u64>, own: Identity, target: Identity) -> bool {
    let has = |cap: u32, mask: u64| mask & (1 << cap) != 0;
    match caps {
        Some(mask) => (target.uid == own.uid || has(CAP_SETUID, mask)) && has(CAP_SETGID, mask),
        None => own.uid == 0,
    }
}

/// Resolves `server`'s `user` and `group` against the system files, and
/// checks the hub may become them: another user needs `CAP_SETUID` and
/// `CAP_SETGID` (root under the shipped unit), so a hub without them refuses
/// to start instead of failing at every spawn. The hub's own user and group
/// need nothing.
pub(crate) fn resolve_identity(server: &Server) -> Result<Option<Identity>, String> {
    if server.user.is_none() {
        return Ok(None);
    }
    let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
    let group = fs::read_to_string("/etc/group").unwrap_or_default();
    let own = own_identity();
    let target = resolve_in(server, &passwd, &group, own)?;
    if let Some(target) = target.filter(|t| *t != own) {
        let caps = fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|status| effective_capabilities(&status));
        if !may_become(caps, own, target) {
            return Err(format!(
                "cannot run as uid {} gid {}: the hub (uid {}) lacks CAP_SETUID and CAP_SETGID",
                target.uid, target.gid, own.uid
            ));
        }
    }
    Ok(target)
}

/// Makes the server's home under the state directory (0700, given to the
/// child's user), when that is where `HOME` points.
fn prepare_home(
    server: &Server,
    state: Option<&Path>,
    identity: Option<Identity>,
) -> io::Result<()> {
    if server.working_dir.is_some() {
        return Ok(());
    }
    let Some(state) = state else {
        return Ok(());
    };
    let dir = state.join(&server.name);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    // The directory outlives the child: a second session, or the hub after a
    // restart, finds it already given away. A mode can be changed only by
    // the owner (or with CAP_FOWNER, which the shipped unit does not grant),
    // so a directory that is already as wanted is left alone, and one that
    // is not is taken back first, which CAP_CHOWN allows.
    let own = own_identity();
    let want = identity.unwrap_or(own);
    let meta = fs::metadata(&dir)?;
    if meta.uid() == want.uid && meta.gid() == want.gid && meta.mode() & 0o7777 == 0o700 {
        return Ok(());
    }
    if meta.uid() != own.uid {
        std::os::unix::fs::chown(&dir, Some(own.uid), Some(own.gid))?;
    }
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    if want != own {
        std::os::unix::fs::chown(&dir, Some(want.uid), Some(want.gid))?;
    }
    Ok(())
}

/// Starts `server`'s command in a process group of its own with a cleared
/// environment, piped stdin and stdout, and its standard error read by a
/// bounded task (see [`StderrMode`]). `state` is the hub's state directory,
/// if it has one.
pub(crate) fn spawn(server: &Server, state: Option<&Path>) -> Result<Spawned, SpawnError> {
    let env = child_env(server, state)?;
    let identity =
        resolve_identity(server).map_err(|reason| SpawnError::Os(io::Error::other(reason)))?;
    prepare_home(server, state, identity).map_err(SpawnError::Os)?;
    let mut command = Command::new(&server.command);
    command
        .args(&server.args)
        .env_clear()
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    if let Some(dir) = &server.working_dir {
        command.current_dir(dir);
    }
    if let Some(identity) = identity {
        command.uid(identity.uid).gid(identity.gid);
    }
    let mut child = command.spawn().map_err(SpawnError::Os)?;
    let pid = child.id().ok_or_else(|| {
        SpawnError::Os(io::Error::other(
            "the child exited before it could be tracked",
        ))
    })?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        signal_group(pid, Signal::KILL);
        return Err(SpawnError::Os(io::Error::other(
            "the child's pipes are missing",
        )));
    };
    let stderr_task = tokio::spawn(read_stderr(stderr, server.name.clone(), server.stderr));
    Ok(Spawned {
        child,
        pid,
        stdin,
        stdout,
        stderr_task,
    })
}

/// Reads a child's standard error until it ends. Nothing is buffered beyond
/// one chunk (and one bounded line in `journal` mode), so a child that writes
/// without end cannot grow the hub, and the pipe is always drained, so the
/// child never blocks on it.
///
/// In [`StderrMode::Count`] the content is thrown away and the hub logs only
/// how many lines and bytes it saw, every `STDERR_REPORT` when there is news
/// and once more at the end. In [`StderrMode::Journal`] each line goes to the
/// hub's log.
async fn read_stderr(mut stderr: ChildStderr, name: String, mode: StderrMode) {
    let mut chunk = [0_u8; 8 * 1024];
    let (mut lines, mut bytes) = (0_u64, 0_u64);
    let mut reported = (0_u64, 0_u64);
    let mut open_line = false;
    let mut line: Vec<u8> = Vec::new();
    let mut ticker =
        tokio::time::interval_at(tokio::time::Instant::now() + STDERR_REPORT, STDERR_REPORT);
    loop {
        tokio::select! {
            read = stderr.read(&mut chunk) => {
                let n = match read {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let data = &chunk[..n];
                bytes += u64::try_from(n).unwrap_or(u64::MAX);
                // Segments between newlines, one more than the newlines.
                lines += u64::try_from(data.split(|b| *b == b'\n').count() - 1).unwrap_or(0);
                open_line = data.last().is_some_and(|b| *b != b'\n');
                if mode == StderrMode::Journal {
                    for &byte in data {
                        if byte == b'\n' {
                            log_line(&name, &line);
                            line.clear();
                        } else if line.len() < STDERR_LINE {
                            line.push(byte);
                        }
                    }
                }
            }
            _ = ticker.tick() => {
                if mode == StderrMode::Count && (lines, bytes) != reported {
                    tracing::info!(server = %name, lines, bytes, "child stderr discarded");
                    reported = (lines, bytes);
                }
            }
        }
    }
    if open_line {
        lines += 1;
        if mode == StderrMode::Journal {
            log_line(&name, &line);
        }
    }
    if mode == StderrMode::Count && (lines, bytes) != reported {
        tracing::info!(server = %name, lines, bytes, "child stderr discarded");
    }
}

fn log_line(name: &str, line: &[u8]) {
    tracing::info!(server = %name, stderr = %String::from_utf8_lossy(line), "child stderr");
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
            user: None,
            group: None,
            stderr: StderrMode::Count,
            idle_timeout: None,
            scope: crate::config::Scope::Node,
            scope_declared: false,
        }
    }

    #[test]
    fn the_environment_is_the_allowlist_plus_the_table() {
        let env = child_env(&server(&[("LOG_LEVEL", "warn")]), None).expect("env");
        let keys: Vec<&str> = env.keys().map(String::as_str).collect();
        assert_eq!(keys, ["HOME", "LANG", "LOG_LEVEL", "PATH"]);
        assert_eq!(env["HOME"], "/", "never the daemon's home");
    }

    /// A server's home is prepared at every start. The second time it
    /// already exists, and (for a child that runs as another user) no
    /// longer belongs to the hub; found on a host, where the second
    /// session of a per-connection server was refused.
    #[test]
    fn a_home_that_already_exists_is_accepted_and_a_loose_one_is_tightened() {
        let state = tempfile::tempdir().expect("tempdir");
        let home = state.path().join("t");
        prepare_home(&server(&[]), Some(state.path()), None).expect("first");
        prepare_home(&server(&[]), Some(state.path()), None).expect("second");
        let mode = |p: &Path| fs::metadata(p).expect("stat").mode() & 0o7777;
        assert_eq!(mode(&home), 0o700);
        fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).expect("loosen");
        prepare_home(&server(&[]), Some(state.path()), None).expect("third");
        assert_eq!(mode(&home), 0o700, "a loose home is tightened again");
    }

    #[test]
    fn the_table_overrides_the_allowlist() {
        let env = child_env(&server(&[("PATH", "/only/this")]), None).expect("env");
        assert_eq!(env["PATH"], "/only/this");
    }

    #[test]
    fn home_is_the_working_directory() {
        let mut spec = server(&[]);
        spec.working_dir = Some(PathBuf::from("/var/lib/x"));
        assert_eq!(child_env(&spec, None).expect("env")["HOME"], "/var/lib/x");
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
        let env = child_env(&spec, None).expect("env");
        assert_eq!(env["OTHER"], "file", "the file wins over the table");
        assert_eq!(env["KEPT"], "table");
        assert_eq!(env["TOKEN"], "from-file");
    }

    #[test]
    fn home_falls_back_to_a_directory_under_the_state_directory() {
        let spec = server(&[]);
        let env = child_env(&spec, Some(Path::new("/var/lib/stratum-hub"))).expect("env");
        assert_eq!(env["HOME"], "/var/lib/stratum-hub/t");
        let mut with_dir = server(&[]);
        with_dir.working_dir = Some(PathBuf::from("/srv/x"));
        let env = child_env(&with_dir, Some(Path::new("/var/lib/stratum-hub"))).expect("env");
        assert_eq!(env["HOME"], "/srv/x", "working_dir wins");
    }

    #[test]
    fn the_state_directory_is_the_stratum_hub_entry() {
        let both = "/var/lib/stratum-sidecars:/var/lib/stratum-hub";
        assert_eq!(
            state_dir(Some(both)),
            Some(PathBuf::from("/var/lib/stratum-hub"))
        );
        let reversed = "/var/lib/stratum-hub:/var/lib/stratum-sidecars";
        assert_eq!(
            state_dir(Some(reversed)),
            Some(PathBuf::from("/var/lib/stratum-hub"))
        );
        assert_eq!(
            state_dir(Some("/var/lib/only")),
            Some(PathBuf::from("/var/lib/only"))
        );
        assert_eq!(
            state_dir(Some("/a:/b")),
            None,
            "two entries, none ours: never guess"
        );
        assert_eq!(state_dir(Some("relative")), None);
        assert_eq!(state_dir(Some("")), None);
        assert_eq!(state_dir(None), None);
    }

    const PASSWD: &str = "root:x:0:0:root:/root:/bin/sh\nmcp:x:990:985:mcp:/:/sbin/nologin\n";
    const GROUP: &str = "root:x:0:\ndocker:x:970:mcp\nmcp:x:985:\n";
    const OWN: Identity = Identity {
        uid: 1000,
        gid: 1000,
    };

    fn who(user: Option<IdSpec>, group: Option<IdSpec>) -> Server {
        let mut spec = server(&[]);
        spec.user = user;
        spec.group = group;
        spec
    }

    #[test]
    fn a_user_alone_takes_its_primary_group() {
        let got = resolve_in(
            &who(Some(IdSpec::Name("mcp".into())), None),
            PASSWD,
            GROUP,
            OWN,
        );
        assert_eq!(got, Ok(Some(Identity { uid: 990, gid: 985 })));
        let by_id = resolve_in(&who(Some(IdSpec::Id(990)), None), PASSWD, GROUP, OWN);
        assert_eq!(
            by_id,
            Ok(Some(Identity { uid: 990, gid: 985 })),
            "never the hub's group"
        );
    }

    #[test]
    fn a_named_group_replaces_the_primary_group() {
        let spec = who(
            Some(IdSpec::Name("mcp".into())),
            Some(IdSpec::Name("docker".into())),
        );
        assert_eq!(
            resolve_in(&spec, PASSWD, GROUP, OWN),
            Ok(Some(Identity { uid: 990, gid: 970 }))
        );
        let numeric = who(Some(IdSpec::Id(4242)), Some(IdSpec::Id(4243)));
        assert_eq!(
            resolve_in(&numeric, PASSWD, GROUP, OWN),
            Ok(Some(Identity {
                uid: 4242,
                gid: 4243
            })),
            "a numeric pair needs no entry"
        );
    }

    #[test]
    fn what_cannot_be_resolved_is_refused() {
        let unknown = who(Some(IdSpec::Name("ghost".into())), None);
        assert!(resolve_in(&unknown, PASSWD, GROUP, OWN).is_err());
        let no_group = who(
            Some(IdSpec::Name("mcp".into())),
            Some(IdSpec::Name("ghost".into())),
        );
        assert!(resolve_in(&no_group, PASSWD, GROUP, OWN).is_err());
        let blind = who(Some(IdSpec::Id(4242)), None);
        assert!(
            resolve_in(&blind, PASSWD, GROUP, OWN).is_err(),
            "primary group unknown"
        );
        let own = who(Some(IdSpec::Id(1000)), None);
        assert_eq!(
            resolve_in(&own, PASSWD, GROUP, OWN),
            Ok(Some(OWN)),
            "the hub's own uid keeps the hub's own gid"
        );
        assert_eq!(resolve_in(&who(None, None), PASSWD, GROUP, OWN), Ok(None));
    }

    #[test]
    fn the_capability_mask_is_read_from_proc_status() {
        let status = "Name:\thub\nCapPrm:\t00000000000000c0\nCapEff:\t00000000000000c0\n";
        assert_eq!(effective_capabilities(status), Some(0xc0));
        assert_eq!(effective_capabilities("CapEff:\tzz\n"), None);
        assert_eq!(effective_capabilities("Name:\thub\n"), None);
    }

    #[test]
    fn changing_user_needs_both_capabilities() {
        let other = Identity { uid: 990, gid: 985 };
        let both = Some((1 << CAP_SETUID) | (1 << CAP_SETGID));
        assert!(may_become(both, OWN, other));
        assert!(
            !may_become(Some(1 << CAP_SETUID), OWN, other),
            "no CAP_SETGID"
        );
        assert!(
            !may_become(Some(1 << CAP_SETGID), OWN, other),
            "no CAP_SETUID"
        );
        assert!(!may_become(Some(0), OWN, other));
        let root = Identity { uid: 0, gid: 0 };
        assert!(
            !may_become(Some(1 << CAP_SETUID), root, other),
            "root without them is refused"
        );
        assert!(
            may_become(None, root, other),
            "unreadable: only root is trusted"
        );
        assert!(!may_become(None, OWN, other));
        let same_user = Identity {
            uid: 1000,
            gid: 985,
        };
        assert!(
            may_become(Some(1 << CAP_SETGID), OWN, same_user),
            "a new group alone needs only CAP_SETGID"
        );
    }

    #[test]
    fn passwd_and_group_lines_that_are_short_are_skipped() {
        assert_eq!(
            passwd_entry("bad\nx:y\n", &IdSpec::Name("bad".into())),
            None
        );
        assert_eq!(group_gid("bad\nx:y\n", "bad"), None);
    }
}
