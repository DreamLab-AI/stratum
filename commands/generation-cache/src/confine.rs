//! Open directories and files one path component at a time, never through a symbolic link.
//!
//! Every operation here is relative to an open directory handle ([`Anchor`]) and names
//! exactly one component, opened with no-follow semantics (`openat` with `O_NOFOLLOW` on
//! Unix, the equivalent handle-relative open on Windows, both through `cap-std`). A link
//! swapped in after a check therefore fails the open instead of redirecting it, and a parent
//! that is renamed away does not move the handle already held.
//!
//! A file is opened without blocking (`O_NONBLOCK` on Unix) and its type, identity and link
//! count are then read from the open handle, not from the name: a FIFO or a device swapped
//! in after the check is opened without waiting and refused. The crate is built and tested
//! on Linux and type-checked for Windows and macOS; it has not been run on either.
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::{
    error::Error,
    fs,
    io::{self, ErrorKind, Write},
    path::{Component, Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// An open directory, with the path it was reached by (used only in messages).
#[derive(Debug)]
pub(crate) struct Anchor {
    dir: Dir,
    shown: PathBuf,
}

/// What a name inside an [`Anchor`] is, when it is asked for as a directory.
pub(crate) enum Child {
    /// Nothing has that name.
    Absent,
    /// A directory, now open.
    Dir(Anchor),
    /// Something else that is not a symbolic link (a regular file, a FIFO, ...).
    Other,
}

/// What a name inside an [`Anchor`] is, when it is asked for as a file.
pub(crate) enum Opened {
    /// Nothing has that name.
    Absent,
    /// A regular file, open for reading.
    File(Handle),
    /// Something else that is not a symbolic link (a directory, a FIFO, ...).
    Other,
}

/// The identity of an open file: device and inode (or the platform's equivalent).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileId(u64, u64);

impl FileId {
    fn of(meta: &cap_std::fs::Metadata) -> Self {
        Self(MetadataExt::dev(meta), MetadataExt::ino(meta))
    }
}

/// An open regular file with what its handle says about it.
///
/// The identity and the link count are read from the open handle (`fstat`; on Windows the
/// by-handle file information), so they describe the file that will be read or written,
/// whatever its name points at by now.
#[derive(Debug)]
pub(crate) struct Handle {
    /// The open file.
    pub(crate) file: fs::File,
    /// Its identity.
    pub(crate) id: FileId,
    /// How many names (hard links) it has.
    pub(crate) links: u64,
}

impl Handle {
    /// Inspect an open file. `None` when it is not a regular file.
    fn inspect(file: cap_std::fs::File) -> io::Result<Option<Self>> {
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Ok(None);
        }
        Ok(Some(Self {
            id: FileId::of(&meta),
            links: MetadataExt::nlink(&meta),
            file: file.into_std(),
        }))
    }
}

/// Options for opening one existing name: never through a link, and never waiting for the
/// other end of a FIFO or for a device.
fn no_follow() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        // The flag's type differs between platforms; it is a small positive constant on all.
        #[allow(clippy::unnecessary_cast, clippy::cast_possible_wrap)]
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    options
}

/// `name` as one normal path component, or an error: a multi-component name would let the
/// operating system resolve the earlier components itself.
fn single(name: &Path) -> Result<&Path> {
    let mut components = name.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Ok(name),
        _ => Err(format!("{} is not a single file name", name.display()).into()),
    }
}

impl Anchor {
    /// Open the directory at `path`, following links in `path` itself: this is the caller's
    /// chosen starting point. `None` when nothing is there.
    pub(crate) fn ambient(path: &Path) -> Result<Option<Self>> {
        match Dir::open_ambient_dir(path, ambient_authority()) {
            Ok(dir) => Ok(Some(Self {
                dir,
                shown: path.to_path_buf(),
            })),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("cannot open directory {}: {e}", path.display()).into()),
        }
    }

    /// The identity of this directory, read from its open handle.
    pub(crate) fn id(&self) -> Result<FileId> {
        let meta = self
            .dir
            .dir_metadata()
            .map_err(|e| format!("{}: {e}", self.shown.display()))?;
        Ok(FileId::of(&meta))
    }

    /// The path of `name` in this directory, for messages.
    pub(crate) fn shown(&self, name: impl AsRef<Path>) -> PathBuf {
        self.shown.join(name)
    }

    fn link_error(&self, name: &Path) -> Box<dyn Error> {
        format!(
            "{} is a symbolic link; refusing to follow it",
            self.shown(name).display()
        )
        .into()
    }

    /// Metadata of `name` itself. `None` when absent; an error when it is a symbolic link.
    fn kind(&self, name: &Path) -> Result<Option<cap_std::fs::Metadata>> {
        match self.dir.symlink_metadata(single(name)?) {
            Ok(meta) if meta.is_symlink() => Err(self.link_error(name)),
            Ok(meta) => Ok(Some(meta)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", self.shown(name).display()).into()),
        }
    }

    /// Open the directory `name`.
    ///
    /// Fails, naming the path, when `name` is a symbolic link.
    pub(crate) fn dir(&self, name: impl AsRef<Path>) -> Result<Child> {
        let name = name.as_ref();
        match self.kind(name)? {
            None => Ok(Child::Absent),
            Some(meta) if !meta.is_dir() => Ok(Child::Other),
            // The open itself does not follow a link either, so one swapped in since the
            // check above is refused here.
            Some(_) => match self.dir.open_dir_nofollow(name) {
                Ok(dir) => Ok(Child::Dir(Self {
                    dir,
                    shown: self.shown(name),
                })),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(Child::Absent),
                Err(e) => Err(self.reopen_error(name, &e)),
            },
        }
    }

    /// An open that failed after the kind check passed: say so if a link has appeared.
    fn reopen_error(&self, name: &Path, error: &std::io::Error) -> Box<dyn Error> {
        match self.kind(name) {
            Err(link) => link,
            Ok(_) => format!("{}: {error}", self.shown(name).display()).into(),
        }
    }

    /// Open the directory `name`, which must exist.
    pub(crate) fn existing_dir(&self, name: impl AsRef<Path>) -> Result<Self> {
        let name = name.as_ref();
        match self.dir(name)? {
            Child::Dir(dir) => Ok(dir),
            Child::Absent => Err(format!("{} does not exist", self.shown(name).display()).into()),
            Child::Other => Err(self.not_a_directory(name)),
        }
    }

    fn not_a_directory(&self, name: &Path) -> Box<dyn Error> {
        format!("{} is not a directory", self.shown(name).display()).into()
    }

    /// Open the directory `name`, creating it when absent.
    pub(crate) fn dir_or_create(&self, name: impl AsRef<Path>) -> Result<Self> {
        let name = name.as_ref();
        if let Child::Absent = self.dir(name)? {
            match self.dir.create_dir(name) {
                Ok(()) => {}
                // Another writer made it first.
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => {
                    return Err(format!("cannot create {}: {e}", self.shown(name).display()).into());
                }
            }
        }
        self.existing_dir(name)
    }

    /// Open each of `names` in turn below this directory. `None` when one is absent and
    /// `create` is false; with `create`, absent directories are made.
    ///
    /// Fails, naming the path, when a level is a symbolic link or is not a directory.
    pub(crate) fn descend(&self, names: &[&str], create: bool) -> Result<Option<Self>> {
        let mut at: Option<Self> = None;
        for name in names {
            let here = at.as_ref().unwrap_or(self);
            let next = if create {
                here.dir_or_create(name)?
            } else {
                match here.dir(name)? {
                    Child::Dir(dir) => dir,
                    Child::Absent => return Ok(None),
                    Child::Other => return Err(here.not_a_directory(Path::new(name))),
                }
            };
            at = Some(next);
        }
        match at {
            Some(dir) => Ok(Some(dir)),
            None => Ok(Some(Self {
                dir: self.dir.try_clone()?,
                shown: self.shown.clone(),
            })),
        }
    }

    /// Open the regular file `name` for reading.
    ///
    /// Fails, naming the path, when `name` is a symbolic link.
    pub(crate) fn open(&self, name: impl AsRef<Path>) -> Result<Opened> {
        let name = name.as_ref();
        match self.kind(name)? {
            None => Ok(Opened::Absent),
            Some(meta) if !meta.is_file() => Ok(Opened::Other),
            Some(_) => self.open_checked(name, false),
        }
    }

    /// Open `name` without following a link and without blocking, then check on the open
    /// handle that it is a regular file. With `append`, the file is also open for appending.
    fn open_checked(&self, name: &Path, append: bool) -> Result<Opened> {
        let mut options = no_follow();
        options.read(true).append(append);
        match self.dir.open_with(single(name)?, &options) {
            // The handle, not the name, is what gets read: check what was opened.
            Ok(file) => match Handle::inspect(file) {
                Ok(Some(handle)) => Ok(Opened::File(handle)),
                Ok(None) => Ok(Opened::Other),
                Err(e) => Err(format!("{}: {e}", self.shown(name).display()).into()),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Opened::Absent),
            Err(e) => Err(self.reopen_error(name, &e)),
        }
    }

    /// Open the regular file `name` for reading; it must exist.
    pub(crate) fn existing_file(&self, name: impl AsRef<Path>) -> Result<Handle> {
        let name = name.as_ref();
        match self.open(name)? {
            Opened::File(handle) => Ok(handle),
            Opened::Absent => Err(format!("{} does not exist", self.shown(name).display()).into()),
            Opened::Other => {
                Err(format!("{} is not a regular file", self.shown(name).display()).into())
            }
        }
    }

    /// Open the existing regular file `name` for reading and appending.
    ///
    /// `None` when absent. Fails, naming the path, when `name` is a symbolic link or is not
    /// a regular file.
    pub(crate) fn open_append(&self, name: impl AsRef<Path>) -> Result<Option<Handle>> {
        let name = name.as_ref();
        let not_regular = || -> Box<dyn Error> {
            format!("{} is not a regular file", self.shown(name).display()).into()
        };
        match self.kind(name)? {
            None => return Ok(None),
            Some(meta) if !meta.is_file() => return Err(not_regular()),
            Some(_) => {}
        }
        match self.open_checked(name, true)? {
            Opened::File(handle) => Ok(Some(handle)),
            Opened::Absent => Ok(None),
            Opened::Other => Err(not_regular()),
        }
    }

    /// Create the file `name`, which must not exist (not even as a dangling link), open for
    /// appending. The error is the operating system's, so that a caller can tell "already
    /// exists" from the rest.
    pub(crate) fn try_create_new(&self, name: impl AsRef<Path>) -> io::Result<Handle> {
        let invalid = |e: Box<dyn Error>| io::Error::new(ErrorKind::InvalidInput, e.to_string());
        let name = single(name.as_ref()).map_err(invalid)?;
        let mut options = OpenOptions::new();
        options
            .append(true)
            .create_new(true)
            .follow(FollowSymlinks::No);
        Handle::inspect(self.dir.open_with(name, &options)?)?
            .ok_or_else(|| io::Error::other("created something that is not a regular file"))
    }

    /// Create the file `name`, which must not exist, open for appending.
    pub(crate) fn create_new(&self, name: impl AsRef<Path>) -> Result<Handle> {
        let name = name.as_ref();
        self.try_create_new(name)
            .map_err(|e| format!("cannot create {}: {e}", self.shown(name).display()).into())
    }

    /// Create the new file `name` holding `bytes`.
    pub(crate) fn write_new(&self, name: impl AsRef<Path>, bytes: &[u8]) -> Result<()> {
        let name = name.as_ref();
        self.create_new(name)?
            .file
            .write_all(bytes)
            .map_err(|e| format!("cannot write {}: {e}", self.shown(name).display()).into())
    }

    /// Create the directory `name`, which must not exist, and open it.
    pub(crate) fn create_dir(&self, name: impl AsRef<Path>) -> Result<Self> {
        let name = single(name.as_ref())?;
        self.dir
            .create_dir(name)
            .map_err(|e| format!("cannot create {}: {e}", self.shown(name).display()))?;
        self.existing_dir(name)
    }

    /// Remove `name` and, when it is a directory, everything below it. A symbolic link, at
    /// `name` or below it, is removed itself and never followed. Absent is not an error.
    pub(crate) fn remove_tree(&self, name: impl AsRef<Path>) -> Result<()> {
        let name = single(name.as_ref())?;
        let result = match self.dir.symlink_metadata(name) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => Err(e),
            Ok(meta) if meta.is_dir() => self.dir.remove_dir_all(name),
            Ok(_) => self.dir.remove_file_or_symlink(name),
        };
        match result {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                Err(format!("cannot remove {}: {e}", self.shown(name).display()).into())
            }
            _ => Ok(()),
        }
    }

    /// Rename `from` to `to`, both names in this directory.
    pub(crate) fn rename(&self, from: &str, to: &str) -> std::io::Result<()> {
        let invalid =
            |e: Box<dyn Error>| std::io::Error::new(ErrorKind::InvalidInput, e.to_string());
        self.dir.rename(
            single(Path::new(from)).map_err(invalid)?,
            &self.dir,
            single(Path::new(to)).map_err(invalid)?,
        )
    }

    /// Open the directory that holds the last component of `relative` (a `/`-separated path
    /// of normal components), and return it with that last component and the identity of
    /// every directory passed on the way, this one included.
    ///
    /// Every directory on the way must exist; none may be a symbolic link.
    pub(crate) fn parent_of<'a>(&self, relative: &'a str) -> Result<(Self, &'a str, Vec<FileId>)> {
        let (dirs, name) = match relative.rsplit_once('/') {
            Some((dirs, name)) => (dirs.split('/').collect::<Vec<_>>(), name),
            None => (Vec::new(), relative),
        };
        let mut passed = vec![self.id()?];
        let mut at: Option<Self> = None;
        for dir in dirs {
            let next = at.as_ref().unwrap_or(self).existing_dir(dir)?;
            passed.push(next.id()?);
            at = Some(next);
        }
        let parent = match at {
            Some(dir) => dir,
            None => Self {
                dir: self.dir.try_clone()?,
                shown: self.shown.clone(),
            },
        };
        Ok((parent, name, passed))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::tests::Scratch;

    /// A FIFO that appears under a name after the type check must be opened without
    /// waiting for a writer, and refused from what the handle says.
    #[test]
    fn a_fifo_is_opened_without_blocking_and_refused() {
        let s = Scratch::new("gc-fifo");
        let made = std::process::Command::new("mkfifo")
            .arg(s.path("pipe"))
            .status();
        if !made.is_ok_and(|status| status.success()) {
            // No `mkfifo` program here: nothing to open.
            return;
        }
        let dir = Anchor::ambient(&s.0).unwrap().unwrap();
        // By name it is refused before any open.
        assert!(matches!(dir.open("pipe").unwrap(), Opened::Other));
        assert!(dir.existing_file("pipe").is_err());
        assert!(dir.open_append("pipe").is_err());
        // The open that follows the check, reached directly as it would be after a swap:
        // it returns at once, with no writer on the FIFO.
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let read = matches!(
                dir.open_checked(Path::new("pipe"), false),
                Ok(Opened::Other)
            );
            let append = matches!(dir.open_checked(Path::new("pipe"), true), Ok(Opened::Other));
            let _ = done.send(read && append);
        });
        let refused = wait
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("opening a FIFO blocked");
        assert!(refused);
    }
}
