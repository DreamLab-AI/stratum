//! The pod admin key read from the `admin-key` control file.

use std::fmt;

use zeroize::Zeroizing;

/// Length of the admin key in hex characters (32 bytes).
pub const ADMIN_KEY_HEX_LEN: usize = 64;

/// The pod admin key: exactly 64 lowercase hex characters.
///
/// The text is wiped from memory when the value is dropped, and `Debug`
/// prints `AdminKey(<redacted>)`, so the key cannot reach a log through a
/// stray `{:?}`. There is no `Display`; [`AdminKey::expose`] is the only way
/// to read it.
///
/// # Examples
///
/// ```
/// use stratum_pod_launch::AdminKey;
///
/// let key = AdminKey::from_file_contents(format!("{}\n", "ab".repeat(32)).as_bytes())?;
/// assert_eq!(format!("{key:?}"), "AdminKey(<redacted>)");
/// assert_eq!(key.expose().len(), 64);
/// # Ok::<(), stratum_pod_launch::AdminKeyError>(())
/// ```
pub struct AdminKey(Zeroizing<String>);

/// Why an admin key was refused.
///
/// No variant carries any character of the refused text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AdminKeyError {
    /// The key, after at most one trailing newline is removed, is not 64
    /// characters long.
    #[error("the admin key must be 64 characters, found {len}")]
    Length {
        /// The length found, in bytes.
        len: usize,
    },
    /// The key contains a character other than `0`-`9` and `a`-`f`.
    #[error("the admin key must be lowercase hex")]
    NotLowercaseHex,
}

impl AdminKey {
    /// Parses the contents of the `admin-key` control file: 64 lowercase hex
    /// characters, optionally followed by one newline.
    ///
    /// # Errors
    ///
    /// Returns [`AdminKeyError::Length`] if the key is not 64 characters and
    /// [`AdminKeyError::NotLowercaseHex`] if it holds any other character,
    /// including uppercase hex or a carriage return.
    pub fn from_file_contents(contents: &[u8]) -> Result<Self, AdminKeyError> {
        let body = contents.strip_suffix(b"\n").unwrap_or(contents);
        if body.len() != ADMIN_KEY_HEX_LEN {
            return Err(AdminKeyError::Length { len: body.len() });
        }
        if !body
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
        {
            return Err(AdminKeyError::NotLowercaseHex);
        }
        let mut text = Zeroizing::new(String::with_capacity(ADMIN_KEY_HEX_LEN));
        text.extend(body.iter().map(|&b| char::from(b)));
        Ok(Self(text))
    }

    /// The key as text. The caller must not log or print it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AdminKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AdminKey(<redacted>)")
    }
}
