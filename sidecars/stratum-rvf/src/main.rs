//! `stratum-rvf`: pack and verify signed RVF exports, or serve both over a
//! local MCP socket. Run `stratum-rvf --help` for the exit codes.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use serde_json::json;
use stratum_rvf::confine::Root;
use stratum_rvf::exit;
use stratum_rvf::serve::{self, Server};
use stratum_rvf::{PackError, Pin, VerifyError};

const AFTER_HELP: &str = "\
Exit codes:
   0  success
   1  local failure (reading the input, writing the output)
  64  invalid command line, or a destination exists without --force
  65  verify: the file's SHA-256 differs from the pin record
  66  verify: the signature does not verify (altered or damaged)
  67  verify: rolled back to an older state than the pin record
  68  verify: truncated, or bytes added after the last signature
  69  verify: epoch, witness head or record count differs from the pin
  70  verify: a record key appears more than once
  71  verify: signed by a different key than the pin record names
  72  verify: unreadable or damaged store
  73  verify: the pin record is unreadable or invalid
  74  pack: the input was refused (nothing was written)";

/// Signed RVF exports: pack, verify, and serve them over a local socket.
#[derive(Debug, Parser)]
#[command(name = "stratum-rvf", version, about, after_help = AFTER_HELP)]
struct Cli {
    /// Print one JSON value on standard output instead of text.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Pack JSON-lines records into a signed `.rvf` store and a pin record.
    ///
    /// Each input line is {"namespace": "...", "key": "...", "value": ...},
    /// the value being any JSON. At most 1,000 records; a repeated namespace
    /// and key is refused. A signing key is made for this pack alone and
    /// discarded; only its public half is written, in the pin record. Keep the
    /// pin record apart from the store: it is what shows a rollback or a
    /// truncation. Exit 74: the input was refused; nothing was written.
    Pack {
        /// The JSON-lines input file, or `-` for standard input.
        input: String,

        /// The store to write.
        #[arg(long, short = 'o', value_name = "FILE")]
        out: PathBuf,

        /// The pin record to write (default: the store's path plus `.pin`).
        #[arg(long, value_name = "FILE")]
        pin: Option<PathBuf>,

        /// Replace the store and pin record if they exist.
        #[arg(long)]
        force: bool,
    },
    /// Check a store against its pin record: signature, signer, epoch, tail,
    /// keys, witness head, record count and SHA-256.
    ///
    /// Exit 0 verified; 65 to 73 name the refusal (see below).
    Verify {
        /// The store to check.
        store: PathBuf,

        /// The pin record (default: the store's path plus `.pin`).
        #[arg(long, value_name = "FILE")]
        pin: Option<PathBuf>,
    },
    /// Serve `rvf_pack` and `rvf_verify` as an MCP server on a Unix socket.
    ///
    /// Every path an MCP caller names is confined to --root. The socket is
    /// created mode 0600 and there is no network access. Off unless started.
    Serve {
        /// The Unix socket to listen on; not inside --root.
        #[arg(long, value_name = "PATH")]
        socket: PathBuf,

        /// The directory every path argument is confined to.
        #[arg(long, value_name = "DIR")]
        root: PathBuf,
    },
}

/// How a command writes its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Text,
    Json,
}

/// A failed command: its exit code, a stable name and a message.
struct Failed {
    exit: u8,
    code: &'static str,
    message: String,
}

impl Failed {
    fn local(message: String) -> Self {
        Self {
            exit: exit::LOCAL,
            code: "rvf_local",
            message,
        }
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            // clap's own exit code for a usage error is 2; this tool's is 64,
            // and help and version are not errors.
            let code = if err.use_stderr() {
                exit::USAGE
            } else {
                exit::OK
            };
            // Nothing useful can be done if printing the usage message fails.
            let _printed = err.print();
            return ExitCode::from(code);
        }
    };
    let format = if cli.json { Format::Json } else { Format::Text };
    let overwrite_of = |force: bool| {
        if force {
            stratum_rvf::Overwrite::Replace
        } else {
            stratum_rvf::Overwrite::Refuse
        }
    };
    let result = match &cli.command {
        Command::Pack {
            input,
            out,
            pin,
            force,
        } => run_pack(format, input, out, pin.as_deref(), overwrite_of(*force)),
        Command::Verify { store, pin } => run_verify(format, store, pin.as_deref()),
        Command::Serve { socket, root } => run_serve(socket, root),
    };
    match result {
        Ok(()) => ExitCode::from(exit::OK),
        Err(failed) => {
            let mut err = io::stderr().lock();
            if format == Format::Json {
                let value = json!({
                    "error": {"code": failed.code, "message": failed.message},
                    "exit_code": failed.exit,
                });
                let _ = writeln!(err, "{value}");
            } else {
                let _ = writeln!(err, "error: {}", failed.message);
            }
            ExitCode::from(failed.exit)
        }
    }
}

fn default_pin_path(store: &Path) -> PathBuf {
    let mut name = store.as_os_str().to_owned();
    name.push(".pin");
    PathBuf::from(name)
}

fn pack_failed(error: &PackError) -> Failed {
    let r = exit::for_pack(error);
    Failed {
        exit: r.exit,
        code: r.code,
        message: error.to_string(),
    }
}

fn verify_failed(error: &VerifyError) -> Failed {
    let r = exit::for_verify(error);
    Failed {
        exit: r.exit,
        code: r.code,
        message: error.to_string(),
    }
}

fn pin_json(pin: &Pin) -> serde_json::Value {
    serde_json::to_value(pin).unwrap_or_default()
}

fn say_json(value: &serde_json::Value) -> Result<(), Failed> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| Failed::local(format!("encoding output failed: {e}")))?;
    say(&text)
}

fn say(text: &str) -> Result<(), Failed> {
    writeln!(io::stdout().lock(), "{text}")
        .map_err(|e| Failed::local(format!("cannot write the output: {e}")))
}

fn note(text: &str) -> Result<(), Failed> {
    writeln!(io::stderr().lock(), "{text}")
        .map_err(|e| Failed::local(format!("cannot write the output: {e}")))
}

fn run_pack(
    format: Format,
    input: &str,
    store: &Path,
    pin: Option<&Path>,
    overwrite: stratum_rvf::Overwrite,
) -> Result<(), Failed> {
    let pin_path = pin.map_or_else(|| default_pin_path(store), Path::to_owned);
    let packed = if input == "-" {
        stratum_rvf::pack(io::stdin().lock(), store, &pin_path, overwrite)
    } else {
        let file = File::open(input)
            .map_err(|e| Failed::local(format!("cannot read the input {input}: {e}")))?;
        stratum_rvf::pack(BufReader::new(file), store, &pin_path, overwrite)
    }
    .map_err(|e| pack_failed(&e))?;
    if format == Format::Json {
        say_json(&json!({
            "store": store.display().to_string(),
            "pin": pin_path.display().to_string(),
            "record_count": packed.pin.record_count,
            "epoch": packed.pin.epoch,
            "pin_record": pin_json(&packed.pin),
        }))?;
    } else {
        say(&format!(
            "packed {} records into {}",
            packed.pin.record_count,
            store.display()
        ))?;
        say(&format!("pin record: {}", pin_path.display()))?;
        say(&format!("sha256: {}", packed.pin.file_sha256))?;
        say(&format!("epoch: {}", packed.pin.epoch))?;
        say(&format!("signer: {}", packed.pin.public_key))?;
    }
    note(
        "keep the pin record apart from the store: it is what shows a rollback or a truncation. \
         The signing key was used once and discarded.",
    )
}

fn run_verify(format: Format, store: &Path, pin: Option<&Path>) -> Result<(), Failed> {
    let pin_path = pin.map_or_else(|| default_pin_path(store), Path::to_owned);
    let verified = stratum_rvf::verify(store, &pin_path).map_err(|e| verify_failed(&e))?;
    if format == Format::Json {
        say_json(&json!({
            "verified": true,
            "store": store.display().to_string(),
            "pin_record": pin_json(&verified.pin),
            "attested": false,
        }))?;
    } else {
        say(&format!(
            "verified: {} is the file that was packed ({} records, epoch {})",
            store.display(),
            verified.pin.record_count,
            verified.pin.epoch
        ))?;
        say(&format!("signer: {}", verified.pin.public_key))?;
    }
    note("integrity against the pin record only: nothing here shows who made the pin record.")
}

fn run_serve(socket: &Path, root: &Path) -> Result<(), Failed> {
    let local = |e: &dyn std::fmt::Display| Failed::local(e.to_string());
    let root = Root::new(root).map_err(|e| local(&e))?;
    let listener = serve::bind(socket, &root).map_err(|e| local(&e))?;
    let _ = writeln!(
        io::stderr().lock(),
        "stratum-rvf serving on {} (root {}); rvf_pack and rvf_verify",
        socket.display(),
        root.path().display()
    );
    let server = Arc::new(Server::new(root));
    serve::run(&listener, &server).map_err(|e| local(&e))
}
