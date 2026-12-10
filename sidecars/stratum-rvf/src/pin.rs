//! The pin record: what a store must still be, written beside it.

use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use rvf_runtime::{CustomSegmentType, Freshness, RvfOptions, RvfStore};
use rvf_types::security::{SecurityError, SecurityPolicy};
use rvf_types::{ErrorCode, RvfError};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::error::VerifyError;

/// The format tag of a pin record this version writes and reads.
pub const PIN_FORMAT: &str = "stratum-rvf-pin/1";

/// The signature suite of the store, recorded so a later suite can be told
/// apart (the runtime offers Ed25519 only today).
pub const KEY_SUITE: &str = "ed25519";

/// The runtime that wrote the store, for the record. It is pinned exactly in
/// the workspace manifest.
pub const RUNTIME: &str = "rvf-runtime 0.5.6";

/// The segment type under which every record is stored: the first of the
/// runtime's application range.
pub const RECORD_SEGMENT_TYPE: u8 = 0xC0;

/// A pin record: the facts about a store that must be kept outside the store.
///
/// A signature proves who wrote a store, not that it is the newest state the
/// owner made, and not that its tail is intact. The epoch, the witness head
/// and the digest recorded here are what let [`crate::verify`] refuse a
/// rollback, a truncation and a substituted file.
///
/// The record is JSON, one object, written by [`Pin::to_json`]. Anyone who can
/// replace both the store and the pin record can forge a pair; a pin is as
/// trustworthy as the place it is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    /// Always [`PIN_FORMAT`].
    pub format: String,
    /// SHA-256 of the whole store file, lower-case hex.
    pub file_sha256: String,
    /// Size of the store file in bytes.
    pub file_size: u64,
    /// The manifest epoch of the signed state.
    pub epoch: u32,
    /// Hash of the newest witness entry, lower-case hex.
    pub witness_head: String,
    /// Number of application records in the store.
    pub record_count: u64,
    /// The Ed25519 public key that signed the store, lower-case hex.
    pub public_key: String,
    /// Always [`KEY_SUITE`].
    pub key_suite: String,
    /// The runtime that wrote the store, [`RUNTIME`].
    pub runtime: String,
}

impl Pin {
    /// The record as pretty-printed JSON with a final newline.
    pub fn to_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).unwrap_or_default();
        text.push('\n');
        text
    }

    /// Reads a pin record.
    ///
    /// # Errors
    ///
    /// [`VerifyError::PinInvalid`] when `text` is not a pin record of this
    /// format, or its hex fields are malformed.
    pub fn from_json(text: &str) -> Result<Self, VerifyError> {
        let pin: Self = serde_json::from_str(text)
            .map_err(|e| VerifyError::PinInvalid(format!("not a pin record: {e}")))?;
        if pin.format != PIN_FORMAT {
            return Err(VerifyError::PinInvalid(format!(
                "format {:?} is not {PIN_FORMAT:?}",
                pin.format
            )));
        }
        if pin.key_suite != KEY_SUITE {
            return Err(VerifyError::PinInvalid(format!(
                "key suite {:?} is not supported; this version reads {KEY_SUITE:?}",
                pin.key_suite
            )));
        }
        pin.signer()?;
        Ok(pin)
    }

    /// The signer's public key as bytes.
    ///
    /// # Errors
    ///
    /// [`VerifyError::PinInvalid`] when the key is not 64 hex digits.
    pub fn signer(&self) -> Result<[u8; 32], VerifyError> {
        let mut key = [0_u8; 32];
        hex::decode_to_slice(&self.public_key, &mut key).map_err(|_| {
            VerifyError::PinInvalid("the public key is not 64 hexadecimal digits".to_owned())
        })?;
        Ok(key)
    }
}

/// What a signed, strictly opened store reports about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Observed {
    pub(crate) epoch: u32,
    pub(crate) witness_head: [u8; 32],
    pub(crate) record_count: usize,
}

/// Opens `path` as a verifier must: read-only, `Strict`, the one given key as
/// the only trusted signer, an epoch floor, and no unsigned tail served.
/// Reads every record, so a damaged one is found here.
pub(crate) fn inspect(
    path: &Path,
    signer: [u8; 32],
    min_epoch: u32,
) -> Result<Observed, VerifyError> {
    if let Err(e) = std::fs::metadata(path) {
        return Err(VerifyError::StoreUnreadable {
            path: path.to_owned(),
            reason: e.to_string(),
        });
    }
    let options = RvfOptions {
        trusted_signers: vec![signer],
        freshness: Some(Freshness::MinEpoch(min_epoch)),
        serve_signed_prefix: false,
        security_policy: SecurityPolicy::Strict,
        ..RvfOptions::default()
    };
    let store = RvfStore::open_with_policy(path, options, SecurityPolicy::Strict)
        .map_err(refusal_from_open)?;
    let ty = CustomSegmentType::new(RECORD_SEGMENT_TYPE)
        .map_err(|e| VerifyError::Damaged(e.to_string()))?;
    let stored = store
        .segment_dir()
        .iter()
        .filter(|entry| entry.3 == RECORD_SEGMENT_TYPE)
        .count();
    let live = store
        .list_segments(ty)
        .map_err(|e| VerifyError::Damaged(e.to_string()))?;
    if live.len() != stored {
        return Err(VerifyError::DuplicateKeys {
            stored,
            distinct: live.len(),
        });
    }
    Ok(Observed {
        epoch: store.epoch(),
        witness_head: *store.last_witness_hash(),
        record_count: stored,
    })
}

/// Maps the runtime's refusal at open to this crate's.
fn refusal_from_open(error: RvfError) -> VerifyError {
    match error {
        RvfError::Security(SecurityError::InvalidSignature { .. }) => VerifyError::BadSignature,
        RvfError::Security(SecurityError::UnknownSigner { .. }) => VerifyError::UnknownSigner,
        RvfError::Security(
            SecurityError::UnsignedManifest { .. }
            | SecurityError::ContentHashMismatch {
                pointer_name: "newer_manifest_beyond_signed_page",
                ..
            },
        ) => VerifyError::UnsignedTail,
        RvfError::Code(ErrorCode::StreamStaleEpoch) => VerifyError::StaleEpoch { pin_epoch: 0 },
        other => VerifyError::Damaged(other.to_string()),
    }
}

/// SHA-256 of a file and its size, streamed.
pub(crate) fn digest(path: &Path) -> std::io::Result<(String, u64)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut size = 0_u64;
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        size += u64::try_from(n).unwrap_or(0);
    }
    Ok((hex::encode(hasher.finalize()), size))
}

/// Describes the store at `path` as a pin record, trusting `signer` alone.
///
/// This is what [`crate::pack`] writes beside the store it has just built.
/// It also builds the pin for a store made some other way, which is how the
/// tests damage a real store and still pin the undamaged one.
///
/// # Errors
///
/// Any [`VerifyError`] the strict open or the record walk raises.
pub fn describe(path: &Path, signer: [u8; 32]) -> Result<Pin, VerifyError> {
    let observed = inspect(path, signer, 0)?;
    let (file_sha256, file_size) = digest(path).map_err(|e| VerifyError::StoreUnreadable {
        path: path.to_owned(),
        reason: e.to_string(),
    })?;
    Ok(Pin {
        format: PIN_FORMAT.to_owned(),
        file_sha256,
        file_size,
        epoch: observed.epoch,
        witness_head: hex::encode(observed.witness_head),
        record_count: u64::try_from(observed.record_count).unwrap_or(u64::MAX),
        public_key: hex::encode(signer),
        key_suite: KEY_SUITE.to_owned(),
        runtime: RUNTIME.to_owned(),
    })
}
