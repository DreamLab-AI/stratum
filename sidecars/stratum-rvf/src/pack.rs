//! `pack`: JSON-lines records in, a signed store and a pin record out.

use std::fs;
use std::io::{BufRead, Write as _};
use std::path::{Path, PathBuf};

use rvf_runtime::{CustomSegmentType, RvfOptions, RvfStore};
use rvf_types::ed25519::Ed25519Keypair;
use zeroize::Zeroizing;

use crate::error::PackError;
use crate::pin::{describe, Pin, RECORD_SEGMENT_TYPE};
use crate::record::{read_records, Record};

/// What `pack` does when the store or the pin record already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Overwrite {
    /// Refuse with [`PackError::Exists`] and leave both files as they are.
    #[default]
    Refuse,
    /// Replace both files.
    Replace,
}

/// What a successful pack wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Packed {
    /// The pin record, as written.
    pub pin: Pin,
}

/// Packs the JSON-lines `input` into a signed store at `store_path` and a pin
/// record at `pin_path`.
///
/// Every line is `{"namespace": "...", "key": "...", "value": <any JSON>}`.
/// All of the input is read and checked first, so a refusal leaves no file.
/// A key is generated for this pack alone, used to sign, and dropped; only its
/// public half is written, in the pin record. The store and the pin record are
/// written under temporary names beside their destinations and renamed into
/// place only once the finished store has verified against its own pin.
///
/// The runtime copies the secret key into its own state, which this crate
/// cannot zero; the copy lives for the length of the pack, in this process.
///
/// # Errors
///
/// A [`PackError`]: the input is refused, a destination exists and `overwrite` is
/// [`Overwrite::Refuse`], or writing fails.
pub fn pack(
    input: impl BufRead,
    store_path: &Path,
    pin_path: &Path,
    overwrite: Overwrite,
) -> Result<Packed, PackError> {
    if store_path == pin_path {
        return Err(PackError::SamePath);
    }
    let records = read_records(input)?;
    if overwrite == Overwrite::Refuse {
        for path in [store_path, pin_path] {
            if path.symlink_metadata().is_ok() {
                return Err(PackError::Exists(path.to_owned()));
            }
        }
    }
    let temp_store = sibling(store_path, "partial")?;
    let temp_pin = sibling(pin_path, "partial")?;
    let result = write_both(&records, &temp_store, &temp_pin);
    // The runtime's writer lock file sits beside the store; it is released on
    // close, and removed here if a failure left it behind.
    let lock = PathBuf::from(format!("{}.lock", temp_store.display()));
    let packed = match result {
        Ok(packed) => packed,
        Err(e) => {
            let _ = fs::remove_file(&temp_store);
            let _ = fs::remove_file(&temp_pin);
            let _ = fs::remove_file(&lock);
            return Err(e);
        }
    };
    let _ = fs::remove_file(&lock);
    let placed = fs::rename(&temp_store, store_path).and_then(|()| fs::rename(&temp_pin, pin_path));
    if let Err(e) = placed {
        let _ = fs::remove_file(&temp_store);
        let _ = fs::remove_file(&temp_pin);
        return Err(PackError::Write(e.to_string()));
    }
    Ok(packed)
}

/// `path` with `.<extension>` appended to its file name, in the same directory.
fn sibling(path: &Path, extension: &str) -> Result<PathBuf, PackError> {
    let name = path
        .file_name()
        .ok_or_else(|| PackError::Write(format!("{} has no file name", path.display())))?;
    let mut temp = name.to_owned();
    temp.push(format!(".{extension}"));
    Ok(path.with_file_name(temp))
}

/// Builds the store at `temp_store` and its pin at `temp_pin`.
fn write_both(records: &[Record], temp_store: &Path, temp_pin: &Path) -> Result<Packed, PackError> {
    let mut secret = Zeroizing::new([0_u8; 32]);
    getrandom::fill(&mut secret[..])
        .map_err(|e| PackError::Write(format!("no random bytes for the signing key: {e}")))?;
    let public = Ed25519Keypair::from_secret(&secret).public_key();
    // A leftover from an earlier failed pack is ours to replace; a store the
    // runtime would not create over is never one of ours.
    // Removing a name never follows a symbolic link, so a link left at a
    // temporary name is dropped rather than written through; the pin record
    // is then created with `create_new`, which refuses whatever is left.
    let _ = fs::remove_file(temp_store);
    let _ = fs::remove_file(temp_pin);
    let _ = fs::remove_file(format!("{}.lock", temp_store.display()));
    write_store(records, temp_store, &secret)?;
    let pin = describe(temp_store, public).map_err(|e| PackError::SelfCheck(Box::new(e)))?;
    let mut pin_file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp_pin)
        .map_err(|e| PackError::Write(e.to_string()))?;
    pin_file
        .write_all(pin.to_json().as_bytes())
        .and_then(|()| pin_file.sync_all())
        .map_err(|e| PackError::Write(e.to_string()))?;
    crate::verify::verify(temp_store, temp_pin).map_err(|e| PackError::SelfCheck(Box::new(e)))?;
    Ok(Packed { pin })
}

/// Creates a signed store and appends every record, one commit each.
fn write_store(records: &[Record], path: &Path, secret: &[u8; 32]) -> Result<(), PackError> {
    let werr = |e: rvf_types::RvfError| PackError::Write(e.to_string());
    // The runtime requires a vector dimension of at least one; this store
    // holds no vectors.
    let options = RvfOptions {
        dimension: 1,
        signing: true,
        ..RvfOptions::default()
    };
    let mut store = RvfStore::create_signed(path, options, secret).map_err(werr)?;
    let ty = CustomSegmentType::new(RECORD_SEGMENT_TYPE).map_err(werr)?;
    for record in records {
        store
            .append_segment(ty, record.store_key(), record.value())
            .map_err(werr)?;
    }
    store.close().map_err(werr)
}
