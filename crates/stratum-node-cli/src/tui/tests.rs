//! Tests of `stratum tui`. The unit tests drive the state and the drawing
//! through `TestBackend`; the rest talk to a stand-in node on loopback (the
//! stand-in speaks just enough HTTP to answer, records what it was asked, and
//! can be told to hold a request without answering), so the request path, the
//! worker and the loop are the real ones.

use std::fs;
use std::io::{self, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ratatui::backend::TestBackend;
use ratatui::Terminal;
use serde_json::json;
use stratum_node_core::NostrSecretKey;

use super::worker::{self, FetchJob, Fetched, Job, Msg, Outcome, ReconnectSpec};
use super::*;
use crate::key::generate_key_file;

fn did(byte: u8) -> DidNostr {
    NostrSecretKey::from_bytes(&[byte; 32]).unwrap().public()
}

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

/// Whether any cell of the drawn frame has a foreground or background colour.
fn frame_has_colour(state: &TuiState) -> bool {
    let backend = TestBackend::new(100, 28);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal.draw(|f| draw(f, state)).expect("draw");
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .any(|cell| cell.fg != Color::Reset || cell.bg != Color::Reset)
}

// ------------------------------------------------------------ stand-in node

/// One request the stand-in saw.
#[derive(Debug, Clone)]
struct Seen {
    request_line: String,
    authorization: Option<String>,
}

type Handler = Box<dyn Fn(&str) -> Option<(u16, String)> + Send>;

/// A loopback HTTP server. `handler` maps a request target to a status and a
/// JSON body, or to `None` to hold the connection open without answering.
struct StandIn {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl StandIn {
    fn start(port: u16, handler: Handler) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (seen, stop) = (Arc::clone(&seen), Arc::clone(&stop));
            thread::spawn(move || serve(&listener, &handler, &seen, &stop))
        };
        Self {
            port,
            seen,
            stop,
            thread: Some(thread),
        }
    }

    fn url(&self) -> LoopbackUrl {
        format!("http://127.0.0.1:{}", self.port)
            .parse()
            .expect("url")
    }

    fn requests(&self) -> Vec<Seen> {
        self.seen.lock().expect("lock").clone()
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(listener: &TcpListener, handler: &Handler, seen: &Mutex<Vec<Seen>>, stop: &AtomicBool) {
    let mut held: Vec<TcpStream> = Vec::new();
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Some(stream) = answer(stream, handler, seen) {
                    held.push(stream);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => break,
        }
    }
}

/// Reads one request, records it and answers it. Returns the stream when the
/// handler chose not to answer, so that it stays open.
fn answer(mut stream: TcpStream, handler: &Handler, seen: &Mutex<Vec<Seen>>) -> Option<TcpStream> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") && head.len() < 16 * 1024 {
        stream.read_exact(&mut byte).ok()?;
        head.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    if let Some(length) = text
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find_map(|(key, value)| {
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
    {
        let mut body = vec![0; length.min(65536)];
        stream.read_exact(&mut body).ok()?;
    }
    let mut lines = text.lines();
    let request_line = lines.next()?.to_owned();
    let authorization = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        .map(|(_, value)| value.trim().to_owned());
    let target = request_line.split_whitespace().nth(1)?.to_owned();
    seen.lock().expect("lock").push(Seen {
        request_line,
        authorization,
    });
    let Some((status, body)) = handler(&target) else {
        return Some(stream);
    };
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    None
}

/// How the signer and the pod server of a stand-in node are doing.
#[derive(Debug, Clone, Copy)]
enum Health {
    SignerUpPodUp,
    SignerDownNoPod,
}

/// A `/readyz` body in the shape the node sends.
///
/// Copied from `stratum-controller`: `api/wire.rs` (`ReadyResponse`,
/// `SignerStatus`, `PodStatus`, `BuildInfo`) as built in `api/public.rs`
/// (`readyz`). The controller's types are private to that crate, so this
/// literal is the contract the client is tested against.
fn readyz_body(node: DidNostr, health: Health) -> String {
    let (signer, pod) = match health {
        Health::SignerUpPodUp => (
            json!({"reachable": true, "boot": "bb".repeat(32)}),
            json!({
                "reachable": true,
                "version": "1.4.2",
                "open_registrations": true,
                "free_bytes": 1_048_576
            }),
        ),
        Health::SignerDownNoPod => (
            json!({"reachable": false, "boot": null}),
            serde_json::Value::Null,
        ),
    };
    json!({
        "status": "ready",
        "version": env!("CARGO_PKG_VERSION"),
        "image_digests": null,
        "head_revision": 3,
        "active_revision": 3,
        "public_config_hash": "aa".repeat(32),
        "node_did": node.to_string(),
        "api_version": 1,
        "restored": false,
        "pod": pod,
        "signer": signer,
        "build": {"version": env!("CARGO_PKG_VERSION"), "lock_sha256": null}
    })
    .to_string()
}

fn empty_members() -> String {
    json!({"capacity": 10, "used": 0, "members": []}).to_string()
}

/// A stand-in that answers `/readyz` as `node` and the member list empty.
fn node_answering(node: DidNostr, port: u16) -> StandIn {
    StandIn::start(
        port,
        Box::new(move |target| {
            if target == "/readyz" {
                Some((200, readyz_body(node, Health::SignerUpPodUp)))
            } else if target.starts_with("/api/v1/members") {
                Some((200, empty_members()))
            } else {
                Some((404, "{}".to_owned()))
            }
        }),
    )
}

/// A node that accepts a request and never answers it.
fn hanging_node() -> StandIn {
    StandIn::start(0, Box::new(|_| None))
}

fn operator_key(dir: &Path) -> PathBuf {
    let path = dir.join("operator.key");
    generate_key_file(&path).expect("key file");
    path
}

fn session_for(node: &StandIn, key: Option<PathBuf>) -> Session {
    Session::new(node.url(), key, Output::default())
}

// ------------------------------------------------------------------- TU4, TU5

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
    assert!(
        check_terminal_environment(TerminalEnv {
            is_json: false,
            term: Some("xterm-256color"),
            stdin_tty: true,
            stdout_tty: true,
        })
        .is_ok(),
        "a terminal is accepted"
    );
}

// ---------------------------------------------------------------------- TU20

fn state_with_readyz(health: Health, colour: ColorMode) -> TuiState {
    let node = did(7);
    let raw: serde_json::Value = serde_json::from_str(&readyz_body(node, health)).expect("json");
    let ready: Readyz = serde_json::from_value(raw.clone()).expect("readyz");
    let mut state = TuiState::new("alice@host.example", colour);
    state.pin(node, PinSource::ExpectNode);
    state.apply_readyz(&ready, &raw).expect("apply readyz");
    state
}

#[test]
fn tu20_status_shows_signer_and_pod_in_words_from_the_nodes_real_answer() {
    let up = render_to_string(
        &state_with_readyz(Health::SignerUpPodUp, ColorMode::NoColor),
        100,
        32,
    );
    assert!(up.contains("signer: reachable"), "{up}");
    assert!(up.contains("pod: reachable (version 1.4.2)"), "{up}");
    assert!(up.contains("READY"), "{up}");

    let down = render_to_string(
        &state_with_readyz(Health::SignerDownNoPod, ColorMode::NoColor),
        100,
        32,
    );
    assert!(down.contains("signer: unreachable"), "{down}");
    assert!(down.contains("pod: not configured"), "{down}");
    for leaked in ["{\"", "\"boot\"", "reachable\":"] {
        assert!(!down.contains(leaked), "JSON leaked ({leaked}): {down}");
    }
}

#[test]
fn tu20_a_node_that_does_not_report_signer_or_pod_is_said_not_to() {
    let node = did(7);
    let raw = json!({
        "status": "ready", "version": "0.1.0", "head_revision": 1, "active_revision": 1,
        "public_config_hash": null, "node_did": node.to_string(), "api_version": 1
    });
    let ready: Readyz = serde_json::from_value(raw.clone()).expect("readyz");
    let mut state = TuiState::new("x", ColorMode::NoColor);
    state.pin(node, PinSource::ExpectNode);
    state.apply_readyz(&ready, &raw).expect("apply");
    let text = state.status_lines.join("\n");
    assert!(text.contains("signer: not reported by this node"), "{text}");
    assert!(text.contains("pod: not reported by this node"), "{text}");
}

#[test]
fn tu20_restore_hold_and_degraded_are_words() {
    let node = did(7);
    let raw = json!({
        "status": "degraded", "version": "0.1.0", "head_revision": 3, "active_revision": 3,
        "public_config_hash": null, "node_did": node.to_string(), "api_version": 1,
        "restored": true
    });
    let ready: Readyz = serde_json::from_value(raw.clone()).expect("readyz");
    let mut state = TuiState::new("x", ColorMode::NoColor);
    state.pin(node, PinSource::ExpectNode);
    state.apply_readyz(&ready, &raw).expect("apply");
    let rendered = render_to_string(&state, 100, 28);
    assert!(rendered.contains("DEGRADED"), "{rendered}");
    assert!(rendered.contains("[RESTORE HOLD]"), "{rendered}");
}

#[test]
fn tu20_no_color_maps_from_the_environment_and_the_frame_carries_no_colour() {
    use std::ffi::OsStr;
    assert_eq!(
        color_mode_from_env(None),
        ColorMode::Color,
        "unset keeps colour"
    );
    assert_eq!(
        color_mode_from_env(Some(OsStr::new(""))),
        ColorMode::Color,
        "an empty NO_COLOR is not a request"
    );
    for value in ["1", "true", "anything"] {
        assert_eq!(
            color_mode_from_env(Some(OsStr::new(value))),
            ColorMode::NoColor,
            "NO_COLOR={value}"
        );
    }
    // The check has teeth: a coloured frame does carry colour.
    let coloured = state_with_readyz(Health::SignerUpPodUp, ColorMode::Color);
    assert!(frame_has_colour(&coloured), "the colour frame has colour");
    let plain = state_with_readyz(Health::SignerUpPodUp, ColorMode::NoColor);
    assert!(!frame_has_colour(&plain), "the NO_COLOR frame has none");
}

// ---------------------------------------------------------------------- TU22

#[test]
fn tu22_versions_compare_as_versions() {
    use std::cmp::Ordering::{Equal, Greater, Less};
    let cmp = compare_versions;
    assert_eq!(
        cmp("0.1.0-alpha.9", "0.1.0-alpha.10"),
        Some(Less),
        "numeric parts compare as numbers"
    );
    assert_eq!(
        cmp("0.1.0-alpha.27", "0.1.0"),
        Some(Less),
        "a release is newer than its pre-release"
    );
    assert_eq!(
        cmp("0.2.0-alpha.1", "0.1.9"),
        Some(Greater),
        "minor outranks"
    );
    assert_eq!(
        cmp("0.1.0+build5", "0.1.0+other"),
        Some(Equal),
        "build metadata is ignored"
    );
    for bad in ["", "1", "1.2", "1.2.3.4", "a.b.c", "1.2.3-", "1.2.3-a..b"] {
        assert_eq!(cmp(bad, "1.0.0"), None, "{bad:?} is not a version");
    }
}

#[test]
fn tu22_an_older_node_names_its_upgrading_from_section() {
    let text = upgrade_lines_for(Some("0.1.0-alpha.9"), "0.1.0-alpha.27").join("\n");
    assert!(text.contains("NODE IS OLDER"), "{text}");
    assert!(
        text.contains("section 'Upgrading from 0.1.0-alpha.9'"),
        "{text}"
    );
    assert!(!text.contains("'Upgrade' section"), "{text}");
}

#[test]
fn tu22_a_newer_node_says_the_client_is_older_and_points_at_no_downgrade() {
    let text = upgrade_lines_for(Some("0.1.0-alpha.30"), "0.1.0-alpha.27").join("\n");
    assert!(text.contains("CLIENT IS OLDER"), "{text}");
    assert!(!text.contains("Upgrading from"), "{text}");
    assert!(!text.contains("NODE IS OLDER"), "{text}");
}

#[test]
fn tu22_equal_and_unreadable_versions_are_said_so() {
    let same = upgrade_lines(Some(env!("CARGO_PKG_VERSION"))).join("\n");
    assert!(same.contains("UP TO DATE"), "{same}");
    let odd = upgrade_lines_for(Some("not-a-version"), "0.1.0-alpha.27").join("\n");
    assert!(odd.contains("CANNOT COMPARE"), "{odd}");
    assert!(!odd.contains("UP TO DATE"), "{odd}");
}

#[test]
fn tu22_every_upgrade_section_the_screen_names_exists_in_the_deploy_guide() {
    let guide =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/README.md"));
    let Ok(guide) = guide else {
        // The published package carries only `src/`, so there is no guide to read.
        let _ = writeln!(
            io::stderr(),
            "SKIPPED tu22_every_upgrade_section: deploy/README.md is not beside this crate"
        );
        return;
    };
    let mut named = 0;
    for patch in 1..=60 {
        for build in ["", "+build5"] {
            let node = format!("0.1.0-alpha.{patch}{build}");
            let text = upgrade_lines(Some(&node)).join("\n");
            let release = format!("0.1.0-alpha.{patch}");
            if !text.contains("NODE IS OLDER") {
                continue;
            }
            if text.contains(&format!("section 'Upgrading from {release}'")) {
                named += 1;
                assert!(
                    guide.contains(&format!("## Upgrading from `{release}`")),
                    "the screen names a section the guide lacks for {node}: {text}"
                );
            } else {
                assert!(
                    text.contains("no per-release section"),
                    "an unnamed section is said so for {node}: {text}"
                );
            }
        }
    }
    assert!(named > 0, "the screen names sections for some releases");
    let plain = upgrade_lines(Some("0.1.0-alpha.9+build5")).join("\n");
    assert!(
        plain.contains("section 'Upgrading from 0.1.0-alpha.9'"),
        "{plain}"
    );
    let too_old = upgrade_lines(Some("0.1.0-alpha.3")).join("\n");
    assert!(!too_old.contains("section 'Upgrading from"), "{too_old}");
}

// ---------------------------------------------------------------------- TU23

#[test]
fn tu23_error_banner_and_labels_show_the_escaped_form() {
    let mut state = TuiState::new("127.0.0.1:7460", ColorMode::NoColor);
    state.last_error = Some("boom\x1b[2J\u{202e}err".to_owned());
    let rendered = render_to_string(&state, 100, 28);
    assert!(
        rendered.contains("\\u{1b}"),
        "ESC is shown escaped: {rendered}"
    );
    assert!(
        rendered.contains("\\u{202e}"),
        "RLO is shown escaped: {rendered}"
    );
    assert!(!rendered.contains('\x1b'), "ESC leaked: {rendered:?}");
    assert!(!rendered.contains('\u{202e}'), "RLO leaked: {rendered:?}");
}

#[test]
fn tu23_long_values_are_cut_with_a_marker() {
    let mut state = TuiState::new("127.0.0.1:7460", ColorMode::NoColor);
    state.screen = Screen::Members;
    state.members_lines = vec!["x".repeat(600)];
    let rendered = render_to_string(&state, 100, 28);
    assert!(rendered.contains("..."), "overlong value cut: {rendered}");
    assert!(
        !rendered.contains(&"x".repeat(520)),
        "no more than the cap is shown: {rendered}"
    );
}

const HOSTILE: &str = "bad\x1b[31m\u{202e}name";

fn hostile_node(node: DidNostr) -> StandIn {
    StandIn::start(
        0,
        Box::new(move |target| {
            let tail_hash = "cd".repeat(32);
            let body = if target == "/readyz" {
                readyz_body(node, Health::SignerUpPodUp)
            } else if target.starts_with("/api/v1/members") {
                json!({"capacity": 5, "used": 1, "members": [{
                    "did": node.to_string(), "state": "active", "pod_url": HOSTILE,
                    "operation_id": "op", "reserved_at": 1, "activated_at": null,
                    "last_error": HOSTILE
                }]})
                .to_string()
            } else if target.starts_with("/api/v1/federation/peers") {
                json!({"egress_enabled": true, "peers": [{
                    "peer": node.to_string(), "relay_url": HOSTILE,
                    "directions": "both", "allowed_kinds": [1], "state": "trusted",
                    "updated_at": 5
                }]})
                .to_string()
            } else if target.starts_with("/api/v1/audit/checkpoint") {
                json!({"sequence": 1, "tail_hash": tail_hash,
                       "checkpoint": format!("1:{tail_hash}"), "node_did": node.to_string()})
                .to_string()
            } else if target.starts_with("/api/v1/audit/records") {
                json!({"node_did": node.to_string(), "latest_sequence": 1, "has_more": false,
                       "records": [{"sequence": 1, "time": 5, "kind": HOSTILE,
                                    "actor": HOSTILE, "subject": HOSTILE}]})
                .to_string()
            } else {
                return Some((404, "{}".to_owned()));
            };
            Some((200, body))
        }),
    )
}

#[test]
fn tu23_members_peers_and_audit_fields_are_escaped_through_the_refresh_path() {
    let node = did(3);
    let stand_in = hostile_node(node);
    let dir = tempfile::tempdir().expect("tempdir");
    let session = session_for(&stand_in, Some(operator_key(dir.path())));
    let mut state = TuiState::new("node", ColorMode::NoColor);
    state.pin(node, PinSource::ExpectNode);
    for screen in [Screen::Members, Screen::Federation, Screen::Audit] {
        let outcome = worker::fetch(&FetchJob {
            session: session.clone(),
            screen,
            pinned: node,
            audit_cursor: None,
            source: None,
        });
        assert!(
            matches!(outcome, Outcome::Fetched(_)),
            "{screen:?} fetched: {outcome:?}"
        );
        state.screen = screen;
        assert!(state.apply_outcome(screen, outcome), "{screen:?} applied");
        let rendered = render_to_string(&state, 160, 30);
        assert!(
            rendered.contains("\\u{1b}[31m\\u{202e}name"),
            "{screen:?}: escaped form shown: {rendered}"
        );
        assert!(!rendered.contains('\x1b'), "{screen:?}: ESC leaked");
        assert!(!rendered.contains('\u{202e}'), "{screen:?}: RLO leaked");
    }
    let audit = state.audit_lines.join("\n");
    assert!(audit.contains("actor=bad\\u{1b}"), "audit actor: {audit}");
    assert!(
        audit.contains("subject=bad\\u{1b}"),
        "audit subject: {audit}"
    );
}

// ---------------------------------------------------------------------- TU24

#[test]
fn tu24_the_footer_and_the_help_show_every_binding_of_the_table() {
    let mut state = TuiState::new("127.0.0.1:7460", ColorMode::NoColor);
    let footer = render_to_string(&state, 120, 28);
    for binding in BINDINGS {
        assert!(
            footer.contains(binding.footer),
            "footer names {}: {footer}",
            binding.footer
        );
    }
    state.show_help = true;
    let help = render_to_string(&state, 120, 40);
    for binding in BINDINGS {
        assert!(
            help.contains(binding.help_keys)
                && help.contains(&binding.help_text.chars().take(20).collect::<String>()),
            "help names {}: {help}",
            binding.help_keys
        );
    }
    assert!(help.contains("trust anchor"), "{help}");
}

/// A state in which each key that does anything changes something visible.
fn state_for_key_probe(code: KeyCode) -> TuiState {
    let mut state = TuiState::new("x", ColorMode::NoColor);
    state.screen = if matches!(code, KeyCode::Enter | KeyCode::Char('[' | ']' | 'f')) {
        Screen::System
    } else if code == KeyCode::Char('y') {
        state.coding.confirm = true;
        Screen::Coding
    } else if code == KeyCode::Char('8') {
        Screen::Status
    } else {
        Screen::Upgrade
    };
    state.node_version = Some("0.1.0-alpha.9".to_owned());
    state.scroll = 1;
    state
}

#[test]
fn tu24_a_key_does_something_exactly_when_the_table_lists_it() {
    let mut candidates: Vec<KeyCode> = (0x20_u8..0x7f)
        .map(|b| KeyCode::Char(char::from(b)))
        .collect();
    candidates.extend([
        KeyCode::Tab,
        KeyCode::BackTab,
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Esc,
        KeyCode::Enter,
        KeyCode::PageUp,
        KeyCode::PageDown,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::Backspace,
    ]);
    let listed: Vec<KeyCode> = BINDINGS
        .iter()
        .flat_map(|b| b.keys.iter().copied())
        .collect();
    for code in &listed {
        assert!(candidates.contains(code), "the probe covers {code:?}");
    }
    for code in candidates {
        let mut state = state_for_key_probe(code);
        let (screen, scroll) = (state.screen, state.scroll);
        let action = state.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
        let acted = action != Action::None
            || state.screen != screen
            || state.scroll != scroll
            || state.coding.launch
            || state.show_help;
        assert_eq!(
            acted,
            listed.contains(&code),
            "{code:?}: acted {acted}, listed {}",
            listed.contains(&code)
        );
    }
}

#[test]
fn tu24_navigation_without_catalogue_confirmation_sends_only_gets() {
    let node = node_answering(did(1), 0);
    let dir = tempfile::tempdir().expect("tempdir");
    let session = session_for(&node, Some(operator_key(dir.path())));
    let (mut runner, _ssh) = runner_for(session, did(1), None);
    let mut script: Vec<KeyCode> = BINDINGS
        .iter()
        .flat_map(|b| b.keys.iter().copied())
        .filter(|code| !matches!(code, KeyCode::Char('q') | KeyCode::Esc))
        .collect();
    script.reverse();
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
    let mut next = |_: Duration| {
        thread::sleep(Duration::from_millis(40));
        Ok(Some(Event::Key(KeyEvent::new(
            script.pop().unwrap_or(KeyCode::Char('q')),
            KeyModifiers::NONE,
        ))))
    };
    let quit = run_loop(&mut terminal, &mut runner, &mut next).expect("loop");
    assert!(quit, "the script ended with q");
    let seen = node.requests();
    assert!(!seen.is_empty(), "the keys made the interface ask the node");
    assert!(
        seen.iter().all(|r| r.request_line.starts_with("GET ")),
        "only reads were sent: {seen:?}"
    );
}

// ---------------------------------------------------------------------- TU11

fn tmp_known_nodes() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("stratum").join("known-nodes");
    (dir, path)
}

fn must_not_ask() -> Result<bool, CliError> {
    Err(CliError::Local("the operator must not be asked".to_owned()))
}

#[test]
fn tu11_a_first_sighting_is_recorded_only_after_a_yes() {
    let (_dir, path) = tmp_known_nodes();
    let (a, b) = (did(1), did(2));

    let refused = pin_known_node(&path, "alice@host.example", a, || Ok(false)).unwrap_err();
    assert!(refused.to_string().contains("not confirmed"), "{refused}");
    assert!(!path.exists(), "a no records nothing");

    let no_terminal = pin_known_node(&path, "alice@host.example", a, || {
        Err(CliError::Refused("no terminal".to_owned()))
    })
    .unwrap_err();
    assert!(
        no_terminal.to_string().contains("no terminal"),
        "{no_terminal}"
    );
    assert!(!path.exists(), "no terminal records nothing");

    let first = pin_known_node(&path, "alice@host.example", a, || Ok(true)).expect("yes");
    assert_eq!(first, PinSource::Confirmed, "a yes pins it");
    let again =
        pin_known_node(&path, "alice@host.example", a, must_not_ask).expect("known, not asked");
    assert_eq!(
        again,
        PinSource::KnownNodes,
        "a known node is not asked about"
    );

    let before = fs::read_to_string(&path).expect("read");
    let err = pin_known_node(&path, "alice@host.example", b, must_not_ask).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains(&a.to_string()), "{msg}");
    assert!(msg.contains(&b.to_string()), "{msg}");
    assert!(msg.contains("SSH host key"), "{msg}");
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        before,
        "a mismatch leaves the record alone"
    );
}

#[test]
fn tu11_an_entry_that_appears_while_the_operator_answers_is_never_overwritten() {
    let (_dir, path) = tmp_known_nodes();
    let (a, b) = (did(1), did(2));
    let rival = path.clone();
    // Another run records B for the same node while this one waits for a yes.
    let err = pin_known_node(&path, "alice@host.example", a, || {
        pin_known_node(&rival, "alice@host.example", b, || Ok(true)).expect("rival records");
        Ok(true)
    })
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains(&a.to_string()) && msg.contains(&b.to_string()),
        "{msg}"
    );
    let text = fs::read_to_string(&path).expect("read");
    assert!(
        text.contains(&b.to_string()),
        "the earlier record stays: {text}"
    );
    assert!(
        !text.contains(&a.to_string()),
        "nothing overwrote it: {text}"
    );
}

#[test]
fn tu11_known_nodes_files_and_directories_that_others_could_change_are_refused() {
    let (dir, path) = tmp_known_nodes();
    let a = did(1);
    pin_known_node(&path, "n", a, || Ok(true)).expect("record");

    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
    let err = pin_known_node(&path, "n", a, must_not_ask).unwrap_err();
    assert!(err.to_string().contains("0600"), "{err}");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod");

    let link = dir.path().join("stratum").join("link");
    std::os::unix::fs::symlink(dir.path().join("nonexistent-target"), &link).expect("symlink");
    let err = pin_known_node(&link, "n", a, || Ok(true)).unwrap_err();
    assert!(err.to_string().contains("symlink"), "{err}");

    // S4: a parent that group or other can write to could have the record
    // deleted and swapped, so the next run would pin silently.
    let parent = path.parent().expect("parent");
    for mode in [0o775, 0o757, 0o777] {
        fs::set_permissions(parent, fs::Permissions::from_mode(mode)).expect("chmod");
        let err = pin_known_node(&path, "n", a, must_not_ask).unwrap_err();
        assert!(
            err.to_string().contains("writable by group or other"),
            "mode {mode:o}: {err}"
        );
    }
    fs::set_permissions(parent, fs::Permissions::from_mode(0o750)).expect("chmod");
    pin_known_node(&path, "n", a, must_not_ask).expect("a group-readable parent is fine");
}

#[test]
fn tu11_the_question_names_the_destination_and_the_did() {
    let question = first_sighting_question("alice@host.example", did(5));
    assert!(question.contains("alice@host.example"), "{question}");
    assert!(question.contains(&did(5).to_string()), "{question}");
    assert!(question.contains("label check"), "{question}");
    assert!(question.contains("host key"), "{question}");
}

#[test]
fn tu11_expect_node_is_compared_and_a_mismatch_names_both() {
    let (a, b) = (did(1), did(2));
    let output = Output::default();
    assert_eq!(
        establish_pin(output, Some(a), "k", a).expect("match"),
        PinSource::ExpectNode,
        "a matching --expect-node pins without a record"
    );
    let err = establish_pin(output, Some(a), "k", b)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains(&a.to_string()) && err.contains(&b.to_string()),
        "{err}"
    );
}

#[test]
fn tu11_a_node_reached_without_ssh_is_keyed_by_its_url() {
    let node = node_answering(did(1), 0);
    let session = session_for(&node, None);
    let link = open_link(&session, &TuiOptions::default(), &StderrSink::terminal()).expect("link");
    assert_eq!(
        link.key,
        format!("http://127.0.0.1:{}", node.port),
        "URL key"
    );
    assert!(
        link.tunnel.is_none() && link.reconnect.is_none(),
        "no forward"
    );
}

#[test]
fn tu11_the_status_screen_says_how_the_node_was_pinned_and_that_it_is_a_label_check() {
    let mut state = state_with_readyz(Health::SignerUpPodUp, ColorMode::NoColor);
    state.pin(did(7), PinSource::Confirmed);
    let rendered = render_to_string(&state, 140, 36);
    assert!(rendered.contains("pinned node DID:"), "{rendered}");
    assert!(rendered.contains(&did(7).to_string()), "{rendered}");
    assert!(rendered.contains("your confirmation"), "{rendered}");
    assert!(rendered.contains("This is a label check"), "{rendered}");
    assert!(rendered.contains("SSH host key"), "{rendered}");
}

#[test]
fn tu11_a_node_swapped_mid_session_gets_no_signed_request() {
    let (first, second) = (did(1), did(2));
    let dir = tempfile::tempdir().expect("tempdir");
    let session_key = operator_key(dir.path());

    let a = node_answering(first, 0);
    let port = a.port;
    let session = session_for(&a, Some(session_key));
    let job = |screen| FetchJob {
        session: session.clone(),
        screen,
        pinned: first,
        audit_cursor: None,
        source: None,
    };

    let ok = worker::fetch(&job(Screen::Members));
    assert!(
        matches!(ok, Outcome::Fetched(_)),
        "A is the pinned node: {ok:?}"
    );
    assert!(
        a.requests().iter().any(|r| r.authorization.is_some()),
        "the signed member read did reach A, so the check below can see one"
    );
    drop(a);

    // Another node takes the same address.
    let b = node_answering(second, port);
    let swapped = worker::fetch(&job(Screen::Members));
    assert!(
        matches!(
            swapped,
            Outcome::Mismatch { pinned, observed } if pinned == first && observed == second
        ),
        "the swap is refused: {swapped:?}"
    );
    let seen = b.requests();
    assert!(!seen.is_empty(), "B was asked for /readyz");
    assert!(
        seen.iter().all(|r| r.authorization.is_none()),
        "no signed request reached B: {seen:?}"
    );
    assert!(
        seen.iter().all(|r| r.request_line.contains("/readyz")),
        "only the unsigned readiness read reached B: {seen:?}"
    );

    let mut state = TuiState::new("node", ColorMode::NoColor);
    state.pin(first, PinSource::KnownNodes);
    assert!(
        !state.apply_outcome(Screen::Members, swapped),
        "not a healthy answer"
    );
    assert!(state.disconnected, "the screen says disconnected");
    let banner = state.last_error.clone().unwrap_or_default();
    assert!(banner.contains(&first.to_string()), "{banner}");
    assert!(banner.contains(&second.to_string()), "{banner}");
    assert_eq!(state.pin_state, PinState::Mismatched(first), "pin kept");
    let again = worker::fetch(&job(Screen::Status));
    assert!(matches!(again, Outcome::Mismatch { .. }), "{again:?}");
}

#[test]
fn tu11_a_mid_session_did_change_in_readyz_is_refused_and_recovers_when_it_returns() {
    let (a, b) = (did(1), did(2));
    let mut state = TuiState::new("node", ColorMode::NoColor);
    state.pin(a, PinSource::ExpectNode);
    let parse = |node| {
        let raw: serde_json::Value =
            serde_json::from_str(&readyz_body(node, Health::SignerUpPodUp)).expect("json");
        let ready: Readyz = serde_json::from_value(raw.clone()).expect("readyz");
        (ready, raw)
    };
    let (ready_b, raw_b) = parse(b);
    let err = state.apply_readyz(&ready_b, &raw_b).unwrap_err();
    assert!(err.to_string().contains("changed mid-session"), "{err}");
    assert_eq!(state.pin_state, PinState::Mismatched(a), "pin kept");
    let (ready_a, raw_a) = parse(a);
    state
        .apply_readyz(&ready_a, &raw_a)
        .expect("the pinned node is back");
    assert_eq!(state.pin_state, PinState::Pinned(a), "recovered");
}

// ---------------------------------------------------------------------- TU13

fn read_log(path: &Path) -> String {
    fs::read_to_string(path).expect("log")
}

#[test]
fn tu13_the_log_has_one_redacted_line_per_request_through_the_real_request_path() {
    let node = node_answering(did(1), 0);
    let dir = tempfile::tempdir().expect("tempdir");
    let log_path = dir.path().join("debug.log");
    let log = Arc::new(DebugLog::open(&log_path).expect("open"));
    let observer = {
        let log = Arc::clone(&log);
        Observer::new(move |record| log.request(record))
    };
    let session = session_for(&node, Some(operator_key(dir.path()))).observed_by(observer);

    session.status_view().expect("readyz");
    session.member_list_view().expect("members");
    let client = session.client().expect("client");
    let claim_url = client.url("/api/v1/bootstrap/claim");
    client
        .post_raw(&claim_url, b"{}", None, Some("tok-0123456789-secret"))
        .expect("post");

    let text = read_log(&log_path);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "one line per request: {text}");
    assert!(lines[0].contains("GET /readyz 200"), "{text}");
    assert!(!lines[0].contains("redacted"), "unsigned request: {text}");
    assert!(lines[1].contains("GET /api/v1/members 200"), "{text}");
    assert!(lines[1].contains("authorization=<redacted>"), "{text}");
    assert!(
        lines[2].contains("POST /api/v1/bootstrap/claim 404"),
        "{text}"
    );
    assert!(lines[2].contains("bootstrap-token=<redacted>"), "{text}");
    assert!(lines.iter().all(|l| l.contains("ms")), "durations: {text}");

    // The node really was sent the header, and its value is not in the log.
    let sent = node
        .requests()
        .into_iter()
        .find_map(|r| r.authorization)
        .expect("the stand-in saw an Authorization header");
    assert!(sent.starts_with("Nostr "), "{sent}");
    assert!(
        !text.contains(&sent),
        "the Authorization value leaked: {text}"
    );
    let token_part = sent.trim_start_matches("Nostr ");
    assert!(!text.contains(token_part), "its payload leaked: {text}");
    assert!(
        !text.contains("tok-0123456789-secret"),
        "token leaked: {text}"
    );
}

#[test]
fn tu13_a_request_that_fails_is_logged_with_its_error_class() {
    let node = node_answering(did(1), 0);
    let dir = tempfile::tempdir().expect("tempdir");
    let log_path = dir.path().join("debug.log");
    let log = Arc::new(DebugLog::open(&log_path).expect("open"));
    let session = session_for(&node, None).observed_by({
        let log = Arc::clone(&log);
        Observer::new(move |record| log.request(record))
    });
    drop(node);
    assert!(session.status_view().is_err(), "nothing is listening");
    let text = read_log(&log_path);
    assert!(text.contains("GET /readyz error:"), "{text}");
}

#[test]
fn tu13_the_log_stops_at_its_cap_with_one_final_line() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("debug.log");
    let log = DebugLog::open_with_limit(&path, 400).expect("open");
    for i in 0..60 {
        log.line(&format!(
            "line number {i} with some padding to fill the log"
        ));
    }
    let text = read_log(&path);
    assert!(
        text.len() <= 400,
        "never past the cap: {} bytes",
        text.len()
    );
    assert_eq!(
        text.matches("limit reached").count(),
        1,
        "one notice: {text}"
    );
    assert!(text.ends_with("no further lines are written\n"), "{text}");
}

#[test]
fn tu13_the_log_path_is_checked_before_it_is_opened() {
    let dir = tempfile::tempdir().expect("tempdir");

    let link = dir.path().join("link.log");
    std::os::unix::fs::symlink(dir.path().join("other.log"), &link).expect("symlink");
    let err = DebugLog::open(&link).unwrap_err();
    assert!(err.to_string().contains("symbolic link"), "{err}");

    let loose = dir.path().join("loose.log");
    fs::write(&loose, b"").expect("file");
    fs::set_permissions(&loose, fs::Permissions::from_mode(0o644)).expect("chmod");
    let err = DebugLog::open(&loose).unwrap_err();
    assert!(err.to_string().contains("0600"), "{err}");

    let fifo = dir.path().join("pipe.log");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    if made.is_ok_and(|s| s.success()) {
        let started = Instant::now();
        let err = DebugLog::open(&fifo).unwrap_err();
        assert!(err.to_string().contains("not a regular file"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(2), "did not block");
    } else {
        let _ = writeln!(
            io::stderr(),
            "SKIPPED the pipe case: mkfifo is not available"
        );
    }

    let dir_as_log = DebugLog::open(dir.path()).unwrap_err();
    assert!(
        dir_as_log.to_string().contains("not a regular file"),
        "{dir_as_log}"
    );
}

#[test]
fn tu13_no_debug_log_is_opened_without_the_option_and_one_is_with_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let none = open_debug_log(&TuiOptions::default()).expect("no option");
    assert!(none.is_none(), "no log without --debug-log");
    let path = dir.path().join("tui.log");
    let options = TuiOptions {
        debug_log: Some(path.clone()),
        ..TuiOptions::default()
    };
    assert!(open_debug_log(&options).expect("log").is_some());
    assert!(path.exists(), "the option is what makes the file");
}

#[test]
fn tu13_a_log_with_a_second_name_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("a.log");
    drop(DebugLog::open(&path).expect("first open"));
    fs::hard_link(&path, dir.path().join("b.log")).expect("link");
    let err = DebugLog::open(&path).expect_err("two names");
    assert!(err.to_string().contains("hard links"), "{err}");
}

// ------------------------------------------------------------------------ S1

fn runner_for(
    session: Session,
    pinned: DidNostr,
    spec: Option<ReconnectSpec>,
) -> (Runner, Sender<String>) {
    let mut state = TuiState::new("node", ColorMode::NoColor);
    state.pin(pinned, PinSource::ExpectNode);
    let (ssh_tx, ssh_lines) = mpsc::channel();
    let runner = Runner::new(RunnerParts {
        state,
        session,
        tunnel: None,
        pinned,
        reconnect: spec,
        ssh_lines,
        stop: Arc::new(AtomicUsize::new(0)),
        log: None,
    });
    (runner, ssh_tx)
}

fn key(code: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(code), KeyModifiers::NONE))
}

#[test]
fn s1_quit_works_while_a_request_hangs() {
    let node = hanging_node();
    let dir = tempfile::tempdir().expect("tempdir");
    let session = session_for(&node, Some(operator_key(dir.path())));
    let (mut runner, _ssh) = runner_for(session, did(1), None);
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
    let started = Instant::now();
    let mut asked = false;
    // Switch to Members, wait until the hung request has reached the node,
    // then press q.
    let mut next = |_: Duration| {
        if !asked {
            asked = true;
            return Ok(Some(key('2')));
        }
        if node.requests().is_empty() && started.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(10));
            return Ok(None);
        }
        Ok(Some(key('q')))
    };
    let quit = run_loop(&mut terminal, &mut runner, &mut next).expect("loop");
    assert!(quit, "q quits");
    assert!(
        runner.in_flight.is_some(),
        "the request was still in flight"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "quit did not wait for the 30 s request timeout: {:?}",
        started.elapsed()
    );
    assert!(
        node.requests()
            .iter()
            .any(|r| r.request_line.contains("/readyz")),
        "the hung request really was sent"
    );
}

#[test]
fn s1_escape_and_control_c_quit_too() {
    let mut state = TuiState::new("x", ColorMode::NoColor);
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        Action::Quit,
        "Esc"
    );
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        Action::Quit,
        "Ctrl-C"
    );
}

#[test]
fn s1_a_timeout_or_an_unreachable_node_is_disconnected() {
    for err in [
        CliError::TimedOut("no answer".to_owned()),
        CliError::Unreachable {
            url: "http://127.0.0.1:1".to_owned(),
            message: "timed out".to_owned(),
        },
    ] {
        let mut state = TuiState::new("x", ColorMode::NoColor);
        state.status_word = "READY".to_owned();
        assert!(
            !state.apply_outcome(Screen::Status, Outcome::Failed(err)),
            "unhealthy"
        );
        assert!(state.disconnected, "disconnected");
        let rendered = render_to_string(&state, 100, 28);
        assert!(rendered.contains("DISCONNECTED"), "{rendered}");
        assert!(!rendered.contains("READY"), "{rendered}");
    }
}

#[test]
fn s1_retries_to_an_unreachable_node_back_off_from_5_to_60_seconds() {
    let secs: Vec<u64> = [0, 1, 2, 3, 4, 5, 6, 40]
        .into_iter()
        .map(|failures| retry_delay(failures).as_secs())
        .collect();
    assert_eq!(secs, [5, 5, 10, 20, 40, 60, 60, 60], "the schedule");

    let node = node_answering(did(1), 0);
    let (mut runner, _ssh) = runner_for(session_for(&node, None), did(1), None);
    runner.state.disconnected = true;
    runner.failures = 3;
    runner.last_done = Instant::now()
        .checked_sub(Duration::from_secs(10))
        .expect("instant");
    assert!(!runner.auto_due(), "20 s are due after three failures");
    runner.last_done = Instant::now()
        .checked_sub(Duration::from_secs(21))
        .expect("instant");
    assert!(runner.auto_due(), "after 21 s the retry is due");
    runner.state.disconnected = false;
    runner.state.screen = Screen::Members;
    assert!(
        !runner.auto_due(),
        "a healthy node is not polled on Members"
    );
}

#[test]
fn s1_a_result_applies_to_the_screen_it_was_fetched_for() {
    let mut state = TuiState::new("x", ColorMode::NoColor);
    state.screen = Screen::Backups;
    let healthy = state.apply_outcome(
        Screen::Members,
        Outcome::Fetched(Fetched::Lines(vec!["member line".to_owned()])),
    );
    assert!(healthy, "applied");
    assert_eq!(state.members_lines, ["member line"], "to Members");
    assert_ne!(
        state.backups_lines,
        ["member line"],
        "not to the screen shown"
    );
}

// ------------------------------------------------------------------------ S3

#[test]
fn s3_a_signal_flag_ends_the_loop_and_the_loop_is_not_a_quit() {
    let node = node_answering(did(1), 0);
    let (mut runner, _ssh) = runner_for(session_for(&node, None), did(1), None);
    runner.stop.store(
        usize::try_from(signal_hook::consts::SIGTERM).expect("positive"),
        Ordering::SeqCst,
    );
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
    let quit = run_loop(&mut terminal, &mut runner, &mut |_| Ok(None)).expect("loop");
    assert!(!quit, "a signal is not a quit");
}

static HOOK_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn s3_the_previous_panic_hook_is_back_after_the_guard() {
    // The panic hook is process-wide: tests that swap it take this lock, and
    // a panic that is not this test's probe goes to the hook that was there.
    let _serial = HOOK_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let outer: Arc<PanicHook> = Arc::from(std::panic::take_hook());
    let probed = Arc::new(AtomicBool::new(false));
    let previous: Arc<PanicHook> = {
        let (seen, outer) = (Arc::clone(&probed), Arc::clone(&outer));
        Arc::new(move |info| {
            if info.payload().downcast_ref::<&str>() == Some(&"probe") {
                seen.store(true, Ordering::SeqCst);
            } else {
                outer(info);
            }
        })
    };
    let guard = TerminalGuard {
        previous_hook: Arc::clone(&previous),
    };
    // What `enter` installs in its place meanwhile.
    let meanwhile = Arc::clone(&outer);
    std::panic::set_hook(Box::new(move |info| meanwhile(info)));
    drop(guard);
    let result = std::panic::catch_unwind(|| panic!("probe"));
    std::panic::set_hook(Box::new(move |info| outer(info)));
    assert!(result.is_err(), "the probe panicked");
    assert!(
        probed.load(Ordering::SeqCst),
        "the previous hook ran again after the guard"
    );
}

// ------------------------------------------------------------------------ S2

/// The environment variable that tells the relay helper where to listen and
/// what to forward to: the `-L` argument, `socket:host:port`.
const RELAY: &str = "STRATUM_TUI_RELAY";

/// The relay of the stand-in `ssh`: listens on a Unix socket and copies each
/// connection to a TCP address, as `ssh -L` does. It does nothing unless the
/// stand-in `ssh` started it, so it passes at once in an ordinary run.
#[test]
fn s2_relay_helper() {
    let Some(spec) = std::env::var_os(RELAY) else {
        return;
    };
    let spec = spec.to_string_lossy().into_owned();
    let mut parts = spec.rsplitn(3, ':');
    let (port, host, socket) = (
        parts.next().expect("port").to_owned(),
        parts.next().expect("host").to_owned(),
        parts.next().expect("socket").to_owned(),
    );
    let listener = UnixListener::bind(&socket).expect("bind");
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).expect("chmod");
    for client in listener.incoming().flatten() {
        let Ok(target) = TcpStream::connect(format!("{host}:{port}")) else {
            continue;
        };
        let (mut from, mut to) = (client, target);
        let (mut from_back, mut to_back) = (
            from.try_clone().expect("clone"),
            to.try_clone().expect("clone"),
        );
        thread::spawn(move || {
            let _ = io::copy(&mut from, &mut to);
            let _ = to.shutdown(std::net::Shutdown::Write);
        });
        thread::spawn(move || {
            let _ = io::copy(&mut to_back, &mut from_back);
            let _ = from_back.shutdown(std::net::Shutdown::Write);
        });
    }
}

/// A stand-in `ssh` in `dir`: it writes a line with an escape to standard
/// error, then becomes the relay of this test binary, which serves the forward
/// to the stand-in node. No other program is needed.
fn stand_in_ssh(dir: &Path) -> PathBuf {
    let exe = std::env::current_exe().expect("test binary");
    let name = format!(
        "{}::s2_relay_helper",
        module_path!().split_once("::").map_or("", |(_, rest)| rest)
    );
    let script = format!(
        "#!/bin/sh\ntunnel=\"\"\nwhile [ \"$1\" != \"--\" ]; do\n  case \"$1\" in -L) tunnel=\"$2\"; shift ;; esac\n  shift\ndone\n\
         printf 'debug1: forward is up \\033[31mred\\n' >&2\n\
         {RELAY}=\"$tunnel\" exec '{}' '{name}' --exact --nocapture --test-threads=1 >/dev/null\n",
        exe.display()
    );
    let program = dir.join("ssh");
    fs::write(&program, script).expect("script");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("chmod");
    program
}

fn spec_for(program: PathBuf, node: &StandIn, sink: &StderrSink) -> ReconnectSpec {
    ReconnectSpec {
        program,
        destination: "alice@host.example".to_owned(),
        admin_port: node.port,
        url: node.url(),
        sink: sink.clone(),
        check: None,
    }
}

#[test]
fn s2_reconnect_reopens_the_forward_and_routes_ssh_stderr_away_from_the_screen() {
    let dir = tempfile::tempdir().expect("tempdir");
    let program = stand_in_ssh(dir.path());
    let node = node_answering(did(1), 0);
    let sink = StderrSink::terminal();
    let (tx, lines) = mpsc::channel();
    sink.route_to(tx);
    let spec = spec_for(program, &node, &sink);
    let (mut runner, _ssh) = runner_for(session_for(&node, None), did(1), Some(spec));
    // The runner takes its ssh lines from the sink the forward is routed to.
    runner.ssh_lines = lines;

    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
    let started = Instant::now();
    let mut asked = false;
    // Press c, then quit once the node has been asked through the new forward
    // (a cold runner can take a while to start python and open the socket).
    let mut next = |_: Duration| {
        if !asked {
            asked = true;
            return Ok(Some(key('c')));
        }
        thread::sleep(Duration::from_millis(20));
        let done = !node.requests().is_empty() || started.elapsed() > Duration::from_secs(20);
        Ok(done.then(|| key('q')))
    };
    let quit = run_loop(&mut terminal, &mut runner, &mut next).expect("loop");
    assert!(quit, "the script ended with q");
    // The worker's answer may land just after the node saw the request.
    while runner.tunnel.is_none() && started.elapsed() < Duration::from_secs(20) {
        thread::sleep(Duration::from_millis(20));
        runner.pump();
    }
    assert!(runner.tunnel.is_some(), "the reconnect opened a forward");
    assert!(
        !runner.state.disconnected,
        "and it answers as the pinned node"
    );
    let status_line = runner.state.ssh_note.clone().expect("ssh said something");
    assert!(
        status_line.contains("debug1: forward is up"),
        "{status_line}"
    );
    assert!(
        status_line.contains("\\u{1b}"),
        "the escape is shown escaped: {status_line}"
    );
    let rendered = render_to_string(&runner.state, 100, 30);
    assert!(
        rendered.contains("ssh: debug1: forward is up"),
        "{rendered}"
    );
    assert!(!rendered.contains('\x1b'), "no raw escape on the screen");
    let signed_or_not: Vec<_> = node
        .requests()
        .into_iter()
        .map(|r| r.request_line)
        .collect();
    assert!(
        signed_or_not.iter().any(|l| l.contains("/readyz")),
        "the node was asked through the forward: {signed_or_not:?}"
    );
}

#[test]
fn s2_a_reconnect_to_a_node_with_another_did_keeps_no_forward() {
    let dir = tempfile::tempdir().expect("tempdir");
    let program = stand_in_ssh(dir.path());
    let impostor = node_answering(did(2), 0);
    let sink = StderrSink::terminal();
    let (tx, _lines) = mpsc::channel();
    sink.route_to(tx);
    let msg = worker::run(Job::Reconnect {
        base: session_for(&impostor, None),
        spec: spec_for(program, &impostor, &sink),
        pinned: did(1),
    });
    let Msg::Reconnected { link, outcome } = msg else {
        panic!("a reconnect answers with Reconnected");
    };
    assert!(link.is_none(), "no forward is kept to the other node");
    assert!(
        matches!(outcome, Outcome::Mismatch { pinned, observed } if pinned == did(1) && observed == did(2)),
        "{outcome:?}"
    );
    assert!(
        impostor
            .requests()
            .iter()
            .all(|r| r.authorization.is_none()),
        "nothing signed was sent"
    );
}

#[test]
fn s2_a_stand_in_ssh_that_ends_at_once_is_an_error_not_a_forward() {
    let dir = tempfile::tempdir().expect("tempdir");
    let program = dir.path().join("ssh");
    fs::write(
        &program,
        "#!/bin/sh\necho 'Permission denied' >&2\nexit 255\n",
    )
    .expect("script");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("chmod");
    let node = node_answering(did(1), 0);
    let sink = StderrSink::terminal();
    let (tx, lines) = mpsc::channel();
    sink.route_to(tx);
    let msg = worker::run(Job::Reconnect {
        base: session_for(&node, None),
        spec: spec_for(program, &node, &sink),
        pinned: did(1),
    });
    let Msg::Reconnected { link, outcome } = msg else {
        panic!("a reconnect answers with Reconnected");
    };
    assert!(link.is_none(), "no forward");
    assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
    let said = lines
        .recv_timeout(Duration::from_secs(2))
        .expect("ssh's line");
    assert!(said.contains("Permission denied"), "{said}");
}

// ------------------------------------------------- pass 2: S-A, S-B, S-C, S-D

#[test]
fn sa_each_signed_request_of_the_audit_screen_is_preceded_by_its_own_did_check() {
    // The node answers as the pinned node until it has served the checkpoint,
    // then as another: a swap between the Audit screen's first and second
    // signed request.
    let (first, second) = (did(1), did(2));
    let swapped = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&swapped);
    let node = StandIn::start(
        0,
        Box::new(move |target| {
            let tail_hash = "cd".repeat(32);
            let body = if target == "/readyz" {
                let who = if flag.load(Ordering::SeqCst) {
                    second
                } else {
                    first
                };
                readyz_body(who, Health::SignerUpPodUp)
            } else if target.starts_with("/api/v1/audit/checkpoint") {
                flag.store(true, Ordering::SeqCst);
                json!({"sequence": 1, "tail_hash": tail_hash,
                       "checkpoint": format!("1:{tail_hash}"), "node_did": first.to_string()})
                .to_string()
            } else if target.starts_with("/api/v1/audit/records") {
                json!({"node_did": first.to_string(), "latest_sequence": 1, "has_more": false,
                       "records": [{"sequence": 1, "time": 5, "kind": "k",
                                    "actor": "a", "subject": "s"}]})
                .to_string()
            } else {
                return Some((404, "{}".to_owned()));
            };
            Some((200, body))
        }),
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let job = FetchJob {
        session: session_for(&node, Some(operator_key(dir.path()))),
        screen: Screen::Audit,
        pinned: first,
        audit_cursor: None,
        source: None,
    };
    let outcome = worker::fetch(&job);
    let signed = node
        .requests()
        .iter()
        .filter(|r| r.authorization.is_some())
        .count();
    assert!(
        matches!(outcome, Outcome::Mismatch { observed, .. } if observed == second),
        "the swap between the two signed reads is caught: {outcome:?}"
    );
    assert_eq!(signed, 1, "only the checkpoint was signed, not the tail");
}

/// The Audit screen's second tail request (made when the first page has
/// more) is preceded by its own DID check: the node answers as the pinned
/// node until it has served the first tail, then as another. Deleting the
/// `read_pinned` before the second tail makes this fail (a third signed
/// request is sent and the outcome is not a mismatch).
#[test]
fn sa2_the_second_tail_request_of_the_audit_screen_is_preceded_by_its_own_did_check() {
    let (first, second) = (did(1), did(2));
    let swapped = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&swapped);
    let node = StandIn::start(
        0,
        Box::new(move |target| {
            let tail_hash = "cd".repeat(32);
            let body = if target == "/readyz" {
                let who = if flag.load(Ordering::SeqCst) {
                    second
                } else {
                    first
                };
                readyz_body(who, Health::SignerUpPodUp)
            } else if target.starts_with("/api/v1/audit/checkpoint") {
                json!({"sequence": 9, "tail_hash": tail_hash,
                       "checkpoint": format!("9:{tail_hash}"), "node_did": first.to_string()})
                .to_string()
            } else if target.starts_with("/api/v1/audit/records") {
                flag.store(true, Ordering::SeqCst);
                json!({"node_did": first.to_string(), "latest_sequence": 9, "has_more": true,
                       "records": [{"sequence": 9, "time": 5, "kind": "k",
                                    "actor": "a", "subject": "s"}]})
                .to_string()
            } else {
                return Some((404, "{}".to_owned()));
            };
            Some((200, body))
        }),
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let job = FetchJob {
        session: session_for(&node, Some(operator_key(dir.path()))),
        screen: Screen::Audit,
        pinned: first,
        audit_cursor: None,
        source: None,
    };
    let outcome = worker::fetch(&job);
    let signed = node
        .requests()
        .iter()
        .filter(|r| r.authorization.is_some())
        .count();
    assert!(
        matches!(outcome, Outcome::Mismatch { observed, .. } if observed == second),
        "the swap before the second tail is caught: {outcome:?}"
    );
    assert_eq!(
        signed, 2,
        "the checkpoint and the first tail, not the second"
    );
}

/// A stand-in `ssh` that records its arguments and then fails.
fn recording_ssh(dir: &Path) -> (PathBuf, PathBuf) {
    let argv = dir.join("argv");
    let program = dir.join("ssh");
    let script = format!(
        "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> '{}'; done\n\
         echo 'Permission denied' >&2\nexit 255\n",
        argv.display()
    );
    fs::write(&program, script).expect("script");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("chmod");
    (program, argv)
}

#[test]
fn sd_a_reconnect_from_the_screen_never_lets_ssh_prompt() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (program, argv) = recording_ssh(dir.path());
    let node = node_answering(did(1), 0);
    let sink = StderrSink::terminal();
    let (tx, _lines) = mpsc::channel();
    sink.route_to(tx);
    let _ = worker::run(Job::Reconnect {
        base: session_for(&node, None),
        spec: spec_for(program, &node, &sink),
        pinned: did(1),
    });
    let given: Vec<String> = fs::read_to_string(&argv)
        .expect("ssh ran")
        .lines()
        .map(str::to_owned)
        .collect();
    let dashes = given.iter().position(|a| a == "--").expect("--");
    assert!(
        given[..dashes].iter().any(|a| a == "BatchMode=yes"),
        "BatchMode=yes is an option, before the destination: {given:?}"
    );
}

#[test]
fn sb_a_reconnect_asked_while_a_job_is_in_flight_runs_when_it_ends() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (program, argv) = recording_ssh(dir.path());
    let release = Arc::new(AtomicBool::new(false));
    let hold = Arc::clone(&release);
    let node = StandIn::start(
        0,
        Box::new(move |target| {
            let waited = Instant::now();
            while !hold.load(Ordering::SeqCst) && waited.elapsed() < Duration::from_secs(10) {
                thread::sleep(Duration::from_millis(5));
            }
            Some(if target == "/readyz" {
                (200, readyz_body(did(1), Health::SignerUpPodUp))
            } else {
                (200, empty_members())
            })
        }),
    );
    let sink = StderrSink::terminal();
    let (tx, lines) = mpsc::channel();
    sink.route_to(tx);
    let spec = spec_for(program, &node, &sink);
    let key_file = operator_key(dir.path());
    let (mut runner, _ssh) = runner_for(session_for(&node, Some(key_file)), did(1), Some(spec));
    runner.ssh_lines = lines;
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
    let started = Instant::now();
    let mut step = 0_u8;
    let mut next = |_: Duration| {
        thread::sleep(Duration::from_millis(10));
        match step {
            0 => {
                step = 1;
                Ok(Some(key('2')))
            }
            1 if !node.requests().is_empty() => {
                step = 2;
                Ok(Some(key('c')))
            }
            2 => {
                step = 3;
                release.store(true, Ordering::SeqCst);
                Ok(None)
            }
            3 if argv.exists() || started.elapsed() > Duration::from_secs(15) => Ok(Some(key('q'))),
            _ => Ok(None),
        }
    };
    let quit = run_loop(&mut terminal, &mut runner, &mut next).expect("loop");
    release.store(true, Ordering::SeqCst);
    assert!(quit, "the script ended with q");
    assert!(
        argv.exists(),
        "the reconnect asked while the job was in flight was run, not turned into a refresh"
    );
}

const S3_CHILD: &str = "STRATUM_TUI_S3_CHILD";

/// The body of the child process of the signal test: it does nothing unless
/// the parent test started it.
#[test]
fn s3_child_helper() {
    if std::env::var_os(S3_CHILD).is_none() {
        return;
    }
    let signals = Signals::install().expect("install");
    let which = signals.which();
    assert_eq!(which.load(Ordering::SeqCst), 0, "clear at the start");
    signal_hook::low_level::raise(signal_hook::consts::SIGHUP).expect("raise");
    let deadline = Instant::now() + Duration::from_secs(2);
    while which.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        which.load(Ordering::SeqCst),
        usize::try_from(signal_hook::consts::SIGHUP).expect("positive"),
        "SIGHUP is recorded as SIGHUP"
    );
    drop(signals);
    // A second interface in the same process is not ended by the first one's
    // hooks: SIGHUP is recorded again and the process lives.
    let again = Signals::install().expect("install again");
    let which = again.which();
    signal_hook::low_level::raise(signal_hook::consts::SIGHUP).expect("raise");
    let deadline = Instant::now() + Duration::from_secs(2);
    while which.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert_ne!(
        which.load(Ordering::SeqCst),
        0,
        "recorded in the second session"
    );
    drop(again);
    // With the handlers gone SIGTERM must act as it does in any other
    // process: end this one. Reaching the next line is the failure.
    signal_hook::low_level::raise(signal_hook::consts::SIGTERM).expect("raise");
    thread::sleep(Duration::from_millis(200));
    let _ = writeln!(io::stdout(), "S3-STILL-ALIVE");
}

#[test]
fn s3_after_the_interface_sigterm_ends_the_process_by_that_signal_and_sighup_was_recorded() {
    use std::os::unix::process::ExitStatusExt as _;
    let name = format!(
        "{}::s3_child_helper",
        module_path!().split_once("::").map_or("", |(_, rest)| rest)
    );
    let output = std::process::Command::new(std::env::current_exe().expect("exe"))
        .args([name.as_str(), "--exact", "--nocapture", "--test-threads=1"])
        .env(S3_CHILD, "1")
        .output()
        .expect("child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("S3-STILL-ALIVE"),
        "SIGTERM was ignored after the interface returned: {stdout}"
    );
    assert_eq!(
        output.status.signal(),
        Some(signal_hook::consts::SIGTERM),
        "the child ended by SIGTERM: {:?}",
        output.status
    );
}

#[test]
fn sb_a_queued_reconnect_is_shown_as_pending_and_a_refresh_does_not_replace_it() {
    let node = hanging_node();
    let dir = tempfile::tempdir().expect("tempdir");
    let spec = spec_for(PathBuf::from("ssh"), &node, &StderrSink::terminal());
    let (mut runner, _ssh) = runner_for(
        session_for(&node, Some(operator_key(dir.path()))),
        did(1),
        Some(spec),
    );
    runner.refresh();
    assert!(runner.in_flight.is_some(), "a job is running");
    runner.reconnect();
    assert_eq!(runner.queued, Some(Queued::Reconnect));
    runner.refresh();
    assert_eq!(runner.queued, Some(Queued::Reconnect), "not replaced");
    let rendered = render_to_string(&runner.state, 100, 30);
    assert!(rendered.contains("reconnect pending"), "{rendered}");
}

#[test]
fn a_worker_that_has_died_is_said_so_and_asked_nothing_more() {
    let node = node_answering(did(1), 0);
    let (mut runner, _ssh) = runner_for(session_for(&node, None), did(1), None);
    let (jobs, dead_jobs) = mpsc::channel();
    drop(dead_jobs);
    runner.jobs = jobs;
    runner.refresh();
    assert!(runner.worker_lost && runner.in_flight.is_none());
    let banner = runner.state.last_error.clone().unwrap_or_default();
    assert!(banner.contains("background worker has stopped"), "{banner}");
    let (msg_tx, msgs) = mpsc::channel::<Msg>();
    drop(msg_tx);
    runner.msgs = msgs;
    runner.worker_lost = false;
    runner.state.last_error = None;
    runner.pump();
    assert!(runner.worker_lost, "a closed result channel is noticed too");
    assert!(runner.state.last_error.is_some());
}

#[test]
fn n5_an_unpinned_state_refuses_a_nodes_answer() {
    let raw: serde_json::Value =
        serde_json::from_str(&readyz_body(did(1), Health::SignerUpPodUp)).expect("json");
    let ready: Readyz = serde_json::from_value(raw.clone()).expect("readyz");
    let mut state = TuiState::new("x", ColorMode::NoColor);
    let err = state.apply_readyz(&ready, &raw).expect_err("unpinned");
    assert!(err.to_string().contains("no node DID is pinned"), "{err}");
    assert_eq!(state.pin_state, PinState::Unpinned, "nothing was pinned");
}

#[test]
fn n4_a_node_that_is_the_pinned_one_again_clears_the_mismatch_on_any_screen() {
    let mut state = TuiState::new("x", ColorMode::NoColor);
    state.pin(did(1), PinSource::ExpectNode);
    state.pin_state = PinState::Mismatched(did(1));
    state.screen = Screen::Members;
    assert!(state.apply_outcome(
        Screen::Members,
        Outcome::Fetched(Fetched::Lines(vec!["m".to_owned()]))
    ));
    assert_eq!(state.pin_state, PinState::Pinned(did(1)));
    assert!(!state.trust_lines().iter().any(|l| l.contains("MISMATCH")));
}

// ------------------------------------------------------------ #157: host check

/// A stand-in `ssh` for the host check. It records every call (`calls`), then
/// by its last argument: `check-node` answers with the contents of `reply` and
/// exits with the number in `code` (after writing a line to standard error),
/// any other remote command prints `settled`, and a forward becomes the relay
/// of this test binary, as `stand_in_ssh` does.
fn host_ssh(dir: &Path, settled: DidNostr, code: i32, reply: &str) -> PathBuf {
    let exe = std::env::current_exe().expect("test binary");
    let name = format!(
        "{}::s2_relay_helper",
        module_path!().split_once("::").map_or("", |(_, rest)| rest)
    );
    let file = stratum_node_config::exchange::SettledFile {
        version: stratum_node_config::exchange::EXCHANGE_VERSION,
        node_did: settled,
        node_account: Some("stratum-node".to_owned()),
        written_at: None,
    };
    fs::write(dir.join("settled"), file.to_bytes()).expect("settled");
    fs::write(dir.join("code"), code.to_string()).expect("code");
    fs::write(dir.join("reply"), reply).expect("reply");
    let script = format!(
        "#!/bin/sh\nd='{d}'\necho \"$*\" >> \"$d/calls\"\nfor last; do :; done\n\
         case \"$last\" in\n\
         \"sh -c \"*check-node*) printf 'debug1: the check ran\\n' >&2; cat \"$d/reply\"; exit \"$(cat \"$d/code\")\" ;;\n\
         \"sh -c \"*) cat \"$d/settled\"; exit 0 ;;\n\
         esac\n\
         tunnel=\"\"\nwhile [ \"$1\" != \"--\" ]; do\n  case \"$1\" in -L) tunnel=\"$2\"; shift ;; esac\n  shift\ndone\n\
         {RELAY}=\"$tunnel\" exec '{exe}' '{name}' --exact --nocapture --test-threads=1 >/dev/null\n",
        d = dir.display(),
        exe = exe.display(),
    );
    let program = dir.join("ssh");
    fs::write(&program, script).expect("script");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("chmod");
    program
}

/// The calls the stand-in `ssh` was given, one line each.
fn host_calls(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("calls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn good_reply(node: DidNostr) -> String {
    stratum_node_config::exchange::node_check_reply(node, 1001)
}

fn signed_count(node: &StandIn) -> usize {
    node.requests()
        .iter()
        .filter(|r| r.authorization.is_some())
        .count()
}

/// The options of a TUI reached with `--ssh` and `--exchange` to `node`.
fn host_options(program: PathBuf, node: &StandIn) -> TuiOptions {
    TuiOptions {
        ssh: Some("alice@host.example".to_owned()),
        admin_port: node.port,
        exchange: Some("/run/stratum-deploy/forum".to_owned()),
        ssh_program: Some(program),
        ..TuiOptions::default()
    }
}

/// `Session::before_the_screen`, which `Session::tui` calls before the
/// screen, then, only if that let it through, the first signed request the
/// screen would make (the Audit screen's checkpoint). Returns the verdict.
fn connect_then_first_signed_request(
    node: &StandIn,
    options: &TuiOptions,
    sink: &StderrSink,
    key_dir: &Path,
) -> Result<(), CliError> {
    // The real call site: `Session::tui` does exactly this before the screen.
    let session = session_for(node, Some(operator_key(key_dir)));
    let mut options = options.clone();
    options.expect_node = Some(did(1));
    let (link, initial, _source) = session.before_the_screen(&options, None, sink)?;
    // The stand-in node answers only `/readyz`: the request is what counts,
    // and the caller counts the signed ones it received.
    let _ = worker::fetch(&FetchJob {
        session: link.session,
        screen: Screen::Audit,
        pinned: initial.ready.node_did,
        audit_cursor: None,
        source: None,
    });
    Ok(())
}

#[test]
fn t157_a_passing_check_on_connect_lets_the_screen_sign_and_asks_for_the_account_from_settled_json()
{
    let dir = tempfile::tempdir().expect("tempdir");
    let node = node_answering(did(1), 0);
    let program = host_ssh(dir.path(), did(1), 0, &good_reply(did(1)));
    let sink = StderrSink::terminal();
    let keys = tempfile::tempdir().expect("keys");
    connect_then_first_signed_request(&node, &host_options(program, &node), &sink, keys.path())
        .expect("the check passes");
    assert!(signed_count(&node) > 0, "the harness does sign when let");
    let calls = host_calls(dir.path());
    let check = calls
        .iter()
        .find(|c| c.contains("check-node"))
        .expect("the host check ran");
    assert!(check.contains("--account stratum-node"), "{check}");
    assert!(check.contains("--admin-port"), "{check}");
    assert!(check.contains(&did(1).to_string()), "{check}");
    assert!(
        !check.contains("BatchMode"),
        "on the ordinary terminal ssh may ask, as connect's does: {check}"
    );
}

#[test]
fn t157_a_refused_check_on_connect_sends_no_signed_request() {
    // Every status but 0 with the exact reply is a refusal: refused (10),
    // could not check (11), its own arguments (12), not installed (127), the
    // clap usage error (2), ssh's own failure (255), and an exit 0 whose reply
    // is empty, names another node, or names the root account.
    let cases: Vec<(i32, String)> = vec![
        (10, good_reply(did(1))),
        (11, String::new()),
        (12, String::new()),
        (127, String::new()),
        (2, String::new()),
        (255, String::new()),
        (0, String::new()),
        (0, "ok\n".to_owned()),
        (0, good_reply(did(2))),
        (
            0,
            stratum_node_config::exchange::node_check_reply(did(1), 0),
        ),
    ];
    for (code, reply) in cases {
        let dir = tempfile::tempdir().expect("tempdir");
        let node = node_answering(did(1), 0);
        let program = host_ssh(dir.path(), did(1), code, &reply);
        let sink = StderrSink::terminal();
        let keys = tempfile::tempdir().expect("keys");
        let verdict = connect_then_first_signed_request(
            &node,
            &host_options(program, &node),
            &sink,
            keys.path(),
        );
        let text = verdict
            .as_ref()
            .err()
            .unwrap_or_else(|| panic!("status {code} with reply {reply:?} is a refusal"))
            .to_string();
        // Before the screen exists the message is on the ordinary terminal:
        // no status line, no `c` key, and not connect's remedy.
        assert!(
            !text.contains("status line")
                && !text.contains("press c")
                && !text.contains("Press c")
                && !text.contains("connect again"),
            "wording for the ordinary terminal at start-up: {text}"
        );
        if code == 10 || code == 11 {
            assert!(
                text.contains("shown above") && text.contains("stratum tui again"),
                "{text}"
            );
        }
        assert_eq!(signed_count(&node), 0, "status {code}: nothing was signed");
    }
}

#[test]
fn t157_a_host_without_check_node_gets_the_clear_message_connect_gives() {
    let dir = tempfile::tempdir().expect("tempdir");
    let node = node_answering(did(1), 0);
    let program = host_ssh(dir.path(), did(1), 127, "");
    let sink = StderrSink::terminal();
    let keys = tempfile::tempdir().expect("keys");
    let err =
        connect_then_first_signed_request(&node, &host_options(program, &node), &sink, keys.path())
            .expect_err("an older host");
    let text = err.to_string();
    assert!(
        text.contains("upgrade stratum-deploy on the host"),
        "{text}"
    );
    assert!(text.contains("Nothing signed was sent"), "{text}");
    assert_eq!(signed_count(&node), 0);
}

#[test]
fn t157_a_settled_file_that_names_another_node_is_refused_before_anything_is_signed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let node = node_answering(did(1), 0);
    let program = host_ssh(dir.path(), did(2), 0, &good_reply(did(1)));
    let sink = StderrSink::terminal();
    let keys = tempfile::tempdir().expect("keys");
    let err =
        connect_then_first_signed_request(&node, &host_options(program, &node), &sink, keys.path())
            .expect_err("another node");
    assert!(err.to_string().contains("settled.json names node"), "{err}");
    assert_eq!(signed_count(&node), 0);
}

#[test]
fn t157_exchange_needs_ssh_and_nothing_else_is_required() {
    let mut options = TuiOptions {
        ssh: Some("alice@host.example".to_owned()),
        ..TuiOptions::default()
    };
    assert!(
        check_exchange_option(&options).is_ok(),
        "--ssh alone is the weaker mode the operator may choose"
    );
    options.exchange = Some("/run/stratum-deploy/forum".to_owned());
    assert!(check_exchange_option(&options).is_ok());
    options.ssh = None;
    assert!(
        check_exchange_option(&options).is_err(),
        "--exchange alone has no host"
    );
    assert!(check_exchange_option(&TuiOptions::default()).is_ok());

    // Without --ssh no host check is made and no ssh is run.
    let node = node_answering(did(1), 0);
    let base = session_for(&node, None);
    let sink = StderrSink::terminal();
    let mut link = open_link(&base, &TuiOptions::default(), &sink).expect("a plain link");
    host_check_on_connect(&mut link, &TuiOptions::default(), &sink, did(1)).expect("nothing to do");
    assert!(link.reconnect.is_none(), "no spec, so no reconnect check");
    assert_eq!(host_check_note(&link), None, "no line without --ssh");
}

/// The Status screen's host check line, in both modes, through the real call
/// site and the real drawing: `--ssh` alone says the check was not made and
/// runs no `check-node`; `--ssh --exchange` says when it passed.
#[test]
fn t157_the_status_screen_says_whether_the_host_check_was_made() {
    for with_exchange in [false, true] {
        let dir = tempfile::tempdir().expect("tempdir");
        let node = node_answering(did(1), 0);
        let program = host_ssh(dir.path(), did(1), 0, &good_reply(did(1)));
        let sink = StderrSink::terminal();
        let session = session_for(&node, None);
        let mut options = host_options(program, &node);
        options.expect_node = Some(did(1));
        if !with_exchange {
            options.exchange = None;
        }
        let (link, initial, source) = session
            .before_the_screen(&options, None, &sink)
            .expect("connects");
        let ran_check = host_calls(dir.path())
            .iter()
            .any(|c| c.contains("check-node"));
        assert_eq!(
            ran_check, with_exchange,
            "the check runs only with --exchange"
        );
        // The real assignments `tui` makes: the line before the screen and
        // the state the screen starts with.
        let notice = notice_before_the_screen(&options, &link);
        let state = first_state(&link, &initial, source, ColorMode::NoColor).expect("state");
        let shown = render_to_string(&state, 120, 30);
        if with_exchange {
            assert_eq!(notice, None, "the check was made: nothing to warn of");
            assert!(shown.contains("host check:      passed at "), "{shown}");
            assert!(!shown.contains("not made"), "{shown}");
        } else {
            let printed = notice.expect("a line is printed before the screen opens");
            assert!(
                printed.starts_with("host check: not made (no --exchange)"),
                "{printed}"
            );
            assert!(
                shown.contains("host check:      not made (no --exchange)"),
                "{shown}"
            );
            assert!(!shown.contains("passed"), "{shown}");
        }
    }
}

/// A reconnect spec with the host check established, then made to answer
/// differently.
fn spec_with_check(dir: &Path, node: &StandIn, sink: &StderrSink, program: &Path) -> ReconnectSpec {
    let options = host_options(program.to_path_buf(), node);
    let mut spec = spec_for(program.to_path_buf(), node, sink);
    let remote = crate::ssh::SshRemote::new(
        program.to_path_buf(),
        &spec.destination,
        options.exchange.as_deref().expect("exchange"),
    )
    .expect("remote");
    let check =
        super::host_check::HostCheck::establish(remote, sink, node.port, &spec.destination, did(1))
            .expect("the first check passes");
    spec.check = Some(Box::new(check.for_screen(sink)));
    let _ = dir;
    spec
}

/// A reconnect that passes (a live forward), then one the host refuses, run
/// through the real loop for longer than the auto-refresh interval, with `r`
/// pressed after the refusal. Nothing signed may follow the refusal, however
/// it is asked for, and the refusal stays on the screen.
#[test]
fn t157_after_a_refused_check_on_reconnect_nothing_signed_is_sent_by_auto_refresh_or_r() {
    let dir = tempfile::tempdir().expect("tempdir");
    let node = node_answering(did(1), 0);
    let program = host_ssh(dir.path(), did(1), 0, &good_reply(did(1)));
    let sink = StderrSink::terminal();
    let (tx, lines) = mpsc::channel();
    let keys = tempfile::tempdir().expect("keys");
    let spec = spec_with_check(dir.path(), &node, &sink, &program);
    sink.route_to(tx);
    let (mut runner, _ssh) = runner_for(
        session_for(&node, Some(operator_key(keys.path()))),
        did(1),
        Some(spec),
    );
    runner.ssh_lines = lines;
    runner.state.screen = Screen::Audit;
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");

    // 1. A reconnect whose check passes leaves a live forward.
    reconnect_until_forward(&mut terminal, &mut runner);
    assert!(
        runner.tunnel.is_some(),
        "the passing reconnect left a forward"
    );

    // 2. The host now refuses; press c again.
    fs::write(dir.path().join("code"), "10").expect("code");
    let mut pressed = false;
    let end = Instant::now() + Duration::from_secs(4);
    while Instant::now() < end {
        let mut once = |_: Duration| {
            thread::sleep(Duration::from_millis(20));
            if pressed {
                Ok(None)
            } else {
                pressed = true;
                Ok(Some(key('c')))
            }
        };
        slice(&mut terminal, &mut runner, &mut once);
    }
    assert!(runner.tunnel.is_none(), "the refused forward is dropped");
    let signed_at_refusal = signed_count(&node);

    // 3. Past the 5 s auto-refresh interval, with `r` pressed every second.
    let end = Instant::now() + Duration::from_secs(8);
    let mut last_r = Instant::now();
    while Instant::now() < end {
        let mut once = |_: Duration| {
            thread::sleep(Duration::from_millis(20));
            if last_r.elapsed() > Duration::from_secs(1) {
                last_r = Instant::now();
                Ok(Some(key('r')))
            } else {
                Ok(None)
            }
        };
        slice(&mut terminal, &mut runner, &mut once);
    }
    assert_eq!(
        signed_count(&node),
        signed_at_refusal,
        "no signed request after the refusal, from the auto-refresh or from r"
    );
    let shown = runner.state.last_error.clone().expect("the reason stays");
    assert!(shown.contains("host check"), "{shown}");
    let rendered = render_to_string(&runner.state, 100, 30);
    assert!(rendered.contains("REFUSED"), "{rendered}");
    assert!(rendered.contains("host check"), "{rendered}");
    assert_eq!(
        runner.state.host_note.as_deref(),
        Some("REFUSED (see the error line)")
    );

    // 4. Only a reconnect whose check passes leaves the state.
    fs::write(dir.path().join("code"), "0").expect("code");
    reconnect_until_forward(&mut terminal, &mut runner);
    assert!(
        runner.tunnel.is_some(),
        "a passing check leaves the refusal"
    );
    let rendered = render_to_string(&runner.state, 100, 30);
    assert!(!rendered.contains("REFUSED"), "{rendered}");
    // The marker after the reconnect is the new pass.
    runner.state.screen = Screen::Status;
    let status = render_to_string(&runner.state, 100, 30);
    assert!(status.contains("host check:      passed at "), "{status}");
}

/// A refresh queued behind a reconnect that ends refused is dropped and no
/// longer shown as pending; a later `c` that fails at ssh leaves the refusal
/// as the reason.
#[test]
fn t157_a_refusal_clears_refresh_pending_and_a_later_ssh_failure_keeps_the_reason() {
    let dir = tempfile::tempdir().expect("tempdir");
    let node = node_answering(did(1), 0);
    let program = host_ssh(dir.path(), did(1), 0, &good_reply(did(1)));
    let sink = StderrSink::terminal();
    let keys = tempfile::tempdir().expect("keys");
    let spec = spec_with_check(dir.path(), &node, &sink, &program);
    fs::write(dir.path().join("code"), "10").expect("code");
    let (mut runner, _ssh) = runner_for(
        session_for(&node, Some(operator_key(keys.path()))),
        did(1),
        Some(spec),
    );
    // A reconnect is in flight and a refresh is asked for behind it.
    runner.reconnect();
    runner.refresh();
    assert_eq!(runner.state.pending, Some("refresh pending"));
    let deadline = Instant::now() + Duration::from_secs(20);
    while runner.state.host != HostState::Refused && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
        runner.pump();
    }
    assert_eq!(runner.state.host, HostState::Refused);
    assert_eq!(runner.state.pending, None, "no refresh is pending");
    assert_eq!(runner.queued, None);
    let reason = runner.state.last_error.clone().expect("the reason");
    assert!(reason.contains("REFUSED"), "{reason}");

    // A later reconnect that fails at ssh (exit 255, no forward) does not
    // replace the reason.
    fs::write(dir.path().join("code"), "255").expect("code");
    let mut spec = runner.reconnect.clone().expect("spec");
    spec.program = dir.path().join("no-such-ssh");
    runner.reconnect = Some(spec);
    runner.reconnect();
    let deadline = Instant::now() + Duration::from_secs(20);
    while runner.in_flight.is_some() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
        runner.pump();
    }
    assert!(runner.in_flight.is_none(), "the failed reconnect ended");
    assert_eq!(runner.state.host, HostState::Refused, "still refused");
    assert_eq!(runner.state.last_error.as_deref(), Some(reason.as_str()));
}

/// Presses `c` once through the real loop and runs it until a forward is held.
fn reconnect_until_forward(terminal: &mut Terminal<TestBackend>, runner: &mut Runner) {
    let mut pressed = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while runner.tunnel.is_none() && Instant::now() < deadline {
        let mut once = |_: Duration| {
            thread::sleep(Duration::from_millis(20));
            if pressed {
                Ok(None)
            } else {
                pressed = true;
                Ok(Some(key('c')))
            }
        };
        slice(terminal, runner, &mut once);
    }
}

/// One pass of the real loop's body: draw, one event, apply, tick.
fn slice(
    terminal: &mut Terminal<TestBackend>,
    runner: &mut Runner,
    next: &mut dyn FnMut(Duration) -> io::Result<Option<Event>>,
) {
    terminal
        .draw(|frame| draw(frame, &runner.state))
        .expect("draw");
    if let Some(Event::Key(key)) = next(TICK).expect("event") {
        match runner.state.handle_key(key) {
            Action::Refresh => runner.refresh(),
            Action::Reconnect => runner.reconnect(),
            Action::Quit | Action::None => {}
        }
    }
    runner.pump();
    runner.tick();
}

#[test]
fn t157_a_passing_check_on_reconnect_hands_the_forward_back_and_runs_with_batchmode() {
    let dir = tempfile::tempdir().expect("tempdir");
    let node = node_answering(did(1), 0);
    let program = host_ssh(dir.path(), did(1), 0, &good_reply(did(1)));
    let sink = StderrSink::terminal();
    let (tx, _lines) = mpsc::channel();
    let spec = spec_with_check(dir.path(), &node, &sink, &program);
    sink.route_to(tx);
    let before = host_calls(dir.path()).len();
    let msg = worker::run(Job::Reconnect {
        base: session_for(&node, None),
        spec,
        pinned: did(1),
    });
    let Msg::Reconnected { link, outcome } = msg else {
        panic!("a reconnect answers with Reconnected");
    };
    assert!(link.is_some(), "the forward is handed back: {outcome:?}");
    let calls = host_calls(dir.path());
    let check = calls[before..]
        .iter()
        .find(|c| c.contains("check-node"))
        .expect("the check ran on the reconnect");
    let dashes = check.split(' ').position(|a| a == "--").expect("--");
    let batch = check
        .split(' ')
        .position(|a| a == "BatchMode=yes")
        .expect("BatchMode=yes on the check from the screen");
    assert!(batch < dashes, "an option, before the destination: {check}");
}

#[test]
fn t157_the_real_call_site_refuses_exchange_without_ssh_and_runs_no_ssh() {
    let dir = tempfile::tempdir().expect("tempdir");
    let node = node_answering(did(1), 0);
    let program = host_ssh(dir.path(), did(1), 0, &good_reply(did(1)));
    let sink = StderrSink::terminal();
    let session = session_for(&node, None);
    let mut options = host_options(program, &node);
    options.ssh = None;
    options.expect_node = Some(did(1));
    let err = session
        .before_the_screen(&options, None, &sink)
        .err()
        .expect("--exchange alone is refused");
    assert!(err.to_string().contains("--ssh"), "{err}");
    assert!(host_calls(dir.path()).is_empty(), "no ssh was run");
}

#[test]
fn t157_a_failed_check_is_never_a_silent_fall_back_to_the_weaker_mode() {
    // --exchange was given and the host refuses: the TUI does not open, it
    // does not carry on as if --exchange had been left out.
    let dir = tempfile::tempdir().expect("tempdir");
    let node = node_answering(did(1), 0);
    let program = host_ssh(dir.path(), did(1), 10, &good_reply(did(1)));
    let sink = StderrSink::terminal();
    let session = session_for(&node, None);
    let mut options = host_options(program, &node);
    options.expect_node = Some(did(1));
    assert!(session.before_the_screen(&options, None, &sink).is_err());
}

#[test]
fn repeated_reconnect_keys_share_the_running_reconnect() {
    let node = node_answering(did(1), 0);
    let dir = tempfile::tempdir().expect("tempdir");
    let program = stand_in_ssh(dir.path());
    let spec = spec_for(program, &node, &StderrSink::terminal());
    let (mut runner, _ssh) = runner_for(
        session_for(&node, Some(operator_key(dir.path()))),
        did(1),
        Some(spec),
    );
    runner.reconnect();
    runner.reconnect();
    assert_eq!(runner.in_flight, Some(Queued::Reconnect));
    assert_eq!(runner.queued, None);
    assert_eq!(runner.state.pending, None);

    runner.refresh();
    assert_eq!(runner.queued, Some(Queued::Refresh));
    let deadline = Instant::now() + Duration::from_secs(20);
    while runner.in_flight.is_some() && Instant::now() < deadline {
        runner.pump();
        thread::sleep(Duration::from_millis(10));
    }
    assert!(runner.tunnel.is_some(), "the new forward opened");
    assert_eq!(runner.state.pending, None);
    runner.tick();
    assert_eq!(runner.in_flight, Some(Queued::Refresh));
    assert_eq!(runner.queued, None);
}

#[test]
fn hardware_tabs_wrap_and_fit_the_minimum_terminal() {
    let mut state = state_with_readyz(Health::SignerUpPodUp, ColorMode::NoColor);
    for (c, screen) in [('9', Screen::System), ('0', Screen::Activity)] {
        assert_eq!(
            state.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)),
            Action::Refresh
        );
        assert_eq!(state.screen, screen);
        let rendered = render_to_string(&state, 80, 24);
        for s in ["9:System", "0:Activity", "A:Apps", "READY", screen.title()] {
            assert!(rendered.contains(s), "{rendered}");
        }
        assert!(!frame_has_colour(&state));
    }
    assert_eq!(state.screen.next(), Screen::Coding);
    for screen in Screen::ALL {
        assert_eq!(screen.prev().next(), screen);
    }
}

#[test]
fn hardware_ssh_is_noninteractive_bounded_by_the_pin_and_never_uses_the_operator_key() {
    let dir = tempfile::tempdir().unwrap();
    let node = node_answering(did(1), 0);
    let session = session_for(&node, None);
    let program = dir.path().join("ssh");
    let marker = dir.path().join("args");
    fs::write(&program,format!(r#"#!/bin/sh
printf '%s\n' "$@" > '{}'
cat >/dev/null
printf 'peer\000%s\000%s\000\000' 1200 '{{"v":1,"snapshot":{{"cpu_pct":17,"gpus":[{{"util":50}}]}}}}'
"#,marker.display())).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let options = TuiOptions {
        ssh: Some("original".into()),
        telemetry_ssh: Some("receiver".into()),
        ssh_program: Some(program),
        ..TuiOptions::default()
    };
    let source = Arc::new(hardware::Source::new(&options, &StderrSink::terminal()));
    let job = |pinned, screen| FetchJob {
        session: session.clone(),
        pinned,
        screen,
        audit_cursor: None,
        source: Some(Arc::clone(&source)),
    };
    assert!(matches!(
        worker::fetch(&job(did(2), Screen::System)),
        Outcome::Mismatch { .. }
    ));
    assert!(!marker.exists());
    let mut state = TuiState::new("example", ColorMode::NoColor);
    state.pin(did(1), PinSource::ExpectNode);
    for screen in [Screen::System, Screen::Activity] {
        state.screen = screen;
        assert!(state.apply_outcome(screen, worker::fetch(&job(did(1), screen))));
        let rendered = render_to_string(&state, 100, 28);
        for text in ["peer", "17.0%", "GPU", "50.0%", "STALE", "0:Activity"] {
            assert!(rendered.contains(text), "{rendered}");
        }
        assert!(!frame_has_colour(&state));
    }
    let args = fs::read_to_string(marker).unwrap();
    for arg in [
        "BatchMode=yes",
        "ForwardAgent=no",
        "ClearAllForwardings=yes",
        "receiver",
    ] {
        assert!(args.lines().any(|s| s == arg), "{args}");
    }
    assert!(!args.contains("original"));
    assert!(node
        .requests()
        .iter()
        .all(|r| r.authorization.is_none() && r.request_line.contains("/readyz")));
}

#[test]
fn hardware_auto_refresh_stops_off_screen() {
    let node = node_answering(did(1), 0);
    let (mut runner, _) = runner_for(session_for(&node, None), did(1), None);
    runner.last_done = Instant::now().checked_sub(Duration::from_secs(15)).unwrap();
    for screen in [Screen::System, Screen::Activity] {
        runner.state.screen = screen;
        assert!(runner.auto_due());
        runner.state.show_help = true;
        assert!(!runner.auto_due());
        runner.state.show_help = false;
        runner.focused = false;
        assert!(!runner.auto_due());
        runner.focused = true;
        runner.failures = 1;
        assert!(!runner.auto_due());
        runner.failures = 0;
    }
    runner.state.screen = Screen::Members;
    assert!(!runner.auto_due());
}

#[test]
fn coding_needs_a_separate_confirmation_and_never_defaults_to_the_operator() {
    let mut state = state_with_readyz(Health::SignerUpPodUp, ColorMode::NoColor);
    let press =
        |state: &mut TuiState, code| state.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    press(&mut state, KeyCode::Char('C'));
    let text = render_to_string(&state, 80, 24);
    for label in [
        "C:Coding",
        "Codex",
        "Claude Code",
        "OpenCode",
        "Antigravity",
        "--member-key-file",
    ] {
        assert!(text.contains(label), "{text}");
    }
    press(&mut state, KeyCode::Enter);
    assert!(state.coding.confirm && !state.coding.launch);
    press(&mut state, KeyCode::Esc);
    assert!(!state.coding.confirm && !state.coding.launch);
    press(&mut state, KeyCode::Up);
    press(&mut state, KeyCode::Enter);
    assert!(!state.coding.confirm && !state.coding.launch);
    press(&mut state, KeyCode::Down);
    press(&mut state, KeyCode::Enter);
    press(&mut state, KeyCode::Char('y'));
    assert!(state.coding.launch);
}

#[test]
fn catalogue_changes_are_signed_only_after_the_pin_check_and_refresh_the_list() {
    let dir = tempfile::tempdir().expect("tempdir");
    let node = StandIn::start(
        0,
        Box::new(|path| match path {
            "/readyz" => Some((200, readyz_body(did(1), Health::SignerUpPodUp))),
            "/api/v1/applications" => Some((200, json!({"applications":[]}).to_string())),
            p if p.ends_with("/withdraw") => Some((200, json!({"state":"withdrawn"}).to_string())),
            _ => Some((404, "{}".to_owned())),
        }),
    );
    let session = session_for(&node, Some(operator_key(dir.path())));
    let perform = |pin| {
        worker::run(Job::Catalogue {
            session: session.clone(),
            pinned: pin,
            application: stratum_node_core::ApplicationId::from_bytes([0xab; 16]),
            action: crate::ApplicationAction::Withdraw,
        })
    };
    assert!(matches!(
        perform(did(2)),
        Msg::Done {
            outcome: Outcome::Mismatch { .. },
            ..
        }
    ));
    assert_eq!(node.requests().len(), 1);
    let answer = perform(did(1));
    assert!(
        matches!(
            answer,
            Msg::Done {
                outcome: Outcome::Fetched(Fetched::Applications(_)),
                ..
            }
        ),
        "{answer:?}"
    );
    let seen = node.requests();
    assert_eq!(seen.len(), 5);
    assert!(seen[2].request_line.starts_with(&format!(
        "POST /api/v1/applications/{}/withdraw ",
        "ab".repeat(16)
    )));
    assert!(seen[2].authorization.is_some());
    assert!(seen[3].request_line.starts_with("GET /readyz "));
    assert!(seen[4]
        .request_line
        .starts_with("GET /api/v1/applications "));
    assert!(seen[4].authorization.is_some());
}
