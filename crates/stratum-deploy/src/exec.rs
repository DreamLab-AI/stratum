//! Running commands. A command is a program and an argument vector, never a
//! shell string, so no operator input is ever interpolated into a shell. The
//! flow talks to the host only through an [`Executor`], which tests replace
//! with a recording fake.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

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

/// Runs commands. A failure to start is an `Err`; a command that ran and
/// failed is an [`Outcome`] with a non-zero code.
pub trait Executor {
    /// Runs `cmd` and waits for it.
    ///
    /// # Errors
    /// When the command could not be started, or was refused.
    fn run(&mut self, cmd: &Command) -> io::Result<Outcome>;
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
}

impl RealExecutor {
    /// An executor that looks bare program names up in `path` (colon-separated).
    #[must_use]
    pub fn new(path: &str) -> Self {
        Self {
            path: path.to_owned(),
            scripts: Vec::new(),
            dry_run: false,
        }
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

impl Executor for RealExecutor {
    fn run(&mut self, cmd: &Command) -> io::Result<Outcome> {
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
        let output = process.output()?;
        Ok(Outcome {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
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
