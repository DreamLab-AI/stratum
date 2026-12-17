//! The start gate: a launcher that holds a job's original command until the
//! runner releases the container (issue 129).
//!
//! The runner creates a held job with this program as the container's
//! entrypoint and the image's own entrypoint and command as its arguments.
//! The program does nothing until the file [`RELEASE_MARKER`] exists in
//! [`RELEASE_DIR`], a directory the runner mounts read-only from a host
//! directory only the runner writes. It then replaces itself with the
//! command (`exec`, searching `PATH`), so the payload is the container's
//! first process and no shell is involved. Until the marker exists it never
//! exits by itself: an exit code is never produced by the gate alone, and a
//! container the runner kills while it is held ends without having run any
//! payload code.
//!
//! The directory is a constant of the shipped binary. The job controls its
//! environment and the image controls the command line, so neither can name
//! another place for the marker.
//!
//! # Examples
//!
//! ```
//! use std::ffi::OsString;
//!
//! // With the marker present and no command, the gate exits with 127.
//! let dir = std::env::temp_dir().join("stratum-start-gate-doc");
//! std::fs::create_dir_all(&dir)?;
//! std::fs::write(dir.join(stratum_start_gate::RELEASE_MARKER), b"")?;
//! let command: Vec<OsString> = Vec::new();
//! assert_eq!(stratum_start_gate::run(&dir, &command), 127);
//! # std::fs::remove_dir_all(&dir)?;
//! # Ok::<(), std::io::Error>(())
//! ```

use std::ffi::OsString;
use std::io::ErrorKind;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Where the container sees the lease's release directory.
pub const RELEASE_DIR: &str = "/.stratum/release";

/// The name of the file whose presence releases the job.
pub const RELEASE_MARKER: &str = "go";

/// How often the gate looks for the marker.
pub const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// The exit code when there is no command to run or it cannot be found.
pub const EXIT_NOT_FOUND: u8 = 127;

/// The exit code when the command exists and cannot be run.
pub const EXIT_NOT_EXECUTABLE: u8 = 126;

/// Returns `true` when the marker exists in `dir`.
///
/// # Examples
///
/// ```
/// let dir = std::env::temp_dir().join("stratum-start-gate-is-released");
/// std::fs::create_dir_all(&dir)?;
/// assert!(!stratum_start_gate::is_released(&dir));
/// std::fs::write(dir.join(stratum_start_gate::RELEASE_MARKER), b"")?;
/// assert!(stratum_start_gate::is_released(&dir));
/// # std::fs::remove_dir_all(&dir)?;
/// # Ok::<(), std::io::Error>(())
/// ```
pub fn is_released(dir: &Path) -> bool {
    std::fs::metadata(dir.join(RELEASE_MARKER)).is_ok()
}

/// Blocks until [`is_released`] holds for `dir`, polling every
/// [`POLL_INTERVAL`]. It never gives up.
pub fn wait_for_release(dir: &Path) {
    while !is_released(dir) {
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Holds until `dir` holds the marker, then replaces this process with
/// `command[0]`, found on `PATH`, with `command[1..]` as its arguments.
///
/// It returns only when the command cannot be run, and then with the exit
/// code the caller should use: [`EXIT_NOT_FOUND`] for an empty command or a
/// missing program, [`EXIT_NOT_EXECUTABLE`] for any other failure.
pub fn run(dir: &Path, command: &[OsString]) -> u8 {
    wait_for_release(dir);
    let Some((program, arguments)) = command.split_first() else {
        return EXIT_NOT_FOUND;
    };
    let error = Command::new(program).args(arguments).exec();
    match error.kind() {
        ErrorKind::NotFound => EXIT_NOT_FOUND,
        _ => EXIT_NOT_EXECUTABLE,
    }
}
