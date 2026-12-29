//! Two habits the add-on commands share.
//!
//! **Opening a file somebody named.** A plain open of a named pipe that
//! nobody writes to never returns, and a look at the name first does not
//! help when the name is given to something else before the open. [`open`]
//! opens without blocking and checks what it opened. [`read`] and
//! [`read_to_string`] are that, read whole; [`open_dir`] is for a directory.
//! They follow symbolic links, as [`File::open`] does: a caller that refuses
//! links, or limits the size, still does so itself. [`create`] is the same
//! for a file to be written.
//!
//! **Printing.** `println!` and `eprintln!` panic when they cannot write, so
//! a full disk or a reader that has gone away (`| head`) ends a command with
//! status 101. [`outln!`] and [`out!`] return the failure instead, and
//! [`errln!`] and [`err!`] drop it: a complaint that cannot be written must
//! not change the exit status.
//!
//! ```
//! use stratum_safe_io::{errln, outln};
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     # let path = std::env::temp_dir().join(format!("safe-io-doc-{}", std::process::id()));
//!     # std::fs::write(&path, "two words")?;
//!     let text = stratum_safe_io::read_to_string(&path)?;
//!     outln!("{} bytes", text.len())?;
//!     errln!("done");
//!     # std::fs::remove_file(&path)?;
//!     Ok(())
//! }
//! ```

#[cfg(any(test, feature = "probe"))]
pub mod probe;

use std::{
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Read as _, Write as _},
    path::Path,
};

/// Open a regular file for reading, and refuse anything else without waiting.
///
/// # Errors
///
/// The error of the look or the open, or [`io::ErrorKind::InvalidInput`]
/// with the words "not a regular file".
pub fn open(path: impl AsRef<Path>) -> io::Result<File> {
    let path = path.as_ref();
    // Looked at before it is opened, because opening a device can have an
    // effect. What counts is the look at the opened file.
    regular(&fs::metadata(path)?)?;
    open_unseen(path)
}

/// The open itself, for a name that may no longer be what it was.
fn open_unseen(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        flags(&mut options, OFlags::NONBLOCK | OFlags::NOCTTY);
    }
    let file = options.read(true).open(path)?;
    regular(&file.metadata()?)?;
    Ok(file)
}

/// Open a file for writing as [`File::create`] does, but refuse without
/// waiting when something other than a regular file has the name. A file
/// that is there keeps its identity and its permissions and loses its
/// contents.
///
/// # Errors
///
/// The error of the look or the open, or [`io::ErrorKind::InvalidInput`]
/// with the words "not a regular file". A pipe put there after the look
/// gives that error or, when nobody reads from it, the system's own.
pub fn create(path: impl AsRef<Path>) -> io::Result<File> {
    let path = path.as_ref();
    match fs::metadata(path) {
        Ok(meta) => regular(&meta)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    create_unseen(path)
}

/// The open itself, as in [`open_unseen`].
fn create_unseen(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        flags(&mut options, OFlags::NONBLOCK | OFlags::NOCTTY);
    }
    // Truncating does nothing to a pipe or a device.
    let options = options.write(true).create(true).truncate(true);
    let file = options.open(path)?;
    regular(&file.metadata()?)?;
    Ok(file)
}

fn regular(meta: &fs::Metadata) -> io::Result<()> {
    if meta.is_file() {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "not a regular file",
    ))
}

#[cfg(unix)]
fn flags(options: &mut OpenOptions, flags: rustix::fs::OFlags) {
    use std::os::unix::fs::OpenOptionsExt as _;
    options.custom_flags(flags.bits().cast_signed());
}

/// Read a regular file whole, as [`std::fs::read`] does, opened by [`open`].
///
/// # Errors
///
/// As [`open`], or the error of the read.
pub fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open(path)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Read a regular file as UTF-8, as [`std::fs::read_to_string`] does, opened
/// by [`open`].
///
/// # Errors
///
/// As [`read`], or [`io::ErrorKind::InvalidData`] when it is not UTF-8.
pub fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
    let mut text = String::new();
    open(path)?.read_to_string(&mut text)?;
    Ok(text)
}

/// Open a directory, to lock it or to open names below it. Anything else is
/// refused without waiting.
///
/// # Errors
///
/// The error of the open; [`io::ErrorKind::NotADirectory`] on Unix when the
/// name is not a directory.
pub fn open_dir(path: impl AsRef<Path>) -> io::Result<File> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        flags(&mut options, OFlags::NONBLOCK | OFlags::DIRECTORY);
    }
    options.read(true).open(path)
}

/// Standard output could not be written.
#[derive(Debug)]
pub struct Unwritten(io::Error);

impl Unwritten {
    /// What went wrong: [`io::ErrorKind::BrokenPipe`] when the reader has
    /// gone away.
    #[must_use]
    pub fn kind(&self) -> io::ErrorKind {
        self.0.kind()
    }
}

impl fmt::Display for Unwritten {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cannot write to standard output: {}", self.0)
    }
}

impl std::error::Error for Unwritten {}

/// For the commands whose errors are sentences.
impl From<Unwritten> for String {
    fn from(error: Unwritten) -> Self {
        error.to_string()
    }
}

/// Write to standard output and flush it. Use [`out!`] or [`outln!`].
///
/// # Errors
///
/// [`Unwritten`] when the text could not be written.
pub fn write_out(text: fmt::Arguments<'_>) -> Result<(), Unwritten> {
    let mut out = io::stdout().lock();
    out.write_fmt(text)
        .and_then(|()| out.flush())
        .map_err(Unwritten)
}

/// Write to standard error and ignore a failure. Use [`err!`] or [`errln!`].
pub fn write_err(text: fmt::Arguments<'_>) {
    let _ = io::stderr().lock().write_fmt(text);
}

/// `print!` that returns [`Unwritten`] instead of panicking.
#[macro_export]
macro_rules! out {
    ($($text:tt)*) => { $crate::write_out(::std::format_args!($($text)*)) };
}

/// `println!` that returns [`Unwritten`] instead of panicking.
#[macro_export]
macro_rules! outln {
    () => { $crate::write_out(::std::format_args!("\n")) };
    ($($text:tt)*) => {
        $crate::write_out(::std::format_args!("{}\n", ::std::format_args!($($text)*)))
    };
}

/// `eprint!` that does nothing when standard error cannot be written.
#[macro_export]
macro_rules! err {
    ($($text:tt)*) => { $crate::write_err(::std::format_args!($($text)*)) };
}

/// `eprintln!` that does nothing when standard error cannot be written.
#[macro_export]
macro_rules! errln {
    ($($text:tt)*) => {
        $crate::write_err(::std::format_args!("{}\n", ::std::format_args!($($text)*)))
    };
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread, time::Duration};

    /// What `job` returns, or a panic when it has not returned in 20 seconds.
    fn promptly<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> T {
        let (done, wait) = mpsc::channel();
        thread::spawn(move || done.send(job()));
        wait.recv_timeout(Duration::from_secs(20))
            .expect("the open waited for a writer")
    }

    /// The case a look at the name cannot catch: the name has become a pipe
    /// by the time it is opened.
    #[test]
    fn a_pipe_put_there_after_the_look_is_not_waited_for() {
        let pipe = probe::Fifo::new("late");
        let path = pipe.path().to_owned();
        let error = promptly(move || open_unseen(&path)).unwrap_err();
        assert_eq!(error.to_string(), "not a regular file");
    }

    #[test]
    fn a_pipe_is_not_waited_for_when_it_is_to_be_written() {
        let pipe = probe::Fifo::new("late");
        let path = pipe.path().to_owned();
        let error = promptly(move || create(path)).unwrap_err();
        assert_eq!(error.to_string(), "not a regular file");
        // Put there after the look, without a reader and then with one.
        let path = pipe.path().to_owned();
        promptly(move || create_unseen(&path)).unwrap_err();
        let reader = OpenOptions::new().read(true).write(true).open(pipe.path());
        let path = pipe.path().to_owned();
        let error = promptly(move || create_unseen(&path)).unwrap_err();
        assert_eq!(error.to_string(), "not a regular file");
        drop(reader);
    }

    #[test]
    fn a_file_is_created_or_overwritten_in_place() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let unused = probe::Fifo::new("unused");
        let (file, link) = (unused.dir().join("file"), unused.dir().join("link"));
        std::os::unix::fs::symlink(&file, &link).unwrap();
        // Through a link that leads nowhere yet, as `File::create`.
        create(&link).unwrap().write_all(b"a long text").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let before = fs::metadata(&file).unwrap();
        create(&link).unwrap().write_all(b"short").unwrap();
        let after = fs::metadata(&file).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"short");
        assert_eq!((before.ino(), before.mode()), (after.ino(), after.mode()));
    }

    #[test]
    fn only_a_regular_file_is_opened_and_only_a_directory_by_open_dir() {
        let pipe = probe::Fifo::new("named");
        for path in [pipe.path(), pipe.dir(), Path::new("/dev/zero")] {
            let path = path.to_owned();
            let error = promptly(move || read(path)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
        let path = pipe.path().to_owned();
        let error = promptly(move || open_dir(path)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotADirectory);
        open_dir(pipe.dir()).unwrap();

        let file = pipe.dir().join("file");
        fs::write(&file, "text").unwrap();
        std::os::unix::fs::symlink(&file, pipe.dir().join("link")).unwrap();
        assert_eq!(read_to_string(pipe.dir().join("link")).unwrap(), "text");
        let absent = open(pipe.dir().join("absent")).unwrap_err();
        assert_eq!(absent.kind(), io::ErrorKind::NotFound);
    }
}
