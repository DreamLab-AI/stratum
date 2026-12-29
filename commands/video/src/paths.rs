//! Production-root resolution and root-relative receipt paths.
//!
//! Every tool runs against one *production root*. It is chosen, in order, by the
//! `--root DIR` option, the `STRATUM_VIDEO_ROOT` environment variable, then the current directory. Receipts never
//! record an absolute path: they record paths relative to that root, so a
//! production can be moved or mounted elsewhere without invalidating them.
//!
//! Containment is checked twice. [`Root::rel`] refuses `..` and absolute paths
//! outside the root by their text; [`Root::resolve`] then follows the symbolic
//! links of whatever part of the path already exists and refuses a path that
//! they take outside the root. Outputs are made with [`Root::create_new`],
//! [`Root::write_new`] and [`Root::create_new_dir`], which never replace
//! anything that exists.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    error::Error,
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{Mutex, OnceLock},
};

/// Environment variable naming the production root.
pub const ROOT_ENV: &str = "STRATUM_VIDEO_ROOT";

/// Choose the production root: explicit option, then environment, then `.`.
///
/// Pure so it can be tested without touching the process environment.
///
/// ```
/// use std::{ffi::OsString, path::PathBuf};
/// use stratum_video::paths::resolve_root;
/// let env = Some(OsString::from("share"));
/// assert_eq!(resolve_root(Some(PathBuf::from("cli")), env.clone()), PathBuf::from("cli"));
/// assert_eq!(resolve_root(None, env), PathBuf::from("share"));
/// assert_eq!(resolve_root(None, Some(OsString::new())), PathBuf::from("."));
/// ```
pub fn resolve_root(cli: Option<PathBuf>, env: Option<OsString>) -> PathBuf {
    cli.or_else(|| env.filter(|value| !value.is_empty()).map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Remove a `--root DIR` pair from `args` and resolve the production root.
///
/// Reads [`ROOT_ENV`] from the process environment as the fallback.
pub fn take_root_option(args: &mut Vec<OsString>) -> Result<PathBuf, Box<dyn Error>> {
    let mut cli = None;
    if let Some(i) = args.iter().position(|a| a == "--root") {
        if i + 1 >= args.len() {
            return Err("--root needs a directory".into());
        }
        cli = Some(PathBuf::from(args.remove(i + 1)));
        args.remove(i);
    }
    Ok(resolve_root(cli, std::env::var_os(ROOT_ENV)))
}

/// A canonical production root that converts paths to and from receipt form.
#[derive(Clone, Debug)]
pub struct Root {
    dir: PathBuf,
}

impl Root {
    /// Canonicalise `dir`, which must exist and be a directory.
    pub fn new(dir: &Path) -> Result<Self, Box<dyn Error>> {
        let dir = std::fs::canonicalize(dir)
            .map_err(|e| format!("production root {}: {e}", dir.display()))?;
        if !dir.is_dir() {
            return Err("production root must be a directory".into());
        }
        Ok(Self { dir })
    }

    /// The canonical root directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Resolve a path from a plan or the command line: relative paths are
    /// joined to the root and must have normal components only; absolute paths
    /// must lie inside it.
    ///
    /// The result is always absolute, so it can be handed to another program
    /// without being read as an option or a URL. The longest part of it that
    /// exists is followed through its symbolic links and must still lie inside
    /// the root, so a link in the root cannot take a read or a write outside
    /// it. The path need not exist.
    ///
    /// ```
    /// # use std::path::Path;
    /// # use stratum_video::paths::Root;
    /// let root = Root::new(Path::new(".")).unwrap();
    /// assert!(root.resolve(Path::new("-report")).unwrap().is_absolute());
    /// assert!(root.resolve(Path::new("../x")).is_err());
    /// assert!(root.resolve(Path::new("/elsewhere/x")).is_err());
    /// ```
    pub fn resolve(&self, path: &Path) -> Result<PathBuf, Box<dyn Error>> {
        let full = self.dir.join(self.rel(path)?);
        let real = self.contain(&full, path)?;
        // The path is returned as it was given, so a receipt records the
        // name the plan used. The real path that was just checked is kept
        // beside it for the sandbox, which must not follow the name again.
        checked()
            .lock()
            .map_err(|_| "the table of checked paths is unusable")?
            .insert(full.clone(), real);
        Ok(full)
    }

    /// Refuse `full` when the part of it that exists leads outside the root.
    /// Returns its real path: that part with its links followed, and the
    /// rest as written.
    fn contain(&self, full: &Path, shown: &Path) -> Result<PathBuf, Box<dyn Error>> {
        let mut rest = Vec::new();
        let mut probe = full;
        loop {
            match fs::symlink_metadata(probe) {
                Ok(meta) => {
                    let real = fs::canonicalize(probe).map_err(|e| {
                        if meta.file_type().is_symlink() && e.kind() == io::ErrorKind::NotFound {
                            format!(
                                "{} is, or passes through, a symbolic link whose target does not exist",
                                shown.display()
                            )
                        } else {
                            format!("{}: {e}", shown.display())
                        }
                    })?;
                    if !real.starts_with(&self.dir) {
                        return Err(format!(
                            "{} leaves the production root through a symbolic link",
                            shown.display()
                        )
                        .into());
                    }
                    return Ok(rest.iter().rev().fold(real, |path, part| path.join(part)));
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
                {
                    let missing = || format!("{}: no existing parent", shown.display());
                    rest.push(probe.file_name().ok_or_else(missing)?);
                    probe = probe.parent().ok_or_else(missing)?;
                }
                Err(e) => return Err(format!("{}: {e}", shown.display()).into()),
            }
        }
    }

    /// Create a new file inside the root for writing and return its resolved
    /// path with the open file.
    ///
    /// Fails when anything already has that name, a symbolic link included, so
    /// no tool can replace an input or an earlier receipt. The parent directory
    /// must exist.
    pub fn create_new(&self, path: &Path) -> Result<(PathBuf, File), Box<dyn Error>> {
        let full = self.resolve(path)?;
        let file = File::options()
            .write(true)
            .create_new(true)
            .open(&full)
            .map_err(|e| match e.kind() {
                io::ErrorKind::AlreadyExists => {
                    format!("{} exists; an output must be new", path.display())
                }
                _ => format!("{}: {e}", path.display()),
            })?;
        Ok((full, file))
    }

    /// Write `bytes` to a new file inside the root ([`Root::create_new`]) and
    /// flush it to disk. Returns the resolved path.
    ///
    /// ```
    /// # use std::path::Path;
    /// # use stratum_video::paths::Root;
    /// let dir = std::env::temp_dir().join(format!("stratum-video-doc-{}", std::process::id()));
    /// std::fs::create_dir_all(&dir).unwrap();
    /// let root = Root::new(&dir).unwrap();
    /// root.write_new(Path::new("receipt.json"), b"{}").unwrap();
    /// assert!(root.write_new(Path::new("receipt.json"), b"{}").is_err());
    /// assert!(root.write_new(Path::new("../receipt.json"), b"{}").is_err());
    /// std::fs::remove_dir_all(dir).unwrap();
    /// ```
    pub fn write_new(&self, path: &Path, bytes: &[u8]) -> Result<PathBuf, Box<dyn Error>> {
        let (full, mut file) = self.create_new(path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(full)
    }

    /// Create a new directory inside the root and return its resolved path.
    ///
    /// Fails when anything already has that name. The parent must exist.
    pub fn create_new_dir(&self, path: &Path) -> Result<PathBuf, Box<dyn Error>> {
        let full = self.resolve(path)?;
        fs::create_dir(&full).map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => {
                format!("{} exists; an output must be new", path.display())
            }
            _ => format!("{}: {e}", path.display()),
        })?;
        Ok(full)
    }

    /// The root-relative, `/`-separated form of `path` for a receipt.
    ///
    /// Rejects `..`, empty paths and absolute paths outside the root.
    ///
    /// ```
    /// # use std::path::Path;
    /// # use stratum_video::paths::Root;
    /// let root = Root::new(Path::new(".")).unwrap();
    /// assert_eq!(root.rel(Path::new("a/b.png")).unwrap(), "a/b.png");
    /// assert!(root.rel(Path::new("../x")).is_err());
    /// ```
    pub fn rel(&self, path: &Path) -> Result<String, Box<dyn Error>> {
        let relative = if path.is_absolute() {
            path.strip_prefix(&self.dir)
                .map(Path::to_path_buf)
                .or_else(|_| {
                    // The root may have been named through a link (`--root`
                    // given as a symbolic link): compare real paths, for a
                    // path that does not exist yet as well.
                    real_prefix(path)
                        .and_then(|p| p.strip_prefix(&self.dir).ok().map(Path::to_path_buf))
                        .ok_or_else(|| {
                            format!("{} lies outside the production root", path.display())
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
                        .ok_or("receipt paths must be valid UTF-8")?
                        .to_owned(),
                ),
                Component::CurDir => {}
                _ => return Err(format!("unsafe receipt path: {}", path.display()).into()),
            }
        }
        if parts.is_empty() {
            return Err("empty receipt path".into());
        }
        Ok(parts.join("/"))
    }
}

impl Root {
    /// Rewrite every absolute path string inside this root to its relative
    /// form, in place; fail if an absolute path outside the root remains.
    ///
    /// Run over a finished receipt so that no host path is ever written.
    ///
    /// ```
    /// # use std::path::Path;
    /// # use stratum_video::paths::Root;
    /// let root = Root::new(Path::new(".")).unwrap();
    /// let inside = root.dir().join("a/b.png").display().to_string();
    /// let mut receipt = serde_json::json!({"path": inside});
    /// root.relativise(&mut receipt).unwrap();
    /// assert_eq!(receipt["path"], "a/b.png");
    /// assert!(root.relativise(&mut serde_json::json!(["/elsewhere/x"])).is_err());
    /// ```
    pub fn relativise(&self, value: &mut Value) -> Result<(), Box<dyn Error>> {
        match value {
            Value::String(text) if text.starts_with('/') => {
                *text = match Path::new(text.as_str()).strip_prefix(&self.dir) {
                    Ok(rest) if rest.as_os_str().is_empty() => ".".to_owned(),
                    Ok(_) => self.rel(Path::new(text.as_str()))?,
                    Err(_) => {
                        return Err(format!("absolute path outside the root: {text}").into());
                    }
                };
            }
            Value::Array(items) => {
                for item in items {
                    self.relativise(item)?;
                }
            }
            Value::Object(map) => {
                for item in map.values_mut() {
                    self.relativise(item)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Every path [`Root::resolve`] has returned in this process, with the real
/// path it was checked as.
fn checked() -> &'static Mutex<HashMap<PathBuf, PathBuf>> {
    static CHECKED: OnceLock<Mutex<HashMap<PathBuf, PathBuf>>> = OnceLock::new();
    CHECKED.get_or_init(Mutex::default)
}

/// The real path that the latest [`Root::resolve`] returning `path` checked
/// to lie inside its root. `None` for a path no root has resolved.
pub fn checked_real(path: &Path) -> Option<PathBuf> {
    checked().lock().ok()?.get(path).cloned()
}

/// The real path of a `path` that was made by joining plain names onto a
/// path [`Root::resolve`] returned, such as a file in an output directory
/// that a tool has just created: the checked real path of the nearest such
/// ancestor, with the names after it as written. `None` when no ancestor
/// was resolved, or when what follows it is anything but plain names.
///
/// The names after the ancestor are not followed here; whoever uses the
/// result must refuse it if it is not itself a real path.
pub fn checked_real_below(path: &Path) -> Option<PathBuf> {
    let table = checked().lock().ok()?;
    let mut rest = Vec::new();
    let mut probe = path;
    loop {
        if let Some(real) = table.get(probe) {
            return Some(
                rest.iter()
                    .rev()
                    .fold(real.clone(), |full, part| full.join(part)),
            );
        }
        match probe.components().next_back()? {
            Component::Normal(name) => rest.push(name),
            _ => return None,
        }
        probe = probe.parent()?;
    }
}

/// The real path of `path`: its longest existing part with symbolic links
/// followed, then the rest as written. `None` when nothing of it exists.
fn real_prefix(path: &Path) -> Option<PathBuf> {
    let mut rest = Vec::new();
    let mut probe = path;
    loop {
        if let Ok(real) = fs::canonicalize(probe) {
            return Some(rest.iter().rev().fold(real, |full, part| full.join(part)));
        }
        rest.push(probe.file_name()?);
        probe = probe.parent()?;
    }
}

/// Give `from` the name `to` only if nothing has that name, in one step.
///
/// A tool that builds its output in a scratch directory publishes it with
/// this, so that a file or directory that appeared under the output's name
/// while the tool worked is never replaced, not even an empty directory,
/// which a plain rename would replace. Both paths are on one file system.
pub fn rename_new(from: &Path, to: &Path) -> Result<(), Box<dyn Error>> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(|e| {
        if e == rustix::io::Errno::EXIST {
            let name = to.file_name().unwrap_or(to.as_os_str()).to_string_lossy();
            format!("{name} exists; an output must be new").into()
        } else {
            format!("{}: {}", to.display(), io::Error::from(e)).into()
        }
    })
}

/// Read a file, naming it in the error when it cannot be read.
pub fn read_named(path: &Path) -> Result<Vec<u8>, Box<dyn Error>> {
    stratum_safe_io::read(path).map_err(|e| format!("{}: {e}", path.display()).into())
}

/// SHA-256 of a file as lower-case hexadecimal, read in blocks so the file is
/// never held in memory whole.
///
/// ```
/// # use stratum_video::paths::sha256_file;
/// let path = std::env::temp_dir().join(format!("stratum-video-sha-{}", std::process::id()));
/// std::fs::write(&path, b"abc").unwrap();
/// assert_eq!(
///     sha256_file(&path).unwrap(),
///     "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
/// );
/// std::fs::remove_file(path).unwrap();
/// ```
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let named = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", path.display()));
    let mut file = stratum_safe_io::open(path).map_err(named)?;
    let mut hasher = Sha256::new();
    let mut block = vec![0u8; 1 << 16];
    loop {
        match file.read(&mut block) {
            Ok(0) => break,
            Ok(n) => hasher.update(&block[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Every string in `value` that looks like an absolute or escaping path.
///
/// Receipts should return an empty list. Used by tests and by tools that want
/// to refuse writing a receipt that leaks a host path.
///
/// ```
/// # use stratum_video::paths::absolute_paths;
/// assert!(absolute_paths(&serde_json::json!({"a":["ok/x", "/etc/x"]})).len() == 1);
/// ```
pub fn absolute_paths(value: &Value) -> Vec<String> {
    let mut found = Vec::new();
    collect(value, &mut found);
    found
}

fn collect(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::String(s) => {
            let drive = s.as_bytes().get(1) == Some(&b':') && s.as_bytes()[0].is_ascii_alphabetic();
            if s.starts_with('/') || s.starts_with('\\') || drive || s.split('/').any(|p| p == "..")
            {
                found.push(s.clone());
            }
        }
        Value::Array(items) => items.iter().for_each(|v| collect(v, found)),
        Value::Object(map) => map.values().for_each(|v| collect(v, found)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("vpr-paths-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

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
        let mut args: Vec<OsString> = ["a", "--root", "r", "b"].map(Into::into).into();
        assert_eq!(take_root_option(&mut args).unwrap(), PathBuf::from("r"));
        assert_eq!(args, ["a", "b"].map(OsString::from));
        let mut dangling: Vec<OsString> = vec!["--root".into()];
        assert!(take_root_option(&mut dangling).is_err());
    }

    #[test]
    fn absolute_inside_root_becomes_relative_and_outside_is_rejected() {
        let dir = temp();
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::write(dir.join("a/f.png"), b"x").unwrap();
        let root = Root::new(&dir).unwrap();
        assert_eq!(root.rel(&root.dir().join("a/f.png")).unwrap(), "a/f.png");
        assert_eq!(root.rel(Path::new("./a//f.png")).unwrap(), "a/f.png");
        assert!(root.rel(Path::new("/definitely/elsewhere")).is_err());
        assert!(root.rel(Path::new("a/../../escape")).is_err());
        assert!(root.rel(Path::new("")).is_err());
        assert_eq!(
            root.resolve(Path::new("a/f.png")).unwrap(),
            root.dir().join("a/f.png")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_root_is_refused_for_reads_and_writes() {
        let dir = temp();
        let outside = temp();
        std::fs::create_dir_all(dir.join("in")).unwrap();
        std::fs::write(outside.join("secret"), b"x").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("away")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), dir.join("in/file")).unwrap();
        std::os::unix::fs::symlink(outside.join("absent"), dir.join("in/dangling")).unwrap();
        let root = Root::new(&dir).unwrap();
        for path in [
            "away/secret",
            "away/new.json",
            "away/sub/new.json",
            "in/file",
        ] {
            let error = root.resolve(Path::new(path)).unwrap_err().to_string();
            assert!(error.contains("symbolic link"), "{path}: {error}");
            assert!(root.write_new(Path::new(path), b"y").is_err());
        }
        assert!(root.resolve(Path::new("in/dangling")).is_err());
        assert!(root.write_new(Path::new("in/dangling"), b"y").is_err());
        assert!(root.create_new_dir(Path::new("away/dir")).is_err());
        assert_eq!(std::fs::read(outside.join("secret")).unwrap(), b"x");
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
        // A link that stays inside the root is still usable.
        std::os::unix::fs::symlink(dir.join("in"), dir.join("alias")).unwrap();
        root.write_new(Path::new("alias/ok.json"), b"{}").unwrap();
        assert!(dir.join("in/ok.json").is_file());
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_root_named_through_a_link_takes_absolute_paths_by_either_name() {
        let dir = temp();
        std::fs::create_dir_all(dir.join("real/sub")).unwrap();
        std::fs::write(dir.join("real/sub/f"), b"x").unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("alias")).unwrap();
        let root = Root::new(&dir.join("alias")).unwrap();
        let alias = dir.join("alias");
        for (given, wanted) in [
            (alias.join("sub/f"), "sub/f"),
            (alias.join("sub/new.json"), "sub/new.json"),
            (alias.join("new/deeper/x.json"), "new/deeper/x.json"),
            (root.dir().join("sub/new.json"), "sub/new.json"),
        ] {
            assert_eq!(root.rel(&given).unwrap(), wanted, "{}", given.display());
        }
        assert!(root.rel(&dir.join("elsewhere/new.json")).is_err());
        assert!(root.rel(&alias.join("../elsewhere")).is_err());
        root.write_new(&alias.join("sub/new.json"), b"{}").unwrap();
        assert!(dir.join("real/sub/new.json").is_file());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_link_is_named_in_the_refusal() {
        let dir = temp();
        std::os::unix::fs::symlink(dir.join("absent"), dir.join("dangling")).unwrap();
        let root = Root::new(&dir).unwrap();
        for path in ["dangling", "dangling/below.json"] {
            let error = root.resolve(Path::new(path)).unwrap_err().to_string();
            assert!(
                error.starts_with(path) && error.contains("target does not exist"),
                "{error}"
            );
        }
        let error = sha256_file(&dir.join("missing.bin"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("missing.bin"), "{error}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_published_output_never_replaces_what_is_there() {
        let dir = temp();
        std::fs::create_dir(dir.join("made")).unwrap();
        std::fs::write(dir.join("made/x"), b"new").unwrap();
        // An empty directory would be replaced by a plain rename.
        std::fs::create_dir(dir.join("taken")).unwrap();
        let error = rename_new(&dir.join("made"), &dir.join("taken")).unwrap_err();
        assert_eq!(error.to_string(), "taken exists; an output must be new");
        std::fs::write(dir.join("file"), b"old").unwrap();
        assert!(rename_new(&dir.join("made/x"), &dir.join("file")).is_err());
        assert_eq!(std::fs::read(dir.join("file")).unwrap(), b"old");
        rename_new(&dir.join("made"), &dir.join("free")).unwrap();
        assert_eq!(std::fs::read(dir.join("free/x")).unwrap(), b"new");
        assert!(rename_new(&dir.join("absent"), &dir.join("other")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn outputs_are_new_or_refused() {
        let dir = temp();
        let root = Root::new(&dir).unwrap();
        root.write_new(Path::new("a.json"), b"first").unwrap();
        let error = root.write_new(Path::new("a.json"), b"second").unwrap_err();
        assert!(error.to_string().contains("must be new"), "{error}");
        assert_eq!(std::fs::read(dir.join("a.json")).unwrap(), b"first");
        root.create_new_dir(Path::new("out")).unwrap();
        assert!(root.create_new_dir(Path::new("out")).is_err());
        assert!(root.create_new_dir(Path::new("a.json")).is_err());
        assert!(root.write_new(Path::new("../escape.json"), b"x").is_err());
        assert!(
            root.write_new(Path::new("/definitely/elsewhere.json"), b"x")
                .is_err()
        );
        assert!(
            root.write_new(Path::new("missing/dir/x.json"), b"x")
                .is_err()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn file_hash_is_streamed_and_matches_a_known_vector() {
        let dir = temp();
        let path = dir.join("big");
        // Larger than one read block, so the loop runs more than once.
        let bytes: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(
            sha256_file(&path).unwrap(),
            format!("{:x}", Sha256::digest(&bytes))
        );
        std::fs::write(&path, b"").unwrap();
        assert_eq!(
            sha256_file(&path).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn relativise_rewrites_inside_paths_and_rejects_outside_ones() {
        let dir = temp();
        let root = Root::new(&dir).unwrap();
        let mut receipt = serde_json::json!({
            "a": root.dir().join("x/y.png").display().to_string(),
            "b": [root.dir().display().to_string(), "already/relative.png", "http://host/p"]});
        root.relativise(&mut receipt).unwrap();
        assert_eq!(receipt["a"], "x/y.png");
        assert_eq!(
            receipt["b"],
            serde_json::json!([".", "already/relative.png", "http://host/p"])
        );
        assert!(absolute_paths(&receipt).is_empty());
        assert!(
            root.relativise(&mut serde_json::json!({"p": "/etc/passwd"}))
                .is_err()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_path_through_a_link_keeps_its_name_and_its_real_path_is_kept_beside_it() {
        let dir = temp();
        std::fs::create_dir_all(dir.join("clips")).unwrap();
        std::fs::write(dir.join("clips/a.mkv"), b"x").unwrap();
        std::os::unix::fs::symlink(dir.join("clips"), dir.join("clipdir")).unwrap();
        let root = Root::new(&dir).unwrap();
        let named = root.resolve(Path::new("clipdir/a.mkv")).unwrap();
        // The name a receipt records is the one that was given.
        assert_eq!(named, root.dir().join("clipdir/a.mkv"));
        assert_eq!(root.rel(&named).unwrap(), "clipdir/a.mkv");
        // What the sandbox is given is the file that was checked.
        assert_eq!(
            checked_real(&named).unwrap(),
            root.dir().join("clips/a.mkv")
        );
        // An output that does not exist yet: its parent is followed.
        let new = root.resolve(Path::new("clipdir/new/out.mkv")).unwrap();
        assert_eq!(
            checked_real(&new).unwrap(),
            root.dir().join("clips/new/out.mkv")
        );
        assert!(checked_real(&root.dir().join("clips/never-resolved.mkv")).is_none());
        // A file a tool makes inside a directory it resolved takes the
        // directory's real path; plain names only, and only below something
        // that was resolved.
        let dir_named = root.resolve(Path::new("clipdir/new")).unwrap();
        assert_eq!(
            checked_real_below(&dir_named.join("cut.mp4")).unwrap(),
            root.dir().join("clips/new/cut.mp4")
        );
        assert!(checked_real_below(&dir_named.join("../x")).is_none());
        assert!(checked_real_below(Path::new("/never/resolved/x")).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn absolute_path_detector_finds_nested_leaks() {
        let leaky = serde_json::json!({"a":{"b":["fine/x.png","/abs/y.png","../up","C:\\win"]}});
        assert_eq!(absolute_paths(&leaky).len(), 3);
        assert!(absolute_paths(&serde_json::json!({"path":"x/y","url":"http://h/p"})).is_empty());
    }
}
