//! `verify`: a store and its pin record, or a plain-language refusal.

use std::path::Path;

use crate::error::VerifyError;
use crate::pin::{digest, inspect, Pin};

/// What a successful verification established.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Verified {
    /// The pin record the store matched.
    pub pin: Pin,
}

/// Verifies the store at `store` against the pin record at `pin_path`.
///
/// The checks run in this order, and each refusal is its own
/// [`VerifyError`]:
///
/// 1. the runtime opens the store read-only under its `Strict` policy with
///    the pin's key as the only trusted signer, the pin's epoch as the floor
///    and no unsigned tail served: a different signer, an altered or damaged
///    signed state, a rollback and a truncated or extended tail are refused
///    here;
/// 2. every record is read, and a key that appears twice is refused;
/// 3. the epoch, the witness head and the record count equal the pin's;
/// 4. the SHA-256 of the whole file equals the pin's, last, so that it never
///    hides which of the earlier checks would have refused.
///
/// Nothing is written and nothing leaves the machine.
///
/// # Errors
///
/// A [`VerifyError`] naming the first check that failed.
pub fn verify(store: &Path, pin_path: &Path) -> Result<Verified, VerifyError> {
    let text = std::fs::read_to_string(pin_path).map_err(|e| VerifyError::PinUnreadable {
        path: pin_path.to_owned(),
        reason: e.to_string(),
    })?;
    let pin = Pin::from_json(&text)?;
    let signer = pin.signer()?;
    let observed = inspect(store, signer, pin.epoch).map_err(|e| match e {
        VerifyError::StaleEpoch { .. } => VerifyError::StaleEpoch {
            pin_epoch: pin.epoch,
        },
        other => other,
    })?;
    let mismatch = |field: &'static str, found: String, pinned: &str| {
        Err(VerifyError::PinMismatch {
            field,
            found,
            pinned: pinned.to_owned(),
        })
    };
    if observed.epoch != pin.epoch {
        return mismatch("epoch", observed.epoch.to_string(), &pin.epoch.to_string());
    }
    let head = hex::encode(observed.witness_head);
    if head != pin.witness_head {
        return mismatch("witness head", head, &pin.witness_head);
    }
    if u64::try_from(observed.record_count).ok() != Some(pin.record_count) {
        return mismatch(
            "record count",
            observed.record_count.to_string(),
            &pin.record_count.to_string(),
        );
    }
    let (sha, size) = digest(store).map_err(|e| VerifyError::StoreUnreadable {
        path: store.to_owned(),
        reason: e.to_string(),
    })?;
    if sha != pin.file_sha256 || size != pin.file_size {
        return Err(VerifyError::DigestMismatch);
    }
    Ok(Verified { pin })
}
