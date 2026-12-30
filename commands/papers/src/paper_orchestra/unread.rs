//! What is there and cannot be read, kept apart from what is not there.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};

/// The text on one line: a file name can hold a line break or a terminal code.
pub(crate) fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            c if c.is_control() => c.escape_default().to_string(),
            c => c.to_string(),
        })
        .collect()
}

/// `None` when nothing has the name `path`. Every other failure stays one: a
/// file in a directory that may not be entered, or a link to nowhere.
pub(crate) fn optional<T>(path: &Path, result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == ErrorKind::NotFound && !path.is_symlink() => Ok(None),
        Err(e) => Err(e),
    }
}

/// The entries that a scan could not read, each once, with the reason.
#[derive(Default)]
pub(crate) struct Unread(pub(crate) BTreeMap<PathBuf, Error>);

impl Unread {
    pub(crate) fn note(&mut self, path: &Path, why: Error) {
        self.0.entry(path.to_path_buf()).or_insert(why);
    }

    /// The value, or `None` with the entry noted. For a name that the scan has
    /// seen, so one that has vanished since is noted too.
    pub(crate) fn seen<T>(&mut self, path: &Path, result: Result<T>) -> Option<T> {
        result.map_err(|e| self.note(path, e)).ok()
    }

    /// As [`Unread::seen`], for a name that need not be there.
    pub(crate) fn optional<T>(&mut self, path: &Path, result: Result<T>) -> Option<T> {
        self.seen(path, optional(path, result).transpose()?)
    }
}

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.len() {
            1 => write!(f, "1 entry could not be read:")?,
            n => write!(f, "{n} entries could not be read:")?,
        }
        for (path, why) in &self.0 {
            write!(f, "\n  - {}: {why}", one_line(&path.display().to_string()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_was_seen_and_is_gone_was_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        let mut unread = Unread::default();
        assert!(unread.optional(&gone, gone.metadata()).is_none());
        assert!(unread.0.is_empty());
        for _ in 0..2 {
            assert!(unread.seen(&gone, gone.metadata()).is_none());
        }
        assert_eq!(unread.0.len(), 1);
        assert!(unread
            .to_string()
            .starts_with("1 entry could not be read:\n  - "));
    }
}
