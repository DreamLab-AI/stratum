//! CLI acceptance tests. The PDF tests use the real workhorse commands.
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stratum-reports"))
        .current_dir(dir)
        .args(args)
        .env("RUST_BACKTRACE", "0")
        .output()
        .expect("run report tool")
}

fn ok(dir: &Path, args: &[&str]) {
    let result = run(dir, args);
    assert!(
        result.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn templates_roundtrip_without_a_browser() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("templates.json"),
        include_str!("../../../skills/documents/wardley-maps/assets/templates.json"),
    )
    .unwrap();
    for key in ["e-commerce", "ai-startup", "marketplace", "saas-b2b"] {
        ok(dir, &["map", "templates.json", key, "--template", key]);
        let second = format!("{key}-rebuilt");
        ok(dir, &["map", &format!("{key}/map.owm"), &second]);
        for ext in ["svg", "json", "owm", "tex", "mmd"] {
            let name = format!("map.{ext}");
            let original = fs::read(dir.join(key).join(&name)).unwrap();
            assert!(!original.is_empty());
            assert_eq!(original, fs::read(dir.join(&second).join(name)).unwrap());
        }
    }
}

#[test]
fn bad_maps_fail_before_creating_output() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    for input in [
        "A->B",
        "component A [0, 0]",
        "component B [1.1, 0]",
        "A->A",
        "component B [0.01, 0]",
        "pipeline A",
        "component B [NaN, 0]",
        "component \\input{a} [1, 0]",
    ] {
        fs::write(
            dir.join("map.owm"),
            format!("title Map\ncomponent A [0, 0]\n{input}"),
        )
        .unwrap();
        assert!(
            !run(dir, &["map", "map.owm", "out"]).status.success(),
            "{input}"
        );
        assert!(!dir.join("out").exists());
    }
    fs::write(
        dir.join("map.owm"),
        "title A & B\nanchor R&D [1, 0]\ncomponent #1_cost [0, 1]\nR&D->#1_cost\n",
    )
    .unwrap();
    ok(dir, &["map", "map.owm", "out"]);
    assert!(fs::read_to_string(dir.join("out/map.svg"))
        .unwrap()
        .contains("R&amp;D"));
    assert!(fs::read_to_string(dir.join("out/map.tex"))
        .unwrap()
        .contains(r"\#1\_cost"));
    assert!(!run(dir, &["map", "map.owm", "out"]).status.success());
}

#[test]
#[ignore = "needs latexmk, a TeX distribution and Poppler on PATH"]
fn example_resolves_assets_citations_glossary_and_index() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    // Run the reviewed instructions verbatim with a sealed example, as in
    // a per-member skill store. Keep temporary work under this test's root.
    let fixture = dir.join("example");
    fs::create_dir(&fixture).unwrap();
    for name in ["main.tex", "sources.bib", "collection.owm"] {
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../skills/documents/report-builder/example")
            .join(name);
        fs::copy(src, fixture.join(name)).unwrap();
    }
    let writable = fixture.metadata().unwrap().permissions();
    let mut sealed = writable.clone();
    sealed.set_readonly(true);
    fs::set_permissions(&fixture, sealed).unwrap();
    let instructions = include_str!("../../../skills/documents/report-builder/SKILL.md")
        .split_once("```sh\n")
        .unwrap()
        .1
        .split_once("```")
        .unwrap()
        .0;
    let bin = Path::new(env!("CARGO_BIN_EXE_stratum-reports"))
        .parent()
        .unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin.to_owned())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!("{instructions}\nprintf '%s' \"$work\" >proof"))
        .env("PATH", path)
        .env("TMPDIR", dir)
        .current_dir(dir)
        .output()
        .unwrap();
    fs::set_permissions(&fixture, writable).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let path = fs::read_to_string(dir.join("proof")).unwrap();
    let dir = Path::new(&path);
    assert!(dir.join("page-1.png").is_file());
    let original = fs::read(dir.join("review.pdf")).unwrap();
    assert!(original.starts_with(b"%PDF-"));
    let output = Command::new("pdftotext")
        .args(["review.pdf", "-"])
        .current_dir(dir)
        .output()
        .unwrap();
    let content = String::from_utf8(output.stdout).unwrap();
    for term in [
        "Collection desk design brief",
        "Shelf routing",
        "Glossary",
        "A limited trial",
        "Index",
        "Handover, 1",
    ] {
        assert!(content.contains(term), "{term} in {content}");
    }
    assert!(!dir.join("report/main.pdf").exists());
    assert!(!run(dir, &["build", "report", "review.pdf"])
        .status
        .success());
    assert_eq!(original, fs::read(dir.join("review.pdf")).unwrap());
}

#[test]
#[ignore = "needs latexmk, a TeX distribution and Poppler on PATH"]
fn stale_pdf_bad_citation_unused_asset_and_missing_figure_cannot_pass() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir_all(dir.join("source/figures")).unwrap();
    fs::write(dir.join("source/main.pdf"), "stale").unwrap();
    fs::write(dir.join("source/main.aux"), r"\bibcite{unknown}{1}").unwrap();
    for body in [
        r"\includegraphics{figures/missing}",
        r"\cite{unknown}",
        r"\ref{missing}",
        r"unused asset",
    ] {
        if body == "unused asset" {
            fs::write(dir.join("source/figures/orphan.png"), "unused").unwrap();
        }
        fs::write(dir.join("source/main.tex"),format!(r"\documentclass{{article}}\usepackage{{graphicx}}\begin{{document}}Example {body}\end{{document}}")).unwrap();
        let result = run(dir, &["build", "source", "out.pdf"]);
        assert!(!result.status.success(), "{body}");
        if body == "unused asset" {
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("orphan.png"),
                "{result:?}"
            );
        }
        assert!(!dir.join("out.pdf").exists());
    }
    assert_eq!(fs::read(dir.join("source/main.pdf")).unwrap(), b"stale");
}

#[test]
#[ignore = "needs latexmk, a TeX distribution and Poppler on PATH"]
fn all_latex_starters_produce_checked_pdfs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/documents/latex-documents");
    let theme = "beamerthemeAmurmaple.sty";
    for template in [
        "arxiv/arxiv-preprint",
        "beamer/amurmaple-academic",
        "beamer/amurmaple-basic",
        "beamer/amurmaple-technical",
    ] {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("source");
        fs::create_dir(&src).unwrap();
        fs::copy(
            root.join(format!("templates/{template}.tex")),
            src.join("main.tex"),
        )
        .unwrap();
        fs::copy(
            root.join("templates/references.bib"),
            src.join("references.bib"),
        )
        .unwrap();
        if template.starts_with("beamer/") {
            fs::copy(root.join("themes/amurmaple").join(theme), src.join(theme)).unwrap();
        }
        ok(tmp.path(), &["build", "source", "result.pdf"]);
        let text = Command::new("pdftotext")
            .current_dir(tmp.path())
            .args(["result.pdf", "-"])
            .output()
            .unwrap();
        assert!(text.status.success());
        let body = String::from_utf8_lossy(&text.stdout);
        assert!(
            body.to_lowercase().contains("mean") && !body.contains("??"),
            "{template}: {body}"
        );
        if template.ends_with("academic") || template.starts_with("arxiv/") {
            assert!(
                body.contains("Python Software Foundation"),
                "{template}: {body}"
            );
        }
    }
}

#[test]
#[ignore = "needs latexmk, a TeX distribution and Poppler on PATH"]
fn unicode_book_with_bibliography_and_trim() {
    let dir = tempdir().unwrap();
    let source = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../skills/documents/book-publishing/example"
    );
    let args = ["build", "--xelatex", source, "book.pdf"];
    ok(dir.path(), &args);
    let inspect = |program: &str, args: &[&str]| {
        let out = Command::new(program)
            .args(args)
            .current_dir(dir.path())
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let text = inspect("pdftotext", &["book.pdf", "-"]);
    for needle in ["café", "John Murray", "Observations", "Contents"] {
        assert!(text.contains(needle), "{text}");
    }
    let info = inspect("pdfinfo", &["book.pdf"]);
    assert!(info.contains("432 x 648 pts"), "{info}");
    assert!(!run(dir.path(), &args).status.success());
}
