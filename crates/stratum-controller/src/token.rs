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
    match store.install_bootstrap_token(token.0.as_bytes(), now) {
        Ok(_) | Err(TokenError::AlreadyBound) => Ok(()),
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
    use super::Token;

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
