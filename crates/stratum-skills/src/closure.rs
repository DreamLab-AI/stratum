//! `stratum-skills closure`: the runtime closure of Nix store paths, found
//! the way Nix finds references: by scanning every file (and symlink
//! target) of a store path for `/nix/store/<hash>-` strings that name another
//! store path present on disk, and repeating until nothing new appears.
//!
//! It needs no Nix database, so it works inside a container whose store was
//! copied in without one. The result is what an image must carry for the
//! starting paths to run.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use walkdir::WalkDir;

/// The store directory.
pub(crate) const STORE: &str = "/nix/store";
const HASH_LEN: usize = 32;

/// The closure of `roots` (store paths, or files inside them, or symlinks
/// into the store), as top-level store entry names, with each entry's size
/// in bytes.
///
/// # Errors
///
/// When the store cannot be listed, or a root is not inside the store.
pub(crate) fn closure(roots: &[PathBuf]) -> Result<BTreeMap<String, u64>> {
    closure_with(Path::new(STORE), roots, &BTreeSet::new())
}

/// [`closure`], also starting from store paths named by hash in `seeds`
/// (the references found in files outside the store, see
/// [`references_in`]). `store` is [`STORE`] except in tests; the references
/// looked for in files name [`STORE`] whatever it is.
///
/// # Errors
///
/// As [`closure`].
pub(crate) fn closure_with(
    store: &Path,
    roots: &[PathBuf],
    seeds: &BTreeSet<String>,
) -> Result<BTreeMap<String, u64>> {
    let names: BTreeMap<String, String> = fs::read_dir(store)
        .with_context(|| format!("list {}", store.display()))?
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            (name.len() > HASH_LEN + 1 && name.as_bytes()[HASH_LEN] == b'-')
                .then(|| (name[..HASH_LEN].to_owned(), name))
        })
        .collect();

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    for root in roots {
        let entry = store_entry(store, root)
            .with_context(|| format!("{} is not in {}", root.display(), store.display()))?;
        if seen.insert(entry.clone()) {
            queue.push_back(entry);
        }
    }
    for hash in seeds {
        if let Some(name) = names.get(hash) {
            if seen.insert(name.clone()) {
                queue.push_back(name.clone());
            }
        }
    }

    let mut sizes = BTreeMap::new();
    while let Some(entry) = queue.pop_front() {
        let mut size = 0u64;
        let mut refs = BTreeSet::new();
        let base = store.join(&entry);
        for item in WalkDir::new(&base).follow_links(false) {
            let Ok(item) = item else { continue };
            let ft = item.file_type();
            if ft.is_symlink() {
                if let Ok(target) = fs::read_link(item.path()) {
                    scan(target.to_string_lossy().as_bytes(), &mut refs);
                }
            } else if ft.is_file() {
                size += item.metadata().map_or(0, |m| m.len());
                scan_file(item.path(), &mut refs);
            }
        }
        // A single-file store path (a script, say).
        if base.is_file() {
            size += base.metadata().map_or(0, |m| m.len());
            scan_file(&base, &mut refs);
        }
        sizes.insert(entry.clone(), size);
        for hash in refs {
            if let Some(name) = names.get(&hash) {
                if seen.insert(name.clone()) {
                    queue.push_back(name.clone());
                }
            }
        }
    }
    Ok(sizes)
}

/// The store hashes named by a file or directory outside the store (its
/// files' contents and its symlinks' targets): a binary built elsewhere, or
/// a pruned copy of a store path.
pub(crate) fn references_in(path: &Path) -> BTreeSet<String> {
    let mut refs = BTreeSet::new();
    for item in WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
    {
        let ft = item.file_type();
        if ft.is_symlink() {
            if let Ok(target) = fs::read_link(item.path()) {
                scan(target.to_string_lossy().as_bytes(), &mut refs);
            }
        } else if ft.is_file() {
            scan_file(item.path(), &mut refs);
        }
    }
    refs
}

/// The top-level store entry a path is in, following symlinks outside the
/// store into it. A path with `..` is resolved first: its beginning does not
/// say where it leads.
fn store_entry(store: &Path, path: &Path) -> Result<String> {
    let climbs = path.components().any(|c| c == Component::ParentDir);
    let resolved = if path.starts_with(store) && !climbs {
        path.to_path_buf()
    } else {
        fs::canonicalize(path).with_context(|| format!("resolve {}", path.display()))?
    };
    let rest = resolved
        .strip_prefix(store)
        .map_err(|_| anyhow::anyhow!("outside the store"))?;
    let Some(first) = rest.components().next() else {
        bail!("is the store itself");
    };
    Ok(first.as_os_str().to_string_lossy().into_owned())
}

fn scan_file(path: &Path, refs: &mut BTreeSet<String>) {
    // Read in chunks with an overlap, so a reference across a chunk boundary
    // is still seen.
    const CHUNK: usize = 1 << 20;
    const OVERLAP: usize = STORE.len() + 1 + HASH_LEN;
    let Ok(mut f) = fs::File::open(path) else {
        return;
    };
    let mut buf = vec![0u8; CHUNK + OVERLAP];
    let mut carry = 0usize;
    loop {
        let Ok(n) = f.read(&mut buf[carry..]) else {
            return;
        };
        if n == 0 {
            break;
        }
        let len = carry + n;
        scan(&buf[..len], refs);
        carry = OVERLAP.min(len);
        buf.copy_within(len - carry..len, 0);
    }
}

/// Every `/nix/store/<32 nix32 chars>-` in `bytes`.
fn scan(bytes: &[u8], refs: &mut BTreeSet<String>) {
    static REF: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(|| {
        regex::bytes::Regex::new(r"/nix/store/([0-9a-df-np-sv-z]{32})-").expect("regex")
    });
    for cap in REF.captures_iter(bytes) {
        refs.insert(String::from_utf8_lossy(&cap[1]).into_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_finds_well_formed_references_only() {
        let mut refs = BTreeSet::new();
        let a = "0123456789abcdfghijklmnpqrsvwxyz";
        let text = format!(
            "x /nix/store/{a}-foo/bin y /nix/store/{}-bad /nix/store/short-z",
            "e".repeat(32)
        );
        scan(text.as_bytes(), &mut refs);
        assert_eq!(refs.into_iter().collect::<Vec<_>>(), [a]);
    }

    #[test]
    fn a_path_that_climbs_is_resolved_before_its_entry_is_taken() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = fs::canonicalize(tmp.path()).expect("canonicalize");
        let store = root.join("store");
        for dir in ["store/one/bin", "store/two", "outside"] {
            fs::create_dir_all(root.join(dir)).expect("create");
        }
        let entry = |path: &str| store_entry(&store, &store.join(path));
        assert_eq!(entry("one/bin").expect("inside"), "one");
        assert_eq!(entry("one/bin/..").expect("inside"), "one");
        assert_eq!(entry("one/../two").expect("inside"), "two");
        for outside in ["..", "../outside", "one/../../outside", "one/.."] {
            assert!(entry(outside).is_err(), "{outside}");
        }
    }
}
