//! Reading and waiting for the two files in the control directory.

use std::fs::File;
use std::io::{self, Read as _};
use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use zeroize::Zeroizing;

use crate::admin_key::AdminKey;
use crate::error::{FileRefusal, LaunchError};
use crate::origin::CanonicalOrigin;

/// Name of the control file holding the canonical origin.
pub const CANONICAL_ORIGIN_FILE: &str = "canonical-origin";
/// Name of the control file holding the pod admin key.
pub const ADMIN_KEY_FILE: &str = "admin-key";
/// How often the control directory is checked while waiting.
pub const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// How long a control file may stay empty before it is refused. An empty
/// file may be one the controller is still writing.
pub const EMPTY_FILE_GRACE: Duration = Duration::from_secs(5);
/// Largest control file read, in bytes; both valid files are far smaller.
const MAX_CONTROL_FILE_BYTES: u64 = 4096;
/// Buffer reserved for a read: one byte more than the limit, so a file that
/// grows past it is noticed, and the buffer never reallocates (a
/// reallocation would leave an unwiped copy of the key behind).
const READ_CAPACITY: usize = 4097;
/// Permission bits that must be clear on the admin key file.
const GROUP_OTHER_BITS: u32 = 0o077;

/// The two control files, both present and valid.
#[derive(Debug)]
pub struct ControlFiles {
    origin: CanonicalOrigin,
    admin_key: AdminKey,
}

impl ControlFiles {
    /// The canonical origin from `canonical-origin`.
    pub fn origin(&self) -> &CanonicalOrigin {
        &self.origin
    }

    /// The pod admin key from `admin-key`.
    pub fn admin_key(&self) -> &AdminKey {
        &self.admin_key
    }
}

/// The result of one look at the control directory.
#[derive(Debug)]
#[non_exhaustive]
pub enum ControlStatus {
    /// Both files are present and valid.
    Ready(ControlFiles),
    /// At least one file is absent, or empty within [`EMPTY_FILE_GRACE`].
    NotReady {
        /// The names of the files not yet ready, in a fixed order.
        missing: Vec<&'static str>,
    },
}

/// Checks the control directory, remembering when each file was first seen
/// empty so that an empty file is retried for [`EMPTY_FILE_GRACE`] and then
/// refused.
#[derive(Debug)]
pub struct ControlWatcher {
    dir: PathBuf,
    origin_empty_since: Option<Instant>,
    key_empty_since: Option<Instant>,
}

enum Contents {
    Absent,
    Empty,
    Bytes(Zeroizing<Vec<u8>>),
}

/// Whether a control file must also be closed to group and other.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Any,
    OwnerOnly,
}

impl ControlWatcher {
    /// Creates a watcher for the control directory `dir`. Nothing is read
    /// until [`ControlWatcher::poll`].
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            origin_empty_since: None,
            key_empty_since: None,
        }
    }

    /// Looks at both files once; `now` is the time of this look.
    ///
    /// Each file is opened without following a symbolic link and without
    /// blocking on a FIFO, and its type and mode are checked on the open
    /// handle, so the file checked is the file read. A file that is absent
    /// is waited for. A file that is empty is waited for until it has been
    /// empty for [`EMPTY_FILE_GRACE`].
    ///
    /// # Errors
    ///
    /// Returns [`LaunchError::Refused`] if either file exists and is a
    /// symbolic link, is not a regular file, is too large, stayed empty too
    /// long or has invalid contents, or if `admin-key` grants any permission
    /// to group or other. Returns [`LaunchError::Read`] if a file cannot be
    /// opened or read for another reason.
    pub fn poll(&mut self, now: Instant) -> Result<ControlStatus, LaunchError> {
        let origin_bytes = read_file(&self.dir, CANONICAL_ORIGIN_FILE, Access::Any)?;
        let key_bytes = read_file(&self.dir, ADMIN_KEY_FILE, Access::OwnerOnly)?;

        let origin = match origin_bytes {
            Contents::Bytes(bytes) => {
                self.origin_empty_since = None;
                Some(
                    CanonicalOrigin::from_file_contents(&bytes)
                        .map_err(|e| refused(CANONICAL_ORIGIN_FILE, FileRefusal::Origin(e)))?,
                )
            }
            Contents::Empty => {
                check_empty(&mut self.origin_empty_since, now, CANONICAL_ORIGIN_FILE)?;
                None
            }
            Contents::Absent => {
                self.origin_empty_since = None;
                None
            }
        };
        let admin_key = match key_bytes {
            Contents::Bytes(bytes) => {
                self.key_empty_since = None;
                Some(
                    AdminKey::from_file_contents(&bytes)
                        .map_err(|e| refused(ADMIN_KEY_FILE, FileRefusal::AdminKey(e)))?,
                )
            }
            Contents::Empty => {
                check_empty(&mut self.key_empty_since, now, ADMIN_KEY_FILE)?;
                None
            }
            Contents::Absent => {
                self.key_empty_since = None;
                None
            }
        };

        Ok(match (origin, admin_key) {
            (Some(origin), Some(admin_key)) => {
                ControlStatus::Ready(ControlFiles { origin, admin_key })
            }
            (origin, admin_key) => {
                let mut missing = Vec::new();
                if origin.is_none() {
                    missing.push(CANONICAL_ORIGIN_FILE);
                }
                if admin_key.is_none() {
                    missing.push(ADMIN_KEY_FILE);
                }
                ControlStatus::NotReady { missing }
            }
        })
    }
}

/// Waits until both control files in `dir` are present and valid, checking
/// every [`POLL_INTERVAL`].
///
/// `limit` of `None` waits for ever. `on_wait` is called once, with the
/// names of the files not ready, the first time a look finds them not ready;
/// it is not called when both files are ready at the first look.
///
/// # Errors
///
/// Returns any error from [`ControlWatcher::poll`] at once, and
/// [`LaunchError::TimedOut`] if `limit` passes first.
pub fn wait_for_control_files(
    dir: &Path,
    limit: Option<Duration>,
    mut on_wait: impl FnMut(&[&'static str]),
) -> Result<ControlFiles, LaunchError> {
    let start = Instant::now();
    let deadline = limit.map(|limit| start + limit);
    let mut watcher = ControlWatcher::new(dir);
    let mut announced = false;
    loop {
        let now = Instant::now();
        let missing = match watcher.poll(now)? {
            ControlStatus::Ready(files) => return Ok(files),
            ControlStatus::NotReady { missing } => missing,
        };
        if !announced {
            on_wait(&missing);
            announced = true;
        }
        let sleep = match deadline {
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(now);
                if remaining.is_zero() {
                    return Err(LaunchError::TimedOut {
                        secs: limit.map_or(0, |limit| limit.as_secs()),
                        dir: dir.to_path_buf(),
                        missing,
                    });
                }
                remaining.min(POLL_INTERVAL)
            }
            None => POLL_INTERVAL,
        };
        thread::sleep(sleep);
    }
}

fn refused(file: &'static str, reason: FileRefusal) -> LaunchError {
    LaunchError::Refused { file, reason }
}

fn check_empty(
    since: &mut Option<Instant>,
    now: Instant,
    file: &'static str,
) -> Result<(), LaunchError> {
    let first = *since.get_or_insert(now);
    let empty_for = now.saturating_duration_since(first);
    if empty_for >= EMPTY_FILE_GRACE {
        return Err(refused(
            file,
            FileRefusal::StayedEmpty {
                secs: empty_for.as_secs(),
            },
        ));
    }
    Ok(())
}

fn read_file(dir: &Path, name: &'static str, access: Access) -> Result<Contents, LaunchError> {
    let path = dir.join(name);
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    let fd = match rustix::fs::open(&path, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(Contents::Absent),
        Err(Errno::LOOP) => return Err(refused(name, FileRefusal::Symlink)),
        Err(errno) => {
            return Err(LaunchError::Read {
                file: name,
                source: io::Error::from(errno),
            })
        }
    };
    let file = File::from(fd);
    let read_error = |source| LaunchError::Read { file: name, source };
    let metadata = file.metadata().map_err(read_error)?;
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        return Err(refused(name, FileRefusal::Symlink));
    }
    if !file_type.is_file() || file_type.is_fifo() || file_type.is_socket() {
        return Err(refused(name, FileRefusal::NotRegularFile));
    }
    let mode = metadata.permissions().mode() & 0o7777;
    if access == Access::OwnerOnly && mode & GROUP_OTHER_BITS != 0 {
        return Err(refused(name, FileRefusal::GroupOrOtherAccess { mode }));
    }
    if metadata.len() > MAX_CONTROL_FILE_BYTES {
        return Err(refused(
            name,
            FileRefusal::TooLarge {
                limit: MAX_CONTROL_FILE_BYTES,
            },
        ));
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(READ_CAPACITY));
    file.take(MAX_CONTROL_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(read_error)?;
    if u64::try_from(bytes.len()).map_or(true, |len| len > MAX_CONTROL_FILE_BYTES) {
        return Err(refused(
            name,
            FileRefusal::TooLarge {
                limit: MAX_CONTROL_FILE_BYTES,
            },
        ));
    }
    if bytes.is_empty() {
        return Ok(Contents::Empty);
    }
    Ok(Contents::Bytes(bytes))
}
