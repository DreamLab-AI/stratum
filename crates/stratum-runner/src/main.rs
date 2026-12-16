//! `stratum-runner`: serves `runner.sock` in front of the tenant daemon,
//! normalises a `docker inspect` document, or acts on one workspace slot
//! from inside a one-off container.
//!
//! - `stratum-runner serve`: checks the daemon (live-restore off, cgroup
//!   v2 with the systemd driver, seccomp) and refuses to start otherwise,
//!   then serves the runner socket until SIGTERM or SIGINT. With
//!   `--slots` it also checks the workspace root and the image of its
//!   wipe and check containers, and serves the workspace slots.
//! - `stratum-runner normalise-profile`: reads `docker inspect` JSON on
//!   standard input and prints the normalised profile (`job/1`), which
//!   never includes `Config.Env`. The host trial uses it so that no
//!   evidence file can carry a lease secret.
//! - `stratum-runner wipe-slot`: deletes every entry of the slot mounted
//!   at `/workspace`, and of each of the slot's member directories named
//!   with `--member-dirs`, and writes a report. The runner starts it in a
//!   one-off container from its own image.
//! - `stratum-runner check-slot`: counts the slot's entries, and those of
//!   each member directory named, and reads the slot's filesystem,
//!   changing nothing, and writes a report.
//! - `stratum-runner check-project-mounts --file <path>`: run as root on
//!   the host, checks a project mounts file, including each source on the
//!   host's filesystem, which the runner in its container cannot see.

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use stratum_runner::cli::{
    check_project_mounts, exit_code, normalise_profile, serve_blocking, CheckProjectMountsArgs,
    ProbeKind, ServeArgs,
};
use stratum_runner::wipe::{check_main, wipe_main, SlotArgs};

#[derive(Debug, Parser)]
#[command(name = "stratum-runner", version, about = "The Stratum runner")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Serve runner.sock in front of the tenant daemon.
    Serve(Box<ServeArgs>),
    /// Read `docker inspect` JSON on stdin and print the normalised profile,
    /// without `Config.Env`.
    NormaliseProfile,
    /// Delete every entry of one workspace slot and write a report (run by
    /// the runner in a one-off container).
    WipeSlot(SlotArgs),
    /// Count one workspace slot's entries and read its filesystem, changing
    /// nothing, and write a report (run by the runner in a one-off
    /// container).
    CheckSlot(SlotArgs),
    /// Check a project mounts file on the host, as root: everything the
    /// runner checks at start, and that each source exists, is a directory,
    /// has no symlink component and is canonical.
    CheckProjectMounts(Box<CheckProjectMountsArgs>),
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Serve(args) => exit_code(serve_blocking(*args, ProbeKind::Filesystem)),
        Command::NormaliseProfile => exit_code(normalise_profile()),
        Command::WipeSlot(args) => wipe_main(&args),
        Command::CheckSlot(args) => check_main(&args),
        Command::CheckProjectMounts(args) => exit_code(check_project_mounts(&args)),
    }
}
