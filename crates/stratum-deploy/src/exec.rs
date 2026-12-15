//! Running commands. A command is a program and an argument vector, never a
//! shell string, so no operator input is ever interpolated into a shell. The
//! flow talks to the host only through an [`Executor`], which tests replace
//! with a recording fake.

use std::io;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use zeroize::Zeroizing;

/// The search path every command runs with, as `stratum-host.sh` sets its own.
pub const DEFAULT_PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";

/// The programs the flow may run by bare name, found on the fixed search
/// path. Anything else is refused by the real executor before it spawns, so
/// the flow cannot reach a firewall, a tunnel or a proxy tool even by mistake.
/// `stratum-instance` is not on this list: it runs only by the full path of
/// the one script the flow has checked (see [`RealExecutor::trusting_script`]).
pub const ALLOWED_PROGRAMS: &[&str] = &["useradd", "curl", "mv", "rm", "mkdir"];

/// One command: what to run, with exactly which arguments and environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// A bare program name (looked up on the executor's path) or an absolute path.
    pub program: String,
    /// The argument vector, without the program.
    pub args: Vec<String>,
    /// The whole environment: nothing else is inherited.
    pub env: Vec<(String, String)>,
    /// `true` when the command changes the host. A dry run runs only the
    /// commands that do not.
    pub mutates: bool,
}

impl Command {
    /// A command that changes the host.
    #[must_use]
    pub fn changing(program: &str, args: &[&str]) -> Self {
        Self {
            mutates: true,
            ..Self::reading(program, args)
        }
    }

    /// A command that only reads.
    #[must_use]
    pub fn reading(program: &str, args: &[&str]) -> Self {
        Self {
            program: program.to_owned(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            env: Vec::new(),
            mutates: false,
        }
    }

    /// Adds one environment variable.
    #[must_use]
    pub fn with_env(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.to_owned(), value.to_owned()));
        self
    }

    /// The command as the operator would read it, each argument quoted when it
    /// needs it, and the environment first.
    #[must_use]
    pub fn display(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.env.is_empty() {
            parts.push("env".to_owned());
            parts.extend(self.env.iter().map(|(k, v)| format!("{k}={}", quote(v))));
        }
        parts.push(quote(&self.program));
        parts.extend(self.args.iter().map(|a| quote(a)));
        parts.join(" ")
    }

    /// The file name of the program.
    #[must_use]
    pub fn program_name(&self) -> &str {
        self.program.rsplit('/').next().unwrap_or(&self.program)
    }
}

fn quote(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '/' | '.' | '_' | '-' | '=' | ':' | '@' | '+' | ',')
        });
    if plain {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

/// What a finished command left behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// The exit status; `-1` when a signal ended the process.
    pub code: i32,
    /// Standard output.
    pub stdout: String,
    /// Standard error.
    pub stderr: String,
}

impl Outcome {
    /// An outcome with exit status 0 and the given standard output.
    #[must_use]
    pub fn ok(stdout: &str) -> Self {
        Self {
            code: 0,
            stdout: stdout.to_owned(),
            stderr: String::new(),
        }
    }

    /// `true` when the exit status is 0.
    #[must_use]
    pub fn success(&self) -> bool {
        self.code == 0
    }
}

/// What a command that writes a secret to its standard output left behind.
///
/// Unlike [`Outcome`], it keeps the bytes in memory that is overwritten on
/// drop, has no `Debug` that prints them, and keeps no standard error.
pub struct SecretOutcome {
    /// The exit status; `-1` when a signal ended the process.
    pub code: i32,
    /// Standard output, overwritten when dropped.
    pub stdout: Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for SecretOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretOutcome")
            .field("code", &self.code)
            .finish_non_exhaustive()
    }
}

/// Runs commands. A failure to start is an `Err`; a command that ran and
/// failed is an [`Outcome`] with a non-zero code.
pub trait Executor {
    /// Runs `cmd` and waits for it.
    ///
    /// # Errors
    /// When the command could not be started, or was refused.
    fn run(&mut self, cmd: &Command) -> io::Result<Outcome>;

    /// Runs `cmd` whose standard output is a secret (the bootstrap token's
    /// archive), under the same rules as [`run`](Self::run). The output is
    /// returned as [`SecretOutcome`] and is never turned into text, shown or
    /// put in an error; standard error is discarded.
    ///
    /// # Errors
    /// When the command could not be started, or was refused. An executor that
    /// does not implement this refuses every secret read.
    fn run_secret(&mut self, cmd: &Command) -> io::Result<SecretOutcome> {
        let _ = cmd;
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "this executor does not read secrets",
        ))
    }
}

/// Proof that the `stratum-instance` script at one full path was checked:
/// every component from `/` down is owned by root, closed to group and others
/// and free of links, and its file system is not `nosuid`. Only the runner can
/// make one, so an executor cannot be told to trust a script nobody checked.
#[derive(Debug, Clone)]
pub struct CheckedScript {
    path: String,
}

impl CheckedScript {
    pub(crate) fn new(path: String) -> Self {
        Self { path }
    }

    /// The full path that was checked.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
}

/// Runs real processes with an empty environment but the command's own
/// variables, a fixed search path and no standard input.
#[derive(Debug, Clone)]
pub struct RealExecutor {
    path: String,
    scripts: Vec<String>,
    dry_run: bool,
    secret_timeout: Duration,
}

/// How long a command that writes a secret may run before it is killed.
pub const SECRET_TIMEOUT: Duration = Duration::from_secs(30);

impl RealExecutor {
    /// An executor that looks bare program names up in `path` (colon-separated).
    #[must_use]
    pub fn new(path: &str) -> Self {
        Self {
            path: path.to_owned(),
            scripts: Vec::new(),
            dry_run: false,
            secret_timeout: SECRET_TIMEOUT,
        }
    }

    /// Sets how long [`Executor::run_secret`] waits before it kills the command.
    #[must_use]
    pub fn with_secret_timeout(mut self, timeout: Duration) -> Self {
        self.secret_timeout = timeout;
        self
    }

    /// Lets the executor run the program at exactly the full path a
    /// [`CheckedScript`] holds. A path that is not registered here, and not a bare name on the
    /// allow-list, is refused, whatever its file name.
    #[must_use]
    pub fn trusting_script(mut self, script: &CheckedScript) -> Self {
        self.scripts.push(script.path.clone());
        self
    }

    /// A defence in depth for a dry run: the executor then refuses any
    /// command marked as changing the host, whatever the runner decided.
    #[must_use]
    pub fn in_dry_run(mut self) -> Self {
        self.dry_run = true;
        self
    }

    fn resolve(&self, program: &str) -> Option<PathBuf> {
        if program.contains('/') {
            return Some(PathBuf::from(program));
        }
        self.path
            .split(':')
            .map(|dir| Path::new(dir).join(program))
            .find(|candidate| candidate.is_file())
    }
}

impl Default for RealExecutor {
    fn default() -> Self {
        Self::new(DEFAULT_PATH)
    }
}

impl RealExecutor {
    /// The checks every command passes before it is spawned, and the process
    /// ready to run.
    fn prepare(&self, cmd: &Command) -> io::Result<std::process::Command> {
        let permitted = if cmd.program.contains('/') {
            self.scripts.contains(&cmd.program)
        } else {
            ALLOWED_PROGRAMS.contains(&cmd.program.as_str())
        };
        if !permitted {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to run {}: this flow runs only {} and the one checked stratum-instance script",
                    cmd.program,
                    ALLOWED_PROGRAMS.join(", ")
                ),
            ));
        }
        if self.dry_run && cmd.mutates {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to run {} in a dry run: it changes the host",
                    cmd.display()
                ),
            ));
        }
        let program = self.resolve(&cmd.program).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} was not found on {}", cmd.program, self.path),
            )
        })?;
        let mut process = std::process::Command::new(program);
        process
            .args(&cmd.args)
            .env_clear()
            .env("PATH", &self.path)
            .env("LC_ALL", "C")
            .envs(cmd.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null());
        Ok(process)
    }
}

/// How long a command is given to stop after being asked to, before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// Ends the child's whole process group and reaps the child: SIGTERM to the
/// group and the child first, about two seconds for them to stop, then SIGKILL.
///
/// The request comes first because the command may be a wrapper (`runuser`)
/// that starts its own session, so a kill of the group alone can miss what it
/// started (`docker compose cp`); the wrapper passes SIGTERM on to its child.
fn kill_group(child: &mut std::process::Child) {
    use rustix::process::{kill_process, kill_process_group, Pid, Signal};
    let pid = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    // The group's ID is the child's, because it was started with `process_group(0)`.
    if let Some(pid) = pid {
        let _ = kill_process_group(pid, Signal::TERM);
        let _ = kill_process(pid, Signal::TERM);
    }
    // The child is not reaped while it is waited for (`WNOWAIT`): once it is
    // reaped its process ID, which is the group's, could in principle be handed
    // to something else before the group is killed.
    let grace = Instant::now() + STOP_GRACE;
    while Instant::now() < grace {
        let exited = pid.is_some_and(|pid| {
            matches!(
                rustix::process::waitid(
                    rustix::process::WaitId::Pid(pid),
                    rustix::process::WaitIdOptions::EXITED
                        | rustix::process::WaitIdOptions::NOHANG
                        | rustix::process::WaitIdOptions::NOWAIT,
                ),
                Ok(Some(_))
            )
        });
        if exited {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Whatever is left in the group, and the child itself, is killed.
    if let Some(pid) = pid {
        let _ = kill_process_group(pid, Signal::KILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

impl Executor for RealExecutor {
    fn run(&mut self, cmd: &Command) -> io::Result<Outcome> {
        let output = self.prepare(cmd)?.output()?;
        Ok(Outcome {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    fn run_secret(&mut self, cmd: &Command) -> io::Result<SecretOutcome> {
        use std::io::Read as _;
        let deadline = Instant::now() + self.secret_timeout;
        // Its own process group, so a deadline can end the command and whatever it
        // started (`docker compose cp` under the wrapper), and so the pipe closes.
        let mut child = self
            .prepare(cmd)?
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        let mut pipe = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no standard output pipe"))?;
        // The read happens on its own thread so that a command that never writes,
        // or never closes its output, cannot hold the flow (and the state lock it
        // runs under) for ever. The buffer is sized once, so growing never leaves
        // an unzeroised copy behind, and it is overwritten when it is dropped
        // wherever that happens, including after a timeout.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // The archive of a 65-byte file is a few KiB; anything larger is not it.
            let mut out = Zeroizing::new(Vec::with_capacity(64 * 1024 + 1));
            let read = (&mut pipe).take(64 * 1024 + 1).read_to_end(&mut out);
            drop(pipe);
            // A send to a flow that gave up fails and drops the buffer, zeroised.
            let _ = tx.send((read, out));
        });
        let timed_out = || {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "the command did not finish in time",
            )
        };
        let Ok((read, mut out)) =
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        else {
            kill_group(&mut child);
            return Err(timed_out());
        };
        // The output is complete; the process may still be running.
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                kill_group(&mut child);
                return Err(timed_out());
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        read?;
        if out.len() > 64 * 1024 {
            out.clear();
            return Err(io::Error::other("the command wrote more than 64 KiB"));
        }
        Ok(SecretOutcome {
            code: status.code().unwrap_or(-1),
            stdout: out,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_quotes_what_needs_quoting_and_shows_the_environment() {
        let cmd = Command::changing("useradd", &["-s", "/usr/sbin/nologin", "a b", "it's"])
            .with_env("K", "v w");
        assert_eq!(
            cmd.display(),
            "env K='v w' useradd -s /usr/sbin/nologin 'a b' 'it'\\''s'"
        );
    }

    #[test]
    fn the_real_executor_refuses_a_program_off_the_list_before_spawning() {
        let mut exec = RealExecutor::default();
        for program in [
            "nft",
            "ufw",
            "firewall-cmd",
            "cloudflared",
            "/usr/bin/nft",
            "sh",
            "stratum-instance",
            "/home/alice/x/deploy/host/stratum-instance",
        ] {
            let err = exec.run(&Command::changing(program, &[])).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{program}");
        }
    }

    #[test]
    fn a_script_runs_only_by_the_full_path_that_was_registered() {
        let mut exec = RealExecutor::default().trusting_script(&CheckedScript::new(
            "/opt/r/deploy/host/stratum-instance".into(),
        ));
        let other = exec
            .run(&Command::reading(
                "/home/alice/deploy/host/stratum-instance",
                &["check"],
            ))
            .unwrap_err();
        assert_eq!(other.kind(), io::ErrorKind::PermissionDenied);
        // The registered path passes the allow-list and fails only because it is absent here.
        let own = exec
            .run(&Command::reading(
                "/opt/r/deploy/host/stratum-instance",
                &["check"],
            ))
            .unwrap_err();
        assert_ne!(own.kind(), io::ErrorKind::PermissionDenied);
    }

    /// Writes an executable script into `dir` and returns an executor that
    /// trusts it, as the runner would trust the one checked script.
    fn executor_for(dir: &Path, body: &str, timeout: Duration) -> (RealExecutor, Command) {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("stratum-instance");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let text = path.to_str().unwrap().to_owned();
        (
            // The test's own search path, so `sleep` and `head` are found on any host.
            RealExecutor::new(&std::env::var("PATH").unwrap())
                .trusting_script(&CheckedScript::new(text.clone()))
                .with_secret_timeout(timeout),
            Command::reading(&text, &["x"]),
        )
    }

    /// `run_secret`, trying again when the freshly written script is "text file
    /// busy": another test's fork can hold its write descriptor for a moment.
    fn run_secret_patiently(exec: &mut RealExecutor, cmd: &Command) -> io::Result<SecretOutcome> {
        for _ in 0..20 {
            match exec.run_secret(cmd) {
                Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                other => return other,
            }
        }
        exec.run_secret(cmd)
    }

    #[test]
    fn a_secret_command_that_never_finishes_is_killed_at_the_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let (mut exec, cmd) = executor_for(dir.path(), "sleep 30", Duration::from_millis(300));
        let started = Instant::now();
        let err = run_secret_patiently(&mut exec, &cmd).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// Whether a process is still running (a zombie nobody has reaped is not).
    fn running(pid: i32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|t| {
                t.rsplit_once(") ")
                    .map(|(_, rest)| rest.starts_with(['R', 'S', 'D']))
            })
            .unwrap_or(false)
    }

    #[test]
    fn a_deadline_ends_the_commands_whole_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("grandchild.pid");
        let (mut exec, cmd) = executor_for(
            dir.path(),
            &format!("sleep 60 &\necho $! > {}\nwait", pidfile.display()),
            Duration::from_millis(800),
        );
        let err = run_secret_patiently(&mut exec, &cmd).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while running(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!running(pid), "the grandchild was left running");
    }

    #[test]
    fn a_deadline_asks_the_group_to_stop_before_it_kills_it() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("asked");
        let (mut exec, cmd) = executor_for(
            dir.path(),
            &format!(
                "trap 'echo term > {}; exit 0' TERM\nsleep 60 &\nwait",
                marker.display()
            ),
            Duration::from_millis(800),
        );
        let err = run_secret_patiently(&mut exec, &cmd).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(marker.exists(), "SIGTERM did not come first");
    }

    #[test]
    fn a_command_that_ignores_the_request_is_killed_after_the_grace_period() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let (mut exec, cmd) = executor_for(
            dir.path(),
            &format!(
                "trap '' TERM\necho $$ > {}\nwhile true; do sleep 1; done",
                pidfile.display()
            ),
            Duration::from_millis(800),
        );
        let started = Instant::now();
        let err = run_secret_patiently(&mut exec, &cmd).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        // The deadline, then about two seconds of grace, then the kill.
        assert!(
            started.elapsed() >= Duration::from_millis(2500),
            "{:?}",
            started.elapsed()
        );
        assert!(started.elapsed() < Duration::from_secs(10));
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while running(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!running(pid), "the command was left running");
    }

    #[test]
    fn a_secret_command_that_closes_its_output_but_keeps_running_is_killed_too() {
        let dir = tempfile::tempdir().unwrap();
        let (mut exec, cmd) = executor_for(
            dir.path(),
            "echo secret; exec 1>&-; sleep 30",
            Duration::from_millis(500),
        );
        let err = run_secret_patiently(&mut exec, &cmd).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_secret_command_returns_its_output_and_code_and_drops_its_error_output() {
        let dir = tempfile::tempdir().unwrap();
        let (mut exec, cmd) = executor_for(
            dir.path(),
            "printf 'abc'; echo 'to-stderr' >&2; exit 3",
            SECRET_TIMEOUT,
        );
        let out = run_secret_patiently(&mut exec, &cmd).unwrap();
        assert_eq!(out.code, 3);
        assert_eq!(&out.stdout[..], b"abc");
        assert!(!format!("{out:?}").contains("abc"));
    }

    #[test]
    fn a_secret_command_that_writes_more_than_64_kib_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let (mut exec, cmd) = executor_for(dir.path(), "head -c 70000 /dev/zero", SECRET_TIMEOUT);
        let err = run_secret_patiently(&mut exec, &cmd).unwrap_err();
        assert!(err.to_string().contains("64 KiB"), "{err}");
    }

    #[test]
    fn a_dry_run_executor_refuses_every_command_that_changes_the_host() {
        let mut exec = RealExecutor::default().in_dry_run();
        for program in ["useradd", "curl", "mv", "rm", "mkdir"] {
            let err = exec.run(&Command::changing(program, &["x"])).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{program}");
            assert!(err.to_string().contains("dry run"), "{err}");
        }
    }
}
