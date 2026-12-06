//! `stratum-skills bundle`: stage the build context of the workhorse
//! workspace image from the tools on this host's PATH (Nix store paths).
//!
//! For each layer of `tools.toml`, bottom to top, every tool is resolved to
//! its store path and the runtime closure is computed; a store path is copied
//! into the first layer that needs it. The context then holds:
//!
//! ```text
//! layers/<n>-<name>/nix/store/<entry>/   one directory per image layer
//! opt/stratum/bin/<tool> -> /nix/store/...   the PATH the image exposes
//! usr/local/bin/<binary>                 Stratum's own binaries
//! etc/stratum/{toolchain.env,mcp.json,tmux.conf}
//! extra/<absolute path>                  files outside the store that wrappers read
//! Dockerfile                             one COPY per layer, harnesses last
//! bundle-report.txt                      what was found, skipped and how big
//! ```
//!
//! A Python environment named in `prune_env` is copied without the packages
//! that match (torch and the CUDA libraries), so they leave the closure too.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use walkdir::WalkDir;

use crate::check::which;
use crate::closure::{closure_with, references_in, STORE};

#[derive(Debug, Deserialize)]
struct Tools {
    layer: Vec<Layer>,
    #[serde(default)]
    extra: Extra,
    #[serde(default)]
    env: EnvPass,
}

#[derive(Debug, Deserialize)]
struct Layer {
    name: String,
    tools: Vec<String>,
    #[serde(default)]
    prune_env: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
struct Extra {
    #[serde(default)]
    files: Vec<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
struct EnvPass {
    #[serde(default)]
    pass: Vec<String>,
}

/// Inputs to one bundle run.
#[derive(Debug)]
pub(crate) struct Inputs<'a> {
    pub(crate) tools: &'a Path,
    pub(crate) out: &'a Path,
    pub(crate) binaries: &'a [PathBuf],
    pub(crate) etc: &'a [PathBuf],
    pub(crate) template: &'a Path,
    /// Stream the context as a tar on standard output instead of copying the
    /// store paths into `out` (which then holds only the small generated
    /// parts), so a context of many gigabytes never touches the disk here.
    pub(crate) tar_stdout: bool,
}

/// A store path to place in a layer of the context.
type Placement = (String, String);

/// Stages the build context.
///
/// # Errors
///
/// When the tools file cannot be read, a tool resolves outside the store, or
/// the context cannot be written.
pub(crate) fn bundle(inp: &Inputs<'_>) -> Result<String> {
    let text =
        fs::read_to_string(inp.tools).with_context(|| format!("read {}", inp.tools.display()))?;
    let tools: Tools =
        toml::from_str(&text).with_context(|| format!("parse {}", inp.tools.display()))?;
    if inp.out.exists() {
        make_writable(inp.out)?;
        fs::remove_dir_all(inp.out).with_context(|| format!("clear {}", inp.out.display()))?;
    }
    fs::create_dir_all(inp.out.join("opt/stratum/bin"))?;
    fs::create_dir_all(inp.out.join("usr/local/bin"))?;
    fs::create_dir_all(inp.out.join("etc/stratum"))?;
    fs::create_dir_all(inp.out.join("extra"))?;

    let mut report = String::new();
    let mut assigned: BTreeSet<String> = BTreeSet::new();
    let mut layer_dirs = Vec::new();
    let mut placements: Vec<Placement> = Vec::new();
    let mut total_bytes = 0u64;

    // Stratum's own binaries go in the bottom layer, with what they link.
    let mut first_seeds = BTreeSet::new();
    for bin in inp.binaries {
        let name = bin.file_name().context("binary name")?;
        fs::copy(bin, inp.out.join("usr/local/bin").join(name))
            .with_context(|| format!("copy {}", bin.display()))?;
        first_seeds.extend(references_in(bin));
    }
    for (i, layer) in tools.layer.iter().enumerate() {
        let seeds = if i == 0 {
            first_seeds.clone()
        } else {
            BTreeSet::new()
        };
        let dir = format!("layers/{:02}-{}", i + 1, layer.name);
        total_bytes += stage_layer(
            inp.out,
            &dir,
            layer,
            seeds,
            &mut assigned,
            &mut placements,
            &mut report,
        )?;
        layer_dirs.push(dir);
    }
    stage_extras(inp, &tools, &placements, &mut report)?;
    write_dockerfile(inp, &layer_dirs)?;
    let _ = writeln!(
        report,
        "total: {} MiB in {} layers",
        total_bytes >> 20,
        layer_dirs.len()
    );
    fs::write(inp.out.join("bundle-report.txt"), &report)?;
    if inp.tar_stdout {
        stream_tar(inp.out, &placements, std::io::stdout().lock())?;
    } else {
        for (dir, entry) in &placements {
            copy_tree(
                &Path::new(STORE).join(entry),
                &inp.out.join(dir).join("nix/store").join(entry),
            )?;
        }
    }
    Ok(report)
}

/// Writes the context as one tar: the small generated parts from `small`,
/// then every placed store path under its layer, symlinks kept as links and
/// modes as they are.
fn stream_tar(small: &Path, placements: &[Placement], out: impl std::io::Write) -> Result<()> {
    let mut b = tar::Builder::new(out);
    b.follow_symlinks(false);
    b.mode(tar::HeaderMode::Complete);
    let mut tops: Vec<_> = fs::read_dir(small)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    tops.sort();
    for path in tops {
        let name = path.file_name().context("name")?.to_owned();
        append(&mut b, Path::new(&name), &path)?;
    }
    for (dir, entry) in placements {
        let src = Path::new(STORE).join(entry);
        append(&mut b, &Path::new(dir).join("nix/store").join(entry), &src)?;
    }
    b.finish().context("finish the tar")?;
    Ok(())
}

fn append<W: std::io::Write>(b: &mut tar::Builder<W>, name: &Path, src: &Path) -> Result<()> {
    let meta = src
        .symlink_metadata()
        .with_context(|| format!("stat {}", src.display()))?;
    if meta.is_dir() {
        b.append_dir_all(name, src)
    } else {
        b.append_path_with_name(src, name)
    }
    .with_context(|| format!("add {} to the tar", src.display()))
}

/// Resolves one layer's tools, links them, and copies the store paths of
/// their closure that no lower layer took. Returns the bytes copied.
fn stage_layer(
    out: &Path,
    dir: &str,
    layer: &Layer,
    mut seeds: BTreeSet<String>,
    assigned: &mut BTreeSet<String>,
    placements: &mut Vec<Placement>,
    report: &mut String,
) -> Result<u64> {
    let mut roots = Vec::new();
    let mut pruned_env: Option<String> = None;
    let mut missing = Vec::new();
    for spec in &layer.tools {
        // `name=sibling` links NAME to the file SIBLING beside the resolved
        // command instead of the command itself: the way past a host-specific
        // wrapper (ffmpeg's GPU wrapper puts the host's /usr/lib on
        // LD_LIBRARY_PATH, which in the image is Debian's glibc).
        let (tool, sibling) = match spec.split_once('=') {
            Some((t, s)) => (t, Some(s)),
            None => (spec.as_str(), None),
        };
        let Some(on_path) = which(tool) else {
            missing.push(tool.to_owned());
            continue;
        };
        let mut real =
            fs::canonicalize(&on_path).with_context(|| format!("resolve {}", on_path.display()))?;
        if let Some(sibling) = sibling {
            let beside = real
                .parent()
                .with_context(|| format!("{} has no directory", real.display()))?
                .join(sibling);
            real = fs::canonicalize(&beside)
                .with_context(|| format!("resolve {spec}: {}", beside.display()))?;
        }
        if !real.starts_with(STORE) {
            missing.push(format!("{tool} (not a store path: {})", real.display()));
            continue;
        }
        let link = out.join("opt/stratum/bin").join(tool);
        if link.symlink_metadata().is_err() {
            symlink(&real, &link)?;
        }
        let entry = store_entry_name(&real)?;
        if !layer.prune_env.is_empty() && entry.ends_with("-env") {
            pruned_env = Some(entry);
        } else {
            roots.push(real);
        }
    }
    let rel_dir = dir;
    let dir = out.join(dir);
    fs::create_dir_all(dir.join("nix/store"))?;
    if let Some(env_name) = &pruned_env {
        let staged = dir.join("nix/store").join(env_name);
        let dropped = copy_pruned_env(&Path::new(STORE).join(env_name), &staged, &layer.prune_env)?;
        // The pruned copy names itself (its wrappers point into the env);
        // following that would walk the original, unpruned env again.
        let own_hash = env_name.split_once('-').map_or("", |(h, _)| h).to_owned();
        seeds.extend(
            references_in(&staged)
                .into_iter()
                .filter(|h| *h != own_hash),
        );
        assigned.insert(env_name.clone());
        let _ = writeln!(
            report,
            "layer {}: pruned {env_name}: dropped {dropped} entries",
            layer.name
        );
    }
    let sizes = closure_with(&roots, &seeds)?;
    let mut bytes = 0u64;
    let mut count = 0usize;
    for (entry, size) in &sizes {
        if !assigned.insert(entry.clone()) {
            continue;
        }
        let pruned_hit = layer.prune_env.iter().any(|p| {
            entry
                .split_once('-')
                .is_some_and(|(_, n)| n.contains(p.as_str()))
        });
        if pruned_hit {
            let _ = writeln!(
                report,
                "layer {}: WARNING {entry} matches a prune pattern but is still referenced",
                layer.name
            );
        }
        placements.push((rel_dir.to_owned(), entry.clone()));
        bytes += size;
        count += 1;
    }
    let not_found = if missing.is_empty() {
        String::new()
    } else {
        format!("; not found: {}", missing.join(", "))
    };
    let _ = writeln!(
        report,
        "layer {}: {count} store paths, {} MiB{not_found}",
        dir.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        bytes >> 20,
    );
    Ok(bytes)
}

/// Files outside the store that wrappers read, the toolchain environment,
/// and the `/etc/stratum` files.
fn stage_extras(
    inp: &Inputs<'_>,
    tools: &Tools,
    placements: &[Placement],
    report: &mut String,
) -> Result<()> {
    for f in &tools.extra.files {
        if f.is_file() {
            let dest = inp.out.join("extra").join(f.strip_prefix("/").unwrap_or(f));
            fs::create_dir_all(dest.parent().context("parent")?)?;
            fs::copy(f, &dest)?;
        } else {
            let _ = writeln!(report, "extra file missing: {}", f.display());
        }
    }
    let mut scanned: Vec<PathBuf> = placements
        .iter()
        .map(|(_, entry)| Path::new(STORE).join(entry))
        .collect();
    scanned.push(inp.out.join("layers"));
    let outside = outside_references(&scanned)?;
    let unhandled: Vec<&str> = outside
        .iter()
        .filter(|p| !tools.extra.files.iter().any(|f| f.to_string_lossy() == **p))
        .map(String::as_str)
        .collect();
    if !unhandled.is_empty() {
        let _ = writeln!(
            report,
            "references to /opt/agentbox outside the store, not copied: {}",
            unhandled.join(", ")
        );
    }
    let mut env_text =
        String::from("# The bundling host's toolchain environment (stratum-skills bundle).\n");
    for var in &tools.env.pass {
        if let Ok(v) = std::env::var(var) {
            let _ = writeln!(env_text, "{var}={v}");
        }
    }
    fs::write(inp.out.join("etc/stratum/toolchain.env"), env_text)?;
    for f in inp.etc {
        let name = f.file_name().context("etc file name")?;
        fs::copy(f, inp.out.join("etc/stratum").join(name))
            .with_context(|| format!("copy {}", f.display()))?;
    }
    Ok(())
}

/// The template with one `COPY` per layer in place of its `# @LAYERS@` line.
fn write_dockerfile(inp: &Inputs<'_>, layer_dirs: &[String]) -> Result<()> {
    let template = fs::read_to_string(inp.template)
        .with_context(|| format!("read {}", inp.template.display()))?;
    if !template.contains("# @LAYERS@") {
        bail!("{} has no `# @LAYERS@` marker", inp.template.display());
    }
    let mut copies = String::new();
    for d in layer_dirs {
        let _ = writeln!(copies, "COPY {d}/ /");
    }
    fs::write(
        inp.out.join("Dockerfile"),
        template.replace("# @LAYERS@\n", &copies),
    )?;
    Ok(())
}

fn store_entry_name(path: &Path) -> Result<String> {
    let rest = path.strip_prefix(STORE).context("outside the store")?;
    Ok(rest
        .components()
        .next()
        .context("store root")?
        .as_os_str()
        .to_string_lossy()
        .into_owned())
}

/// Copies a symlink-tree environment, leaving out every link whose target is
/// a store path matching a pattern, and every file that refers to one.
/// Returns how many entries were left out.
fn copy_pruned_env(src: &Path, dst: &Path, patterns: &[String]) -> Result<usize> {
    let matches = |s: &str| -> bool {
        s.split("/nix/store/").skip(1).any(|rest| {
            let entry = rest.split('/').next().unwrap_or("");
            entry
                .split_once('-')
                .is_some_and(|(_, name)| patterns.iter().any(|p| name.contains(p.as_str())))
        })
    };
    let mut dropped = 0;
    for item in WalkDir::new(src).follow_links(false) {
        let item = item?;
        let rel = item.path().strip_prefix(src).unwrap_or(item.path());
        let target = dst.join(rel);
        let ft = item.file_type();
        if ft.is_dir() {
            fs::create_dir_all(&target)?;
        } else if ft.is_symlink() {
            let link = fs::read_link(item.path())?;
            if matches(&link.to_string_lossy()) {
                dropped += 1;
                continue;
            }
            symlink(&link, &target)?;
        } else if ft.is_file() {
            let bytes = fs::read(item.path())?;
            if matches(&String::from_utf8_lossy(&bytes)) {
                dropped += 1;
                continue;
            }
            fs::write(&target, &bytes)?;
            let mode = item.metadata()?.permissions();
            fs::set_permissions(&target, mode)?;
        }
    }
    Ok(dropped)
}

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    let status = Command::new("cp")
        .arg("-a")
        .arg(src)
        .arg(dst)
        .status()
        .context("run cp")?;
    if !status.success() {
        bail!("cp -a {} failed", src.display());
    }
    Ok(())
}

/// `/opt/agentbox/...` paths named inside the given trees.
fn outside_references(dirs: &[PathBuf]) -> Result<BTreeSet<String>> {
    static RE: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(|| {
        regex::bytes::Regex::new(r"/opt/agentbox/[A-Za-z0-9._/-]+").expect("regex")
    });
    let mut out = BTreeSet::new();
    for item in dirs
        .iter()
        .flat_map(|d| WalkDir::new(d).follow_links(false))
    {
        let item = item?;
        if !item.file_type().is_file() || item.metadata().map_or(0, |m| m.len()) > 4 << 20 {
            continue;
        }
        if let Ok(bytes) = fs::read(item.path()) {
            for m in RE.find_iter(&bytes) {
                out.insert(String::from_utf8_lossy(m.as_bytes()).into_owned());
            }
        }
    }
    Ok(out)
}

fn make_writable(dir: &Path) -> Result<()> {
    let status = Command::new("chmod")
        .args(["-R", "u+w"])
        .arg(dir)
        .status()?;
    if !status.success() {
        bail!("chmod -R u+w {} failed", dir.display());
    }
    Ok(())
}
