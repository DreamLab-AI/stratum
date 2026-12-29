//! Compile in a clean source tree and publish only a verified result.
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use stratum_safe_io::outln;
use walkdir::WalkDir;

fn run(dir: &Path, tool: &str, args: &[&str]) -> Result<String> {
    let result = Command::new(tool)
        .args(args)
        .current_dir(dir)
        .env("LC_ALL", "C")
        .env("openout_any", "p")
        .env("openin_any", "p")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("start {tool}"))?;
    let stdout = String::from_utf8_lossy(&result.stdout);
    if !result.status.success() {
        let details = format!("{stdout}\n{}", String::from_utf8_lossy(&result.stderr));
        let lines = details.lines().collect::<Vec<_>>();
        bail!(
            "{tool} failed ({})\n{}",
            result.status,
            lines[lines.len().saturating_sub(32)..].join("\n")
        );
    }
    Ok(stdout.into_owned())
}

pub fn preflight() -> Result<()> {
    run(Path::new("."), "latexmk", &["-norc", "-v"])?;
    outln!("latexmk available")?;
    for (name, arg) in [
        ("pdflatex", "--version"),
        ("pdfinfo", "-v"),
        ("pdftotext", "-v"),
        ("pdftoppm", "-v"),
    ] {
        run(Path::new("."), name, &[arg])?;
        outln!("{name} available")?;
    }
    Ok(())
}

fn stage(source: &Path, dir: &Path) -> Result<BTreeSet<PathBuf>> {
    let mut figures = BTreeSet::new();
    for entry in WalkDir::new(source)
        .follow_root_links(false)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.'))
    {
        let entry = entry?;
        let path = entry.path();
        let relative = path.strip_prefix(source)?;
        ensure!(
            !entry.file_type().is_symlink(),
            "refusing linked input {}",
            relative.display()
        );
        if entry.file_type().is_dir() {
            fs::create_dir_all(dir.join(relative))?;
            continue;
        }
        ensure!(
            entry.file_type().is_file(),
            "expected regular input {}",
            path.display()
        );
        let extension = path
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let image = matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "pdf");
        let asset = relative.starts_with("figures") || relative.starts_with("diagrams");
        if asset && (image || matches!(extension.as_str(), "tex" | "tikz")) {
            figures.insert(relative.to_owned());
        }
        // A prior PDF beside main.tex, generated .bbl, rc file or .aux must
        // never satisfy a missing dependency in a new run.
        if (image && asset)
            || matches!(
                extension.as_str(),
                "tex"
                    | "sty"
                    | "cls"
                    | "bib"
                    | "bst"
                    | "bbx"
                    | "cbx"
                    | "lbx"
                    | "tikz"
                    | "csv"
                    | "dat"
                    | "txt"
                    | "def"
                    | "clo"
            )
        {
            io::copy(
                &mut stratum_safe_io::open(path)?,
                &mut fs::File::create(dir.join(relative))?,
            )?;
        }
    }
    ensure!(dir.join("main.tex").is_file(), "project needs main.tex");
    Ok(figures)
}

fn audit(dir: &Path, figures: &BTreeSet<PathBuf>) -> Result<()> {
    let log = fs::read_to_string(dir.join("main.log"))?;
    let lower = log.to_ascii_lowercase();
    for problem in [
        "undefined references",
        "undefined citations",
        "multiply defined",
        "multiply-defined",
        "please (re)run biber",
        "please rerun latex",
        "missing character:",
        "overfull \\hbox",
        "overfull \\vbox",
    ] {
        ensure!(
            !lower.contains(problem),
            "unresolved typesetting issue in main.log: {problem}"
        );
    }
    let mut unused = figures.clone();
    for line in fs::read_to_string(dir.join("main.fls"))?.lines() {
        if let Some(file) = line.strip_prefix("INPUT ") {
            let path = Path::new(file);
            let relative = path.strip_prefix(dir).unwrap_or(path);
            unused.remove(relative.strip_prefix(".").unwrap_or(relative));
        }
    }
    ensure!(unused.is_empty(), "unused report assets: {unused:?}");
    for (source, output) in [
        ("bcf", "bbl"),
        ("idx", "ind"),
        ("glo", "gls"),
        ("acn", "acr"),
    ] {
        if dir
            .join(format!("main.{source}"))
            .metadata()
            .is_ok_and(|m| m.len() > 0)
        {
            ensure!(
                dir.join(format!("main.{output}"))
                    .metadata()
                    .is_ok_and(|m| m.len() > 0),
                "missing or empty main.{output}"
            );
        }
    }
    Ok(())
}

pub fn build(source: &Path, pdf: &Path, xelatex: bool) -> Result<()> {
    ensure!(
        pdf.extension().is_some_and(|x| x == "pdf"),
        "destination must end in .pdf"
    );
    ensure!(!pdf.try_exists()?, "choose a new PDF filename");
    let parent = pdf
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let scratch = tempfile::tempdir()?;
    let dir = scratch.path().canonicalize()?;
    let source = source.canonicalize()?;
    ensure!(
        source.is_dir() && !dir.starts_with(&source),
        "use a dedicated report directory outside the build scratch space"
    );
    let figures = stage(&source, &dir)?;
    let (mode, engine) = if xelatex {
        ("-pdfxe", "-xelatex=xelatex -no-shell-escape %O %S")
    } else {
        ("-pdf", "-pdflatex=pdflatex -no-shell-escape %O %S")
    };
    let compile = || {
        run(
            &dir,
            "latexmk",
            &[
                "-norc",
                mode,
                "-recorder",
                "-Werror",
                "-interaction=nonstopmode",
                "-halt-on-error",
                engine,
                "main.tex",
            ],
        )
    };
    compile()?;
    if ["glo", "acn"].iter().any(|ext| {
        dir.join(format!("main.{ext}"))
            .metadata()
            .is_ok_and(|m| m.len() > 0)
    }) {
        run(&dir, "makeglossaries", &["main"])?;
        compile()?;
    }
    audit(&dir, &figures)?;
    let info = run(&dir, "pdfinfo", &["main.pdf"])?;
    let pages: usize = info
        .lines()
        .find_map(|line| line.strip_prefix("Pages:"))
        .context("pdfinfo did not report page count")?
        .trim()
        .parse()?;
    ensure!(pages > 0, "empty PDF");
    let text = run(&dir, "pdftotext", &["main.pdf", "-"])?;
    ensure!(
        text.chars().any(char::is_alphanumeric),
        "PDF has no readable text"
    );
    // Exercise the renderer on every page, including pages containing
    // figures only. Never accept previews left by the source project.
    let previews = tempfile::tempdir_in(&dir)?;
    let prefix = previews.path().join("page");
    run(
        &dir,
        "pdftoppm",
        &[
            "-scale-to",
            "256",
            "-png",
            "main.pdf",
            prefix.to_str().context("invalid preview path")?,
        ],
    )?;
    let mut count = 0;
    for entry in fs::read_dir(previews.path())? {
        let path = entry?.path();
        ensure!(
            fs::read(path)?.starts_with(b"\x89PNG\r\n\x1a\n"),
            "invalid page preview"
        );
        count += 1;
    }
    ensure!(count == pages, "rendered {count} of {pages} pages");
    let mut result = tempfile::NamedTempFile::new_in(parent)?;
    io::copy(
        &mut fs::File::open(dir.join("main.pdf"))?,
        result.as_file_mut(),
    )?;
    result.persist_noclobber(pdf)?;
    outln!(
        "{} pages, {} verified assets, {}",
        pages,
        figures.len(),
        pdf.display()
    )?;
    Ok(())
}
