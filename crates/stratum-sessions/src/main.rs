//! `stratum-sessions`: the declared tmux tabs of a Stratum workspace.
//!
//! A workspace has one private tmux server. Which tabs it opens is declared,
//! not scripted: the node ships a default (`/etc/stratum/sessions.toml`, and
//! the same text built into this binary), and the member may keep a file of
//! their own in persistent storage that reorders, disables and adds tabs
//! ([`declare`]). This binary reconciles the server to that declaration.
//! The contract is `docs/expectations/step-4b-sessions.md` (cases T1 to
//! T31; T27 to T31 need a host).
//!
//! # Commands
//!
//! - `check`: validates both files and prints the merged tabs. Exits 1 on
//!   any error, the member's file included.
//! - `apply`: creates the session and every missing tab, in order, and
//!   starts again a tab that restarts on exit. It never ends a window or
//!   replaces a running command; what it will not fix it reports as drift.
//!   `--reorder` swaps declared tabs into declared order; `--reopen` opens
//!   again a tab the member closed.
//! - `list` (`--json`): every declared tab and every other window.
//! - `send <slug> <text>`: pastes text into a tab and presses Enter.
//! - `pick`: a numbered list on a terminal; a number selects that window.
//!
//! # What an apply cannot do
//!
//! [`plan`] has no step that ends anything and [`tmux`] has no call that
//! does. A member's file that is refused does not stop an attach: the
//! node's default is applied and the refusal is reported.

mod declare;
mod pick;
mod plan;
mod tmux;

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, IsTerminal, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use clap::{Parser, Subcommand};
use serde::Serialize;

use declare::{Declaration, OnExit, Origin, Resolved, Tab, BUILT_IN, MAX_FILE_BYTES};
use plan::{Drift, Observed, Reopen, State, Step, Window};
use tmux::{Spawn, Tmux};

/// The most bytes `send` pastes in one call. A megabyte is far above a
/// prompt and keeps a mistaken redirect from filling the tmux server.
const SEND_MAX_BYTES: usize = 1024 * 1024;

/// The tmux configuration read when a call starts the server, if present
/// and no other is named.
const DEFAULT_CONFIG: &str = "/etc/stratum/tmux.conf";

/// The declared tmux tabs of a Stratum workspace: check the declaration,
/// reconcile the private tmux server to it, list, send and pick.
#[derive(Debug, Parser)]
#[command(name = "stratum-sessions", version)]
struct Cli {
    /// The node's declaration. When no file is there, the default built
    /// into this binary is used.
    #[arg(
        long,
        global = true,
        env = "STRATUM_SESSIONS_NODE",
        default_value = "/etc/stratum/sessions.toml"
    )]
    node: PathBuf,
    /// The member's own declaration, in persistent storage. Optional.
    #[arg(
        long,
        global = true,
        env = "STRATUM_SESSIONS_MEMBER",
        default_value = "/workspace/.stratum-auth/sessions.toml"
    )]
    member: PathBuf,
    /// The private tmux server's socket.
    #[arg(
        long,
        global = true,
        env = "STRATUM_TMUX_SOCKET",
        default_value = "/run/tmux/stratum.sock"
    )]
    socket: PathBuf,
    /// The tmux session.
    #[arg(long, global = true, env = "STRATUM_SESSION", default_value = "main")]
    session: String,
    /// The tmux configuration read if a call starts the server. Defaults to
    /// /etc/stratum/tmux.conf when that file exists.
    #[arg(long, global = true, env = "STRATUM_TMUX_CONFIG")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Validate the node's and the member's declaration and print the
    /// merged tabs.
    Check,
    /// Create the session and its missing tabs. Never ends a window or
    /// replaces a running command.
    Apply {
        /// Swap the declared tabs into declared order, among the positions
        /// they already hold. Nothing is ended and no other window moves.
        #[arg(long)]
        reorder: bool,
        /// Open again a tab that was created and then closed.
        #[arg(long)]
        reopen: bool,
        /// Print the report as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List every declared tab and every other window.
    List {
        /// Print the listing as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Paste text into a tab's active pane and press Enter.
    Send {
        /// The tab's slug.
        slug: String,
        /// The text, pasted exactly as given. `-` reads it from standard
        /// input.
        text: String,
        /// Do not press Enter after the text.
        #[arg(long)]
        no_enter: bool,
        /// Milliseconds between the text and Enter. Some harnesses read
        /// text and Enter arriving together as a paste and do not submit.
        #[arg(long, default_value_t = 150)]
        pause_ms: u64,
    },
    /// Show a numbered list of windows and select the one chosen. Without a
    /// terminal it prints the list and exits.
    Pick,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(code) => code,
        Err(error) => {
            complain(&format!("{error:#}"));
            ExitCode::FAILURE
        }
    }
}

fn run(cli: &Cli) -> Result<ExitCode> {
    ensure!(
        valid_session(&cli.session),
        "a session name is 1 to 64 letters, digits, `_` or `-`, not starting with `-`"
    );
    let loaded = load(cli)?;
    match &cli.command {
        Cmd::Check => Ok(check(&loaded)),
        Cmd::Apply {
            reorder,
            reopen,
            json,
        } => {
            let options = ApplyOptions {
                reorder: *reorder,
                reopen: if *reopen { Reopen::Yes } else { Reopen::No },
            };
            let report = apply(cli, &loaded, options)?;
            if *json {
                say(&format!("{}\n", serde_json::to_string_pretty(&report)?));
            } else {
                say(&report.render());
            }
            for error in &report.errors {
                complain(error);
            }
            Ok(if report.errors.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        Cmd::List { json } => {
            let tmux = driver(cli);
            let observed = tmux.observe(&cli.session)?;
            let listing = Listing::new(cli, &loaded, observed.as_ref());
            if *json {
                say(&format!("{}\n", serde_json::to_string_pretty(&listing)?));
            } else {
                say(&listing.render());
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Send {
            slug,
            text,
            no_enter,
            pause_ms,
        } => {
            let enter = if *no_enter {
                Enter::Leave
            } else {
                Enter::Press
            };
            send(cli, slug, text, enter, Duration::from_millis(*pause_ms))?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Pick => {
            pick::run(&driver(cli), &cli.session)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// The rule `stratum attach` already holds a session name to.
fn valid_session(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn driver(cli: &Cli) -> Tmux {
    let config = cli
        .config
        .clone()
        .or_else(|| Some(PathBuf::from(DEFAULT_CONFIG)).filter(|path| path.is_file()));
    Tmux::new(cli.socket.clone(), config)
}

/// The declaration and where each half came from.
#[derive(Debug)]
struct Loaded {
    resolved: Resolved,
    /// The node file's path, or `built-in`.
    node: String,
    /// The member file's path, when there is one.
    member: Option<String>,
}

/// Reads a declaration file. `None` when nothing is at the path.
fn read_declaration(path: &Path) -> Result<Option<String>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
    };
    let mut text = String::new();
    file.take(one_past(MAX_FILE_BYTES))
        .read_to_string(&mut text)
        .with_context(|| format!("cannot read {}", path.display()))?;
    Ok(Some(text))
}

fn load(cli: &Cli) -> Result<Loaded> {
    let node_text = read_declaration(&cli.node)?;
    let node = match &node_text {
        Some(_) => cli.node.display().to_string(),
        None => "built-in".to_owned(),
    };
    // A member file that cannot be read is the member's error, like one
    // that cannot be parsed: the node's default still applies.
    let (member_text, unreadable) = match read_declaration(&cli.member) {
        Ok(text) => (text, None),
        Err(error) => (None, Some(format!("{error:#}"))),
    };
    let mut resolved = declare::resolve(
        node_text.as_deref().unwrap_or(BUILT_IN),
        member_text.as_deref(),
    )
    .with_context(|| node.clone())?;
    let member =
        (member_text.is_some() || unreadable.is_some()).then(|| cli.member.display().to_string());
    if resolved.member_error.is_none() {
        resolved.member_error = unreadable;
    }
    Ok(Loaded {
        resolved,
        node,
        member,
    })
}

fn check(loaded: &Loaded) -> ExitCode {
    let declaration = &loaded.resolved.declaration;
    let mut out = format!("node: {}\n", loaded.node);
    let _ = match (&loaded.member, &loaded.resolved.member_error) {
        (Some(path), None) => writeln!(out, "member: {path}"),
        (Some(path), Some(_)) => {
            writeln!(out, "member: {path} (refused; the node's default stands)")
        }
        (None, _) => writeln!(out, "member: none"),
    };
    for (position, tab) in declaration.tabs.iter().enumerate() {
        let _ = writeln!(
            out,
            "{position:>3}  {:<16} {:<16} {:<7} {:<8} {}",
            tab.slug,
            tab.name,
            origin_word(tab.origin),
            on_exit_word(tab.on_exit),
            command_word(tab)
        );
    }
    if !declaration.disabled.is_empty() {
        let _ = writeln!(out, "disabled: {}", declaration.disabled.join(", "));
    }
    for note in &declaration.notes {
        let _ = writeln!(out, "note: {note}");
    }
    if let Some(error) = &loaded.resolved.member_error {
        say(&out);
        complain(&format!("the member's declaration is refused: {error}"));
        return ExitCode::FAILURE;
    }
    let _ = writeln!(out, "ok: {} tabs", declaration.tabs.len());
    say(&out);
    ExitCode::SUCCESS
}

/// Writes to standard output. A reader that has gone away is not an error.
fn say(text: &str) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

/// Writes one line to standard error, under the program's name.
fn complain(text: &str) {
    let _ = writeln!(io::stderr(), "stratum-sessions: {text}");
}

/// A read limit one byte past `bytes`: enough to know a file is over it.
fn one_past(bytes: usize) -> u64 {
    u64::try_from(bytes).unwrap_or(u64::MAX).saturating_add(1)
}

fn origin_word(origin: Origin) -> &'static str {
    match origin {
        Origin::Node => "node",
        Origin::Member => "member",
    }
}

fn on_exit_word(on_exit: OnExit) -> &'static str {
    match on_exit {
        OnExit::Leave => "leave",
        OnExit::Restart => "restart",
    }
}

fn command_word(tab: &Tab) -> String {
    match &tab.command {
        None => "(default shell)".to_owned(),
        Some(command) => one_line(&command.join(" "), 60),
    }
}

/// `text` on one line, control characters shown as spaces, cut at `max`
/// characters.
fn one_line(text: &str, max: usize) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if flat.chars().count() <= max {
        flat
    } else {
        let head: String = flat.chars().take(max.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

/// The workspace's default shell: fish when installed, else bash. The
/// attach script's imperative seeding uses the same rule.
fn default_shell() -> String {
    use std::os::unix::fs::PermissionsExt as _;
    let fish = Path::new("/usr/bin/fish");
    let executable = fs::metadata(fish)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
    if executable {
        "/usr/bin/fish"
    } else {
        "/bin/bash"
    }
    .to_owned()
}

/// The environment a tab is started with: where its own tmux server is,
/// which tab it is, and each variable the declaration names that `apply`
/// has. A name that is unset, or whose value tmux would not pass on as
/// written, is left out with a note; the value is never printed.
fn tab_environment(cli: &Cli, tab: &Tab, notes: &mut Vec<String>) -> Vec<(String, String)> {
    let mut env = vec![
        (
            "STRATUM_TMUX_SOCKET".to_owned(),
            cli.socket.display().to_string(),
        ),
        ("STRATUM_SESSION".to_owned(), cli.session.clone()),
        ("STRATUM_TAB".to_owned(), tab.slug.clone()),
    ];
    for name in &tab.env {
        match std::env::var(name) {
            Ok(value) if declare::passable(&value) => env.push((name.clone(), value)),
            Ok(_) => notes.push(format!(
                "`{}`: {name} ends in a backslash and `;`, which tmux would not pass on as \
                 written; it is not set in the tab",
                tab.slug
            )),
            Err(_) => notes.push(format!(
                "`{}`: {name} is not set in this environment; it is not set in the tab",
                tab.slug
            )),
        }
    }
    env
}

/// What `apply` was asked to do beyond creating what is missing.
#[derive(Debug, Clone, Copy)]
struct ApplyOptions {
    reorder: bool,
    reopen: Reopen,
}

/// One thing `apply` did.
#[derive(Debug, Serialize)]
struct Action {
    /// `created`, `restarted` or `moved`.
    action: &'static str,
    /// The tab.
    slug: String,
}

/// The report of one `apply`.
#[derive(Debug, Serialize)]
struct ApplyReport {
    schema: &'static str,
    /// Whether this run created the session.
    session_created: bool,
    /// What was started or moved, in order.
    actions: Vec<Action>,
    /// What failed. Any entry makes the exit status 1.
    errors: Vec<String>,
    /// The session after the run.
    after: Listing,
}

impl ApplyReport {
    fn render(&self) -> String {
        let mut out = String::new();
        for action in &self.actions {
            let _ = writeln!(out, "{} {}", action.action, action.slug);
        }
        if self.actions.is_empty() && self.errors.is_empty() {
            out.push_str("nothing to do\n");
        }
        out.push_str(&self.after.render());
        out
    }
}

/// What one `apply` has done so far.
#[derive(Debug, Default)]
struct Progress {
    actions: Vec<Action>,
    errors: Vec<String>,
    notes: Vec<String>,
    /// Slugs whose window this run created.
    created: BTreeSet<String>,
    /// The first window's index in a session this run created (tmux's
    /// `base-index`); later windows are counted from it.
    base: Option<u32>,
}

fn apply(cli: &Cli, loaded: &Loaded, options: ApplyOptions) -> Result<ApplyReport> {
    let declaration = &loaded.resolved.declaration;
    let tmux = driver(cli);
    // One apply at a time: two attaches that arrive together would
    // otherwise both see no session and both create every tab.
    let lock_path = PathBuf::from(format!("{}.apply.lock", cli.socket.display()));
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("cannot open the lock {}", lock_path.display()))?;
    lock.lock()
        .with_context(|| format!("cannot lock {}", lock_path.display()))?;

    let before = tmux.observe(&cli.session)?;
    let mut progress = Progress::default();
    start_tabs(
        cli,
        &tmux,
        declaration,
        before.as_ref(),
        options.reopen,
        &mut progress,
    );
    let mut observed = tmux.observe(&cli.session)?;
    if let Some(now) = &observed {
        settle(cli, &tmux, declaration, now, options, &mut progress);
        if !progress.created.is_empty() || options.reorder {
            observed = tmux.observe(&cli.session)?;
        }
    }
    drop(lock);

    let mut after = Listing::new(cli, loaded, observed.as_ref());
    after.notes.extend(progress.notes);
    Ok(ApplyReport {
        schema: "stratum-sessions-apply/1",
        session_created: progress.base.is_some(),
        actions: progress.actions,
        errors: progress.errors,
        after,
    })
}

/// Runs every step of the plan. A step that fails is recorded and the rest
/// still run, so one bad tab does not cost the member the others.
fn start_tabs(
    cli: &Cli,
    tmux: &Tmux,
    declaration: &Declaration,
    before: Option<&Observed>,
    reopen: Reopen,
    progress: &mut Progress,
) {
    let shell = default_shell();
    for step in plan::steps(declaration, before, reopen) {
        let (Step::NewSession { slug } | Step::NewWindow { slug, .. } | Step::Respawn { slug, .. }) =
            &step;
        let Some(tab) = declaration.tab(slug) else {
            continue;
        };
        let argv = tmux::exec_vector(&tab.command.clone().unwrap_or_else(|| vec![shell.clone()]));
        let env = tab_environment(cli, tab, &mut progress.notes);
        let spawn = Spawn {
            tab,
            argv: &argv,
            env: &env,
        };
        let (action, outcome) = match &step {
            Step::NewSession { .. } => (
                "created",
                tmux.new_session(&cli.session, &spawn)
                    .map(|index| progress.base = Some(index)),
            ),
            Step::NewWindow { index, .. } => {
                let index = match (before, progress.base) {
                    (Some(_), _) => *index,
                    (None, Some(base)) => base + index,
                    // The session could not be created; a window has
                    // nowhere to go, and the first error says why.
                    (None, None) => continue,
                };
                ("created", tmux.new_window(&cli.session, index, &spawn))
            }
            Step::Respawn { pane, .. } => ("restarted", tmux.respawn(pane, &spawn)),
        };
        match outcome {
            Ok(()) => {
                if action == "created" {
                    progress.created.insert(slug.clone());
                }
                progress.actions.push(Action {
                    action,
                    slug: slug.clone(),
                });
            }
            Err(error) => progress.errors.push(format!("`{slug}`: {error:#}")),
        }
    }
}

/// After the tabs are started: records which were created, focuses a new
/// session's tab, and swaps tabs into order when asked.
fn settle(
    cli: &Cli,
    tmux: &Tmux,
    declaration: &Declaration,
    now: &Observed,
    options: ApplyOptions,
    progress: &mut Progress,
) {
    if !progress.created.is_empty() {
        let seeded: BTreeSet<String> = now.seeded.union(&progress.created).cloned().collect();
        if let Err(error) = tmux.set_seeded(&cli.session, &seeded) {
            progress.errors.push(format!("{error:#}"));
        }
    }
    // Only a session this run created is focused: a later apply must not
    // move the member's view.
    if progress.base.is_some() {
        let focus = declaration
            .focus
            .as_deref()
            .and_then(|slug| now.window(slug))
            .or_else(|| now.windows.first());
        if let Some(Err(error)) = focus.map(|window| tmux.select(&window.id)) {
            progress.errors.push(format!("{error:#}"));
        }
    }
    if options.reorder {
        let swaps = plan::reorder(declaration, now);
        let current = now.windows.iter().find(|window| window.active);
        for swap in &swaps {
            if let Err(error) = tmux.swap(&swap.wanted, &swap.there) {
                progress.errors.push(format!("{error:#}"));
                break;
            }
            let slug = now
                .windows
                .iter()
                .find(|window| window.id == swap.wanted)
                .and_then(|window| window.slug.clone())
                .unwrap_or_default();
            progress.actions.push(Action {
                action: "moved",
                slug,
            });
        }
        // A swap can leave another window current; the member's view stays
        // on the window it was on.
        if let (false, Some(window)) = (swaps.is_empty(), current) {
            if let Err(error) = tmux.select(&window.id) {
                progress.errors.push(format!("{error:#}"));
            }
        }
    }
}

/// One declared tab in a listing.
#[derive(Debug, Serialize)]
struct TabRow {
    slug: String,
    name: String,
    origin: Origin,
    on_exit: OnExit,
    state: State,
    /// The window's index, when the tab is open.
    index: Option<u32>,
    /// Whether it is the session's current window.
    active: bool,
    /// The command running in its target pane now.
    running: Option<String>,
    /// The exit status of an exited tab, when tmux gives one.
    exit_status: Option<i32>,
}

/// A window that is not an enabled declared tab.
#[derive(Debug, Serialize)]
struct OtherRow {
    index: u32,
    name: String,
    /// The slug it carries, when `apply` once made it.
    slug: Option<String>,
    active: bool,
    running: Option<String>,
}

/// The session set against the declaration.
#[derive(Debug, Serialize)]
struct Listing {
    schema: &'static str,
    session: String,
    socket: String,
    /// Whether the session exists.
    running: bool,
    /// The node declaration's path, or `built-in`.
    node: String,
    /// The member declaration's path, when there is one.
    member: Option<String>,
    /// Why the member's declaration was refused, when it was.
    member_error: Option<String>,
    /// The declared tabs, in declared order.
    tabs: Vec<TabRow>,
    /// Every other window, by index.
    windows: Vec<OtherRow>,
    /// Slugs of disabled tabs.
    disabled: Vec<String>,
    /// Differences `apply` does not fix.
    drift: Vec<Drift>,
    notes: Vec<String>,
}

fn running_in(window: &Window) -> Option<String> {
    window.target_pane().map(|pane| pane.command.clone())
}

impl Listing {
    fn new(cli: &Cli, loaded: &Loaded, observed: Option<&Observed>) -> Self {
        let declaration: &Declaration = &loaded.resolved.declaration;
        let tabs = declaration
            .tabs
            .iter()
            .map(|tab| {
                let window = observed.and_then(|o| o.window(&tab.slug));
                TabRow {
                    slug: tab.slug.clone(),
                    name: tab.name.clone(),
                    origin: tab.origin,
                    on_exit: tab.on_exit,
                    state: plan::state(tab, observed),
                    index: window.map(|w| w.index),
                    active: window.is_some_and(|w| w.active),
                    running: window.and_then(running_in),
                    exit_status: window
                        .filter(|w| w.exited())
                        .and_then(|w| w.panes.first())
                        .and_then(|pane| pane.status),
                }
            })
            .collect();
        let mut tab_windows: BTreeSet<&str> = BTreeSet::new();
        if let Some(observed) = observed {
            for tab in &declaration.tabs {
                if let Some(window) = observed.window(&tab.slug) {
                    tab_windows.insert(&window.id);
                }
            }
        }
        let windows = observed
            .map(|o| o.windows.as_slice())
            .unwrap_or_default()
            .iter()
            .filter(|window| !tab_windows.contains(window.id.as_str()))
            .map(|window| OtherRow {
                index: window.index,
                name: window.name.clone(),
                slug: window.slug.clone(),
                active: window.active,
                running: running_in(window),
            })
            .collect();
        Self {
            schema: "stratum-sessions-list/1",
            session: cli.session.clone(),
            socket: cli.socket.display().to_string(),
            running: observed.is_some(),
            node: loaded.node.clone(),
            member: loaded.member.clone(),
            member_error: loaded.resolved.member_error.clone(),
            tabs,
            windows,
            disabled: declaration.disabled.clone(),
            drift: observed
                .map(|o| plan::drift(declaration, o))
                .unwrap_or_default(),
            notes: declaration.notes.clone(),
        }
    }

    /// The listing for a person. Names and commands that tmux reports are
    /// printed with control characters replaced.
    fn render(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "session {} on {}{}",
            self.session,
            self.socket,
            if self.running { "" } else { " (not running)" }
        );
        let _ = writeln!(
            out,
            "{:>3}  {:<16} {:<16} {:<8} {:<7} {:<8} RUNNING",
            "IDX", "SLUG", "NAME", "STATE", "FROM", "ON-EXIT"
        );
        for tab in &self.tabs {
            let state = match tab.state {
                State::Running => "running",
                State::Exited => "exited",
                State::Missing => "missing",
                State::Closed => "closed",
            };
            let _ = writeln!(
                out,
                "{:>3}{} {:<16} {:<16} {:<8} {:<7} {:<8} {}",
                tab.index.map_or_else(|| "-".to_owned(), |i| i.to_string()),
                if tab.active { "*" } else { " " },
                tab.slug,
                tab.name,
                state,
                origin_word(tab.origin),
                on_exit_word(tab.on_exit),
                tab.running
                    .as_deref()
                    .map_or_else(|| "-".to_owned(), |c| one_line(c, 40)),
            );
        }
        for window in &self.windows {
            let _ = writeln!(
                out,
                "{:>3}{} {:<16} {:<16} {:<8} {:<7} {:<8} {}",
                window.index,
                if window.active { "*" } else { " " },
                window.slug.as_deref().unwrap_or("-"),
                one_line(&window.name, 16),
                "open",
                if window.slug.is_some() {
                    "old"
                } else {
                    "yours"
                },
                "-",
                window
                    .running
                    .as_deref()
                    .map_or_else(|| "-".to_owned(), |c| one_line(c, 40)),
            );
        }
        if !self.disabled.is_empty() {
            let _ = writeln!(out, "disabled: {}", self.disabled.join(", "));
        }
        if let Some(error) = &self.member_error {
            let _ = writeln!(
                out,
                "member declaration refused, the node's default stands: {error}"
            );
        }
        for drift in &self.drift {
            let _ = writeln!(out, "drift: {}", drift.detail);
        }
        for note in &self.notes {
            let _ = writeln!(out, "note: {note}");
        }
        out
    }
}

/// Whether `send` presses Enter after the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Enter {
    /// Press it.
    Press,
    /// Leave the text unsubmitted.
    Leave,
}

fn send(cli: &Cli, slug: &str, text: &str, enter: Enter, pause: Duration) -> Result<()> {
    ensure!(declare::valid_slug(slug), "that is not a tab slug");
    let text = if text == "-" {
        let mut input = String::new();
        io::stdin()
            .take(one_past(SEND_MAX_BYTES))
            .read_to_string(&mut input)
            .context("cannot read the text from standard input")?;
        input
    } else {
        text.to_owned()
    };
    ensure!(
        text.len() <= SEND_MAX_BYTES,
        "the text is over {SEND_MAX_BYTES} bytes"
    );
    let tmux = driver(cli);
    let Some(observed) = tmux.observe(&cli.session)? else {
        bail!(
            "session `{}` is not running on {}",
            cli.session,
            tmux.socket().display()
        );
    };
    let Some(window) = observed.window(slug) else {
        let open: Vec<&str> = observed
            .windows
            .iter()
            .filter_map(|w| w.slug.as_deref())
            .collect();
        bail!(
            "no open tab has the slug `{slug}`; open tabs: {}",
            open.join(", ")
        );
    };
    let Some(pane) = window.target_pane().filter(|pane| !pane.dead) else {
        bail!("tab `{slug}` has exited; nothing is running to receive the text");
    };
    tmux.paste(&pane.id, &text)?;
    if enter == Enter::Press {
        thread::sleep(pause);
        tmux.enter(&pane.id)?;
    }
    Ok(())
}

/// Whether standard input and output are both a terminal, which `pick`
/// needs to ask a question.
fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}
