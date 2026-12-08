//! Where a member's consent to a remote route is recorded, and the check.
//!
//! Consent lives in one TOML file outside every workspace. A record names a
//! member, a route, the route's data class and the upstream's host, and it
//! matches only while all four equal the configuration, so a route that is
//! reclassified or pointed elsewhere needs a new consent. The file is read
//! again whenever it changes; while it cannot be read, no remote route is
//! allowed.
//!
//! ```toml
//! schema = "stratum-gateway-consent/1"
//!
//! [[consent]]
//! member = "<64 hex>"
//! route = "provider"
//! data_class = "internal"
//! upstream = "api.example.com"
//! recorded = "2026-12-08"            # optional, for the reader
//! reference = "ticket or grant id"   # optional, for the reader
//! ```

use std::collections::BTreeSet;
use std::fs;
use std::io::Read as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Deserialize;

use crate::config::{is_valid_member, owned_by_us, Route};

/// The only schema this build reads.
const SCHEMA: &str = "stratum-gateway-consent/1";
/// Most bytes of the consent file the gateway will read.
const MAX_CONSENT_BYTES: u64 = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    schema: String,
    #[serde(default)]
    consent: Vec<RawRecord>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRecord {
    member: String,
    route: String,
    data_class: String,
    upstream: String,
    // Read by people, not by the gateway; named so a typo is still an error.
    #[serde(rename = "recorded")]
    _recorded: Option<String>,
    #[serde(rename = "reference")]
    _reference: Option<String>,
}

/// One consent: member, route, data class, upstream host.
type Record = (String, String, String, String);

/// What identifies one state of the file on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
}

/// The answer for one member and one remote route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// A matching record exists.
    Recorded,
    /// The file was read and holds no matching record.
    Missing,
    /// No file is configured, or it cannot be read or is invalid.
    Unavailable,
}

#[derive(Debug)]
struct Cache {
    stamp: Option<Stamp>,
    records: Result<BTreeSet<Record>, String>,
}

/// The consent file, re-read when it changes.
#[derive(Debug)]
pub(crate) struct Consents {
    path: Option<PathBuf>,
    cache: Mutex<Cache>,
}

impl Consents {
    /// Reads `path` once. A file that cannot be read is not an error here:
    /// every check then answers [`Verdict::Unavailable`] until it can.
    pub(crate) fn open(path: Option<&Path>) -> Self {
        let consents = Self {
            path: path.map(Path::to_owned),
            cache: Mutex::new(Cache {
                stamp: None,
                records: Err("not read yet".to_owned()),
            }),
        };
        consents.refresh();
        consents
    }

    /// Re-reads the file if it changed, and returns why it is unusable, if
    /// it is.
    pub(crate) fn refresh(&self) -> Option<String> {
        let path = self.path.as_ref()?;
        let mut cache = self.cache.lock().expect("consent cache lock poisoned");
        let stamp = stamp_of(path);
        if stamp.is_none() || stamp != cache.stamp {
            cache.records = read(path);
            cache.stamp = stamp;
            match &cache.records {
                Ok(records) => tracing::info!(records = records.len(), "consent file read"),
                Err(why) => tracing::warn!(%why, "consent file unusable; remote routes refused"),
            }
        }
        cache.records.as_ref().err().cloned()
    }

    /// Whether `member` has consented to `route` as it is configured now.
    pub(crate) fn verdict(&self, member: &str, route: &Route) -> Verdict {
        if self.path.is_none() || self.refresh().is_some() {
            return Verdict::Unavailable;
        }
        let cache = self.cache.lock().expect("consent cache lock poisoned");
        let wanted = (
            member.to_owned(),
            route.name.clone(),
            route.data_class.clone(),
            route.host.clone(),
        );
        match &cache.records {
            Ok(records) if records.contains(&wanted) => Verdict::Recorded,
            Ok(_) => Verdict::Missing,
            Err(_) => Verdict::Unavailable,
        }
    }
}

fn stamp_of(path: &Path) -> Option<Stamp> {
    let meta = fs::symlink_metadata(path).ok()?;
    Some(Stamp {
        dev: meta.dev(),
        ino: meta.ino(),
        size: meta.size(),
        mtime: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
    })
}

/// Reads and validates the consent file. The message names the fault and no
/// record's content beyond its position.
fn read(path: &Path) -> Result<BTreeSet<Record>, String> {
    let shown = path.display();
    let meta = fs::symlink_metadata(path).map_err(|e| format!("consent_file {shown}: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "consent_file {shown} is a symlink; name the real file"
        ));
    }
    if !meta.is_file() {
        return Err(format!("consent_file {shown} is not a regular file"));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(format!(
            "consent_file {shown} is writable by group or others"
        ));
    }
    if !owned_by_us(&meta) {
        return Err(format!(
            "consent_file {shown} is owned by neither root nor the gateway's user"
        ));
    }
    let mut text = String::new();
    fs::File::open(path)
        .map_err(|e| format!("consent_file {shown}: {e}"))?
        .take(MAX_CONSENT_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("consent_file {shown}: {e}"))?;
    if u64::try_from(text.len()).unwrap_or(u64::MAX) > MAX_CONSENT_BYTES {
        return Err(format!(
            "consent_file {shown} is larger than {MAX_CONSENT_BYTES} bytes"
        ));
    }
    parse(&text).map_err(|why| format!("consent_file {shown}: {why}"))
}

fn parse(text: &str) -> Result<BTreeSet<Record>, String> {
    let raw: RawFile = toml::from_str(text).map_err(|e| e.message().to_owned())?;
    if raw.schema != SCHEMA {
        return Err(format!("schema is {:?}, not {SCHEMA:?}", raw.schema));
    }
    let mut records = BTreeSet::new();
    for (index, record) in raw.consent.into_iter().enumerate() {
        let position = index + 1;
        if !is_valid_member(&record.member) {
            return Err(format!(
                "consent {position}: member must be 64 lower-case hex characters"
            ));
        }
        if record.route.is_empty() || record.data_class.is_empty() || record.upstream.is_empty() {
            return Err(format!(
                "consent {position}: route, data_class and upstream must not be empty"
            ));
        }
        records.insert((
            record.member,
            record.route,
            record.data_class,
            record.upstream.to_ascii_lowercase(),
        ));
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMBER: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[test]
    fn a_record_is_read_with_its_four_parts() {
        let text = format!(
            "schema = \"{SCHEMA}\"\n[[consent]]\nmember = \"{MEMBER}\"\nroute = \"r\"\n\
             data_class = \"internal\"\nupstream = \"API.example.com\"\nrecorded = \"today\"\n"
        );
        let records = parse(&text).expect("valid");
        assert!(
            records.contains(&(
                MEMBER.to_owned(),
                "r".to_owned(),
                "internal".to_owned(),
                "api.example.com".to_owned()
            )),
            "{records:?}"
        );
    }

    #[test]
    fn a_wrong_schema_an_unknown_key_or_a_bad_member_is_refused() {
        let ok = format!(
            "schema = \"{SCHEMA}\"\n[[consent]]\nmember = \"{MEMBER}\"\nroute = \"r\"\n\
             data_class = \"c\"\nupstream = \"h\"\n"
        );
        assert!(parse(&ok).is_ok(), "the base text is valid");
        for (from, to) in [
            (SCHEMA, "stratum-gateway-consent/2"),
            ("route = \"r\"", "route = \"r\"\nroutes = [\"x\"]"),
            (MEMBER, "not-a-member"),
            ("upstream = \"h\"", "upstream = \"\""),
        ] {
            assert!(parse(&ok.replace(from, to)).is_err(), "{from} -> {to}");
        }
        assert!(parse("").is_err(), "a file without a schema");
    }
}
