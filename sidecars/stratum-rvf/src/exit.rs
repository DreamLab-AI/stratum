//! The process exit codes of `stratum-rvf`, and the refusal each one names.
//!
//! The numbers are stable across releases, so a script written against them
//! keeps working. They continue the `stratum` command's own table (64 is its
//! usage code). Codes 65 to 74
//! name a refusal of `verify` or `pack`; they sit above 64 so that they cannot
//! be mistaken for a local failure.
//!
//! | Code | Meaning |
//! |---|---|
//! | 0 | Success |
//! | 1 | Local failure: reading the input, writing the output, the clock or the random source |
//! | 64 | Invalid command line, or a destination that exists without `--force` |
//! | 65 | `verify`: the file's SHA-256 differs from the pin record, though every signed check passed |
//! | 66 | `verify`: the store's signature does not verify (altered or damaged) |
//! | 67 | `verify`: rolled back to an older signed state than the pin record's epoch |
//! | 68 | `verify`: no complete signed state at the end of the store (truncated, or bytes added after the last signature) |
//! | 69 | `verify`: the epoch, witness head or record count differs from the pin record |
//! | 70 | `verify`: a record key appears more than once |
//! | 71 | `verify`: signed by a different key than the pin record names |
//! | 72 | `verify`: the store cannot be read, or a record in it is damaged |
//! | 73 | `verify`: the pin record cannot be read or is not valid |
//! | 74 | `pack`: the input was refused (a bad line, a repeated key, too many records); nothing was written |

use crate::{PackError, VerifyError};

/// Success.
pub const OK: u8 = 0;
/// Local failure.
pub const LOCAL: u8 = 1;
/// Invalid command line, or a destination that exists.
pub const USAGE: u8 = 64;
/// `verify`: the SHA-256 differs from the pin record.
pub const DIGEST: u8 = 65;
/// `verify`: the signature does not verify.
pub const SIGNATURE: u8 = 66;
/// `verify`: rolled back to an older signed state.
pub const ROLLED_BACK: u8 = 67;
/// `verify`: truncated, or bytes after the last signature.
pub const UNSIGNED_TAIL: u8 = 68;
/// `verify`: epoch, witness head or record count differs from the pin.
pub const PIN_MISMATCH: u8 = 69;
/// `verify`: a record key appears more than once.
pub const DUPLICATE_KEYS: u8 = 70;
/// `verify`: signed by a different key than the pin names.
pub const UNKNOWN_SIGNER: u8 = 71;
/// `verify`: the store is unreadable or damaged.
pub const DAMAGED: u8 = 72;
/// `verify`: the pin record is unreadable or invalid.
pub const PIN_INVALID: u8 = 73;
/// `pack`: the input was refused.
pub const INPUT_REFUSED: u8 = 74;

/// A refusal's stable machine name and exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Refusal {
    /// A stable snake-case name, such as `rvf_digest_mismatch`.
    pub code: &'static str,
    /// The process exit code.
    pub exit: u8,
}

/// The refusal a [`VerifyError`] stands for.
#[must_use]
pub fn for_verify(error: &VerifyError) -> Refusal {
    let (code, exit) = match error {
        VerifyError::DigestMismatch => ("rvf_digest_mismatch", DIGEST),
        VerifyError::BadSignature => ("rvf_bad_signature", SIGNATURE),
        VerifyError::StaleEpoch { .. } => ("rvf_rolled_back", ROLLED_BACK),
        VerifyError::UnsignedTail => ("rvf_unsigned_tail", UNSIGNED_TAIL),
        VerifyError::PinMismatch { .. } => ("rvf_pin_mismatch", PIN_MISMATCH),
        VerifyError::DuplicateKeys { .. } => ("rvf_duplicate_keys", DUPLICATE_KEYS),
        VerifyError::UnknownSigner => ("rvf_unknown_signer", UNKNOWN_SIGNER),
        VerifyError::PinUnreadable { .. } | VerifyError::PinInvalid(_) => {
            ("rvf_pin_invalid", PIN_INVALID)
        }
        _ => ("rvf_damaged", DAMAGED),
    };
    Refusal { code, exit }
}

/// The refusal a [`PackError`] stands for.
#[must_use]
pub fn for_pack(error: &PackError) -> Refusal {
    let (code, exit) = match error {
        PackError::TooManyRecords { .. }
        | PackError::BadRecord { .. }
        | PackError::DuplicateKey { .. } => ("rvf_input_refused", INPUT_REFUSED),
        PackError::Exists(_) | PackError::SamePath => ("rvf_usage", USAGE),
        _ => ("rvf_local", LOCAL),
    };
    Refusal { code, exit }
}
