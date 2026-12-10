//! Signed exports in the `RuVector` Format (RVF), packed and verified offline.
//!
//! `pack` turns JSON-lines records into one signed `.rvf` store, and writes a
//! separate **pin record**: the SHA-256 of the file, the manifest epoch, the
//! newest witness hash, the record count, the signer's public key and the
//! runtime version. `verify` opens the store read-only under the runtime's
//! `Strict` policy, with the pin's key as the only trusted signer and the
//! pin's epoch as the floor, and then checks the rest of the pin.
//!
//! Signing and verification are the `rvf-runtime` and `rvf-crypto` crates';
//! this crate adds no cryptography and no file format. Three facts about the
//! library shape what it does:
//!
//! * a signature proves who wrote a store, not that it is the newest state or
//!   that its tail is whole, so those facts live in the pin record, outside
//!   the file (as the node's audit-log tail hash does in a backup manifest);
//! * the runtime appends one record at a time and re-signs the whole manifest
//!   each time, so one pack is limited to [`MAX_RECORDS`] records;
//! * the runtime takes the signing key as raw bytes, so each pack generates a
//!   key of its own, signs, and drops it. No long-lived key exists.
//!
//! A pin without a statement from a person that they made it proves integrity
//! against itself only.
//!
//! ```
//! use std::io::Cursor;
//!
//! let dir = tempfile::tempdir()?;
//! let store = dir.path().join("notes.rvf");
//! let pin = dir.path().join("notes.rvf.pin");
//! let input = r#"{"namespace":"notes","key":"a","value":{"text":"one"}}
//! {"namespace":"notes","key":"b","value":"two"}"#;
//!
//! let packed = stratum_rvf::pack(Cursor::new(input), &store, &pin, stratum_rvf::Overwrite::Refuse)?;
//! assert_eq!(packed.pin.record_count, 2);
//!
//! let verified = stratum_rvf::verify(&store, &pin)?;
//! assert_eq!(verified.pin, packed.pin);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![forbid(unsafe_code)]

pub mod confine;
mod error;
pub mod exit;
mod pack;
mod pin;
mod record;
pub mod serve;
mod verify;

pub use error::{PackError, VerifyError};
pub use pack::{pack, Overwrite, Packed};
pub use pin::{describe, Pin, KEY_SUITE, PIN_FORMAT, RECORD_SEGMENT_TYPE, RUNTIME};
pub use record::{read_records, Record, MAX_KEY_BYTES, MAX_RECORDS, MAX_VALUE_BYTES};
pub use verify::{verify, Verified};
