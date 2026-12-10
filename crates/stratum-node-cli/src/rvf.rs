//! `stratum rvf pack` and `stratum rvf verify`: local, offline signed exports.
//!
//! Neither command needs a key file, a node or a network: the work is
//! `stratum-rvf`'s, and this module maps its refusals to exit codes and
//! writes the results.

use std::fs::File;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

use serde_json::json;
use stratum_rvf::{PackError, Pin, VerifyError};

use crate::error::CliError;
use crate::exit;
use crate::output::Output;

pub use stratum_rvf::Overwrite;

/// Where `rvf pack` reads its records.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RvfInput {
    /// Standard input (`-`).
    Stdin,
    /// A JSON-lines file.
    File(PathBuf),
}

/// The pin record's default path: the store's path with `.pin` appended.
pub fn default_pin_path(store: &Path) -> PathBuf {
    let mut name = store.as_os_str().to_owned();
    name.push(".pin");
    PathBuf::from(name)
}

fn refusal(code: &'static str, exit: u8, message: String) -> CliError {
    CliError::Rvf {
        code,
        exit,
        message,
    }
}

fn pack_error(error: PackError) -> CliError {
    match error {
        PackError::TooManyRecords { .. }
        | PackError::BadRecord { .. }
        | PackError::DuplicateKey { .. } => refusal(
            "rvf_input_refused",
            exit::RVF_INPUT_REFUSED,
            error.to_string(),
        ),
        PackError::Exists(_) | PackError::SamePath => CliError::Usage(error.to_string()),
        other => CliError::Local(other.to_string()),
    }
}

fn verify_error(error: &VerifyError) -> CliError {
    let (code, exit) = match error {
        VerifyError::DigestMismatch => ("rvf_digest_mismatch", exit::RVF_DIGEST),
        VerifyError::BadSignature => ("rvf_bad_signature", exit::RVF_SIGNATURE),
        VerifyError::StaleEpoch { .. } => ("rvf_rolled_back", exit::RVF_ROLLED_BACK),
        VerifyError::UnsignedTail => ("rvf_unsigned_tail", exit::RVF_UNSIGNED_TAIL),
        VerifyError::PinMismatch { .. } => ("rvf_pin_mismatch", exit::RVF_PIN_MISMATCH),
        VerifyError::DuplicateKeys { .. } => ("rvf_duplicate_keys", exit::RVF_DUPLICATE_KEYS),
        VerifyError::UnknownSigner => ("rvf_unknown_signer", exit::RVF_UNKNOWN_SIGNER),
        VerifyError::PinUnreadable { .. } | VerifyError::PinInvalid(_) => {
            ("rvf_pin_invalid", exit::RVF_PIN_INVALID)
        }
        _ => ("rvf_damaged", exit::RVF_DAMAGED),
    };
    refusal(code, exit, error.to_string())
}

fn pin_json(pin: &Pin) -> serde_json::Value {
    serde_json::to_value(pin).unwrap_or_default()
}

/// `stratum rvf pack`: writes the signed store and the pin record.
///
/// # Errors
///
/// [`CliError::Rvf`] (exit 74) when the input is refused,
/// [`CliError::Usage`] when a destination exists without `--force`, and
/// [`CliError::Local`] when reading or writing fails.
pub fn pack(
    output: Output,
    input: &RvfInput,
    store: &Path,
    pin: Option<&Path>,
    overwrite: Overwrite,
) -> Result<u8, CliError> {
    let pin_path = pin.map_or_else(|| default_pin_path(store), Path::to_owned);
    let packed = match input {
        RvfInput::Stdin => stratum_rvf::pack(io::stdin().lock(), store, &pin_path, overwrite),
        RvfInput::File(path) => {
            let file = File::open(path).map_err(|e| {
                CliError::Local(format!("cannot read the input {}: {e}", path.display()))
            })?;
            stratum_rvf::pack(BufReader::new(file), store, &pin_path, overwrite)
        }
    }
    .map_err(pack_error)?;
    output.json(&json!({
        "store": store.display().to_string(),
        "pin": pin_path.display().to_string(),
        "record_count": packed.pin.record_count,
        "epoch": packed.pin.epoch,
        "pin_record": pin_json(&packed.pin),
    }))?;
    output.line(&format!(
        "packed {} records into {}",
        packed.pin.record_count,
        store.display()
    ))?;
    output.line(&format!("pin record: {}", pin_path.display()))?;
    output.line(&format!("sha256: {}", packed.pin.file_sha256))?;
    output.line(&format!("epoch: {}", packed.pin.epoch))?;
    output.line(&format!("signer: {}", packed.pin.public_key))?;
    output.note(
        "keep the pin record apart from the store: it is what shows a rollback or a truncation. \
         The signing key was used once and discarded.",
    )?;
    Ok(exit::OK)
}

/// `stratum rvf verify`: checks a store against its pin record.
///
/// # Errors
///
/// [`CliError::Rvf`] with the exit code of the refusal (65 to 73).
pub fn verify(output: Output, store: &Path, pin: Option<&Path>) -> Result<u8, CliError> {
    let pin_path = pin.map_or_else(|| default_pin_path(store), Path::to_owned);
    let verified = stratum_rvf::verify(store, &pin_path).map_err(|e| verify_error(&e))?;
    output.json(&json!({
        "verified": true,
        "store": store.display().to_string(),
        "pin_record": pin_json(&verified.pin),
        "attested": false,
    }))?;
    output.line(&format!(
        "verified: {} is the file that was packed ({} records, epoch {})",
        store.display(),
        verified.pin.record_count,
        verified.pin.epoch
    ))?;
    output.line(&format!("signer: {}", verified.pin.public_key))?;
    output.note(
        "integrity against the pin record only: nothing here shows who made the pin record.",
    )?;
    Ok(exit::OK)
}
