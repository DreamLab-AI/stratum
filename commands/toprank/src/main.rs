//! Offline search reports: a Search Console snapshot analysis and a watch
//! over a local static build.
mod page;
mod report;
mod watch;

use anyhow::{ensure, Context, Result};
use clap::{Parser, Subcommand};
use report::Snapshot;
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Audit a local static build and rotate pages from an earlier report.
    Watch(watch::Options),
    /// Analyse a saved snapshot without credentials or network access.
    Report { input: PathBuf, output: PathBuf },
}

fn save(path: &Path, data: &impl serde::Serialize) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(path.parent().context("Missing output directory")?)?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), data)?;
    writeln!(tmp)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path)
        .context("Cannot create output. Choose a fresh path")?;
    Ok(())
}

fn main() -> Result<()> {
    let (input, output) = match Args::parse().command {
        Command::Watch(options) => return watch::run(options),
        Command::Report { input, output } => (input, output),
    };
    let mut data = vec![];
    stratum_safe_io::open(input)?
        .take(32 * 1024 * 1024 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= 32 * 1024 * 1024, "Snapshot exceeds 32 MiB");
    let snapshot: Snapshot = serde_json::from_slice(&data).context("Invalid snapshot")?;
    save(&output, &snapshot.analyse()?)?;
    Ok(())
}
