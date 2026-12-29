//! Start the tools of a staged Visualize tree, and list a lesson's files.
//!
//! Visualize (<https://github.com/Aaryan1524/Visualize>, MIT) is a set of Node
//! scripts over Three.js. Nothing of it is in this crate. `stage.sh` unpacks
//! the pinned source archive and installs its locked packages; this crate
//! finds that tree, hashes every file and link in it and compares the result
//! with the digest in `pins.toml`, checks Node, refuses a place to write
//! that lies in the tree, and starts one of a fixed list of its scripts
//! without the variables listed in [`REMOVED_FROM_NODE`]. The scripts that install packages, fetch a voice model, write to
//! the upstream project or read another assistant's logs are refused by name.
//!
//! The checks are made before a script starts, not while it runs, and a
//! lesson's scene and model are code that runs with the member's
//! permissions: a tree the member can write can still be changed. Keep it
//! read-only.
//!
//! One thing here is not the tool's: [`glb`] reads a binary glTF file and
//! writes its triangles as a module a lesson's scene imports, because the
//! tool loads no mesh. It runs no script and needs neither the tree nor Node.

pub mod glb;

use sha2::{Digest, Sha256};
use std::env;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The pins `stage.sh` builds from, embedded so the command and the staging
/// script cannot disagree.
pub const PINS: &str = include_str!("../pins.toml");

/// One value from the `[visualize]` table of [`PINS`].
///
/// # Panics
///
/// Panics when the key is missing: the file is compiled in and the unit tests
/// read every key the command uses.
#[must_use]
pub fn pin(key: &str) -> &'static str {
    pin_in(PINS, key).unwrap_or_else(|| panic!("pins.toml has no {key}"))
}

fn pin_in<'a>(pins: &'a str, key: &str) -> Option<&'a str> {
    pins.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name.trim() == key).then(|| value.trim().trim_matches('"'))
    })
}

/// An upstream script this command starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tool {
    /// The name given on the command line: the script's name without `.mjs`.
    pub name: &'static str,
    /// What it is for, in one line.
    pub does: &'static str,
    /// Whether it starts a headless browser.
    pub browser: bool,
}

/// The scripts offered, in the order a lesson uses them.
pub const TOOLS: &[Tool] = &[
    Tool {
        name: "inspect-lesson",
        does: "suggest a renderer and an opening view for a question (--topic only)",
        browser: false,
    },
    Tool {
        name: "new-lesson",
        does: "copy the closest example into a new lesson folder (--dir is required)",
        browser: false,
    },
    Tool {
        name: "spec",
        does: "validate, plan, build and prepare a review of a lesson",
        browser: false,
    },
    Tool {
        name: "evidence-sources",
        does: "pin sources and record each line read against its evidence",
        browser: false,
    },
    Tool {
        name: "export-check",
        does: "check a built page statically before it is shared",
        browser: false,
    },
    Tool {
        name: "critique",
        does: "take pictures of a draft to look at, and judge the notes",
        browser: true,
    },
    Tool {
        name: "check-studio",
        does: "run the page's own checks and take the final pictures",
        browser: true,
    },
    Tool {
        name: "studio-review",
        does: "prepare and verify an independent review record (needs the pictures check-studio takes)",
        browser: false,
    },
];

/// Why a script that exists upstream is not started here, if it is one of
/// those this command names.
#[must_use]
pub fn refusal(name: &str) -> Option<&'static str> {
    Some(match name {
        "setup" => "it installs packages from a registry at run time; the tree is staged with its locked packages when the image is built",
        "studio-voice" | "voice" | "check-voice" => "narration is not published here: its packages and the voice model it downloads are not staged (see the command's README)",
        "publish" | "check-commons" | "build-site" => "it prepares or opens a pull request against the upstream project's repository",
        "live" | "check-live" => "it starts a local web server and opens a browser",
        "mcp-server" => "its catalogue reads the catalogue of the upstream gallery, which is not staged (two of the gallery's pictures are, and nothing else of it), and the tool's own output folder, which a staged tree does not have",
        "studio-usage" => "it reads another assistant's session logs from the home directory and prices them at one provider's rates",
        _ => return None,
    })
}

/// How an option of an upstream script takes its argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Takes {
    /// `--name VALUE` or `--name=VALUE`.
    Value,
    /// `--name` alone.
    Nothing,
}

/// The arguments of a narrowed tool, read the way Node's `parseArgs` reads
/// them in strict mode, but refusing what this command cannot judge.
#[derive(Debug, Default, PartialEq, Eq)]
struct Scanned {
    values: Vec<(String, String)>,
    flags: Vec<String>,
    positionals: Vec<String>,
}

impl Scanned {
    fn value(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|f| f == name)
    }
}

fn scan(tool: &str, args: &[OsString], options: &[(&str, Takes)]) -> Result<Scanned, String> {
    let mut scanned = Scanned::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let arg = arg
            .to_str()
            .ok_or_else(|| format!("{tool}: an argument is not valid UTF-8"))?;
        if arg == "--" {
            return Err(format!(
                "{tool}: `--` is not accepted here, because what follows it would not be checked"
            ));
        }
        let Some(long) = arg.strip_prefix("--") else {
            if arg == "-h" && options.contains(&("help", Takes::Nothing)) {
                scanned.flags.push("help".into());
            } else if arg.starts_with('-') {
                return Err(format!(
                    "{tool}: {arg} is not an option this command passes on"
                ));
            } else {
                scanned.positionals.push(arg.to_owned());
            }
            continue;
        };
        let (name, inline) = match long.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (long, None),
        };
        let Some((_, takes)) = options.iter().find(|(known, _)| *known == name) else {
            return Err(format!(
                "{tool}: --{name} is not an option this command passes on"
            ));
        };
        match (takes, inline) {
            (Takes::Nothing, None) => scanned.flags.push(name.to_owned()),
            (Takes::Nothing, Some(_)) => {
                return Err(format!("{tool}: --{name} takes no value"));
            }
            (Takes::Value, Some(value)) => scanned.values.push((name.to_owned(), value.to_owned())),
            (Takes::Value, None) => {
                let value = args
                    .next()
                    .and_then(|v| v.to_str())
                    .filter(|v| !v.starts_with('-'))
                    .ok_or_else(|| {
                        format!("{tool}: --{name} needs a value that does not begin with `-`; write --{name}=VALUE for one that does")
                    })?;
                scanned.values.push((name.to_owned(), value.to_owned()));
            }
        }
    }
    Ok(scanned)
}

/// Checks the arguments of the two offered tools that this command narrows.
///
/// `new-lesson` must be given `--dir` with a folder, or it writes into the
/// staged tree. `inspect-lesson` must be given `--topic` and no lesson id or
/// `--include-dist`, or it reads a catalogue that is not staged. Both are
/// read as upstream's own parser reads them; `--`, an unknown option and a
/// value that begins with `-` are refused, so that no argument can mean one
/// thing here and another there.
///
/// # Errors
///
/// Returns the reason.
pub fn narrowed(tool: &str, args: &[OsString]) -> Result<(), String> {
    use Takes::{Nothing, Value};
    // First, so that a folder that is not UTF-8 is named as that.
    destinations(tool, args)?;
    match tool {
        "new-lesson" => {
            let scanned = scan(
                tool,
                args,
                &[
                    ("topic", Value),
                    ("from", Value),
                    ("dir", Value),
                    ("help", Nothing),
                ],
            )?;
            // With no slug, or with --help, upstream prints its examples and writes nothing.
            if scanned.flag("help") || scanned.positionals.is_empty() {
                return Ok(());
            }
            match scanned.value("dir") {
                Some(dir) if !dir.trim().is_empty() => Ok(()),
                _ => Err("new-lesson needs --dir FOLDER: without it the lesson would be written into the staged tree".into()),
            }
        }
        "inspect-lesson" => {
            let scanned = scan(
                tool,
                args,
                &[
                    ("topic", Value),
                    ("scan-offset", Value),
                    ("expected-sha256", Value),
                    ("claim-id", Value),
                    ("offset", Value),
                    ("mode", Value),
                    ("step", Value),
                    ("variant", Value),
                    ("set", Value),
                    ("include-dist", Nothing),
                    ("details", Nothing),
                    ("evidence", Nothing),
                    ("mute", Nothing),
                ],
            )?;
            let only = "inspect-lesson is offered with --topic \"QUESTION\" only: the lesson catalogue it otherwise reads is not staged";
            if scanned.flag("include-dist") || !scanned.positionals.is_empty() {
                return Err(only.into());
            }
            match scanned.value("topic") {
                Some(topic) if !topic.trim().is_empty() => Ok(()),
                _ => Err(only.into()),
            }
        }
        _ => Ok(()),
    }
}

/// The options of each offered tool that name a place it writes to, as its
/// own argument parser reads them. `studio-review` writes nothing, but its
/// `--out` is where its brief tells the reviewer to write.
const WRITES_TO: &[(&str, &[&str])] = &[
    ("new-lesson", &["dir"]),
    ("spec", &["out"]),
    ("critique", &["out"]),
    ("check-studio", &["shots"]),
    ("studio-review", &["out"]),
];

/// The modes of `evidence-sources` that write their record back into the
/// file named next.
const WRITES_BACK: &[&str] = &["--ready", "--recheck", "--picture"];

/// Every argument that names a place the tool may write to, with what it is
/// called in a message. This is deliberately wider than the tools' parsers:
/// every `--NAME VALUE` and `--NAME=VALUE` on the line counts, wherever it
/// stands, so nothing the tool reads as the option is missed.
///
/// # Errors
///
/// Returns a message when such a value is not valid UTF-8: Node would read
/// it as a different name from the one checked here.
pub fn destinations(tool: &str, args: &[OsString]) -> Result<Vec<(String, String)>, String> {
    let text = |what: &str, value: &OsString| {
        value.to_str().map(str::to_owned).ok_or_else(|| {
            format!(
                "{tool}: the path given to {what} is not valid UTF-8; Node would read it as another name, so it is not passed on"
            )
        })
    };
    let mut found = Vec::new();
    let names = WRITES_TO
        .iter()
        .find(|(known, _)| *known == tool)
        .map_or(&[][..], |(_, names)| *names);
    for name in names {
        let flag = format!("--{name}");
        let prefix = format!("--{name}=");
        for (at, arg) in args.iter().enumerate() {
            if arg == flag.as_str() {
                if let Some(value) = args.get(at + 1) {
                    found.push((flag.clone(), text(&flag, value)?));
                }
            } else if arg.as_encoded_bytes().starts_with(prefix.as_bytes()) {
                let value = text(&flag, arg)?;
                found.push((flag.clone(), value[prefix.len()..].to_owned()));
            }
        }
    }
    if tool == "evidence-sources" {
        if let [mode, file, ..] = args {
            if let Some(mode) = WRITES_BACK.iter().find(|m| mode == **m) {
                found.push(((*mode).to_owned(), text(mode, file)?));
            }
        }
    }
    Ok(found)
}

/// Refuses a place to write that lies in the staged tree, or that cannot be
/// placed with certainty.
///
/// A `..` component is refused outright: Node's `resolve` removes it from
/// the text of the path while the file system follows links first, so the
/// two can disagree about where such a path leads. Without one they agree.
/// The path is then made absolute from `cwd`, the links in the part of it
/// that exists are followed, and the result is compared with the tree's real
/// path. A link that leads nowhere is refused, because a write through it
/// creates its target. So is a file that is there already under more than
/// one name: a hard link has no target to follow, and its other name may be
/// in the tree. A second path to the tree itself, such as a bind mount,
/// cannot be seen from here.
///
/// # Errors
///
/// Returns the reason.
pub fn outside(home: &Path, cwd: &Path, value: &str) -> Result<(), String> {
    use std::path::Component;
    if value.is_empty() {
        return Err("an empty path".into());
    }
    let given = Path::new(value);
    if given.components().any(|c| c == Component::ParentDir) {
        return Err(format!(
            "{value} contains `..`, which Node and the file system can read differently; write the path without it"
        ));
    }
    let home = fs::canonicalize(home).map_err(|e| format!("{}: {e}", home.display()))?;
    let absolute = if given.is_absolute() {
        given.to_path_buf()
    } else {
        cwd.join(given)
    };
    // The deepest part that is there at all, a link that leads nowhere included.
    let mut existing = absolute.as_path();
    while fs::symlink_metadata(existing).is_err() {
        existing = existing
            .parent()
            .ok_or_else(|| format!("{value}: no part of this path exists"))?;
    }
    let real = fs::canonicalize(existing).map_err(|e| {
        format!(
            "{} cannot be followed to a real place ({e}), so where {value} leads is not known",
            existing.display()
        )
    })?;
    let rest = absolute.strip_prefix(existing).unwrap_or(Path::new(""));
    if real.join(rest).starts_with(&home) || absolute.starts_with(&home) {
        return Err(format!(
            "{value} is inside the staged tree, which must not change"
        ));
    }
    #[cfg(unix)]
    if let Ok(found) = fs::metadata(&absolute) {
        use std::os::unix::fs::MetadataExt;
        if found.is_file() && found.nlink() > 1 {
            return Err(format!(
                "{value} is a file with {} names (hard links); another of them may be in the staged tree, so it is not written to. Copy it first",
                found.nlink()
            ));
        }
    }
    Ok(())
}

/// Checks every place `tool` was told to write to, and the folder Node and
/// a browser use for temporary files, against the staged tree.
///
/// # Errors
///
/// Returns the first refusal, naming the option.
pub fn writes_outside(
    tool: &str,
    args: &[OsString],
    home: &Path,
    cwd: &Path,
) -> Result<(), String> {
    for (what, value) in destinations(tool, args)? {
        outside(home, cwd, &value).map_err(|why| format!("{tool} {what}: {why}"))?;
    }
    for name in ["TMPDIR", "TMP", "TEMP"] {
        if let Some(value) = env::var_os(name).filter(|v| !v.is_empty()) {
            let value = value
                .to_str()
                .ok_or_else(|| format!("{tool}: {name} is not valid UTF-8"))?;
            outside(home, cwd, value).map_err(|why| format!("{tool}: {name}: {why}"))?;
        }
    }
    Ok(())
}

/// Where the staged tree is: `VISUALIZE_HOME`, or `../lib/visualize` beside
/// the real path of this executable.
///
/// # Errors
///
/// Returns a message when neither names a directory.
pub fn home() -> Result<PathBuf, String> {
    let dir = match env::var_os("VISUALIZE_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => {
            let exe = env::current_exe()
                .and_then(fs::canonicalize)
                .map_err(|e| format!("cannot find this executable: {e}"))?;
            exe.parent()
                .and_then(Path::parent)
                .map(|prefix| prefix.join("lib/visualize"))
                .ok_or("this executable has no parent directory")?
        }
    };
    if dir.is_dir() {
        Ok(dir)
    } else {
        Err(format!(
            "no staged Visualize at {}: run stage.sh, or set VISUALIZE_HOME",
            dir.display()
        ))
    }
}

/// The SHA-256 of a file, in lowercase hexadecimal.
///
/// # Errors
///
/// Returns the I/O error with the path.
pub fn sha256(path: &Path) -> Result<String, String> {
    let mut file = stratum_safe_io::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 65536];
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(sha256_hex(hasher))
}

fn sha256_hex(hasher: Sha256) -> String {
    let mut hex = String::with_capacity(64);
    for byte in hasher.finalize() {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Whether a name can stand in a manifest line as it is: `sha256sum` rewrites
/// a line whose name holds a backslash, a line feed or a carriage return.
fn plain(name: &str) -> bool {
    !name.contains(['\n', '\r', '\\'])
}

fn walk(
    root: &Path,
    dir: &Path,
    files: &mut Vec<String>,
    links: &mut Vec<String>,
) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let name = path
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .filter(|n| plain(n))
            .map(|n| format!("./{n}"))
            .ok_or_else(|| format!("{}: a name the manifest cannot hold", path.display()))?;
        if kind.is_dir() {
            walk(root, &path, files, links)?;
        } else if kind.is_file() {
            files.push(name);
        } else if kind.is_symlink() {
            let target = fs::read_link(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let target = target
                .to_str()
                .filter(|t| plain(t) && !t.contains("  "))
                .ok_or_else(|| format!("{}: a link the manifest cannot hold", path.display()))?;
            links.push(format!("link {target}  {name}"));
        } else {
            return Err(format!(
                "{}: neither a file, a folder nor a link",
                path.display()
            ));
        }
    }
    Ok(())
}

/// The manifest of a tree, as `stage.sh` writes it: one `SHA-256  ./path`
/// line for every regular file, in byte order of path, then one
/// `link TARGET  ./path` line for every symbolic link, in byte order.
/// Nothing is followed: a link is recorded by its target, not its content.
/// So that every line reads one way only, a name with a backslash, a line
/// feed or a carriage return is refused, and so is a link whose target has
/// two spaces together; `stage.sh` refuses the same.
///
/// # Errors
///
/// Returns a message when something cannot be read, or is neither a file, a
/// folder nor a link.
pub fn tree_manifest(home: &Path) -> Result<String, String> {
    let (mut files, mut links) = (Vec::new(), Vec::new());
    walk(home, home, &mut files, &mut links)?;
    files.sort_unstable();
    links.sort_unstable();
    let mut manifest = String::new();
    for name in files {
        let digest = sha256(&home.join(&name[2..]))?;
        let _ = writeln!(manifest, "{digest}  {name}");
    }
    for link in links {
        let _ = writeln!(manifest, "{link}");
    }
    Ok(manifest)
}

/// The SHA-256 of [`tree_manifest`]: one digest for every file and link of
/// the tree, their names and their contents.
///
/// # Errors
///
/// As [`tree_manifest`].
pub fn tree_digest(home: &Path) -> Result<String, String> {
    let mut hasher = Sha256::new();
    hasher.update(tree_manifest(home)?.as_bytes());
    Ok(sha256_hex(hasher))
}

/// Refuses a tree that is not, file for file, the one `stage.sh` makes from
/// the pinned archive and lock file on Linux x86-64: a changed, missing or
/// added file or link anywhere in it, `node_modules` included, changes the
/// digest. File modes and empty folders are not covered, and the check is
/// made once, before the tool starts.
///
/// # Errors
///
/// Returns the two digests when they differ.
pub fn verify_home(home: &Path) -> Result<(), String> {
    let got = tree_digest(home)?;
    let want = pin("tree_sha256");
    if got == want {
        Ok(())
    } else {
        Err(format!(
            "{} is not the pinned Visualize {} as stage.sh makes it: its files have the manifest SHA-256 {got}, not {want}. Compare it with the MANIFEST that stage.sh wrote",
            home.display(),
            pin("version")
        ))
    }
}

/// The variables removed from Node's environment: each makes Node load
/// code, or write a file, that the caller names. `NODE_OPTIONS` and
/// `NODE_PATH` load modules; `NODE_COMPILE_CACHE` makes Node write compiled
/// code to a folder and run it from there later; `NODE_V8_COVERAGE` and
/// `NODE_REDIRECT_WARNINGS` write files where they say.
pub const REMOVED_FROM_NODE: &[&str] = &[
    "NODE_OPTIONS",
    "NODE_PATH",
    "NODE_COMPILE_CACHE",
    "NODE_V8_COVERAGE",
    "NODE_REDIRECT_WARNINGS",
];

/// Removes [`REMOVED_FROM_NODE`] from the environment `command` will have.
/// The rest of the caller's environment is inherited. `VISUALIZE_NODE`
/// names the program itself and is trusted as the caller's choice.
pub fn without_node_overrides(command: &mut Command) -> &mut Command {
    for name in REMOVED_FROM_NODE {
        command.env_remove(name);
    }
    command
}

/// The Node executable: `VISUALIZE_NODE` when it is set (a path or a name),
/// or `node` on `PATH`.
#[must_use]
pub fn node() -> OsString {
    env::var_os("VISUALIZE_NODE")
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "node".into())
}

/// The major version in the output of `node --version`.
#[must_use]
pub fn node_major(version: &str) -> Option<u32> {
    version
        .trim()
        .strip_prefix('v')?
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// Runs `node --version` and returns its trimmed output.
///
/// # Errors
///
/// Returns a message when Node cannot be started.
pub fn node_version(node: &OsString) -> Result<String, String> {
    let out = without_node_overrides(&mut Command::new(node))
        .arg("--version")
        .output()
        .map_err(|e| format!("cannot start {}: {e}", node.to_string_lossy()))?;
    if !out.status.success() {
        return Err(format!("{} --version failed", node.to_string_lossy()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Whether this Node may run the tool. Upstream declares Node 24 or newer.
/// `VISUALIZE_UNSUPPORTED_NODE=1` lets an older one try, with a warning.
///
/// # Errors
///
/// Returns the refusal when the version is too old or unreadable.
pub fn check_node(version: &str, allow_unsupported: bool) -> Result<Option<String>, String> {
    let need: u32 = pin("node_major").parse().expect("node_major is a number");
    let Some(major) = node_major(version) else {
        return Err(format!("cannot read a Node version from {version:?}"));
    };
    if major >= need {
        return Ok(None);
    }
    let note = format!(
        "Visualize {} declares Node {need} or newer; this is {version}",
        pin("version")
    );
    if allow_unsupported {
        Ok(Some(format!(
            "{note}. Continuing because VISUALIZE_UNSUPPORTED_NODE=1 is set; upstream does not support this."
        )))
    } else {
        Err(note)
    }
}

/// The browser the upstream checks would start on Linux, by their own rule:
/// `CHROME_PATH`, then four fixed paths.
#[must_use]
pub fn browser() -> Option<PathBuf> {
    let fixed = [
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
    ];
    env::var_os("CHROME_PATH")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .into_iter()
        .chain(fixed.into_iter().map(PathBuf::from))
        .find(|p| p.exists())
}

/// The media type recorded for a lesson file, by its extension.
#[must_use]
pub fn media_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html",
        Some("json") => "application/json",
        Some("mjs" | "js") => "text/javascript",
        Some("png") => "image/png",
        Some("glb") => "model/gltf-binary",
        Some("txt" | "md") => "text/plain",
        _ => "application/octet-stream",
    }
}

/// Lists the regular files directly inside a lesson folder with the four
/// facts the object record (D37) asks of a representation: path, media type,
/// size and SHA-256. Hidden files, links and subfolders are left out.
///
/// # Errors
///
/// Returns a message when the folder or a file cannot be read.
pub fn list_files(folder: &Path) -> Result<serde_json::Value, String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(folder).map_err(|e| format!("{}: {e}", folder.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", folder.display()))?;
        let name = entry.file_name();
        let kind = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", entry.path().display()))?;
        if kind.is_file() && !name.to_string_lossy().starts_with('.') {
            names.push(name);
        }
    }
    names.sort();
    let mut files = Vec::new();
    for name in names {
        let path = folder.join(&name);
        let size = fs::metadata(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .len();
        files.push(serde_json::json!({
            "path": name.to_string_lossy(),
            "media_type": media_type(&path),
            "size": size,
            "sha256": sha256(&path)?,
        }));
    }
    Ok(serde_json::json!({ "files": files }))
}

/// The upstream manuals a staged tree holds, as `(name, path)`: `SKILL`, then
/// every Markdown file in `references/` and `docs/`.
///
/// # Errors
///
/// Returns a message when a folder cannot be read.
pub fn manuals(home: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut found = vec![("SKILL".to_owned(), home.join("SKILL.md"))];
    for folder in ["references", "docs"] {
        let dir = home.join(folder);
        let mut here = Vec::new();
        for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
            if path.extension().is_some_and(|e| e == "md") && path.is_file() {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    here.push((format!("{folder}/{stem}"), path.clone()));
                }
            }
        }
        here.sort();
        found.extend(here);
    }
    Ok(found)
}

/// The licence texts that go with a lesson when it is passed on: a built page
/// embeds Visualize's player, Three.js, KaTeX when it sets mathematics, and
/// the bundled fonts, and carries none of their notices itself.
///
/// # Errors
///
/// Returns a message when a licence file is missing from the staged tree.
pub fn notices(home: &Path) -> Result<String, String> {
    let mut parts = vec![
        (
            "Visualize (the page's player and styles)",
            home.join("LICENSE"),
        ),
        ("Three.js", home.join("node_modules/three/LICENSE")),
        (
            "KaTeX (pages that set mathematics)",
            home.join("node_modules/katex/LICENSE"),
        ),
    ];
    let fonts = home.join("src/render/fonts");
    let mut ofl = Vec::new();
    for entry in fs::read_dir(&fonts).map_err(|e| format!("{}: {e}", fonts.display()))? {
        let path = entry
            .map_err(|e| format!("{}: {e}", fonts.display()))?
            .path();
        if path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with("-OFL.txt"))
        {
            ofl.push(path);
        }
    }
    ofl.sort();
    parts.extend(ofl.into_iter().map(|p| ("A bundled font", p)));
    let mut text = format!(
        "Notices for a lesson built with Visualize {} ({} at {}).\nPass this file on with the lesson.\n",
        pin("version"),
        pin("repository"),
        pin("commit")
    );
    for (title, path) in parts {
        let body = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let _ = write!(text, "\n==== {title} ====\n\n{}\n", body.trim_end());
    }
    Ok(text)
}

/// One licence text carried with this command because the staged tree lacks it.
struct Carried {
    title: &'static str,
    text: &'static str,
}

/// The texts fetched from each project's own published package or
/// repository; `third-party/README.md` records where from and their digests.
const CARRIED: &[Carried] = &[
    Carried {
        title: "puppeteer-core 25.19.0 and @puppeteer/browsers 3.3.0 (Apache-2.0; neither package holds a licence file)",
        text: include_str!("../third-party/puppeteer-LICENSE"),
    },
    Carried {
        title: "rxjs, inside puppeteer-core/lib/third_party (Apache-2.0)",
        text: include_str!("../third-party/rxjs-LICENSE.txt"),
    },
    Carried {
        title: "mitt 3.0.1, inside puppeteer-core/lib/third_party (MIT)",
        text: include_str!("../third-party/mitt-LICENSE"),
    },
    Carried {
        title: "parsel-js 1.2.3, inside puppeteer-core/lib/third_party (MIT)",
        text: include_str!("../third-party/parsel-js-LICENSE"),
    },
    Carried {
        title: "urlpattern-polyfill 10.1.0, inside puppeteer-core/lib/third_party (MIT)",
        text: include_str!("../third-party/urlpattern-polyfill-LICENSE"),
    },
    Carried {
        title: "Go 1.26.5, whose runtime and library are inside the esbuild program (BSD-3-Clause)",
        text: include_str!("../third-party/go-LICENSE"),
    },
];

/// The licence texts that go with the staged tree when it is passed on and
/// that the tree does not hold as files of their own: those of the two
/// Puppeteer packages and of the four libraries built into one of them,
/// esbuild's, which its platform package `@esbuild/linux-x64` omits, and
/// Go's, whose runtime is inside the esbuild program.
///
/// # Errors
///
/// Returns a message when esbuild's licence is missing from the staged tree.
pub fn tree_notices(home: &Path) -> Result<String, String> {
    let mut text = format!(
        "Notices for the staged tree of Visualize {} that its packages do not carry as files.\nEvery other package under node_modules holds its own licence file. Pass this file on with the tree.\n",
        pin("version")
    );
    let esbuild = home.join("node_modules/esbuild/LICENSE.md");
    let body = fs::read_to_string(&esbuild).map_err(|e| format!("{}: {e}", esbuild.display()))?;
    let _ = write!(
        text,
        "\n==== @esbuild/linux-x64 (MIT; the text is the esbuild package's own) ====\n\n{}\n",
        body.trim_end()
    );
    for carried in CARRIED {
        let _ = write!(
            text,
            "\n==== {} ====\n\n{}\n",
            carried.title,
            carried.text.trim_end()
        );
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn every_pin_the_command_uses_is_present_and_well_formed() {
        assert_eq!(pin("version"), "5.0.0");
        assert_eq!(pin("commit").len(), 40);
        assert_eq!(pin("archive_sha256").len(), 64);
        assert_eq!(pin("lock_sha256").len(), 64);
        assert_eq!(pin("tree_sha256").len(), 64);
        assert!(pin("repository").starts_with("https://github.com/"));
        assert_eq!(pin("node_major").parse::<u32>(), Ok(24));
        assert_eq!(pin_in("a = \"1\"\n", "b"), None);
    }

    #[test]
    fn node_versions_are_read_and_judged() {
        assert_eq!(node_major("v24.3.0\n"), Some(24));
        assert_eq!(node_major("24.3.0"), None);
        assert_eq!(check_node("v24.0.0", false), Ok(None));
        assert!(check_node("v22.23.3", false)
            .unwrap_err()
            .contains("Node 24 or newer"));
        assert!(check_node("v22.23.3", true)
            .unwrap()
            .unwrap()
            .contains("does not support"));
        assert!(check_node("nonsense", true).is_err());
    }

    #[test]
    fn offered_and_refused_tools_do_not_overlap() {
        for tool in TOOLS {
            assert_eq!(refusal(tool.name), None, "{}", tool.name);
        }
        for name in [
            "setup",
            "studio-voice",
            "voice",
            "check-voice",
            "publish",
            "check-commons",
            "build-site",
            "live",
            "check-live",
            "mcp-server",
            "studio-usage",
        ] {
            assert!(refusal(name).is_some(), "{name}");
        }
        assert_eq!(refusal("spec"), None);
    }

    #[test]
    fn new_lesson_is_passed_on_only_with_a_folder_it_was_really_given() {
        let ok = |list: &[&str]| narrowed("new-lesson", &args(list));
        assert_eq!(ok(&["bracket", "--from", "zipper", "--dir", "x"]), Ok(()));
        assert_eq!(ok(&["bracket", "--dir=x"]), Ok(()));
        assert_eq!(ok(&["--dir", "x", "bracket", "--topic", "q"]), Ok(()));
        assert_eq!(ok(&["bracket", "--dir=-x"]), Ok(()));
        // Upstream lists its examples and writes nothing.
        assert_eq!(ok(&[]), Ok(()));
        assert_eq!(ok(&["--from", "zipper"]), Ok(()));
        assert_eq!(ok(&["bracket", "--help"]), Ok(()));
        assert_eq!(ok(&["bracket", "-h"]), Ok(()));

        for refused in [
            // No folder at all.
            &["bracket", "--from", "zipper"][..],
            // The reported bypass: upstream reads everything after `--` as a
            // name, so `--dir` there is not the option.
            &["bracket", "--topic", "q", "--from", "zipper", "--", "--dir"],
            &["bracket", "--", "--dir", "x"],
            &["bracket", "--", "--dir=x"],
            &["bracket", "--dir", "x", "--"],
            &["--", "bracket"],
            // The flag with no value, or with another flag where the value goes.
            &["bracket", "--dir"],
            &["bracket", "--dir", "--topic", "q"],
            &["bracket", "--dir", "-x"],
            &["bracket", "--dir="],
            &["bracket", "--dir", " "],
            // The last one wins upstream.
            &["bracket", "--dir", "x", "--dir="],
            // A value that only looks like the flag.
            &["bracket", "--topic", "--dir=x"],
            &["bracket", "--topic=--dir", "x"],
            &["bracket", "--from", "zipper", "--dirx", "x"],
            // Options upstream does not have, so its parser would stop.
            &["bracket", "--dir", "x", "--force"],
            &["bracket", "--dir", "x", "-d"],
            &["bracket", "--help=1", "--dir", "x"],
        ] {
            assert!(ok(refused).is_err(), "{refused:?}");
        }
        assert!(ok(&["bracket", "--", "--dir"])
            .unwrap_err()
            .contains("`--` is not accepted"));
    }

    #[test]
    fn inspect_lesson_is_passed_on_only_as_a_topic_scan() {
        let ok = |list: &[&str]| narrowed("inspect-lesson", &args(list));
        assert_eq!(ok(&["--topic", "How does a zip work?"]), Ok(()));
        assert_eq!(ok(&["--topic=How does a zip work?"]), Ok(()));
        assert_eq!(ok(&["--topic", "zip", "--scan-offset", "5"]), Ok(()));

        for refused in [
            &[][..],
            &["local:x", "--details"],
            &["local:x", "--topic", "q"],
            &["--topic"],
            &["--topic="],
            &["--topic", "--details"],
            &["--topic", "-q"],
            &["--details", "--", "--topic", "q"],
            &["--", "--topic", "q"],
            &["--topic", "q", "--", "local:x"],
            &["--scan-offset", "--topic", "q"],
            &["--scan-offset=--topic", "q"],
            &["--topic", "q", "--include-dist"],
            &["--topic", "q", "--unknown"],
            &["--topic", "q", "--details=1"],
        ] {
            assert!(ok(refused).is_err(), "{refused:?}");
        }
        assert_eq!(narrowed("spec", &args(&["--", "--dir"])), Ok(()));
    }

    #[test]
    fn every_place_a_tool_writes_to_is_found_on_its_line() {
        let found = |tool: &str, list: &[&str]| {
            destinations(tool, &args(list))
                .unwrap()
                .into_iter()
                .map(|(what, value)| format!("{what} {value}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            found("new-lesson", &["b", "--dir", "x", "--dir=y"]),
            ["--dir x", "--dir y"]
        );
        assert_eq!(
            found(
                "spec",
                &["build", "a.json", "--out", "p.html", "--", "--out=q"]
            ),
            ["--out p.html", "--out q"]
        );
        assert_eq!(found("spec", &["validate", "a.json"]), [""; 0]);
        assert_eq!(
            found("critique", &["look", "p.html", "--out=c"]),
            ["--out c"]
        );
        assert_eq!(found("critique", &["judge", "c"]), [""; 0]);
        assert_eq!(
            found("check-studio", &["p.html", "--evidence", "--shots", "s"]),
            ["--shots s"]
        );
        assert_eq!(
            found(
                "studio-review",
                &["brief", "p.html", "--shots", "s", "--out", "r.json"]
            ),
            ["--out r.json"]
        );
        for mode in ["--ready", "--recheck", "--picture"] {
            assert_eq!(
                found("evidence-sources", &[mode, "a.spec.json", "--line", "x"]),
                [format!("{mode} a.spec.json")]
            );
        }
        assert_eq!(found("evidence-sources", &["--hash", "s.txt"]), [""; 0]);
        assert_eq!(found("evidence-sources", &["--outline", "p.html"]), [""; 0]);
        assert_eq!(found("export-check", &["p.html"]), [""; 0]);
        assert_eq!(found("inspect-lesson", &["--topic", "q"]), [""; 0]);
    }

    #[cfg(unix)]
    #[test]
    fn a_place_to_write_that_is_not_utf_8_has_its_own_message() {
        use std::os::unix::ffi::OsStringExt;
        let odd = OsString::from_vec(b"les\xffson".to_vec());
        let error =
            destinations("new-lesson", &[OsString::from("b"), "--dir".into(), odd]).unwrap_err();
        assert!(error.contains("--dir is not valid UTF-8"), "{error}");
        let joined = OsString::from_vec(b"--out=p\xff.html".to_vec());
        let error = destinations("spec", &[joined]).unwrap_err();
        assert!(error.contains("--out is not valid UTF-8"), "{error}");
    }

    #[test]
    fn a_place_to_write_is_refused_inside_the_tree_however_it_is_spelt() {
        let dir = tempfile::tempdir().unwrap();
        let top = fs::canonicalize(dir.path()).unwrap();
        let home = top.join("att/lib/visualize");
        let work = top.join("work");
        let other = top.join("other");
        fs::create_dir_all(home.join("examples/studio")).unwrap();
        fs::create_dir(&work).unwrap();
        fs::create_dir(&other).unwrap();
        let check = |value: &str| outside(&home, &work, value);
        let inside = "is inside the staged tree";

        assert_eq!(check("lessons/new"), Ok(()));
        assert_eq!(check(other.join("new/deeper").to_str().unwrap()), Ok(()));
        assert_eq!(check("./lesson.html"), Ok(()));
        assert_eq!(
            check(top.join("att/lib/visualize2/x").to_str().unwrap()),
            Ok(())
        );

        let direct = home.join("examples/studio/y1");
        assert!(check(direct.to_str().unwrap())
            .unwrap_err()
            .contains(inside));
        assert!(check(home.to_str().unwrap()).unwrap_err().contains(inside));
        assert!(check(home.join("planted.html").to_str().unwrap())
            .unwrap_err()
            .contains(inside));

        // The reported cases: `..` after a folder that does not exist.
        let absolute = format!(
            "{}/nonexist/../../att/lib/visualize/examples/studio/y4",
            work.display()
        );
        for dotted in [
            absolute.as_str(),
            "nonexist/../../att/lib/visualize/examples/studio/y5",
            "../att/lib/visualize/examples/studio/y6",
            "..",
            "lessons/../new",
        ] {
            assert!(
                check(dotted).unwrap_err().contains("contains `..`"),
                "{dotted}"
            );
        }
        assert!(check("").is_err());

        // From inside the tree, a relative path lands in it.
        assert!(outside(&home, &home.join("examples"), "studio/y7")
            .unwrap_err()
            .contains(inside));

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(home.join("examples"), other.join("way-in")).unwrap();
            assert!(
                check(other.join("way-in/studio/y8/deeper").to_str().unwrap())
                    .unwrap_err()
                    .contains(inside)
            );
            symlink(home.join("planted.html"), work.join("dangling.html")).unwrap();
            assert!(check("dangling.html")
                .unwrap_err()
                .contains("cannot be followed"));
            symlink(&other, work.join("fine")).unwrap();
            assert_eq!(check("fine/lesson.html"), Ok(()));

            // A second name for a file of the tree: nothing to follow, so
            // any file with more than one name is refused.
            fs::write(home.join("examples/a.spec.json"), "{}").unwrap();
            fs::hard_link(home.join("examples/a.spec.json"), work.join("a.spec.json")).unwrap();
            let error = check("a.spec.json").unwrap_err();
            assert!(
                error.contains("a file with 2 names (hard links)"),
                "{error}"
            );
            fs::write(work.join("own.spec.json"), "{}").unwrap();
            assert_eq!(check("own.spec.json"), Ok(()));
            // A folder always has several links and is not refused for it.
            fs::create_dir_all(work.join("shots/deeper")).unwrap();
            assert_eq!(check("shots"), Ok(()));
        }
    }

    #[test]
    fn every_tool_s_places_are_checked_and_reads_from_the_tree_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let top = fs::canonicalize(dir.path()).unwrap();
        let home = top.join("visualize");
        fs::create_dir_all(home.join("examples/specs")).unwrap();
        let spec = home.join("examples/specs/gear-pair.spec.json");
        let (spec, planted) = (spec.to_str().unwrap(), home.join("planted"));
        let planted = planted.to_str().unwrap();
        let check = |tool: &str, list: &[&str]| writes_outside(tool, &args(list), &home, &top);
        for (tool, list) in [
            ("new-lesson", &["b", "--dir", planted][..]),
            (
                "spec",
                &["build", spec, "--strict-visual", "--out", planted],
            ),
            (
                "spec",
                &["edit", spec, "--op", "x", &format!("--out={planted}")],
            ),
            ("critique", &["look", "p.html", "--out", planted]),
            ("check-studio", &["p.html", "--shots", planted]),
            (
                "studio-review",
                &["brief", "p.html", "--shots", "s", "--out", planted],
            ),
            ("evidence-sources", &["--ready", spec, "--sources", "s"]),
            ("evidence-sources", &["--recheck", spec, "--line", "a"]),
            (
                "evidence-sources",
                &["--picture", spec, "--saw", "x", "--look", "c"],
            ),
        ] {
            let error = check(tool, list).unwrap_err();
            assert!(
                error.contains("is inside the staged tree"),
                "{tool} {list:?}: {error}"
            );
            assert!(error.starts_with(tool), "{error}");
        }
        for (tool, list) in [
            (
                "spec",
                &["build", spec, "--strict-visual", "--out", "lesson.html"][..],
            ),
            ("spec", &["validate", spec]),
            ("evidence-sources", &["--hash", spec]),
            ("export-check", &[spec]),
            ("critique", &["judge", planted]),
        ] {
            assert_eq!(check(tool, list), Ok(()), "{tool} {list:?}");
        }
    }

    #[test]
    fn media_types_follow_the_extension() {
        assert_eq!(media_type(Path::new("lesson.html")), "text/html");
        assert_eq!(media_type(Path::new("a.spec.json")), "application/json");
        assert_eq!(media_type(Path::new("a.scene.mjs")), "text/javascript");
        assert_eq!(media_type(Path::new("part.glb")), "model/gltf-binary");
        assert_eq!(
            media_type(Path::new("part.step")),
            "application/octet-stream"
        );
    }

    #[test]
    fn a_folder_is_listed_without_hidden_files_links_or_subfolders() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("lesson.html"), "abc").unwrap();
        fs::write(dir.path().join("a.spec.json"), "{}").unwrap();
        fs::write(dir.path().join(".studio-timer.json"), "{}").unwrap();
        fs::create_dir(dir.path().join("shots")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("lesson.html"), dir.path().join("link.html"))
            .unwrap();
        let listed = list_files(dir.path()).unwrap();
        let files = listed["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0]["path"], "a.spec.json");
        assert_eq!(files[1]["path"], "lesson.html");
        assert_eq!(files[1]["media_type"], "text/html");
        assert_eq!(files[1]["size"], 3);
        assert_eq!(
            files[1]["sha256"],
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    /// The digests are of the bytes `abc` and of nothing (FIPS 180-4 examples).
    #[cfg(unix)]
    #[test]
    fn the_manifest_names_every_file_and_link_in_byte_order() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("scripts/lib")).unwrap();
        fs::create_dir(dir.path().join("empty")).unwrap();
        fs::write(dir.path().join("scripts/spec.mjs"), "abc").unwrap();
        fs::write(dir.path().join("scripts/lib/a.mjs"), "").unwrap();
        fs::write(dir.path().join("scripts.txt"), "").unwrap();
        std::os::unix::fs::symlink("../scripts/spec.mjs", dir.path().join("scripts/lib/z"))
            .unwrap();
        std::os::unix::fs::symlink("nowhere", dir.path().join("b")).unwrap();
        assert_eq!(
            tree_manifest(dir.path()).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  ./scripts.txt\n\
             e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  ./scripts/lib/a.mjs\n\
             ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  ./scripts/spec.mjs\n\
             link ../scripts/spec.mjs  ./scripts/lib/z\n\
             link nowhere  ./b\n"
        );
        let before = tree_digest(dir.path()).unwrap();
        fs::write(dir.path().join("scripts/spec.mjs"), "abd").unwrap();
        assert_ne!(tree_digest(dir.path()).unwrap(), before);
    }

    #[test]
    fn node_is_started_without_the_variables_that_load_other_code() {
        let mut command = Command::new("node");
        command
            .env("NODE_OPTIONS", "--require x")
            .env("NODE_PATH", "/x");
        without_node_overrides(&mut command);
        let removed: Vec<_> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            removed,
            [
                "NODE_COMPILE_CACHE",
                "NODE_OPTIONS",
                "NODE_PATH",
                "NODE_REDIRECT_WARNINGS",
                "NODE_V8_COVERAGE"
            ]
        );
    }

    #[test]
    fn a_tree_that_is_not_the_staged_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("package-lock.json"), "{}").unwrap();
        let error = verify_home(dir.path()).unwrap_err();
        assert!(error.contains("not the pinned Visualize 5.0.0"), "{error}");
        assert!(error.contains(pin("tree_sha256")), "{error}");
    }

    #[test]
    fn the_carried_licence_texts_are_whole() {
        for (carried, marks) in CARRIED.iter().zip([
            &["Apache License", "Copyright 2017 Google Inc."][..],
            &[
                "Apache License",
                "Copyright (c) 2015-2018 Google, Inc., Netflix, Inc., Microsoft Corp. and contributors",
            ],
            &["MIT License", "Copyright (c) 2021 Jason Miller"],
            &["MIT License", "Copyright (c) 2020 Lea Verou"],
            &["Copyright 2020 Intel Corporation", "Permission is hereby granted"],
            &["Copyright 2009 The Go Authors.", "Redistribution and use in source and binary forms"],
        ]) {
            for mark in marks {
                assert!(carried.text.contains(mark), "{}: {mark}", carried.title);
            }
        }
        assert_eq!(CARRIED.len(), 6);
    }
}
