//! Entrypoint of the Stratum pod container.
//!
//! `stratum-pod-launch` waits for the control directory to hold the node's
//! canonical origin and the pod admin key, then replaces itself (Unix
//! `exec`) with `solid-pod-rs-server`. The pod server is started with no
//! arguments and with an environment built from nothing: exactly the eight
//! variables in [`SERVER_ENV_NAMES`]. Nothing from the launcher's own
//! environment or command line reaches it, so the two settings that would
//! open registration (`JSS_OPEN_REGISTRATION`, `JSS_INVITE_ONLY=false`), a
//! configuration file (`JSS_CONFIG`) or a stray admin key cannot be
//! inherited. Closed registration is therefore a property of how the server
//! is started, not of a setting someone could change.
//!
//! **Platform:** Unix only.
//!
//! # Control files
//!
//! - [`CANONICAL_ORIGIN_FILE`] holds one origin and a newline; see
//!   [`CanonicalOrigin`] for the exact rules.
//! - [`ADMIN_KEY_FILE`] holds 64 lowercase hex characters and an optional
//!   newline, in a file closed to group and other; see [`AdminKey`].
//!
//! Both must be regular files, not symbolic links. A file that is absent is
//! waited for, checking every [`POLL_INTERVAL`]; a file that is empty is
//! retried for [`EMPTY_FILE_GRACE`]; any other fault is a refusal.
//!
//! # The server's environment
//!
//! | Variable | Value |
//! |---|---|
//! | `JSS_HOST` | `--listen-host` |
//! | `JSS_PORT` | `--listen-port` |
//! | `JSS_ROOT` | `--pod-root` |
//! | `JSS_BASE_URL` | the canonical origin |
//! | `JSS_PUBLIC_BASE_URL` | the canonical origin |
//! | `SOLID_ADMIN_KEY` | the admin key |
//! | `SOLID_ALLOWED_ORIGINS` | the canonical origin |
//! | `RUST_LOG` | `--log-level` |
//!
//! Not even `PATH` or `HOME` is passed, which is why `--server` must be an
//! absolute path.
//!
//! # Secrecy
//!
//! The admin key is held in [`AdminKey`], whose `Debug` is redacted and whose
//! memory is wiped on drop. No error message carries either file's contents.
//!
//! # Examples
//!
//! The logic runs without spawning anything; only [`run`] executes.
//!
//! ```
//! use stratum_pod_launch::{AdminKey, CanonicalOrigin};
//!
//! let origin = CanonicalOrigin::from_file_contents(b"https://pod.example\n")?;
//! let key = AdminKey::from_file_contents("7e".repeat(32).as_bytes())?;
//! assert_eq!(origin.as_str(), "https://pod.example");
//! assert_eq!(format!("{key:?}"), "AdminKey(<redacted>)");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![cfg(unix)]

mod admin_key;
mod control;
mod error;
mod origin;
mod server_env;

use std::convert::Infallible;
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use clap::Parser;

pub use crate::admin_key::{AdminKey, AdminKeyError, ADMIN_KEY_HEX_LEN};
pub use crate::control::{
    wait_for_control_files, ControlFiles, ControlStatus, ControlWatcher, ADMIN_KEY_FILE,
    CANONICAL_ORIGIN_FILE, EMPTY_FILE_GRACE, POLL_INTERVAL,
};
pub use crate::error::{
    FileRefusal, LaunchError, SettingError, EXIT_EXEC_FAILED, EXIT_REFUSED, EXIT_TIMED_OUT,
    EXIT_USAGE,
};
pub use crate::origin::{CanonicalOrigin, OriginError};
pub use crate::server_env::{LogLevel, ServerEnv, ServerSettings, SERVER_ENV_NAMES};

/// The pod server executable used when `--server` is not given.
pub const DEFAULT_SERVER: &str = "/usr/local/bin/solid-pod-rs-server";

/// The launcher's command line. Every setting is a flag; nothing is read
/// from the environment, and any argument not listed here is refused.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "stratum-pod-launch",
    version,
    about = "Wait for the Stratum control files, then exec the pod server under a fixed environment"
)]
pub struct Args {
    /// Directory holding `canonical-origin` and `admin-key`.
    #[arg(long, value_name = "DIR")]
    control_dir: PathBuf,
    /// Absolute path of the pod data root, passed as `JSS_ROOT`.
    #[arg(long, value_name = "DIR")]
    pod_root: PathBuf,
    /// Address the pod server listens on.
    #[arg(long, value_name = "IP", default_value_t = IpAddr::V4(Ipv4Addr::UNSPECIFIED))]
    listen_host: IpAddr,
    /// Port the pod server listens on.
    #[arg(long, value_name = "PORT", default_value_t = 3000)]
    listen_port: u16,
    /// Absolute path of the pod server executable.
    #[arg(long, value_name = "PATH", default_value = DEFAULT_SERVER)]
    server: PathBuf,
    /// Seconds to wait for the control files; 0 waits for ever.
    #[arg(long, value_name = "N", default_value_t = 0)]
    wait_secs: u64,
    /// The pod server's log level, passed as `RUST_LOG`.
    #[arg(long, value_name = "LEVEL", value_enum, default_value_t = LogLevel::Info)]
    log_level: LogLevel,
}

/// Validated launcher settings.
#[derive(Debug, Clone)]
pub struct Launch {
    control_dir: PathBuf,
    server: PathBuf,
    settings: ServerSettings,
    wait: Option<Duration>,
}

impl Args {
    /// Validates the command line.
    ///
    /// # Errors
    ///
    /// Returns [`LaunchError::Setting`] if `--server` or `--pod-root` is not
    /// absolute, `--pod-root` is not UTF-8, or `--listen-port` is 0.
    pub fn validate(self) -> Result<Launch, LaunchError> {
        if !self.server.is_absolute() {
            return Err(SettingError::ServerNotAbsolute.into());
        }
        let settings = ServerSettings::new(
            self.listen_host,
            self.listen_port,
            &self.pod_root,
            self.log_level,
        )?;
        Ok(Launch {
            control_dir: self.control_dir,
            server: self.server,
            settings,
            wait: (self.wait_secs > 0).then(|| Duration::from_secs(self.wait_secs)),
        })
    }
}

impl Launch {
    /// The control directory.
    pub fn control_dir(&self) -> &Path {
        &self.control_dir
    }

    /// The pod server executable.
    pub fn server(&self) -> &Path {
        &self.server
    }

    /// The settings passed to the pod server.
    pub fn settings(&self) -> &ServerSettings {
        &self.settings
    }

    /// How long to wait for the control files; `None` is for ever.
    pub fn wait(&self) -> Option<Duration> {
        self.wait
    }
}

/// Replaces the current process with `server`, with no arguments and exactly
/// the environment `env`.
///
/// On success this does not return. `argv[0]` is `server` itself, as a shell
/// would set it.
///
/// # Errors
///
/// Returns the error `execve` reported, for example a missing or
/// non-executable file.
pub fn exec_server(server: &Path, env: &ServerEnv) -> io::Error {
    Command::new(server).env_clear().envs(env.iter()).exec()
}

/// Validates `args`, waits for the control files, then becomes the pod
/// server. Progress lines go to `log`; the key is never written to it.
///
/// One line is written when the launcher starts waiting (only if a file is
/// not ready at the first look) and one when it proceeds.
///
/// # Errors
///
/// Returns a [`LaunchError`] when a setting is invalid, a control file is
/// refused or unreadable, the wait runs out, or the server cannot be
/// executed. It never returns on success.
pub fn run(args: Args, log: &mut dyn Write) -> Result<Infallible, LaunchError> {
    let launch = args.validate()?;
    let files = wait_for_control_files(&launch.control_dir, launch.wait, |missing| {
        let wait = launch.wait.map_or_else(
            || "for ever".to_owned(),
            |d| format!("up to {} s", d.as_secs()),
        );
        // A failed progress line must not stop the launch.
        let _ = writeln!(
            log,
            "stratum-pod-launch: waiting {wait} for {} in {}",
            missing.join(" and "),
            launch.control_dir.display()
        );
    })?;
    let env = ServerEnv::from_control_files(&launch.settings, &files);
    let _ = writeln!(
        log,
        "stratum-pod-launch: control files ready; starting {} on {}:{} for {}",
        launch.server.display(),
        launch.settings.host(),
        launch.settings.port(),
        files.origin()
    );
    drop(files);
    Err(LaunchError::Exec {
        source: exec_server(&launch.server, &env),
        server: launch.server,
    })
}
