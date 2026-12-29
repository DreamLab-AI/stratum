//! The unit tests of the library, built as a test of the package.
//!
//! The tests inside `src/` start FFmpeg through the `stratum-video` program,
//! in its sandbox. Only a test target of the package is told by cargo where
//! that program is (`CARGO_BIN_EXE_stratum-video`), and has it built first
//! with the same features, whatever the layout of the build directory. So
//! the library's own test target is switched off in `Cargo.toml` and its
//! modules are compiled here, tests included.
// Here the modules are a program's, not a library's, and what only another
// crate would call counts as unused.
#![allow(dead_code)]

#[path = "../src/acceptance.rs"]
pub mod acceptance;
#[path = "../src/cli.rs"]
pub mod cli;
#[path = "../src/clock.rs"]
pub mod clock;
#[path = "../src/contract_check.rs"]
pub mod contract_check;
#[path = "../src/explainer/mod.rs"]
pub mod explainer;
#[path = "../src/guide.rs"]
pub mod guide;
#[path = "../src/jail.rs"]
pub mod jail;
#[path = "../src/media.rs"]
pub mod media;
#[path = "../src/paths.rs"]
pub mod paths;
#[path = "../src/prompt_lint.rs"]
pub mod prompt_lint;
#[path = "../src/render_cache.rs"]
pub mod render_cache;
#[path = "../src/review_cut.rs"]
pub mod review_cut;
#[path = "../src/scene_exchange.rs"]
pub mod scene_exchange;
#[path = "../src/seam_qa.rs"]
pub mod seam_qa;
#[path = "../src/stitch.rs"]
pub mod stitch;
#[path = "../src/windows.rs"]
pub mod windows;

/// The list above is the library's: a module added to `src/lib.rs` and not
/// here would have its tests silently left out.
#[test]
fn every_module_of_the_library_is_tested_here() {
    let declared = |text: &str| -> Vec<String> {
        text.lines()
            .filter_map(|line| line.strip_prefix("pub mod "))
            .filter_map(|rest| rest.strip_suffix(';'))
            .map(str::to_owned)
            .collect()
    };
    let library = declared(include_str!("../src/lib.rs"));
    assert!(library.len() >= 15, "{library:?}");
    assert_eq!(declared(include_str!("unit.rs")), library);
}
