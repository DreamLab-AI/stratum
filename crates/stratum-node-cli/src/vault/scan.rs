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

/// Hashes `bytes` as the lower-case hex SHA-256.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Walks `root`.
pub(crate) fn scan(root: &Path, config: Config) -> Result<Scan, std::io::Error> {
    let mut found = Scan::default();
    walk(root, "", config, &mut found)?;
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

fn walk(dir: &Path, prefix: &str, config: Config, found: &mut Scan) -> Result<(), std::io::Error> {
    let mut names: Vec<_> = fs::read_dir(dir)?
        .map(|entry| entry.map(|e| e.file_name()))
        .collect::<Result<_, _>>()?;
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
        let meta = fs::symlink_metadata(&path)?;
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
            walk(&path, &format!("{relative}/"), config, found)?;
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
        fs::write(p.join("note.md"), b"2").expect("note");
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
        assert_eq!(skipped.len(), 3, "{skipped:?}");
        assert!(skipped
            .iter()
            .any(|(p, r)| *p == "big.bin" && r.contains("larger")));
        assert!(skipped
            .iter()
            .any(|(p, r)| *p == "note.md" && r.contains("only by case")));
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
