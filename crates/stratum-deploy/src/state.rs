//! The state file, `stratum-deploy.state`, in the host-preparation state
//! directory beside `stratum-host.state`.
//!
//! It records what each stage did and the public inputs the operator gave.
//! It is a record, never trusted: every run checks every stage again. It holds
//! no secret, and nothing but stage outcomes and public values can be written
//! to it. The file is root-owned, mode 0600, and replaced atomically: a
//! temporary file made with `O_EXCL` (which does not follow a link), its
//! contents synced, then a rename and a sync of the directory.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::error::DeployError;

/// The file's name.
pub const STATE_NAME: &str = "stratum-deploy.state";
const HEADER: &str = "stratum-deploy-state v1";
const LOCK_NAME: &str = "stratum-deploy.lock";

/// The state directory's lock; released when it is dropped.
#[derive(Debug)]
pub struct StateLock {
    _file: File,
}

/// How a stage ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Status {
    /// The stage's check passed after it ran, or already passed.
    Done,
    /// The stage's commands failed.
    Failed,
}

impl Status {
    fn word(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

/// The parsed state file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    stages: BTreeMap<String, (Status, u64)>,
    inputs: BTreeMap<String, String>,
}

impl Record {
    /// The recorded outcome of a stage.
    #[must_use]
    pub fn stage(&self, id: &str) -> Option<Status> {
        self.stages.get(id).map(|s| s.0)
    }

    /// Records a stage outcome at `now`.
    pub fn set_stage(&mut self, id: &str, status: Status, now: u64) {
        self.stages.insert(id.to_owned(), (status, now));
    }

    /// A recorded public input.
    #[must_use]
    pub fn input(&self, key: &str) -> Option<&str> {
        self.inputs.get(key).map(String::as_str)
    }

    /// Records a public input. `key` is `[a-z_]+` and `value` has no
    /// whitespace or control character, so a line cannot be forged.
    ///
    /// # Panics
    /// When `key` or `value` has a character the format cannot hold. The
    /// flow's own callers pass only validated values.
    pub fn set_input(&mut self, key: &str, value: &str) {
        assert!(
            key.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
            "state key shape"
        );
        assert!(
            !value.is_empty() && value.chars().all(|c| c.is_ascii_graphic()),
            "state value shape"
        );
        self.inputs.insert(key.to_owned(), value.to_owned());
    }

    fn render(&self) -> String {
        let mut text = format!("{HEADER}\n");
        for (id, (status, at)) in &self.stages {
            let _ = writeln!(text, "stage {id} {} {at}", status.word());
        }
        for (key, value) in &self.inputs {
            let _ = writeln!(text, "input {key} {value}");
        }
        text
    }

    fn parse(text: &str) -> Result<Self, DeployError> {
        let bad = |n: usize| {
            DeployError::failed(format!("the state file is not understood at line {n}; it was not changed. Move it aside to start the record again"))
        };
        let mut lines = text.lines();
        if lines.next() != Some(HEADER) {
            return Err(bad(1));
        }
        let mut record = Self::default();
        for (i, line) in lines.enumerate() {
            let n = i + 2;
            let parts: Vec<&str> = line.split(' ').collect();
            match parts.as_slice() {
                ["stage", id, status, at] => {
                    let status = match *status {
                        "done" => Status::Done,
                        "failed" => Status::Failed,
                        _ => return Err(bad(n)),
                    };
                    record
                        .stages
                        .insert((*id).to_owned(), (status, at.parse().map_err(|_| bad(n))?));
                }
                ["input", key, value] => {
                    record.inputs.insert((*key).to_owned(), (*value).to_owned());
                }
                _ => return Err(bad(n)),
            }
        }
        Ok(record)
    }
}

/// The state file's place and the user that must own it.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
    owner: u32,
}

impl Store {
    /// A store in `dir`, whose directory and file must belong to user `owner`
    /// (0, root, outside tests).
    #[must_use]
    pub fn new(dir: &Path, owner: u32) -> Self {
        Self {
            dir: dir.to_owned(),
            owner,
        }
    }

    /// The state file's path.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.dir.join(STATE_NAME)
    }

    fn check_dir(&self) -> Result<bool, DeployError> {
        let meta = match fs::symlink_metadata(&self.dir) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err.into()),
        };
        let unsafe_dir = |why: &str| {
            DeployError::failed(format!(
                "the state directory {} {why}; nothing was written",
                self.dir.display()
            ))
        };
        if !meta.is_dir() {
            return Err(unsafe_dir("is not a plain directory (a link or a file)"));
        }
        if meta.uid() != self.owner {
            return Err(unsafe_dir("is not owned by root"));
        }
        if meta.mode() & 0o022 != 0 {
            return Err(unsafe_dir("is writable by its group or by others"));
        }
        Ok(true)
    }

    /// Reads the record; an absent directory or file is an empty record.
    ///
    /// # Errors
    /// When the directory is unsafe, the file is not a regular file owned by
    /// the right user, or its contents are not understood.
    pub fn load(&self) -> Result<Record, DeployError> {
        if !self.check_dir()? {
            return Ok(Record::default());
        }
        let path = self.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Record::default()),
            Err(err) => return Err(err.into()),
        };
        if !meta.is_file()
            || meta.uid() != self.owner
            || meta.mode() & 0o077 != 0
            || meta.len() > 64 * 1024
        {
            return Err(DeployError::failed(format!(
                "the state file {} is not a regular file owned by root with mode 0600 and a sane size; it was not read",
                path.display()
            )));
        }
        Record::parse(&fs::read_to_string(&path)?)
    }

    /// Takes an exclusive lock on the state directory for the length of a run,
    /// making the directory first (root, 0700) when it is missing. A second run
    /// on the same directory is refused instead of deleting the first one's
    /// temporary file. The lock file is opened without following a link.
    ///
    /// # Errors
    /// When the directory is unsafe, the lock file cannot be opened safely, or
    /// another run holds the lock.
    pub fn lock(&self) -> Result<StateLock, DeployError> {
        if !self.check_dir()? {
            fs::DirBuilder::new().mode(0o700).create(&self.dir)?;
            self.check_dir()?;
        }
        let nofollow = i32::try_from(rustix::fs::OFlags::NOFOLLOW.bits())
            .map_err(|_| DeployError::failed("O_NOFOLLOW does not fit"))?;
        let path = self.dir.join(LOCK_NAME);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(nofollow)
            .open(&path)
            .map_err(|e| {
                DeployError::failed(format!(
                    "cannot open the lock file {} safely ({e}); a link there is refused",
                    path.display()
                ))
            })?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.uid() != self.owner || meta.mode() & 0o077 != 0 {
            return Err(DeployError::failed(format!(
                "the lock file {} is not a regular file owned by root with mode 0600",
                path.display()
            )));
        }
        if rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive).is_err() {
            // The holder wrote its process ID after taking the lock; name it.
            let holder = fs::read_to_string(&path)
                .ok()
                .and_then(|t| t.trim().parse::<u32>().ok())
                .map_or_else(String::new, |pid| format!(" (process {pid})"));
            return Err(DeployError::failed(format!(
                "another stratum-deploy run{holder} holds {}; wait for it to finish. Nothing was changed",
                path.display()
            )));
        }
        // Only the holder writes, and only after the lock is its own.
        file.set_len(0)?;
        (&file).write_all(format!("{}\n", std::process::id()).as_bytes())?;
        Ok(StateLock { _file: file })
    }

    /// Removes `stratum-deploy.state.<pid>.tmp` files that a killed run left
    /// behind. A reused process ID would otherwise find its name taken.
    fn sweep_stale_temporaries(&self) -> Result<(), DeployError> {
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(&format!("{STATE_NAME}.")) && name.ends_with(".tmp") {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    /// Writes the record atomically, making the state directory (root, 0700)
    /// first if its parent exists and it does not.
    ///
    /// # Errors
    /// When the directory is unsafe or the write fails.
    pub fn save(&self, record: &Record) -> Result<(), DeployError> {
        if !self.check_dir()? {
            // Made 0700 from the start, so there is no moment under the umask.
            fs::DirBuilder::new().mode(0o700).create(&self.dir)?;
            self.check_dir()?;
        }
        self.sweep_stale_temporaries()?;
        let tmp = self
            .dir
            .join(format!("{STATE_NAME}.{}.tmp", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let written = file
            .write_all(record.render().as_bytes())
            .and_then(|()| file.sync_all());
        if let Err(err) = written.and_then(|()| fs::rename(&tmp, self.path())) {
            let _removed = fs::remove_file(&tmp);
            return Err(err.into());
        }
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }
}

/// The most bytes of an auxiliary file that are read.
const AUX_LIMIT: u64 = 64 * 1024;

impl Store {
    /// The path of the auxiliary file `name` in the state directory.
    #[must_use]
    pub fn aux_path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Writes `bytes` as the auxiliary file `name` in the state directory:
    /// mode 0600, owned by the state's owner, to a new temporary name created
    /// exclusively, synced, then moved into place. The directory is checked
    /// as for the state file.
    ///
    /// Auxiliary files hold public material only (the saved claim request,
    /// which carries no token).
    ///
    /// # Errors
    /// When the directory is unsafe or the write fails.
    pub fn write_aux(&self, name: &str, bytes: &[u8]) -> Result<(), DeployError> {
        if !self.check_dir()? {
            fs::DirBuilder::new().mode(0o700).create(&self.dir)?;
            self.check_dir()?;
        }
        let tmp = self.dir.join(format!("{name}.{}.tmp", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let written = file
            .write_all(bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&tmp, self.aux_path(name)));
        if let Err(err) = written {
            let _removed = fs::remove_file(&tmp);
            return Err(err.into());
        }
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }

    /// Reads the auxiliary file `name`, or `None` when it is absent. It must
    /// be a regular file owned by the state's owner at mode 0600, of at most
    /// 64 KiB, opened without following a link.
    ///
    /// # Errors
    /// When the file is there but is not safe to read.
    pub fn read_aux(&self, name: &str) -> Result<Option<Vec<u8>>, DeployError> {
        if !self.check_dir()? {
            return Ok(None);
        }
        let path = self.aux_path(name);
        let nofollow = i32::try_from(rustix::fs::OFlags::NOFOLLOW.bits())
            .map_err(|_| DeployError::failed("O_NOFOLLOW does not fit"))?;
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(nofollow)
            .open(&path)
        {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => {
                return Err(DeployError::failed(format!(
                    "{} cannot be opened safely (a link there is refused); it was not read",
                    path.display()
                )))
            }
        };
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.uid() != self.owner
            || meta.mode() & 0o077 != 0
            || meta.len() > AUX_LIMIT
        {
            return Err(DeployError::failed(format!(
                "{} is not a regular file owned by root with mode 0600 and a sane size; it was not read",
                path.display()
            )));
        }
        let mut bytes = Vec::new();
        io::Read::read_to_end(&mut io::Read::take(file, AUX_LIMIT + 1), &mut bytes)?;
        Ok(Some(bytes))
    }

    /// Removes the auxiliary file `name`; absent is not an error.
    ///
    /// # Errors
    /// When the removal fails for another reason.
    pub fn remove_aux(&self, name: &str) -> Result<(), DeployError> {
        match fs::remove_file(self.aux_path(name)) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn an_auxiliary_file_is_private_replaced_on_write_and_a_link_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let store = store(tmp.path());
        assert_eq!(store.read_aux("x").unwrap(), None);
        store.write_aux("x", b"one").unwrap();
        store.write_aux("x", b"two").unwrap();
        assert_eq!(store.read_aux("x").unwrap().unwrap(), b"two");
        assert_eq!(
            fs::metadata(store.aux_path("x")).unwrap().mode() & 0o777,
            0o600
        );
        store.remove_aux("x").unwrap();
        store.remove_aux("x").unwrap();
        let target = tmp.path().join("target");
        fs::write(&target, "keep").unwrap();
        symlink(&target, store.aux_path("x")).unwrap();
        assert!(store.read_aux("x").is_err());
    }

    fn me() -> u32 {
        rustix::process::geteuid().as_raw()
    }

    fn store(dir: &Path) -> Store {
        Store::new(&dir.join("state"), me())
    }

    #[test]
    fn a_record_round_trips_and_the_file_is_private() {
        let tmp = tempfile::tempdir().unwrap();
        let store = store(tmp.path());
        let mut rec = Record::default();
        rec.set_stage("accounts", Status::Done, 5);
        rec.set_stage("host_prepare", Status::Failed, 9);
        rec.set_input("operator_did", "did:nostr:ab");
        store.save(&rec).unwrap();
        assert_eq!(store.load().unwrap(), rec);
        let meta = fs::metadata(store.path()).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o600);
        assert_eq!(
            fs::metadata(tmp.path().join("state")).unwrap().mode() & 0o777,
            0o700
        );
    }

    #[test]
    fn a_second_run_on_the_same_state_directory_is_refused_while_the_first_holds_the_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let store = store(tmp.path());
        let first = store.lock().unwrap();
        let err = store.lock().unwrap_err();
        assert!(
            err.message().contains("another stratum-deploy run"),
            "{}",
            err.message()
        );
        drop(first);
        store.lock().unwrap();
    }

    #[test]
    fn a_lock_file_that_is_a_link_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let store = store(tmp.path());
        store.save(&Record::default()).unwrap();
        let target = tmp.path().join("target");
        fs::write(&target, "keep").unwrap();
        symlink(&target, tmp.path().join("state").join(LOCK_NAME)).unwrap();
        assert!(store.lock().is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
    }

    #[test]
    fn a_temporary_file_left_by_a_killed_run_is_cleaned_up_and_does_not_block_a_save() {
        let tmp = tempfile::tempdir().unwrap();
        let store = store(tmp.path());
        store.save(&Record::default()).unwrap();
        let stale = tmp
            .path()
            .join("state")
            .join(format!("{STATE_NAME}.{}.tmp", std::process::id()));
        fs::write(&stale, "half").unwrap();
        let other = tmp.path().join("state").join(format!("{STATE_NAME}.1.tmp"));
        fs::write(&other, "half").unwrap();
        store.save(&Record::default()).unwrap();
        assert!(!stale.exists() && !other.exists());
    }

    #[test]
    fn a_missing_directory_or_file_is_an_empty_record_and_loading_creates_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(store(tmp.path()).load().unwrap(), Record::default());
        assert!(!tmp.path().join("state").exists());
    }

    #[test]
    fn a_state_directory_that_is_a_link_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("real")).unwrap();
        symlink(tmp.path().join("real"), tmp.path().join("state")).unwrap();
        assert!(store(tmp.path())
            .save(&Record::default())
            .unwrap_err()
            .message()
            .contains("not a plain directory"));
        assert!(!tmp.path().join("real").join(STATE_NAME).exists());
    }

    #[test]
    fn a_state_file_that_is_a_link_is_refused_and_its_target_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let store = store(tmp.path());
        store.save(&Record::default()).unwrap();
        let target = tmp.path().join("target");
        fs::write(&target, "keep").unwrap();
        fs::remove_file(store.path()).unwrap();
        symlink(&target, store.path()).unwrap();
        assert!(store.load().is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
    }

    #[test]
    fn a_group_writable_directory_and_a_loose_file_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let store = store(tmp.path());
        store.save(&Record::default()).unwrap();
        fs::set_permissions(store.path(), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(store.load().is_err());
        fs::set_permissions(store.path(), fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(tmp.path().join("state"), fs::Permissions::from_mode(0o770)).unwrap();
        assert!(store.load().unwrap_err().message().contains("writable"));
    }

    #[test]
    fn a_file_owned_by_another_user_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        store(tmp.path()).save(&Record::default()).unwrap();
        let other = Store::new(&tmp.path().join("state"), me() + 1);
        assert!(other.load().unwrap_err().message().contains("not owned"));
    }

    #[test]
    fn a_file_not_understood_is_refused_and_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let store = store(tmp.path());
        store.save(&Record::default()).unwrap();
        fs::write(store.path(), "stratum-deploy-state v1\nstage a done x\n").unwrap();
        fs::set_permissions(store.path(), fs::Permissions::from_mode(0o600)).unwrap();
        assert!(store.load().unwrap_err().message().contains("line 2"));
        assert!(fs::read_to_string(store.path())
            .unwrap()
            .contains("stage a done x"));
    }
}
