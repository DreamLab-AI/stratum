//! The control directory shared with the pod container (E2.17, E2.18):
//! the pod admin key and the canonical origin.
//!
//! | File | Content |
//! |---|---|
//! | `admin-key` | 32 random bytes as 64 lowercase hex characters, no newline, mode `0600`. Created only when absent, never rewritten, never logged, never served and never backed up. |
//! | `canonical-origin` | `node.canonical_origin` and a newline, mode `0600`, replaced atomically. Written at start and after every committed configuration that sets a non-empty origin. |

use std::fmt;
use std::io;
use std::path::Path;

use zeroize::Zeroizing;

use crate::fsutil::{self, Created, ReadFileError, ReadRules};

/// File name of the pod admin key in the control directory.
pub const ADMIN_KEY_FILE_NAME: &str = "admin-key";

/// File name of the canonical origin in the control directory.
pub const CANONICAL_ORIGIN_FILE_NAME: &str = "canonical-origin";

/// Length of the pod admin key in bytes before hex encoding.
const ADMIN_KEY_BYTES: usize = 32;

/// The pod admin key. Its `Debug` output is redacted and it is zeroised on
/// drop; it is never cloned out of this type except into the one request
/// header that needs it.
pub(crate) struct AdminKey(Zeroizing<String>);

impl AdminKey {
    /// Returns the hex text, for the `x-pod-admin-key` header only.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AdminKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AdminKey(<redacted>)")
    }
}

/// Why the control directory could not be prepared.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ControlError {
    /// The directory could not be created or written.
    #[error("control directory {step} failed")]
    Io {
        /// The step that failed.
        step: &'static str,
        /// The cause.
        #[source]
        source: io::Error,
    },
    /// The existing admin key file is unsafe or unreadable. It is never
    /// replaced.
    #[error("pod admin key file refused")]
    KeyFile(#[source] ReadFileError),
    /// The existing admin key file does not hold 64 lowercase hex
    /// characters. It is never replaced.
    #[error("pod admin key file is malformed")]
    KeyMalformed,
}

/// Creates the control directory if needed and returns the pod admin key,
/// creating it (exclusively, mode `0600`) only if it is absent.
pub(crate) fn prepare_admin_key(control_dir: &Path) -> Result<AdminKey, ControlError> {
    fsutil::create_dir_all(control_dir).map_err(|source| ControlError::Io {
        step: "creation",
        source,
    })?;
    let mut raw = Zeroizing::new([0u8; ADMIN_KEY_BYTES]);
    getrandom::fill(raw.as_mut_slice()).map_err(|_| ControlError::Io {
        step: "key generation",
        source: io::Error::other("random source failed"),
    })?;
    let fresh = Zeroizing::new(hex::encode(raw.as_slice()));
    match fsutil::create_exclusive(control_dir, ADMIN_KEY_FILE_NAME, fresh.as_bytes()) {
        Ok(Created::Written) => {
            tracing::info!("pod admin key created");
        }
        Ok(Created::AlreadyExists) => {}
        Err(source) => {
            return Err(ControlError::Io {
                step: "key creation",
                source,
            })
        }
    }
    read_admin_key(control_dir)
}

/// Reads the admin key, accepting one trailing newline.
fn read_admin_key(control_dir: &Path) -> Result<AdminKey, ControlError> {
    let rules = ReadRules {
        owner_only: true,
        max_len: 128,
    };
    let bytes = Zeroizing::new(
        fsutil::read_regular(&control_dir.join(ADMIN_KEY_FILE_NAME), rules)
            .map_err(ControlError::KeyFile)?,
    );
    let text = std::str::from_utf8(&bytes).map_err(|_| ControlError::KeyMalformed)?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    let well_formed = text.len() == ADMIN_KEY_BYTES * 2
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !well_formed {
        return Err(ControlError::KeyMalformed);
    }
    Ok(AdminKey(Zeroizing::new(text.to_owned())))
}

/// Writes `origin` and a newline to `canonical-origin`, atomically. Does
/// nothing for an empty origin.
pub(crate) fn write_canonical_origin(control_dir: &Path, origin: &str) -> io::Result<()> {
    if origin.is_empty() {
        return Ok(());
    }
    let wanted = format!("{origin}\n");
    let path = control_dir.join(CANONICAL_ORIGIN_FILE_NAME);
    if std::fs::read(&path).is_ok_and(|current| current == wanted.as_bytes()) {
        return Ok(());
    }
    fsutil::write_atomic(control_dir, CANONICAL_ORIGIN_FILE_NAME, wanted.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::{prepare_admin_key, write_canonical_origin, ControlError, ADMIN_KEY_FILE_NAME};

    #[test]
    fn admin_key_is_created_once_and_never_rewritten() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("temporary directory");
        let control = dir.path().join("control");
        let first = prepare_admin_key(&control).expect("created");
        let path = control.join(ADMIN_KEY_FILE_NAME);
        let mode = std::fs::metadata(&path).expect("stat").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "owner-only");
        let text = std::fs::read_to_string(&path).expect("read");
        assert_eq!(text.len(), 64, "64 hex characters, no newline");
        assert_eq!(text, first.expose(), "the key returned is the file's");
        let second = prepare_admin_key(&control).expect("loaded");
        assert_eq!(second.expose(), first.expose(), "never rewritten");
        assert!(
            !format!("{first:?}").contains(first.expose()),
            "debug redacted"
        );
    }

    #[test]
    fn malformed_admin_key_is_refused_not_replaced() {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;

        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join(ADMIN_KEY_FILE_NAME);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .expect("create");
        file.write_all(b"not-a-key").expect("write");
        assert!(
            matches!(
                prepare_admin_key(dir.path()),
                Err(ControlError::KeyMalformed)
            ),
            "refused"
        );
        assert_eq!(
            std::fs::read(&path).expect("read"),
            b"not-a-key",
            "untouched"
        );
    }

    #[test]
    fn canonical_origin_is_written_with_a_newline() {
        let dir = tempfile::tempdir().expect("temporary directory");
        write_canonical_origin(dir.path(), "").expect("empty is a no-op");
        assert!(
            !dir.path().join("canonical-origin").exists(),
            "nothing for empty"
        );
        write_canonical_origin(dir.path(), "https://stratum.example").expect("write");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("canonical-origin")).expect("read"),
            "https://stratum.example\n",
            "origin and newline"
        );
    }
}
