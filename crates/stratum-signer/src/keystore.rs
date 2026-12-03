//! The keystore file: its versioned text format and exclusive, atomic creation.

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use stratum_node_core::{DidNostr, NostrSecretKey, ParseKeyError};
use zeroize::Zeroizing;

/// The name of the keystore file inside the caller's state directory.
pub const KEYSTORE_FILE_NAME: &str = "node-key";

/// The keystore format version this crate writes and the newest it reads.
///
/// A file naming a higher version is refused with
/// [`KeystoreFormatError::UnsupportedVersion`] rather than guessed at.
pub const KEYSTORE_FORMAT_VERSION: u32 = 1;

/// The key suite of every key this crate holds: a secp256k1 secret used for
/// BIP-340 Schnorr signatures, as `did:nostr` requires.
pub const KEY_SUITE: &str = "secp256k1-bip340";

/// The fixed start of the header line, before the version number.
const HEADER_PREFIX: &str = "stratum-keystore v";

/// The longest keystore file accepted. A version 1 file is 102 bytes; the
/// slack allows a longer suite name in the header of a future version to be
/// reported as such rather than as malformed.
const MAX_KEYSTORE_LEN: usize = 512;

/// How many times key generation draws fresh randomness when the 32 bytes
/// fall outside the secp256k1 scalar range. One retry is already
/// vanishingly rare; the bound stops a broken random source from looping.
const MAX_KEYGEN_ATTEMPTS: usize = 16;

/// Permission bits a keystore file may carry: owner read and write.
const ALLOWED_MODE_BITS: u32 = 0o600;

/// The secret key in two forms: raw bytes for export, and the parsed signing
/// key from `stratum-node-core`, which deliberately offers no export.
pub(crate) struct KeyMaterial {
    bytes: Zeroizing<[u8; 32]>,
    key: NostrSecretKey,
}

impl KeyMaterial {
    /// Generates a fresh key from the operating system's random source.
    pub(crate) fn generate() -> Result<Self, KeystoreError> {
        for _ in 0..MAX_KEYGEN_ATTEMPTS {
            let mut bytes = Zeroizing::new([0u8; 32]);
            getrandom::fill(bytes.as_mut_slice()).map_err(|_| KeystoreError::Randomness)?;
            match Self::from_bytes(bytes) {
                Ok(material) => return Ok(material),
                Err(KeystoreFormatError::InvalidKey) => {}
                Err(other) => return Err(KeystoreError::Format(other)),
            }
        }
        Err(KeystoreError::Randomness)
    }

    fn from_bytes(bytes: Zeroizing<[u8; 32]>) -> Result<Self, KeystoreFormatError> {
        let key = NostrSecretKey::from_bytes(&bytes).map_err(|err| match err {
            ParseKeyError::OutOfRange => KeystoreFormatError::InvalidKey,
            _ => KeystoreFormatError::Malformed,
        })?;
        Ok(Self { bytes, key })
    }

    pub(crate) fn did(&self) -> DidNostr {
        self.key.public()
    }

    pub(crate) fn key(&self) -> &NostrSecretKey {
        &self.key
    }

    /// Serialises the key in the current keystore format.
    pub(crate) fn encode(&self) -> Zeroizing<Vec<u8>> {
        let mut text = Zeroizing::new(String::with_capacity(128));
        // Writing to a `String` cannot fail.
        let _ = writeln!(text, "{HEADER_PREFIX}{KEYSTORE_FORMAT_VERSION} {KEY_SUITE}");
        let mut hex_digits = Zeroizing::new([0u8; 64]);
        hex::encode_to_slice(self.bytes.as_slice(), hex_digits.as_mut_slice())
            .expect("64 bytes hold the hex of 32");
        for &digit in hex_digits.iter() {
            text.push(char::from(digit));
        }
        text.push('\n');
        Zeroizing::new(text.as_bytes().to_vec())
    }

    /// Parses keystore content in any supported format version.
    pub(crate) fn decode(content: &[u8]) -> Result<Self, KeystoreFormatError> {
        let text = std::str::from_utf8(content).map_err(|_| KeystoreFormatError::Malformed)?;
        let (header, rest) = text
            .split_once('\n')
            .ok_or(KeystoreFormatError::Malformed)?;
        let (version, suite) = header
            .strip_prefix(HEADER_PREFIX)
            .and_then(|tail| tail.split_once(' '))
            .ok_or(KeystoreFormatError::Malformed)?;
        if version.is_empty() || !version.bytes().all(|b| b.is_ascii_digit()) {
            return Err(KeystoreFormatError::Malformed);
        }
        let version: u32 = version
            .parse()
            .map_err(|_| KeystoreFormatError::UnsupportedVersion { found: u32::MAX })?;
        if version > KEYSTORE_FORMAT_VERSION {
            return Err(KeystoreFormatError::UnsupportedVersion { found: version });
        }
        if version == 0 {
            return Err(KeystoreFormatError::Malformed);
        }
        if suite != KEY_SUITE {
            return Err(KeystoreFormatError::UnsupportedKeySuite);
        }
        let digits = rest
            .strip_suffix('\n')
            .ok_or(KeystoreFormatError::Malformed)?;
        if digits.len() != 64
            || !digits
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(KeystoreFormatError::Malformed);
        }
        let mut bytes = Zeroizing::new([0u8; 32]);
        hex::decode_to_slice(digits, bytes.as_mut_slice())
            .map_err(|_| KeystoreFormatError::Malformed)?;
        Self::from_bytes(bytes)
    }
}

/// The outcome of an exclusive create.
pub(crate) enum Created {
    /// This call wrote the keystore.
    Written,
    /// A keystore already existed; nothing was written.
    AlreadyExists,
}

/// Reads the keystore in `state_dir`, or `None` when there is no file.
///
/// Refuses a symlink, anything other than a regular file, a mode wider than
/// `0600`, and a file swapped between the check and the open.
pub(crate) fn read(state_dir: &Path) -> Result<Option<KeyMaterial>, KeystoreError> {
    let path = state_dir.join(KEYSTORE_FILE_NAME);
    let before = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(KeystoreError::io("inspecting the keystore", &path, err)),
    };
    check_metadata(&before)?;
    let file =
        File::open(&path).map_err(|err| KeystoreError::io("opening the keystore", &path, err))?;
    let after = file
        .metadata()
        .map_err(|err| KeystoreError::io("inspecting the keystore", &path, err))?;
    if after.dev() != before.dev() || after.ino() != before.ino() {
        return Err(KeystoreError::ChangedDuringOpen);
    }
    check_metadata(&after)?;

    let content = read_bounded(file)
        .map_err(|err| KeystoreError::io("reading the keystore", &path, err))?
        .ok_or(KeystoreError::Format(KeystoreFormatError::Malformed))?;
    KeyMaterial::decode(&content)
        .map(Some)
        .map_err(KeystoreError::Format)
}

/// Reads at most a keystore's worth of bytes into a zeroising buffer that
/// never reallocates, or `None` when the input is longer than that.
pub(crate) fn read_bounded(reader: impl Read) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    // Room for the limit plus the one extra byte that detects overflow, so
    // `read_to_end` never grows (and so copies) the buffer.
    let mut content = Zeroizing::new(Vec::with_capacity(MAX_KEYSTORE_LEN * 2));
    let limit = u64::try_from(MAX_KEYSTORE_LEN).map_or(u64::MAX, |max| max.saturating_add(1));
    reader.take(limit).read_to_end(&mut content)?;
    Ok((content.len() <= MAX_KEYSTORE_LEN).then_some(content))
}

fn check_metadata(meta: &fs::Metadata) -> Result<(), KeystoreError> {
    let file_type = meta.file_type();
    if file_type.is_symlink() {
        return Err(KeystoreError::Symlink);
    }
    if !file_type.is_file() {
        return Err(KeystoreError::NotRegularFile);
    }
    let mode = meta.mode() & 0o7777;
    if mode & !ALLOWED_MODE_BITS != 0 {
        return Err(KeystoreError::InsecureMode { mode });
    }
    Ok(())
}

/// Writes `material` as the keystore in `state_dir` unless one exists.
///
/// The key goes to a uniquely named temporary file created with
/// `create_new` and mode `0600`, is flushed to disk, and is then hard-linked
/// to the final name. `link(2)` fails if the name exists, so of any number of
/// racing writers exactly one succeeds and no reader ever sees a partial
/// file. The temporary is removed on every path and the directory is synced.
pub(crate) fn create_exclusive(
    state_dir: &Path,
    material: &KeyMaterial,
) -> Result<Created, KeystoreError> {
    let final_path = state_dir.join(KEYSTORE_FILE_NAME);
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix).map_err(|_| KeystoreError::Randomness)?;
    let temp = TempFile {
        path: state_dir.join(format!(
            ".{KEYSTORE_FILE_NAME}.tmp-{}-{}",
            std::process::id(),
            hex::encode(suffix)
        )),
        armed: true,
    };

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(ALLOWED_MODE_BITS)
        .open(&temp.path)
        .map_err(|err| KeystoreError::io("creating the temporary keystore", &temp.path, err))?;
    file.write_all(&material.encode())
        .and_then(|()| file.sync_all())
        .map_err(|err| KeystoreError::io("writing the temporary keystore", &temp.path, err))?;
    drop(file);

    let outcome = match fs::hard_link(&temp.path, &final_path) {
        Ok(()) => Created::Written,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Created::AlreadyExists,
        Err(err) => return Err(KeystoreError::io("linking the keystore", &final_path, err)),
    };
    temp.remove()?;
    File::open(state_dir)
        .and_then(|dir| dir.sync_all())
        .map_err(|err| KeystoreError::io("syncing the state directory", state_dir, err))?;
    Ok(outcome)
}

/// Removes the temporary keystore when dropped, so no error path leaves one.
struct TempFile {
    path: PathBuf,
    armed: bool,
}

impl TempFile {
    /// Removes the file now, reporting failure, and disarms the drop guard.
    fn remove(mut self) -> Result<(), KeystoreError> {
        self.armed = false;
        fs::remove_file(&self.path)
            .map_err(|err| KeystoreError::io("removing the temporary keystore", &self.path, err))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if self.armed {
            // Best effort: the error path that dropped the guard is already
            // being reported.
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// The reasons a keystore cannot be created, loaded or installed.
///
/// No variant carries key material; paths and DIDs are public.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum KeystoreError {
    /// No keystore file exists where one was required.
    #[error("keystore file is missing")]
    Missing,
    /// The keystore holds a different key from the one the node recorded.
    #[error("keystore holds key {found} but the node is {expected}")]
    KeyMismatch {
        /// The node DID the caller expected.
        expected: DidNostr,
        /// The DID of the key actually in the file.
        found: DidNostr,
    },
    /// A keystore already exists, so an install was refused.
    #[error("a keystore already exists; refusing to replace it")]
    AlreadyExists,
    /// The keystore path is a symbolic link.
    #[error("keystore path is a symbolic link")]
    Symlink,
    /// The keystore path is not a regular file.
    #[error("keystore path is not a regular file")]
    NotRegularFile,
    /// The keystore file's permissions are wider than `0600`.
    #[error("keystore file mode {mode:04o} is wider than 0600")]
    InsecureMode {
        /// The file's permission bits.
        mode: u32,
    },
    /// The file at the keystore path changed between inspection and opening.
    #[error("keystore file changed while it was being opened")]
    ChangedDuringOpen,
    /// The file content is not a keystore this crate can read.
    #[error("invalid keystore content")]
    Format(#[source] KeystoreFormatError),
    /// The operating system's random source failed.
    #[error("the system random source failed")]
    Randomness,
    /// A filesystem operation failed.
    #[error("{operation} at {}", path.display())]
    Io {
        /// What was being done, for example `"linking the keystore"`.
        operation: &'static str,
        /// The path involved.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: io::Error,
    },
}

impl KeystoreError {
    fn io(operation: &'static str, path: &Path, source: io::Error) -> Self {
        Self::Io {
            operation,
            path: path.to_path_buf(),
            source,
        }
    }
}

/// The reasons keystore content fails to parse.
///
/// No variant carries any part of the content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum KeystoreFormatError {
    /// The content does not follow the keystore format.
    #[error("keystore content is malformed")]
    Malformed,
    /// The header names a format version newer than this crate understands.
    #[error(
        "keystore format version {found} is newer than supported version {KEYSTORE_FORMAT_VERSION}"
    )]
    UnsupportedVersion {
        /// The version named in the header.
        found: u32,
    },
    /// The header names a key suite other than [`KEY_SUITE`].
    #[error("keystore key suite is not {KEY_SUITE}")]
    UnsupportedKeySuite,
    /// The key is zero or not below the secp256k1 group order.
    #[error("keystore key is out of range")]
    InvalidKey,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> KeyMaterial {
        KeyMaterial::from_bytes(Zeroizing::new([0x11; 32])).expect("valid key")
    }

    #[test]
    fn encode_decode_round_trip() {
        let material = sample();
        let encoded = material.encode();
        let text = std::str::from_utf8(&encoded).expect("utf-8");
        assert_eq!(
            text,
            format!(
                "stratum-keystore v1 secp256k1-bip340\n{}\n",
                "11".repeat(32)
            ),
            "version 1 layout"
        );
        let decoded = KeyMaterial::decode(&encoded).expect("decodes");
        assert_eq!(decoded.did(), material.did(), "same key after round trip");
    }

    #[test]
    fn decode_rejects_variants() {
        let good_hex = "11".repeat(32);
        let cases: [(String, KeystoreFormatError); 9] = [
            (
                format!("stratum-keystore v2 secp256k1-bip340\n{good_hex}\n"),
                KeystoreFormatError::UnsupportedVersion { found: 2 },
            ),
            (
                format!("stratum-keystore v99999999999 ml-dsa-65\n{good_hex}\n"),
                KeystoreFormatError::UnsupportedVersion { found: u32::MAX },
            ),
            (
                format!("stratum-keystore v1 ed25519\n{good_hex}\n"),
                KeystoreFormatError::UnsupportedKeySuite,
            ),
            (
                format!("stratum-keystore v0 secp256k1-bip340\n{good_hex}\n"),
                KeystoreFormatError::Malformed,
            ),
            (
                format!(
                    "stratum-keystore v1 secp256k1-bip340\n{}\n",
                    "ab".repeat(32).to_uppercase()
                ),
                KeystoreFormatError::Malformed,
            ),
            (
                format!("stratum-keystore v1 secp256k1-bip340\n{good_hex}"),
                KeystoreFormatError::Malformed,
            ),
            (
                format!("stratum-keystore v1 secp256k1-bip340\n{good_hex}\n\n"),
                KeystoreFormatError::Malformed,
            ),
            (
                format!(
                    "stratum-keystore v1 secp256k1-bip340\n{}\n",
                    "00".repeat(32)
                ),
                KeystoreFormatError::InvalidKey,
            ),
            (
                format!(
                    "stratum-keystore v1 secp256k1-bip340\n{}\n",
                    "ff".repeat(32)
                ),
                KeystoreFormatError::InvalidKey,
            ),
        ];
        for (content, want) in cases {
            let got = KeyMaterial::decode(content.as_bytes()).err();
            assert_eq!(got, Some(want), "content {content:?}");
        }
    }
}
