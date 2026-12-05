//! `stratum-runner-fake-slots`: the runner with each slot's filesystem
//! facts read from a file, for the end-to-end tests against the fake
//! engine. **Never shipped:** it is built only with the `fake` feature,
//! which no image build enables.
//!
//! - `stratum-runner-fake-slots serve --fake-slot-facts <dir> …`: `serve`
//!   with the same flags as `stratum-runner serve`, reading
//!   `<dir>/<slot>.json` instead of the filesystem. A test edits a file to
//!   unmount or resize a slot.
//! - `stratum-runner-fake-slots wipe-slot` and `check-slot`: the same code
//!   as the shipped binary's, which the fake engine runs as the one-off
//!   containers on temporary directories. Built with the `fake` feature,
//!   `wipe-slot` honours `STRATUM_WIPE_STOP_AFTER`.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use stratum_runner::cli::{exit_code, serve_blocking, ProbeKind, ServeArgs};
use stratum_runner::wipe::{check_main, wipe_main, SlotArgs};

#[derive(Debug, Parser)]
#[command(
    name = "stratum-runner-fake-slots",
    version,
    about = "The Stratum runner with slot facts read from files (tests only)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Serve runner.sock, reading slot facts from files.
    Serve(Box<FakeServeArgs>),
    /// Delete every entry of one workspace slot and write a report.
    WipeSlot(SlotArgs),
    /// Count one workspace slot's entries, changing nothing, and write a
    /// report.
    CheckSlot(SlotArgs),
}

#[derive(Debug, clap::Args)]
struct FakeServeArgs {
    #[command(flatten)]
    serve: ServeArgs,
    /// The directory holding one facts file per slot, `<slot>.json`.
    #[arg(long)]
    fake_slot_facts: PathBuf,
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Serve(args) => {
            let FakeServeArgs {
                serve,
                fake_slot_facts,
            } = *args;
            exit_code(serve_blocking(serve, ProbeKind::FakeFacts(fake_slot_facts)))
        }
        Command::WipeSlot(args) => wipe_main(&args),
        Command::CheckSlot(args) => check_main(&args),
    }
}
