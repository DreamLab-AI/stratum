//! Root resolution and root-relative paths.
use crate::confine::{Anchor, Handle};
use std::{
    error::Error,
    ffi::OsString,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

/// Environment variable the `generation-cache` binary reads when `--root` is not given.
///
/// The library never reads it on its own: [`take_root_option`] and [`run_cli`](crate::run_cli)
/// take the variable name as a parameter, so an embedding tool can use its own.
pub const ROOT_ENV: &str = "GENERATION_ROOT";

/// Choose the root: explicit option, then environment value, then `.`.
///
/// An empty environment value counts as unset. Pure, so it can be tested without touching
/// the process environment.
///
/// ```
/// use std::{ffi::OsString, path::PathBuf};
/// use generation_cache::resolve_root;
/// let env = Some(OsString::from("share"));
/// assert_eq!(resolve_root(Some(PathBuf::from("cli")), env.clone()), PathBuf::from("cli"));
/// assert_eq!(resolve_root(None, env), PathBuf::from("share"));
/// assert_eq!(resolve_root(None, Some(OsString::new())), PathBuf::from("."));
/// ```
#[must_use]
pub fn resolve_root(cli: Option<PathBuf>, env: Option<OsString>) -> PathBuf {
    cli.or_else(|| env.filter(|value| !value.is_empty()).map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Remove a `--root DIR` pair from `args` and resolve the root.
///
/// Falls back to the environment variable named `env_var` (for the binary, [`ROOT_ENV`]),
/// then to the current directory; see [`resolve_root`].
///
/// ```
/// use std::{ffi::OsString, path::PathBuf};
/// use generation_cache::take_root_option;
/// let mut args: Vec<OsString> = ["key", "--root", "r", "--provider", "p"].map(Into::into).into();
/// assert_eq!(take_root_option(&mut args, "GENERATION_CACHE_DOCTEST_UNSET")?, PathBuf::from("r"));
/// assert_eq!(args, ["key", "--provider", "p"].map(OsString::from));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Fails when `--root` is the last argument and so has no directory.
pub fn take_root_option(
    args: &mut Vec<OsString>,
    env_var: &str,
) -> Result<PathBuf, Box<dyn Error>> {
    let mut cli = None;
    if let Some(i) = args.iter().position(|a| a == "--root") {
        if i + 1 >= args.len() {
            return Err("--root needs a directory".into());
        }
        cli = Some(PathBuf::from(args.remove(i + 1)));
        args.remove(i);
    }
    Ok(resolve_root(cli, std::env::var_os(env_var)))
}

/// A canonical root directory that confines paths and gives them a portable, relative form.
///
/// Relative paths are taken against the root and may contain only normal components (`.` is
/// skipped); `..` is refused. Absolute paths are accepted only when they lie inside the root.
/// Receipts and command output use [`Root::rel`], so they never record a host path and stay
/// valid when the root is moved or mounted elsewhere.
///
/// The root is resolved once, by [`Root::new`]: links in the path *to* the root are
/// followed then, and the directory found is held open for as long as the `Root` (and its
/// clones) live. The command line opens every file it is given through that handle, one
/// path component at a time and never through a symbolic link.
///
/// [`Root::rel`] and [`Root::resolve`] are *lexical*: they work on the names in the path
/// and do not look for symbolic links below the root. A path they return is safe to print
/// and to record; opening it by name follows whatever links it holds.
#[derive(Clone, Debug)]
pub struct Root {
    dir: PathBuf,
    anchor: Arc<Anchor>,
}

impl Root {
    /// Canonicalise `dir`, which must exist and be a directory, and open it.
    ///
    /// # Errors
    ///
    /// Fails, naming `dir`, when it does not exist, cannot be canonicalised or opened, or
    /// is not a directory.
    pub fn new(dir: &Path) -> Result<Self, Box<dyn Error>> {
        let given = dir;
        let dir = std::fs::canonicalize(dir).map_err(|e| format!("root {}: {e}", dir.display()))?;
        if !dir.is_dir() {
            return Err(format!("root {} must be a directory", given.display()).into());
        }
        let anchor = Anchor::ambient(&dir)?
            .ok_or_else(|| format!("root {} does not exist", given.display()))?;
        Ok(Self {
            dir,
            anchor: Arc::new(anchor),
        })
    }

    /// The open root directory.
    pub(crate) fn anchor(&self) -> &Anchor {
        &self.anchor
    }

    /// Open the regular file at `path` for reading, through the root handle.
    ///
    /// `path` is made root-relative as by [`Root::rel`]; each component is then opened in
    /// turn without following links. Fails, naming the path, when it leaves the root, is
    /// absent, is not a regular file, or has a symbolic link at any level.
    pub(crate) fn open_file(&self, path: &Path) -> Result<Handle, Box<dyn Error>> {
        let relative = self.rel(path)?;
        let (parent, name, _) = self.anchor.parent_of(&relative)?;
        parent.existing_file(name)
    }

    /// The canonical root directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Resolve `path` to an absolute path under the root.
    ///
    /// Lexical, like [`Root::rel`]: the result is not checked for symbolic links.
    ///
    /// # Errors
    ///
    /// Fails for the same paths as [`Root::rel`].
    pub fn resolve(&self, path: &Path) -> Result<PathBuf, Box<dyn Error>> {
        Ok(self.dir.join(self.rel(path)?))
    }

    /// The root-relative, `/`-separated form of `path`.
    ///
    /// A relative `path` is only rewritten, never looked up. An absolute `path` that does
    /// not start with the canonical root is canonicalised (which follows links) and must
    /// then lie inside the root.
    ///
    /// ```
    /// # use std::path::Path;
    /// # use generation_cache::Root;
    /// let root = Root::new(Path::new("."))?;
    /// assert_eq!(root.rel(Path::new("a/./b.png"))?, "a/b.png");
    /// assert!(root.rel(Path::new("../x")).is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails on `..`, an empty path, a non-UTF-8 path, or an absolute path outside the root.
    pub fn rel(&self, path: &Path) -> Result<String, Box<dyn Error>> {
        let relative = if path.is_absolute() {
            path.strip_prefix(&self.dir)
                .map(Path::to_path_buf)
                .or_else(|_| {
                    std::fs::canonicalize(path)
                        .ok()
                        .and_then(|p| p.strip_prefix(&self.dir).ok().map(Path::to_path_buf))
                        .ok_or_else(|| {
                            format!(
                                "{} lies outside the root {}",
                                path.display(),
                                self.dir.display()
                            )
                        })
                })?
        } else {
            path.to_path_buf()
        };
        let mut parts = Vec::new();
        for component in relative.components() {
            match component {
                Component::Normal(part) => parts.push(
                    part.to_str()
                        .ok_or_else(|| {
                            format!(
                                "{}: root-relative paths must be valid UTF-8",
                                path.display()
                            )
                        })?
                        .to_owned(),
                ),
                Component::CurDir => {}
                _ => return Err(format!("unsafe path: {}", path.display()).into()),
            }
        }
        if parts.is_empty() {
            return Err(format!("empty path {:?}", path.display().to_string()).into());
        }
        Ok(parts.join("/"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Scratch;

    #[test]
    fn root_precedence_is_cli_then_env_then_cwd() {
        let env = || Some(OsString::from("from-env"));
        assert_eq!(
            resolve_root(Some("cli".into()), env()),
            PathBuf::from("cli")
        );
        assert_eq!(resolve_root(None, env()), PathBuf::from("from-env"));
        assert_eq!(resolve_root(None, None), PathBuf::from("."));
        assert_eq!(
            resolve_root(None, Some(OsString::new())),
            PathBuf::from(".")
        );
    }

    #[test]
    fn root_option_is_removed_from_arguments() {
        let unset = "GENERATION_CACHE_TEST_NEVER_SET";
        let mut args: Vec<OsString> = ["a", "--root", "r", "b"].map(Into::into).into();
        assert_eq!(
            take_root_option(&mut args, unset).unwrap(),
            PathBuf::from("r")
        );
        assert_eq!(args, ["a", "b"].map(OsString::from));
        let mut none: Vec<OsString> = vec!["a".into()];
        assert_eq!(
            take_root_option(&mut none, unset).unwrap(),
            PathBuf::from(".")
        );
        let mut dangling: Vec<OsString> = vec!["--root".into()];
        assert!(take_root_option(&mut dangling, unset).is_err());
    }

    #[test]
    fn absolute_inside_root_becomes_relative_and_outside_is_rejected() {
        let s = Scratch::new("gc-root");
        std::fs::create_dir_all(s.path("a")).unwrap();
        std::fs::write(s.path("a/f.png"), b"x").unwrap();
        let root = Root::new(&s.0).unwrap();
        assert_eq!(root.rel(&root.dir().join("a/f.png")).unwrap(), "a/f.png");
        assert_eq!(root.rel(Path::new("./a//f.png")).unwrap(), "a/f.png");
        assert!(root.rel(Path::new("/definitely/elsewhere")).is_err());
        assert!(root.rel(Path::new("a/../../escape")).is_err());
        assert!(root.rel(Path::new("")).is_err());
        assert_eq!(
            root.resolve(Path::new("a/f.png")).unwrap(),
            root.dir().join("a/f.png")
        );
        assert!(Root::new(&s.path("a/f.png")).is_err());
        assert!(Root::new(&s.path("missing")).is_err());
    }
}
