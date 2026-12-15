//! The committed bundle against its sources, as far as a native test can
//! tell.
//!
//! `scripts/build-web.sh` copies three files from `static/` into
//! `crates/stratum-gate/web-dist/`, which the gate embeds and serves. This
//! test fails when a copy and its source differ, in either direction: a
//! source edited without a rebuild, or a copy edited by hand. It needs no
//! wasm toolchain, so it runs with every `cargo test`.
//!
//! The other two files, the compiled module and its JavaScript glue, cannot
//! be checked without building them. The `web-dist` job in
//! `.github/workflows/ci.yml` does that; the last test here keeps that job's
//! tools at the versions the build pins.

use std::fs;
use std::path::{Path, PathBuf};

/// The files the build copies unchanged.
const COPIED: [&str; 3] = ["index.html", "app.css", "boot.js"];

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the crate is two directories below the repository root")
}

fn read(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|err| panic!("{} could not be read: {err}", path.display()))
}

fn text(path: &Path) -> String {
    String::from_utf8(read(path)).unwrap_or_else(|_| panic!("{} is not UTF-8", path.display()))
}

#[test]
fn the_static_files_are_byte_equal_to_the_copies_the_gate_embeds() {
    let root = repository();
    for name in COPIED {
        let source = read(&root.join("crates/stratum-web/static").join(name));
        let embedded = read(&root.join("crates/stratum-gate/web-dist").join(name));
        assert!(!source.is_empty(), "static/{name} is empty");
        assert!(
            source == embedded,
            "crates/stratum-web/static/{name} ({} bytes) and crates/stratum-gate/web-dist/{name} \
             ({} bytes) differ: run scripts/build-web.sh and commit its output",
            source.len(),
            embedded.len()
        );
    }
}

#[test]
fn the_static_directory_holds_only_the_files_the_build_copies() {
    let directory = repository().join("crates/stratum-web/static");
    let mut names: Vec<String> = fs::read_dir(&directory)
        .unwrap_or_else(|err| panic!("{} could not be listed: {err}", directory.display()))
        .map(|entry| {
            entry
                .expect("a directory entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    let mut copied = COPIED.map(str::to_owned);
    copied.sort();
    assert_eq!(
        names, copied,
        "a file in static/ that the build does not copy is not served"
    );
}

/// Returns the text between `before` and the next `after` in `haystack`.
fn between<'a>(haystack: &'a str, before: &str, after: char, what: &str) -> &'a str {
    let start = haystack
        .find(before)
        .unwrap_or_else(|| panic!("{what}: `{before}` was not found"))
        + before.len();
    let rest = &haystack[start..];
    &rest[..rest.find(after).unwrap_or(rest.len())]
}

#[test]
fn the_ci_job_installs_the_tool_versions_the_build_pins() {
    let root = repository();
    let manifest = text(&root.join("Cargo.toml"));
    let script = text(&root.join("scripts/build-web.sh"));
    let workflow = text(&root.join(".github/workflows/ci.yml"));

    let bindgen = between(&manifest, "\nwasm-bindgen = \"=", '"', "Cargo.toml");
    let optimiser = between(&script, "\nwasm_opt_pin=", '\n', "build-web.sh");
    assert!(
        !bindgen.is_empty() && bindgen.bytes().all(|b| b.is_ascii_digit() || b == b'.'),
        "the wasm-bindgen pin reads as a version: {bindgen:?}"
    );
    assert!(
        !optimiser.is_empty() && optimiser.bytes().all(|b| b.is_ascii_digit()),
        "the wasm-opt pin reads as a release number: {optimiser:?}"
    );

    let job = &workflow[workflow
        .find("\n  web-dist:\n")
        .expect("ci.yml has a web-dist job")..];
    for needed in [
        format!("cargo install wasm-bindgen-cli --version ={bindgen} --locked"),
        format!("/version_{optimiser}/binaryen-version_{optimiser}-x86_64-linux.tar.gz"),
        format!("binaryen-version_{optimiser}/bin"),
        "scripts/build-web.sh".to_owned(),
        "git diff --exit-code -- crates/stratum-gate/web-dist".to_owned(),
    ] {
        assert!(job.contains(&needed), "the web-dist job has `{needed}`");
    }
}

/// Every `.rs` file under `dir`, in subdirectories too, so a module added
/// as `src/ui/` is scanned as well.
fn rust_sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read a source directory") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            rust_sources(&path, found);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            found.push(path);
        }
    }
}

/// Issue #70: `crates/stratum-web/src` (and every directory below it) must not use raw HTML/script injection
/// sinks (`innerHTML`, `insertAdjacentHTML`, `document.write`, `eval`, or
/// inline `style` / `on*` event-handler attributes) outside comments.
#[test]
fn web_sources_contain_no_forbidden_dom_sinks() {
    let src_dir = repository().join("crates/stratum-web/src");
    let forbidden = [
        "set_inner_html",
        "inner_html",
        "innerHTML",
        "insert_adjacent_html",
        "insertAdjacentHTML",
        "document.write",
        "eval(",
        "set_attribute(\"style\"",
        "set_attribute(\"on",
    ];
    let mut files = Vec::new();
    rust_sources(&src_dir, &mut files);
    assert!(!files.is_empty(), "the scan found no source files");
    for path in files {
        let content = text(&path);
        for (idx, raw_line) in content.lines().enumerate() {
            let trimmed = raw_line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            let code = raw_line.split("//").next().unwrap_or(raw_line);
            for sink in forbidden {
                assert!(
                    !code.contains(sink),
                    "{}:{} contains forbidden DOM sink `{sink}`: {raw_line}",
                    path.display(),
                    idx + 1
                );
            }
        }
    }
}
