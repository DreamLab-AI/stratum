//! The keystore file: its versioned text format and exclusive, atomic creation.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use rustix::fs::{self as rfs, AtFlags, Mode, OFlags};
use rustix::io::Errno;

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

/// The fixed start of every key file's first line, before the version
/// number: a version 1 keystore and every keystore version 2 key record
/// begin with these bytes, so a file that does is treated as key material
/// wherever it lies (the start checks of `keymove` and the controller). It
/// is the header only, never part of a secret.
///
/// # Examples
///
/// ```
/// use stratum_signer::{KEYSTORE_FORMAT_VERSION, KEYSTORE_HEADER_PREFIX, KEY_SUITE};
///
/// let first_line = format!("{KEYSTORE_HEADER_PREFIX}{KEYSTORE_FORMAT_VERSION} {KEY_SUITE}");
/// assert!(first_line.starts_with(KEYSTORE_HEADER_PREFIX));
/// // The keys directory's marker is not a key file.
/// assert!(!"stratum-keystore-dir v2".starts_with(KEYSTORE_HEADER_PREFIX));
/// ```
pub const KEYSTORE_HEADER_PREFIX: &str = "stratum-keystore v";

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

    pub(crate) fn from_bytes(bytes: Zeroizing<[u8; 32]>) -> Result<Self, KeystoreFormatError> {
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

    /// Returns the raw 32-byte secp256k1 secret scalar for in-process ECDH
    /// (NIP-44 inside `stratum-signer` only; never exported outside custody).
    pub(crate) fn secret_bytes(&self) -> &[u8; 32] {
        &self.bytes
    }

    /// Serialises the key in the current keystore format.
    pub(crate) fn encode(&self) -> Zeroizing<Vec<u8>> {
        let mut text = Zeroizing::new(String::with_capacity(128));
        // Writing to a `String` cannot fail.
        let _ = writeln!(
            text,
            "{KEYSTORE_HEADER_PREFIX}{KEYSTORE_FORMAT_VERSION} {KEY_SUITE}"
        );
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
            .strip_prefix(KEYSTORE_HEADER_PREFIX)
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

/// Permission bits that let a user other than the owner add, remove or
/// rename entries in the state directory.
const DIR_FOREIGN_WRITE_BITS: u32 = 0o022;

/// The prefix of every temporary keystore name. The controller reports
/// leftovers by this prefix, so it must not change.
pub(crate) const TEMP_PREFIX: &str = ".node-key.tmp-";

/// A validated state directory, held open for the whole of one operation.
///
/// Every keystore operation is relative to this handle, never to the path,
/// so renaming or replacing the path (or an ancestor) after it was opened
/// cannot redirect the operation to another directory.
pub(crate) struct StateDir {
    dir: File,
    path: PathBuf,
    euid: u32,
}

impl StateDir {
    /// Opens `path` and checks it is a real directory, not a symlink, owned
    /// by this process's effective user, with no group or other write
    /// permission.
    ///
    /// The final path component is opened with `O_NOFOLLOW`; a trailing
    /// slash, which would make the kernel follow a symlink anyway, is
    /// removed first. Ancestors are resolved normally: the caller is
    /// responsible for the path leading to the state directory.
    pub(crate) fn open(path: &Path) -> Result<Self, KeystoreError> {
        // `components` drops a trailing `/` and interior `.` components.
        let path: PathBuf = path.components().collect();
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = match rfs::open(&path, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::LOOP | Errno::NOTDIR) => {
                // Refused either way; the second look only names the reason.
                let is_symlink =
                    fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink());
                return Err(if is_symlink {
                    KeystoreError::StateDirSymlink
                } else {
                    KeystoreError::StateDirNotDirectory
                });
            }
            Err(err) => {
                return Err(KeystoreError::io(
                    "opening the state directory",
                    &path,
                    err.into(),
                ))
            }
        };
        let dir = File::from(fd);
        let meta = dir
            .metadata()
            .map_err(|err| KeystoreError::io("inspecting the state directory", &path, err))?;
        let euid = rustix::process::geteuid().as_raw();
        check_state_dir_metadata(&meta, euid)?;
        Ok(Self { dir, path, euid })
    }

    /// The path of `name` inside this directory, for error messages only.
    pub(crate) fn display_path(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// The open directory handle every operation is relative to.
    pub(crate) fn handle(&self) -> &File {
        &self.dir
    }

    /// The effective user ID the directory and its files must belong to.
    pub(crate) fn euid(&self) -> u32 {
        self.euid
    }

    /// The directory's path, for error messages only.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Flushes the directory's entries to stable storage.
    pub(crate) fn sync(&self) -> Result<(), KeystoreError> {
        self.dir
            .sync_all()
            .map_err(|err| KeystoreError::io("syncing the state directory", &self.path, err))
    }
}

/// The state-directory policy: a directory, owned by `euid`, with no group
/// or other write permission.
fn check_state_dir_metadata(meta: &fs::Metadata, euid: u32) -> Result<(), KeystoreError> {
    if !meta.file_type().is_dir() {
        return Err(KeystoreError::StateDirNotDirectory);
    }
    if meta.uid() != euid {
        return Err(KeystoreError::StateDirWrongOwner {
            owner: meta.uid(),
            expected: euid,
        });
    }
    let mode = meta.mode() & 0o7777;
    if mode & DIR_FOREIGN_WRITE_BITS != 0 {
        return Err(KeystoreError::StateDirInsecureMode { mode });
    }
    Ok(())
}

/// The keystore-file policy: a regular file, owned by `euid`, with no
/// permission beyond owner read and write.
pub(crate) fn check_key_metadata(meta: &fs::Metadata, euid: u32) -> Result<(), KeystoreError> {
    if !meta.file_type().is_file() {
        return Err(KeystoreError::NotRegularFile);
    }
    if meta.uid() != euid {
        return Err(KeystoreError::WrongOwner {
            owner: meta.uid(),
            expected: euid,
        });
    }
    let mode = meta.mode() & 0o7777;
    if mode & !ALLOWED_MODE_BITS != 0 {
        return Err(KeystoreError::InsecureMode { mode });
    }
    Ok(())
}

/// Reads the keystore in `state`, or `None` when there is no file.
///
/// The file is opened relative to the directory handle with `O_NOFOLLOW`
/// (a symlink is refused, never followed), `O_NONBLOCK` (a FIFO cannot
/// stall the open) and `O_NOCTTY`, and then type, owner and mode are checked
/// on the open descriptor, so there is no window between check and use.
///
/// Before a key is returned, the file and the directory are synced. A
/// creator syncs the file before linking it, but a creator in another
/// process may not yet have synced the directory entry; syncing it here
/// means a key this function returns is durable, and the caller may record
/// or advertise its DID.
pub(crate) fn read(state: &StateDir) -> Result<Option<KeyMaterial>, KeystoreError> {
    Ok(read_with_bytes(state)?.map(|(material, _)| material))
}

/// A key and the bytes of the file it was read from.
pub(crate) type KeyAndBytes = (KeyMaterial, Zeroizing<Vec<u8>>);

/// As [`read`], also returning the file's bytes exactly as read, for a
/// caller that must compare them with a copy.
pub(crate) fn read_with_bytes(state: &StateDir) -> Result<Option<KeyAndBytes>, KeystoreError> {
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let fd = match rfs::openat(&state.dir, KEYSTORE_FILE_NAME, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => return Err(KeystoreError::Symlink),
        // A socket cannot be opened at all; it is still not a keystore.
        Err(Errno::NXIO) => return Err(KeystoreError::NotRegularFile),
        Err(err) => {
            return Err(KeystoreError::io(
                "opening the keystore",
                &state.display_path(KEYSTORE_FILE_NAME),
                err.into(),
            ))
        }
    };
    let file = File::from(fd);
    let io_err =
        |operation, err| KeystoreError::io(operation, &state.display_path(KEYSTORE_FILE_NAME), err);
    let meta = file
        .metadata()
        .map_err(|err| io_err("inspecting the keystore", err))?;
    check_key_metadata(&meta, state.euid)?;

    let content = read_bounded(&file)
        .map_err(|err| io_err("reading the keystore", err))?
        .ok_or(KeystoreError::Format(KeystoreFormatError::Malformed))?;
    let material = KeyMaterial::decode(&content).map_err(KeystoreError::Format)?;
    file.sync_all()
        .map_err(|err| io_err("syncing the keystore", err))?;
    state.sync()?;
    Ok(Some((material, content)))
}

/// Reads at most a keystore's worth of bytes into a zeroising buffer that
/// never reallocates, or `None` when the input is longer than that.
pub(crate) fn read_bounded(reader: impl Read) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    read_limited(reader, MAX_KEYSTORE_LEN)
}

/// Reads at most `max` bytes into a zeroising buffer that never
/// reallocates, or `None` when the input is longer than that.
pub(crate) fn read_limited(
    reader: impl Read,
    max: usize,
) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    // Room for the limit plus the one extra byte that detects overflow, so
    // `read_to_end` never grows (and so copies) the buffer.
    let mut content = Zeroizing::new(Vec::with_capacity(max.saturating_mul(2).max(64)));
    let limit = u64::try_from(max).map_or(u64::MAX, |max| max.saturating_add(1));
    reader.take(limit).read_to_end(&mut content)?;
    Ok((content.len() <= max).then_some(content))
}

/// Writes `material` as the keystore in `state` unless one exists.
///
/// Every step is relative to the held directory handle:
///
/// 1. A uniquely named temporary is created with `O_CREAT | O_EXCL |
///    O_NOFOLLOW`; its mode is then set to exactly `0600` with `fchmod` on
///    the descriptor (so the umask cannot leave it unreadable) and checked
///    with `fstat`, all before any key byte is written.
/// 2. The key is written and the file synced.
/// 3. The temporary is linked to the final name with `linkat`, which fails
///    if the name exists, so of any number of racing writers exactly one
///    succeeds and no reader ever sees a partial file.
/// 4. The final name is checked to refer to the inode this call wrote.
/// 5. The temporary name is removed and the directory synced.
///
/// `Ok` is returned only after the directory sync succeeds. If a step after
/// the link fails, an error is returned although `node-key` may already be
/// in place (complete and synced); the caller must not record the DID. The
/// next [`read`] adopts that file and syncs the directory itself, so a
/// retry with `create_or_load` settles on it, and a retried install reports
/// `AlreadyExists`.
///
/// Because the state directory admits no other user's writes, the only
/// processes that could replace the temporary between steps 2 and 3 run as
/// the same user, which Unix permissions cannot separate; step 4 turns such
/// a replacement into [`KeystoreError::ReplacedDuringCreate`].
pub(crate) fn create_exclusive(
    state: &StateDir,
    material: &KeyMaterial,
) -> Result<Created, KeystoreError> {
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix).map_err(|_| KeystoreError::Randomness)?;
    let name = format!(
        "{TEMP_PREFIX}{}-{}",
        std::process::id(),
        hex::encode(suffix)
    );
    let temp_path = state.display_path(&name);
    let io_err = |operation, path: &Path, err| KeystoreError::io(operation, path, err);

    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let owner_rw = Mode::RUSR | Mode::WUSR;
    let fd = rfs::openat(&state.dir, name.as_str(), flags, owner_rw)
        .map_err(|err| io_err("creating the temporary keystore", &temp_path, err.into()))?;
    // Armed only now: this call created the file, so it may remove it.
    let temp = TempFile {
        dir: &state.dir,
        name,
        path: temp_path.clone(),
        armed: true,
    };
    rfs::fchmod(&fd, owner_rw).map_err(|err| {
        io_err(
            "setting the temporary keystore's mode",
            &temp_path,
            err.into(),
        )
    })?;
    let mut file = File::from(fd);
    let meta = file
        .metadata()
        .map_err(|err| io_err("inspecting the temporary keystore", &temp_path, err))?;
    let mode = meta.mode() & 0o7777;
    if mode != ALLOWED_MODE_BITS {
        return Err(KeystoreError::UnexpectedMode { mode });
    }
    check_key_metadata(&meta, state.euid)?;

    file.write_all(&material.encode())
        .and_then(|()| file.sync_all())
        .map_err(|err| io_err("writing the temporary keystore", &temp_path, err))?;

    let final_path = state.display_path(KEYSTORE_FILE_NAME);
    let outcome = match rfs::linkat(
        &state.dir,
        temp.name.as_str(),
        &state.dir,
        KEYSTORE_FILE_NAME,
        AtFlags::empty(),
    ) {
        Ok(()) => Created::Written,
        Err(Errno::EXIST) => Created::AlreadyExists,
        Err(err) => return Err(io_err("linking the keystore", &final_path, err.into())),
    };
    if matches!(outcome, Created::Written) {
        let ours = rfs::fstat(&file)
            .map_err(|err| io_err("inspecting the temporary keystore", &temp_path, err.into()))?;
        let linked = rfs::statat(&state.dir, KEYSTORE_FILE_NAME, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|err| io_err("inspecting the keystore", &final_path, err.into()))?;
        if (linked.st_dev, linked.st_ino) != (ours.st_dev, ours.st_ino) {
            return Err(KeystoreError::ReplacedDuringCreate);
        }
    }
    drop(file);
    temp.remove()?;
    state.sync()?;
    Ok(outcome)
}

/// Removes the temporary keystore name when dropped, so no error path in
/// this process leaves one. A crash still can; the controller reports such
/// leftovers by [`TEMP_PREFIX`] rather than removing them, since it cannot
/// tell them from a concurrent creator's file.
struct TempFile<'dir> {
    dir: &'dir File,
    name: String,
    /// The full path, for error messages only.
    path: PathBuf,
    armed: bool,
}

impl TempFile<'_> {
    /// Removes the name now, reporting failure. The guard stays armed until
    /// the removal succeeds, so a failure here is retried on drop.
    fn remove(mut self) -> Result<(), KeystoreError> {
        rfs::unlinkat(self.dir, self.name.as_str(), AtFlags::empty()).map_err(|err| {
            KeystoreError::io("removing the temporary keystore", &self.path, err.into())
        })?;
        self.armed = false;
        Ok(())
    }
}

impl Drop for TempFile<'_> {
    fn drop(&mut self) {
        if self.armed {
            // Best effort: the error that dropped the guard is already
            // being reported.
            let _ = rfs::unlinkat(self.dir, self.name.as_str(), AtFlags::empty());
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
    ///
    /// No longer returned: the keystore is now opened without following
    /// symlinks and checked on the open descriptor, so there is no separate
    /// inspection to race with. Kept so existing matches still compile.
    #[error("keystore file changed while it was being opened")]
    ChangedDuringOpen,
    /// The keystore file is owned by a user other than the one this process
    /// runs as.
    #[error("keystore file is owned by uid {owner}, not by this process's uid {expected}")]
    WrongOwner {
        /// The file's owner.
        owner: u32,
        /// The effective user ID of this process.
        expected: u32,
    },
    /// A newly created keystore did not end up with mode exactly `0600`.
    #[error("new keystore file has mode {mode:04o}, not 0600")]
    UnexpectedMode {
        /// The permission bits the file actually has.
        mode: u32,
    },
    /// The keystore name, after linking, refers to a file other than the
    /// one this call wrote: another process with write access to the state
    /// directory replaced it. No signer is returned.
    #[error("keystore file was replaced while it was being created")]
    ReplacedDuringCreate,
    /// The state directory path names a symbolic link.
    #[error("state directory is a symbolic link")]
    StateDirSymlink,
    /// The state directory path names something other than a directory.
    #[error("state directory is not a directory")]
    StateDirNotDirectory,
    /// The state directory is owned by a user other than the one this
    /// process runs as.
    #[error("state directory is owned by uid {owner}, not by this process's uid {expected}")]
    StateDirWrongOwner {
        /// The directory's owner.
        owner: u32,
        /// The effective user ID of this process.
        expected: u32,
    },
    /// The state directory is writable by its group or by other users, who
    /// could then replace the keystore.
    #[error("state directory mode {mode:04o} lets group or other users write to it")]
    StateDirInsecureMode {
        /// The directory's permission bits.
        mode: u32,
    },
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
    pub(crate) fn io(operation: &'static str, path: &Path, source: io::Error) -> Self {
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

    fn euid() -> u32 {
        rustix::process::geteuid().as_raw()
    }

    #[test]
    fn state_dir_owned_by_another_user_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let meta = fs::metadata(dir.path()).expect("stat");
        assert!(
            check_state_dir_metadata(&meta, euid()).is_ok(),
            "own 0700 tempdir is trusted"
        );
        let other = euid().wrapping_add(1);
        let err = check_state_dir_metadata(&meta, other).expect_err("foreign owner");
        assert!(
            matches!(err, KeystoreError::StateDirWrongOwner { owner, expected }
                if owner == euid() && expected == other),
            "got {err:?}"
        );
    }

    #[test]
    fn key_file_owned_by_another_user_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("key");
        fs::write(&path, b"x").expect("write");
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .expect("chmod");
        let meta = fs::metadata(&path).expect("stat");
        assert!(check_key_metadata(&meta, euid()).is_ok(), "own 0600 file");
        let other = euid().wrapping_add(1);
        let err = check_key_metadata(&meta, other).expect_err("foreign owner");
        assert!(
            matches!(err, KeystoreError::WrongOwner { owner, expected }
                if owner == euid() && expected == other),
            "got {err:?}"
        );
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
