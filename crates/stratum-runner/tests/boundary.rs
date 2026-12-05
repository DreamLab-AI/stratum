//! E3b.34: the runner reaches Docker only through `RuntimeBackend`; bollard
//! is named in `src/docker.rs` alone. (The workspace-wide check that no
//! other crate links bollard is `stratum-work-wire`'s `tests/boundary.rs`.)

use std::fs;
use std::path::Path;

fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(dir).expect("reads the source directory") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn e3b_34_bollard_is_named_only_in_the_docker_backend() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    assert!(files.len() > 5, "the sources were found");
    let naming: Vec<String> = files
        .iter()
        .filter(|path| {
            fs::read_to_string(path)
                .expect("reads a source")
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .any(|line| line.contains("bollard"))
        })
        .map(|path| {
            path.strip_prefix(&src)
                .expect("under src")
                .display()
                .to_string()
        })
        .collect();
    assert_eq!(
        naming,
        vec!["docker.rs".to_owned()],
        "bollard outside the backend"
    );
}
