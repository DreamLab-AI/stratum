//! Operator terminal UI (`stratum tui`, guided deployment slice G4).
//!
//! Built behind the default-on `tui` Cargo feature (TU1), which compiles
//! `ratatui` and `crossterm` into the crate: a library consumer that does not
//! want them depends on the crate with `default-features = false`.
//!
//! Applications supports confirmed catalogue changes. The other administration
//! screens call the shared read-only view functions in [`crate::views`]
//! (TU6) from a worker thread ([`worker`]), so the input loop never waits on the
//! network, and passes every node-supplied string through [`safe_text`] (TU23)
//! before it reaches a `ratatui` `Span`. Coding hands the terminal to a separate process after confirmation.
//!
//! The interface opens with a start-up splash ([`splash`], TU50 to TU57) that
//! runs inside the terminal guard and gives way to any key, to an error and to
//! `--no-splash`, `STRATUM_NO_SPLASH`, `NO_COLOR` and a small terminal.
//!
//! Trust in the node is a DID check (TU11): the DID is pinned before the
//! screen opens (`--expect-node`, the `known-nodes` record, or the operator's
//! answer to a question on the ordinary terminal), and checked again before
//! every signed request, including each of the Audit screen's requests.
//!
//! The check is a label check, and it has a window: each request is a fresh
//! connection, so a node swapped in between the check and the request is not
//! detected for that one request, and a signed read that reached it could be
//! replayed within its validity window (reads skip the replay table).

mod catalogue;
mod coding;
mod hardware;
mod host_check;
mod known_nodes;
mod palette;
mod splash;
#[cfg(test)]
mod splash_tests;
#[cfg(test)]
mod tests;
mod worker;

use std::io::{self, IsTerminal as _};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::cursor::Show;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use serde::{Deserialize, Deserializer};
use stratum_node_core::{DidNostr, UnixTime};

use self::host_check::HostCheck;
use self::known_nodes::{known_nodes_path, pin_known_node};
use self::palette::ColorDepth;
use self::worker::{AuditPage, FetchJob, Fetched, Job, Msg, Outcome, ReconnectSpec};
use crate::client::Observer;
use crate::debug_log::DebugLog;
use crate::error::CliError;
use crate::exit;
use crate::output::{sanitize, Output};
use crate::redact::redact;
use crate::session::Session;
use crate::ssh::{Prompting, SshRemote, StderrSink, Tunnel};
use crate::url::LoopbackUrl;
use crate::views::{status_lines, StatusView};
use crate::wire::Readyz;

/// Minimum terminal dimensions (TU4).
pub(crate) const MIN_WIDTH: u16 = 80;
/// Minimum terminal height (TU4).
pub(crate) const MIN_HEIGHT: u16 = 24;

/// How often the live views refresh automatically.
const STATUS_REFRESH: Duration = Duration::from_secs(5);

/// The longest wait between automatic retries of a node that does not answer.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(60);

/// How long the loop waits for a key before it checks for finished work.
const TICK: Duration = Duration::from_millis(100);

/// Maximum character width for a single sanitized display string (TU23).
const MAX_LINE_CHARS: usize = 512;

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
    /// The exchange directory the host flow printed, the same as
    /// `stratum connect --exchange`. With `ssh` it turns the host check on:
    /// the node account is read from its `settled.json`. Without it the check
    /// is not made, and the Status screen says so. Without `ssh` it is refused,
    /// since there is no host to check.
    pub exchange: Option<String>,
    /// Expected node DID to pin before any signed request (TU11).
    pub expect_node: Option<DidNostr>,
    /// Optional path to write redacted request debug lines (TU13). None by default.
    pub debug_log: Option<std::path::PathBuf>,
    /// The `ssh` program to run instead of the one on `PATH`. For tests.
    #[doc(hidden)]
    pub ssh_program: Option<std::path::PathBuf>,
    /// Skip the start-up splash (`--no-splash`, TU50).
    pub no_splash: bool,
    /// Optional SSH destination of a separate Systemscape telemetry receiver.
    pub telemetry_ssh: Option<String>,
    /// Member HTTPS origin for an explicit workspace attach from Coding.
    pub member_origin: Option<crate::CanonicalOrigin>,
    /// Member key path for that attach. Never defaults to the operator key.
    pub member_key_file: Option<std::path::PathBuf>,
}

impl Default for TuiOptions {
    fn default() -> Self {
        Self {
            ssh: None,
            admin_port: 7460,
            exchange: None,
            expect_node: None,
            debug_log: None,
            ssh_program: None,
            no_splash: false,
            telemetry_ssh: None,
            member_origin: None,
            member_key_file: None,
        }
    }
}

/// Operator screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    Applications,
    Status,
    Members,
    Invitations,
    Backups,
    Federation,
    Workspace,
    Audit,
    Upgrade,
    System,
    Activity,
    Coding,
}

impl Screen {
    pub(crate) const ALL: [Self; 12] = [
        Self::Status,
        Self::Members,
        Self::Invitations,
        Self::Backups,
        Self::Federation,
        Self::Workspace,
        Self::Audit,
        Self::Upgrade,
        Self::System,
        Self::Activity,
        Self::Coding,
        Self::Applications,
    ];

    const fn hardware(self) -> bool {
        matches!(self, Self::System | Self::Activity)
    }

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
            Self::System => "9:System",
            Self::Activity => "0:Activity",
            Self::Coding => "C:Coding",
            Self::Applications => "A:Apps",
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
            Self::System => "System · federated hardware",
            Self::Activity => "Activity · federation",
            Self::Coding => "Coding · choose where to work",
            Self::Applications => "Applications · j/k select · Enter review",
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
            Self::Upgrade => Self::System,
            Self::System => Self::Activity,
            Self::Activity => Self::Coding,
            Self::Coding => Self::Applications,
            Self::Applications => Self::Status,
        }
    }

    pub(crate) const fn prev(self) -> Self {
        match self {
            Self::Status => Self::Applications,
            Self::Applications => Self::Coding,
            Self::Coding => Self::Activity,
            Self::Activity => Self::System,
            Self::System => Self::Upgrade,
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

/// Makes every line safe to draw (TU23).
fn bounded(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .map(|line| safe_text(&line, MAX_LINE_CHARS))
        .collect()
}

/// Whether ANSI colours are enabled (honours `NO_COLOR`, TU20).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorMode {
    Color,
    NoColor,
}

/// Maps the value of the `NO_COLOR` environment variable to a colour mode:
/// colour is off when the variable is set to anything but the empty string
/// (<https://no-color.org>).
pub(crate) fn color_mode_from_env(no_color: Option<&std::ffi::OsStr>) -> ColorMode {
    match no_color {
        Some(value) if !value.is_empty() => ColorMode::NoColor,
        _ => ColorMode::Color,
    }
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

/// Orders two release versions as semantic versioning does (a release is
/// newer than its pre-releases, and numeric pre-release parts compare as
/// numbers, so `alpha.9` is older than `alpha.10`), ignoring build metadata.
/// `None` when either is not a version.
pub(crate) fn compare_versions(node: &str, client: &str) -> Option<std::cmp::Ordering> {
    let node = semver::Version::parse(node).ok()?;
    let client = semver::Version::parse(client).ok()?;
    Some((node.major, node.minor, node.patch, &node.pre).cmp(&(
        client.major,
        client.minor,
        client.patch,
        &client.pre,
    )))
}

/// The oldest release the deploy guide has an `Upgrading from` section for.
const OLDEST_GUIDE_SECTION: &str = "0.1.0-alpha.6";

/// The Upgrade screen's pointer into the deploy guide for a node older than
/// the client. The section is named by the release without build metadata, and
/// only when the guide has one for it.
fn guide_line(node: &str, client_version: &str) -> String {
    let release = semver::Version::parse(node).ok().map(|mut v| {
        v.build = semver::BuildMetadata::EMPTY;
        v
    });
    let has_section = compare_versions(node, OLDEST_GUIDE_SECTION)
        .is_some_and(|order| order != std::cmp::Ordering::Less);
    match release {
        Some(release) if has_section => format!(
            "guide:          deploy/README.md, section 'Upgrading from {release}', then each later 'Upgrading from' section up to {client_version}"
        ),
        _ => format!(
            "guide:          deploy/README.md has no per-release section for this build (the oldest is 'Upgrading from {OLDEST_GUIDE_SECTION}'); read its Upgrade chapter"
        ),
    }
}

/// Computes the Upgrade screen lines by comparing the node's reported version
/// with this client's version (TU22). Changes nothing.
///
/// A node older than the client points at the deploy guide's
/// `Upgrading from <node version>` section; a node newer than the client says
/// the client is the older side and points at no guide section.
pub(crate) fn upgrade_lines(node_version: Option<&str>) -> Vec<String> {
    upgrade_lines_for(node_version, env!("CARGO_PKG_VERSION"))
}

/// [`upgrade_lines`] for a given client version.
pub(crate) fn upgrade_lines_for(node_version: Option<&str>, client_version: &str) -> Vec<String> {
    let mut lines = vec![format!("client release: {client_version}")];
    match node_version {
        None => {
            lines.push("node build:     unknown (status not loaded yet)".to_owned());
        }
        Some(raw) => {
            let safe_ver = safe_text(raw, 80);
            lines.push(format!("node build:     {safe_ver}"));
            match compare_versions(raw, client_version) {
                Some(order) => match order {
                    std::cmp::Ordering::Equal => {
                        lines.push("state:          UP TO DATE (node and client match)".to_owned());
                    }
                    std::cmp::Ordering::Less => {
                        lines.push(
                            "state:          NODE IS OLDER than this client (upgrading it is a host action)"
                                .to_owned(),
                        );
                        lines.push(guide_line(raw, client_version));
                    }
                    std::cmp::Ordering::Greater => {
                        lines.push(
                            "state:          CLIENT IS OLDER than the node (update the stratum client on this machine)"
                                .to_owned(),
                        );
                        lines.push(
                            "guide:          none needed for the node; install a client release at or above the node's"
                                .to_owned(),
                        );
                    }
                },
                None => lines.push(
                    "state:          CANNOT COMPARE (a version is not MAJOR.MINOR.PATCH[-pre])"
                        .to_owned(),
                ),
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

/// How the pinned DID was established (TU11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PinSource {
    /// The operator passed `--expect-node`.
    ExpectNode,
    /// An entry from an earlier run in the `known-nodes` file.
    KnownNodes,
    /// The operator answered yes to the question at the start of this run,
    /// and the DID was recorded.
    Confirmed,
}

impl PinSource {
    const fn describe(self) -> &'static str {
        match self {
            Self::ExpectNode => "--expect-node",
            Self::KnownNodes => "the known-nodes record from an earlier run",
            Self::Confirmed => "your confirmation at the start of this run (now in known-nodes)",
        }
    }
}

/// The `signer` and `pod` members of `/readyz`, as the node sends them
/// (`stratum-controller` `ReadyResponse`): `signer` is `{reachable, boot}`,
/// and `pod` is `null` when the node runs without pods, else
/// `{reachable, version, open_registrations, free_bytes}`.
#[derive(Debug, Deserialize)]
struct Subsystems {
    #[serde(default)]
    signer: Option<SignerStatus>,
    #[serde(default, deserialize_with = "pod_field")]
    pod: PodField,
}

#[derive(Debug, Deserialize)]
struct SignerStatus {
    reachable: bool,
}

#[derive(Debug, Deserialize)]
struct PodStatus {
    reachable: bool,
    #[serde(default)]
    version: Option<String>,
}

/// The `pod` member of `/readyz`: absent (an older node), `null` (a node
/// without pods) or the pod server's status.
#[derive(Debug, Default)]
enum PodField {
    #[default]
    Absent,
    NotConfigured,
    Present(PodStatus),
}

/// Keeps a member that is present but `null` apart from one that is absent.
fn pod_field<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PodField, D::Error> {
    Option::<PodStatus>::deserialize(deserializer)
        .map(|pod| pod.map_or(PodField::NotConfigured, PodField::Present))
}

impl SignerStatus {
    const fn word(&self) -> &'static str {
        if self.reachable {
            "reachable"
        } else {
            "unreachable"
        }
    }
}

impl PodStatus {
    const fn word(&self) -> &'static str {
        if self.reachable {
            "reachable"
        } else {
            "unreachable"
        }
    }
}

/// The signer and pod server lines of the Status screen (TU20), as words.
fn subsystem_lines(raw: &serde_json::Value) -> Vec<String> {
    let Ok(subsystems) = Subsystems::deserialize(raw) else {
        return vec!["signer, pod: not readable in this /readyz answer".to_owned()];
    };
    let signer = match subsystems.signer {
        Some(signer) => format!("signer: {}", signer.word()),
        None => "signer: not reported by this node".to_owned(),
    };
    let pod = match subsystems.pod {
        PodField::Absent => "pod: not reported by this node".to_owned(),
        PodField::NotConfigured => "pod: not configured".to_owned(),
        PodField::Present(pod) => match &pod.version {
            Some(version) => format!("pod: {} (version {})", pod.word(), safe_text(version, 40)),
            None => format!("pod: {}", pod.word()),
        },
    };
    vec![signer, pod]
}

/// Whether the host-side check has refused on a reconnect (#157).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostState {
    /// No refusal: requests are sent as usual.
    Unrefused,
    /// The last host check refused: nothing signed is sent until a
    /// reconnect's check passes.
    Refused,
}

/// Complete render state of the TUI, decoupled from I/O so `TestBackend` tests
/// can inspect every screen directly (TU4, TU20-TU24).
#[derive(Debug, Clone)]
pub(crate) struct TuiState {
    pub(crate) screen: Screen,
    pub(crate) scroll: usize,
    pub(crate) show_help: bool,
    pub(crate) color_mode: ColorMode,
    /// What the terminal can show of the palette (TU57).
    pub(crate) depth: ColorDepth,
    pub(crate) disconnected: bool,
    /// The host check refused on a reconnect (#157): nothing signed is sent
    /// until a later reconnect's check passes.
    pub(crate) host: HostState,
    /// The Status screen's line about the host check (#157): `None` without
    /// `--ssh`, where there is no host to check.
    pub(crate) host_note: Option<String>,
    pub(crate) target_label: String,
    pub(crate) pin_state: PinState,
    pub(crate) pin_source: Option<PinSource>,
    pub(crate) last_error: Option<String>,
    /// The latest line `ssh` wrote to standard error, sanitised.
    pub(crate) ssh_note: Option<String>,
    /// What was asked for while a job was running and waits for it to end.
    pub(crate) pending: Option<&'static str>,
    pub(crate) node_version: Option<String>,
    pub(crate) status_word: String,
    pub(crate) restored_hold: bool,
    pub(crate) status_lines: Vec<String>,
    pub(crate) members_lines: Vec<String>,
    pub(crate) invitations_lines: Vec<String>,
    pub(crate) backups_lines: Vec<String>,
    pub(crate) federation_lines: Vec<String>,
    catalogue: catalogue::Menu,
    pub(crate) workspace_lines: Vec<String>,
    pub(crate) audit_lines: Vec<String>,
    pub(crate) audit_cursor: Option<u64>,
    pub(crate) audit_records: Vec<String>,
    hardware: hardware::Panels,
    coding: coding::Menu,
}

impl TuiState {
    pub(crate) fn new(target_label: &str, color_mode: ColorMode) -> Self {
        Self {
            screen: Screen::Status,
            scroll: 0,
            show_help: false,
            color_mode,
            depth: match color_mode {
                ColorMode::Color => ColorDepth::True,
                ColorMode::NoColor => ColorDepth::None,
            },
            disconnected: false,
            host: HostState::Unrefused,
            host_note: None,
            target_label: safe_text(target_label, 80),
            pin_state: PinState::Unpinned,
            pin_source: None,
            last_error: None,
            ssh_note: None,
            pending: None,
            node_version: None,
            status_word: "LOADING".to_owned(),
            restored_hold: false,
            status_lines: vec!["loading status...".to_owned()],
            members_lines: vec!["press r to load members".to_owned()],
            invitations_lines: vec!["press r to load invitations".to_owned()],
            backups_lines: vec!["press r to load backups".to_owned()],
            federation_lines: vec!["press r to load federation peers".to_owned()],
            catalogue: catalogue::Menu::default(),
            workspace_lines: vec!["press r to load workspace slots".to_owned()],
            audit_lines: vec!["press r to load audit checkpoint".to_owned()],
            audit_cursor: None,
            audit_records: Vec::new(),
            hardware: hardware::Panels::default(),
            coding: coding::Menu::default(),
        }
    }

    /// Pins the node DID for this session, and says how it was established.
    pub(crate) fn pin(&mut self, did: DidNostr, source: PinSource) {
        self.pin_state = PinState::Pinned(did);
        self.pin_source = Some(source);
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
                return Err(CliError::Local(
                    "no node DID is pinned; refusing to take a node's own word for it".to_owned(),
                ));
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
                self.pin_state = PinState::Pinned(pinned);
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
        lines.extend(subsystem_lines(raw));
        self.status_lines = lines;
        Ok(())
    }

    /// Applies a finished worker job. Returns whether the node answered as
    /// the pinned node: `false` backs the automatic retries off.
    fn apply_outcome(&mut self, screen: Screen, outcome: Outcome) -> bool {
        match outcome {
            Outcome::Fetched(fetched) => match self.apply_fetched(screen, fetched) {
                Ok(()) => !screen.hardware() || !self.hardware.failed(),
                Err(err) => {
                    self.fail(&err);
                    false
                }
            },
            Outcome::Mismatch { pinned, observed } => {
                self.pin_state = PinState::Mismatched(pinned);
                self.disconnected = true;
                self.last_error = Some(safe_text(
                    &format!(
                        "node DID changed: pinned {pinned}, the node now reports {observed}; \
                         no signed request was sent. Press c to reconnect, or q to quit"
                    ),
                    MAX_LINE_CHARS,
                ));
                false
            }
            // After a refused host check the refusal stays as the reason: a
            // later reconnect that fails at ssh says so on the status line.
            Outcome::Failed(_) if self.host == HostState::Refused => false,
            Outcome::Failed(err) => {
                self.fail(&err);
                false
            }
            Outcome::HostRefused(err) => {
                self.host = HostState::Refused;
                self.disconnected = true;
                self.last_error = Some(safe_text(
                    &format!(
                        "REFUSED by the host check, nothing signed is sent: {err}. Press c to \
                         check again, or q to quit"
                    ),
                    MAX_LINE_CHARS,
                ));
                false
            }
        }
    }

    /// Shows an error. A node that cannot be reached, or does not answer in
    /// time, is `disconnected`.
    fn fail(&mut self, err: &CliError) {
        if matches!(err, CliError::Unreachable { .. } | CliError::TimedOut(_)) {
            self.disconnected = true;
        }
        self.last_error = Some(safe_text(&err.to_string(), MAX_LINE_CHARS));
    }

    fn apply_fetched(&mut self, screen: Screen, fetched: Fetched) -> Result<(), CliError> {
        match fetched {
            Fetched::Ready { ready, raw } => self.apply_readyz(&ready, &raw)?,
            Fetched::Lines(lines) => *self.lines_mut(screen) = lines,
            Fetched::Applications(rows) => self.catalogue.update(rows),
            Fetched::Audit(page) => self.apply_audit(page),
            Fetched::Hardware(batch) => {
                self.hardware.update(batch);
                if self.screen.hardware() && self.scroll >= self.active_lines().len() {
                    self.scroll = 0;
                }
            }
        }
        // The worker checked the DID before this answer: a node that is the
        // pinned one again is no longer a mismatch, on whichever screen.
        if let PinState::Mismatched(did) = self.pin_state {
            self.pin_state = PinState::Pinned(did);
        }
        self.disconnected = false;
        self.last_error = None;
        Ok(())
    }

    /// The stored lines of `screen`.
    fn lines_mut(&mut self, screen: Screen) -> &mut Vec<String> {
        match screen {
            Screen::Status
            | Screen::Upgrade
            | Screen::System
            | Screen::Activity
            | Screen::Applications
            | Screen::Coding => &mut self.status_lines,
            Screen::Members => &mut self.members_lines,
            Screen::Invitations => &mut self.invitations_lines,
            Screen::Backups => &mut self.backups_lines,
            Screen::Federation => &mut self.federation_lines,
            Screen::Workspace => &mut self.workspace_lines,
            Screen::Audit => &mut self.audit_lines,
        }
    }

    fn apply_audit(&mut self, page: AuditPage) {
        if let Some(cursor) = page.cursor {
            self.audit_cursor = Some(cursor);
        }
        if self.audit_records.is_empty() {
            self.audit_records = page.tail;
        } else if page.has_records {
            self.audit_records.extend(page.tail);
            if self.audit_records.len() > MAX_AUDIT_TAIL_LINES {
                let drop_n = self.audit_records.len() - MAX_AUDIT_TAIL_LINES;
                self.audit_records.drain(..drop_n);
            }
        }
        let mut lines = page.checkpoint;
        lines.push(String::new());
        lines.extend(self.audit_records.iter().cloned());
        self.audit_lines = lines;
    }

    /// What the Status screen says about trust in this node (TU11).
    fn trust_lines(&self) -> Vec<String> {
        let (PinState::Pinned(did) | PinState::Mismatched(did)) = self.pin_state else {
            return Vec::new();
        };
        let mut lines = vec![String::new(), format!("pinned node DID: {did}")];
        if let Some(source) = self.pin_source {
            lines.push(format!("pinned by:       {}", source.describe()));
        }
        if let Some(note) = &self.host_note {
            lines.push(format!("host check:      {note}"));
        }
        if matches!(self.pin_state, PinState::Mismatched(_)) {
            lines.push("MISMATCH: the node now reports a different DID".to_owned());
        }
        lines.push(
            "This is a label check: a node reports its own DID. The SSH host key is what \
             identifies the host."
                .to_owned(),
        );
        lines
    }

    pub(crate) fn active_lines(&self) -> Vec<String> {
        match self.screen {
            Screen::Status => {
                let mut lines = self.status_lines.clone();
                lines.extend(self.trust_lines());
                lines
            }
            Screen::Members => self.members_lines.clone(),
            Screen::Invitations => self.invitations_lines.clone(),
            Screen::Backups => self.backups_lines.clone(),
            Screen::Federation => self.federation_lines.clone(),
            Screen::Applications => self.catalogue.lines(),
            Screen::Workspace => self.workspace_lines.clone(),
            Screen::Audit => self.audit_lines.clone(),
            Screen::Coding => self.coding.lines(),
            Screen::Upgrade => upgrade_lines(self.node_version.as_deref()),
            Screen::System | Screen::Activity => self
                .hardware
                .lines(self.screen, ColorDepth::None)
                .into_iter()
                .map(|l| l.to_string())
                .collect(),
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
        if self.screen == Screen::Applications && self.catalogue.handle(key.code) {
            self.scroll = 0;
            return Action::None;
        }
        if self.screen == Screen::Coding && self.coding.confirm {
            self.coding.launch = key.code == KeyCode::Char('y');
            self.coding.confirm = false;
            return Action::None;
        }
        match key.code {
            KeyCode::Char('A') => self.switch(Screen::Applications),
            KeyCode::Char('C') => self.switch(Screen::Coding),
            KeyCode::Enter if self.screen == Screen::Coding => {
                self.coding.enter();
                Action::None
            }
            KeyCode::Down | KeyCode::Up | KeyCode::Char('j' | 'k')
                if self.screen == Screen::Coding =>
            {
                self.coding
                    .select(matches!(key.code, KeyCode::Down | KeyCode::Char('j')));
                Action::None
            }
            KeyCode::Enter | KeyCode::Char('f') if self.screen.hardware() => {
                self.hardware.flat = !self.hardware.flat;
                self.scroll = 0;
                Action::None
            }
            KeyCode::Char('[' | ']') if self.screen.hardware() => {
                self.hardware.cycle(key.code == KeyCode::Char(']'));
                self.scroll = 0;
                Action::None
            }
            KeyCode::Char('q') | KeyCode::Esc => Action::Quit,
            KeyCode::Char('?') => {
                self.show_help = true;
                Action::None
            }
            KeyCode::Char('r') => Action::Refresh,
            KeyCode::Char('c') => Action::Reconnect,
            KeyCode::Char('1') => self.switch(Screen::Status),
            KeyCode::Char('2') => self.switch(Screen::Members),
            KeyCode::Char('3') => self.switch(Screen::Invitations),
            KeyCode::Char('4') => self.switch(Screen::Backups),
            KeyCode::Char('5') => self.switch(Screen::Federation),
            KeyCode::Char('6') => self.switch(Screen::Workspace),
            KeyCode::Char('7') => self.switch(Screen::Audit),
            KeyCode::Char('8') => self.switch(Screen::Upgrade),
            KeyCode::Char('9') => self.switch(Screen::System),
            KeyCode::Char('0') => self.switch(Screen::Activity),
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

/// Navigation and read actions. Coding confirms a separate hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    None,
    Refresh,
    Reconnect,
    Quit,
}

/// One key binding (TU24): what the footer and the help screen show for it,
/// and the keys themselves. Both screens are drawn from this table.
pub(crate) struct Binding {
    pub(crate) footer: &'static str,
    pub(crate) help_keys: &'static str,
    pub(crate) help_text: &'static str,
    /// The keys, for the tests that check the table against `handle_key`.
    #[cfg(test)]
    pub(crate) keys: &'static [KeyCode],
}

/// Every key the interface acts on. Ctrl-C quits as well.
pub(crate) const BINDINGS: &[Binding] = &[
    Binding {
        footer: "1-9/0:tabs C:code A:apps",
        help_keys: "1..9, 0, C, A",
        help_text: "Switch screen (Status, Members, Invites, Backups, Federation, Workspace, \
                    Audit, Upgrade, System, Activity, Coding, Applications)",
        #[cfg(test)]
        keys: &[
            KeyCode::Char('1'),
            KeyCode::Char('2'),
            KeyCode::Char('3'),
            KeyCode::Char('4'),
            KeyCode::Char('5'),
            KeyCode::Char('6'),
            KeyCode::Char('7'),
            KeyCode::Char('8'),
            KeyCode::Char('9'),
            KeyCode::Char('0'),
            KeyCode::Char('C'),
            KeyCode::Char('A'),
        ],
    },
    Binding {
        footer: "f/Enter:3D [ ]:host",
        help_keys: "f/Enter, [ ]",
        help_text: "3D/detail, previous/next host. Coding: Enter then y to launch",
        #[cfg(test)]
        keys: &[
            KeyCode::Char('f'),
            KeyCode::Enter,
            KeyCode::Char('['),
            KeyCode::Char(']'),
            KeyCode::Char('y'),
        ],
    },
    Binding {
        footer: "Tab:next",
        help_keys: "Tab/Shift-Tab",
        help_text: "Next / previous screen",
        #[cfg(test)]
        keys: &[KeyCode::Tab, KeyCode::BackTab],
    },
    Binding {
        footer: "j/k:scroll",
        help_keys: "j/k, Up/Down",
        help_text: "Scroll current screen. In Apps use j/k to select and arrows to scroll",
        #[cfg(test)]
        keys: &[
            KeyCode::Char('j'),
            KeyCode::Char('k'),
            KeyCode::Up,
            KeyCode::Down,
        ],
    },
    Binding {
        footer: "r:refresh",
        help_keys: "r",
        help_text: "Refresh current screen",
        #[cfg(test)]
        keys: &[KeyCode::Char('r')],
    },
    Binding {
        footer: "c:reconnect",
        help_keys: "c",
        help_text: "Reconnect the ssh forward and re-check the node DID",
        #[cfg(test)]
        keys: &[KeyCode::Char('c')],
    },
    Binding {
        footer: "?:help",
        help_keys: "?",
        help_text: "Toggle this help screen",
        #[cfg(test)]
        keys: &[KeyCode::Char('?')],
    },
    Binding {
        footer: "q/Esc:quit",
        help_keys: "q / Esc",
        help_text: "Quit (or close help)",
        #[cfg(test)]
        keys: &[KeyCode::Char('q'), KeyCode::Esc],
    },
];

/// The footer: every binding's key (TU24).
fn footer_text() -> String {
    let words: Vec<&str> = BINDINGS.iter().map(|b| b.footer).collect();
    words.join("  ")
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

fn draw_help(frame: &mut Frame<'_>, area: Rect) {
    let popup = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage(15),
            Constraint::Percentage(70),
            Constraint::Percentage(15),
        ])
        .split(area)[1];
    let popup = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(10),
            Constraint::Percentage(80),
            Constraint::Percentage(10),
        ])
        .split(popup)[1];
    let mut help_lines = vec![Line::raw("Keyboard controls (no mouse required):")];
    for binding in BINDINGS {
        help_lines.push(Line::raw(format!(
            "  {:<14}{}",
            binding.help_keys, binding.help_text
        )));
    }
    help_lines.extend([
        Line::raw(""),
        Line::raw("Coding and Apps require Enter then y to confirm changes."),
        Line::raw("DID pin note: /readyz DID is a label check; SSH host key is the trust anchor."),
    ]);
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(help_lines)
            .block(Block::default().borders(Borders::ALL).title("Help"))
            .wrap(Wrap { trim: false }),
        popup,
    );
}

fn draw_header(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    const SHORT: [&str; 12] = [
        "1:Status",
        "2:Members",
        "3:I",
        "4:B",
        "5:F",
        "6:W",
        "7:A",
        "8:U",
        "9:System",
        "0:Activity",
        "C:Coding",
        "A:Apps",
    ];
    let mut tab_spans = Vec::new();
    for (i, screen) in Screen::ALL.into_iter().enumerate() {
        let style = if screen == state.screen {
            match state.color_mode {
                ColorMode::NoColor => {
                    Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
                }
                ColorMode::Color => state
                    .depth
                    .fg(palette::DREAMLAB_PURPLE)
                    .add_modifier(Modifier::BOLD),
            }
        } else {
            match state.color_mode {
                ColorMode::NoColor => Style::default(),
                ColorMode::Color => state.depth.fg(palette::MUTED),
            }
        };
        tab_spans.push(Span::styled(
            if area.width < 119 {
                SHORT[i]
            } else {
                screen.label()
            },
            style,
        ));
        tab_spans.push(Span::raw(" "));
    }
    let conn_word = if state.host == HostState::Refused {
        Span::styled("REFUSED", style_accent(state.color_mode, Color::Red))
    } else if state.disconnected {
        Span::styled("DISCONNECTED", style_accent(state.color_mode, Color::Red))
    } else {
        Span::styled(
            state.status_word.as_str(),
            style_accent(state.color_mode, Color::Green),
        )
    };

    // The name, one stratum colour a letter, then the target.
    let name = "STRATUM";
    let mut title: Vec<Span<'_>> = name
        .chars()
        .enumerate()
        .map(|(i, ch)| {
            let rgb = palette::stratum(u32::try_from(i).unwrap_or(0), 7);
            let style = match state.color_mode {
                ColorMode::NoColor => Style::default().add_modifier(Modifier::BOLD),
                ColorMode::Color => state.depth.fg(rgb).add_modifier(Modifier::BOLD),
            };
            Span::styled(ch.to_string(), style)
        })
        .collect();
    title.push(Span::raw(" TUI  "));
    title.push(conn_word);
    title.push(Span::raw(format!("  [{}]", state.target_label)));
    let rule = match state.color_mode {
        ColorMode::NoColor => Style::default(),
        ColorMode::Color => state.depth.fg(palette::RULE),
    };
    let header = Paragraph::new(Line::from(tab_spans)).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(rule)
            .title(Line::from(title)),
    );
    frame.render_widget(header, area);
}

fn draw_body(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    if state.screen.hardware()
        && state.last_error.is_none()
        && !state.show_help
        && state
            .hardware
            .draw_3d(frame, area, state.screen, state.depth)
    {
        return;
    }
    let mut body_lines: Vec<Line<'_>> = Vec::new();
    if let Some(err) = &state.last_error {
        body_lines.push(Line::from(Span::styled(
            format!("ERROR: {}", safe_text(err, MAX_LINE_CHARS)),
            style_accent(state.color_mode, Color::Red),
        )));
        body_lines.push(Line::raw(""));
    }
    if state.screen.hardware() {
        body_lines.extend(state.hardware.lines(state.screen, state.depth));
    } else {
        for line in state.active_lines() {
            body_lines.push(Line::raw(safe_text(&line, MAX_LINE_CHARS)));
        }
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
    frame.render_widget(body, area);
}

/// The status line (the latest `ssh` message) above the key footer (TU24).
fn draw_footer(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(area);
    let pending = state
        .pending
        .map_or_else(String::new, |what| format!("{what}  "));
    let ssh = state
        .ssh_note
        .as_deref()
        .map_or_else(String::new, |line| format!("ssh: {}", safe_text(line, 200)));
    let note = format!("{pending}{ssh}");
    frame.render_widget(
        Paragraph::new(note).style(style_dim(state.color_mode)),
        rows[0],
    );
    frame.render_widget(
        Paragraph::new(footer_text())
            .style(style_dim(state.color_mode))
            .wrap(Wrap { trim: true }),
        rows[1],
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
            Constraint::Length(3),
        ])
        .split(area);
    draw_header(frame, chunks[0], state);
    draw_body(frame, chunks[1], state);
    draw_footer(frame, chunks[2], state);
    if state.show_help {
        draw_help(frame, area);
    }
}

/// How long to wait before the next automatic try: the usual refresh interval
/// while the node answers, then 5 s, doubling to 60 s while it does not.
pub(crate) fn retry_delay(failures: u32) -> Duration {
    if failures == 0 {
        return STATUS_REFRESH;
    }
    let steps = failures.saturating_sub(1).min(4);
    Duration::from_secs(5_u64.saturating_mul(1_u64 << steps)).min(MAX_RETRY_DELAY)
}

/// Restores the terminal and the panic hook when the interface returns, and
/// on a panic (the release profile aborts on panic, so a hook, not `Drop`,
/// does it there).
struct TerminalGuard {
    previous_hook: Arc<PanicHook>,
}

type PanicHook = dyn Fn(&std::panic::PanicHookInfo<'_>) + Send + Sync + 'static;

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(
        io::stdout(),
        event::DisableFocusChange,
        LeaveAlternateScreen,
        Show
    );
}

impl TerminalGuard {
    fn enter() -> Result<Self, CliError> {
        let previous_hook: Arc<PanicHook> = Arc::from(std::panic::take_hook());
        let for_hook = Arc::clone(&previous_hook);
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            for_hook(info);
        }));
        let guard = Self { previous_hook };
        enable_raw_mode().map_err(|e| CliError::Local(format!("cannot enable raw mode: {e}")))?;
        execute!(io::stdout(), EnterAlternateScreen, event::EnableFocusChange)
            .map_err(|e| CliError::Local(format!("cannot enter alternate screen: {e}")))?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
        let _ = std::panic::take_hook();
        let previous = Arc::clone(&self.previous_hook);
        std::panic::set_hook(Box::new(move |info| previous(info)));
    }
}

/// The signals the interface stops for (S3).
const STOP_SIGNALS: [i32; 3] = [
    signal_hook::consts::SIGTERM,
    signal_hook::consts::SIGHUP,
    signal_hook::consts::SIGQUIT,
];

/// The flag of the default-action hooks, which are registered once per
/// process, the first time it is asked for.
fn default_action_hooks() -> Result<Arc<AtomicBool>, CliError> {
    static HOOKS: std::sync::Mutex<Option<Arc<AtomicBool>>> = std::sync::Mutex::new(None);
    let mut hooks = HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(armed) = hooks.as_ref() {
        return Ok(Arc::clone(armed));
    }
    let armed = Arc::new(AtomicBool::new(false));
    for signal in STOP_SIGNALS {
        signal_hook::flag::register_conditional_default(signal, Arc::clone(&armed))
            .map_err(|e| CliError::Local(format!("cannot watch for signals: {e}")))?;
    }
    *hooks = Some(Arc::clone(&armed));
    Ok(armed)
}

/// Records which of SIGTERM, SIGHUP or SIGQUIT arrived (S3), so that the
/// terminal can be restored before the process ends. Raw mode switches off the
/// keys that raise signals. Coding gives the child its own foreground group.
///
/// When this is dropped the recording hooks are removed and the signals act as
/// their default action again: one hook per signal, registered the first time
/// and never removed (`signal-hook` cannot put the old disposition back),
/// carries out the default action (it ends the process) while the shared
/// `armed` flag is set. The flag is set on drop and cleared by the next
/// [`install`](Self::install), so a second interface in the same process is
/// not ended by the first one's hook.
/// `signal-hook` cannot read the disposition a signal had before, so a signal
/// that was ignored (under `nohup`, say) or handled by the caller before the
/// interface started comes back as the default, not as it was.
struct Signals {
    /// The number of the signal that arrived, or 0.
    which: Arc<AtomicUsize>,
    /// Set when the interface is over: the default action applies.
    armed: Arc<AtomicBool>,
    ids: Vec<signal_hook::SigId>,
}

impl Signals {
    fn install() -> Result<Self, CliError> {
        let which = Arc::new(AtomicUsize::new(0));
        let armed = default_action_hooks()?;
        armed.store(false, Ordering::SeqCst);
        let mut ids = Vec::new();
        for signal in STOP_SIGNALS {
            let number = usize::try_from(signal).unwrap_or(0);
            let id = signal_hook::flag::register_usize(signal, Arc::clone(&which), number)
                .map_err(|e| CliError::Local(format!("cannot watch for signals: {e}")))?;
            ids.push(id);
        }
        Ok(Self { which, armed, ids })
    }

    fn which(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.which)
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        for id in &self.ids {
            signal_hook::low_level::unregister(*id);
        }
        self.armed.store(true, Ordering::SeqCst);
    }
}

/// The pieces the loop runs on.
struct RunnerParts {
    state: TuiState,
    session: Session,
    tunnel: Option<Tunnel>,
    pinned: DidNostr,
    reconnect: Option<ReconnectSpec>,
    ssh_lines: Receiver<String>,
    stop: Arc<AtomicUsize>,
    log: Option<Arc<DebugLog>>,
}

/// The kind of request in flight or waiting for the current job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Queued {
    Refresh,
    Reconnect,
}

/// The interface's side of the work: what is shown, what is in flight, and
/// when to ask again. It never touches the network itself.
struct Runner {
    state: TuiState,
    session: Session,
    /// Owns the `ssh` forward; replaced on reconnect.
    tunnel: Option<Tunnel>,
    pinned: DidNostr,
    reconnect: Option<ReconnectSpec>,
    focused: bool,
    hardware_source: Option<Arc<hardware::Source>>,
    jobs: Sender<Job>,
    msgs: Receiver<Msg>,
    ssh_lines: Receiver<String>,
    in_flight: Option<Queued>,
    /// What was asked for while another job was running: it runs when that
    /// job ends. A reconnect is not replaced by a refresh.
    queued: Option<Queued>,
    /// The worker is gone: nothing more can be asked of it.
    worker_lost: bool,
    failures: u32,
    last_done: Instant,
    stop: Arc<AtomicUsize>,
    log: Option<Arc<DebugLog>>,
}

impl Runner {
    fn new(parts: RunnerParts) -> Self {
        let (jobs, job_rx) = mpsc::channel();
        let (msg_tx, msgs) = mpsc::channel();
        worker::spawn(job_rx, msg_tx);
        Self {
            state: parts.state,
            session: parts.session,
            tunnel: parts.tunnel,
            pinned: parts.pinned,
            reconnect: parts.reconnect,
            focused: true,
            hardware_source: None,
            jobs,
            msgs,
            ssh_lines: parts.ssh_lines,
            in_flight: None,
            queued: None,
            worker_lost: false,
            failures: 0,
            last_done: Instant::now(),
            stop: parts.stop,
            log: parts.log,
        }
    }

    /// Asks for the active screen to be refreshed now.
    fn refresh(&mut self) {
        // After a refused host check nothing signed is sent, whatever asks
        // (`r`, the automatic refresh, a queued refresh), until a reconnect's
        // check passes.
        if self.state.host == HostState::Refused {
            self.drop_queued_refresh();
            return;
        }
        if self.in_flight.is_some() {
            self.queue(Queued::Refresh);
            return;
        }
        if self.state.screen.hardware() && (!self.focused || self.state.show_help) {
            self.drop_queued_refresh();
            return;
        }
        let job = Job::Fetch(FetchJob {
            session: self.session.clone(),
            screen: self.state.screen,
            pinned: self.pinned,
            audit_cursor: self.state.audit_cursor,
            source: self.hardware_source.clone(),
        });
        self.send(job);
    }

    /// A refresh kept for later is not run after a refusal, so it is not
    /// shown as pending either.
    fn drop_queued_refresh(&mut self) {
        if self.queued == Some(Queued::Refresh) {
            self.queued = None;
            self.state.pending = None;
        }
    }

    /// Opens the forward again and checks the node DID on it, or, with no
    /// forward, simply refreshes.
    fn reconnect(&mut self) {
        let Some(spec) = self.reconnect.clone() else {
            self.refresh();
            return;
        };
        if self.in_flight == Some(Queued::Reconnect) {
            return;
        }
        if self.in_flight.is_some() {
            self.queue(Queued::Reconnect);
            return;
        }
        self.note_log("reconnect requested");
        self.send(Job::Reconnect {
            base: self.session.clone(),
            spec,
            pinned: self.pinned,
        });
    }

    /// Keeps a request for when the running job ends. A reconnect stays
    /// queued until it runs; a later refresh does not replace it.
    fn queue(&mut self, what: Queued) {
        if self.queued != Some(Queued::Reconnect) {
            self.queued = Some(what);
        }
        self.state.pending = Some(match self.queued {
            Some(Queued::Reconnect) => "reconnect pending",
            _ => "refresh pending",
        });
    }

    fn send(&mut self, job: Job) {
        self.queued = None;
        self.state.pending = None;
        if self.worker_lost {
            return;
        }
        let request = match &job {
            Job::Fetch(_) | Job::Catalogue { .. } => Queued::Refresh,
            Job::Reconnect { .. } => Queued::Reconnect,
        };
        if self.jobs.send(job).is_ok() {
            self.in_flight = Some(request);
        } else {
            self.lose_worker();
        }
    }

    /// The worker thread has ended (it panicked): say so once and stop asking.
    fn lose_worker(&mut self) {
        self.worker_lost = true;
        self.in_flight = None;
        self.state.disconnected = true;
        self.state.last_error = Some(
            "the background worker has stopped; nothing more can be fetched. Press q to quit and \
             start the interface again"
                .to_owned(),
        );
    }

    fn note_log(&self, text: &str) {
        if let Some(log) = &self.log {
            log.line(text);
        }
    }

    /// Applies what the worker has finished and what `ssh` has said.
    fn pump(&mut self) {
        while let Ok(line) = self.ssh_lines.try_recv() {
            self.state.ssh_note = Some(safe_text(&line, 200));
        }
        loop {
            match self.msgs.try_recv() {
                Ok(msg) => self.apply_msg(msg),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !self.worker_lost {
                        self.lose_worker();
                    }
                    break;
                }
            }
        }
    }

    fn apply_msg(&mut self, msg: Msg) {
        self.in_flight = None;
        self.last_done = Instant::now();
        let (screen, outcome) = match msg {
            Msg::Done { screen, outcome } => (screen, outcome),
            Msg::Reconnected { link, outcome } => {
                if matches!(outcome, Outcome::HostRefused(_)) {
                    self.state.host_note = Some("REFUSED (see the error line)".to_owned());
                    // The forward that was open goes to the port the host
                    // just rejected: drop it, so nothing can sign through it.
                    self.tunnel = None;
                    self.state.host = HostState::Refused;
                    self.drop_queued_refresh();
                } else if link.is_some() {
                    self.state.host = HostState::Unrefused;
                    if self
                        .reconnect
                        .as_ref()
                        .is_some_and(|spec| spec.check.is_some())
                    {
                        self.state.host_note = Some(format!("passed at {}", utc_clock()));
                    }
                }
                if let Some(link) = link {
                    let (tunnel, session) = *link;
                    self.tunnel = Some(tunnel);
                    self.session = session;
                    // The new forward always needs a fetch. It starts on
                    // the same tick and needs no pending indicator.
                    if self.queued != Some(Queued::Reconnect) {
                        self.queued = Some(Queued::Refresh);
                        self.state.pending = None;
                    }
                }
                (Screen::Status, outcome)
            }
        };
        if let Outcome::Mismatch { observed, .. } = &outcome {
            self.note_log(&format!("node DID mismatch: node reported {observed}"));
        }
        if self.state.apply_outcome(screen, outcome) {
            self.failures = 0;
        } else {
            self.failures = self.failures.saturating_add(1);
        }
    }

    /// Whether an automatic refresh is due: Status, Audit and hardware screens
    /// follow the node, and a node that does not answer is retried on any
    /// screen, backing off.
    fn auto_due(&self) -> bool {
        if self.state.screen.hardware() && (!self.focused || self.state.show_help) {
            return false;
        }
        let follows = matches!(self.state.screen, Screen::Status | Screen::Audit)
            || self.state.screen.hardware()
            || self.state.disconnected;
        let interval = if self.state.screen.hardware() && !self.state.disconnected {
            Duration::from_secs(15_u64 << self.failures.min(2))
        } else {
            retry_delay(self.failures)
        };
        follows && self.last_done.elapsed() >= interval
    }

    fn tick(&mut self) {
        if self.in_flight.is_some() {
            return;
        }
        match self.queued {
            Some(Queued::Reconnect) => self.reconnect(),
            Some(Queued::Refresh) => self.refresh(),
            None if self.auto_due() && !self.worker_lost => self.refresh(),
            None => {}
        }
    }
}

/// Reads the next terminal event, waiting at most `timeout`.
fn terminal_event(timeout: Duration) -> io::Result<Option<Event>> {
    if event::poll(timeout)? {
        event::read().map(Some)
    } else {
        Ok(None)
    }
}

/// The input loop: draw, take a key, apply finished work, ask for more. It
/// returns `Ok(true)` on quit and `Ok(false)` when a signal asked it to stop.
fn run_loop<B: Backend>(
    terminal: &mut Terminal<B>,
    runner: &mut Runner,
    next_event: &mut dyn FnMut(Duration) -> io::Result<Option<Event>>,
) -> Result<bool, CliError> {
    loop {
        if runner.focused || !runner.state.screen.hardware() {
            terminal
                .draw(|frame| draw(frame, &runner.state))
                .map_err(|e| CliError::Local(format!("draw error: {e}")))?;
        }
        if runner.stop.load(Ordering::Relaxed) != 0 {
            return Ok(false);
        }
        let event = next_event(TICK).map_err(|e| CliError::Local(format!("event error: {e}")))?;
        match event {
            Some(Event::FocusLost) => runner.focused = false,
            Some(Event::FocusGained | Event::Key(_)) => runner.focused = true,
            _ => {}
        }
        if let Some(Event::Key(key)) = event {
            match runner.state.handle_key(key) {
                Action::Quit => return Ok(true),
                Action::Refresh => runner.refresh(),
                Action::Reconnect => runner.reconnect(),
                Action::None => {}
            }
        }
        if let Some((application, action)) = runner.state.catalogue.submit.take() {
            if runner.state.host == HostState::Refused
                || !matches!(runner.state.pin_state, PinState::Pinned(_))
                || runner.state.disconnected
                || runner.state.last_error.is_some()
                || runner.in_flight.is_some()
                || runner.worker_lost
            {
                runner.state.catalogue.notice =
                    Some("Busy or disconnected. Refresh and review again.".into());
            } else {
                runner.state.catalogue.notice = Some("Submitting catalogue change…".into());
                runner.send(Job::Catalogue {
                    session: runner.session.clone(),
                    pinned: runner.pinned,
                    application,
                    action,
                });
            }
        }
        if runner.state.coding.launch {
            return Ok(true);
        }
        runner.pump();
        runner.tick();
    }
}

/// What `--ssh` or the local URL resolved to.
struct Link {
    tunnel: Option<Tunnel>,
    session: Session,
    /// What the screen calls the node.
    label: String,
    /// The `known-nodes` key: the SSH destination, or the node URL.
    key: String,
    reconnect: Option<ReconnectSpec>,
}

/// The question asked on the ordinary terminal at the first sighting of a
/// node (TU11): where, and which DID, before anything is recorded.
pub(crate) fn first_sighting_question(key: &str, observed: DidNostr) -> String {
    format!(
        "First connection to {}.\n\
         The node there reports this DID: {observed}\n\
         A node reports its own DID, so this is a label check, not proof of the host. \
         Check the DID with the node's operator. Over SSH the host key is what identifies \
         the host.\n\
         Pin this DID for {} and record it in known-nodes?",
        sanitize(key),
        sanitize(key)
    )
}

/// Pins the node DID before the screen opens (TU11): `--expect-node`, else the
/// `known-nodes` record, else the operator's answer.
fn establish_pin(
    output: Output,
    expect: Option<DidNostr>,
    key: &str,
    observed: DidNostr,
) -> Result<PinSource, CliError> {
    if let Some(expected) = expect {
        if observed != expected {
            return Err(CliError::Refused(format!(
                "node DID mismatch: --expect-node is {expected}, node reported {observed} \
                 (label check; SSH host key is the trust anchor)"
            )));
        }
        return Ok(PinSource::ExpectNode);
    }
    let path = known_nodes_path().ok_or_else(|| {
        CliError::Usage(
            "cannot locate known-nodes file (neither XDG_CONFIG_HOME nor HOME is set \
             to an absolute path); pass --expect-node <DID> to pin the node"
                .to_owned(),
        )
    })?;
    pin_known_node(&path, key, observed, || {
        match output.confirm(&first_sighting_question(key, observed))? {
            Some(answer) => Ok(answer),
            None => Err(CliError::Refused(format!(
                "first connection to {}: the node's DID cannot be confirmed without a \
                 terminal on standard input; nothing was recorded. Pass --expect-node <DID>",
                sanitize(key)
            ))),
        }
    })
}

impl Session {
    /// `stratum tui`: operator terminal UI (TU1-TU24, TU50-TU59).
    ///
    /// # Errors
    ///
    /// Refuses `--json`, `TERM=dumb`, or non-terminal stdin/stdout without
    /// drawing; refuses a node DID that is not the pinned one before any
    /// signed request; refuses a first sighting the operator does not
    /// confirm, and records nothing then.
    ///
    /// On SIGTERM, SIGHUP or SIGQUIT it restores the terminal, closes the
    /// forward and ends the process as that signal's default action would, so
    /// it does not return. Where that is not possible it returns `128 + n`.
    pub fn tui(&self, options: &TuiOptions) -> Result<u8, CliError> {
        let term = std::env::var("TERM").ok();
        check_terminal_environment(TerminalEnv {
            is_json: self.output().is_json(),
            term: term.as_deref(),
            stdin_tty: io::stdin().is_terminal(),
            stdout_tty: io::stdout().is_terminal(),
        })?;
        if options
            .member_origin
            .as_ref()
            .is_some_and(|origin| origin.scheme() != crate::Scheme::Https)
        {
            return Err(CliError::Local(
                "Coding requires an HTTPS member origin".into(),
            ));
        }
        if let (Ok(operator), Some(member)) = (self.key_path(), options.member_key_file.as_deref())
        {
            if coding::same_key(operator, member)? {
                return Err(CliError::Local(
                    "Coding needs a member key separate from the operator key".into(),
                ));
            }
        }
        if let Some(dest) = &options.telemetry_ssh {
            crate::ssh::check_destination(dest)?;
        }
        let log = open_debug_log(options)?;
        let sink = StderrSink::terminal();
        let (link, initial, source) = self.before_the_screen(options, log.as_ref(), &sink)?;
        if let Some(line) = notice_before_the_screen(options, &link) {
            self.output().note(&line)?;
        }
        if let Some(log) = &log {
            log.line(&format!("connected to {}", initial.ready.node_did));
        }
        run_interface(link, &initial, source, log, &sink, options)
    }

    /// Everything `tui` does before the screen opens, in order: the option
    /// check, the forward, the unsigned `/readyz`, the DID pin (TU11) and the
    /// host check (#157). Nothing signed is sent in it.
    fn before_the_screen(
        &self,
        options: &TuiOptions,
        log: Option<&Arc<DebugLog>>,
        sink: &StderrSink,
    ) -> Result<(Link, StatusView, PinSource), CliError> {
        check_exchange_option(options)?;
        let base = observed_session(self, log);
        let mut link = open_link(&base, options, sink)?;
        // TU11: read /readyz and pin the DID before any signed request, and
        // before the terminal leaves its ordinary mode.
        let initial = link.session.status_view()?;
        let source = establish_pin(
            *self.output(),
            options.expect_node,
            &link.key,
            initial.ready.node_did,
        )?;
        host_check_on_connect(&mut link, options, sink, initial.ready.node_did)?;
        Ok((link, initial, source))
    }
}

/// `--ssh` and `--exchange` go together (#157): the host check reads the node
/// account from the exchange directory, and there is no host without `--ssh`.
fn check_exchange_option(options: &TuiOptions) -> Result<(), CliError> {
    if options.ssh.is_none() && options.exchange.is_some() {
        return Err(CliError::Usage(
            "--exchange is for the host check made over --ssh; give --ssh too, or drop it"
                .to_owned(),
        ));
    }
    Ok(())
}

/// The words of the Status screen's host check line (and, for the not-made
/// case, of the line printed before the screen opens): `None` without `--ssh`.
///
/// The weaker mode is only ever the operator's choice, by leaving `--exchange`
/// out; a check that was asked for and failed ends the command or leaves the
/// `REFUSED` state, and never becomes "not made".
fn host_check_note(link: &Link) -> Option<String> {
    let spec = link.reconnect.as_ref()?;
    Some(if spec.check.is_some() {
        format!("passed at {}", utc_clock())
    } else {
        "not made (no --exchange): the node is identified only by its DID, read again \
         before every signed request"
            .to_owned()
    })
}

/// The line printed on the ordinary terminal before the screen opens, when
/// `--ssh` is used without `--exchange`: the host check is not made.
fn notice_before_the_screen(options: &TuiOptions, link: &Link) -> Option<String> {
    host_check_note(link)
        .filter(|_| options.exchange.is_none())
        .map(|note| format!("host check: {note}"))
}

/// The time of day in UTC, `HH:MM:SS UTC`.
fn utc_clock() -> String {
    let secs = crate::client::now().map_or(0, UnixTime::as_secs) % 86_400;
    format!(
        "{:02}:{:02}:{:02} UTC",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// #157: the host-side check `stratum connect` makes, for a TUI reached with
/// `--ssh`: before the screen opens, so before any signed request, and kept
/// in the link for each reconnect from the screen. Without `--ssh` it does
/// nothing.
///
/// # Errors
/// A refusal when the check does not pass: the TUI does not open.
fn host_check_on_connect(
    link: &mut Link,
    options: &TuiOptions,
    sink: &StderrSink,
    pinned: DidNostr,
) -> Result<(), CliError> {
    let (Some(spec), Some(dir)) = (link.reconnect.as_mut(), options.exchange.as_deref()) else {
        return Ok(());
    };
    let remote = SshRemote::new(spec.program.clone(), &spec.destination, dir)?;
    let check = HostCheck::establish(remote, sink, spec.admin_port, &spec.destination, pinned)?;
    spec.check = Some(Box::new(check.for_screen(sink)));
    Ok(())
}

/// Opens the debug log when `--debug-log` is given, and only then (TU13).
fn open_debug_log(options: &TuiOptions) -> Result<Option<Arc<DebugLog>>, CliError> {
    match options.debug_log.as_deref() {
        Some(path) => Ok(Some(Arc::new(DebugLog::open(path)?))),
        None => Ok(None),
    }
}

/// `session`, telling `log` about every request it makes, if there is a log.
fn observed_session(session: &Session, log: Option<&Arc<DebugLog>>) -> Session {
    match log {
        Some(log) => {
            let log = Arc::clone(log);
            session
                .clone()
                .observed_by(Observer::new(move |record| log.request(record)))
        }
        None => session.clone(),
    }
}

/// Opens the `ssh` forward when `--ssh` is given, else points at the URL.
fn open_link(base: &Session, options: &TuiOptions, sink: &StderrSink) -> Result<Link, CliError> {
    let Some(destination) = &options.ssh else {
        let url = base.url().clone();
        let label = url.to_string();
        return Ok(Link {
            tunnel: None,
            session: base.for_node(url, None),
            key: label.clone(),
            label,
            reconnect: None,
        });
    };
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
        .clone()
        .unwrap_or_else(|| Path::new("ssh").to_path_buf());
    let tunnel = Tunnel::open_routed(
        &program,
        destination,
        options.admin_port,
        sink,
        Prompting::Allowed,
    )?;
    let session = base.for_node(url.clone(), Some(tunnel.socket().to_path_buf()));
    Ok(Link {
        tunnel: Some(tunnel),
        session,
        label: destination.clone(),
        key: destination.clone(),
        reconnect: Some(ReconnectSpec {
            program,
            destination: destination.clone(),
            admin_port: options.admin_port,
            url,
            sink: sink.clone(),
            check: None,
        }),
    })
}

/// The state the screen starts with: the pinned node and the host check line.
fn first_state(
    link: &Link,
    initial: &StatusView,
    source: PinSource,
    color_mode: ColorMode,
) -> Result<TuiState, CliError> {
    let mut state = TuiState::new(&link.label, color_mode);
    state.pin(initial.ready.node_did, source);
    state.host_note = host_check_note(link);
    state.apply_readyz(&initial.ready, &initial.raw)?;
    Ok(state)
}

/// What the interface does once the splash has ended: leave on a quit key
/// (`Ok(true)`) or a stop signal (`Ok(false)`), else run the loop `run`.
fn after_splash(
    played: Result<splash::End, CliError>,
    run: impl FnOnce() -> Result<bool, CliError>,
) -> Result<bool, CliError> {
    match played {
        Ok(splash::End::Quit) => Ok(true),
        Ok(splash::End::Stopped) => Ok(false),
        Ok(_) => run(),
        Err(e) => Err(e),
    }
}

/// Enters the alternate screen and runs the loop until quit or a signal.
fn run_interface(
    link: Link,
    initial: &StatusView,
    source: PinSource,
    log: Option<Arc<DebugLog>>,
    sink: &StderrSink,
    options: &TuiOptions,
) -> Result<u8, CliError> {
    let color_mode = color_mode_from_env(std::env::var_os("NO_COLOR").as_deref());
    let state = first_state(&link, initial, source, color_mode)?;
    let (ssh_tx, ssh_lines) = mpsc::channel();
    sink.route_to(ssh_tx);
    let signals = Signals::install()?;
    let stop = signals.which();
    let mut guard = Some(TerminalGuard::enter()?);
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))
        .map_err(|e| CliError::Local(format!("cannot create terminal: {e}")))?;
    let mut runner = Runner::new(RunnerParts {
        state,
        session: link.session,
        tunnel: link.tunnel,
        pinned: initial.ready.node_did,
        reconnect: link.reconnect,
        ssh_lines,
        stop,
        log,
    });
    runner.state.coding.configure(options);
    runner.hardware_source = Some(Arc::new(hardware::Source::new(options, sink)));
    // The splash runs inside the guard, so the restore, the panic hook and the
    // signal flags cover it (TU56).
    let env_str = |name: &str| std::env::var(name).ok();
    let term = env_str("TERM");
    let colorterm = env_str("COLORTERM");
    let strat_no_splash = std::env::var_os("STRATUM_NO_SPLASH");
    let no_color = std::env::var_os("NO_COLOR");
    let size = terminal.size().map_or((0, 0), |s| (s.width, s.height));
    let depth = splash::splash_depth(&splash::SplashEnv {
        stdout_tty: io::stdout().is_terminal(),
        no_splash_flag: options.no_splash,
        strat_no_splash: strat_no_splash.as_deref(),
        no_color: no_color.as_deref(),
        term: term.as_deref(),
        colorterm: colorterm.as_deref(),
        size,
    });
    runner.state.depth = match runner.state.color_mode {
        ColorMode::NoColor => ColorDepth::None,
        ColorMode::Color => ColorDepth::from_env(colorterm.as_deref(), term.as_deref()),
    };
    let played = match depth {
        Some(depth) => splash::play(&mut terminal, &mut runner, &mut terminal_event, depth),
        None => Ok(splash::End::Skipped),
    };
    let result = after_splash(played, || loop {
        let quit = run_loop(&mut terminal, &mut runner, &mut terminal_event)?;
        if !runner.state.coding.launch || !quit {
            return Ok(quit);
        }
        drop(guard.take());
        runner.state.coding.run(&runner.stop);
        guard = Some(TerminalGuard::enter()?);
        // A new alternate screen needs a fresh back buffer. Terminal::clear
        // also asks for a cursor-position reply which some PTYs never send.
        terminal = Terminal::new(CrosstermBackend::new(io::stdout()))
            .map_err(|e| CliError::Local(format!("restore screen: {e}")))?;
        runner.focused = true;
    });
    let signal = runner.stop.load(Ordering::SeqCst);
    drop(terminal);
    drop(guard);
    drop(runner);
    drop(signals);
    if result? {
        return Ok(exit::OK);
    }
    // Stopped by a signal: the terminal is back and the forward is closed.
    // End as the default action of that signal does, so the status is the
    // signal's; where that is not possible, exit as a shell reports it.
    let number = i32::try_from(signal).unwrap_or(0);
    let _ = signal_hook::low_level::emulate_default_handler(number);
    Ok(u8::try_from(128_usize.saturating_add(signal)).unwrap_or(u8::MAX))
}
