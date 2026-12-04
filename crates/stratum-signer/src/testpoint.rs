//! Named points at the keystore's write boundaries, for tests.
//!
//! In a normal build `point` does nothing and compiles away. In the
//! crate's own unit tests a named point can be made to fail with an
//! injected I/O error (`fail`, thread-local, so tests running in parallel
//! do not disturb each other), or to kill the process with `SIGKILL` when
//! it is reached (`KILL_ENV`, read in a child process the test
//! re-executes), which leaves the directory as a crash at that boundary
//! leaves it and writes no core. It proves the order of the operations, not
//! that a sync reached the disk: the page cache survives a process kill.

/// Passes the named point. Never fails outside the crate's unit tests.
#[cfg(not(test))]
#[inline]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the unit-test build injects failures through the same signature"
)]
pub(crate) fn point(_name: &'static str) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
pub(crate) use armed::*;

#[cfg(test)]
mod armed {
    use std::cell::RefCell;
    use std::io;
    use std::os::unix::process::ExitStatusExt as _;
    use std::path::Path;
    use std::process::Command;

    /// The environment variable naming the point at which a re-executed
    /// test process kills itself.
    pub(crate) const KILL_ENV: &str = "STRATUM_SIGNER_TEST_KILL_AT";

    /// The environment variable carrying the directory a re-executed test
    /// process works in.
    pub(crate) const DIR_ENV: &str = "STRATUM_SIGNER_TEST_DIR";

    thread_local! {
        /// Points armed to fail, each with how many more times it fails.
        static FAILING: RefCell<Vec<(&'static str, u32)>> = const { RefCell::new(Vec::new()) };
    }

    /// Passes the named point: kills the process with `SIGKILL` if
    /// [`KILL_ENV`] names it, and fails if [`fail`] armed it on this
    /// thread.
    pub(crate) fn point(name: &'static str) -> io::Result<()> {
        if std::env::var_os(KILL_ENV).is_some_and(|at| at == name) {
            let _ = rustix::process::kill_process(
                rustix::process::getpid(),
                rustix::process::Signal::KILL,
            );
            // Not reached: SIGKILL cannot be caught. A fallback all the same.
            std::process::abort();
        }
        FAILING.with(|failing| {
            let mut failing = failing.borrow_mut();
            match failing.iter_mut().find(|(armed, _)| *armed == name) {
                Some((_, left)) if *left > 0 => {
                    *left -= 1;
                    Err(io::Error::other(format!("injected failure at {name}")))
                }
                _ => Ok(()),
            }
        })
    }

    /// Makes the named point fail the next `times` times on this thread
    /// (`u32::MAX` for always).
    pub(crate) fn fail(name: &'static str, times: u32) {
        FAILING.with(|failing| {
            let mut failing = failing.borrow_mut();
            failing.retain(|(armed, _)| *armed != name);
            failing.push((name, times));
        });
    }

    /// Disarms every point on this thread.
    pub(crate) fn clear() {
        FAILING.with(|failing| failing.borrow_mut().clear());
    }

    /// The directory this process was re-executed to work in, if it was.
    pub(crate) fn child_dir() -> Option<std::path::PathBuf> {
        std::env::var_os(KILL_ENV)?;
        std::env::var_os(DIR_ENV).map(Into::into)
    }

    /// Re-executes this test binary to run only `test` in `dir`, killed at
    /// `point`, and asserts that it was killed there.
    ///
    /// # Panics
    ///
    /// Panics if the child cannot be run or ends any way but by `SIGKILL`.
    pub(crate) fn run_killed_at(test: &str, point: &str, dir: &Path) {
        let output = Command::new(std::env::current_exe().expect("the test binary"))
            .args([test, "--exact", "--nocapture", "--test-threads=1"])
            .env(KILL_ENV, point)
            .env(DIR_ENV, dir)
            .output()
            .expect("run the child");
        assert_eq!(
            output.status.signal(),
            Some(rustix::process::Signal::KILL.as_raw()),
            "the child ran to {point} and was killed there: {:?}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout)
        );
    }
}
