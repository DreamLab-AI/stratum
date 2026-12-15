//! The local state file: what this folder last synced.
//!
//! `<dir>/.stratum-vault/state.json` records the member, the origin and the
//! vault it belongs to, the manifest revision and entity tag last synced,
//! the digest of every file as last synced (the base of the three-way
//! comparison), the paths a pull could not resolve, and the blobs a push
//! still has to delete. It is private (0600), replaced whole by a rename,
//! and never synced.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::manifest::{Config, STATE_DIR};
use crate::error::CliError;

/// The `format` value of the state file.
const FORMAT: &str = "stratum-vault-state/1";

/// The state file's name inside [`STATE_DIR`].
const FILE: &str = "state.json";

/// The most bytes read from a state file.
const MAX_STATE_BYTES: u64 = 64 * 1024 * 1024;

#[cfg(test)]
thread_local! {
    /// Every folder `sync_dir` was asked to flush on this thread, in order.
    pub(crate) static FLUSHED: std::cell::RefCell<Vec<PathBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
thread_local! {
    /// Folders whose flush fails on this thread.
    pub(crate) static FAIL_FLUSH: std::cell::RefCell<Vec<PathBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Flushes a folder's entries to disk, so a rename in it survives a crash.
/// A filesystem that cannot flush a folder (the call is refused as
/// unsupported or invalid) has nothing to flush, and that is not an error.
///
/// # Errors
///
/// [`CliError::Local`] when the folder cannot be opened or flushed.
pub(crate) fn sync_dir(dir: &Path) -> Result<(), CliError> {
    sync_dir_with(dir, File::sync_all)
}

/// [`sync_dir`] with the flush supplied, so a test can make it fail.
fn sync_dir_with(
    dir: &Path,
    flush: impl FnOnce(&File) -> std::io::Result<()>,
) -> Result<(), CliError> {
    #[cfg(test)]
    {
        FLUSHED.with(|seen| seen.borrow_mut().push(dir.to_path_buf()));
        if FAIL_FLUSH.with(|failing| failing.borrow().iter().any(|path| path == dir)) {
            return Err(CliError::Local(format!(
                "flushing {} failed: injected",
                dir.display()
            )));
        }
    }
    let fail =
        |err: std::io::Error| CliError::Local(format!("flushing {} failed: {err}", dir.display()));
    let handle = File::open(dir).map_err(fail)?;
    match flush(&handle) {
        Ok(()) => Ok(()),
        Err(err) if cannot_flush_a_folder(&err) => Ok(()),
        Err(err) => Err(fail(err)),
    }
}

/// Whether `err` says the filesystem does not flush folders: the kinds
/// `Unsupported` and `InvalidInput` (EOPNOTSUPP, EINVAL), and the raw numbers
/// of the platforms this is built for (22 and 95 on Linux; 22 and 45 on
/// Apple systems). A number means something else elsewhere (45 is EL2NSYNC on
/// Linux), so it is tolerated only where it is the right one.
fn cannot_flush_a_folder(err: &std::io::Error) -> bool {
    let raw = err.raw_os_error();
    matches!(
        err.kind(),
        std::io::ErrorKind::Unsupported | std::io::ErrorKind::InvalidInput
    ) || (cfg!(target_os = "linux") && matches!(raw, Some(22 | 95)))
        || (cfg!(target_vendor = "apple") && matches!(raw, Some(22 | 45)))
}

/// A file as last synced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Base {
    pub(crate) sha256: String,
    pub(crate) size: u64,
}

/// The state of one folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct State {
    format: String,
    /// The member's public key, lower-case hex.
    pub(crate) member: String,
    /// The canonical origin the vault was synced with.
    pub(crate) origin: String,
    /// The vault name.
    pub(crate) vault: String,
    /// Whether `.obsidian/` is synced; decided when the folder is first synced.
    pub(crate) include_obsidian_config: bool,
    /// The manifest revision last synced (0 before the first).
    pub(crate) revision: u64,
    /// The entity tag of the manifest last synced.
    pub(crate) manifest_etag: Option<String>,
    /// Every file as last synced.
    pub(crate) files: BTreeMap<String, Base>,
    /// Paths whose pod copy a pull could not apply, and so a push leaves
    /// alone, each with the reason.
    pub(crate) held: BTreeMap<String, String>,
    /// Blobs a push has still to delete (lower-case hex).
    pub(crate) pending_deletes: BTreeSet<String>,
    /// Blobs a push relied on as already in the pod (digest, a path that held
    /// the bytes), to check once the manifest naming them is written.
    #[serde(default)]
    pub(crate) relied: BTreeMap<String, String>,
}

impl State {
    /// A state for a folder never synced.
    pub(crate) fn fresh(member: &str, origin: &str, vault: &str, config: Config) -> Self {
        Self {
            format: FORMAT.to_owned(),
            member: member.to_owned(),
            origin: origin.to_owned(),
            vault: vault.to_owned(),
            include_obsidian_config: config == Config::Synced,
            revision: 0,
            manifest_etag: None,
            files: BTreeMap::new(),
            held: BTreeMap::new(),
            pending_deletes: BTreeSet::new(),
            relied: BTreeMap::new(),
        }
    }

    /// The directory the state and its scratch files live in.
    pub(crate) fn dir(root: &Path) -> PathBuf {
        root.join(STATE_DIR)
    }

    /// Loads the state of `root`, or `None` when it has never been synced.
    ///
    /// # Errors
    ///
    /// [`CliError::Local`] when the file is unreadable or not a state file.
    pub(crate) fn load(root: &Path) -> Result<Option<Self>, CliError> {
        let path = Self::dir(root).join(FILE);
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(CliError::Local(format!(
                    "{} cannot be opened: {err}",
                    path.display()
                )))
            }
        };
        let mut bytes = Vec::new();
        file.take(MAX_STATE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| CliError::Local(format!("{} cannot be read: {err}", path.display())))?;
        let state: Self = serde_json::from_slice(&bytes).map_err(|err| {
            CliError::Local(format!(
                "{} is not a vault state file ({err}); move {} away to sync this folder afresh",
                path.display(),
                Self::dir(root).display()
            ))
        })?;
        if state.format != FORMAT {
            return Err(CliError::Local(format!(
                "{} has format {:?}, which this client does not read",
                path.display(),
                crate::output::sanitize(&state.format)
            )));
        }
        Ok(Some(state))
    }

    /// Writes the state whole: a private temporary file, flushed, then
    /// renamed over the old one.
    ///
    /// # Errors
    ///
    /// [`CliError::Local`] when the folder cannot be written.
    pub(crate) fn save(&self, root: &Path) -> Result<(), CliError> {
        let dir = Self::dir(root);
        ensure_private_dir(&dir)?;
        let temp = dir.join(format!("{FILE}.tmp"));
        let bytes = serde_json::to_vec_pretty(self).expect("state serialises");
        let fail = |what: &str, err: std::io::Error| {
            CliError::Local(format!("{what} {} failed: {err}", temp.display()))
        };
        let _removed = fs::remove_file(&temp);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|err| fail("creating", err))?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|err| fail("writing", err))?;
        drop(file);
        fs::rename(&temp, dir.join(FILE)).map_err(|err| fail("replacing the state with", err))?;
        sync_dir(&dir)
    }

    /// Checks that this state belongs to the member, origin and vault asked
    /// for.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] naming what differs.
    pub(crate) fn check_owner(
        &self,
        member: &str,
        origin: &str,
        vault: &str,
        config: Config,
    ) -> Result<(), CliError> {
        if self.member != member {
            return Err(CliError::Usage(
                "this folder was synced by another key; it is not synced with this one".to_owned(),
            ));
        }
        if self.origin != origin {
            return Err(CliError::Usage(format!(
                "this folder was synced with {}, not {origin}",
                crate::output::sanitize(&self.origin)
            )));
        }
        if self.vault != vault {
            return Err(CliError::Usage(format!(
                "this folder was synced to vault {:?}, not {vault:?}; pass --name {}",
                crate::output::sanitize(&self.vault),
                crate::output::sanitize(&self.vault)
            )));
        }
        if config == Config::Synced && !self.include_obsidian_config {
            return Err(CliError::Usage(
                "--include-obsidian-config is decided when a folder is first synced; this folder \
                 was synced without it"
                    .to_owned(),
            ));
        }
        Ok(())
    }
}

/// The file a running vault command holds a lock on.
const LOCK_FILE: &str = "lock";

/// An exclusive advisory lock on `<dir>/.stratum-vault/lock`, held until it
/// is dropped (or the process ends: the system releases it, so a crash
/// leaves no stale lock to clean up).
#[derive(Debug)]
pub(crate) struct Lock {
    _file: File,
}

impl Lock {
    /// Takes the lock without waiting.
    ///
    /// # Errors
    ///
    /// [`CliError::VaultBusy`] (exit 70) when another vault command holds it;
    /// [`CliError::Local`] when the lock file cannot be made or locked.
    pub(crate) fn acquire(root: &Path) -> Result<Self, CliError> {
        let dir = State::dir(root);
        ensure_private_dir(&dir)?;
        let path = dir.join(LOCK_FILE);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(|err| CliError::Local(format!("opening {} failed: {err}", path.display())))?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(fs::TryLockError::WouldBlock) => Err(CliError::VaultBusy(format!(
                "another vault command is running on this folder (it holds {}); wait for it to \
                 finish, then run this again. Nothing was changed",
                path.display()
            ))),
            Err(fs::TryLockError::Error(err)) => Err(CliError::Local(format!(
                "locking {} failed: {err}",
                path.display()
            ))),
        }
    }
}

/// Creates `dir` (and the scratch folders in it) with mode 0700 if needed.
///
/// # Errors
///
/// [`CliError::Local`].
pub(crate) fn ensure_private_dir(dir: &Path) -> Result<(), CliError> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|err| CliError::Local(format!("creating {} failed: {err}", dir.display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    /// VS18: the state file is private, replaced whole, and bound to its owner.
    #[test]
    fn vs18_the_state_file_is_private_atomic_and_bound_to_its_owner() {
        let dir = tempfile::tempdir().expect("dir");
        assert!(State::load(dir.path()).expect("load").is_none());
        let mut state = State::fresh("aa", "https://stratum.example", "main", Config::Left);
        state.revision = 3;
        state.manifest_etag = Some("\"e\"".to_owned());
        state.save(dir.path()).expect("save");
        let path = State::dir(dir.path()).join("state.json");
        let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(State::load(dir.path()).expect("load"), Some(state.clone()));
        assert!(
            !State::dir(dir.path()).join("state.json.tmp").exists(),
            "no temporary file is left"
        );
        assert!(state
            .check_owner("aa", "https://stratum.example", "main", Config::Left)
            .is_ok());
        for (member, origin, vault, config) in [
            ("bb", "https://stratum.example", "main", Config::Left),
            ("aa", "https://other.example", "main", Config::Left),
            ("aa", "https://stratum.example", "notes", Config::Left),
            ("aa", "https://stratum.example", "main", Config::Synced),
        ] {
            assert!(
                state.check_owner(member, origin, vault, config).is_err(),
                "{member} {origin} {vault} {config:?}"
            );
        }
        fs::write(&path, b"not json").expect("damage");
        assert!(State::load(dir.path()).is_err());
    }

    /// VS31: a second lock is refused while the first is held, and a lock
    /// is free again once the holder is gone.
    #[test]
    fn vs31_the_lock_is_exclusive_and_released_on_drop() {
        let dir = tempfile::tempdir().expect("dir");
        let first = Lock::acquire(dir.path()).expect("first");
        let err = Lock::acquire(dir.path()).expect_err("second");
        assert!(matches!(err, CliError::VaultBusy(_)), "{err}");
        assert_eq!(err.exit_code(), crate::exit::VAULT_BUSY);
        assert!(
            err.to_string().contains("another vault command is running"),
            "{err}"
        );
        drop(first);
        Lock::acquire(dir.path()).expect("free again");
    }

    /// VS36: a folder's entries can be flushed; a missing folder is an error;
    /// a filesystem that refuses to flush a folder is not one.
    #[test]
    fn vs36_a_folder_is_flushed_after_a_rename_into_it() {
        let dir = tempfile::tempdir().expect("dir");
        sync_dir(dir.path()).expect("flushed");
        assert!(sync_dir(&dir.path().join("missing")).is_err());
        let tolerated = if cfg!(target_os = "macos") {
            [22, 45]
        } else {
            [22, 95]
        };
        for code in tolerated {
            sync_dir_with(dir.path(), |_| Err(std::io::Error::from_raw_os_error(code)))
                .unwrap_or_else(|err| panic!("os error {code} is tolerated: {err}"));
        }
        if cfg!(target_os = "linux") {
            // 45 is EL2NSYNC here, not "not supported".
            sync_dir_with(dir.path(), |_| Err(std::io::Error::from_raw_os_error(45)))
                .expect_err("a number that means something else on this system");
        }
        if cfg!(target_os = "macos") {
            // 95 is EMULTIHOP here, not "not supported".
            sync_dir_with(dir.path(), |_| Err(std::io::Error::from_raw_os_error(95)))
                .expect_err("a number that means something else on this system");
        }
        let err = sync_dir_with(dir.path(), |_| Err(std::io::Error::from_raw_os_error(5)))
            .expect_err("an I/O error is not tolerated");
        assert!(err.to_string().contains("flushing"), "{err}");
    }

    /// The state's format: a state file in an older shape (the held paths
    /// were a list before they carried a reason) is refused with a message
    /// that names the way out, not read as something else.
    #[test]
    fn an_older_state_shape_is_refused_with_the_way_out() {
        let dir = tempfile::tempdir().expect("dir");
        State::fresh("aa", "https://stratum.example", "main", Config::Left)
            .save(dir.path())
            .expect("save");
        let path = State::dir(dir.path()).join("state.json");
        let text = fs::read_to_string(&path).expect("read");
        let old = text.replace("\"held\": {}", "\"held\": []");
        assert_ne!(text, old, "the fixture changed");
        fs::write(&path, old).expect("write");
        let err = State::load(dir.path()).expect_err("old shape");
        let message = err.to_string();
        assert!(message.contains("is not a vault state file"), "{message}");
        assert!(message.contains("move"), "{message}");
    }
}
