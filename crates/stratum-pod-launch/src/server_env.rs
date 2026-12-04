//! The pod server's settings and the environment built from them.

use std::fmt;
use std::net::IpAddr;
use std::path::Path;

use zeroize::Zeroizing;

use crate::control::ControlFiles;
use crate::error::SettingError;

/// The names of the variables the pod server is started with, in the order
/// they are set. No other variable reaches it.
pub const SERVER_ENV_NAMES: [&str; 8] = [
    "JSS_HOST",
    "JSS_PORT",
    "JSS_ROOT",
    "JSS_BASE_URL",
    "JSS_PUBLIC_BASE_URL",
    "SOLID_ADMIN_KEY",
    "SOLID_ALLOWED_ORIGINS",
    "RUST_LOG",
];

/// The pod server's log level, passed to it as `RUST_LOG`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, clap::ValueEnum)]
#[expect(
    clippy::exhaustive_enums,
    reason = "the five tracing levels are a closed set"
)]
pub enum LogLevel {
    /// Errors only.
    Error,
    /// Warnings and errors.
    Warn,
    /// The pod server's default.
    #[default]
    Info,
    /// Debugging detail.
    Debug,
    /// Everything.
    Trace,
}

impl LogLevel {
    /// The level as `RUST_LOG` spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The launcher's own settings for the pod server, validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSettings {
    host: IpAddr,
    port: u16,
    pod_root: String,
    log_level: LogLevel,
}

impl ServerSettings {
    /// Validates the listening address, the pod data root and the log level.
    ///
    /// # Errors
    ///
    /// Returns [`SettingError::PortZero`] for port 0,
    /// [`SettingError::PodRootNotAbsolute`] for a relative `pod_root` and
    /// [`SettingError::PodRootNotUtf8`] for one that is not UTF-8.
    pub fn new(
        host: IpAddr,
        port: u16,
        pod_root: &Path,
        log_level: LogLevel,
    ) -> Result<Self, SettingError> {
        if port == 0 {
            return Err(SettingError::PortZero);
        }
        if !pod_root.is_absolute() {
            return Err(SettingError::PodRootNotAbsolute);
        }
        let pod_root = pod_root
            .to_str()
            .ok_or(SettingError::PodRootNotUtf8)?
            .to_owned();
        Ok(Self {
            host,
            port,
            pod_root,
            log_level,
        })
    }

    /// The address the pod server listens on.
    pub fn host(&self) -> IpAddr {
        self.host
    }

    /// The port the pod server listens on.
    pub fn port(&self) -> u16 {
        self.port
    }
}

/// The complete environment of the pod server: the eight variables named in
/// [`SERVER_ENV_NAMES`], in that order, and nothing else.
///
/// `Debug` shows every value except `SOLID_ADMIN_KEY`, which it redacts.
/// Values are wiped from memory when this is dropped.
///
/// # Examples
///
/// ```
/// use std::net::{IpAddr, Ipv4Addr};
/// use std::path::Path;
///
/// use stratum_pod_launch::{LogLevel, ServerEnv, ServerSettings, SERVER_ENV_NAMES};
///
/// let settings = ServerSettings::new(
///     IpAddr::V4(Ipv4Addr::UNSPECIFIED),
///     3000,
///     Path::new("/data"),
///     LogLevel::Info,
/// )?;
/// let origin = stratum_pod_launch::CanonicalOrigin::parse("https://pod.example")?;
/// let key = stratum_pod_launch::AdminKey::from_file_contents("0f".repeat(32).as_bytes())?;
/// let env = ServerEnv::new(&settings, &origin, &key);
/// let names: Vec<&str> = env.iter().map(|(name, _)| name).collect();
/// assert_eq!(names, SERVER_ENV_NAMES);
/// assert!(!format!("{env:?}").contains(&"0f".repeat(32)));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct ServerEnv {
    vars: Vec<(&'static str, Zeroizing<String>)>,
}

impl ServerEnv {
    /// Builds the environment from the launcher's settings and the two
    /// control file values.
    pub fn new(
        settings: &ServerSettings,
        origin: &crate::CanonicalOrigin,
        admin_key: &crate::AdminKey,
    ) -> Self {
        let values = [
            settings.host.to_string(),
            settings.port.to_string(),
            settings.pod_root.clone(),
            origin.as_str().to_owned(),
            origin.as_str().to_owned(),
            admin_key.expose().to_owned(),
            origin.as_str().to_owned(),
            settings.log_level.as_str().to_owned(),
        ];
        let vars = SERVER_ENV_NAMES
            .into_iter()
            .zip(values)
            .map(|(name, value)| (name, Zeroizing::new(value)))
            .collect();
        Self { vars }
    }

    /// Builds the environment from the settings and the files read from the
    /// control directory.
    pub fn from_control_files(settings: &ServerSettings, files: &ControlFiles) -> Self {
        Self::new(settings, files.origin(), files.admin_key())
    }

    /// The variables as name and value pairs, in [`SERVER_ENV_NAMES`] order.
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &str)> + '_ {
        self.vars
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
    }
}

impl fmt::Debug for ServerEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut map = f.debug_map();
        for (name, value) in self.iter() {
            if name == "SOLID_ADMIN_KEY" {
                map.entry(&name, &"<redacted>");
            } else {
                map.entry(&name, &value);
            }
        }
        map.finish()
    }
}
