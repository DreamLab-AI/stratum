//! One module for each subcommand. Each takes its options and gives back a
//! report; none prints, and only `site` writes.

pub mod citations;
pub mod coverage;
pub mod diagrams;
pub mod ledger;
pub mod links;
pub mod prose;
pub mod site;
pub mod surface;

use std::path::Path;

use crate::{
    report::{escape, Refusal},
    tree::Tree,
};

/// The sentence `citations` ends with.
pub const READ_THEM: &str =
    "This shows where a name is written, not what the code does: read every cited range against its sentence.";

/// Open the checkout named with `--repo`.
pub fn checkout(path: &str) -> Result<Tree, Refusal> {
    Tree::open(Path::new(path)).map_err(|e| Refusal(format!("{}: {}", escape(path), e.reason())))
}

/// Directories that hold installed or built files and not a project's own.
pub const NOT_SOURCE: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    "coverage",
    "vendor",
    "__pycache__",
];
