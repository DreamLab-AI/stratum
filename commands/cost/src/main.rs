//! `stratum-cost`: estimate a job's cost from a local rate card.
//!
//! The command reads the card named on its command line and, for `batch`,
//! one job file. It multiplies, adds a buffer, compares and prints. It
//! opens no connection, holds no credential, starts no program and writes
//! no file, and nothing it prints is a payment, a hold or a meter reading.
//! `README.md` states the card's format, the arithmetic and the exit
//! statuses.

mod card;
mod estimate;
mod report;

use std::{
    fs::{self, File},
    io::{self, Read as _, Write as _},
    os::fd::AsFd as _,
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::{Parser, Subcommand};
use sha2::{Digest as _, Sha256};

use card::{Card, Fault, Item};
use report::{Outcome, Report};

/// The largest card or job file read, in bytes.
const INPUT_LIMIT: u64 = 1 << 20;
/// The longest refusal printed, in characters, before it is escaped.
const REASON_LIMIT: usize = 300;

/// Exit status: the report was printed and a budget was exceeded.
const OVER_BUDGET: u8 = 1;
/// Exit status: nothing could be worked out, or the report was not written.
const REFUSED: u8 = 2;

#[derive(Parser)]
#[command(
    name = "stratum-cost",
    version,
    about = "Estimate a job's cost from a local rate card. Nothing is paid, held or metered.",
    after_help = "Exit status: 0 a report was printed; 1 a report was printed and the hold \
                  or the metered cost exceeds --budget-sats; 2 the command line, the card or \
                  the job was refused, an amount does not fit in 64 bits, or the report \
                  could not be written."
)]
struct Cli {
    /// Print the report as JSON.
    #[arg(long, global = true)]
    json: bool,
    /// The rate card, a local JSON file.
    card: PathBuf,
    #[command(subcommand)]
    operation: Operation,
}

#[derive(Subcommand)]
enum Operation {
    /// Estimate one line of work and the hold to propose for it.
    Quote {
        /// A tier of the card.
        tier: String,
        /// Planned billable units.
        units: u64,
        /// Units that were metered, to compare with the hold.
        #[arg(long, value_name = "UNITS")]
        actual: Option<u64>,
        /// A local cap for both the hold and the metered cost.
        #[arg(long, value_name = "SATS")]
        budget_sats: Option<u64>,
    },
    /// Estimate a job file of several lines, with one hold for the job.
    Batch {
        /// A JSON array of lines: tier, units and, optionally, actual.
        job: PathBuf,
        /// A local cap for both the hold and the metered cost.
        #[arg(long, value_name = "SATS")]
        budget_sats: Option<u64>,
    },
    /// The fewest units of the card's second unit worth at least SATS.
    UnitsFor { sats: u64 },
    /// The most sats that UNITS of the card's second unit are worth.
    SatsFor { units: u64 },
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            // Help and the version are this command's own text. A refusal
            // may quote an argument, so it is escaped line by line.
            let rendered = error.render().to_string();
            if !error.use_stderr() {
                return match emit(&rendered) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(code) => code,
                };
            }
            for line in rendered.lines() {
                complain(&report::escape(line));
            }
            return ExitCode::from(REFUSED);
        }
    };
    match run(&cli) {
        Ok(over_budget) => {
            if over_budget {
                complain("stratum-cost: the proposed hold or the metered cost exceeds the budget");
                ExitCode::from(OVER_BUDGET)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(code) => code,
    }
}

/// Write one line to standard error. A standard error that cannot be
/// written to (a full device, a reader that has gone away) is not allowed
/// to change the exit status, so the result is ignored: `eprintln!` would
/// panic there.
fn complain(line: &str) {
    let _ = writeln!(io::stderr().lock(), "{line}");
}

/// Say why nothing was printed, and give the status to exit with.
fn refuse(reason: &str) -> ExitCode {
    let mut short: String = reason.chars().take(REASON_LIMIT).collect();
    if short.len() < reason.len() {
        short.push_str("...");
    }
    complain(&format!("stratum-cost: {}", report::escape(&short)));
    ExitCode::from(REFUSED)
}

fn name(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Work out and print one report. `Ok(true)` when a budget was exceeded.
fn run(cli: &Cli) -> Result<bool, ExitCode> {
    let bytes = read(&cli.card).map_err(|why| refuse(&format!("{}: {why}", name(&cli.card))))?;
    let card = Card::parse(&bytes).map_err(|why| refuse(&format!("{}: {why}", name(&cli.card))))?;
    let outcome = match &cli.operation {
        Operation::Quote {
            tier,
            units,
            actual,
            budget_sats,
        } => {
            let line = Item {
                tier: tier.clone(),
                units: *units,
                actual: *actual,
            };
            card.quote(vec![line], *budget_sats).map(Outcome::Quote)
        }
        Operation::Batch { job, budget_sats } => {
            let lines = read(job)
                .map_err(Fault)
                .and_then(|bytes| card::parse_job(&bytes))
                .map_err(|why| refuse(&format!("{}: {why}", name(job))))?;
            card.quote(lines, *budget_sats).map(Outcome::Quote)
        }
        Operation::UnitsFor { sats } => card.conversion().and_then(|rate| {
            Ok(Outcome::UnitsFor {
                sats: *sats,
                units: rate.units_for(*sats)?,
                unit: rate.unit.clone(),
            })
        }),
        Operation::SatsFor { units } => card.conversion().and_then(|rate| {
            Ok(Outcome::SatsFor {
                units: *units,
                sats: rate.sats_for(*units)?,
                unit: rate.unit.clone(),
            })
        }),
    }
    .map_err(|why| refuse(&why.0))?;
    let over_budget = matches!(
        &outcome,
        Outcome::Quote(quote) if quote.within_budget == Some(false)
    );
    let report = Report {
        revision: card.revision,
        card_sha256: sha256_hex(&bytes),
        conversion_unit: card.conversion.map(|rate| rate.unit),
        outcome,
    };
    let printed = if cli.json {
        report::json(&report).map_err(|e| refuse(&format!("cannot write the report: {e}")))?
    } else {
        report::text(&report)
    };
    emit(&printed)?;
    Ok(over_budget)
}

/// SHA-256 of the bytes as they were read, in lower-case hexadecimal.
/// Nothing is normalised first: two cards that differ in a space or in
/// the order of their keys have different digests.
fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Write the whole report to standard output, or say why not and give the
/// status to exit with. The descriptor is written to directly, because
/// the standard library's handle reports a write to a bad descriptor as a
/// success: a full device or a reader that has gone away is an error here.
/// A standard output that was closed before the command started cannot be
/// told apart from `/dev/null`, which is what Rust's runtime opens in its
/// place before `main` runs.
fn emit(text: &str) -> Result<(), ExitCode> {
    io::stdout()
        .as_fd()
        .try_clone_to_owned()
        .map(File::from)
        .and_then(|mut out| out.write_all(text.as_bytes()))
        .map_err(|e| refuse(&format!("cannot write to standard output: {}", e.kind())))
}

/// Read one named file whole, up to the limit. The reason for a failure
/// never quotes the file.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    // Looked at before it is opened: opening a named pipe that nobody
    // writes to would wait for ever. Looked at again once open, in case
    // the name was given to something else in between.
    let before = fs::metadata(path).map_err(|e| format!("cannot open: {}", e.kind()))?;
    if !before.is_file() {
        return Err("not a regular file".to_owned());
    }
    let file = File::open(path).map_err(|e| format!("cannot open: {}", e.kind()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("cannot inspect: {}", e.kind()))?;
    if !meta.is_file() {
        return Err("not a regular file".to_owned());
    }
    let mut bytes = Vec::new();
    file.take(INPUT_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read: {}", e.kind()))?;
    if bytes.len() as u64 > INPUT_LIMIT {
        return Err(format!("larger than {INPUT_LIMIT} bytes"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The digest is plain SHA-256: two well-known values, for the empty
    /// message and for `abc`.
    #[test]
    fn the_digest_is_sha256_of_the_bytes_as_read() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_ne!(sha256_hex(b"{\"a\":1}"), sha256_hex(b"{ \"a\":1}"));
    }

    #[test]
    fn the_command_line_is_well_formed() {
        use clap::CommandFactory as _;
        Cli::command().debug_assert();
    }
}
