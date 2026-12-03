//! The single-use bootstrap token file (`<state_dir>/bootstrap-token`).
//!
//! The file holds 64 lowercase hex characters and a newline, mode `0600`.
//! The token presented in the `Stratum-Bootstrap-Token` header is those 64
//! ASCII characters. The store keeps only its SHA-256 and compares in
//! constant time; this module never logs, returns or formats the token.

use std::fmt;
use std::io;
use std::path::Path;

use stratum_node_core::UnixTime;
use stratum_store::{Store, TokenError};
use zeroize::Zeroizing;

use crate::fsutil::{self, Created, ReadFileError, ReadRules};

/// File name of the bootstrap token inside the state directory.
pub const BOOTSTRAP_TOKEN_FILE_NAME: &str = "bootstrap-token";

/// Number of random bytes in a token; the file holds twice as many hex
/// characters.
const TOKEN_BYTES: usize = 32;

/// Length of the file: 64 hex characters and a newline.
const TOKEN_FILE_LEN: u64 = 65;

/// Why the bootstrap token could not be prepared at start-up.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TokenFileError {
    /// An existing token file is unsafe or unreadable.
    #[error("bootstrap token file is unusable: {0}")]
    Unreadable(#[source] ReadFileError),
    /// An existing token file does not hold 64 lowercase hex characters and
    /// a newline.
    #[error("bootstrap token file is malformed")]
    Malformed,
    /// The token file could not be written or removed.
    #[error("bootstrap token file could not be written")]
    Io(#[source] io::Error),
    /// The store refused the token.
    #[error("bootstrap token could not be recorded")]
    Store(#[source] TokenError),
    /// The store could not be read.
    #[error("store could not be read")]
    Database(#[source] stratum_store::DatabaseError),
}

/// A bootstrap token held in memory; zeroised on drop, never displayed.
struct Token(Zeroizing<String>);

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

impl Token {
    fn generate() -> io::Result<Self> {
        Ok(Self(Zeroizing::new(fsutil::random_hex(TOKEN_BYTES)?)))
    }

    fn file_bytes(&self) -> Zeroizing<Vec<u8>> {
        let mut bytes = Zeroizing::new(Vec::with_capacity(self.0.len() + 1));
        bytes.extend_from_slice(self.0.as_bytes());
        bytes.push(b'\n');
        bytes
    }

    fn parse(bytes: &[u8]) -> Result<Self, TokenFileError> {
        let Some(hex) = bytes.strip_suffix(b"\n") else {
            return Err(TokenFileError::Malformed);
        };
        let valid = hex.len() == TOKEN_BYTES * 2
            && hex
                .iter()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b));
        if !valid {
            return Err(TokenFileError::Malformed);
        }
        let text = std::str::from_utf8(hex).map_err(|_| TokenFileError::Malformed)?;
        Ok(Self(Zeroizing::new(text.to_owned())))
    }
}

fn read(state_dir: &Path) -> Result<Option<Token>, TokenFileError> {
    let rules = ReadRules {
        owner_only: true,
        max_len: TOKEN_FILE_LEN,
    };
    match fsutil::read_regular(&state_dir.join(BOOTSTRAP_TOKEN_FILE_NAME), rules) {
        Ok(bytes) => {
            let bytes = Zeroizing::new(bytes);
            Token::parse(&bytes).map(Some)
        }
        Err(ReadFileError::Missing) => Ok(None),
        Err(err) => Err(TokenFileError::Unreadable(err)),
    }
}

/// Makes sure that, while no administrator is bound, a token file exists and
/// the store holds its digest; once one is bound, removes any stale file.
///
/// The file is the source of truth for the token: an existing well-formed
/// file is (re)installed, so a crash between writing it and recording it,
/// or two controllers starting together, converge on one token. A missing
/// file gets a fresh token, created exclusively.
pub(crate) fn ensure(
    store: &mut Store,
    state_dir: &Path,
    now: UnixTime,
) -> Result<(), TokenFileError> {
    if store
        .administrator()
        .map_err(TokenFileError::Database)?
        .is_some()
    {
        return remove(state_dir).map_err(TokenFileError::Io);
    }
    let token = if let Some(existing) = read(state_dir)? {
        existing
    } else {
        let fresh = Token::generate().map_err(TokenFileError::Io)?;
        match fsutil::create_exclusive(state_dir, BOOTSTRAP_TOKEN_FILE_NAME, &fresh.file_bytes())
            .map_err(TokenFileError::Io)?
        {
            Created::Written => {
                tracing::info!("bootstrap token file written");
                fresh
            }
            Created::AlreadyExists => read(state_dir)?.ok_or(TokenFileError::Malformed)?,
        }
    };
    install(store, state_dir, &token, now)
}

/// Records `token`'s digest in the store. If an administrator was bound
/// since [`ensure`] checked (another controller completed a claim and
/// removed the file in between, after which this one wrote a fresh file),
/// the store refuses with `AlreadyBound`; the token file is then stale and
/// is removed, with the directory synced, before reporting success, so no
/// token file outlives the binding (round 3 review A12).
fn install(
    store: &mut Store,
    state_dir: &Path,
    token: &Token,
    now: UnixTime,
) -> Result<(), TokenFileError> {
    match store.install_bootstrap_token(token.0.as_bytes(), now) {
        Ok(_) => Ok(()),
        Err(TokenError::AlreadyBound) => {
            tracing::info!("administrator bound while preparing bootstrap; token file discarded");
            remove(state_dir).map_err(TokenFileError::Io)
        }
        Err(err) => Err(TokenFileError::Store(err)),
    }
}

/// Removes the token file if present and syncs the directory.
pub(crate) fn remove(state_dir: &Path) -> io::Result<()> {
    match std::fs::remove_file(state_dir.join(BOOTSTRAP_TOKEN_FILE_NAME)) {
        Ok(()) => {
            tracing::info!("bootstrap token file removed");
            fsutil::sync_dir(state_dir)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use stratum_node_core::{NostrSecretKey, UnixTime};
    use stratum_store::Store;

    use super::{install, read, Token, BOOTSTRAP_TOKEN_FILE_NAME};
    use crate::fsutil::{self, Created};

    /// A12: a controller that wrote a fresh token file and then finds the
    /// node bound (a racing claim completed in between) removes the file.
    /// Before the fix `AlreadyBound` was treated as success and the file
    /// stayed behind.
    #[test]
    fn token_written_after_a_racing_claim_is_removed() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let state = dir.path();
        let mut store = Store::open(state.join("stratum.db")).expect("store");
        // The racing claim, as it leaves the database: an administrator row
        // (written directly, with foreign keys off so no revision is needed).
        let admin = NostrSecretKey::from_hex(
            "b7e151628aed2a6abf7158809cf4f3c762e7160f38b4da56a784d9045190cfef",
        )
        .expect("BIP-340 vector key 1")
        .public();
        let conn = rusqlite::Connection::open(state.join("stratum.db")).expect("sqlite");
        conn.pragma_update(None, "foreign_keys", false)
            .expect("foreign keys off");
        conn.execute(
            "INSERT INTO administrator (id, did, bound_at, revision) VALUES (1, ?1, 0, 1)",
            [admin.to_string()],
        )
        .expect("bind");
        drop(conn);
        // The losing controller had seen no administrator and no file, and
        // wrote a fresh token.
        let fresh = Token::generate().expect("token");
        assert_eq!(
            fsutil::create_exclusive(state, BOOTSTRAP_TOKEN_FILE_NAME, &fresh.file_bytes())
                .expect("write"),
            Created::Written,
            "fresh token file written"
        );
        install(&mut store, state, &fresh, UnixTime::from_secs(1)).expect("install");
        assert!(
            !state.join(BOOTSTRAP_TOKEN_FILE_NAME).exists(),
            "no token file once bound"
        );
        assert!(read(state).expect("read").is_none(), "nothing left to read");
    }

    #[test]
    fn token_debug_is_redacted() {
        let text = "ab".repeat(32);
        let token = Token::parse(format!("{text}\n").as_bytes()).expect("well-formed token parses");
        let shown = format!("{token:?}");
        assert!(
            !shown.contains(&text),
            "token text absent from Debug: {shown}"
        );
        assert!(shown.contains("redacted"), "Debug says redacted: {shown}");
    }

    #[test]
    fn malformed_token_files_are_refused() {
        for bad in [&b"ab\n"[..], &[b'g'; 65][..], &[b'a'; 64][..], b"AB"] {
            assert!(Token::parse(bad).is_err(), "refused: {bad:?}");
        }
    }
}
