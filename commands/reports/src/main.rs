//! Local report and strategy map tools for a Stratum workspace.
mod map;
mod report;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    version,
    about = "Prepare local Wardley maps and verify typeset reports"
)]
struct Cli {
    #[command(subcommand)]
    task: Task,
}

#[derive(Subcommand)]
enum Task {
    /// Check the local report toolchain.
    Preflight,
    /// Compile a reviewed project containing main.tex to a new PDF.
    Build {
        source: PathBuf,
        pdf: PathBuf,
        /// Typeset Unicode manuscripts with XeLaTeX instead of pdfLaTeX.
        #[arg(long)]
        xelatex: bool,
    },
    /// Render a JSON or .owm map to a new directory. No TeX installation needed.
    Map {
        source: PathBuf,
        directory: PathBuf,
        /// Select one entry from a named templates collection.
        #[arg(long)]
        template: Option<String>,
    },
}

fn main() -> Result<()> {
    match Cli::parse().task {
        Task::Preflight => report::preflight(),
        Task::Build {
            source,
            pdf,
            xelatex,
        } => report::build(&source, &pdf, xelatex),
        Task::Map {
            source,
            directory,
            template,
        } => map::render(&source, &directory, template.as_deref()),
    }
}
