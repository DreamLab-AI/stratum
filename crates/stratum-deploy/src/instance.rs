//! The instance file, `<instance dir>/<name>.env`: the one place a node's
//! users, ports and directories are named. The flow reads the keys it needs
//! and validates each; `stratum-instance check` does the full cross-instance
//! validation, and the flow runs it before anything else.

use std::path::{Path, PathBuf};

use crate::error::DeployError;
use crate::facts::{Facts, MountSuid};
use crate::names::{valid_account, valid_instance, valid_path};

/// What the flow needs from an instance file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    /// The instance name (the file name without `.env`).
    pub name: String,
    /// The directory holding the instance files.
    pub dir: PathBuf,
    /// The node daemon account.
    pub node_user: String,
    /// The tenant daemon account.
    pub tenant_user: String,
    /// The loopback admin port.
    pub node_port: u16,
    /// The loopback gate port.
    pub gate_port: u16,
    /// The host-preparation state directory.
    pub state_dir: PathBuf,
    /// The unpacked release holding `deploy/`.
    pub release_dir: PathBuf,
    /// The home `prepare` gives the tenant account when it creates it
    /// (`STRATUM_TENANT_HOME`); `None` when the file does not set it.
    pub tenant_home: Option<PathBuf>,
    /// The extra node-project Compose files (`STRATUM_NODE_OVERRIDES`,
    /// colon-separated in the file), in order; empty when the key is absent
    /// or empty. The pods-only profile is one of them.
    pub node_overrides: Vec<String>,
}

/// Refuses a key set twice, as `stratum-instance` does: which line wins is
/// otherwise a question the flow and the script could answer differently.
fn reject_duplicate_keys(text: &str, file: &Path) -> Result<(), DeployError> {
    let mut seen: Vec<&str> = Vec::new();
    for key in text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .filter_map(|l| l.split_once('=').map(|(k, _)| k))
    {
        if seen.contains(&key) {
            return Err(DeployError::failed(format!(
                "the instance file {} sets {key} twice; keep one line, as stratum-instance requires",
                file.display()
            )));
        }
        seen.push(key);
    }
    Ok(())
}

/// Refuses an instance file on a `nosuid` mount, or on one whose flags cannot
/// be read: the owner and mode reported there cannot be believed.
fn refuse_unsafe_mount(facts: &dyn Facts, file: &Path) -> Result<(), DeployError> {
    match facts.mount_suid(file) {
        MountSuid::Suid => Ok(()),
        MountSuid::NoSuid => Err(DeployError::refused(format!(
            "the instance file {} is on a file system mounted nosuid (removable media and FUSE mounts are), where the owner and mode the system reports cannot be believed. Nothing was read or run. Keep instance files on the host's own root-owned file system",
            file.display()
        ))),
        MountSuid::Unknown => Err(DeployError::refused(format!(
            "cannot tell how the file system holding the instance file {} is mounted, so its owner and mode cannot be believed. Nothing was read or run. Check that the path exists and can be read",
            file.display()
        ))),
    }
}

impl Instance {
    /// Reads and validates the instance file.
    ///
    /// # Errors
    /// When the name is invalid, the file cannot be read, a line is not
    /// `KEY=VALUE`, or a needed key is missing or invalid.
    pub fn load(facts: &dyn Facts, dir: &Path, name: &str) -> Result<Self, DeployError> {
        if !valid_instance(name) {
            return Err(DeployError::refused("the instance name must be lower-case letters, digits and `-`, up to 32, starting with a letter or digit"));
        }
        let dir_text = dir.to_string_lossy();
        if !valid_path(&dir_text) {
            return Err(DeployError::refused(
                "the instance directory must be an absolute path of plain characters",
            ));
        }
        let file = dir.join(format!("{name}.env"));
        if let Some(why) = facts.untrusted_component(&file) {
            return Err(DeployError::refused(format!(
                "the instance file decides which program root runs, so it must be safe from everyone else: {why}. Nothing was read or run. Make the file and every directory above it root-owned and closed to others, for example: sudo chown root:root {dir} {file}; sudo chmod go-w {dir} {file}; and if a part is a link, replace it with the real file or directory",
                dir = dir.display(),
                file = file.display()
            )));
        }
        refuse_unsafe_mount(facts, &file)?;
        let text = facts
            .read_trusted(&file)
            .map_err(|err| DeployError::failed(format!("cannot read the instance file {}: {err}. Copy deploy/examples/instance.env.example there and edit it", file.display())))?;
        reject_duplicate_keys(&text, &file)?;
        let get = |key: &str| -> Option<&str> {
            text.lines()
                .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
                .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        };
        if let Some(bad) = text.lines().position(|l| {
            !l.trim().is_empty() && !l.trim_start().starts_with('#') && !l.contains('=')
        }) {
            return Err(DeployError::failed(format!(
                "the instance file {} is not KEY=VALUE at line {}",
                file.display(),
                bad + 1
            )));
        }
        let need = |key: &str| {
            get(key).ok_or_else(|| DeployError::failed(format!("the instance file has no {key}")))
        };
        let account = |key: &str| {
            let v = need(key)?;
            if valid_account(v) {
                Ok(v.to_owned())
            } else {
                Err(DeployError::failed(format!(
                    "{key} is not a valid account name"
                )))
            }
        };
        let path = |key: &str| {
            let v = need(key)?;
            if valid_path(v) {
                Ok(PathBuf::from(v))
            } else {
                Err(DeployError::failed(format!(
                    "{key} is not an absolute canonical path"
                )))
            }
        };
        let port = |key: &str| {
            need(key)?
                .parse::<u16>()
                .ok()
                .filter(|p| *p >= 1024)
                .ok_or_else(|| {
                    DeployError::failed(format!("{key} is not a port from 1024 to 65535"))
                })
        };
        let instance = Self {
            name: name.to_owned(),
            dir: dir.to_owned(),
            node_user: account("STRATUM_NODE_USER")?,
            tenant_user: account("STRATUM_TENANT_USER")?,
            node_port: port("STRATUM_NODE_PORT")?,
            gate_port: port("STRATUM_GATE_PORT")?,
            state_dir: path("STRATUM_STATE_DIR")?,
            release_dir: path("STRATUM_RELEASE_DIR")?,
            tenant_home: match get("STRATUM_TENANT_HOME") {
                None => None,
                Some(_) => Some(path("STRATUM_TENANT_HOME")?),
            },
            node_overrides: get("STRATUM_NODE_OVERRIDES")
                .unwrap_or("")
                .split(':')
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect(),
        };
        if need("STRATUM_INSTANCE")? != name {
            return Err(DeployError::failed(
                "STRATUM_INSTANCE in the file is not the file's name",
            ));
        }
        if instance.node_port == instance.gate_port {
            return Err(DeployError::failed(
                "the node port and the gate port are the same",
            ));
        }
        Ok(instance)
    }

    /// The path of `stratum-instance` in the release.
    #[must_use]
    pub fn wrapper(&self) -> String {
        format!(
            "{}/deploy/host/stratum-instance",
            self.release_dir.display()
        )
    }
}
