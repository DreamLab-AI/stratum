//! A thin driver for the tmux command line.
//!
//! Every call names the private server's socket with `-S` and removes
//! `TMUX` and `TMUX_PANE` from the child's environment, so nothing here can
//! resolve against another tmux server, whichever shell it is run from.
//!
//! tmux is given argument vectors, never a shell string. Two things in
//! tmux's own handling of arguments still need care, both measured on
//! tmux 3.8:
//!
//! - An argument that ends in `;` is read as a command separator. Every
//!   argument goes through [`escape`], which writes that `;` as `\;`.
//!   Arguments that end in a backslash and `;` are refused earlier
//!   ([`crate::declare::passable`]), because tmux versions disagree on them.
//! - A command of exactly one argument is handed to a shell (`sh -c`). A
//!   tab's command is therefore never passed as one argument
//!   ([`exec_vector`]).
//!
//! Text for `send` does not pass through tmux's argument parser at all: it
//! goes to `load-buffer` on standard input and is pasted from a buffer of
//! its own.
//!
//! This module has no call that ends a window, a pane, a session or the
//! server.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{anyhow, bail, Context, Result};

use crate::declare::{valid_slug, OnExit, Tab};
use crate::plan::{Observed, Pane, Window};

/// Window option: this window was created by Stratum. The attach script's
/// older imperative seeding sets the same option.
const OPT_OWNED: &str = "@stratum-owned";
/// Window option: the slug of the tab this window is.
const OPT_SLUG: &str = "@stratum-slug";
/// Window option: the fingerprint of the declaration the tab started from.
const OPT_FINGERPRINT: &str = "@stratum-fp";
/// Session option: the slugs created in this session, space-separated.
const OPT_SEEDED: &str = "@stratum-seeded";

/// Fields of one `list-panes` line, tab-separated. The window name is last
/// because it is the one field a member can put anything into.
const PANE_FORMAT: &str = "#{window_id}\t#{window_index}\t#{window_active}\t#{@stratum-slug}\t\
#{@stratum-fp}\t#{pane_id}\t#{pane_dead}\t#{pane_dead_status}\t#{pane_active}\t\
#{pane_current_command}\t#{window_name}";

/// Number of fields in [`PANE_FORMAT`].
const PANE_FIELDS: usize = 11;

/// Per-process counter for paste-buffer names.
static BUFFER_SEQ: AtomicU64 = AtomicU64::new(0);

/// One tmux command line: a command, its arguments, and any commands
/// chained after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line(Vec<String>);

impl Line {
    /// Starts a line with a tmux command name.
    pub(crate) fn new(command: &str) -> Self {
        Self(vec![command.to_owned()])
    }

    /// Adds one argument, escaped so that tmux receives it as written.
    #[must_use]
    pub(crate) fn arg(mut self, arg: impl AsRef<str>) -> Self {
        self.0.push(escape(arg.as_ref()));
        self
    }

    /// Chains another tmux command, run after the first in the same call.
    #[must_use]
    pub(crate) fn then(mut self, command: &str) -> Self {
        self.0.push(";".to_owned());
        self.0.push(command.to_owned());
        self
    }

    /// The arguments as tmux will be given them.
    pub(crate) fn args(&self) -> &[String] {
        &self.0
    }
}

/// Writes a trailing `;` as `\;`, which tmux reads back as a literal `;`.
/// Any other argument is returned unchanged.
pub(crate) fn escape(arg: &str) -> String {
    match arg.strip_suffix(';') {
        Some(head) => format!("{head}\\;"),
        None => arg.to_owned(),
    }
}

/// The vector tmux is given for a tab's command. tmux runs a command of one
/// argument through a shell, which would parse it; a fixed `sh` script that
/// `exec`s its own `$0` runs that one argument as a program name instead.
pub(crate) fn exec_vector(command: &[String]) -> Vec<String> {
    match command {
        [only] => vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "exec \"$0\"".to_owned(),
            only.clone(),
        ],
        many => many.to_vec(),
    }
}

/// What a tab is started with.
#[derive(Debug)]
pub(crate) struct Spawn<'a> {
    /// The declared tab.
    pub(crate) tab: &'a Tab,
    /// The command, already through [`exec_vector`].
    pub(crate) argv: &'a [String],
    /// Variables set in the tab's environment, name and value.
    pub(crate) env: &'a [(String, String)],
}

/// The private tmux server of one workspace.
#[derive(Debug, Clone)]
pub(crate) struct Tmux {
    socket: PathBuf,
    config: Option<PathBuf>,
}

impl Tmux {
    /// A driver for the server at `socket`. `config` is read by tmux only
    /// when a call starts the server.
    pub(crate) fn new(socket: PathBuf, config: Option<PathBuf>) -> Self {
        Self { socket, config }
    }

    /// The socket this driver talks to.
    pub(crate) fn socket(&self) -> &Path {
        &self.socket
    }

    fn command(&self) -> Command {
        let mut command = Command::new("tmux");
        // `-u` keeps the listing's tab separators: under a C locale tmux
        // otherwise rewrites them to underscores.
        command.arg("-u").arg("-S").arg(&self.socket);
        if let Some(config) = &self.config {
            command.arg("-f").arg(config);
        }
        command.env_remove("TMUX").env_remove("TMUX_PANE");
        command
    }

    fn run(&self, line: &Line) -> Result<String> {
        let output = self
            .command()
            .args(line.args())
            .stdin(Stdio::null())
            .output()
            .context("could not run tmux")?;
        if !output.status.success() {
            bail!(
                "tmux {}: {}",
                line.args()[0],
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn run_stdin(&self, line: &Line, input: &[u8]) -> Result<()> {
        let mut child = self
            .command()
            .args(line.args())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("could not run tmux")?;
        child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("tmux has no standard input"))?
            .write_all(input)
            .context("could not write to tmux")?;
        let output = child
            .wait_with_output()
            .context("could not wait for tmux")?;
        if !output.status.success() {
            bail!(
                "tmux {}: {}",
                line.args()[0],
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(())
    }

    /// The session as it is, or `None` when there is no server or no
    /// session of that name.
    ///
    /// # Errors
    ///
    /// Fails when tmux cannot be run or answers with something other than
    /// "not there".
    pub(crate) fn observe(&self, session: &str) -> Result<Option<Observed>> {
        let exact = format!("={session}");
        if let Err(error) = self.run(&Line::new("has-session").arg("-t").arg(&exact)) {
            let text = error.to_string();
            let absent = [
                "no server running",
                "can't find session",
                "error connecting",
            ]
            .iter()
            .any(|needle| text.contains(needle));
            return if absent { Ok(None) } else { Err(error) };
        }
        let listing = self.run(
            &Line::new("list-panes")
                .arg("-s")
                .arg("-t")
                .arg(&exact)
                .arg("-F")
                .arg(PANE_FORMAT),
        )?;
        let seeded = self.run(
            &Line::new("display-message")
                .arg("-p")
                .arg("-t")
                .arg(format!("={session}:"))
                .arg(format!("#{{{OPT_SEEDED}}}")),
        )?;
        Ok(Some(Observed {
            windows: parse_panes(&listing),
            seeded: seeded
                .split_whitespace()
                .filter(|slug| valid_slug(slug))
                .map(str::to_owned)
                .collect(),
        }))
    }

    /// Creates the session with `spawn` as its first window and returns
    /// that window's index.
    ///
    /// # Errors
    ///
    /// Fails when tmux refuses, for instance because the session exists.
    pub(crate) fn new_session(&self, session: &str, spawn: &Spawn<'_>) -> Result<u32> {
        let line = Line::new("new-session")
            .arg("-d")
            .arg("-s")
            .arg(session)
            .arg("-P")
            .arg("-F")
            .arg("#{window_index}");
        let line = mark(start(line, spawn), &format!("={session}:"), spawn.tab);
        let printed = self.run(&line)?;
        printed.trim().parse().with_context(|| {
            format!("tmux gave no index for the new session's window: {printed:?}")
        })
    }

    /// Opens a window for `spawn` at `index`, without selecting it.
    ///
    /// # Errors
    ///
    /// Fails when tmux refuses, for instance because the index is in use.
    pub(crate) fn new_window(&self, session: &str, index: u32, spawn: &Spawn<'_>) -> Result<()> {
        let target = format!("={session}:{index}");
        let line = Line::new("new-window").arg("-d").arg("-t").arg(&target);
        self.run(&mark(start(line, spawn), &target, spawn.tab))
            .map(drop)
    }

    /// Starts `spawn` in a pane whose command has exited. tmux is not asked
    /// to end a running command (`-k` is never passed), so it refuses a
    /// pane that is still running.
    ///
    /// # Errors
    ///
    /// Fails when the pane is running or gone.
    pub(crate) fn respawn(&self, pane: &str, spawn: &Spawn<'_>) -> Result<()> {
        let line = Line::new("respawn-pane").arg("-t").arg(pane);
        let line = start_at(line, spawn)
            .then("set-option")
            .arg("-w")
            .arg("-t")
            .arg(pane)
            .arg(OPT_FINGERPRINT)
            .arg(spawn.tab.fingerprint());
        self.run(&line).map(drop)
    }

    /// Records the slugs created in this session.
    ///
    /// # Errors
    ///
    /// Fails when tmux refuses.
    pub(crate) fn set_seeded(&self, session: &str, seeded: &BTreeSet<String>) -> Result<()> {
        let value = seeded
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        self.run(
            &Line::new("set-option")
                .arg("-t")
                .arg(format!("={session}:"))
                .arg(OPT_SEEDED)
                .arg(value),
        )
        .map(drop)
    }

    /// Makes a window its session's current window.
    ///
    /// # Errors
    ///
    /// Fails when the window is gone.
    pub(crate) fn select(&self, window: &str) -> Result<()> {
        self.run(&Line::new("select-window").arg("-t").arg(window))
            .map(drop)
    }

    /// Exchanges the positions of two windows. Neither is ended. Which
    /// window is current afterwards depends on which of the two was
    /// (measured on tmux 3.8), so the caller selects the member's current
    /// window again.
    ///
    /// # Errors
    ///
    /// Fails when either window is gone.
    pub(crate) fn swap(&self, first: &str, second: &str) -> Result<()> {
        self.run(
            &Line::new("swap-window")
                .arg("-d")
                .arg("-s")
                .arg(first)
                .arg("-t")
                .arg(second),
        )
        .map(drop)
    }

    /// Pastes `text` into a pane exactly as given. It is loaded from
    /// standard input into a buffer of its own name (never the default
    /// buffer, which is the member's clipboard) and pasted with `-r`, so a
    /// newline stays a newline, and `-p`, so a program that asked for
    /// bracketed paste gets one paste. `-d` removes the buffer.
    ///
    /// # Errors
    ///
    /// Fails when the pane is gone or tmux refuses the buffer.
    pub(crate) fn paste(&self, pane: &str, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let buffer = format!(
            "stratum-send-{}-{}",
            std::process::id(),
            BUFFER_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        self.run_stdin(
            &Line::new("load-buffer").arg("-b").arg(&buffer).arg("-"),
            text.as_bytes(),
        )?;
        let pasted = self.run(
            &Line::new("paste-buffer")
                .arg("-d")
                .arg("-r")
                .arg("-p")
                .arg("-b")
                .arg(&buffer)
                .arg("-t")
                .arg(pane),
        );
        if pasted.is_err() {
            // The paste did not consume the buffer; do not leave the text
            // in the server.
            let _ = self.run(&Line::new("delete-buffer").arg("-b").arg(&buffer));
        }
        pasted.map(drop)
    }

    /// Presses Enter in a pane.
    ///
    /// # Errors
    ///
    /// Fails when the pane is gone.
    pub(crate) fn enter(&self, pane: &str) -> Result<()> {
        self.run(&Line::new("send-keys").arg("-t").arg(pane).arg("Enter"))
            .map(drop)
    }
}

/// Adds the name, directory, environment and command of a new window.
fn start(line: Line, spawn: &Spawn<'_>) -> Line {
    start_at(line.arg("-n").arg(&spawn.tab.name), spawn)
}

/// Adds the directory, environment and command.
fn start_at(line: Line, spawn: &Spawn<'_>) -> Line {
    let mut line = line.arg("-c").arg(&spawn.tab.cwd);
    for (name, value) in spawn.env {
        line = line.arg("-e").arg(format!("{name}={value}"));
    }
    line = line.arg("--");
    for arg in spawn.argv {
        line = line.arg(arg);
    }
    line
}

/// Chains the options that mark a new window as a tab. They are set in the
/// same tmux call as the creation, so a command that exits at once still
/// leaves a marked window when it restarts on exit.
fn mark(line: Line, target: &str, tab: &Tab) -> Line {
    let mut options: Vec<(&str, String)> = Vec::new();
    if tab.on_exit == OnExit::Restart {
        options.push(("remain-on-exit", "on".to_owned()));
    }
    options.push((OPT_OWNED, "1".to_owned()));
    options.push((OPT_SLUG, tab.slug.clone()));
    options.push((OPT_FINGERPRINT, tab.fingerprint()));
    options.into_iter().fold(line, |line, (option, value)| {
        line.then("set-option")
            .arg("-w")
            .arg("-t")
            .arg(target)
            .arg(option)
            .arg(value)
    })
}

/// Whether `text` is a tmux identifier: `sigil` and digits.
fn is_id(text: &str, sigil: char) -> bool {
    text.strip_prefix(sigil)
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Groups `list-panes` lines into windows, by index. A line that is not in
/// [`PANE_FORMAT`] is skipped; a slug that is not a slug is read as none.
pub(crate) fn parse_panes(listing: &str) -> Vec<Window> {
    let mut windows: Vec<Window> = Vec::new();
    for line in listing.lines() {
        let fields: Vec<&str> = line.splitn(PANE_FIELDS, '\t').collect();
        let [window_id, index, window_active, slug, fingerprint, pane_id, dead, status, pane_active, command, name] =
            fields[..]
        else {
            continue;
        };
        let Ok(index) = index.parse::<u32>() else {
            continue;
        };
        if !is_id(window_id, '@') || !is_id(pane_id, '%') {
            continue;
        }
        let pane = Pane {
            id: pane_id.to_owned(),
            dead: dead == "1",
            status: status.parse().ok(),
            active: pane_active == "1",
            command: command.to_owned(),
        };
        if let Some(window) = windows.iter_mut().find(|w| w.id == window_id) {
            window.panes.push(pane);
            continue;
        }
        windows.push(Window {
            id: window_id.to_owned(),
            index,
            name: name.to_owned(),
            active: window_active == "1",
            slug: Some(slug).filter(|s| valid_slug(s)).map(str::to_owned),
            fingerprint: Some(fingerprint)
                .filter(|f| !f.is_empty())
                .map(str::to_owned),
            panes: vec![pane],
        });
    }
    windows.sort_by_key(|window| window.index);
    windows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::declare::resolve;

    #[test]
    fn t15_a_trailing_semicolon_is_escaped_and_nothing_else_is_touched() {
        for (given, want) in [
            ("ls;", "ls\\;"),
            (";", "\\;"),
            ("a;b", "a;b"),
            ("", ""),
            ("$(x) `y` #{z} 'q' \"r\"", "$(x) `y` #{z} 'q' \"r\""),
            ("-t", "-t"),
        ] {
            assert_eq!(escape(given), want, "escape({given:?})");
        }
    }

    #[test]
    fn t15_only_then_adds_a_separator() {
        let line = Line::new("new-window")
            .arg(";")
            .arg("x;")
            .then("set-option")
            .arg("v");
        assert_eq!(
            line.args(),
            ["new-window", "\\;", "x\\;", ";", "set-option", "v"],
            "an argument can never become a separator"
        );
    }

    #[test]
    fn t15_a_one_argument_command_is_never_given_to_tmux_alone() {
        let one = exec_vector(&["echo hi; id".to_owned()]);
        assert_eq!(
            one,
            ["/bin/sh", "-c", "exec \"$0\"", "echo hi; id"],
            "wrapped"
        );
        let two = exec_vector(&["sleep".to_owned(), "1".to_owned()]);
        assert_eq!(two, ["sleep", "1"], "left as it is");
    }

    #[test]
    fn a_new_window_line_marks_the_tab_in_the_same_call() {
        let node = "schema = \"stratum-sessions/1\"\n[[sessions.tabs]]\nslug = \"mon\"\nname = \"Mon\"\ncommand = [\"top\", \"x;\"]\non_exit = \"restart\"\ncwd = \"/w\"\n";
        let declaration = resolve(node, None).expect("valid").declaration;
        let tab = &declaration.tabs[0];
        let argv = tab.command.clone().expect("command");
        let env = [("K".to_owned(), "v;".to_owned())];
        let spawn = Spawn {
            tab,
            argv: &argv,
            env: &env,
        };
        let line = mark(
            start(
                Line::new("new-window").arg("-d").arg("-t").arg("=main:3"),
                &spawn,
            ),
            "=main:3",
            tab,
        );
        let fp = tab.fingerprint();
        let want: Vec<&str> = vec![
            "new-window",
            "-d",
            "-t",
            "=main:3",
            "-n",
            "Mon",
            "-c",
            "/w",
            "-e",
            "K=v\\;",
            "--",
            "top",
            "x\\;",
            ";",
            "set-option",
            "-w",
            "-t",
            "=main:3",
            "remain-on-exit",
            "on",
            ";",
            "set-option",
            "-w",
            "-t",
            "=main:3",
            "@stratum-owned",
            "1",
            ";",
            "set-option",
            "-w",
            "-t",
            "=main:3",
            "@stratum-slug",
            "mon",
            ";",
            "set-option",
            "-w",
            "-t",
            "=main:3",
            "@stratum-fp",
            &fp,
        ];
        assert_eq!(line.args(), want, "the whole line");
    }

    #[test]
    fn every_call_names_the_socket_and_drops_the_callers_tmux() {
        let tmux = Tmux::new("/run/x/t.sock".into(), Some("/etc/t.conf".into()));
        let command = tmux.command();
        let args: Vec<String> = command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            ["-u", "-S", "/run/x/t.sock", "-f", "/etc/t.conf"],
            "fixed prefix"
        );
        let removed: Vec<String> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            removed,
            ["TMUX", "TMUX_PANE"],
            "TMUX and TMUX_PANE are removed"
        );
    }

    #[test]
    fn a_listing_is_grouped_into_windows_by_index() {
        let listing = "@2\t1\t0\talpha\tabc\t%5\t0\t\t1\tfish\talpha\n\
                       @0\t0\t1\tsystem\tdef\t%0\t1\t7\t1\ttop\tSystem\n\
                       @2\t1\t0\talpha\tabc\t%6\t0\t\t0\tvim\talpha\n\
                       @4\t3\t0\t\t\t%8\t0\t\t1\tbash\tmy\ttab\n\
                       @9\t4\t0\tNot A Slug\t\t%9\t0\t\t1\tsh\tx\n\
                       garbage\n\
                       @x\t5\t0\t\t\t%1\t0\t\t1\tsh\tbad id\n";
        let windows = parse_panes(listing);
        let summary: Vec<(u32, &str, Option<&str>, usize)> = windows
            .iter()
            .map(|w| (w.index, w.name.as_str(), w.slug.as_deref(), w.panes.len()))
            .collect();
        assert_eq!(
            summary,
            [
                (0, "System", Some("system"), 1),
                (1, "alpha", Some("alpha"), 2),
                (3, "my\ttab", None, 1),
                (4, "x", None, 1),
            ],
            "sorted by index; a tab in a name is kept; a bad slug is none; bad lines are skipped"
        );
        assert!(windows[0].exited(), "the dead pane makes System exited");
        assert_eq!(windows[0].panes[0].status, Some(7), "exit status read");
        assert_eq!(
            windows[1].target_pane().map(|p| p.id.as_str()),
            Some("%5"),
            "the active pane is the target"
        );
    }
}
