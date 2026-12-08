//! `stratum-floor`: the floor's decline recorder for a Stratum workspace.
//!
//! The floor instruction file tells every agent that a report beginning
//! `DECLINED:`, or a follow-up beginning `FLOOR:`, is recorded verbatim and
//! shown to the member at their next turn (decision D13). This binary is
//! what makes that true. The contract is the decline recorder section of
//! `docs/expectations/step-4b-profile.md` (cases D1 to D17).
//!
//! # Commands
//!
//! - `stratum-floor hook Stop` and `hook SubagentStop`: a Claude Code hook.
//!   Reads the hook's JSON on standard input, finds the message the agent
//!   ended on, and when it begins with a marker keeps it: first in the
//!   spool, then in the member's memory store. A run also tries again any
//!   record the store has not yet taken, unless the store failed to answer
//!   within the last minute and there is nothing new to record.
//! - `stratum-floor hook UserPromptSubmit`: answers the member's own prompt
//!   with one line when records are unread. It never calls the store, so a
//!   store that hangs cannot delay a prompt.
//! - `stratum-floor list`: prints the unread records in full and marks them
//!   read (on a terminal, or with `--clear`). `--all` also prints what the
//!   memory store holds.
//! - `stratum-floor flush`: tries the store again now; exits 1 while any
//!   record is still not stored.
//!
//! # Where a record is kept
//!
//! The **spool** ([`spool`]) is a private directory in the member's
//! credential directory, written and synced before the store is tried. The
//! **store** ([`store`]) is the member's own `stratum-memory` socket,
//! namespace `floor-records`. Nothing is written anywhere else: not to the
//! node's shared memory, not to the hub, not to a log outside the spool.
//!
//! # A hook never blocks
//!
//! `hook` exits 0 whatever happens, bad arguments included, because the
//! harness reads exit status 2 as "block this turn". A fault is written to
//! standard error and to `recorder.log` in the spool, without the words.

mod detect;
mod record;
mod show;
mod spool;
mod store;

use std::ffi::OsString;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use time::OffsetDateTime;

use detect::Event;
use record::{Record, NAMESPACE};
use show::Sink;
use spool::{Entry, Mark, Spool};
use store::{Failure, Session};

/// The most bytes of hook input read. Far above anything a harness sends;
/// it bounds memory if something else is piped in.
const PAYLOAD_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// The most records one run tries to store, so a long backlog cannot use a
/// hook's whole time. The rest wait for the next run.
const FLUSH_MAX_RECORDS: usize = 50;

/// How long an ordinary turn leaves the store alone after it failed to
/// answer, so a store that hangs costs one wait a minute and not one a
/// turn. A new record, `list` and `flush` always try.
const UNREACHABLE_BACKOFF: Duration = Duration::from_secs(60);

/// The floor's decline recorder: keeps an agent's `DECLINED:` and `FLOOR:`
/// reports verbatim in the member's own store and shows them at the
/// member's next turn.
#[derive(Debug, Parser)]
#[command(name = "stratum-floor", version)]
struct Cli {
    /// The spool directory: private files in the member's own storage.
    #[arg(
        long,
        global = true,
        env = "STRATUM_FLOOR_DIR",
        default_value = "/workspace/.stratum-auth/floor"
    )]
    dir: PathBuf,
    /// The member's memory server socket.
    #[arg(
        long,
        global = true,
        env = "STRATUM_MEMORY_SOCKET",
        default_value = "/run/memory/memory.sock"
    )]
    socket: PathBuf,
    /// Milliseconds one run may spend on the memory store in total.
    #[arg(
        long,
        global = true,
        env = "STRATUM_FLOOR_STORE_TIMEOUT_MS",
        default_value_t = 10_000
    )]
    store_timeout_ms: u64,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run as a Claude Code hook; the hook's JSON is read from standard
    /// input. Always exits 0.
    Hook {
        /// The hook event: `Stop`, `SubagentStop` or `UserPromptSubmit`.
        event: String,
    },
    /// Print the unread records in full, and mark them read when the
    /// output is a terminal.
    List {
        /// Mark the records read even when the output is not a terminal.
        #[arg(long, conflicts_with = "keep")]
        clear: bool,
        /// Leave the records unread even on a terminal.
        #[arg(long)]
        keep: bool,
        /// Also print the records the memory store holds, newest first.
        #[arg(long)]
        all: bool,
        /// The most stored records `--all` prints (the store caps it at 100).
        #[arg(long, default_value_t = 100)]
        limit: u32,
    },
    /// Try the memory store again for every record it has not taken; exit
    /// 1 while any is still not stored.
    Flush,
}

/// Where the recorder keeps things and how long it may wait.
#[derive(Debug)]
struct Config {
    dir: PathBuf,
    socket: PathBuf,
    store_timeout: Duration,
}

impl Config {
    fn deadline(&self) -> Instant {
        Instant::now() + self.store_timeout
    }
}

/// What one pass over the unstored records did.
#[derive(Debug, Default)]
struct Flushed {
    /// Records the store confirmed.
    stored: usize,
    /// Records still not stored, with the last reason seen.
    waiting: usize,
    /// Why the last failure happened, when one did.
    reason: Option<String>,
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    let as_hook = args.iter().skip(1).any(|arg| arg == "hook");
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        // A hook must not exit 2 (the harness reads that as "block"), which
        // is what a usage error would otherwise do.
        Err(err) if as_hook && err.use_stderr() => {
            warn(None, &format!("fail-open, bad arguments: {err}"));
            return ExitCode::SUCCESS;
        }
        Err(err) => err.exit(),
    };
    let config = Config {
        dir: cli.dir,
        socket: cli.socket,
        store_timeout: Duration::from_millis(cli.store_timeout_ms),
    };
    match cli.command {
        Command::Hook { event } => {
            if let Err(err) = hook(&config, &event) {
                let spool = Spool::existing(&config.dir).ok().flatten();
                warn(spool.as_ref(), &format!("fail-open in {event}: {err:#}"));
            }
            ExitCode::SUCCESS
        }
        Command::List {
            clear,
            keep,
            all,
            limit,
        } => {
            let clearing = match (clear, keep) {
                (true, _) => Clearing::Always,
                (_, true) => Clearing::Never,
                _ => Clearing::OnTerminal,
            };
            report(list(&config, clearing, all.then_some(limit)))
        }
        Command::Flush => report(flush_command(&config)),
    }
}

/// Turns a member command's result into its exit status.
fn report(result: Result<ExitCode>) -> ExitCode {
    result.unwrap_or_else(|err| {
        // Nothing more can be done if standard error is closed.
        let _ = writeln!(io::stderr(), "stratum-floor: {err:#}");
        ExitCode::FAILURE
    })
}

/// Writes a fault to standard error and, when there is a spool, to its log.
/// The message never contains a record's words.
fn warn(spool: Option<&Spool>, message: &str) {
    // Nothing more can be done if standard error is closed.
    let _ = writeln!(io::stderr(), "[stratum-floor] {message}");
    if let Some(spool) = spool {
        spool.log(&record::timestamp(OffsetDateTime::now_utc()), message);
    }
}

// ---- hook -----------------------------------------------------------------

fn hook(config: &Config, event: &str) -> Result<()> {
    let event: Event = event.parse().map_err(anyhow::Error::msg)?;
    let payload = read_payload()?;
    match event {
        Event::Stop | Event::SubagentStop => hook_stop(config, event, &payload),
        Event::UserPromptSubmit => hook_prompt(config, &payload),
    }
}

fn read_payload() -> Result<Value> {
    let mut text = String::new();
    io::stdin()
        .lock()
        .take(PAYLOAD_MAX_BYTES)
        .read_to_string(&mut text)
        .context("read the hook input")?;
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(&text).context("the hook input is not JSON")
}

/// `Stop` and `SubagentStop`: keep a record when the final message is one,
/// then try the store for everything it has not taken.
fn hook_stop(config: &Config, event: Event, payload: &Value) -> Result<()> {
    let found = detect::final_message(payload)
        .and_then(|text| detect::marker_of(&text).map(|marker| (text, marker)));
    let Some((text, marker)) = found else {
        // Nothing to record. Records waiting for the store are still tried,
        // and a workspace that never had one is left without a spool.
        if let Some(spool) = Spool::existing(&config.dir)? {
            if !spool.unreachable_within(UNREACHABLE_BACKOFF) {
                flush(&spool, config, None)?;
            }
        }
        return Ok(());
    };
    let record = Record::build(payload, event, &text, marker, OffsetDateTime::now_utc());
    let kept = Spool::open(&config.dir).and_then(|spool| {
        spool.keep(&record)?;
        Ok(spool)
    });
    match kept {
        Ok(spool) => {
            spool.log(
                &record.when,
                &format!(
                    "kept {} from {} ({} bytes{})",
                    record.key,
                    record.event,
                    record.words.len(),
                    if record.cut { ", cut" } else { "" }
                ),
            );
            flush(&spool, config, Some(&record.stem()))?;
            Ok(())
        }
        Err(spool_err) => {
            // The spool failed, so the store is the only place left.
            let stored = Session::open(&config.socket, config.deadline())
                .and_then(|mut session| session.store(&record));
            match stored {
                Ok(()) => bail!(
                    "{} {} is in the memory store as {NAMESPACE}/{}, and could not be kept \
                     in the spool, so it will not be shown at the next prompt: {spool_err:#}",
                    marker.as_str(),
                    record.key,
                    record.key
                ),
                Err(store_err) => bail!(
                    "{} {} was NOT KEPT anywhere by the recorder; the words stand only in \
                     the session's own transcript. Spool: {spool_err:#}. Store: {store_err}",
                    marker.as_str(),
                    record.key
                ),
            }
        }
    }
}

/// `UserPromptSubmit`: one line for the member's own prompt when records
/// are unread. Reads the spool only.
fn hook_prompt(config: &Config, payload: &Value) -> Result<()> {
    let field = |name: &str| payload.get(name).and_then(Value::as_str).unwrap_or("");
    if !field("agent_id").is_empty() || detect::is_machine_turn(field("prompt")) {
        return Ok(());
    }
    let Some(spool) = Spool::existing(&config.dir)? else {
        return Ok(());
    };
    let Some(line) = show::prompt_line(&spool.entries()?) else {
        return Ok(());
    };
    // `systemMessage` is shown to the member; `additionalContext` reaches
    // the agent, so it can answer a question about the line.
    let answer = json!({
        "systemMessage": line,
        "hookSpecificOutput": {
            "hookEventName": Event::UserPromptSubmit.as_str(),
            "additionalContext": line,
        }
    });
    writeln!(io::stdout(), "{answer}").context("write the hook answer")
}

// ---- store ----------------------------------------------------------------

/// Tries the store for every record it has not confirmed: `first` when
/// given, then oldest first, at most [`FLUSH_MAX_RECORDS`]. A record the
/// store does not take is passed over; a store that stops answering ends
/// the pass. Every failure is logged with its reason.
fn flush(spool: &Spool, config: &Config, first: Option<&str>) -> Result<Flushed> {
    let mut pending: Vec<Entry> = spool
        .entries()?
        .into_iter()
        .filter(|entry| !entry.stored && entry.record.is_ok())
        .collect();
    if let Some(at) = first.and_then(|stem| pending.iter().position(|e| e.stem == stem)) {
        let entry = pending.remove(at);
        pending.insert(0, entry);
    }
    let mut flushed = Flushed {
        waiting: pending.len(),
        ..Flushed::default()
    };
    if pending.is_empty() {
        return Ok(flushed);
    }
    let mut session = match Session::open(&config.socket, config.deadline()) {
        Ok(session) => session,
        Err(failure) => {
            warn(
                Some(spool),
                &format!(
                    "{} record(s) NOT stored and kept in the spool: {failure}",
                    pending.len()
                ),
            );
            spool.note_unreachable();
            flushed.reason = Some(failure.to_string());
            return Ok(flushed);
        }
    };
    spool.clear_unreachable();
    for entry in pending.iter().take(FLUSH_MAX_RECORDS) {
        let Ok(record) = &entry.record else { continue };
        match session.store(record) {
            Ok(()) => {
                spool.mark(&entry.stem, Mark::Stored)?;
                spool.log(
                    &record::timestamp(OffsetDateTime::now_utc()),
                    &format!("stored {NAMESPACE}/{}", record.key),
                );
                flushed.stored += 1;
                flushed.waiting -= 1;
            }
            Err(failure) => {
                warn(
                    Some(spool),
                    &format!("{} NOT stored and kept in the spool: {failure}", record.key),
                );
                flushed.reason = Some(failure.to_string());
                if matches!(failure, Failure::Unreachable(_)) {
                    spool.note_unreachable();
                    break;
                }
            }
        }
    }
    Ok(flushed)
}

// ---- member commands ------------------------------------------------------

/// When `list` marks what it printed as read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clearing {
    /// `--clear`.
    Always,
    /// `--keep`.
    Never,
    /// Neither flag: only when standard output is a terminal, where a
    /// person is reading. An agent that runs `list` through a pipe does
    /// not mark the member's records read by doing so.
    OnTerminal,
}

fn list(config: &Config, clearing: Clearing, all: Option<u32>) -> Result<ExitCode> {
    let stdout = io::stdout();
    let on_terminal = stdout.is_terminal();
    let sink = if on_terminal {
        Sink::Terminal
    } else {
        Sink::Plain
    };
    let clear = match clearing {
        Clearing::Always => Ok(()),
        Clearing::Never => Err("--keep was given"),
        Clearing::OnTerminal if on_terminal => Ok(()),
        Clearing::OnTerminal => Err("the output is not a terminal"),
    };
    let mut out = stdout.lock();
    let entries = if let Some(spool) = Spool::existing(&config.dir)? {
        list_spool(&mut out, &spool, config, sink, clear)?
    } else {
        show::listing(&mut out, &[], sink)?;
        Vec::new()
    };
    let Some(limit) = all else {
        return Ok(ExitCode::SUCCESS);
    };
    let rows = match stored_records(&config.socket, config.deadline(), limit) {
        Ok(rows) => rows,
        Err(failure) => {
            writeln!(out, "\nThe stored records could not be listed: {failure}")?;
            return Ok(ExitCode::FAILURE);
        }
    };
    writeln!(
        out,
        "\n-- {} record(s) in your memory store, namespace {NAMESPACE}, newest first --",
        rows.len()
    )?;
    let unread_keys: Vec<&str> = entries
        .iter()
        .filter(|e| !e.read)
        .filter_map(|e| e.record.as_ref().ok().map(|r| r.key.as_str()))
        .collect();
    for (key, value) in rows {
        let shown = match sink {
            Sink::Terminal => show::visible(&value).0,
            Sink::Plain => value,
        };
        let mark = if unread_keys.contains(&key.as_str()) {
            "  [shown above]"
        } else {
            ""
        };
        writeln!(out, "\n== {key}{mark}\n{}", shown.trim_end_matches('\n'))?;
    }
    Ok(ExitCode::SUCCESS)
}

/// The spool's half of `list`: try the store, print the unread records,
/// and mark them read when `clear` allows it (its error is the reason it
/// does not). Returns the entries as they were printed.
fn list_spool(
    out: &mut impl Write,
    spool: &Spool,
    config: &Config,
    sink: Sink,
    clear: Result<(), &str>,
) -> Result<Vec<Entry>> {
    spool.tidy()?;
    let flushed = flush(spool, config, None)?;
    let entries = spool.entries()?;
    let escaped = show::listing(out, &entries, sink)?;
    if escaped > 0 {
        writeln!(
            out,
            "\n{escaped} control character(s) are shown as \\u{{..}} escapes here; \
             the kept copies have the original bytes."
        )?;
    }
    if let Some(reason) = flushed.reason.filter(|_| flushed.waiting > 0) {
        writeln!(out, "\nWhy the store has not taken them: {reason}")?;
    }
    let unread: Vec<&Entry> = entries
        .iter()
        .filter(|e| !e.read && e.record.is_ok())
        .collect();
    if unread.is_empty() {
        return Ok(entries);
    }
    match clear {
        Ok(()) => {
            for entry in &unread {
                spool.mark(&entry.stem, Mark::Read)?;
            }
            writeln!(
                out,
                "\n{} record(s) marked read. Stored copies stay in your memory store, \
                 namespace {NAMESPACE}, until you delete them.",
                unread.len()
            )?;
            let waiting = unread.iter().filter(|e| !e.stored).count();
            if waiting > 0 {
                writeln!(
                    out,
                    "{waiting} of them are not in your memory store yet; they stay in {} \
                     until it takes them.",
                    spool.dir().display()
                )?;
            }
        }
        Err(why) => writeln!(
            out,
            "\nNothing is marked read: {why}. They will be shown again; \
             to mark them read, run `{} --clear`.",
            show::LIST_COMMAND
        )?,
    }
    Ok(entries)
}

fn stored_records(
    socket: &Path,
    deadline: Instant,
    limit: u32,
) -> Result<Vec<(String, String)>, Failure> {
    Session::open(socket, deadline)?.list(limit)
}

fn flush_command(config: &Config) -> Result<ExitCode> {
    let mut out = io::stdout().lock();
    let Some(spool) = Spool::existing(&config.dir)? else {
        writeln!(out, "No floor records are kept here.")?;
        return Ok(ExitCode::SUCCESS);
    };
    spool.tidy()?;
    let flushed = flush(&spool, config, None)?;
    writeln!(
        out,
        "{} record(s) stored now; {} still not in your memory store.",
        flushed.stored, flushed.waiting
    )?;
    if flushed.waiting == 0 {
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(reason) = flushed.reason {
        writeln!(out, "Why: {reason}")?;
    }
    writeln!(
        out,
        "They are kept in {} and tried again on every later turn.",
        spool.dir().display()
    )?;
    Ok(ExitCode::FAILURE)
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn clear_and_keep_cannot_both_be_given() {
        let err = Cli::try_parse_from(["stratum-floor", "list", "--clear", "--keep"])
            .expect_err("a conflict");
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::ArgumentConflict,
            "{err}"
        );
    }
}
