//! For tests, behind the feature `probe`: named pipes, streams that cannot be written,
//! and a time limit, so that a command that blocks fails its test instead of
//! hanging it. Every function here panics when what it asserts is not so.

use std::{
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::{Duration, Instant},
};

/// How long a command under test may take.
const LIMIT: Duration = Duration::from_secs(20);

/// A named pipe that nobody writes to, alone in a directory of its own. The
/// directory is removed when this is dropped.
pub struct Fifo {
    dir: PathBuf,
    path: PathBuf,
}

impl Fifo {
    /// Make a pipe called `name`.
    #[must_use]
    pub fn new(name: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "safe-io-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).expect("a new directory");
        let path = dir.join(name);
        let made = Command::new("mkfifo").arg(&path).status();
        assert!(made.expect("run mkfifo").success());
        Self { dir, path }
    }

    /// The pipe.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The directory it is in.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Fifo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A stream that refuses every byte.
#[must_use]
pub fn full() -> Stdio {
    let device = fs::OpenOptions::new().write(true).open("/dev/full");
    device.expect("/dev/full").into()
}

/// A pipe whose reader has gone away.
#[must_use]
pub fn unread() -> Stdio {
    std::io::pipe().expect("a pipe").1.into()
}

/// Run `command` with nothing on standard input and return its exit status
/// (`None` for a signal) and what it wrote to standard error, if `stderr` is
/// [`Stdio::piped`].
pub fn run(command: &mut Command, stdout: Stdio, stderr: Stdio) -> (Option<i32>, String) {
    command.stdin(Stdio::null()).stdout(stdout).stderr(stderr);
    let mut child = command.spawn().expect("start the command");
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait for the command") {
            break status;
        }
        if start.elapsed() > LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{command:?} was still running after {LIMIT:?}");
        }
        thread::sleep(Duration::from_millis(5));
    };
    let mut said = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        stderr.read_to_string(&mut said).expect("UTF-8");
    }
    (status.code(), said)
}

/// `command`, given a named pipe, ends in time with status `code` and a
/// sentence that has `says` in it.
pub fn refuses(command: &mut Command, code: i32, says: &str) {
    let (status, said) = run(command, Stdio::null(), Stdio::piped());
    assert_eq!(status, Some(code), "{command:?}: {said}");
    assert!(said.contains(says), "{command:?}: {said}");
}

/// `command` ends with status `code` when standard error is full and when
/// nobody reads it.
pub fn keeps_status(command: &mut Command, code: i32) {
    for stderr in [full(), unread()] {
        assert_eq!(
            run(command, Stdio::null(), stderr).0,
            Some(code),
            "{command:?}"
        );
    }
}

/// `command`, which would succeed, ends with status `code` and says why when
/// standard output is full and when nobody reads it.
pub fn reports_lost_output(command: &mut Command, code: i32) {
    for stdout in [full(), unread()] {
        let (status, said) = run(command, stdout, Stdio::piped());
        assert_eq!(status, Some(code), "{command:?}: {said}");
        assert!(said.contains("standard output"), "{command:?}: {said}");
    }
}
