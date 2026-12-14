//! The vault manifest: the one mutable resource of a vault revision.
//!
//! A manifest is a JSON document naming every file of a revision with its
//! real vault-relative path, the pod name of its bytes, its size and its
//! SHA-256. Everything read from the pod passes [`Manifest::parse`], which
//! refuses a hostile or damaged document whole.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// The `format` value this client writes and reads.
pub(crate) const FORMAT: &str = "stratum-vault-manifest/1";

/// The most bytes a manifest may have: half of the default
/// `limits.max_pod_body_bytes` (16 MiB), so a default node accepts it.
pub(crate) const MAX_MANIFEST_BYTES: u64 = 8 * 1024 * 1024;

/// The most bytes a file of the vault may have: the largest body any node
/// accepts.
pub(crate) const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;

/// The folder the state file lives in, never synced.
pub(crate) const STATE_DIR: &str = ".stratum-vault";

/// The editor configuration folder, synced only on request.
pub(crate) const OBSIDIAN_DIR: &str = ".obsidian";

/// Top-level folders that are never synced.
pub(crate) const NEVER_SYNCED: [&str; 3] = [STATE_DIR, ".trash", ".git"];

/// Whether the editor configuration folder is part of the vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Config {
    /// `.obsidian/` is not synced (the default).
    Left,
    /// `.obsidian/` is synced.
    Synced,
}

impl From<bool> for Config {
    fn from(synced: bool) -> Self {
        if synced {
            Self::Synced
        } else {
            Self::Left
        }
    }
}

/// A length as a `u64`.
pub(crate) fn len_u64(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// One file of a revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    /// The real vault-relative path, `/`-separated UTF-8.
    pub(crate) path: String,
    /// The pod name of the bytes: the lower-case hex SHA-256.
    pub(crate) pod: String,
    /// The size in bytes.
    pub(crate) size: u64,
    /// The lower-case hex SHA-256 of the bytes.
    pub(crate) sha256: String,
}

/// A vault revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub(crate) format: String,
    pub(crate) vault: String,
    pub(crate) revision: u64,
    pub(crate) files: Vec<Entry>,
}

/// Why a manifest was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ManifestError {
    /// The document is not a manifest.
    #[error("the manifest is not valid JSON of the expected shape: {0}")]
    Shape(String),
    /// The document is larger than a manifest may be.
    #[error("the manifest is larger than {MAX_MANIFEST_BYTES} bytes")]
    TooLarge,
    /// The `format` is not one this client reads.
    #[error("the manifest format {0:?} is not one this client reads")]
    Format(String),
    /// The manifest is for another vault.
    #[error("the manifest is for vault {found:?}, not {expected:?}")]
    Vault {
        /// The vault name in the document.
        found: String,
        /// The vault name asked for.
        expected: String,
    },
    /// An entry or the document as a whole is not acceptable.
    #[error("{0}")]
    Entry(String),
}

impl Manifest {
    /// An empty manifest of `revision`.
    pub(crate) fn new(vault: &str, revision: u64, files: Vec<Entry>) -> Self {
        Self {
            format: FORMAT.to_owned(),
            vault: vault.to_owned(),
            revision,
            files,
        }
    }

    /// Serialises the manifest compactly, files in path order.
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        let mut sorted = self.clone();
        sorted.files.sort_by(|a, b| a.path.cmp(&b.path));
        serde_json::to_vec(&sorted).expect("a manifest always serialises")
    }

    /// Parses and checks a manifest read from the pod.
    ///
    /// # Errors
    ///
    /// [`ManifestError`] for any document a hostile or damaged pod could
    /// hand over: wrong shape or `format`, another vault, a path that is not
    /// a plain vault-relative path, a duplicate or case-folded duplicate, a
    /// file that is also a directory, a pod name that is not the SHA-256, a
    /// size over [`MAX_FILE_BYTES`], or a path under a never-synced folder.
    /// Entries under `.obsidian/` are accepted whatever the folder's own
    /// setting: see [`in_editor_config`].
    pub(crate) fn parse(bytes: &[u8], vault: &str) -> Result<Self, ManifestError> {
        if len_u64(bytes.len()) > MAX_MANIFEST_BYTES {
            return Err(ManifestError::TooLarge);
        }
        let manifest: Self = serde_json::from_slice(bytes)
            .map_err(|err| ManifestError::Shape(crate::output::sanitize(&err.to_string())))?;
        if manifest.format != FORMAT {
            return Err(ManifestError::Format(crate::output::sanitize(
                &manifest.format,
            )));
        }
        if manifest.vault != vault {
            return Err(ManifestError::Vault {
                found: crate::output::sanitize(&manifest.vault),
                expected: vault.to_owned(),
            });
        }
        manifest.check()?;
        Ok(manifest)
    }

    fn check(&self) -> Result<(), ManifestError> {
        let refuse = |message: String| Err(ManifestError::Entry(message));
        if self.revision == 0 {
            return refuse("the manifest revision is 0".to_owned());
        }
        let mut seen = BTreeSet::new();
        let mut folded = BTreeSet::new();
        let mut dirs = BTreeSet::new();
        for entry in &self.files {
            // `.obsidian/` entries are always acceptable here: a device that
            // does not sync that folder ignores them and carries them forward.
            if let Err(why) = check_path(&entry.path, Config::Synced) {
                return refuse(format!(
                    "the path {:?} is refused: {why}",
                    crate::output::sanitize(&entry.path)
                ));
            }
            if !is_sha256_hex(&entry.sha256) || entry.pod != entry.sha256 {
                return refuse(format!(
                    "the entry {:?} does not name its bytes by their SHA-256",
                    entry.path
                ));
            }
            if entry.size > MAX_FILE_BYTES {
                return refuse(format!("the entry {:?} is over the size limit", entry.path));
            }
            if !seen.insert(entry.path.as_str()) {
                return refuse(format!("the path {:?} is listed twice", entry.path));
            }
            if !folded.insert(entry.path.to_ascii_lowercase()) {
                return refuse(format!(
                    "the path {:?} differs from another only by case",
                    entry.path
                ));
            }
            let mut end = 0;
            while let Some(at) = entry.path[end..].find('/') {
                end += at;
                dirs.insert(entry.path[..end].to_ascii_lowercase());
                end += 1;
            }
        }
        for lower in &folded {
            if dirs.contains(lower) {
                return refuse(format!("the path {lower:?} is both a file and a folder"));
            }
        }
        Ok(())
    }
}

/// Whether `path` is under the editor configuration folder (`.obsidian/`,
/// at the top level, any case).
///
/// A device that does not sync that folder ignores such entries when it
/// pulls and carries them forward unchanged when it pushes, so two devices
/// with different settings never refuse each other's manifests.
pub(crate) fn in_editor_config(path: &str) -> bool {
    path.split('/')
        .next()
        .is_some_and(|first| first.eq_ignore_ascii_case(OBSIDIAN_DIR))
}

/// Returns `true` for 64 lower-case hex digits.
pub(crate) fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Checks a vault-relative path: plain, relative, `/`-separated, not under
/// a folder that is never synced.
///
/// # Errors
///
/// A short reason.
pub(crate) fn check_path(path: &str, config: Config) -> Result<(), &'static str> {
    if path.is_empty() {
        return Err("it is empty");
    }
    if path.starts_with('/') {
        return Err("it is absolute");
    }
    if path.contains('\\') {
        return Err("it has a backslash");
    }
    if path.chars().any(char::is_control) {
        return Err("it has a control character");
    }
    let mut segments = path.split('/');
    let first = segments.clone().next().unwrap_or("");
    if first.len() >= 2 && first.as_bytes()[1] == b':' && first.as_bytes()[0].is_ascii_alphabetic()
    {
        return Err("it has a drive letter");
    }
    for segment in &mut segments {
        match segment {
            "" => return Err("it has an empty segment"),
            "." | ".." => return Err("it has a . or .. segment"),
            _ => {}
        }
        if segment.len() > 255 {
            return Err("a segment is longer than 255 bytes");
        }
    }
    let lower = first.to_ascii_lowercase();
    if NEVER_SYNCED.contains(&lower.as_str()) {
        return Err("it is under a folder that is never synced");
    }
    if lower == OBSIDIAN_DIR && config == Config::Left {
        return Err("it is under the editor configuration folder");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3";

    fn entry(path: &str) -> Entry {
        Entry {
            path: path.to_owned(),
            pod: H.to_owned(),
            size: 3,
            sha256: H.to_owned(),
        }
    }

    fn parse(files: Vec<Entry>) -> Result<Manifest, ManifestError> {
        let bytes = Manifest::new("main", 1, files).to_bytes();
        Manifest::parse(&bytes, "main")
    }

    /// VS3: awkward names are carried verbatim and come back unchanged.
    #[test]
    fn vs3_awkward_names_round_trip_through_the_manifest() {
        let long = "n".repeat(250);
        let deep = format!("{}/{long}.md", vec!["d"; 20].join("/"));
        let names = [
            "Daily/2026-12-14 Café.md",
            "100% done #1.md",
            "UPPER lower.MD",
            "x.acl",
            "x.meta",
            ".hidden",
            "日本語/ノート.md",
            long.as_str(),
            deep.as_str(),
        ];
        let files: Vec<Entry> = names.iter().map(|n| entry(n)).collect();
        let back = parse(files).expect("every name is accepted");
        let mut got: Vec<&str> = back.files.iter().map(|e| e.path.as_str()).collect();
        let mut want = names.to_vec();
        got.sort_unstable();
        want.sort_unstable();
        assert_eq!(got, want);
    }

    /// VS16: a hostile or damaged manifest is refused whole.
    #[test]
    fn vs16_a_hostile_manifest_is_refused_whole() {
        let bad_paths = [
            "/etc/passwd",
            "../up.md",
            "a/../../up.md",
            "a/./b.md",
            "a//b.md",
            "a\\b.md",
            "a\0b.md",
            "a\nb.md",
            "C:/Windows/x",
            ".stratum-vault/state.json",
            ".STRATUM-VAULT/state.json",
            ".git/config",
            ".trash/x.md",
            "",
            "a/",
        ];
        for path in bad_paths {
            let err = parse(vec![entry("ok.md"), entry(path)]).expect_err(path);
            assert!(matches!(err, ManifestError::Entry(_)), "{path}: {err}");
        }
        assert!(
            parse(vec![entry("a.md"), entry("a.md")]).is_err(),
            "duplicate"
        );
        assert!(
            parse(vec![entry("A.md"), entry("a.MD")]).is_err(),
            "case-fold duplicate"
        );
        assert!(
            parse(vec![entry("a"), entry("a/b.md")]).is_err(),
            "file and folder"
        );
        let mut bad = entry("a.md");
        bad.pod = "b".repeat(64);
        assert!(parse(vec![bad]).is_err(), "pod name is not the digest");
        let mut upper = entry("a.md");
        upper.sha256 = H.to_uppercase();
        upper.pod = upper.sha256.clone();
        assert!(parse(vec![upper]).is_err(), "upper-case digest");
        let mut huge = entry("a.md");
        huge.size = MAX_FILE_BYTES + 1;
        assert!(parse(vec![huge]).is_err(), "size over the limit");
        let mut m = Manifest::new("main", 1, vec![entry("a.md")]);
        m.format = "stratum-vault-manifest/2".to_owned();
        assert!(matches!(
            Manifest::parse(&m.to_bytes(), "main"),
            Err(ManifestError::Format(_))
        ));
        let m = Manifest::new("other", 1, vec![entry("a.md")]);
        assert!(matches!(
            Manifest::parse(&m.to_bytes(), "main"),
            Err(ManifestError::Vault { .. })
        ));
        assert!(Manifest::parse(b"{\"nope\":1}", "main").is_err());
        assert!(Manifest::parse(b"not json", "main").is_err());
        let zero = Manifest::new("main", 0, vec![entry("a.md")]);
        assert!(Manifest::parse(&zero.to_bytes(), "main").is_err());
    }

    /// The configuration folder is a manifest path whatever a device's own
    /// setting is; only a device that syncs it acts on those entries.
    #[test]
    fn the_obsidian_folder_is_always_a_manifest_path() {
        let bytes = Manifest::new("main", 1, vec![entry(".obsidian/app.json")]).to_bytes();
        assert!(Manifest::parse(&bytes, "main").is_ok());
        assert!(in_editor_config(".obsidian/app.json"));
        assert!(in_editor_config(".OBSIDIAN/x"));
        assert!(!in_editor_config("sub/.obsidian/x"));
        assert!(!in_editor_config("obsidian/x"));
    }

    /// VS17: the manifest limit is stated and enforced on read.
    #[test]
    fn an_oversized_manifest_is_refused_on_read() {
        let big = vec![b' '; usize::try_from(MAX_MANIFEST_BYTES).expect("fits") + 1];
        assert_eq!(Manifest::parse(&big, "main"), Err(ManifestError::TooLarge));
    }
}
