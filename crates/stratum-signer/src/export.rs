//! The keystore export: every record of keystore version 2 in one `ustar`
//! archive, encrypted with `age` to post-quantum recipients only, and its
//! import for a restore.
//!
//! Nothing here defines an envelope: the plaintext is a plain `ustar`
//! archive of the `keys` directory's marker and key files, exactly as they
//! are on disk, and the encryption is `age` v1 to `age1pq1…` recipients, as
//! for every other backup part. Entries are sorted by name and carry mode
//! `0600`, owner 0 and time 0, so the plaintext depends only on the keys.

use std::fmt;
use std::io::Read as _;
use std::path::Path;

use stratum_node_core::DidNostr;
use zeroize::Zeroizing;

use crate::backup::{
    self, check_archive_bounds_within, ExportError, ImportError, PqIdentity, PqRecipient,
    MAX_BACKUP_CIPHERTEXT_LEN,
};
use crate::keys::{
    is_key_file_name, AppRecord, KeysDir, KeysError, Record, KEYS_FORMAT_VERSION, KEYS_MARKER_FILE,
    MAX_APP_KEYS, MAX_RECORD_LEN,
};
use crate::keystore::{self, Created, KeyMaterial, KeystoreFormatError};
use crate::wire::{ExportedKey, KeyState};

/// The size of one `ustar` block.
const TAR_BLOCK: usize = 512;

/// The largest export plaintext: a header block and at most two content
/// blocks for the marker, the node key and [`MAX_APP_KEYS`] application
/// keys, and the two closing blocks.
pub const MAX_EXPORT_PLAINTEXT_LEN: usize =
    (MAX_APP_KEYS + 2) * (TAR_BLOCK + MAX_RECORD_LEN) + 2 * TAR_BLOCK;

/// The largest export ciphertext [`import_keystore`] accepts: the largest
/// plaintext, `age`'s 16-byte tag per 64 KiB chunk, and the header bound of
/// a single-key backup ([`MAX_BACKUP_CIPHERTEXT_LEN`]), which already
/// allows for every recipient stanza. Every export the signer makes fits.
pub const MAX_EXPORT_CIPHERTEXT_LEN: usize = MAX_EXPORT_PLAINTEXT_LEN
    + (MAX_EXPORT_PLAINTEXT_LEN / 65_536 + 1) * 16
    + MAX_BACKUP_CIPHERTEXT_LEN;

/// The marker text of keystore version 2.
fn marker_text() -> String {
    format!("stratum-keystore-dir v{KEYS_FORMAT_VERSION}\n")
}

/// The padded size of one entry: header block and content blocks.
fn entry_len(content_len: usize) -> usize {
    TAR_BLOCK + content_len.div_ceil(TAR_BLOCK) * TAR_BLOCK
}

/// Builds the export plaintext from the node key and application records.
pub(crate) fn build_plaintext(
    node: &KeyMaterial,
    apps: &[&AppRecord],
) -> Result<Zeroizing<Vec<u8>>, ExportError> {
    let mut entries: Vec<(String, Zeroizing<Vec<u8>>)> = Vec::with_capacity(apps.len() + 2);
    entries.push((
        KEYS_MARKER_FILE.to_owned(),
        Zeroizing::new(marker_text().into_bytes()),
    ));
    entries.push((node.did().to_hex(), node.encode()));
    for record in apps {
        entries.push((record.material.did().to_hex(), record.encode()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    // Reserve exactly, so the buffer holding secrets never reallocates and
    // leaves an unzeroised copy behind.
    let total: usize = entries
        .iter()
        .map(|(_, content)| entry_len(content.len()))
        .sum::<usize>()
        + 2 * TAR_BLOCK;
    let mut out = Zeroizing::new(Vec::with_capacity(total));
    {
        let mut builder = tar::Builder::new(&mut *out);
        builder.mode(tar::HeaderMode::Deterministic);
        for (name, content) in &entries {
            let mut header = tar::Header::new_ustar();
            header.set_path(name).map_err(|_| ExportError::Encryption)?;
            header.set_size(u64::try_from(content.len()).map_err(|_| ExportError::Encryption)?);
            header.set_mode(0o600);
            header.set_mtime(0);
            header.set_uid(0);
            header.set_gid(0);
            header.set_entry_type(tar::EntryType::Regular);
            header.set_cksum();
            builder
                .append(&header, content.as_slice())
                .map_err(|_| ExportError::Encryption)?;
        }
        builder.finish().map_err(|_| ExportError::Encryption)?;
    }
    Ok(out)
}

/// Encrypts an export plaintext to `recipients`.
pub(crate) fn encrypt(
    plaintext: &[u8],
    recipients: &[PqRecipient],
) -> Result<Vec<u8>, ExportError> {
    backup::encrypt(plaintext, recipients)
}

/// A keystore decrypted from an export and held in memory, not yet
/// installed.
///
/// It is zeroised on drop, cannot be cloned or serialised, and its `Debug`
/// output shows only public keys.
///
/// ```compile_fail
/// fn needs_clone<T: Clone>() {}
/// needs_clone::<stratum_signer::StagedKeystore>();
/// ```
pub struct StagedKeystore {
    node: KeyMaterial,
    apps: Vec<AppRecord>,
}

impl StagedKeystore {
    /// Returns the node key's DID, to compare with the backup manifest.
    pub fn node_did(&self) -> DidNostr {
        self.node.did()
    }

    /// Returns every application key as it is in the export, ordered by
    /// public key.
    pub fn keys(&self) -> Vec<ExportedKey> {
        self.apps.iter().map(exported).collect()
    }

    /// Installs the keystore into an empty `keys` directory, every
    /// application key disabled at its revision plus one.
    ///
    /// The restored keys come back disabled because the contract's restore
    /// adds the reason `restore` to every key at a new key revision; the
    /// controller records the same revision. The application records are
    /// written first, then the node key, then the marker, so an
    /// interrupted install leaves no marker and the signer refuses to
    /// serve it. Returns the keys as installed.
    ///
    /// # Errors
    ///
    /// Returns [`KeysError::NotEmpty`] when the directory holds any key,
    /// marker or other entry besides a recipients file (nothing is written
    /// then), [`KeysError::Directory`] when it fails its checks, and
    /// [`KeysError::Io`] or [`KeysError::Randomness`] when a write fails.
    pub fn install_into(self, keys_dir: &Path) -> Result<Vec<ExportedKey>, KeysError> {
        let dir = KeysDir::open(keys_dir)?;
        if !dir.scan()?.is_empty() {
            return Err(KeysError::NotEmpty);
        }
        let Self { node, apps } = self;
        let mut installed = Vec::with_capacity(apps.len());
        for mut record in apps {
            record.state = KeyState::Disabled;
            record.rev = record.rev.saturating_add(1);
            let record = Record::App(record);
            if matches!(dir.create_record(&record)?, Created::AlreadyExists) {
                return Err(KeysError::NotEmpty);
            }
            if let Record::App(record) = &record {
                installed.push(exported(record));
            }
        }
        if matches!(
            dir.create_record(&Record::Node(node))?,
            Created::AlreadyExists
        ) {
            return Err(KeysError::NotEmpty);
        }
        dir.write_marker()?;
        Ok(installed)
    }
}

impl fmt::Debug for StagedKeystore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StagedKeystore")
            .field("node_did", &self.node_did())
            .field("app_keys", &self.apps.len())
            .finish_non_exhaustive()
    }
}

/// The public view of an application record.
pub(crate) fn exported(record: &AppRecord) -> ExportedKey {
    ExportedKey {
        pk: record.material.did(),
        installation: record.meta.installation.clone(),
        owner: record.meta.owner,
        generation: record.meta.generation,
        origin: record.meta.origin.clone(),
        state: record.state,
        rev: record.rev,
    }
}

/// Decrypts a keystore export and holds it in memory.
///
/// Accepts both a keystore version 2 export (the signer's `POST
/// /v1/export`) and a version 1 export (a Step 1 to 3a backup's single node
/// key), so a backup taken before the move restores into keystore version
/// 2 with no application keys.
///
/// The version 2 archive is read strictly: regular-file entries only, read
/// raw (no long-name or extended-header processing), each named
/// `keystore` or by a public key, no duplicate, the marker at version 2,
/// exactly one node key, every record's name matching its key, and at most
/// [`MAX_APP_KEYS`] application keys.
///
/// # Errors
///
/// Returns [`ImportError::TooLarge`] when the input exceeds
/// [`MAX_EXPORT_CIPHERTEXT_LEN`], [`ImportError::TooManyRecipients`] for an
/// oversized header (both before `age` parses anything),
/// [`ImportError::WrongIdentity`], [`ImportError::Corrupt`] for a damaged
/// `age` file, and [`ImportError::Format`] when the plaintext breaks any of
/// the rules above.
pub fn import_keystore(
    ciphertext: &[u8],
    identity: &PqIdentity,
) -> Result<StagedKeystore, ImportError> {
    check_archive_bounds_within(ciphertext, MAX_EXPORT_CIPHERTEXT_LEN)?;
    let decryptor = age::Decryptor::new_buffered(ciphertext).map_err(|_| ImportError::Corrupt)?;
    let reader = decryptor
        .decrypt(std::iter::once::<&dyn age::Identity>(identity.inner()))
        .map_err(|err| match err {
            age::DecryptError::NoMatchingKeys => ImportError::WrongIdentity,
            _ => ImportError::Corrupt,
        })?;
    let plaintext = keystore::read_limited(reader, MAX_EXPORT_PLAINTEXT_LEN)
        .map_err(|_| ImportError::Corrupt)?
        .ok_or(ImportError::Format(KeystoreFormatError::Malformed))?;
    parse_plaintext(&plaintext).map_err(ImportError::Format)
}

/// Parses an export plaintext of either version.
pub(crate) fn parse_plaintext(plaintext: &[u8]) -> Result<StagedKeystore, KeystoreFormatError> {
    if plaintext.starts_with(crate::KEYSTORE_HEADER_PREFIX.as_bytes()) {
        let node = KeyMaterial::decode(plaintext)?;
        return Ok(StagedKeystore {
            node,
            apps: Vec::new(),
        });
    }
    let malformed = KeystoreFormatError::Malformed;
    let mut archive = tar::Archive::new(plaintext);
    let entries = archive.entries().map_err(|_| malformed)?.raw(true);
    let mut names: Vec<String> = Vec::new();
    let mut marker = false;
    let mut node: Option<KeyMaterial> = None;
    let mut apps: Vec<AppRecord> = Vec::new();
    for entry in entries {
        let mut entry = entry.map_err(|_| malformed)?;
        if entry.header().entry_type() != tar::EntryType::Regular {
            return Err(malformed);
        }
        let name = std::str::from_utf8(&entry.path_bytes())
            .map_err(|_| malformed)?
            .to_owned();
        if names.contains(&name) {
            return Err(malformed);
        }
        let size = usize::try_from(entry.size()).map_err(|_| malformed)?;
        if size > MAX_RECORD_LEN {
            return Err(malformed);
        }
        let mut content = Zeroizing::new(Vec::with_capacity(MAX_RECORD_LEN + 1));
        (&mut entry)
            .take(u64::try_from(MAX_RECORD_LEN).map_or(u64::MAX, |max| max + 1))
            .read_to_end(&mut content)
            .map_err(|_| malformed)?;
        if content.len() != size {
            return Err(malformed);
        }
        if name == KEYS_MARKER_FILE {
            if content.as_slice() != marker_text().as_bytes() {
                return Err(KeystoreFormatError::UnsupportedVersion { found: u32::MAX });
            }
            marker = true;
        } else if is_key_file_name(&name) {
            let record = Record::decode(&content)?;
            if record.pk().to_hex() != name {
                return Err(malformed);
            }
            match record {
                Record::Node(material) => {
                    if node.replace(material).is_some() {
                        return Err(malformed);
                    }
                }
                Record::App(record) => {
                    if apps.len() >= MAX_APP_KEYS {
                        return Err(malformed);
                    }
                    apps.push(record);
                }
            }
        } else {
            return Err(malformed);
        }
        names.push(name);
    }
    let node = node.ok_or(malformed)?;
    if !marker {
        return Err(malformed);
    }
    apps.sort_by_key(|record| record.material.did().to_hex());
    Ok(StagedKeystore { node, apps })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::AppKeyMeta;

    fn app(rev: u64) -> AppRecord {
        AppRecord {
            material: KeyMaterial::generate().expect("key"),
            meta: AppKeyMeta {
                installation: "inst".to_owned(),
                owner: KeyMaterial::generate().expect("key").did(),
                generation: 1,
                origin: "https://node.example".to_owned(),
            },
            rev,
            state: KeyState::Enabled,
        }
    }

    #[test]
    fn plaintext_round_trip() {
        let node = KeyMaterial::generate().expect("key");
        let a = app(4);
        let b = app(1);
        let plaintext = build_plaintext(&node, &[&a, &b]).expect("builds");
        let staged = parse_plaintext(&plaintext).expect("parses");
        assert_eq!(staged.node_did(), node.did(), "node key");
        let mut want = vec![a.material.did(), b.material.did()];
        want.sort_by_key(DidNostr::to_hex);
        let got: Vec<DidNostr> = staged.keys().iter().map(|key| key.pk).collect();
        assert_eq!(got, want, "both keys, sorted");
    }

    #[test]
    fn version_1_plaintext_is_a_node_key_only() {
        let node = KeyMaterial::generate().expect("key");
        let staged = parse_plaintext(&node.encode()).expect("v1 parses");
        assert_eq!(staged.node_did(), node.did(), "same key");
        assert!(staged.keys().is_empty(), "no application keys");
    }

    #[test]
    fn plaintext_without_marker_or_with_renamed_record_is_refused() {
        let node = KeyMaterial::generate().expect("key");
        let plaintext = build_plaintext(&node, &[]).expect("builds");
        // Corrupt the marker's name in the first header block.
        let mut bad = plaintext.to_vec();
        let at = bad
            .windows(KEYS_MARKER_FILE.len())
            .position(|w| w == KEYS_MARKER_FILE.as_bytes())
            .expect("marker name present");
        bad[at] = b'x';
        assert!(parse_plaintext(&bad).is_err(), "unknown entry refused");
    }

    #[test]
    fn bounds_cover_the_largest_keystore() {
        let biggest = 2 * TAR_BLOCK + (MAX_APP_KEYS + 2) * entry_len(MAX_RECORD_LEN);
        assert!(biggest <= MAX_EXPORT_PLAINTEXT_LEN, "plaintext bound");
    }
}
