//! The `known-nodes` record of node DIDs (TU11).
//!
//! `~/.config/stratum/known-nodes` (or under `XDG_CONFIG_HOME`) holds one
//! `<key> <DID>` pair per line, where the key is the SSH destination or, for
//! a node reached without `--ssh`, its URL. The first sighting of a key is
//! never recorded without the operator's yes ([`pin_known_node`]); an entry
//! that exists is never overwritten, and a different DID is a refusal.
//!
//! The directory must be a real directory owned by the operator and not
//! writable by group or other, and the file is mode 0600, so no other user
//! can delete or swap the record and cause a silent re-pin.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};

use rustix::fs::{Mode, OFlags};
use stratum_node_core::DidNostr;

use super::PinSource;
use crate::error::CliError;
use crate::private_file::{self, ModePolicy, PrivateFileError};

/// Maximum size of the `known-nodes` file (64 KiB).
const MAX_KNOWN_NODES_BYTES: usize = 64 * 1024;

/// Known-nodes file path (`~/.config/stratum/known-nodes`).
pub(super) fn known_nodes_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() && Path::new(&xdg).is_absolute() {
            return Some(PathBuf::from(xdg).join("stratum").join("known-nodes"));
        }
    }
    let home = std::env::var("HOME").ok()?;
    if home.is_empty() || !Path::new(&home).is_absolute() {
        return None;
    }
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("stratum")
            .join("known-nodes"),
    )
}

/// Opens or creates the `known-nodes` parent directory with mode `0700`,
/// checking that it is a real directory owned by the current user (or root)
/// that group and other cannot write to.
fn ensure_private_known_nodes_dir(parent: &Path) -> Result<(), CliError> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .map_err(|e| CliError::Local(format!("cannot create known-nodes dir: {e}")))?;
    let meta = fs::symlink_metadata(parent)
        .map_err(|e| CliError::Local(format!("cannot stat known-nodes dir: {e}")))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(CliError::Refused(
            "known-nodes parent directory is a symlink or not a directory".to_owned(),
        ));
    }
    let euid = rustix::process::geteuid();
    if !euid.is_root() && meta.uid() != euid.as_raw() {
        return Err(CliError::Refused(format!(
            "known-nodes directory {} is owned by uid {}, not the current user",
            parent.display(),
            meta.uid()
        )));
    }
    let perm = meta.mode() & 0o7777;
    if perm & 0o022 != 0 {
        return Err(CliError::Refused(format!(
            "known-nodes directory {} has mode {perm:04o}, writable by group or other; \
             another user could delete or replace the record. Run chmod go-w on it",
            parent.display()
        )));
    }
    Ok(())
}

/// Reads the file, mapping every refusal of the private-file reader to a
/// message. `None` when it does not exist yet.
fn read_existing(path: &Path) -> Result<Option<String>, CliError> {
    match private_file::read(path, MAX_KNOWN_NODES_BYTES, ModePolicy::OwnerOnly) {
        Ok(bytes) => String::from_utf8(bytes.to_vec())
            .map(Some)
            .map_err(|_| CliError::Refused("known-nodes file is not valid UTF-8".to_owned())),
        Err(PrivateFileError::Io(e)) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(PrivateFileError::Symlink | PrivateFileError::NotRegularFile) => Err(
            CliError::Refused("known-nodes file is a symlink or not a regular file".to_owned()),
        ),
        Err(PrivateFileError::TooPermissive { mode }) => Err(CliError::Refused(format!(
            "known-nodes file has mode {mode:04o}; tighten to 0600"
        ))),
        Err(PrivateFileError::WrongOwner { uid }) => Err(CliError::Refused(format!(
            "known-nodes file is owned by uid {uid}, not the current user"
        ))),
        Err(PrivateFileError::TooLarge { limit }) => Err(CliError::Refused(format!(
            "known-nodes file exceeds {limit} bytes"
        ))),
        Err(PrivateFileError::Io(e)) => {
            Err(CliError::Local(format!("cannot read known-nodes: {e}")))
        }
        Err(PrivateFileError::AlreadyExists) => Err(CliError::Local(
            "unexpected file-exists error reading known-nodes".to_owned(),
        )),
    }
}

/// The DID recorded for `key` in `text`, if any.
fn find_entry(text: &str, key: &str) -> Result<Option<DidNostr>, CliError> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let (Some(entry_key), Some(did_str), None) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(CliError::Refused(
                "known-nodes file contains a malformed line".to_owned(),
            ));
        };
        if entry_key == key {
            let recorded = did_str.parse().map_err(|_| {
                CliError::Refused(format!("known-nodes entry for {key} is malformed"))
            })?;
            return Ok(Some(recorded));
        }
    }
    Ok(None)
}

/// The refusal for a node that reports a DID other than the recorded one.
fn mismatch(key: &str, recorded: DidNostr, observed: DidNostr) -> CliError {
    CliError::Refused(format!(
        "node DID mismatch for {key}: known-nodes records {recorded}, node reported {observed} \
         (label check; SSH host key is the trust anchor)"
    ))
}

/// Takes the exclusive advisory lock, reads the file and runs `body` with the
/// parent directory and the text. The lock is released when this returns.
fn locked<T>(
    path: &Path,
    body: impl FnOnce(&Path, Option<String>) -> Result<T, CliError>,
) -> Result<T, CliError> {
    let parent = path
        .parent()
        .ok_or_else(|| CliError::Local("known-nodes path has no parent directory".to_owned()))?;
    ensure_private_known_nodes_dir(parent)?;
    let lock_fd = rustix::fs::open(
        parent.join(".known-nodes.lock"),
        OFlags::WRONLY | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .map_err(|errno| {
        CliError::Local(format!(
            "cannot open known-nodes lock: {}",
            io::Error::from(errno)
        ))
    })?;
    let lock_file = File::from(lock_fd);
    lock_file
        .lock()
        .map_err(|e| CliError::Local(format!("cannot lock known-nodes: {e}")))?;
    let existing = read_existing(path)?;
    let result = body(parent, existing);
    drop(lock_file);
    result
}

/// Checks `observed` against the record for `key`, and on a first sighting
/// asks `confirm`, then records it (TU11).
///
/// * Recorded and equal: [`PinSource::KnownNodes`].
/// * Recorded and different: a refusal naming both DIDs; the record is kept.
/// * Not recorded: `confirm` is asked, with no lock held while a person
///   answers. A `false` answer is a refusal and writes nothing. A `true`
///   answer takes the lock again, re-reads the file, and appends only if no
///   entry for `key` appeared meanwhile; one that did is compared, never
///   overwritten.
pub(super) fn pin_known_node(
    path: &Path,
    key: &str,
    observed: DidNostr,
    confirm: impl FnOnce() -> Result<bool, CliError>,
) -> Result<PinSource, CliError> {
    let recorded = locked(path, |_, text| match text {
        Some(text) => find_entry(&text, key),
        None => Ok(None),
    })?;
    if let Some(recorded) = recorded {
        return if recorded == observed {
            Ok(PinSource::KnownNodes)
        } else {
            Err(mismatch(key, recorded, observed))
        };
    }
    if !confirm()? {
        return Err(CliError::Refused(format!(
            "node {observed} at {key} was not confirmed; nothing was recorded and no signed \
             request was sent. Check the DID with the node's operator, then run again and \
             answer yes, or pass --expect-node <DID>"
        )));
    }
    locked(path, |parent, text| {
        let mut updated = text.unwrap_or_default();
        if let Some(recorded) = find_entry(&updated, key)? {
            return if recorded == observed {
                Ok(PinSource::KnownNodes)
            } else {
                Err(mismatch(key, recorded, observed))
            };
        }
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        let _ = std::fmt::Write::write_fmt(&mut updated, format_args!("{key} {observed}\n"));
        if updated.len() > MAX_KNOWN_NODES_BYTES {
            return Err(CliError::Refused(format!(
                "known-nodes file would exceed {MAX_KNOWN_NODES_BYTES} bytes"
            )));
        }
        write_known_nodes_atomic(parent, path, updated.as_bytes())?;
        Ok(PinSource::Confirmed)
    })
}

/// Writes `bytes` to `path` atomically via an `O_CREAT | O_EXCL | O_NOFOLLOW`
/// temp file in `parent`, `sync_all`, `rename`, and directory sync.
fn write_known_nodes_atomic(parent: &Path, path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    let tmp_path = parent.join(format!(".known-nodes.tmp.{}", std::process::id()));
    let _ = fs::remove_file(&tmp_path);
    let tmp_fd = rustix::fs::open(
        &tmp_path,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .map_err(|errno| {
        CliError::Local(format!(
            "cannot create known-nodes temp file: {}",
            io::Error::from(errno)
        ))
    })?;
    let mut tmp_file = File::from(tmp_fd);
    let write_res = tmp_file.write_all(bytes).and_then(|()| tmp_file.sync_all());
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(CliError::Local(format!("cannot write known-nodes: {e}")));
    }
    drop(tmp_file);
    fs::rename(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        CliError::Local(format!("cannot replace known-nodes: {e}"))
    })?;
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}
