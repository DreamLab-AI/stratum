//! `stratum-skills bundle`: stage the build context of the workhorse
//! workspace image from a pinned toolchain image or local Nix tools.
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
//! `--keep-gpu-packages` ignores every `prune_env`, for an image meant for a
//! node whose runner gives workspaces a GPU (`stratum-runner
//! --workspace-gpu`); the default image stays pruned.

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
use crate::closure::{closure_with, references_in};
use crate::text::escaped_line;

#[derive(Debug, Deserialize)]
struct Tools {
    #[serde(default)]
    required: Vec<String>,
    #[serde(default)]
    portable: bool,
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
    /// The Nix store: [`crate::closure::STORE`], except in tests.
    pub(crate) store: &'a Path,
    pub(crate) tools: Option<&'a Path>,
    pub(crate) toolchain_image: Option<&'a str>,
    pub(crate) out: &'a Path,
    pub(crate) binaries: &'a [PathBuf],
    pub(crate) etc: &'a [PathBuf],
    pub(crate) template: &'a Path,
    /// Stream the context as a tar on standard output instead of copying the
    /// store paths into `out` (which then holds only the small generated
    /// parts), so a context of many gigabytes never touches the disk here.
    pub(crate) tar_stdout: bool,
    /// Ignore every layer's `prune_env`: copy the Python environment whole,
    /// torch and CUDA libraries included, for a GPU node's image.
    pub(crate) keep_gpu_packages: bool,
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
    // The report starts with what `--keep-gpu-packages` changed, if anything.
    let (tools, mut report) = match (inp.tools, inp.toolchain_image) {
        (Some(path), None) => {
            let (tools, note) = read_tools(path, inp)?;
            (Some(tools), note)
        }
        (None, Some(image)) => {
            check_image(image)?;
            if inp.etc.iter().any(|p| p.ends_with("toolchain.env")) {
                bail!("toolchain.env belongs to the pinned toolchain");
            }
            if inp.keep_gpu_packages {
                bail!("--keep-gpu-packages applies to --tools only");
            }
            (None, String::new())
        }
        _ => bail!("choose either --tools or --toolchain-image"),
    };
    if inp.out.exists() {
        make_writable(inp.out)?;
        fs::remove_dir_all(inp.out).with_context(|| format!("clear {}", inp.out.display()))?;
    }
    fs::create_dir_all(inp.out.join("opt/stratum/bin"))?;
    fs::create_dir_all(inp.out.join("usr/local/bin"))?;
    fs::create_dir_all(inp.out.join("etc/stratum"))?;
    fs::create_dir_all(inp.out.join("extra"))?;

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
        if tools.is_some() {
            first_seeds.extend(references_in(bin));
        }
    }
    if let Some(tools) = &tools {
        let env = toolchain_env(inp.store, tools, &mut first_seeds)?;
        fs::write(inp.out.join("etc/stratum/toolchain.env"), env)?;
        for (i, layer) in tools.layer.iter().enumerate() {
            let seeds = if i == 0 {
                first_seeds.clone()
            } else {
                BTreeSet::new()
            };
            let dir = format!("layers/{:02}-{}", i + 1, layer.name);
            total_bytes += stage_layer(
                inp,
                &dir,
                layer,
                seeds,
                &mut assigned,
                &mut placements,
                &mut report,
            )?;
            layer_dirs.push(dir);
        }
        for name in &tools.required {
            if !inp.out.join("opt/stratum/bin").join(name).is_file() {
                bail!(
                    "missing required tool {} from the Nix store",
                    escaped_line(name)
                );
            }
        }
        stage_extras(inp, tools, &placements, &mut report)?;
    } else if let Some(image) = inp.toolchain_image {
        let _ = writeln!(report, "toolchain image: {image}");
    }
    for f in inp.etc {
        let name = f.file_name().context("etc file name")?;
        fs::copy(f, inp.out.join("etc/stratum").join(name))
            .with_context(|| format!("copy {}", f.display()))?;
    }
    write_dockerfile(inp, &layer_dirs)?;
    let _ = writeln!(
        report,
        "total: {} MiB in {} layers",
        total_bytes >> 20,
        layer_dirs.len()
    );
    fs::write(inp.out.join("bundle-report.txt"), &report)?;
    if inp.tar_stdout {
        stream_tar(inp.store, inp.out, &placements, std::io::stdout().lock())?;
    } else {
        for (dir, entry) in &placements {
            copy_tree(
                &inp.store.join(entry),
                &inp.out.join(dir).join("nix/store").join(entry),
            )?;
        }
    }
    Ok(report)
}

/// Writes the context as one tar: the small generated parts from `small`,
/// then every placed store path under its layer, symlinks kept as links and
/// modes as they are.
fn stream_tar(
    store: &Path,
    small: &Path,
    placements: &[Placement],
    out: impl std::io::Write,
) -> Result<()> {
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
        let src = store.join(entry);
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

/// Reads and checks the tools file; with `--keep-gpu-packages`, clears every
/// `prune_env` ([`keep_gpu_packages`]). Returns the tools and the report
/// lines that change wrote.
fn read_tools(path: &Path, inp: &Inputs<'_>) -> Result<(Tools, String)> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let mut tools: Tools =
        toml::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
    if tools.portable && !tools.extra.files.is_empty() {
        bail!("portable toolchains cannot depend on host files outside the store");
    }
    let mut note = String::new();
    if inp.keep_gpu_packages {
        keep_gpu_packages(&mut tools, &mut note);
    }
    Ok((tools, note))
}

/// Clears every layer's `prune_env` (`--keep-gpu-packages`) and says so in
/// the report, one line per layer it changed.
fn keep_gpu_packages(tools: &mut Tools, report: &mut String) {
    for layer in &mut tools.layer {
        if !layer.prune_env.is_empty() {
            layer.prune_env.clear();
            let _ = writeln!(
                report,
                "layer {}: prune_env ignored (--keep-gpu-packages): torch and CUDA packages kept",
                escaped_line(&layer.name)
            );
        }
    }
}

/// Resolves one layer's tools, links them, and copies the store paths of
/// their closure that no lower layer took. Returns the bytes copied.
fn stage_layer(
    inp: &Inputs<'_>,
    dir: &str,
    layer: &Layer,
    mut seeds: BTreeSet<String>,
    assigned: &mut BTreeSet<String>,
    placements: &mut Vec<Placement>,
    report: &mut String,
) -> Result<u64> {
    let (store, out) = (inp.store, inp.out);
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
                .with_context(|| escaped_line(&format!("resolve {spec}: {}", beside.display())))?;
        }
        if !real.starts_with(store) {
            missing.push(format!("{tool} (not a store path: {})", real.display()));
            continue;
        }
        let link = out.join("opt/stratum/bin").join(tool);
        if link.symlink_metadata().is_err() {
            symlink(&real, &link)?;
        }
        let entry = store_entry_name(store, &real)?;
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
        let dropped = copy_pruned_env(&store.join(env_name), &staged, &layer.prune_env)?;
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
            escaped_line(&layer.name)
        );
    }
    let sizes = closure_with(store, &roots, &seeds)?;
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
                escaped_line(&layer.name)
            );
        }
        placements.push((rel_dir.to_owned(), entry.clone()));
        bytes += size;
        count += 1;
    }
    let not_found = if missing.is_empty() {
        String::new()
    } else {
        format!("; not found: {}", escaped_line(&missing.join(", ")))
    };
    let _ = writeln!(
        report,
        "layer {}: {count} store paths, {} MiB{not_found}",
        dir.file_name()
            .map(|n| escaped_line(&n.to_string_lossy()))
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
            let _ = writeln!(
                report,
                "extra file missing: {}",
                escaped_line(&f.to_string_lossy())
            );
        }
    }
    let mut scanned: Vec<PathBuf> = placements
        .iter()
        .map(|(_, entry)| inp.store.join(entry))
        .collect();
    scanned.push(inp.out.join("layers"));
    let outside = outside_references(&scanned)?;
    let unhandled: Vec<&str> = outside
        .iter()
        .filter(|p| !tools.extra.files.iter().any(|f| f.to_string_lossy() == **p))
        .map(String::as_str)
        .collect();
    if tools.portable && !unhandled.is_empty() {
        bail!(
            "portable toolchain references legacy paths: {}",
            unhandled.join(", ")
        );
    }
    if !unhandled.is_empty() {
        let _ = writeln!(
            report,
            "references to /opt/agentbox outside the store, not copied: {}",
            unhandled.join(", ")
        );
    }
    Ok(())
}

/// The attach script sources these assignments. In portable builds every
/// value must be a real store path, including development headers that no
/// executable necessarily references.
fn toolchain_env(store: &Path, tools: &Tools, seeds: &mut BTreeSet<String>) -> Result<String> {
    let mut text = String::from("# Toolchain environment (stratum-skills bundle).\n");
    for var in &tools.env.pass {
        if !valid_name(var) {
            bail!("invalid toolchain variable {var:?}");
        }
        if let Ok(v) = std::env::var(var) {
            if tools.portable {
                let path = Path::new(&v);
                let entry = store_entry_name(store, path)
                    .with_context(|| format!("{var} must name a Nix store path"))?;
                if !path.exists()
                    || path
                        .components()
                        .any(|c| c == std::path::Component::ParentDir)
                {
                    bail!("invalid store path for {var}");
                }
                let (hash, _) = entry.split_once('-').context("invalid store entry")?;
                seeds.insert(hash.to_owned());
            }
            let _ = writeln!(text, "{var}='{}'", v.replace('\'', "'\\''"));
        }
    }
    Ok(text)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// Permit a qualified repository and digest only. The reference is inserted
/// directly into Dockerfile COPY instructions, never expanded as an ARG.
fn check_image(image: &str) -> Result<()> {
    let pattern = regex::Regex::new(
        r"\A[a-z0-9]+(?:[.-][a-z0-9]+)*(?::[0-9]+)?(?:/[a-z0-9]+(?:[._-][a-z0-9]+)*)+@sha256:[0-9a-f]{64}\z",
    )?;
    if !pattern.is_match(image) {
        bail!("expected registry/repository@sha256:<64 lowercase hex digits>");
    }
    Ok(())
}

/// The template with one `COPY` per layer in place of its `# @LAYERS@` line.
fn write_dockerfile(inp: &Inputs<'_>, layer_dirs: &[String]) -> Result<()> {
    let template = fs::read_to_string(inp.template)
        .with_context(|| format!("read {}", inp.template.display()))?;
    if template
        .lines()
        .filter(|line| *line == "# @LAYERS@")
        .count()
        != 1
        || !template.contains("# @LAYERS@\n")
    {
        bail!("{} has no `# @LAYERS@` marker", inp.template.display());
    }
    let mut copies = String::new();
    if let Some(image) = inp.toolchain_image {
        for path in [
            "/nix/store/",
            "/opt/stratum/bin/",
            "/etc/stratum/toolchain.env",
        ] {
            let _ = writeln!(copies, "COPY --from={image} {path} {path}");
        }
    }
    for d in layer_dirs {
        let _ = writeln!(copies, "COPY {d}/ /");
    }
    fs::write(
        inp.out.join("Dockerfile"),
        template.replace("# @LAYERS@\n", &copies),
    )?;
    Ok(())
}

fn store_entry_name(store: &Path, path: &Path) -> Result<String> {
    let rest = path.strip_prefix(store).context("outside the store")?;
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
    let mut buffer = vec![0; 32768];
    for item in dirs
        .iter()
        .flat_map(|d| WalkDir::new(d).follow_links(false))
    {
        let item = item?;
        if item.file_type().is_symlink() {
            let target = fs::read_link(item.path())?;
            for m in RE.find_iter(target.as_os_str().as_encoded_bytes()) {
                out.insert(String::from_utf8_lossy(m.as_bytes()).into_owned());
            }
        } else if item.file_type().is_file() {
            let mut file = fs::File::open(item.path())
                .with_context(|| format!("scan {}", item.path().display()))?;
            scan_legacy(&mut file, &RE, &mut out, &mut buffer)?;
        }
    }
    Ok(out)
}

/// Keep one maximum Linux path across reads, including when a reference
/// straddles a boundary in a large executable.
fn scan_legacy(
    reader: &mut impl std::io::Read,
    re: &regex::bytes::Regex,
    paths: &mut BTreeSet<String>,
    buf: &mut [u8],
) -> Result<()> {
    const OVERLAP: usize = 4096;
    let mut carry = 0;
    loop {
        let count = reader.read(&mut buf[carry..])?;
        let end = carry + count;
        let keep = if count == 0 { 0 } else { end.min(OVERLAP) };
        for m in re.find_iter(&buf[..end]) {
            if m.start() < end - keep {
                paths.insert(String::from_utf8_lossy(m.as_bytes()).into_owned());
            }
        }
        if count == 0 {
            return Ok(());
        }
        buf.copy_within(end - keep..end, 0);
        carry = keep;
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_gpu_packages_clears_every_prune_list_and_reports_it() {
        let mut tools: Tools = toml::from_str(
            r#"
[[layer]]
name = "rust"
tools = ["cargo"]

[[layer]]
name = "python"
tools = ["python3"]
prune_env = ["torch", "nvidia"]
"#,
        )
        .expect("parses");
        let mut report = String::new();
        keep_gpu_packages(&mut tools, &mut report);
        assert!(tools.layer.iter().all(|l| l.prune_env.is_empty()));
        assert_eq!(
            report,
            "layer python: prune_env ignored (--keep-gpu-packages): torch and CUDA packages kept\n"
        );
    }

    #[test]
    fn the_shipped_tools_files_prune_by_default() {
        for file in ["tools.toml", "tools-compat.toml"] {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../deploy/workhorse")
                .join(file);
            let text = fs::read_to_string(&path).expect("read");
            let tools: Tools = toml::from_str(&text).expect("parses");
            let python = tools
                .layer
                .iter()
                .find(|l| l.name == "python")
                .expect("python layer");
            for package in ["torch", "triton", "nvidia", "cuda"] {
                assert!(
                    python.prune_env.iter().any(|p| p == package),
                    "{file} prunes {package}"
                );
            }
        }
    }

    /// Every line of the report, and every error, that names something of the
    /// tools file. The store is made up, so it runs without Nix.
    #[test]
    fn the_messages_show_the_names_of_the_tools_file_escaped() {
        use std::os::unix::fs::PermissionsExt;
        const HOSTILE: &str = r"\u001b[31mx\u009b31m\nFORGED";
        const SHOWN: &str = r"\u{1b}[31mx\u{9b}31m\nFORGED";
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = fs::canonicalize(tmp.path()).expect("canonical");
        let store = root.join("store");
        // An absolute path in `tools` is found without a change to PATH.
        let tool = |entry: &str| {
            let bin = store.join(entry).join("bin");
            fs::create_dir_all(&bin).expect("mkdir");
            let file = bin.join("tool");
            fs::write(&file, "#!/bin/sh\n").expect("write");
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).expect("chmod");
            file.display().to_string()
        };
        let env = tool("0123456789abcdfghijklmnpqrsvwxyz-python-env");
        let torch = tool("1123456789abcdfghijklmnpqrsvwxyz-torch-2");
        let template = root.join("Dockerfile.in");
        fs::write(&template, "# @LAYERS@\n").expect("write");
        let layer = |tools: &str, prune: &str| {
            format!("[[layer]]\nname = \"l{HOSTILE}\"\ntools = [{tools}]\nprune_env = [{prune}]\n")
        };
        for (gpu, tools, shown) in [
            (false, layer("", ""), format!("layer 01-l{SHOWN}: 0 store")),
            (
                true,
                layer("", r#""torch""#),
                format!("layer l{SHOWN}: prune_env ignored"),
            ),
            (
                false,
                layer(&format!("\"{env}\""), r#""torch""#),
                format!("layer l{SHOWN}: pruned 0123456789abcdfghijklmnpqrsvwxyz-python-env"),
            ),
            (
                false,
                layer(&format!("\"{torch}\""), r#""torch""#),
                format!("layer l{SHOWN}: WARNING 1123456789abcdfghijklmnpqrsvwxyz-torch-2"),
            ),
            (
                false,
                layer(&format!("\"no{HOSTILE}\""), ""),
                format!("not found: no{SHOWN}"),
            ),
            (
                false,
                layer(&format!("\"{torch}=no{HOSTILE}\""), ""),
                format!("resolve {torch}=no{SHOWN}: "),
            ),
            (
                false,
                format!("required = [\"no{HOSTILE}\"]\nlayer = []\n"),
                format!("missing required tool no{SHOWN} from"),
            ),
            (
                false,
                format!("{}[extra]\nfiles = [\"/no{HOSTILE}\"]\n", layer("", "")),
                format!("extra file missing: /no{SHOWN}"),
            ),
        ] {
            let file = root.join("tools.toml");
            fs::write(&file, tools).expect("write");
            let said = bundle(&Inputs {
                store: &store,
                tools: Some(&file),
                toolchain_image: None,
                out: &root.join("out"),
                binaries: &[],
                etc: &[],
                template: &template,
                tar_stdout: false,
                keep_gpu_packages: gpu,
            })
            .unwrap_or_else(|e| format!("{e:#}"));
            assert!(said.contains(&shown), "{shown}: {said:?}");
            assert!(
                !said.contains(|c: char| c.is_control() && c != '\n') && !said.contains("\nFORGED"),
                "{shown}: {said:?}"
            );
        }
    }

    #[test]
    fn legacy_scan_covers_symlinks_large_files_and_read_boundaries() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut bytes = vec![0u8; 32768 - 4];
        bytes.extend(b"/opt/agentbox/nested/file\0");
        bytes.resize(5 << 20, 0);
        bytes.extend(b"/opt/agentbox/at-end");
        fs::write(dir.path().join("large"), bytes).expect("fixture");
        symlink("/opt/agentbox/bin/tool", dir.path().join("link")).expect("link");
        assert_eq!(
            outside_references(&[dir.path().to_owned()]).expect("scan"),
            BTreeSet::from([
                "/opt/agentbox/at-end".to_owned(),
                "/opt/agentbox/bin/tool".to_owned(),
                "/opt/agentbox/nested/file".to_owned(),
            ])
        );
    }
}
