//! Secret values an installation's jobs may be given: the signer's own
//! post-quantum `age` identity, and one record per key and name.
//!
//! **Nothing here is an envelope.** The member's client encrypts a value
//! with `age` to this signer's recipient and signs the request that carries
//! it. The record this module keeps is the two texts the signer received,
//! on two lines: the request's `Authorization` header and its body, which
//! holds the `age` file in base64. Keeping them as received is what lets
//! the record show, to anyone who holds it, the member's signature over
//! exactly this ciphertext, and it adds no format of the signer's own.
//!
//! The directory is the `secrets` volume, which only the signer mounts:
//!
//! ```text
//! <secrets>/identity            the signer's AGE-SECRET-KEY-PQ-1… identity, mode 0600
//! <secrets>/<pk, 64 hex>/<name> one record, mode 0600
//! ```
//!
//! A record is replaced whole (temporary file, sync, rename, directory
//! sync), so it is never half written. Names are checked against the
//! grammar `[a-z][a-z0-9_]{0,31}` before they are used as a file name, so a
//! name is never a path. The operator, who holds root, can read the
//! identity and every record: this is custody against the controller, the
//! gate and the network, and not against the host's owner.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::Mutex;

use age::secrecy::ExposeSecret as _;
use base64::Engine as _;
use stratum_node_core::{
    is_valid_secret_name, DidNostr, SignedEvent, MAX_SECRET_VALUE_BYTES, MIN_SECRET_VALUE_BYTES,
};
use zeroize::Zeroizing;

use crate::backup::{PqIdentity, PqRecipient};
use crate::keys::is_key_file_name;
use crate::keystore;

/// The identity's file name.
const IDENTITY_FILE: &str = "identity";

/// The prefix of a temporary file; swept at start.
const TEMP_PREFIX: &str = ".tmp-";

/// The longest `age` file the signer will hand to `age`: the value's bound
/// plus one recipient stanza (about 1.6 KiB for ML-KEM-768 with X25519) and
/// the header's and payload's overhead, with room to spare.
pub(crate) const MAX_CIPHERTEXT_LEN: usize = 8 * 1024;

/// The most stanzas an accepted file's header may hold: the one recipient,
/// plus the "grease" stanza `age` may add.
const MAX_STANZAS: usize = 2;

/// A refusal from the secrets store.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SecretsError {
    /// The name is outside the grammar.
    #[error("the secret's name is outside the grammar")]
    BadName,
    /// The value is not an `age` file for this signer's recipient with a
    /// value of 1 to 4,096 bytes; or the record is not two lines.
    #[error("the value is not a valid secret")]
    Invalid,
    /// An older request than the one stored.
    #[error("a later request is stored")]
    Stale,
    /// A file system step failed.
    #[error("a file system step failed ({operation})")]
    Io {
        /// What was being done.
        operation: &'static str,
        /// The underlying error.
        #[source]
        source: io::Error,
    },
    /// The identity file exists and cannot be used.
    #[error("the secrets identity file is unusable")]
    Identity,
    /// A file or directory of the volume is not what the signer made: not
    /// a regular file or directory, not owned by the signer's user, or
    /// readable by others (its mode is not `0600` for a file, `0700` for
    /// the directory), and the signer could not put it right.
    #[error("a secrets file or directory is not private to this user ({what})")]
    Unsafe {
        /// What was found.
        what: &'static str,
    },
}

fn io_err(operation: &'static str) -> impl FnOnce(io::Error) -> SecretsError {
    move |source| SecretsError::Io { operation, source }
}

/// What a stored request says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stamp {
    /// The request's event identifier, as lower-case hex.
    pub(crate) event_id: String,
    /// The request's `created_at`.
    pub(crate) created_at: u64,
}

impl Stamp {
    /// Reads the stamp from an `Authorization` header: `Nostr <base64 of
    /// the event's JSON>`.
    pub(crate) fn of(authorization: &str) -> Option<Self> {
        // As the verifier reads it: the scheme is compared without regard to
        // case, and the token follows the first space, spaces skipped.
        let (scheme, token) = authorization.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("Nostr") {
            return None;
        }
        let json = base64::engine::general_purpose::STANDARD
            .decode(token.trim_start_matches(' '))
            .ok()?;
        let event = SignedEvent::from_json(&json).ok()?;
        Some(Self {
            event_id: event.id().to_hex(),
            created_at: event.created_at().as_secs(),
        })
    }
}

/// One record as stored: the two texts received.
pub(crate) struct Record {
    /// The request's `Authorization` header.
    pub(crate) authorization: String,
    /// The request's body.
    pub(crate) body: Zeroizing<String>,
}

/// One entry of the signer's list: no value, no ciphertext.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    pub(crate) pk: DidNostr,
    pub(crate) name: String,
    pub(crate) stamp: Stamp,
}

/// The `secrets` volume.
pub(crate) struct Secrets {
    root: PathBuf,
    identity: PqIdentity,
    recipient: PqRecipient,
    /// The `created_at` of the last request stored for a name that has
    /// since been deleted, so the request just replaced cannot be replayed
    /// inside its 60 s. In memory only; after a restart the 60 s window of
    /// the request's own signature is the limit.
    floors: Mutex<BTreeMap<(DidNostr, String), u64>>,
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Secrets")
            .field("recipient", &self.recipient)
            .finish_non_exhaustive()
    }
}

impl Secrets {
    /// Opens the volume at `root`: makes the directory (mode `0700`) when
    /// absent, reads the identity or, when there is none and the directory
    /// holds no record, makes one. Leftover temporary files are removed.
    ///
    /// An identity file that is unreadable is an error and is never
    /// replaced: a fresh identity would orphan every record silently.
    pub(crate) fn open(root: &Path) -> Result<Self, SecretsError> {
        match fs::symlink_metadata(root) {
            Ok(meta) if meta.is_dir() => make_private_dir(root, &meta)?,
            Ok(_) => return Err(SecretsError::Identity),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(root)
                    .map_err(io_err("creating the secrets directory"))?;
            }
            Err(err) => return Err(io_err("inspecting the secrets directory")(err)),
        }
        let identity_path = root.join(IDENTITY_FILE);
        let identity = match read_private_file(&identity_path) {
            Ok(Some(text)) => {
                let text = Zeroizing::new(
                    String::from_utf8(text.to_vec()).map_err(|_| SecretsError::Identity)?,
                );
                PqIdentity::from_str(text.trim()).map_err(|_| SecretsError::Identity)?
            }
            Ok(None) => {
                let has_records = fs::read_dir(root)
                    .map_err(io_err("listing the secrets directory"))?
                    .filter_map(Result::ok)
                    .any(|entry| entry.file_name().to_str().is_some_and(is_key_file_name));
                if has_records {
                    // Records without an identity can never be read; a new
                    // identity would hide that. Stop and let the operator
                    // see it.
                    return Err(SecretsError::Identity);
                }
                let generated = age::pq::Identity::generate();
                let text = Zeroizing::new(generated.to_string().expose_secret().to_owned());
                write_whole(root, IDENTITY_FILE, text.as_bytes())?;
                PqIdentity::from_str(text.trim()).map_err(|_| SecretsError::Identity)?
            }
            Err(err) => return Err(err),
        };
        let recipient = identity.recipient();
        let secrets = Self {
            root: root.to_path_buf(),
            identity,
            recipient,
            floors: Mutex::new(BTreeMap::new()),
        };
        secrets.sweep_temporaries();
        Ok(secrets)
    }

    /// The recipient a value is encrypted to.
    pub(crate) fn recipient(&self) -> &PqRecipient {
        &self.recipient
    }

    fn key_dir(&self, pk: &DidNostr) -> PathBuf {
        self.root.join(pk.to_hex())
    }

    fn sweep_temporaries(&self) {
        let Ok(top) = fs::read_dir(&self.root) else {
            return;
        };
        for entry in top.filter_map(Result::ok) {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(TEMP_PREFIX) {
                let _ = fs::remove_file(&path);
            } else if is_key_file_name(&name) && path.is_dir() {
                if let Ok(inner) = fs::read_dir(&path) {
                    for file in inner.filter_map(Result::ok) {
                        if file.file_name().to_string_lossy().starts_with(TEMP_PREFIX) {
                            let _ = fs::remove_file(file.path());
                        }
                    }
                }
            }
        }
    }

    /// Removes every key directory whose key the signer does not hold.
    /// Returns how many were removed.
    ///
    /// A key the signer's keystore lists as damaged (a wrong mode or owner,
    /// or a record that does not parse) is still on disk and comes back
    /// once it is put right, so its name counts as held in `damaged`.
    pub(crate) fn sweep_orphans(&self, known: &[DidNostr], damaged: &[String]) -> usize {
        let Ok(top) = fs::read_dir(&self.root) else {
            return 0;
        };
        let mut removed = 0;
        for entry in top.filter_map(Result::ok) {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !is_key_file_name(&name) {
                continue;
            }
            let held = DidNostr::from_hex(&name).is_ok_and(|pk| known.contains(&pk))
                || damaged.iter().any(|entry| *entry == *name);
            if !held && fs::remove_dir_all(entry.path()).is_ok() {
                removed += 1;
            }
        }
        removed
    }

    /// Checks `body`'s value: decrypts the `age` file in `value_age` with
    /// the identity and returns its length. The file is checked for size
    /// and stanza count before `age` parses it, and the decrypted stream is
    /// read to one byte past the bound at most.
    pub(crate) fn check_value(&self, value_age: &str) -> Result<usize, SecretsError> {
        self.decrypt_age(value_age).map(|value| value.len())
    }

    fn decrypt_age(&self, value_age: &str) -> Result<Zeroizing<Vec<u8>>, SecretsError> {
        let ciphertext = base64::engine::general_purpose::STANDARD
            .decode(value_age)
            .map_err(|_| SecretsError::Invalid)?;
        crate::backup::check_secret_bounds(&ciphertext, MAX_CIPHERTEXT_LEN, MAX_STANZAS)
            .map_err(|()| SecretsError::Invalid)?;
        let decryptor = age::Decryptor::new_buffered(ciphertext.as_slice())
            .map_err(|_| SecretsError::Invalid)?;
        let reader = decryptor
            .decrypt(std::iter::once::<&dyn age::Identity>(self.identity.inner()))
            .map_err(|_| SecretsError::Invalid)?;
        let value = keystore::read_limited(reader, MAX_SECRET_VALUE_BYTES)
            .map_err(|_| SecretsError::Invalid)?
            .ok_or(SecretsError::Invalid)?;
        if value.len() < MIN_SECRET_VALUE_BYTES {
            return Err(SecretsError::Invalid);
        }
        Ok(value)
    }

    /// Reads and decrypts the value of one record.
    pub(crate) fn value(
        &self,
        pk: &DidNostr,
        name: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, SecretsError> {
        let Some(record) = self.read(pk, name)? else {
            return Ok(None);
        };
        let request: stratum_node_core::SetSecretRequest =
            serde_json::from_str(&record.body).map_err(|_| SecretsError::Invalid)?;
        self.decrypt_age(&request.value_age).map(Some)
    }

    /// Reads one record, or `None` when there is none.
    pub(crate) fn read(&self, pk: &DidNostr, name: &str) -> Result<Option<Record>, SecretsError> {
        if !is_valid_secret_name(name) {
            return Err(SecretsError::BadName);
        }
        let path = self.key_dir(pk).join(name);
        let Some(content) = read_private_file(&path)? else {
            return Ok(None);
        };
        let text =
            Zeroizing::new(String::from_utf8(content.to_vec()).map_err(|_| SecretsError::Invalid)?);
        let mut lines = text.split('\n');
        let (Some(authorization), Some(body), Some(""), None) =
            (lines.next(), lines.next(), lines.next(), lines.next())
        else {
            return Err(SecretsError::Invalid);
        };
        Ok(Some(Record {
            authorization: authorization.to_owned(),
            body: Zeroizing::new(body.to_owned()),
        }))
    }

    /// What is stored for a name, or the floor left by its deletion.
    fn latest(&self, pk: &DidNostr, name: &str) -> Result<Option<Latest>, SecretsError> {
        if let Some(record) = self.read(pk, name)? {
            // A record this signer wrote carries a parseable header; one
            // that does not is replaced (it can only be damage).
            if let Some(stamp) = Stamp::of(&record.authorization) {
                return Ok(Some(Latest::Stored(stamp)));
            }
        }
        let floors = self.floors.lock().expect("floors lock poisoned");
        Ok(floors
            .get(&(*pk, name.to_owned()))
            .map(|created_at| Latest::Deleted(*created_at)))
    }

    /// Stores the request as received, unless a later one is stored.
    ///
    /// `stamp` is the verified request's own event identifier and time.
    /// Returns `true` when a record was written and `false` when the very
    /// request stored is sent again.
    pub(crate) fn store(
        &self,
        pk: &DidNostr,
        name: &str,
        authorization: &str,
        body: &str,
        stamp: &Stamp,
    ) -> Result<bool, SecretsError> {
        if !is_valid_secret_name(name) {
            return Err(SecretsError::BadName);
        }
        if authorization.contains(['\n', '\r']) || body.contains(['\n', '\r']) {
            return Err(SecretsError::Invalid);
        }
        match self.latest(pk, name)? {
            Some(Latest::Stored(stored)) => {
                if stored.event_id == stamp.event_id {
                    return Ok(false);
                }
                if stamp.created_at <= stored.created_at {
                    return Err(SecretsError::Stale);
                }
            }
            Some(Latest::Deleted(floor)) if stamp.created_at <= floor => {
                return Err(SecretsError::Stale);
            }
            Some(Latest::Deleted(_)) | None => {}
        }
        let dir = self.key_dir(pk);
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => sync_dir(&self.root)?,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(io_err("creating a key's directory")(err)),
        }
        let content = Zeroizing::new(format!("{authorization}\n{body}\n"));
        write_whole(&dir, name, content.as_bytes())?;
        self.floors
            .lock()
            .expect("floors lock poisoned")
            .remove(&(*pk, name.to_owned()));
        Ok(true)
    }

    /// Removes one record, leaving its request time as a floor. Returns
    /// whether a record was there.
    pub(crate) fn delete(&self, pk: &DidNostr, name: &str) -> Result<bool, SecretsError> {
        if !is_valid_secret_name(name) {
            return Err(SecretsError::BadName);
        }
        let stored = match self.latest(pk, name)? {
            Some(Latest::Stored(stamp)) => Some(stamp.created_at),
            _ => None,
        };
        let dir = self.key_dir(pk);
        match fs::remove_file(dir.join(name)) {
            Ok(()) => sync_dir(&dir)?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(io_err("removing a record")(err)),
        }
        if let Some(created_at) = stored {
            self.floors
                .lock()
                .expect("floors lock poisoned")
                .insert((*pk, name.to_owned()), created_at);
        }
        Ok(true)
    }

    /// Removes every record of a key, and its directory. Succeeds when
    /// there is none.
    pub(crate) fn remove_key(&self, pk: &DidNostr) -> Result<(), SecretsError> {
        match fs::remove_dir_all(self.key_dir(pk)) {
            Ok(()) => sync_dir(&self.root)?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(io_err("removing a key's records")(err)),
        }
        self.floors
            .lock()
            .expect("floors lock poisoned")
            .retain(|(key, _), _| key != pk);
        Ok(())
    }

    /// Every record: names and stamps only.
    pub(crate) fn list(&self) -> Result<Vec<Listed>, SecretsError> {
        let mut listed = Vec::new();
        let top = fs::read_dir(&self.root).map_err(io_err("listing the secrets directory"))?;
        for entry in top.filter_map(Result::ok) {
            let name = entry.file_name();
            let Some(pk) = name
                .to_str()
                .filter(|name| is_key_file_name(name))
                .and_then(|name| DidNostr::from_hex(name).ok())
            else {
                continue;
            };
            let Ok(inner) = fs::read_dir(entry.path()) else {
                continue;
            };
            for file in inner.filter_map(Result::ok) {
                let Some(name) = file.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if !is_valid_secret_name(&name) {
                    continue;
                }
                let Some(record) = self.read(&pk, &name)? else {
                    continue;
                };
                if let Some(stamp) = Stamp::of(&record.authorization) {
                    listed.push(Listed { pk, name, stamp });
                }
            }
        }
        listed.sort_by(|a, b| (a.pk.to_hex(), &a.name).cmp(&(b.pk.to_hex(), &b.name)));
        Ok(listed)
    }
}

enum Latest {
    Stored(Stamp),
    Deleted(u64),
}

/// Reads a private file (mode `0600`, owned by this user, a regular file,
/// not a link), or `None` when it is absent.
fn read_private_file(path: &Path) -> Result<Option<Zeroizing<Vec<u8>>>, SecretsError> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().try_into().unwrap_or(0))
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(io_err("opening a secrets file")(err)),
    };
    let meta = file
        .metadata()
        .map_err(io_err("inspecting a secrets file"))?;
    check_private_file(&meta, rustix::process::geteuid().as_raw())?;
    let mut content = Zeroizing::new(Vec::new());
    file.take(64 * 1024)
        .read_to_end(&mut content)
        .map_err(io_err("reading a secrets file"))?;
    Ok(Some(content))
}

/// Whether `meta` describes a regular file, owned by `euid` and not
/// accessible to anyone else.
fn check_private_file(meta: &fs::Metadata, euid: u32) -> Result<(), SecretsError> {
    if !meta.is_file() {
        return Err(SecretsError::Unsafe {
            what: "not a regular file",
        });
    }
    if meta.uid() != euid {
        return Err(SecretsError::Unsafe {
            what: "owned by another user",
        });
    }
    if meta.mode() & 0o077 != 0 {
        return Err(SecretsError::Unsafe {
            what: "readable by others",
        });
    }
    Ok(())
}

/// Makes sure the secrets directory is private to this user on every start:
/// owned by the signer's user, and mode `0700`. A looser mode is set right
/// and read back; a directory that is owned by another user, or whose mode
/// cannot be set, stops the signer.
fn make_private_dir(root: &Path, meta: &fs::Metadata) -> Result<(), SecretsError> {
    make_private_dir_as(root, meta, rustix::process::geteuid().as_raw())
}

/// [`make_private_dir`] for a signer running as `euid`.
fn make_private_dir_as(root: &Path, meta: &fs::Metadata, euid: u32) -> Result<(), SecretsError> {
    if meta.uid() != euid {
        return Err(SecretsError::Unsafe {
            what: "the directory is owned by another user",
        });
    }
    if meta.mode() & 0o7777 != 0o700 {
        fs::set_permissions(root, fs::Permissions::from_mode(0o700))
            .map_err(io_err("setting the secrets directory's mode"))?;
        let again =
            fs::symlink_metadata(root).map_err(io_err("inspecting the secrets directory"))?;
        if !again.is_dir() || again.mode() & 0o7777 != 0o700 {
            return Err(SecretsError::Unsafe {
                what: "the directory's mode could not be set to 0700",
            });
        }
    }
    Ok(())
}

/// Writes `content` as `dir/name` whole: a temporary file in `dir` with
/// mode `0600`, sync, rename, directory sync.
fn write_whole(dir: &Path, name: &str, content: &[u8]) -> Result<(), SecretsError> {
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix)
        .map_err(|_| io_err("drawing a temporary name")(io::Error::other("no randomness")))?;
    let temporary = dir.join(format!("{TEMP_PREFIX}{}", hex::encode(suffix)));
    let written = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(content)?;
        file.sync_all()?;
        crate::testpoint::point("secrets:temp-written")?;
        fs::rename(&temporary, dir.join(name))?;
        crate::testpoint::point("secrets:renamed")
    })();
    if let Err(source) = written {
        let _ = fs::remove_file(&temporary);
        return Err(SecretsError::Io {
            operation: "writing a secrets file",
            source,
        });
    }
    sync_dir(dir)
}

fn sync_dir(dir: &Path) -> Result<(), SecretsError> {
    File::open(dir)
        .and_then(|handle| handle.sync_all())
        .map_err(io_err("syncing a secrets directory"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testpoint;

    fn pk() -> DidNostr {
        DidNostr::from_hex(&"ab".repeat(32)).expect("pk")
    }

    fn stamp(n: u64) -> Stamp {
        Stamp {
            event_id: format!("{n:064x}"),
            created_at: 1_000 + n,
        }
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("dir")
            .map(|e| e.expect("e").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// SJ78 (L3): a private file is a regular file owned by the signer's
    /// user with no access for others; each failure is `Unsafe`, which says
    /// so, and not `Identity`.
    #[test]
    fn sj78_a_file_must_be_regular_owned_by_this_user_and_private() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("record");
        fs::write(&path, "x").expect("write");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("mode");
        let meta = fs::metadata(&path).expect("meta");
        let me = rustix::process::geteuid().as_raw();
        check_private_file(&meta, me).expect("private and mine");
        let other = check_private_file(&meta, me.wrapping_add(1)).expect_err("another owner");
        assert!(
            matches!(other, SecretsError::Unsafe { what } if what.contains("another user")),
            "{other}"
        );
        for mode in [0o640, 0o604, 0o644, 0o660] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("mode");
            let meta = fs::metadata(&path).expect("meta");
            assert!(
                matches!(
                    check_private_file(&meta, me),
                    Err(SecretsError::Unsafe { .. })
                ),
                "{mode:o}"
            );
        }
        let meta = fs::metadata(dir.path()).expect("meta");
        assert!(matches!(
            check_private_file(&meta, me),
            Err(SecretsError::Unsafe { what }) if what.contains("regular")
        ));
        // A record with a loose mode is read as `Unsafe`, not as a bad identity.
        let secrets = Secrets::open(&dir.path().join("secrets")).expect("opens");
        let keydir = secrets.root.join(pk().to_hex());
        fs::create_dir(&keydir).expect("key dir");
        fs::write(keydir.join("api_token"), "a\nb\n").expect("write");
        fs::set_permissions(keydir.join("api_token"), fs::Permissions::from_mode(0o644))
            .expect("mode");
        let Err(err) = secrets.read(&pk(), "api_token") else {
            panic!("a loose mode is refused");
        };
        assert!(matches!(err, SecretsError::Unsafe { .. }), "{err}");
    }

    /// SJ79 (L5): a secrets directory that already exists is made `0700`
    /// and read back on every start; one owned by another user, or whose
    /// mode cannot be set, stops the signer.
    #[test]
    fn sj79_the_directory_is_made_private_on_every_start_or_the_signer_stops() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path().join("secrets");
        fs::create_dir(&root).expect("dir");
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).expect("mode");
        let opened = Secrets::open(&root).expect("a loose directory is put right");
        let mode = |p: &Path| fs::metadata(p).expect("meta").permissions().mode() & 0o7777;
        assert_eq!(mode(&root), 0o700);
        drop(opened);
        for loose in [0o770, 0o707, 0o2700, 0o1700] {
            fs::set_permissions(&root, fs::Permissions::from_mode(loose)).expect("mode");
            Secrets::open(&root).expect("opens");
            assert_eq!(mode(&root), 0o700, "from {loose:o}");
        }
        // Another owner stops it, and nothing is changed.
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).expect("mode");
        let meta = fs::symlink_metadata(&root).expect("meta");
        let me = rustix::process::geteuid().as_raw();
        let err = make_private_dir_as(&root, &meta, me.wrapping_add(1)).expect_err("owner");
        assert!(matches!(err, SecretsError::Unsafe { .. }), "{err}");
        assert_eq!(mode(&root), 0o755, "untouched");
    }

    /// SJ55: a replacement that fails before the rename leaves the earlier
    /// record whole and no temporary file; one that fails after it has
    /// replaced the record whole. Never a half-written record.
    #[test]
    fn sj55_a_record_is_replaced_whole_or_not_at_all() {
        let dir = tempfile::tempdir().expect("dir");
        let secrets = Secrets::open(&dir.path().join("secrets")).expect("opens");
        let pk = pk();
        // `store` takes the texts as received; a header that does not parse
        // is replaceable, so a plain pair of lines is enough here.
        secrets
            .store(&pk, "api", "Nostr one", "{\"a\":1}", &stamp(1))
            .expect("first");
        let key_dir = secrets.key_dir(&pk);
        let before = fs::read(key_dir.join("api")).expect("record");

        testpoint::fail("secrets:temp-written", 1);
        let failed = secrets.store(&pk, "api", "Nostr two", "{\"a\":2}", &stamp(2));
        assert!(matches!(failed, Err(SecretsError::Io { .. })), "{failed:?}");
        testpoint::clear();
        assert_eq!(
            fs::read(key_dir.join("api")).expect("record"),
            before,
            "unchanged"
        );
        assert_eq!(files(&key_dir), ["api"], "no temporary file is left");

        testpoint::fail("secrets:renamed", 1);
        let failed = secrets.store(&pk, "api", "Nostr two", "{\"a\":2}", &stamp(2));
        assert!(matches!(failed, Err(SecretsError::Io { .. })), "{failed:?}");
        testpoint::clear();
        assert_eq!(
            fs::read_to_string(key_dir.join("api")).expect("record"),
            "Nostr two\n{\"a\":2}\n",
            "the new record, whole"
        );
    }

    #[test]
    fn a_stale_temporary_is_swept_at_open() {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path().join("secrets");
        let secrets = Secrets::open(&root).expect("opens");
        let pk = pk();
        secrets
            .store(&pk, "api", "Nostr one", "{}", &stamp(1))
            .expect("stored");
        fs::write(root.join(".tmp-aa"), "x").expect("temp");
        fs::write(secrets.key_dir(&pk).join(".tmp-bb"), "x").expect("temp");
        drop(secrets);
        let _ = Secrets::open(&root).expect("reopens");
        assert_eq!(
            files(&root).len(),
            2,
            "identity and the key's directory: {:?}",
            files(&root)
        );
        assert_eq!(files(&root.join(pk.to_hex())), ["api"]);
    }

    #[test]
    fn a_record_that_is_not_two_lines_is_refused_on_read() {
        let dir = tempfile::tempdir().expect("dir");
        let secrets = Secrets::open(&dir.path().join("secrets")).expect("opens");
        let pk = pk();
        secrets
            .store(&pk, "api", "Nostr one", "{}", &stamp(1))
            .expect("stored");
        let path = secrets.key_dir(&pk).join("api");
        for content in ["one line\n", "a\nb\nc\n", "a\nb", ""] {
            fs::write(&path, content).expect("write");
            assert!(secrets.read(&pk, "api").is_err(), "{content:?}");
        }
        assert!(secrets.store(&pk, "api", "a\nb", "{}", &stamp(2)).is_err());
    }
}
