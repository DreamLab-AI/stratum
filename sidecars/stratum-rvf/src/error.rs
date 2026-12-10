//! The refusals of `pack` and `verify`, each in plain language.

use std::path::PathBuf;

/// Why [`crate::pack`] refused to write a store.
///
/// Every variant is raised before any output file exists, except
/// [`PackError::Write`], which removes what it had begun.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PackError {
    /// The input holds more records than one pack accepts.
    #[error(
        "the input holds more than {limit} records; the RVF runtime re-signs the whole manifest \
         for every record, so one pack is limited. Split the input and pack each part"
    )]
    TooManyRecords {
        /// The limit, [`crate::MAX_RECORDS`].
        limit: usize,
    },
    /// A line of the input is not an acceptable record.
    #[error("line {line}: {reason}")]
    BadRecord {
        /// One-based line number in the input.
        line: usize,
        /// What is wrong, in plain language.
        reason: String,
    },
    /// Two lines carry the same `(namespace, key)`; the store keeps only the
    /// latest of two, so the input is refused rather than silently thinned.
    #[error("line {second} repeats the namespace and key of line {first}")]
    DuplicateKey {
        /// Line of the first occurrence.
        first: usize,
        /// Line of the repeat.
        second: usize,
    },
    /// The input could not be read.
    #[error("cannot read the input: {0}")]
    Input(#[source] std::io::Error),
    /// An output path already exists and overwriting was not asked for.
    #[error("{} already exists; pass --force to replace it", .0.display())]
    Exists(PathBuf),
    /// The two output paths are the same file.
    #[error("the store and the pin record must be different files")]
    SamePath,
    /// Writing the store or the pin record failed.
    #[error("cannot write the store: {0}")]
    Write(String),
    /// The finished store did not verify against the pin built from it, which
    /// would be a defect; nothing is left on disk.
    #[error("the store just written did not verify: {0}")]
    SelfCheck(#[source] Box<VerifyError>),
}

/// Why [`crate::verify`] refused a store. Each variant is a distinct refusal
/// with its own test; the order of the checks is the order of the variants.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum VerifyError {
    /// The pin record could not be read.
    #[error("cannot read the pin record {}: {reason}", .path.display())]
    PinUnreadable {
        /// The pin record's path.
        path: PathBuf,
        /// The system's reason.
        reason: String,
    },
    /// The pin record is not a pin record this version understands.
    #[error("the pin record is not valid: {0}")]
    PinInvalid(String),
    /// The store file could not be read at all.
    #[error("cannot read the store {}: {reason}", .path.display())]
    StoreUnreadable {
        /// The store's path.
        path: PathBuf,
        /// The system's reason.
        reason: String,
    },
    /// The signed root page does not verify: the store was altered, or its
    /// signature is damaged.
    #[error("the store's signature does not verify; it has been altered or damaged")]
    BadSignature,
    /// The store is validly signed, but not by the key in the pin record.
    #[error("the store is signed by a different key than the pin record names")]
    UnknownSigner,
    /// The store's newest signed state is older than the pin record's epoch:
    /// it has been rolled back.
    #[error(
        "the store is an older state than the pin record: its epoch is below {pin_epoch}; \
         it has been rolled back"
    )]
    StaleEpoch {
        /// The epoch the pin record requires at least.
        pin_epoch: u32,
    },
    /// Bytes follow the last signed state, or the signed state is missing:
    /// the store was truncated, or a commit was interrupted or planted.
    #[error(
        "the store has no complete signed state at its end; it has been truncated, \
         or bytes were added after the last signature"
    )]
    UnsignedTail,
    /// The store opened but a record or segment failed its own check.
    #[error("the store is damaged: {0}")]
    Damaged(String),
    /// More than one record in the store carries the same `(namespace, key)`.
    #[error(
        "the store holds {stored} record entries but only {distinct} distinct keys; \
         a key appears more than once"
    )]
    DuplicateKeys {
        /// Record entries in the store.
        stored: usize,
        /// Distinct keys among them.
        distinct: usize,
    },
    /// The store's signed state is not the state the pin record names.
    #[error(
        "the store does not match the pin record: {field} is {found}, the pin record says {pinned}"
    )]
    PinMismatch {
        /// Which field differs.
        field: &'static str,
        /// The value found in the store.
        found: String,
        /// The value in the pin record.
        pinned: String,
    },
    /// Every signed check passed but the file's SHA-256 is not the pinned one.
    #[error(
        "the file's SHA-256 differs from the pin record; the file is not the one that was packed"
    )]
    DigestMismatch,
}
