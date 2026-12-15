//! Reading the folder: what is there, and what cannot be synced.
//!
//! The walk never follows a symbolic link: it uses `symlink_metadata`, so a
//! link to a file or a directory, inside or outside the folder, is listed as
//! skipped and never read.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read as _;
use std::path::Path;

use sha2::{Digest as _, Sha256};

use super::manifest::{check_path, len_u64, Config, MAX_FILE_BYTES, NEVER_SYNCED, OBSIDIAN_DIR};

/// A file found in the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Local {
    pub(crate) sha256: String,
    pub(crate) size: u64,
}

/// A path that was not synced, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Skipped {
    pub(crate) path: String,
    pub(crate) reason: String,
}

/// What the folder holds.
#[derive(Debug, Default)]
pub(crate) struct Scan {
    pub(crate) files: BTreeMap<String, Local>,
    pub(crate) skipped: Vec<Skipped>,
}

impl Scan {
    /// The paths that are present but not synced.
    pub(crate) fn skipped_paths(&self) -> BTreeSet<&str> {
        self.skipped.iter().map(|s| s.path.as_str()).collect()
    }
}

/// Whether `path`, or any folder above it, is in `skipped`.
///
/// A folder the scan could not read, or that was replaced by a link, hides
/// everything under it: those files are not gone, they are unknown, so no
/// plan may treat them as deleted.
pub(crate) fn is_covered(skipped: &BTreeSet<&str>, path: &str) -> bool {
    if skipped.contains(path) {
        return true;
    }
    let mut end = 0;
    while let Some(at) = path[end..].find('/') {
        end += at;
        if skipped.contains(&path[..end]) {
            return true;
        }
        end += 1;
    }
    false
}

/// Hashes `bytes` as the lower-case hex SHA-256.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// How the walk looks at a path without following a link.
type Stat<'a> = &'a dyn Fn(&Path) -> Result<fs::Metadata, std::io::Error>;

/// Walks `root`.
pub(crate) fn scan(root: &Path, config: Config) -> Result<Scan, std::io::Error> {
    scan_with(root, config, &|path| fs::symlink_metadata(path))
}

/// Walks `root`, looking at every path with `stat` (so a test can make a
/// file vanish between the listing and the look).
pub(crate) fn scan_with(
    root: &Path,
    config: Config,
    stat: Stat<'_>,
) -> Result<Scan, std::io::Error> {
    let mut found = Scan::default();
    walk(root, "", config, stat, &mut found)?;
    // Two names that differ only by ASCII case cannot both be in a manifest:
    // the later one in path order is skipped.
    let mut folded: BTreeMap<String, String> = BTreeMap::new();
    let mut clashes = Vec::new();
    for path in found.files.keys() {
        let lower = path.to_ascii_lowercase();
        if let Some(first) = folded.get(&lower) {
            clashes.push((path.clone(), first.clone()));
        } else {
            folded.insert(lower, path.clone());
        }
    }
    for (path, first) in clashes {
        found.files.remove(&path);
        found.skipped.push(Skipped {
            path,
            reason: format!("its name differs from {first:?} only by case"),
        });
    }
    found.skipped.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(found)
}

/// Lists the names in `dir`.
fn list(dir: &Path) -> Result<Vec<std::ffi::OsString>, std::io::Error> {
    #[cfg(test)]
    if FAIL_LISTING.with(|failing| failing.borrow().iter().any(|path| path == dir)) {
        return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
    }
    fs::read_dir(dir)
        .and_then(|entries| entries.map(|entry| entry.map(|e| e.file_name())).collect())
}

#[cfg(test)]
thread_local! {
    /// Folders whose listing fails with "permission denied" on this thread:
    /// the same as an unreadable folder, whoever runs the tests (root reads
    /// through a mode of 000).
    pub(crate) static FAIL_LISTING: std::cell::RefCell<Vec<std::path::PathBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn walk(
    dir: &Path,
    prefix: &str,
    config: Config,
    stat: Stat<'_>,
    found: &mut Scan,
) -> Result<(), std::io::Error> {
    let listing = list(dir);
    let mut names = match listing {
        Ok(names) => names,
        // The folder itself must be readable; a subfolder that is not is
        // skipped, and so is everything under it.
        Err(err) if !prefix.is_empty() => {
            found.skipped.push(Skipped {
                path: prefix.trim_end_matches('/').to_owned(),
                reason: format!("the folder cannot be read: {err}"),
            });
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    names.sort();
    for name in names {
        let shown = name.to_string_lossy().into_owned();
        let Some(utf8) = name.to_str() else {
            found.skipped.push(Skipped {
                path: format!("{prefix}{shown}"),
                reason: "its name is not UTF-8".to_owned(),
            });
            continue;
        };
        let relative = format!("{prefix}{utf8}");
        if prefix.is_empty() {
            let lower = utf8.to_ascii_lowercase();
            if NEVER_SYNCED.contains(&lower.as_str())
                || (lower == OBSIDIAN_DIR && config == Config::Left)
            {
                continue;
            }
        }
        let path = dir.join(&name);
        let meta = match stat(&path) {
            Ok(meta) => meta,
            Err(err) => {
                found.skipped.push(Skipped {
                    path: relative,
                    reason: if err.kind() == std::io::ErrorKind::NotFound {
                        "it vanished while the folder was read".to_owned()
                    } else {
                        format!("it cannot be examined: {err}")
                    },
                });
                continue;
            }
        };
        let kind = meta.file_type();
        if kind.is_symlink() {
            found.skipped.push(Skipped {
                path: relative,
                reason: "it is a symbolic link, which is never followed".to_owned(),
            });
        } else if kind.is_dir() {
            if let Err(why) = check_path(&relative, config) {
                found.skipped.push(Skipped {
                    path: relative,
                    reason: format!("the folder name is not acceptable: {why}"),
                });
                continue;
            }
            walk(&path, &format!("{relative}/"), config, stat, found)?;
        } else if kind.is_file() {
            if let Err(why) = check_path(&relative, config) {
                found.skipped.push(Skipped {
                    path: relative,
                    reason: format!("the name is not acceptable: {why}"),
                });
                continue;
            }
            if meta.len() > MAX_FILE_BYTES {
                found.skipped.push(Skipped {
                    path: relative,
                    reason: format!(
                        "it is larger than {MAX_FILE_BYTES} bytes, the most a pod accepts"
                    ),
                });
                continue;
            }
            match hash_file(&path) {
                Ok(local) => {
                    found.files.insert(relative, local);
                }
                Err(err) => found.skipped.push(Skipped {
                    path: relative,
                    reason: format!("it cannot be read: {err}"),
                }),
            }
        } else {
            found.skipped.push(Skipped {
                path: relative,
                reason: "it is not a regular file".to_owned(),
            });
        }
    }
    Ok(())
}

/// Hashes a regular file, reading at most one byte over the size limit.
pub(crate) fn hash_file(path: &Path) -> Result<Local, std::io::Error> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size += len_u64(read);
        if size > MAX_FILE_BYTES {
            return Err(std::io::Error::other("it grew past the size limit"));
        }
    }
    Ok(Local {
        sha256: hex::encode(hasher.finalize()),
        size,
    })
}

/// Reads the whole file at `path`: at most [`MAX_FILE_BYTES`].
pub(crate) fn read_all(path: &Path) -> Result<Vec<u8>, std::io::Error> {
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if len_u64(bytes.len()) > MAX_FILE_BYTES {
        return Err(std::io::Error::other("it is over the size limit"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// VS15: links are never followed, whatever they point at.
    #[test]
    fn vs15_symbolic_links_are_never_followed() {
        let outside = tempfile::tempdir().expect("outside");
        fs::write(outside.path().join("secret.md"), b"secret").expect("secret");
        let dir = tempfile::tempdir().expect("dir");
        fs::write(dir.path().join("note.md"), b"hello").expect("note");
        fs::create_dir(dir.path().join("sub")).expect("sub");
        fs::write(dir.path().join("sub/inside.md"), b"in").expect("inside");
        symlink(outside.path().join("secret.md"), dir.path().join("link.md")).expect("link");
        symlink(outside.path(), dir.path().join("outdir")).expect("dirlink");
        symlink(dir.path().join("sub"), dir.path().join("subdir")).expect("inner dirlink");
        symlink("note.md", dir.path().join("sub/rel.md")).expect("relative link");
        let found = scan(dir.path(), Config::Left).expect("scan");
        let files: Vec<_> = found.files.keys().map(String::as_str).collect();
        assert_eq!(files, ["note.md", "sub/inside.md"]);
        let skipped: Vec<_> = found.skipped.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(skipped, ["link.md", "outdir", "sub/rel.md", "subdir"]);
        assert!(found.skipped.iter().all(|s| s.reason.contains("symbolic")));
    }

    /// VS29: a path under a skipped folder is covered by it.
    #[test]
    fn a_skipped_folder_covers_everything_under_it() {
        let skipped: BTreeSet<&str> = ["Attachments", "a/b"].into();
        for covered in [
            "Attachments",
            "Attachments/x.png",
            "Attachments/d/e.md",
            "a/b/c.md",
        ] {
            assert!(is_covered(&skipped, covered), "{covered}");
        }
        for open in [
            "Attach",
            "Attachments2/x",
            "a",
            "a/c.md",
            "other/Attachments",
        ] {
            assert!(!is_covered(&skipped, open), "{open}");
        }
    }

    /// VS33: a folder that cannot be read, and a file that vanishes between
    /// the listing and the look, are skipped; the walk goes on. The listing
    /// failure is injected, so the test means the same to root as to anyone.
    #[test]
    fn vs33_an_unreadable_folder_or_a_vanished_file_is_skipped_not_fatal() {
        let dir = tempfile::tempdir().expect("dir");
        let p = dir.path();
        fs::write(p.join("ok.md"), b"ok").expect("ok");
        fs::write(p.join("gone.md"), b"gone").expect("gone");
        fs::create_dir(p.join("locked")).expect("locked");
        fs::write(p.join("locked/inside.md"), b"in").expect("inside");
        FAIL_LISTING.with(|failing| failing.borrow_mut().push(p.join("locked")));
        let found = scan_with(p, Config::Left, &|path| {
            if path.ends_with("gone.md") {
                Err(std::io::Error::from(std::io::ErrorKind::NotFound))
            } else {
                fs::symlink_metadata(path)
            }
        });
        FAIL_LISTING.with(|failing| failing.borrow_mut().clear());
        let found = found.expect("the walk does not abort");
        let files: Vec<_> = found.files.keys().map(String::as_str).collect();
        let skipped: BTreeMap<_, _> = found
            .skipped
            .iter()
            .map(|s| (s.path.as_str(), s.reason.as_str()))
            .collect();
        assert!(skipped["gone.md"].contains("vanished"), "{skipped:?}");
        assert_eq!(files, ["ok.md"]);
        assert!(skipped["locked"].contains("cannot be read"), "{skipped:?}");
        // The folder named by the caller must still be readable.
        assert!(scan(&p.join("missing"), Config::Left).is_err());
        FAIL_LISTING.with(|failing| failing.borrow_mut().push(p.to_path_buf()));
        let top = scan(p, Config::Left);
        FAIL_LISTING.with(|failing| failing.borrow_mut().clear());
        assert!(top.is_err(), "the folder itself is not skipped");
    }

    /// VS18 and VS19: the state folder, editor folders, odd names, case
    /// clashes and oversized files.
    #[test]
    fn vs18_vs19_ignored_folders_and_what_cannot_be_synced() {
        let dir = tempfile::tempdir().expect("dir");
        let p = dir.path();
        for folder in [".stratum-vault", ".obsidian", ".trash", ".git"] {
            fs::create_dir(p.join(folder)).expect("folder");
            fs::write(p.join(folder).join("x"), b"x").expect("file");
        }
        fs::create_dir(p.join("sub")).expect("sub");
        fs::create_dir(p.join("sub/.obsidian")).expect("nested");
        fs::write(p.join("sub/.obsidian/y"), b"y").expect("nested file");
        fs::write(p.join("Note.md"), b"1").expect("Note");
        // Detect whether the tempdir filesystem is case-sensitive (Linux ext4/tmpfs
        // is; default macOS APFS is case-insensitive, so `Note.md` and `note.md`
        // refer to the same file).
        let case_sensitive = !p.join("note.md").exists();
        if case_sensitive {
            fs::write(p.join("note.md"), b"2").expect("note");
        }
        fs::write(p.join("with\nnewline.md"), b"3").expect("newline");
        fs::write(p.join("Café 100%.md"), b"4").expect("awkward");
        let big = fs::File::create(p.join("big.bin")).expect("big");
        big.set_len(MAX_FILE_BYTES + 1).expect("sparse");

        let found = scan(p, Config::Left).expect("scan");
        let files: Vec<_> = found.files.keys().map(String::as_str).collect();
        assert_eq!(
            files,
            ["Café 100%.md", "Note.md", "sub/.obsidian/y"],
            "nested editor folders are ordinary folders"
        );
        let skipped: Vec<_> = found
            .skipped
            .iter()
            .map(|s| (s.path.as_str(), s.reason.as_str()))
            .collect();
        let expected_skipped = if case_sensitive { 3 } else { 2 };
        assert_eq!(skipped.len(), expected_skipped, "{skipped:?}");
        assert!(skipped
            .iter()
            .any(|(p, r)| *p == "big.bin" && r.contains("larger")));
        if case_sensitive {
            assert!(skipped
                .iter()
                .any(|(p, r)| *p == "note.md" && r.contains("only by case")));
        }
        assert!(skipped.iter().any(|(p, _)| p.starts_with("with")));

        let with = scan(p, Config::Synced).expect("scan with config");
        assert!(with.files.contains_key(".obsidian/x"));
        assert!(!with.files.keys().any(|f| f.starts_with(".stratum-vault")));
        assert_eq!(
            found.files["Note.md"].sha256,
            sha256_hex(b"1"),
            "hashes are SHA-256"
        );
    }
}
