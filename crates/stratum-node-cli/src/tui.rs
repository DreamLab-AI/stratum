//! Read-only operator terminal UI (`stratum tui`, guided deployment slice G4).
//!
//! Built behind the default-on `tui` Cargo feature (TU1). Every screen calls
//! the shared read-only view functions in [`crate::views`] (TU6) and passes
//! every node-supplied string through [`safe_text`] (TU23) before it reaches a
//! `ratatui` `Span`.

use std::fs::{self, File};
use std::io::{self, IsTerminal as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::cursor::Show;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use stratum_node_core::DidNostr;

use crate::error::CliError;
use crate::exit;
use crate::output::sanitize;
use crate::private_file::{self, ModePolicy, PrivateFileError};
use crate::redact::redact;
use crate::session::Session;
use crate::ssh::Tunnel;
use crate::url::LoopbackUrl;
use crate::views::{
    audit_tail_lines, backup_list_lines, checkpoint_lines, invitation_list_lines,
    member_list_lines, peer_list_lines, status_lines, workspace_slot_lines,
};
use crate::wire::Readyz;

/// Minimum terminal dimensions (TU4).
pub(crate) const MIN_WIDTH: u16 = 80;
/// Minimum terminal height (TU4).
pub(crate) const MIN_HEIGHT: u16 = 24;

/// How often the Status and Audit views refresh automatically.
const STATUS_REFRESH: Duration = Duration::from_secs(5);

/// Maximum character width for a single sanitized display string (TU23).
const MAX_LINE_CHARS: usize = 512;

/// Maximum size of the `known-nodes` file (64 KiB).
const MAX_KNOWN_NODES_BYTES: usize = 64 * 1024;

/// Maximum number of audit tail records retained in memory in the TUI.
const MAX_AUDIT_TAIL_LINES: usize = 500;

/// Options for [`Session::tui`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct TuiOptions {
    /// Optional SSH destination (`user@host` or SSH config alias) to reach a
    /// loopback-only node over a private Unix socket forward (TU10).
    pub ssh: Option<String>,
    /// Remote loopback admin port forwarded when `ssh` is set (default 7460).
    pub admin_port: u16,
    /// Expected node DID to pin before any signed request (TU11).
    pub expect_node: Option<DidNostr>,
    /// Optional path to write redacted request debug lines (TU13). None by default.
    pub debug_log: Option<PathBuf>,
    /// Optional `ssh` program override (library/testing only).
    pub ssh_program: Option<PathBuf>,
}

impl Default for TuiOptions {
    fn default() -> Self {
        Self {
            ssh: None,
            admin_port: 7460,
            expect_node: None,
            debug_log: None,
            ssh_program: None,
        }
    }
}

/// The eight read-only screens of G4 (TU20, TU21, TU22).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    Status,
    Members,
    Invitations,
    Backups,
    Federation,
    Workspace,
    Audit,
    Upgrade,
}

impl Screen {
    pub(crate) const ALL: [Self; 8] = [
        Self::Status,
        Self::Members,
        Self::Invitations,
        Self::Backups,
        Self::Federation,
        Self::Workspace,
        Self::Audit,
        Self::Upgrade,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Status => "1:Status",
            Self::Members => "2:Members",
            Self::Invitations => "3:Invites",
            Self::Backups => "4:Backups",
            Self::Federation => "5:Federation",
            Self::Workspace => "6:Workspace",
            Self::Audit => "7:Audit",
            Self::Upgrade => "8:Upgrade",
        }
    }

    pub(crate) const fn title(self) -> &'static str {
        match self {
            Self::Status => "Status",
            Self::Members => "Members",
            Self::Invitations => "Invitations",
            Self::Backups => "Backups",
            Self::Federation => "Federation",
            Self::Workspace => "Workspace Slots",
            Self::Audit => "Audit Checkpoint",
            Self::Upgrade => "Upgrade State",
        }
    }

    pub(crate) const fn next(self) -> Self {
        match self {
            Self::Status => Self::Members,
            Self::Members => Self::Invitations,
            Self::Invitations => Self::Backups,
            Self::Backups => Self::Federation,
            Self::Federation => Self::Workspace,
            Self::Workspace => Self::Audit,
            Self::Audit => Self::Upgrade,
            Self::Upgrade => Self::Status,
        }
    }

    pub(crate) const fn prev(self) -> Self {
        match self {
            Self::Status => Self::Upgrade,
            Self::Members => Self::Status,
            Self::Invitations => Self::Members,
            Self::Backups => Self::Invitations,
            Self::Federation => Self::Backups,
            Self::Workspace => Self::Federation,
            Self::Audit => Self::Workspace,
            Self::Upgrade => Self::Audit,
        }
    }
}

/// Sanitizes, redacts and bounds any node-supplied text before it enters a
/// `ratatui` `Span` (TU23).
pub(crate) fn safe_text(input: &str, max_chars: usize) -> String {
    let redacted = redact(input);
    let cleaned = sanitize(&redacted).replace(['\r', '\n', '\t'], " ");
    let count = cleaned.chars().count();
    if count <= max_chars {
        return cleaned;
    }
    if max_chars <= 3 {
        return ".".repeat(max_chars);
    }
    let prefix: String = cleaned.chars().take(max_chars - 3).collect();
    format!("{prefix}...")
}

/// Whether ANSI colours are enabled (honours `NO_COLOR`, TU20).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorMode {
    Color,
    NoColor,
}

/// Terminal capability probe for [`check_terminal_environment`] (TU5).
#[derive(Debug, Clone, Copy)]
pub(crate) struct TerminalEnv<'a> {
    pub(crate) is_json: bool,
    pub(crate) term: Option<&'a str>,
    pub(crate) stdin_tty: bool,
    pub(crate) stdout_tty: bool,
}

/// Checks whether the environment can run the TUI (TU5).
///
/// Refuses `--json`, `TERM=dumb`, or non-terminal stdin/stdout without writing
/// any escape codes, naming the equivalent CLI commands.
pub(crate) fn check_terminal_environment(env: TerminalEnv<'_>) -> Result<(), CliError> {
    let reason = if env.is_json {
        Some("stratum tui cannot run with --json")
    } else if env.term.is_some_and(|t| t.eq_ignore_ascii_case("dumb")) {
        Some("stratum tui cannot run with TERM=dumb")
    } else if !env.stdin_tty || !env.stdout_tty {
        Some("stratum tui requires an interactive terminal on stdin and stdout")
    } else {
        None
    };
    if let Some(why) = reason {
        return Err(CliError::Local(format!(
            "{why}. Use the plain CLI commands instead: stratum status, stratum member list, \
             stratum invite list, stratum backup list, stratum federation peer list, \
             stratum workspace list, stratum audit checkpoint, stratum audit tail"
        )));
    }
    Ok(())
}

/// Computes the Upgrade screen lines by comparing the node's reported version
/// with this client's version (TU22). Changes nothing.
pub(crate) fn upgrade_lines(node_version: Option<&str>) -> Vec<String> {
    let client_version = env!("CARGO_PKG_VERSION");
    let mut lines = vec![format!("client release: {client_version}")];
    match node_version {
        None => {
            lines.push("node build:     unknown (status not loaded yet)".to_owned());
        }
        Some(raw) => {
            let safe_ver = safe_text(raw, 80);
            lines.push(format!("node build:     {safe_ver}"));
            if raw == client_version {
                lines.push("state:          UP TO DATE (node and client match)".to_owned());
            } else {
                lines.push("state:          VERSION GAP (upgrade is a host action)".to_owned());
                lines.push(format!(
                    "guide:          see deploy/README.md ('Upgrade' section) for {safe_ver} -> {client_version}"
                ));
            }
        }
    }
    lines.push(
        "note:           the TUI never upgrades a node; run upgrades on the host.".to_owned(),
    );
    lines
}

/// DID pinning state for the active TUI session (TU11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PinState {
    Unpinned,
    Pinned(DidNostr),
    Mismatched(DidNostr),
}

/// Complete render state of the TUI, decoupled from I/O so `TestBackend` tests
/// can inspect every screen directly (TU4, TU20-TU24).
#[derive(Debug, Clone)]
pub(crate) struct TuiState {
    pub(crate) screen: Screen,
    pub(crate) scroll: usize,
    pub(crate) show_help: bool,
    pub(crate) color_mode: ColorMode,
    pub(crate) disconnected: bool,
    pub(crate) target_label: String,
    pub(crate) pin_state: PinState,
    pub(crate) last_error: Option<String>,
    pub(crate) node_version: Option<String>,
    pub(crate) status_word: String,
    pub(crate) restored_hold: bool,
    pub(crate) status_lines: Vec<String>,
    pub(crate) members_lines: Vec<String>,
    pub(crate) invitations_lines: Vec<String>,
    pub(crate) backups_lines: Vec<String>,
    pub(crate) federation_lines: Vec<String>,
    pub(crate) workspace_lines: Vec<String>,
    pub(crate) audit_lines: Vec<String>,
    pub(crate) audit_cursor: Option<u64>,
    pub(crate) audit_records: Vec<String>,
}

impl TuiState {
    pub(crate) fn new(target_label: &str, color_mode: ColorMode) -> Self {
        Self {
            screen: Screen::Status,
            scroll: 0,
            show_help: false,
            color_mode,
            disconnected: false,
            target_label: safe_text(target_label, 80),
            pin_state: PinState::Unpinned,
            last_error: None,
            node_version: None,
            status_word: "LOADING".to_owned(),
            restored_hold: false,
            status_lines: vec!["loading status...".to_owned()],
            members_lines: vec!["press r to load members".to_owned()],
            invitations_lines: vec!["press r to load invitations".to_owned()],
            backups_lines: vec!["press r to load backups".to_owned()],
            federation_lines: vec!["press r to load federation peers".to_owned()],
            workspace_lines: vec!["press r to load workspace slots".to_owned()],
            audit_lines: vec!["press r to load audit checkpoint".to_owned()],
            audit_cursor: None,
            audit_records: Vec::new(),
        }
    }

    /// Applies `/readyz` to state. If a node DID is already pinned and the
    /// response reports a different DID, marks `PinState::Mismatched` and
    /// refuses the update without overwriting the pinned DID.
    pub(crate) fn apply_readyz(
        &mut self,
        ready: &Readyz,
        raw: &serde_json::Value,
    ) -> Result<(), CliError> {
        match self.pin_state {
            PinState::Unpinned => {
                self.pin_state = PinState::Pinned(ready.node_did);
            }
            PinState::Pinned(pinned) | PinState::Mismatched(pinned) => {
                if ready.node_did != pinned {
                    self.pin_state = PinState::Mismatched(pinned);
                    return Err(CliError::Refused(format!(
                        "node DID changed mid-session: pinned {pinned}, node reported {}; \
                         refusing further signed requests",
                        ready.node_did
                    )));
                }
            }
        }
        self.disconnected = false;
        self.last_error = None;
        self.node_version = Some(ready.version.clone());
        self.restored_hold = ready.restored;
        self.status_word = match ready.status.as_str() {
            "ready" => "READY".to_owned(),
            "unconfigured" => "UNCONFIGURED".to_owned(),
            "degraded" => "DEGRADED".to_owned(),
            other => safe_text(other, 32).to_ascii_uppercase(),
        };
        let mut lines = vec![format!(
            "state:   {}{}",
            self.status_word,
            if ready.restored {
                " [RESTORE HOLD]"
            } else {
                ""
            }
        )];
        for line in status_lines(ready) {
            lines.push(safe_text(&line, MAX_LINE_CHARS));
        }
        // Surface subsystem reachability words when present in /readyz JSON (TU20).
        for key in ["signer", "pod", "proxy", "runner"] {
            if let Some(val) = raw.get(key) {
                let word = match val {
                    serde_json::Value::Bool(true) => "reachable".to_owned(),
                    serde_json::Value::Bool(false) => "unreachable".to_owned(),
                    serde_json::Value::String(s) => safe_text(s, 40),
                    other => safe_text(&other.to_string(), 40),
                };
                lines.push(format!("{key}: {word}"));
            }
        }
        self.status_lines = lines;
        Ok(())
    }

    pub(crate) fn active_lines(&self) -> Vec<String> {
        match self.screen {
            Screen::Status => self.status_lines.clone(),
            Screen::Members => self.members_lines.clone(),
            Screen::Invitations => self.invitations_lines.clone(),
            Screen::Backups => self.backups_lines.clone(),
            Screen::Federation => self.federation_lines.clone(),
            Screen::Workspace => self.workspace_lines.clone(),
            Screen::Audit => self.audit_lines.clone(),
            Screen::Upgrade => upgrade_lines(self.node_version.as_deref()),
        }
    }

    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> Action {
        if key.kind != KeyEventKind::Press {
            return Action::None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Action::Quit;
        }
        if self.show_help {
            if matches!(key.code, KeyCode::Char('?' | 'q') | KeyCode::Esc) {
                self.show_help = false;
            }
            return Action::None;
        }
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => Action::Quit,
            KeyCode::Char('?') => {
                self.show_help = true;
                Action::None
            }
            KeyCode::Char('r') => Action::Refresh,
            KeyCode::Char('1') => self.switch(Screen::Status),
            KeyCode::Char('2') => self.switch(Screen::Members),
            KeyCode::Char('3') => self.switch(Screen::Invitations),
            KeyCode::Char('4') => self.switch(Screen::Backups),
            KeyCode::Char('5') => self.switch(Screen::Federation),
            KeyCode::Char('6') => self.switch(Screen::Workspace),
            KeyCode::Char('7') => self.switch(Screen::Audit),
            KeyCode::Char('8') => self.switch(Screen::Upgrade),
            KeyCode::Tab => self.switch(self.screen.next()),
            KeyCode::BackTab => self.switch(self.screen.prev()),
            KeyCode::Down | KeyCode::Char('j') => {
                let max_scroll = self.active_lines().len().saturating_sub(1);
                if self.scroll < max_scroll {
                    self.scroll = self.scroll.saturating_add(1);
                }
                Action::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.scroll = self.scroll.saturating_sub(1);
                Action::None
            }
            _ => Action::None,
        }
    }

    fn switch(&mut self, screen: Screen) -> Action {
        if self.screen == screen {
            Action::None
        } else {
            self.screen = screen;
            self.scroll = 0;
            Action::Refresh
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    None,
    Refresh,
    Quit,
}

fn style_accent(color_mode: ColorMode, color: Color) -> Style {
    match color_mode {
        ColorMode::NoColor => Style::default().add_modifier(Modifier::BOLD),
        ColorMode::Color => Style::default().fg(color).add_modifier(Modifier::BOLD),
    }
}

fn style_dim(color_mode: ColorMode) -> Style {
    match color_mode {
        ColorMode::NoColor => Style::default(),
        ColorMode::Color => Style::default().fg(Color::DarkGray),
    }
}

fn draw_help(frame: &mut Frame<'_>, area: ratatui::layout::Rect) {
    let popup = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage(20),
            Constraint::Percentage(60),
            Constraint::Percentage(20),
        ])
        .split(area)[1];
    let popup = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(15),
            Constraint::Percentage(70),
            Constraint::Percentage(15),
        ])
        .split(popup)[1];
    let help_lines = vec![
        Line::raw("Keyboard controls (no mouse required):"),
        Line::raw("  1..8          Switch screen (Status, Members, Invites, Backups,"),
        Line::raw("                Federation, Workspace, Audit, Upgrade)"),
        Line::raw("  Tab/Shift-Tab Next / previous screen"),
        Line::raw("  j/k, Up/Down  Scroll current screen"),
        Line::raw("  r             Refresh current screen"),
        Line::raw("  ?             Toggle this help screen"),
        Line::raw("  q / Esc       Quit (or close help)"),
        Line::raw(""),
        Line::raw("DID pin note: /readyz DID is a label check; SSH host key is the trust anchor."),
    ];
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(help_lines)
            .block(Block::default().borders(Borders::ALL).title("Help"))
            .wrap(Wrap { trim: false }),
        popup,
    );
}

/// Renders one frame of the TUI (TU4, TU20-TU24).
pub(crate) fn draw(frame: &mut Frame<'_>, state: &TuiState) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        let msg = format!(
            "terminal too small: {MIN_WIDTH}x{MIN_HEIGHT} needed (current {}x{})",
            area.width, area.height
        );
        frame.render_widget(Paragraph::new(msg).wrap(Wrap { trim: true }), area);
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(2),
        ])
        .split(area);

    // Header: tabs + connection word.
    let mut tab_spans: Vec<Span<'_>> = Vec::new();
    for screen in Screen::ALL {
        let style = if screen == state.screen {
            style_accent(state.color_mode, Color::Cyan)
        } else {
            style_dim(state.color_mode)
        };
        tab_spans.push(Span::styled(screen.label(), style));
        tab_spans.push(Span::raw(" "));
    }
    let conn_word = if state.disconnected {
        Span::styled("DISCONNECTED", style_accent(state.color_mode, Color::Red))
    } else {
        Span::styled(
            state.status_word.as_str(),
            style_accent(state.color_mode, Color::Green),
        )
    };
    tab_spans.push(Span::raw("| "));
    tab_spans.push(conn_word);

    let header = Paragraph::new(Line::from(tab_spans)).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!("Stratum TUI [{}]", state.target_label)),
    );
    frame.render_widget(header, chunks[0]);

    // Body: active screen lines + optional sanitized error banner.
    let mut body_lines: Vec<Line<'_>> = Vec::new();
    if let Some(err) = &state.last_error {
        body_lines.push(Line::from(Span::styled(
            format!("ERROR: {}", safe_text(err, MAX_LINE_CHARS)),
            style_accent(state.color_mode, Color::Red),
        )));
        body_lines.push(Line::raw(""));
    }
    for line in state.active_lines() {
        body_lines.push(Line::raw(safe_text(&line, MAX_LINE_CHARS)));
    }
    let scroll_u16 = u16::try_from(state.scroll).unwrap_or(u16::MAX);
    let body = Paragraph::new(body_lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(state.screen.title()),
        )
        .scroll((scroll_u16, 0))
        .wrap(Wrap { trim: false });
    frame.render_widget(body, chunks[1]);

    // Footer: every action keybinding (TU24).
    let footer = Paragraph::new(
        "1-8:screen  Tab/Shift-Tab:next/prev  j/k:scroll  r:refresh  ?:help  q/Esc:quit",
    )
    .style(style_dim(state.color_mode));
    frame.render_widget(footer, chunks[2]);

    if state.show_help {
        draw_help(frame, area);
    }
}

/// Opens and validates `--debug-log` once at startup (TU13).
///
/// Opens with `O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC`, checks that the open
/// descriptor is a regular file owned by the effective user (or root) with no
/// group/other permissions (`mode & 0o077 == 0`), and returns an error if not.
pub(crate) fn open_debug_log(path: &Path) -> Result<File, CliError> {
    let flags = OFlags::WRONLY
        | OFlags::CREATE
        | OFlags::APPEND
        | OFlags::NOFOLLOW
        | OFlags::NONBLOCK
        | OFlags::CLOEXEC;
    let mode = Mode::RUSR | Mode::WUSR;
    let fd = rustix::fs::open(path, flags, mode).map_err(|errno| {
        if errno == Errno::LOOP {
            CliError::Refused(format!(
                "debug log {} is a symbolic link; refusing to open",
                path.display()
            ))
        } else {
            CliError::Local(format!(
                "cannot open debug log {}: {}",
                path.display(),
                io::Error::from(errno)
            ))
        }
    })?;
    let file = File::from(fd);
    let meta = file
        .metadata()
        .map_err(|e| CliError::Local(format!("cannot stat debug log: {e}")))?;
    if !meta.is_file() {
        return Err(CliError::Refused(format!(
            "debug log {} is not a regular file",
            path.display()
        )));
    }
    let perm = meta.mode() & 0o7777;
    if perm & 0o077 != 0 {
        return Err(CliError::Refused(format!(
            "debug log {} has mode {perm:04o}; tighten to 0600",
            path.display()
        )));
    }
    let euid = rustix::process::geteuid();
    if !euid.is_root() && meta.uid() != euid.as_raw() {
        return Err(CliError::Refused(format!(
            "debug log {} is owned by uid {}, not the current user",
            path.display(),
            meta.uid()
        )));
    }
    Ok(file)
}

/// Appends one redacted debug line to the opened `--debug-log` file (TU13).
pub(crate) fn log_debug(file: Option<&mut File>, message: &str) {
    let Some(file) = file else {
        return;
    };
    let line = safe_text(message, 400);
    let _ = writeln!(file, "{line}");
}

/// Known-nodes file path (`~/.config/stratum/known-nodes`).
fn known_nodes_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() && Path::new(&xdg).is_absolute() {
            return Some(PathBuf::from(xdg).join("stratum").join("known-nodes"));
        }
    }
    let home = std::env::var("HOME").ok()?;
    if home.is_empty() || !Path::new(&home).is_absolute() {
        return None;
    }
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("stratum")
            .join("known-nodes"),
    )
}

/// Opens or creates the `known-nodes` parent directory with mode `0700`,
/// checking that it is a real directory owned by the current user (or root).
fn ensure_private_known_nodes_dir(parent: &Path) -> Result<(), CliError> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .map_err(|e| CliError::Local(format!("cannot create known-nodes dir: {e}")))?;
    let meta = fs::symlink_metadata(parent)
        .map_err(|e| CliError::Local(format!("cannot stat known-nodes dir: {e}")))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(CliError::Refused(
            "known-nodes parent directory is a symlink or not a directory".to_owned(),
        ));
    }
    let euid = rustix::process::geteuid();
    if !euid.is_root() && meta.uid() != euid.as_raw() {
        return Err(CliError::Refused(format!(
            "known-nodes directory {} is owned by uid {}, not the current user",
            parent.display(),
            meta.uid()
        )));
    }
    Ok(())
}

/// Checks or records `destination -> observed` in `path` (mode 0600, TU11).
///
/// Uses an advisory `flock` on a sibling `.known-nodes.lock`, reads existing
/// entries via [`private_file::read`] (`O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC`,
/// owner-only, `<= 64 KiB`), and writes updates atomically via `O_CREAT |
/// O_EXCL | O_NOFOLLOW` temp file + `sync_all` + `rename`.
pub(crate) fn check_or_record_known_node(
    path: &Path,
    destination: &str,
    observed: DidNostr,
) -> Result<(), CliError> {
    let parent = path
        .parent()
        .ok_or_else(|| CliError::Local("known-nodes path has no parent directory".to_owned()))?;
    ensure_private_known_nodes_dir(parent)?;

    // Acquire an exclusive advisory lock so concurrent invocations cannot race.
    let lock_path = parent.join(".known-nodes.lock");
    let lock_fd = rustix::fs::open(
        &lock_path,
        OFlags::WRONLY | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .map_err(|errno| {
        CliError::Local(format!(
            "cannot open known-nodes lock: {}",
            io::Error::from(errno)
        ))
    })?;
    let lock_file = File::from(lock_fd);
    lock_file
        .lock()
        .map_err(|e| CliError::Local(format!("cannot lock known-nodes: {e}")))?;

    let existing = match private_file::read(path, MAX_KNOWN_NODES_BYTES, ModePolicy::OwnerOnly) {
        Ok(bytes) => {
            let text = String::from_utf8(bytes.to_vec())
                .map_err(|_| CliError::Refused("known-nodes file is not valid UTF-8".to_owned()))?;
            Some(text)
        }
        Err(PrivateFileError::Io(e)) if e.kind() == io::ErrorKind::NotFound => None,
        Err(PrivateFileError::Symlink | PrivateFileError::NotRegularFile) => {
            return Err(CliError::Refused(
                "known-nodes file is a symlink or not a regular file".to_owned(),
            ));
        }
        Err(PrivateFileError::TooPermissive { mode }) => {
            return Err(CliError::Refused(format!(
                "known-nodes file has mode {mode:04o}; tighten to 0600"
            )));
        }
        Err(PrivateFileError::WrongOwner { uid }) => {
            return Err(CliError::Refused(format!(
                "known-nodes file is owned by uid {uid}, not the current user"
            )));
        }
        Err(PrivateFileError::TooLarge { limit }) => {
            return Err(CliError::Refused(format!(
                "known-nodes file exceeds {limit} bytes"
            )));
        }
        Err(PrivateFileError::Io(e)) => {
            return Err(CliError::Local(format!("cannot read known-nodes: {e}")));
        }
        Err(PrivateFileError::AlreadyExists) => {
            return Err(CliError::Local(
                "unexpected file-exists error reading known-nodes".to_owned(),
            ));
        }
    };

    if let Some(text) = &existing {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut parts = trimmed.split_whitespace();
            let (Some(dest), Some(did_str), None) = (parts.next(), parts.next(), parts.next())
            else {
                return Err(CliError::Refused(
                    "known-nodes file contains a malformed line".to_owned(),
                ));
            };
            if dest == destination {
                let recorded: DidNostr = did_str.parse().map_err(|_| {
                    CliError::Refused(format!("known-nodes entry for {destination} is malformed"))
                })?;
                if recorded != observed {
                    return Err(CliError::Refused(format!(
                        "node DID mismatch for {destination}: known-nodes records {recorded}, \
                         node reported {observed} (label check; SSH host key is the trust anchor)"
                    )));
                }
                return Ok(());
            }
        }
    }

    let mut updated = existing.unwrap_or_default();
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    let _ = std::fmt::Write::write_fmt(&mut updated, format_args!("{destination} {observed}\n"));
    if updated.len() > MAX_KNOWN_NODES_BYTES {
        return Err(CliError::Refused(format!(
            "known-nodes file would exceed {MAX_KNOWN_NODES_BYTES} bytes"
        )));
    }
    write_known_nodes_atomic(parent, path, updated.as_bytes())?;
    drop(lock_file);
    Ok(())
}

/// Writes `bytes` to `path` atomically via an `O_CREAT | O_EXCL | O_NOFOLLOW`
/// temp file in `parent`, `sync_all`, `rename`, and directory sync.
fn write_known_nodes_atomic(parent: &Path, path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    let tmp_path = parent.join(format!(".known-nodes.tmp.{}", std::process::id()));
    let _ = fs::remove_file(&tmp_path);
    let tmp_fd = rustix::fs::open(
        &tmp_path,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .map_err(|errno| {
        CliError::Local(format!(
            "cannot create known-nodes temp file: {}",
            io::Error::from(errno)
        ))
    })?;
    let mut tmp_file = File::from(tmp_fd);
    let write_res = tmp_file.write_all(bytes).and_then(|()| tmp_file.sync_all());
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(CliError::Local(format!("cannot write known-nodes: {e}")));
    }
    drop(tmp_file);
    fs::rename(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        CliError::Local(format!("cannot replace known-nodes: {e}"))
    })?;
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Restores terminal state on drop AND on release-mode panic (`panic = "abort"`).
struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<Self, CliError> {
        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
            prev_hook(info);
        }));
        enable_raw_mode().map_err(|e| CliError::Local(format!("cannot enable raw mode: {e}")))?;
        let guard = Self;
        execute!(io::stdout(), EnterAlternateScreen)
            .map_err(|e| CliError::Local(format!("cannot enter alternate screen: {e}")))?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
    }
}

fn refresh_audit_screen(session: &Session, state: &mut TuiState) -> Result<(), CliError> {
    let cp = session.audit_checkpoint_view()?;
    let tail = if let Some(cursor) = state.audit_cursor {
        session.audit_tail_view(Some(cursor), Some(50))?
    } else {
        let first = session.audit_tail_view(None, Some(50))?;
        if first.value.has_more {
            let start = first.value.latest_sequence.saturating_sub(50);
            session.audit_tail_view(Some(start), Some(50))?
        } else {
            first
        }
    };
    if let Some(last) = tail.value.records.last() {
        state.audit_cursor = Some(last.sequence);
    } else if state.audit_cursor.is_none() {
        state.audit_cursor = Some(tail.value.latest_sequence);
    }
    let new_lines: Vec<String> = audit_tail_lines(&tail.value)
        .into_iter()
        .map(|l| safe_text(&l, MAX_LINE_CHARS))
        .collect();
    if state.audit_records.is_empty() {
        state.audit_records = new_lines;
    } else if !tail.value.records.is_empty() {
        state.audit_records.extend(new_lines);
        if state.audit_records.len() > MAX_AUDIT_TAIL_LINES {
            let drop_n = state.audit_records.len() - MAX_AUDIT_TAIL_LINES;
            state.audit_records.drain(..drop_n);
        }
    }
    let mut lines: Vec<String> = checkpoint_lines(&cp.value)
        .into_iter()
        .map(|l| safe_text(&l, MAX_LINE_CHARS))
        .collect();
    lines.push(String::new());
    lines.extend(state.audit_records.iter().cloned());
    state.audit_lines = lines;
    Ok(())
}

fn refresh_screen(session: &Session, state: &mut TuiState, mut debug_log: Option<&mut File>) {
    log_debug(
        debug_log.as_deref_mut(),
        &format!("refresh {:?}", state.screen),
    );
    if matches!(state.pin_state, PinState::Mismatched(_)) {
        state.last_error = Some(safe_text(
            "node DID changed mid-session; refusing further signed requests (press q to quit)",
            MAX_LINE_CHARS,
        ));
        return;
    }
    let res: Result<(), CliError> = match state.screen {
        Screen::Status | Screen::Upgrade => match session.status_view() {
            Ok(view) => state.apply_readyz(&view.ready, &view.raw),
            Err(err) => Err(err),
        },
        Screen::Members => match session.member_list_view() {
            Ok(view) => {
                state.members_lines = member_list_lines(&view.value)
                    .into_iter()
                    .map(|l| safe_text(&l, MAX_LINE_CHARS))
                    .collect();
                Ok(())
            }
            Err(err) => Err(err),
        },
        Screen::Invitations => match session.invitation_list_view() {
            Ok(view) => {
                state.invitations_lines = invitation_list_lines(&view.value)
                    .into_iter()
                    .map(|l| safe_text(&l, MAX_LINE_CHARS))
                    .collect();
                Ok(())
            }
            Err(err) => Err(err),
        },
        Screen::Backups => match session.backup_list_view() {
            Ok(view) => {
                state.backups_lines = backup_list_lines(&view.value)
                    .into_iter()
                    .map(|l| safe_text(&l, MAX_LINE_CHARS))
                    .collect();
                Ok(())
            }
            Err(err) => Err(err),
        },
        Screen::Federation => match session.peer_list_view() {
            Ok(view) => {
                state.federation_lines = peer_list_lines(&view.value)
                    .into_iter()
                    .map(|l| safe_text(&l, MAX_LINE_CHARS))
                    .collect();
                Ok(())
            }
            Err(err) => Err(err),
        },
        Screen::Workspace => match session.workspace_slots_view() {
            Ok(view) => {
                state.workspace_lines = workspace_slot_lines(&view.value)
                    .into_iter()
                    .map(|l| safe_text(&l, MAX_LINE_CHARS))
                    .collect();
                Ok(())
            }
            Err(err) => Err(err),
        },
        Screen::Audit => refresh_audit_screen(session, state),
    };
    match res {
        Ok(()) => {
            state.disconnected = false;
            state.last_error = None;
        }
        Err(err) => {
            if matches!(err, CliError::Unreachable { .. }) {
                state.disconnected = true;
            }
            let msg = err.to_string();
            log_debug(debug_log, &format!("error: {msg}"));
            state.last_error = Some(safe_text(&msg, MAX_LINE_CHARS));
        }
    }
}

impl Session {
    /// `stratum tui`: read-only operator terminal UI (TU1-TU24).
    ///
    /// # Errors
    ///
    /// Refuses `--json`, `TERM=dumb`, or non-terminal stdin/stdout without
    /// drawing; refuses DID pin mismatches before any signed request.
    pub fn tui(&self, options: &TuiOptions) -> Result<u8, CliError> {
        let term = std::env::var("TERM").ok();
        check_terminal_environment(TerminalEnv {
            is_json: self.output().is_json(),
            term: term.as_deref(),
            stdin_tty: io::stdin().is_terminal(),
            stdout_tty: io::stdout().is_terminal(),
        })?;

        let mut debug_log = match options.debug_log.as_deref() {
            Some(path) => Some(open_debug_log(path)?),
            None => None,
        };

        // Open SSH Unix-socket forward when --ssh is given (TU10).
        let (_tunnel, active_session, target_label) = if let Some(dest) = &options.ssh {
            if options.admin_port == 0 {
                return Err(CliError::Usage(
                    "--admin-port must be between 1 and 65535".to_owned(),
                ));
            }
            let url: LoopbackUrl = format!("http://127.0.0.1:{}", options.admin_port)
                .parse()
                .map_err(|e| CliError::Local(format!("invalid admin port URL: {e}")))?;
            let program = options
                .ssh_program
                .as_deref()
                .unwrap_or_else(|| Path::new("ssh"));
            let tunnel = Tunnel::open(program, dest, options.admin_port)?;
            let forwarded = self.for_node(url, Some(tunnel.socket().to_path_buf()));
            (Some(tunnel), forwarded, dest.clone())
        } else {
            let url = self.url().clone();
            let label = url.to_string();
            (None, self.for_node(url, None), label)
        };

        // TU11: read /readyz and verify DID pin BEFORE any signed request.
        let initial = active_session.status_view()?;
        let observed = initial.ready.node_did;
        if let Some(expected) = options.expect_node {
            if observed != expected {
                return Err(CliError::Refused(format!(
                    "node DID mismatch: --expect-node is {expected}, node reported {observed} \
                     (label check; SSH host key is the trust anchor)"
                )));
            }
        } else if let Some(dest) = &options.ssh {
            let kn_path = known_nodes_path().ok_or_else(|| {
                CliError::Usage(
                    "cannot locate known-nodes file (neither XDG_CONFIG_HOME nor HOME is set \
                     to an absolute path); pass --expect-node <DID> to pin the node"
                        .to_owned(),
                )
            })?;
            check_or_record_known_node(&kn_path, dest, observed)?;
        }

        let color_mode = if std::env::var_os("NO_COLOR").is_some() {
            ColorMode::NoColor
        } else {
            ColorMode::Color
        };
        let mut state = TuiState::new(&target_label, color_mode);
        state.apply_readyz(&initial.ready, &initial.raw)?;
        log_debug(debug_log.as_mut(), &format!("connected to {observed}"));

        let _guard = TerminalGuard::enter()?;

        let backend = CrosstermBackend::new(io::stdout());
        let mut terminal = Terminal::new(backend)
            .map_err(|e| CliError::Local(format!("cannot create terminal: {e}")))?;

        let mut last_status = Instant::now();
        loop {
            terminal
                .draw(|frame| draw(frame, &state))
                .map_err(|e| CliError::Local(format!("draw error: {e}")))?;

            if event::poll(Duration::from_millis(250))
                .map_err(|e| CliError::Local(format!("event poll error: {e}")))?
            {
                if let Event::Key(key) =
                    event::read().map_err(|e| CliError::Local(format!("event read error: {e}")))?
                {
                    match state.handle_key(key) {
                        Action::Quit => break,
                        Action::Refresh => {
                            refresh_screen(&active_session, &mut state, debug_log.as_mut());
                            if matches!(state.screen, Screen::Status | Screen::Audit) {
                                last_status = Instant::now();
                            }
                        }
                        Action::None => {}
                    }
                }
            }
            if matches!(state.screen, Screen::Status | Screen::Audit)
                && last_status.elapsed() >= STATUS_REFRESH
            {
                refresh_screen(&active_session, &mut state, debug_log.as_mut());
                last_status = Instant::now();
            }
        }
        Ok(exit::OK)
    }
}

#[cfg(test)]
mod tests {
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use stratum_node_core::NostrSecretKey;

    use super::*;

    fn render_to_string(state: &TuiState, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal.draw(|f| draw(f, state)).expect("draw");
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..height {
            for x in 0..width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn tu4_small_terminal_shows_only_required_size() {
        let state = TuiState::new("127.0.0.1:7460", ColorMode::NoColor);
        let small = render_to_string(&state, 79, 24);
        assert!(
            small.contains("terminal too small: 80x24 needed"),
            "{small}"
        );
        assert!(!small.contains("1:Status"), "{small}");

        let short = render_to_string(&state, 80, 23);
        assert!(
            short.contains("terminal too small: 80x24 needed"),
            "{short}"
        );
    }

    #[test]
    fn tu5_refuses_json_dumb_and_non_tty_naming_cli_commands() {
        for (is_json, term, stdin_tty, stdout_tty) in [
            (true, Some("xterm-256color"), true, true),
            (false, Some("dumb"), true, true),
            (false, Some("xterm-256color"), false, true),
            (false, Some("xterm-256color"), true, false),
        ] {
            let err = check_terminal_environment(TerminalEnv {
                is_json,
                term,
                stdin_tty,
                stdout_tty,
            })
            .unwrap_err();
            let msg = err.to_string();
            assert!(msg.contains("stratum status"), "{msg}");
            assert!(msg.contains("stratum member list"), "{msg}");
            assert!(!msg.contains('\x1b'), "no escape codes: {msg:?}");
        }
        assert!(check_terminal_environment(TerminalEnv {
            is_json: false,
            term: Some("xterm-256color"),
            stdin_tty: true,
            stdout_tty: true,
        })
        .is_ok());
    }

    #[test]
    fn tu20_status_shows_words_and_honours_no_color() {
        let mut state = TuiState::new("alice@host.example", ColorMode::NoColor);
        let did = NostrSecretKey::from_bytes(&[7u8; 32]).unwrap().public();
        let ready = Readyz {
            status: "degraded".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            head_revision: 3,
            active_revision: 3,
            public_config_hash: Some("aa".repeat(32)),
            node_did: did,
            api_version: 1,
            restored: true,
        };
        let raw = serde_json::json!({
            "signer": true,
            "pod": false,
            "proxy": true,
            "runner": false
        });
        state.apply_readyz(&ready, &raw).expect("apply readyz");
        let rendered = render_to_string(&state, 100, 28);
        assert!(rendered.contains("DEGRADED"), "{rendered}");
        assert!(rendered.contains("[RESTORE HOLD]"), "{rendered}");
        assert!(rendered.contains("signer: reachable"), "{rendered}");
        assert!(rendered.contains("pod: unreachable"), "{rendered}");

        // Mid-session DID change is refused and does not overwrite pinned_did.
        let mut swapped = ready;
        swapped.node_did = NostrSecretKey::from_bytes(&[8u8; 32]).unwrap().public();
        let err = state.apply_readyz(&swapped, &raw).unwrap_err();
        assert!(err.to_string().contains("changed mid-session"), "{err}");
        assert_eq!(state.pin_state, PinState::Mismatched(did));
    }

    #[test]
    fn tu22_upgrade_compares_versions_and_points_to_deploy_guide() {
        let same = upgrade_lines(Some(env!("CARGO_PKG_VERSION"))).join("\n");
        assert!(same.contains("UP TO DATE"), "{same}");

        let gap = upgrade_lines(Some("0.1.0-alpha.20")).join("\n");
        assert!(gap.contains("VERSION GAP"), "{gap}");
        assert!(gap.contains("deploy/README.md"), "{gap}");
    }

    #[test]
    fn tu23_escapes_esc_osc8_bidi_and_truncates_overlong_names() {
        let mut state = TuiState::new("127.0.0.1:7460", ColorMode::NoColor);
        state.screen = Screen::Members;
        let long_name = "x".repeat(600);
        state.members_lines = vec![
            "alice\x1b[31mred\x1b]8;;https://evil.example\x07\u{202e}spoof".to_owned(),
            long_name,
        ];
        state.last_error = Some("boom\x1b[2J\u{202e}err".to_owned());
        let rendered = render_to_string(&state, 100, 28);
        assert!(!rendered.contains('\x1b'), "ESC leaked: {rendered:?}");
        assert!(!rendered.contains('\x07'), "BEL leaked: {rendered:?}");
        assert!(
            !rendered.contains('\u{202e}'),
            "BiDi RLO leaked: {rendered:?}"
        );
        assert!(
            rendered.contains("..."),
            "overlong name truncated: {rendered}"
        );
    }

    #[test]
    fn tu24_footer_and_help_list_every_keybinding() {
        let mut state = TuiState::new("127.0.0.1:7460", ColorMode::NoColor);
        let base = render_to_string(&state, 100, 28);
        assert!(base.contains("1-8:screen"), "{base}");
        assert!(base.contains("?:help"), "{base}");
        assert!(base.contains("q/Esc:quit"), "{base}");

        state.show_help = true;
        let help = render_to_string(&state, 100, 28);
        assert!(help.contains("Keyboard controls"), "{help}");
        assert!(help.contains("SSH host key"), "{help}");
        assert!(help.contains("trust anchor"), "{help}");
    }

    #[test]
    fn tu11_known_nodes_records_and_refuses_mismatch() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("known-nodes");
        let did_a = NostrSecretKey::from_bytes(&[1u8; 32]).unwrap().public();
        let did_b = NostrSecretKey::from_bytes(&[2u8; 32]).unwrap().public();
        check_or_record_known_node(&path, "alice@host.example", did_a).expect("first record");
        check_or_record_known_node(&path, "alice@host.example", did_a).expect("same did ok");
        let err = check_or_record_known_node(&path, "alice@host.example", did_b).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(&did_a.to_string()), "{msg}");
        assert!(msg.contains(&did_b.to_string()), "{msg}");
        assert!(msg.contains("SSH host key"), "{msg}");

        // Loose permissions on known-nodes are refused.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
        let err = check_or_record_known_node(&path, "alice@host.example", did_a).unwrap_err();
        assert!(err.to_string().contains("0600"), "{err}");

        // Dangling symlink at known-nodes is refused (no O_NOFOLLOW bypass).
        let link_path = dir.path().join("known-nodes-link");
        std::os::unix::fs::symlink(dir.path().join("nonexistent-target"), &link_path)
            .expect("symlink");
        let err = check_or_record_known_node(&link_path, "alice@host.example", did_a).unwrap_err();
        assert!(err.to_string().contains("symlink"), "{err}");
    }

    #[test]
    fn tu13_debug_log_redacts_authorization_values() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("debug.log");
        let secret = "Nostr eyJzaWciOiJzZWNyZXQtdG9rZW4taGVyZSJ9";
        crate::redact::register_text_secret(secret);
        let mut file = open_debug_log(&path).expect("open debug log");
        log_debug(Some(&mut file), &format!("Authorization: {secret}"));
        let text = fs::read_to_string(&path).expect("read log");
        assert!(!text.contains("eyJzaWci"), "auth leaked: {text}");

        // Symlink debug log is refused.
        let link = dir.path().join("debug-link.log");
        std::os::unix::fs::symlink(dir.path().join("other.log"), &link).expect("symlink");
        let err = open_debug_log(&link).unwrap_err();
        assert!(err.to_string().contains("symbolic link"), "{err}");
    }
}
