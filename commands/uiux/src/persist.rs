//! Save a design recommendation as files, under a folder the caller names.
//!
//! The layout is `DIR/design-system/<project>/MASTER.md` with
//! `pages/<page>.md` beside it. The rules, each with a test:
//!
//! - `DIR` is given on the command line and must already be a folder.
//!   Nothing is written anywhere else, and nothing without `--output-dir`.
//! - `<project>` and `<page>` are made from the names given and are refused,
//!   not repaired, when they could be anything but one plain file name.
//! - Below `DIR` no symbolic link is followed: a link where a folder or a
//!   file should be is refused, with or without `--replace`.
//! - An existing file is refused unless `--replace` is given. With `--page`
//!   an existing `MASTER.md` is never touched, `--replace` or not. A
//!   replaced file keeps its permissions, and a read-only file is refused.
//! - Every check is made before the first folder is created, so a refusal
//!   leaves the folder as it was. If a write then fails, the files and
//!   folders this call created are removed again.
//!
//! The layout, the lower-case names, the 80-byte limit, the refusal of an
//! existing file with its wording, and the write to a temporary file that
//! then takes the name follow the source project's generator
//! (`persist_design_system` in `design_system.py`). The rest is this
//! command's: `NOTICE` has the list.
//!
//! A path is checked and then opened by name. Something that swaps a folder
//! for a link between the two is not caught; the README says so.

use anyhow::{bail, ensure, Context, Result};
use std::{
    fs,
    io::{ErrorKind, Write as _},
    path::{Path, PathBuf},
};

/// The longest folder or file name made from a project or page name, in
/// bytes, before `.md` is added.
const SLUG_LIMIT: usize = 80;

/// What to save, and where.
pub struct Job<'a> {
    /// The folder named with `--output-dir`.
    pub root: &'a Path,
    /// The project's folder name, from [`slug`].
    pub project: &'a str,
    /// The text of `MASTER.md`.
    pub master: &'a str,
    /// The page's file name, from [`slug`], and its text.
    pub page: Option<(&'a str, &'a str)>,
    /// Whether an existing file may be written again.
    pub replace: bool,
}

/// What a save did.
#[derive(Debug)]
pub struct Saved {
    /// The project's folder.
    pub directory: PathBuf,
    /// The files written, new or replaced.
    pub written: Vec<PathBuf>,
    /// The files that were already there and were left alone.
    pub kept: Vec<PathBuf>,
}

/// Whether Windows keeps the name for a device, with or without an
/// extension: `con`, `nul`, `com1.txt`. A folder with such a name cannot be
/// made there, and a project is often shared between systems.
fn is_device_name(slug: &str) -> bool {
    let stem = slug.split('.').next().unwrap_or(slug);
    if matches!(stem, "con" | "prn" | "aux" | "nul") {
        return true;
    }
    let mut letters = stem.chars();
    let port: String = letters.by_ref().take(3).collect();
    matches!(port.as_str(), "com" | "lpt")
        && matches!(
            (letters.next(), letters.next()),
            (Some('0'..='9' | '¹' | '²' | '³'), None)
        )
}

/// Turn a project or page name into one file name: lower case, with each
/// run of spaces as a hyphen. A name that would then hold anything but
/// letters, digits, `-`, `_` and `.` is refused, and so is one that starts
/// with a dot or a hyphen, ends with a dot, or is a Windows device name. So
/// `..`, a path separator, an absolute path, a hidden name and a name a
/// program would read as an option never reach the file system.
pub fn slug(name: &str, option: &str) -> Result<String> {
    let slug = name
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-");
    let plain = !slug.is_empty()
        && !slug.starts_with(['.', '-'])
        && !slug.ends_with('.')
        && slug
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
    ensure!(
        plain,
        "{option} {name:?} cannot name a folder or a file: use letters, digits, spaces, \
         hyphens, underscores and dots, and do not start with a dot or a hyphen or end with a \
         dot"
    );
    ensure!(
        !is_device_name(&slug),
        "{option} {name:?} cannot name a folder or a file: Windows keeps that name for a device"
    );
    ensure!(
        slug.len() <= SLUG_LIMIT,
        "{option} {name:?} is too long to name a folder or a file: {} bytes, and the limit is \
         {SLUG_LIMIT}",
        slug.len()
    );
    Ok(slug)
}

#[derive(PartialEq)]
enum Seen {
    Absent,
    Folder,
    File,
}

/// What is at a path, without following a link. A link is refused.
fn seen(path: &Path) -> Result<Seen> {
    let kind = match fs::symlink_metadata(path) {
        Ok(found) => found.file_type(),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Seen::Absent),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot look at {}", path.display()))
        }
    };
    if kind.is_symlink() {
        bail!(
            "{} is a symbolic link; nothing is written through a link",
            path.display()
        );
    }
    if kind.is_dir() {
        Ok(Seen::Folder)
    } else if kind.is_file() {
        Ok(Seen::File)
    } else {
        bail!("{} is neither a folder nor a regular file", path.display())
    }
}

/// Create a file that must not exist yet, and fill it.
fn write_new(path: &Path, text: &str) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("cannot create {}", path.display()))?;
    let written = file.write_all(text.as_bytes()).and_then(|()| file.flush());
    if let Err(error) = written {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error).with_context(|| format!("cannot write {}", path.display()));
    }
    Ok(())
}

/// Write a file that exists again: whole into a new file beside it, which
/// is given the old file's permissions and then takes its name. A reader
/// sees the old text or the new, never half.
fn write_over(path: &Path, text: &str) -> Result<()> {
    let name = path
        .file_name()
        .with_context(|| format!("{} has no file name", path.display()))?
        .to_string_lossy();
    let permissions = fs::symlink_metadata(path)
        .with_context(|| format!("cannot look at {}", path.display()))?
        .permissions();
    let beside = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    write_new(&beside, text)?;
    fs::set_permissions(&beside, permissions)
        .and_then(|()| fs::rename(&beside, path))
        .map_err(|error| {
            let _ = fs::remove_file(&beside);
            anyhow::Error::new(error).context(format!("cannot replace {}", path.display()))
        })
}

/// What one call has created so far, so that a failure can take it away.
#[derive(Default)]
struct Created {
    folders: Vec<PathBuf>,
    files: Vec<PathBuf>,
}

impl Created {
    /// Remove the new files, then the new folders, innermost first. A
    /// folder that something else has put a file in meanwhile is left.
    fn undo(&self) {
        for file in &self.files {
            let _ = fs::remove_file(file);
        }
        for folder in self.folders.iter().rev() {
            let _ = fs::remove_dir(folder);
        }
    }
}

/// Save the files of one recommendation, or refuse and change nothing.
pub fn save(job: &Job) -> Result<Saved> {
    let root = job.root;
    let is_folder = fs::metadata(root)
        .map(|found| found.is_dir())
        .unwrap_or(false);
    ensure!(
        is_folder,
        "--output-dir {} is not an existing folder",
        root.display()
    );
    let directory = root.join("design-system").join(job.project);
    let mut folders = vec![root.join("design-system"), directory.clone()];
    let master = directory.join("MASTER.md");
    let page = job.page.map(|(name, text)| {
        let pages = directory.join("pages");
        folders.push(pages.clone());
        (pages.join(format!("{name}.md")), text)
    });

    // Look at everything first.
    for folder in &folders {
        ensure!(
            seen(folder)? != Seen::File,
            "{} is a file where a folder is needed",
            folder.display()
        );
    }
    let exists = |path: &Path| -> Result<bool> {
        match seen(path)? {
            Seen::Absent => Ok(false),
            Seen::File => Ok(true),
            Seen::Folder => bail!("{} is a folder where a file is needed", path.display()),
        }
    };
    // A file that its owner made read-only is not replaced: the mark is a
    // request to leave it alone, and a rename would get round it.
    let writable = |path: &Path| -> Result<()> {
        let read_only = fs::symlink_metadata(path)
            .with_context(|| format!("cannot look at {}", path.display()))?
            .permissions()
            .readonly();
        ensure!(
            !read_only,
            "{} is read-only and was not replaced; make it writable first",
            path.display()
        );
        Ok(())
    };
    let master_exists = exists(&master)?;
    let page_exists = match &page {
        Some((path, _)) => exists(path)?,
        None => false,
    };
    let blocked = match &page {
        Some((path, _)) => page_exists.then_some(path),
        None => master_exists.then_some(&master),
    };
    match (blocked, job.replace) {
        (Some(path), false) => bail!(
            "{} already exists and was not changed; read it first, then give --replace to \
             write it again",
            path.display()
        ),
        (Some(path), true) => writable(path)?,
        (None, _) => {}
    }

    // From here on a failure is an error of the file system, not a refusal:
    // what this call created is taken away again before it is reported.
    let mut created = Created::default();
    let saved = write_all(
        &folders,
        (&master, job.master, master_exists),
        page.as_ref()
            .map(|(path, text)| (path.as_path(), *text, page_exists)),
        &mut created,
    );
    match saved {
        Ok((written, kept)) => Ok(Saved {
            directory,
            written,
            kept,
        }),
        Err(error) => {
            created.undo();
            Err(error.context("nothing was saved"))
        }
    }
}

/// A file to write: its path, its text, and whether it is there already.
type Target<'a> = (&'a Path, &'a str, bool);

/// Create the folders and write the files, recording each thing created.
/// Returns the files written and the files kept.
fn write_all(
    folders: &[PathBuf],
    (master, master_text, master_exists): Target,
    page: Option<Target>,
    created: &mut Created,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    for folder in folders {
        if seen(folder)? == Seen::Absent {
            match fs::create_dir(folder) {
                Ok(()) => created.folders.push(folder.clone()),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("cannot create {}", folder.display()));
                }
            }
        }
        ensure!(
            seen(folder)? == Seen::Folder,
            "{} is not a folder",
            folder.display()
        );
    }
    let (mut written, mut kept) = (Vec::new(), Vec::new());
    let mut put = |path: &Path, text: &str, exists: bool| -> Result<()> {
        if exists {
            write_over(path, text)?;
        } else {
            write_new(path, text)?;
            created.files.push(path.to_owned());
        }
        written.push(path.to_owned());
        Ok(())
    };
    match page {
        // A page never rewrites the master file beside it.
        Some((path, text, exists)) => {
            if master_exists {
                kept.push(master.to_owned());
            } else {
                put(master, master_text, false)?;
            }
            put(path, text, exists)?;
        }
        None => put(master, master_text, master_exists)?,
    }
    Ok((written, kept))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A write that fails part-way takes back what the call created, and
    /// nothing that was there before.
    #[test]
    fn a_failed_write_leaves_nothing_new_behind() {
        let dir = tempfile::tempdir().expect("tempdir");
        let job = |project, page| Job {
            root: dir.path(),
            project,
            master: "master",
            page: Some((page, "page")),
            replace: false,
        };
        let listed = |path: &Path| {
            let mut names: Vec<String> = fs::read_dir(path)
                .expect("read dir")
                .map(|entry| {
                    entry
                        .expect("entry")
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            names.sort();
            names
        };
        // The page's folder does not exist, so its write fails after the
        // folders and the master file were made. `slug` never lets such a
        // name through; it is given here to make the write fail.
        let failed = save(&job("fresh", "absent/page")).expect_err("the page cannot be written");
        assert!(format!("{failed:#}").starts_with("nothing was saved: cannot create "));
        assert!(listed(dir.path()).is_empty(), "{:?}", listed(dir.path()));

        // What was there before stays: the folders, and an earlier project.
        save(&job("earlier", "first")).expect("saved");
        save(&job("fresh", "absent/page")).expect_err("the page cannot be written");
        assert_eq!(listed(&dir.path().join("design-system")), ["earlier"]);
        // An existing master file is kept when the page beside it fails.
        save(&job("earlier", "absent/page")).expect_err("the page cannot be written");
        assert_eq!(
            listed(&dir.path().join("design-system/earlier")),
            ["MASTER.md", "pages"]
        );
        assert_eq!(
            listed(&dir.path().join("design-system/earlier/pages")),
            ["first.md"]
        );
    }

    #[test]
    fn a_name_becomes_one_plain_file_name_or_is_refused() {
        assert_eq!(slug("Field Notes", "-p").expect("slug"), "field-notes");
        assert_eq!(
            slug("  Tide   Tables v3.1 ", "-p").expect("slug"),
            "tide-tables-v3.1"
        );
        for fine in [
            "console", "nullable", "com10", "comet", "lpt", "a-b", "v1.2",
        ] {
            assert_eq!(slug(fine, "-p").expect(fine), fine);
        }
        assert_eq!(slug("Café_Société", "-p").expect("slug"), "café_société");
        for bad in [
            "",
            "   ",
            ".",
            "..",
            ".hidden",
            "../next-door",
            "one/two",
            "one\\two",
            "/etc/passwd",
            "-rf",
            "--help",
            "trailing.",
            "dots..",
            "C:\\temp",
            "name:stream",
            "a\0b",
            "what?",
            "semi;colon",
            "~root",
            "$HOME",
        ] {
            let refused = slug(bad, "--page").expect_err(bad).to_string();
            assert!(refused.contains("cannot name a folder or a file"), "{bad}");
        }
        for device in [
            "CON",
            "nul",
            "Aux",
            "prn",
            "com1",
            "COM9",
            "lpt0",
            "com¹",
            "nul.txt",
            "con.tar.gz",
            "LPT3.md",
        ] {
            let refused = slug(device, "-p").expect_err(device).to_string();
            assert!(refused.contains("keeps that name for a device"), "{device}");
        }
        assert_eq!(slug(&"a".repeat(80), "-p").expect("slug").len(), 80);
        let long = slug(&"a".repeat(81), "-p").expect_err("long").to_string();
        assert!(long.contains("too long"), "{long}");
        // Bytes, not characters: forty two-byte letters fit, forty-one do not.
        assert!(slug(&"é".repeat(40), "-p").is_ok());
        assert!(slug(&"é".repeat(41), "-p").is_err());
    }
}
