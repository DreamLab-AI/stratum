//! Confinement of every path an MCP caller names to one directory, the root.
//!
//! A [`Root`] is made once, from a directory that exists, and canonicalised
//! then. Every path argument is resolved against it:
//!
//! * a **relative** argument is joined to the root, never to the process's
//!   current directory;
//! * an argument with a `..` component, or a NUL byte, or no text, is refused
//!   outright, before the file system is asked anything;
//! * an **absolute** argument is accepted only when it lies inside the root;
//! * a path that must **exist** (an input file, a store, a pin record) is
//!   canonicalised, which follows every symbolic link, and the result must
//!   still be inside the root: a link to a file outside is refused;
//! * a path that is to be **created** (an output) has its parent directory
//!   canonicalised and checked in the same way, so a symbolic link used as a
//!   directory cannot lead out; its last component must be a plain name, and
//!   if something already stands there it must not be a symbolic link.
//!
//! The check and the later use are two steps. A process that can rename
//! directories inside the root between them can still win a race; the root
//! should therefore be a directory only the operator and this sidecar write.
//! This is a limit of confinement by path name without `openat2`, which
//! needs `unsafe` or a syscall crate; it is not hidden.

use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Why a path was refused.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfineError {
    /// The argument is empty or holds a NUL byte.
    #[error("the path is empty or holds a NUL byte")]
    Malformed,
    /// The argument has a `..` component.
    #[error("the path {0:?} has a `..` component, which is never accepted")]
    ParentComponent(String),
    /// The path resolves to somewhere outside the root.
    #[error("the path {0:?} is outside the root")]
    Outside(String),
    /// The path must exist and does not, or cannot be read.
    #[error("the path {path:?} cannot be used: {reason}")]
    Unusable {
        /// The path as given.
        path: String,
        /// What the file system said.
        reason: String,
    },
    /// The path must be a regular file and is something else.
    #[error("the path {0:?} is not a regular file")]
    NotAFile(String),
    /// An output path whose last component is not a plain file name.
    #[error("the path {0:?} does not end in a file name")]
    NoFileName(String),
    /// An output path that already stands as a symbolic link.
    #[error("the path {0:?} is a symbolic link; an output is never written through one")]
    SymlinkOutput(String),
}

/// A canonical directory that every path argument is confined to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    dir: PathBuf,
}

impl Root {
    /// Makes a root of `dir`, which must be an existing directory.
    ///
    /// # Errors
    ///
    /// [`ConfineError::Unusable`] when `dir` does not exist or cannot be
    /// resolved, and [`ConfineError::NotAFile`] is never raised here: a
    /// non-directory is [`ConfineError::Unusable`].
    pub fn new(dir: &Path) -> Result<Self, ConfineError> {
        let shown = dir.display().to_string();
        let canonical = dir.canonicalize().map_err(|e| ConfineError::Unusable {
            path: shown.clone(),
            reason: e.to_string(),
        })?;
        if !canonical.is_dir() {
            return Err(ConfineError::Unusable {
                path: shown,
                reason: "not a directory".to_owned(),
            });
        }
        Ok(Self { dir: canonical })
    }

    /// The canonical root directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Whether `path` is the root or lies below it, by components.
    #[must_use]
    pub fn contains(&self, path: &Path) -> bool {
        path.starts_with(&self.dir)
    }

    /// Joins `arg` to the root after the textual checks.
    fn joined(&self, arg: &str) -> Result<PathBuf, ConfineError> {
        if arg.is_empty() || arg.contains('\0') {
            return Err(ConfineError::Malformed);
        }
        let path = Path::new(arg);
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(ConfineError::ParentComponent(arg.to_owned()));
        }
        // An absolute path outside the root is refused before the file system
        // is asked about it, so a refusal cannot tell a caller which host
        // paths exist.
        if path.is_absolute() && !path.starts_with(&self.dir) {
            return Err(ConfineError::Outside(arg.to_owned()));
        }
        // `Path::join` replaces the base with an absolute argument, which is
        // what is wanted: the containment check below decides.
        Ok(self.dir.join(path))
    }

    /// Resolves an existing regular file inside the root.
    ///
    /// # Errors
    ///
    /// A [`ConfineError`] when the argument is malformed, has a `..`, names a
    /// file that does not exist, resolves outside the root (directly or
    /// through a symbolic link), or is not a regular file.
    pub fn existing_file(&self, arg: &str) -> Result<PathBuf, ConfineError> {
        let joined = self.joined(arg)?;
        let canonical = joined.canonicalize().map_err(|e| ConfineError::Unusable {
            path: arg.to_owned(),
            reason: e.to_string(),
        })?;
        if !self.contains(&canonical) {
            return Err(ConfineError::Outside(arg.to_owned()));
        }
        if !canonical.is_file() {
            return Err(ConfineError::NotAFile(arg.to_owned()));
        }
        Ok(canonical)
    }

    /// Resolves a file to be created (or replaced) inside the root.
    ///
    /// The parent directory must exist. The returned path is the canonical
    /// parent plus the file name, so nothing in it is a symbolic link.
    ///
    /// # Errors
    ///
    /// A [`ConfineError`] when the argument is malformed, has a `..`, has a
    /// parent that is missing or resolves outside the root, does not end in a
    /// plain file name, or names an existing symbolic link.
    pub fn new_file(&self, arg: &str) -> Result<PathBuf, ConfineError> {
        let joined = self.joined(arg)?;
        let name: &OsStr = match joined.components().next_back() {
            Some(Component::Normal(name)) => name,
            _ => return Err(ConfineError::NoFileName(arg.to_owned())),
        };
        let parent = joined
            .parent()
            .ok_or_else(|| ConfineError::NoFileName(arg.to_owned()))?;
        let parent = parent.canonicalize().map_err(|e| ConfineError::Unusable {
            path: arg.to_owned(),
            reason: format!("the parent directory: {e}"),
        })?;
        if !self.contains(&parent) {
            return Err(ConfineError::Outside(arg.to_owned()));
        }
        if !parent.is_dir() {
            return Err(ConfineError::Unusable {
                path: arg.to_owned(),
                reason: "the parent is not a directory".to_owned(),
            });
        }
        let target = parent.join(name);
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if meta.file_type().is_symlink() {
                return Err(ConfineError::SymlinkOutput(arg.to_owned()));
            }
        }
        Ok(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn fixture() -> (tempfile::TempDir, tempfile::TempDir, Root) {
        let outer = tempfile::tempdir().expect("outer");
        let root_dir = tempfile::tempdir().expect("root");
        fs::write(root_dir.path().join("in.jsonl"), "x").expect("file");
        fs::create_dir(root_dir.path().join("sub")).expect("sub");
        fs::write(outer.path().join("secret"), "s").expect("secret");
        let root = Root::new(root_dir.path()).expect("root");
        (outer, root_dir, root)
    }

    #[test]
    fn a_relative_name_resolves_inside_the_root() {
        let (_o, _r, root) = fixture();
        let got = root.existing_file("in.jsonl").expect("inside");
        assert_eq!(got, root.path().join("in.jsonl"));
        let out = root.new_file("sub/new.rvf").expect("new");
        assert_eq!(out, root.path().join("sub").join("new.rvf"));
    }

    #[test]
    fn an_absolute_path_inside_the_root_is_accepted() {
        let (_o, _r, root) = fixture();
        let abs = root.path().join("in.jsonl");
        assert!(root.existing_file(abs.to_str().expect("utf-8")).is_ok());
    }

    #[test]
    fn parent_components_are_refused_even_when_they_stay_inside() {
        let (_o, _r, root) = fixture();
        for arg in ["../x", "sub/../in.jsonl", "sub/..", ".."] {
            assert!(
                matches!(
                    root.existing_file(arg),
                    Err(ConfineError::ParentComponent(_))
                ),
                "{arg}"
            );
            assert!(
                matches!(root.new_file(arg), Err(ConfineError::ParentComponent(_))),
                "{arg}"
            );
        }
    }

    #[test]
    fn an_absolute_path_outside_the_root_is_refused() {
        let (outer, _r, root) = fixture();
        let secret = outer.path().join("secret");
        let secret = secret.to_str().expect("utf-8");
        assert!(matches!(
            root.existing_file(secret),
            Err(ConfineError::Outside(_))
        ));
        let new = outer.path().join("new.rvf");
        assert!(matches!(
            root.new_file(new.to_str().expect("utf-8")),
            Err(ConfineError::Outside(_))
        ));
        assert!(matches!(
            root.existing_file("/etc/passwd"),
            Err(ConfineError::Outside(_))
        ));
    }

    #[test]
    fn an_absolute_path_outside_is_refused_the_same_way_whether_or_not_it_exists() {
        let (_o, _r, root) = fixture();
        for arg in [
            "/etc/passwd",
            "/definitely/not/here",
            "/root/.ssh/id_ed25519",
        ] {
            assert_eq!(
                root.existing_file(arg),
                Err(ConfineError::Outside(arg.to_owned())),
                "{arg}"
            );
        }
    }

    #[test]
    fn a_sibling_directory_sharing_the_roots_prefix_is_outside() {
        let parent = tempfile::tempdir().expect("parent");
        let root_dir = parent.path().join("data");
        let sibling = parent.path().join("data-evil");
        fs::create_dir(&root_dir).expect("root");
        fs::create_dir(&sibling).expect("sibling");
        fs::write(sibling.join("f"), "x").expect("f");
        let root = Root::new(&root_dir).expect("root");
        let arg = sibling.join("f");
        assert!(matches!(
            root.existing_file(arg.to_str().expect("utf-8")),
            Err(ConfineError::Outside(_))
        ));
    }

    #[test]
    fn a_symlink_to_a_file_outside_is_refused() {
        let (outer, r, root) = fixture();
        symlink(outer.path().join("secret"), r.path().join("link")).expect("link");
        assert!(matches!(
            root.existing_file("link"),
            Err(ConfineError::Outside(_))
        ));
    }

    #[test]
    fn a_symlinked_directory_leading_out_is_refused_for_input_and_output() {
        let (outer, r, root) = fixture();
        symlink(outer.path(), r.path().join("door")).expect("link");
        assert!(matches!(
            root.existing_file("door/secret"),
            Err(ConfineError::Outside(_))
        ));
        assert!(matches!(
            root.new_file("door/new.rvf"),
            Err(ConfineError::Outside(_))
        ));
    }

    #[test]
    fn an_output_that_is_an_existing_symlink_is_refused_even_if_it_points_inside() {
        let (_o, r, root) = fixture();
        symlink(r.path().join("in.jsonl"), r.path().join("alias.rvf")).expect("link");
        assert!(matches!(
            root.new_file("alias.rvf"),
            Err(ConfineError::SymlinkOutput(_))
        ));
    }

    #[test]
    fn malformed_arguments_and_non_files_are_refused() {
        let (_o, _r, root) = fixture();
        assert_eq!(root.existing_file(""), Err(ConfineError::Malformed));
        assert_eq!(root.new_file("a\0b"), Err(ConfineError::Malformed));
        assert!(matches!(
            root.existing_file("sub"),
            Err(ConfineError::NotAFile(_))
        ));
        assert!(matches!(
            root.existing_file("missing"),
            Err(ConfineError::Unusable { .. })
        ));
        assert!(matches!(
            root.new_file("nodir/x.rvf"),
            Err(ConfineError::Unusable { .. })
        ));
        // The root itself is not a file to create.
        assert!(root.new_file(".").is_err());
    }
}
