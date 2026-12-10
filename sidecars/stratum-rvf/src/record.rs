//! The JSON-lines input of `pack` and its limits.

use std::collections::HashMap;
use std::io::BufRead;

use serde::Deserialize;

use crate::error::PackError;

/// The most records one pack accepts.
///
/// `rvf-runtime` has no batch append: each record is written and the whole
/// manifest is re-signed, so the bytes written grow with the square of the
/// record count, and every append is flushed to disk. Measured in release mode
/// on a quiet disk, with records of about 400 bytes (`tests/measure.rs`, one
/// machine): 500 records took 6.8 s and made a 7.7 MiB store; 1,000 took 18.5 s
/// and 27.1 MiB; 2,000 took 29.1 s and 101.2 MiB (appending through the
/// runtime, over this cap). The time is tolerable at 2,000; the store size
/// is what climbs fastest (about 3.7 times for twice the records), so the cap
/// stays at the size already measured through `pack` itself.
pub const MAX_RECORDS: usize = 1_000;

/// The longest key the runtime stores, in bytes (`namespace`, a NUL, `key`).
pub const MAX_KEY_BYTES: usize = 255;

/// The longest value, in bytes of compact JSON. This is the runtime's own
/// limit (16 MiB), checked here so the refusal names the line.
pub const MAX_VALUE_BYTES: usize = 16 * 1024 * 1024;

/// One input line: `{"namespace": "...", "key": "...", "value": <any JSON>}`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    namespace: String,
    key: String,
    value: serde_json::Value,
}

/// A validated record, ready to append.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The runtime key: `namespace`, a NUL byte, `key`.
    pub(crate) store_key: Vec<u8>,
    /// The value as compact JSON.
    pub(crate) value: Vec<u8>,
}

impl Record {
    /// The key as stored: `namespace`, a NUL byte, `key`.
    pub fn store_key(&self) -> &[u8] {
        &self.store_key
    }

    /// The value as stored: compact JSON.
    pub fn value(&self) -> &[u8] {
        &self.value
    }
}

/// Reads and validates every record of a JSON-lines input.
///
/// Blank lines are skipped. Nothing is written anywhere.
///
/// # Errors
///
/// [`PackError::BadRecord`] for a line that is not valid JSON of the expected
/// shape, has an empty or NUL-bearing namespace or key, a key over
/// [`MAX_KEY_BYTES`] or a value over [`MAX_VALUE_BYTES`];
/// [`PackError::DuplicateKey`] naming both lines of a repeated
/// `(namespace, key)`; [`PackError::TooManyRecords`] over [`MAX_RECORDS`];
/// [`PackError::Input`] when reading fails.
pub fn read_records(input: impl BufRead) -> Result<Vec<Record>, PackError> {
    let mut records = Vec::new();
    let mut seen: HashMap<Vec<u8>, usize> = HashMap::new();
    for (index, line) in input.lines().enumerate() {
        let number = index + 1;
        let line = line.map_err(PackError::Input)?;
        if line.trim().is_empty() {
            continue;
        }
        if records.len() == MAX_RECORDS {
            return Err(PackError::TooManyRecords { limit: MAX_RECORDS });
        }
        let parsed: Line = serde_json::from_str(&line).map_err(|e| PackError::BadRecord {
            line: number,
            reason: format!("not a record of the form {{\"namespace\", \"key\", \"value\"}}: {e}"),
        })?;
        let bad = |reason: &str| PackError::BadRecord {
            line: number,
            reason: reason.to_owned(),
        };
        if parsed.namespace.is_empty() || parsed.key.is_empty() {
            return Err(bad("the namespace and the key must not be empty"));
        }
        if parsed.namespace.contains('\0') || parsed.key.contains('\0') {
            return Err(bad("the namespace and the key must not contain a NUL byte"));
        }
        let mut store_key = Vec::with_capacity(parsed.namespace.len() + 1 + parsed.key.len());
        store_key.extend_from_slice(parsed.namespace.as_bytes());
        store_key.push(0);
        store_key.extend_from_slice(parsed.key.as_bytes());
        if store_key.len() > MAX_KEY_BYTES {
            return Err(PackError::BadRecord {
                line: number,
                reason: format!(
                    "the namespace and key together take {} bytes; the limit is {MAX_KEY_BYTES}",
                    store_key.len()
                ),
            });
        }
        let value = serde_json::to_vec(&parsed.value).map_err(|e| PackError::BadRecord {
            line: number,
            reason: format!("the value cannot be written: {e}"),
        })?;
        if value.len() > MAX_VALUE_BYTES {
            return Err(PackError::BadRecord {
                line: number,
                reason: format!(
                    "the value takes {} bytes; the limit is {MAX_VALUE_BYTES}",
                    value.len()
                ),
            });
        }
        if let Some(&first) = seen.get(&store_key) {
            return Err(PackError::DuplicateKey {
                first,
                second: number,
            });
        }
        seen.insert(store_key.clone(), number);
        records.push(Record { store_key, value });
    }
    Ok(records)
}
