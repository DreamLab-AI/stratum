//! `keymove`: the one-off move of a version 1 keystore from the `state`
//! volume into the `keys` volume as keystore version 2.

use std::ffi::{CStr, CString};
use std::fmt;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use rustix::fs::{self as rfs, AtFlags, Mode, OFlags};
use rustix::io::Errno;
use stratum_node_core::DidNostr;

use crate::keys::{KeysDir, KeysError, MAX_RECORD_LEN};
use crate::keystore::{self, Created, KeystoreError, StateDir, KEYSTORE_FILE_NAME, TEMP_PREFIX};
use crate::testpoint;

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
/// 2. `state` is listed by [`legacy_key_material`]'s rule. If it holds key
///    material other than `node-key` and `.node-key.tmp-*` (a copy under
///    another name), the run fails and changes nothing: that copy is the
///    operator's to remove, and the controller refuses to start while it
///    is there.
/// 3. Leftover temporary secrets of the version 1 keystore
///    (`.node-key.tmp-*`) are removed from `state` by their raw names, and
///    `state` is synced.
/// 4. `keys` is scanned: its own leftover temporaries are removed, a marker
///    of an unknown version is refused, and a damaged entry refuses the run.
/// 5. The source is read with the version 1 rules; an unknown version is
///    refused.
/// 6. If `keys` holds a node key that is not the source's, or any
///    application key while it holds no node key, the run fails and
///    removes neither copy. If `keys` already holds the same key, its bytes
///    are compared with the source file's bytes: identical, the source is
///    removed; different, the run fails and removes neither.
/// 7. Otherwise the source file's bytes are created exclusively in `keys`
///    under its public key's name (temporary file, sync, hard link,
///    directory sync), read back and compared with the source's bytes, the
///    marker is written, the source is unlinked and both directories are
///    synced.
///
/// Run again after success it changes nothing and reports
/// [`KeymoveOutcome::AlreadyMoved`]. Run after a crash at any step it
/// finishes the move.
///
/// # Errors
///
/// Returns [`KeymoveError::State`] when `state_dir` or its keystore fails a
/// check or has an unknown version, [`KeymoveError::Keys`] when `keys_dir`
/// does, [`KeymoveError::OtherKeyMaterial`] when `state` holds key material
/// under another name (nothing changed), [`KeymoveError::NoKeystore`] when
/// neither holds a node key, [`KeymoveError::Conflict`] when the copies
/// differ (nothing removed), and [`KeymoveError::KeysDamaged`] when `keys`
/// holds an unusable entry.
pub fn keymove(state_dir: &Path, keys_dir: &Path) -> Result<KeymoveReport, KeymoveError> {
    let state = StateDir::open(state_dir).map_err(KeymoveError::State)?;
    let keys = KeysDir::open(keys_dir).map_err(KeymoveError::Keys)?;
    let legacy = legacy_entries(&state).map_err(KeymoveError::State)?;
    let others: Vec<String> = legacy
        .iter()
        .filter(|entry| entry.kind == Legacy::Copy)
        .map(|entry| entry.name.clone())
        .collect();
    if !others.is_empty() {
        return Err(KeymoveError::OtherKeyMaterial { names: others });
    }
    let temporaries_removed =
        remove_legacy_temporaries(&state, &legacy).map_err(KeymoveError::State)?;
    let scan = keys.scan().map_err(KeymoveError::Keys)?;
    if !scan.damaged.is_empty() {
        return Err(KeymoveError::KeysDamaged {
            names: scan.damaged,
        });
    }
    let source = keystore::read_with_bytes(&state).map_err(KeymoveError::State)?;
    let report = |outcome| KeymoveReport {
        outcome,
        temporaries_removed,
    };
    let Some((source, bytes)) = source else {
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
    let already = match scan.nodes.as_slice() {
        [] if scan.apps.is_empty() => false,
        [existing] if existing.did() == node => true,
        _ => return Err(KeymoveError::Conflict),
    };
    if !already {
        // The source file's own bytes, not a re-encoding of the key: the
        // comparison below is then of the bytes the contract names.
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
    testpoint::point("keymove:copied")
        .map_err(|err| state_io("moving the keystore", &state, err))?;
    if !scan.marker {
        keys.write_marker().map_err(KeymoveError::Keys)?;
    }
    keys.sync().map_err(KeymoveError::Keys)?;
    match rfs::unlinkat(state.handle(), KEYSTORE_FILE_NAME, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => {}
        Err(err) => {
            return Err(state_io("removing the moved keystore", &state, err.into()));
        }
    }
    testpoint::point("keymove:source-unlinked")
        .map_err(|err| state_io("removing the moved keystore", &state, err))?;
    state.sync().map_err(KeymoveError::State)?;
    keys.sync().map_err(KeymoveError::Keys)?;
    Ok(report(if already {
        KeymoveOutcome::SourceRemoved { node }
    } else {
        KeymoveOutcome::Moved { node }
    }))
}

fn state_io(operation: &'static str, state: &StateDir, source: std::io::Error) -> KeymoveError {
    KeymoveError::State(KeystoreError::Io {
        operation,
        path: state.display_path(KEYSTORE_FILE_NAME),
        source,
    })
}

/// Why an entry of `state` counts as key material.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Legacy {
    /// `node-key`, the version 1 keystore, whatever it holds.
    Keystore,
    /// `.node-key.tmp-*`, a version 1 temporary secret, whatever it holds.
    Temporary,
    /// Any other regular file whose content starts as a key file does.
    Copy,
}

/// One entry of `state` that holds or may hold key material.
struct LegacyEntry {
    /// The name as the directory holds it, for removal.
    raw: CString,
    /// The name as UTF-8 with any invalid byte replaced, for display.
    name: String,
    kind: Legacy,
}

/// Lists the entries of `state` that hold or may hold key material, by
/// [`legacy_key_material`]'s rule.
fn legacy_entries(state: &StateDir) -> Result<Vec<LegacyEntry>, KeystoreError> {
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
    let mut entries = Vec::new();
    while let Some(entry) = dir.read() {
        let entry = entry.map_err(io)?;
        let raw = entry.file_name();
        let bytes = raw.to_bytes();
        let kind = if bytes == KEYSTORE_FILE_NAME.as_bytes() {
            Legacy::Keystore
        } else if bytes.starts_with(TEMP_PREFIX.as_bytes()) {
            Legacy::Temporary
        } else if bytes != b"." && bytes != b".." && starts_as_key_file(state, raw)? {
            Legacy::Copy
        } else {
            continue;
        };
        entries.push(LegacyEntry {
            raw: raw.to_owned(),
            name: raw.to_string_lossy().into_owned(),
            kind,
        });
    }
    entries.sort_by(|a, b| a.raw.cmp(&b.raw));
    Ok(entries)
}

/// Whether the entry `name` of `state` is a regular file whose first bytes
/// are a key file's header (`stratum-keystore v`), which every version 1
/// keystore and every keystore version 2 key record starts with. Only the
/// header is read, never a secret. A symlink, directory, socket or other
/// non-regular entry is not; a regular file that cannot be opened is
/// counted, since it cannot be shown not to be one.
fn starts_as_key_file(state: &StateDir, name: &CStr) -> Result<bool, KeystoreError> {
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let display = || state.path().join(name.to_string_lossy().as_ref());
    let file = match rfs::openat(state.handle(), name, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        // Gone since the listing, a symlink, or a socket: not a key file.
        Err(Errno::NOENT | Errno::LOOP | Errno::NXIO) => return Ok(false),
        Err(Errno::ACCESS | Errno::PERM) => {
            return Ok(rfs::statat(state.handle(), name, AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|stat| rfs::FileType::from_raw_mode(stat.st_mode).is_file()));
        }
        Err(err) => {
            return Err(KeystoreError::io(
                "inspecting a state directory entry",
                &display(),
                err.into(),
            ))
        }
    };
    let meta = file
        .metadata()
        .map_err(|err| KeystoreError::io("inspecting a state directory entry", &display(), err))?;
    if !meta.file_type().is_file() {
        return Ok(false);
    }
    let mut head = [0u8; keystore::KEYSTORE_HEADER_PREFIX.len()];
    let mut filled = 0;
    let mut reader = &file;
    while filled < head.len() {
        match reader.read(&mut head[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => {
                return Err(KeystoreError::io(
                    "reading a state directory entry",
                    &display(),
                    err,
                ))
            }
        }
    }
    Ok(head[..filled] == *keystore::KEYSTORE_HEADER_PREFIX.as_bytes())
}

/// Removes every `.node-key.tmp-*` among `legacy` from `state` by its raw
/// name, and syncs `state` if any was removed. Returns how many were.
fn remove_legacy_temporaries(
    state: &StateDir,
    legacy: &[LegacyEntry],
) -> Result<usize, KeystoreError> {
    let mut removed = 0;
    for entry in legacy
        .iter()
        .filter(|entry| entry.kind == Legacy::Temporary)
    {
        match rfs::unlinkat(state.handle(), entry.raw.as_c_str(), AtFlags::empty()) {
            Ok(()) => removed += 1,
            Err(Errno::NOENT) => {}
            Err(err) => {
                return Err(KeystoreError::Io {
                    operation: "removing a temporary secret",
                    path: state.display_path(&entry.name),
                    source: err.into(),
                })
            }
        }
    }
    testpoint::point("keymove:temporaries-removed").map_err(|err| KeystoreError::Io {
        operation: "removing a temporary secret",
        path: state.path().to_path_buf(),
        source: err,
    })?;
    if removed > 0 {
        state.sync()?;
    }
    Ok(removed)
}

/// Lists the key material left in the `state` directory at `state_dir`, by
/// name (lossy UTF-8 for display), sorted by raw name.
///
/// An entry counts when it is:
///
/// - `node-key`, the version 1 keystore, whatever it holds;
/// - named `.node-key.tmp-` followed by anything, a version 1 temporary
///   secret, whatever it holds;
/// - any other regular file (not a symlink, which is not followed) whose
///   first bytes are `stratum-keystore v`, the header every version 1
///   keystore and every keystore version 2 key record starts with: a key
///   copied under another name. Only the header is read. A regular file
///   that cannot be opened counts, since it cannot be shown not to be one.
///
/// Only the top level of the directory is listed; other names (the
/// database, the configuration, the bootstrap token) are not reported.
///
/// The controller refuses to start while this is not empty: after the move
/// the `state` volume, which it mounts, must hold no key.
///
/// # Errors
///
/// Returns the `StateDir…` [`KeystoreError`] variants when the directory
/// fails its checks and [`KeystoreError::Io`] when it or an entry cannot be
/// listed or read.
pub fn legacy_key_material(state_dir: &Path) -> Result<Vec<String>, KeystoreError> {
    Ok(legacy_entries(&StateDir::open(state_dir)?)?
        .into_iter()
        .map(|entry| entry.name)
        .collect())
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
    /// The state directory holds key material under a name `keymove` does
    /// not move (see [`legacy_key_material`]); nothing was changed.
    #[error(
        "the state directory holds key material under other names: {}; move it out and run again",
        names.join(", ")
    )]
    OtherKeyMaterial {
        /// Their names.
        names: Vec<String>,
    },
    /// The keys directory holds entries that are not usable keys.
    #[error("the keys directory holds unusable entries: {}", names.join(", "))]
    KeysDamaged {
        /// Their names.
        names: Vec<String>,
    },
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;
    use crate::{Custody, NodeSigner};

    const KILLED: &str = "keymove::tests::e3b_3_killed_at_each_boundary_the_next_run_finishes";

    /// Every write boundary of a move, in the order a run meets them.
    const POINTS: [&str; 6] = [
        "keymove:temporaries-removed",
        "keys:temp-written",
        "keys:linked",
        "keys:sync",
        "keymove:copied",
        "keymove:source-unlinked",
    ];

    fn private_dir(path: &Path) {
        fs::create_dir(path).expect("mkdir");
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).expect("mode");
    }

    /// S31 and E3b.3: a `keymove` process killed at each write boundary
    /// leaves the key whole in at least one place and never a torn copy
    /// under its final name, and the next run finishes the move.
    #[test]
    fn e3b_3_killed_at_each_boundary_the_next_run_finishes() {
        if let Some(dir) = testpoint::child_dir() {
            // The re-executed child: run until the named point aborts it.
            let _ = keymove(&dir.join("state"), &dir.join("keys"));
            return;
        }
        for point in POINTS {
            let root = tempfile::tempdir().expect("tempdir");
            let (state, keys) = (root.path().join("state"), root.path().join("keys"));
            private_dir(&state);
            private_dir(&keys);
            let node = NodeSigner::create_or_load(&state)
                .expect("a version 1 keystore")
                .node_did();
            let bytes = fs::read(state.join(KEYSTORE_FILE_NAME)).expect("v1 bytes");
            fs::write(state.join(".node-key.tmp-1-00"), b"x").expect("plant a temporary");

            testpoint::run_killed_at(KILLED, point, root.path());

            let source = fs::read(state.join(KEYSTORE_FILE_NAME)).ok();
            let copy = fs::read(keys.join(node.to_hex())).ok();
            assert!(
                source.as_deref() == Some(bytes.as_slice())
                    || copy.as_deref() == Some(bytes.as_slice()),
                "{point}: the key is whole somewhere"
            );
            if let Some(copy) = copy {
                assert_eq!(copy, bytes, "{point}: no torn copy under the final name");
            }
            let report = keymove(&state, &keys).expect("the next run finishes");
            assert!(
                matches!(
                    report.outcome,
                    KeymoveOutcome::Moved { node: moved }
                        | KeymoveOutcome::SourceRemoved { node: moved }
                        | KeymoveOutcome::AlreadyMoved { node: moved }
                        if moved == node
                ),
                "{point}: {report}"
            );
            assert!(
                legacy_key_material(&state).expect("list").is_empty(),
                "{point}: state holds no key material"
            );
            assert_eq!(
                fs::read(keys.join(node.to_hex())).expect("moved"),
                bytes,
                "{point}: the source's bytes"
            );
            let again = keymove(&state, &keys).expect("a third run");
            assert_eq!(
                again.outcome,
                KeymoveOutcome::AlreadyMoved { node },
                "{point}: nothing left to do"
            );
            assert_eq!(
                Custody::open(&keys)
                    .expect("the signer opens it")
                    .node_did(),
                node,
                "{point}: the signer serves the moved key"
            );
        }
    }
}
