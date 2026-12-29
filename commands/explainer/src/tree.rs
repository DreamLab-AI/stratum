//! Reading a directory that somebody else wrote.
//!
//! A [`Tree`] is a directory held open. Every path is resolved from it by
//! the kernel with `openat2` and `RESOLVE_BENEATH`, which refuses an
//! absolute path, a `..` that climbs out and a symbolic link that leads
//! out, in the same step that opens the file. Nothing is checked first and
//! opened later by name, so a tree that changes during a run cannot lead a
//! read outside it.

use std::{
    cell::Cell,
    fs::File,
    io::{ErrorKind, Read as _},
    os::fd::OwnedFd,
    path::Path,
};

use rustix::{
    fs::{self, AtFlags, FileType, Mode, OFlags, ResolveFlags},
    io::Errno,
};

/// The largest text file read, in bytes.
pub const FILE_LIMIT: u64 = 8 << 20;
/// The most bytes read from one tree in one run.
pub const TREE_LIMIT: u64 = 512 << 20;
/// The most directory entries in one listing.
pub const ENTRY_LIMIT: usize = 50_000;
/// The most bytes the paths of one listing take. A long path is repeated
/// for every file under it.
pub const NAME_LIMIT: usize = 64 << 20;
/// The deepest directory listed, counted from the root.
pub const DEPTH_LIMIT: usize = 64;

/// Why a file of a tree was not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Empty, absolute, longer than 4,096 bytes, or holding a NUL or `..`.
    BadPath,
    Missing,
    /// A symbolic link on the way leads outside the root, or round in a
    /// circle.
    Outside,
    NotRegular,
    TooLarge,
    /// The tree's total was reached.
    Budget,
    /// Not UTF-8, or holding a NUL.
    NotText,
    Io(ErrorKind),
}

impl Fault {
    pub fn reason(self) -> String {
        match self {
            Self::BadPath => "not a relative path inside the root".to_owned(),
            Self::Missing => "no such file".to_owned(),
            Self::Outside => "a symbolic link leads outside the root or in a circle".to_owned(),
            Self::NotRegular => "not a regular file".to_owned(),
            Self::TooLarge => "larger than the limit".to_owned(),
            Self::Budget => format!("more than {TREE_LIMIT} bytes read from one tree"),
            Self::NotText => "not UTF-8 text".to_owned(),
            Self::Io(kind) => format!("cannot read: {kind}"),
        }
    }
}

impl From<Errno> for Fault {
    fn from(e: Errno) -> Self {
        match e {
            Errno::NOENT | Errno::NOTDIR => Self::Missing,
            Errno::XDEV | Errno::LOOP => Self::Outside,
            Errno::NAMETOOLONG => Self::BadPath,
            other => Self::Io(std::io::Error::from(other).kind()),
        }
    }
}

/// What a listing found. Paths are relative to the tree's root, with `/`,
/// and sorted.
#[derive(Default, Debug)]
pub struct Listing {
    pub files: Vec<String>,
    /// Symbolic links, which are not followed.
    pub links: Vec<String>,
    /// Sockets, devices and named pipes.
    pub special: Vec<String>,
    /// How many names were not UTF-8. Those entries are left out.
    pub unnamed: usize,
}

/// The limits of one tree. Only the tests use others than these.
struct Limits {
    bytes: u64,
    entries: usize,
    depth: usize,
    names: usize,
}

/// A directory held open, and how much has been read from it.
pub struct Tree {
    root: OwnedFd,
    read: Cell<u64>,
    limits: Limits,
}

impl Tree {
    /// Open a directory that the person running the command named.
    pub fn open(path: &Path) -> Result<Self, Fault> {
        let root = fs::open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )?;
        Ok(Self {
            root,
            read: Cell::new(0),
            limits: Limits {
                bytes: TREE_LIMIT,
                entries: ENTRY_LIMIT,
                depth: DEPTH_LIMIT,
                names: NAME_LIMIT,
            },
        })
    }

    /// Whether a path leads to a regular file of the tree. Nothing is read,
    /// and the file is not opened: opening a device can have an effect.
    pub fn is_file(&self, path: &str) -> Result<(), Fault> {
        check(path)?;
        let seen = fs::openat2(
            &self.root,
            path,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS,
        )?;
        regular(&seen).map(|_| ())
    }

    /// Read a file as it is, up to `limit` bytes. What was read counts
    /// against the tree's total whether or not it is given back, and a file
    /// whose size is over either limit is refused before it is read.
    pub fn bytes(&self, path: &str, limit: u64) -> Result<Vec<u8>, Fault> {
        self.is_file(path)?;
        let file = fs::openat2(
            &self.root,
            path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS,
        )?;
        let size = regular(&file)?;
        if size > limit {
            return Err(Fault::TooLarge);
        }
        let left = self.limits.bytes.saturating_sub(self.read.get());
        if left == 0 || size > left {
            return Err(Fault::Budget);
        }
        // The file can grow after its size was taken.
        let mut bytes = Vec::new();
        let read = File::from(file)
            .take(limit.min(left) + 1)
            .read_to_end(&mut bytes);
        self.read.set(self.read.get() + bytes.len() as u64);
        read.map_err(|e| Fault::Io(e.kind()))?;
        if bytes.len() as u64 > limit {
            return Err(Fault::TooLarge);
        }
        if bytes.len() as u64 > left {
            return Err(Fault::Budget);
        }
        Ok(bytes)
    }

    /// Read a file as UTF-8 text, without a byte-order mark.
    pub fn text(&self, path: &str) -> Result<String, Fault> {
        text_of(self.bytes(path, FILE_LIMIT)?)
    }

    /// Whether a path leads to a directory inside the tree.
    pub fn is_dir(&self, path: &str) -> bool {
        check(path).is_ok()
            && fs::openat2(
                &self.root,
                path,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS,
            )
            .is_ok()
    }

    /// List every file below `start` (`"."` for the whole tree). Names that
    /// begin with a dot, and directories that `skip` names, are passed over.
    /// Symbolic links are listed and not followed, except that `start` may
    /// be one that leads to a directory of the tree.
    pub fn list(&self, start: &str, skip: &[&str]) -> Result<Listing, String> {
        let mut found = Listing::default();
        let mut entries = 0usize;
        let mut names = 0usize;
        // Everything below is opened from here, so that no name on the way
        // can be replaced by a link.
        let top = fs::openat2(
            &self.root,
            start,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS,
        )
        .map_err(|e| Fault::from(e).reason())?;
        let mut pending = vec![(".".to_owned(), 0usize)];
        while let Some((dir, depth)) = pending.pop() {
            if depth > self.limits.depth {
                return Err(format!(
                    "directories nested deeper than {}",
                    self.limits.depth
                ));
            }
            let handle = fs::openat2(
                &top,
                dir.as_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
            )
            .map_err(|e| Fault::from(e).reason())?;
            let reader = fs::Dir::read_from(&handle).map_err(|e| Fault::from(e).reason())?;
            for entry in reader {
                let entry = entry.map_err(|e| Fault::from(e).reason())?;
                if entry.file_name().to_bytes().starts_with(b".") {
                    continue;
                }
                entries += 1;
                if entries > self.limits.entries {
                    return Err(format!("more than {} entries", self.limits.entries));
                }
                let Ok(name) = entry.file_name().to_str() else {
                    found.unnamed += 1;
                    continue;
                };
                let below = if dir == "." {
                    name.to_owned()
                } else {
                    format!("{dir}/{name}")
                };
                let path = if start == "." {
                    below.clone()
                } else {
                    format!("{start}/{below}")
                };
                names += path.len();
                if names > self.limits.names {
                    return Err(format!(
                        "paths that take more than {} bytes",
                        self.limits.names
                    ));
                }
                let kind = match entry.file_type() {
                    FileType::Unknown => {
                        match fs::statat(&handle, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW) {
                            Ok(stat) => FileType::from_raw_mode(stat.st_mode),
                            Err(_) => continue,
                        }
                    }
                    kind => kind,
                };
                match kind {
                    FileType::Directory if skip.contains(&name) => {}
                    FileType::Directory => pending.push((below, depth + 1)),
                    FileType::RegularFile => found.files.push(path),
                    FileType::Symlink => found.links.push(path),
                    _ => found.special.push(path),
                }
            }
        }
        found.files.sort();
        found.links.sort();
        found.special.sort();
        Ok(found)
    }
}

/// Decode a file as UTF-8 text with no NUL, dropping a byte-order mark.
pub fn text_of(bytes: Vec<u8>) -> Result<String, Fault> {
    let text = String::from_utf8(bytes).map_err(|_| Fault::NotText)?;
    if text.contains('\0') {
        return Err(Fault::NotText);
    }
    Ok(match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_owned(),
        None => text,
    })
}

/// Read a text file that the person running the command named. It may be
/// anywhere, and must be a regular file.
pub fn named_text(path: &str) -> Result<String, Fault> {
    let bytes = (|| {
        let seen = fs::open(path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
        regular(&seen)?;
        let file = fs::open(
            path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
            Mode::empty(),
        )?;
        regular(&file)?;
        let mut bytes = Vec::new();
        File::from(file)
            .take(FILE_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| Fault::Io(e.kind()))?;
        Ok::<_, Fault>(bytes)
    })()?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Err(Fault::TooLarge);
    }
    text_of(bytes)
}

/// The size of a regular file.
fn regular(file: &OwnedFd) -> Result<u64, Fault> {
    let stat = fs::fstat(file)?;
    if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile {
        Ok(u64::try_from(stat.st_size).unwrap_or(0))
    } else {
        Err(Fault::NotRegular)
    }
}

/// The shape a path must have before the kernel is asked. `..` is refused
/// even where it would stay inside: a reference has one spelling.
fn check(path: &str) -> Result<(), Fault> {
    if path.is_empty()
        || path.len() > 4096
        || path.starts_with('/')
        || path.contains('\0')
        || path.split('/').any(|part| part == "..")
    {
        return Err(Fault::BadPath);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::{Fault, Tree, FILE_LIMIT};

    fn tree() -> (tempfile::TempDir, Tree) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("root");
        std::fs::create_dir_all(root.join("sub")).expect("mkdir");
        std::fs::write(dir.path().join("secret"), "outside").expect("write");
        std::fs::write(root.join("sub/a.txt"), "inside").expect("write");
        symlink("../secret", root.join("up")).expect("symlink");
        symlink(dir.path(), root.join("away")).expect("symlink");
        symlink("sub/a.txt", root.join("near")).expect("symlink");
        symlink("round", root.join("round")).expect("symlink");
        let tree = Tree::open(&root).expect("open");
        (dir, tree)
    }

    #[test]
    fn a_path_stays_inside_the_root() {
        let (dir, tree) = tree();
        assert_eq!(tree.text("sub/a.txt").as_deref(), Ok("inside"));
        assert_eq!(tree.text("./sub/a.txt").as_deref(), Ok("inside"));
        assert_eq!(tree.text("near").as_deref(), Ok("inside"));
        assert_eq!(tree.text("../secret"), Err(Fault::BadPath));
        assert_eq!(tree.text("sub/../sub/a.txt"), Err(Fault::BadPath));
        let absolute = dir.path().join("secret");
        assert_eq!(
            tree.text(absolute.to_str().expect("UTF-8")),
            Err(Fault::BadPath)
        );
        assert_eq!(tree.text("up"), Err(Fault::Outside));
        assert_eq!(tree.text("away/secret"), Err(Fault::Outside));
        assert_eq!(tree.text("round"), Err(Fault::Outside));
        assert_eq!(tree.text("sub/a.txt/x"), Err(Fault::Missing));
        assert_eq!(tree.text("none"), Err(Fault::Missing));
        assert_eq!(tree.text("sub"), Err(Fault::NotRegular));
        assert_eq!(tree.text(""), Err(Fault::BadPath));
        assert!(tree.is_dir("sub") && !tree.is_dir("away") && !tree.is_dir("near"));
    }

    #[test]
    fn a_listing_names_links_and_does_not_follow_them() {
        let (_dir, tree) = tree();
        let found = tree.list(".", &[]).expect("list");
        assert_eq!(found.files, ["sub/a.txt"]);
        assert_eq!(found.links, ["away", "near", "round", "up"]);
        assert!(tree.list(".", &["sub"]).expect("list").files.is_empty());
        assert!(tree.list("away", &[]).is_err());
    }

    #[test]
    fn the_total_read_is_limited_before_reading() {
        let dir = tempfile::tempdir().expect("tempdir");
        for (name, size) in [("a", 60), ("b", 60), ("c", 40), ("big", 101)] {
            std::fs::write(dir.path().join(name), vec![b'x'; size]).expect("write");
        }
        let mut tree = Tree::open(dir.path()).expect("open");
        tree.limits.bytes = 100;
        assert_eq!(tree.bytes("big", 100), Err(Fault::TooLarge));
        assert_eq!(tree.read.get(), 0);
        assert!(tree.bytes("a", 100).is_ok());
        assert_eq!(tree.bytes("b", 100), Err(Fault::Budget));
        assert_eq!(tree.read.get(), 60);
        assert!(tree.bytes("c", 100).is_ok());
        assert_eq!(tree.bytes("a", 100), Err(Fault::Budget));
        assert_eq!(tree.is_file("a"), Ok(()));
        // A file with no size of its own is charged for what it gave.
        let proc = Tree::open(std::path::Path::new("/proc/self")).expect("open");
        assert_eq!(proc.bytes("status", 10), Err(Fault::TooLarge));
        assert_eq!(proc.read.get(), 11);
    }

    #[test]
    fn a_listing_is_limited() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("a/b")).expect("mkdir");
        for name in ["1", "a/2", "a/b/3"] {
            std::fs::write(dir.path().join(name), "x").expect("write");
        }
        let mut tree = Tree::open(dir.path()).expect("open");
        (tree.limits.entries, tree.limits.depth, tree.limits.names) = (5, 2, 13);
        assert_eq!(tree.list(".", &[]).map(|l| l.files.len()), Ok(3));
        tree.limits.entries = 4;
        assert_eq!(
            tree.list(".", &[]).map(|_| ()),
            Err("more than 4 entries".to_owned())
        );
        tree.limits.entries = 5;
        tree.limits.depth = 1;
        assert_eq!(
            tree.list(".", &[]).map(|_| ()),
            Err("directories nested deeper than 1".to_owned())
        );
        tree.limits.depth = 2;
        tree.limits.names = 12;
        assert!(tree.list(".", &[]).is_err());
    }

    #[test]
    fn text_is_utf8_without_nul_and_within_the_limit() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("nul"), b"a\0b").expect("write");
        std::fs::write(dir.path().join("latin"), b"caf\xe9").expect("write");
        std::fs::write(dir.path().join("bom"), "\u{feff}x").expect("write");
        let big = vec![b'a'; usize::try_from(FILE_LIMIT).expect("usize") + 1];
        std::fs::write(dir.path().join("big"), big).expect("write");
        let tree = Tree::open(dir.path()).expect("open");
        assert_eq!(tree.text("nul"), Err(Fault::NotText));
        assert_eq!(tree.text("latin"), Err(Fault::NotText));
        assert_eq!(tree.text("bom").as_deref(), Ok("x"));
        assert_eq!(tree.text("big"), Err(Fault::TooLarge));
    }
}
