//! Compare actual worktree bytes, including unstaged edits and new source files.
use super::*;
use rustix::fs::{openat2, readlinkat, Mode, OFlags, ResolveFlags};

#[derive(Serialize, Deserialize, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Tree {
    pub root: PathBuf,
    pub head: String,
    pub branch: String,
    pub digest: String,
    pub gitlinks: usize,
}

fn git(args: &[&str]) -> Result<Vec<u8>> {
    let result = Command::new("git")
        .args([
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    ensure!(
        (result.status.success()
            || (args.first() == Some(&"grep") && result.status.code() == Some(1)))
            && result.stdout.len() <= 16 * LIMIT,
        "Git inspection failed or output exceeds 16 MiB"
    );
    Ok(result.stdout)
}
fn line(args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(git(args)?)?
        .trim_end_matches('\n')
        .to_owned())
}

pub(super) fn current(state: &Path) -> Result<Tree> {
    let root = std::env::current_dir()?;
    ensure!(
        line(&["rev-parse", "--show-toplevel"])? == root.to_str().context("non-UTF8 checkout")?,
        "start from the checkout root"
    );
    let parent = state
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    ensure!(
        !parent.starts_with(&root),
        "keep checkpoints outside the checkout"
    );
    let head = line(&["rev-parse", "--verify", "HEAD"])?;
    let branch = line(&["rev-parse", "--abbrev-ref", "HEAD"])?;
    let index = git(&["ls-files", "--stage", "-z"])?;
    // The superproject owns the staged gitlink. The submodule checkout
    // needs a separate session with its own access and validation scope.
    let gitlinks: HashSet<_> = index
        .split(|b| *b == 0)
        .filter(|entry| entry.starts_with(b"160000 "))
        .filter_map(|entry| entry.splitn(2, |b| *b == b'\t').nth(1))
        .collect();
    let names = git(&[
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ])?;
    let mut hash = Sha256::new();
    hash.update(Sha256::digest(&index));
    hash.update(Sha256::digest(&names));
    let dir = File::open(&root)?;
    let flags = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV;
    let mut left = 1u64 << 30;
    for name in names.split(|b| *b == 0).filter(|b| !b.is_empty()) {
        if gitlinks.contains(name) {
            continue;
        }
        let fd = match openat2(
            &dir,
            name,
            OFlags::PATH | OFlags::NOFOLLOW,
            Mode::empty(),
            flags,
        ) {
            Ok(f) => File::from(f),
            Err(rustix::io::Errno::NOENT) => {
                hash.update(0u32.to_be_bytes());
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        let meta = fd.metadata()?;
        hash.update(meta.mode().to_be_bytes());
        if meta.is_symlink() {
            hash.update(Sha256::digest(readlinkat(&fd, "", Vec::new())?.as_bytes()));
        } else {
            ensure!(meta.is_file(), "unsupported checkout entry");
            let stream = File::from(openat2(
                &dir,
                name,
                OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW,
                Mode::empty(),
                flags,
            )?);
            let mut content = Sha256::new();
            let n = io::copy(&mut stream.take(left + 1), &mut content)?;
            left = left.checked_sub(n).context("checkout exceeds 1 GiB")?;
            hash.update(content.finalize());
        }
    }
    Ok(Tree {
        root,
        branch,
        head,
        gitlinks: gitlinks.len(),
        digest: format!("{:x}", hash.finalize()),
    })
}

pub(super) fn context() -> Result<Value> {
    let recent = line(&[
        "log",
        "-5",
        "--format=%h",
        "--name-only",
        "--no-renames",
        "--no-ext-diff",
    ])?;
    let changes = line(&[
        "status",
        "--porcelain=v1",
        "--untracked-files=normal",
        "--ignore-submodules=all",
    ])?;
    Ok(
        json!({"recent":recent.lines().take(80).collect::<Vec<_>>(),"changes":changes.lines().take(80).collect::<Vec<_>>(),"limited":recent.lines().count()>80||changes.lines().count()>80}),
    )
}

pub(super) fn gather(symbol: &str) -> Result<Value> {
    ensure!(
        valid(symbol) && symbol.len() <= 256,
        "supply a short literal symbol"
    );
    let names = git(&[
        "grep",
        "--no-textconv",
        "-I",
        "-l",
        "-F",
        "-z",
        "-e",
        symbol,
        "--",
    ])?;
    let found: Vec<_> = names.split(|b| *b == 0).filter(|n| !n.is_empty()).collect();
    let paths: Vec<_> = found
        .iter()
        .take(80)
        .map(|n| String::from_utf8_lossy(n))
        .collect();
    Ok(json!({"paths":paths,"total":found.len(),"limited":paths.len()!=found.len()}))
}
