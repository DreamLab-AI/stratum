//! `keymove`: the one-off move of a version 1 keystore from the `state`
//! volume into the `keys` volume as keystore version 2.

use std::fmt;
use std::path::Path;

use rustix::fs::{self as rfs, AtFlags, Mode, OFlags};
use rustix::io::Errno;
use stratum_node_core::DidNostr;

use crate::keys::{KeysDir, KeysError, MAX_RECORD_LEN};
use crate::keystore::{self, Created, KeystoreError, StateDir, KEYSTORE_FILE_NAME, TEMP_PREFIX};

/// What [`keymove`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeymoveOutcome {
    /// The key was copied into `keys`, checked byte for byte and removed
    /// from `state`.
    Moved {
        /// The node key moved.
        node: DidNostr,
    },
    /// Both copies existed and were byte-identical (an earlier run stopped
    /// after the copy); the source was removed.
    SourceRemoved {
        /// The node key.
        node: DidNostr,
    },
    /// `state` held no key and `keys` holds the node key: nothing to do.
    AlreadyMoved {
        /// The node key in `keys`.
        node: DidNostr,
    },
}

/// The result of a [`keymove`] run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeymoveReport {
    /// What happened to the key.
    pub outcome: KeymoveOutcome,
    /// How many leftover temporary secrets (`.node-key.tmp-*`) were removed
    /// from `state`.
    pub temporaries_removed: usize,
}

impl fmt::Display for KeymoveReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.outcome {
            KeymoveOutcome::Moved { node } => write!(f, "moved node key {node}")?,
            KeymoveOutcome::SourceRemoved { node } => {
                write!(f, "node key {node} was already copied; removed the source")?;
            }
            KeymoveOutcome::AlreadyMoved { node } => {
                write!(
                    f,
                    "node key {node} is already in the keys directory; nothing to do"
                )?;
            }
        }
        write!(
            f,
            "; removed {} leftover temporary secret(s) from the state directory",
            self.temporaries_removed
        )
    }
}

/// Moves the version 1 keystore in `state_dir` into `keys_dir` as keystore
/// version 2. Run it with the controller stopped.
///
/// In order:
///
/// 1. Both directories are opened and checked (a real directory owned by
///    this user with no group or other write permission).
/// 2. Leftover temporary secrets of the version 1 keystore
///    (`.node-key.tmp-*`) are removed from `state`, and `state` is synced.
/// 3. `keys` is scanned: its own leftover temporaries are removed, a marker
///    of an unknown version is refused, and a damaged entry refuses the run.
/// 4. The source is read with the version 1 rules; an unknown version is
///    refused.
/// 5. If `keys` holds a node key that is not the source's, or any
///    application key while it holds no node key, the run fails and
///    removes neither copy. If `keys` already holds the same key, its bytes
///    are compared with the source: identical, the source is removed;
///    different, the run fails and removes neither.
/// 6. Otherwise the key is created exclusively in `keys` under its public
///    key's name (temporary file, sync, hard link, directory sync), read
///    back and compared byte for byte, the marker is written, the source is
///    unlinked and both directories are synced.
///
/// Run again after success it changes nothing and reports
/// [`KeymoveOutcome::AlreadyMoved`]. Run after a crash at any step it
/// finishes the move.
///
/// # Errors
///
/// Returns [`KeymoveError::State`] when `state_dir` or its keystore fails a
/// check or has an unknown version, [`KeymoveError::Keys`] when `keys_dir`
/// does, [`KeymoveError::NoKeystore`] when neither holds a node key,
/// [`KeymoveError::Conflict`] when the copies differ (nothing removed), and
/// [`KeymoveError::KeysDamaged`] when `keys` holds an unusable entry.
pub fn keymove(state_dir: &Path, keys_dir: &Path) -> Result<KeymoveReport, KeymoveError> {
    let state = StateDir::open(state_dir).map_err(KeymoveError::State)?;
    let keys = KeysDir::open(keys_dir).map_err(KeymoveError::Keys)?;
    let temporaries_removed = remove_legacy_temporaries(&state).map_err(KeymoveError::State)?;
    let scan = keys.scan().map_err(KeymoveError::Keys)?;
    if !scan.damaged.is_empty() {
        return Err(KeymoveError::KeysDamaged {
            names: scan.damaged,
        });
    }
    let source = keystore::read(&state).map_err(KeymoveError::State)?;
    let report = |outcome| KeymoveReport {
        outcome,
        temporaries_removed,
    };
    let Some(source) = source else {
        return match scan.nodes.as_slice() {
            [node] => {
                let node = node.did();
                if !scan.marker {
                    keys.write_marker().map_err(KeymoveError::Keys)?;
                }
                Ok(report(KeymoveOutcome::AlreadyMoved { node }))
            }
            [] => Err(KeymoveError::NoKeystore),
            _ => Err(KeymoveError::Conflict),
        };
    };
    let node = source.did();
    let name = node.to_hex();
    let bytes = source.encode();
    let already = match scan.nodes.as_slice() {
        [] if scan.apps.is_empty() => false,
        [existing] if existing.did() == node => true,
        _ => return Err(KeymoveError::Conflict),
    };
    if !already {
        match keys.create_new(&name, &bytes).map_err(KeymoveError::Keys)? {
            Created::Written | Created::AlreadyExists => {}
        }
    }
    let copied = keys
        .read_file(&name, MAX_RECORD_LEN)
        .map_err(KeymoveError::Keys)?
        .ok_or(KeymoveError::Conflict)?;
    if copied.as_slice() != bytes.as_slice() {
        return Err(KeymoveError::Conflict);
    }
    if !scan.marker {
        keys.write_marker().map_err(KeymoveError::Keys)?;
    }
    keys.sync().map_err(KeymoveError::Keys)?;
    match rfs::unlinkat(state.handle(), KEYSTORE_FILE_NAME, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => {}
        Err(err) => {
            return Err(KeymoveError::State(KeystoreError::Io {
                operation: "removing the moved keystore",
                path: state.display_path(KEYSTORE_FILE_NAME),
                source: err.into(),
            }))
        }
    }
    state.sync().map_err(KeymoveError::State)?;
    keys.sync().map_err(KeymoveError::Keys)?;
    Ok(report(if already {
        KeymoveOutcome::SourceRemoved { node }
    } else {
        KeymoveOutcome::Moved { node }
    }))
}

/// Lists the names in `state` that hold or may hold node-key material: the
/// version 1 keystore `node-key` and its temporaries `.node-key.tmp-*`.
fn legacy_names(state: &StateDir) -> Result<Vec<String>, KeystoreError> {
    let io = |err: Errno| KeystoreError::Io {
        operation: "listing the state directory",
        path: state.path().to_path_buf(),
        source: err.into(),
    };
    let fd = rfs::openat(
        state.handle(),
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io)?;
    let mut dir = rfs::Dir::read_from(&fd).map_err(io)?;
    let mut names = Vec::new();
    while let Some(entry) = dir.read() {
        let entry = entry.map_err(io)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == KEYSTORE_FILE_NAME || name.starts_with(TEMP_PREFIX) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// Removes every `.node-key.tmp-*` from `state` and syncs it if any was
/// removed. Returns how many.
fn remove_legacy_temporaries(state: &StateDir) -> Result<usize, KeystoreError> {
    let mut removed = 0;
    for name in legacy_names(state)? {
        if name.starts_with(TEMP_PREFIX) {
            match rfs::unlinkat(state.handle(), name.as_str(), AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => removed += 1,
                Err(err) => {
                    return Err(KeystoreError::Io {
                        operation: "removing a temporary secret",
                        path: state.display_path(&name),
                        source: err.into(),
                    })
                }
            }
        }
    }
    if removed > 0 {
        state.sync()?;
    }
    Ok(removed)
}

/// Lists the key material left in the `state` directory at `state_dir`:
/// the version 1 keystore (`node-key`) and its temporaries
/// (`.node-key.tmp-*`), by name.
///
/// The controller refuses to start while this is not empty: after the move
/// the `state` volume, which it mounts, must hold no key.
///
/// # Errors
///
/// Returns the `StateDir…` [`KeystoreError`] variants when the directory
/// fails its checks and [`KeystoreError::Io`] when it cannot be listed.
pub fn legacy_key_material(state_dir: &Path) -> Result<Vec<String>, KeystoreError> {
    legacy_names(&StateDir::open(state_dir)?)
}

/// Why [`keymove`] stopped. No variant carries key material.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum KeymoveError {
    /// The state directory or its keystore is unusable, or of an unknown
    /// version.
    #[error("state directory refused")]
    State(#[source] KeystoreError),
    /// The keys directory is unusable, or of an unknown version.
    #[error("keys directory refused")]
    Keys(#[source] KeysError),
    /// Neither directory holds a node key.
    #[error("no keystore in the state directory and no node key in the keys directory")]
    NoKeystore,
    /// The two copies differ, or the keys directory holds another key;
    /// neither copy was removed.
    #[error("the keys directory holds a different key; nothing was removed")]
    Conflict,
    /// The keys directory holds entries that are not usable keys.
    #[error("the keys directory holds unusable entries: {}", names.join(", "))]
    KeysDamaged {
        /// Their names.
        names: Vec<String>,
    },
}
