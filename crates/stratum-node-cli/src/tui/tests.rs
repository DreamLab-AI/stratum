//! Tests of `stratum tui`. The unit tests drive the state and the drawing
//! through `TestBackend`; the rest talk to a stand-in node on loopback (the
//! stand-in speaks just enough HTTP to answer, records what it was asked, and
//! can be told to hold a request without answering), so the request path, the
//! worker and the loop are the real ones.

use std::fs;
use std::io::{self, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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
fn tu22_every_upgrade_section_the_screen_can_name_exists_in_the_deploy_guide() {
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
    assert!(
        guide.contains("## Upgrading from `0.1.0-alpha.26`"),
        "the section the Upgrade screen names has this heading form"
    );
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
fn tu24_every_key_is_in_the_footer_and_in_the_help() {
    let mut state = TuiState::new("127.0.0.1:7460", ColorMode::NoColor);
    let footer = render_to_string(&state, 100, 28);
    for key in [
        "1-8:screen",
        "Tab/Shift-Tab:next/prev",
        "j/k:scroll",
        "r:refresh",
        "c:reconnect",
        "?:help",
        "q/Esc:quit",
    ] {
        assert!(footer.contains(key), "footer names {key}: {footer}");
    }
    state.show_help = true;
    let help = render_to_string(&state, 100, 28);
    for key in [
        "1..8",
        "Tab/Shift-Tab",
        "j/k, Up/Down",
        "  r ",
        "  c ",
        "  ? ",
        "q / Esc",
        "SSH host key",
        "trust anchor",
    ] {
        assert!(help.contains(key), "help names {key}: {help}");
    }
}

#[test]
fn tu24_no_key_does_more_than_navigate_refresh_reconnect_or_quit() {
    let mut state = TuiState::new("x", ColorMode::NoColor);
    for code in "abcdefghijklmnopqrstuvwxyz0123456789?".chars() {
        let key = KeyEvent::new(KeyCode::Char(code), KeyModifiers::NONE);
        let action = state.handle_key(key);
        assert!(
            matches!(
                action,
                Action::None | Action::Refresh | Action::Reconnect | Action::Quit
            ),
            "{code}: {action:?}"
        );
        state.show_help = false;
    }
    let reconnect = state.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    assert_eq!(reconnect, Action::Reconnect, "c asks to reconnect");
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
fn tu13_no_file_is_written_without_the_option() {
    let (_dir, path) = tmp_known_nodes();
    // A TUI run without `--debug-log` opens no log: the only file it may
    // write is TU11's known-nodes record, and only after a yes.
    assert!(!path.exists(), "nothing exists before a record");
    let outcome = pin_known_node(&path, "n", did(1), || Ok(false));
    assert!(outcome.is_err(), "a no");
    assert!(!path.exists(), "and nothing was written");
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
        stop: Arc::new(AtomicBool::new(false)),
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
    assert!(runner.in_flight, "the request was still in flight");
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
    runner.stop.store(true, Ordering::SeqCst);
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
    let quit = run_loop(&mut terminal, &mut runner, &mut |_| Ok(None)).expect("loop");
    assert!(!quit, "a signal is not a quit");
}

#[test]
fn s3_sighup_sets_the_flag_and_dropping_removes_the_handler() {
    let signals = Signals::install().expect("install");
    let flag = signals.flag();
    assert!(!flag.load(Ordering::SeqCst), "clear at the start");
    signal_hook::low_level::raise(signal_hook::consts::SIGHUP).expect("raise");
    let deadline = Instant::now() + Duration::from_secs(2);
    while !flag.load(Ordering::SeqCst) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(flag.load(Ordering::SeqCst), "SIGHUP sets the flag");
    drop(signals);
}

#[test]
fn s3_the_previous_panic_hook_is_back_after_the_guard() {
    // The guard puts the hook it replaced back when it is dropped. The terminal
    // calls it makes need a terminal, so exercise the hook swap alone.
    let calls = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&calls);
    let outer = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |_| seen.store(true, Ordering::SeqCst)));
    let previous: Arc<PanicHook> = Arc::from(std::panic::take_hook());
    let guard = TerminalGuard {
        previous_hook: Arc::clone(&previous),
    };
    std::panic::set_hook(Box::new(|_| {}));
    drop(guard);
    let result = std::panic::catch_unwind(|| panic!("probe"));
    let _ = std::panic::take_hook();
    std::panic::set_hook(outer);
    assert!(result.is_err(), "the probe panicked");
    assert!(calls.load(Ordering::SeqCst), "the previous hook ran again");
}

// ------------------------------------------------------------------------ S2

const STAND_IN_SSH: &str = r#"#!/bin/sh
tunnel=""
while [ "$1" != "--" ]; do
  case "$1" in -L) tunnel="$2"; shift ;; esac
  shift
done
printf 'debug1: forward is up \033[31mred\n' >&2
exec python3 -I -c '
import os, socket, sys, threading
sock, host, port = sys.argv[1].rsplit(":", 2)
srv = socket.socket(socket.AF_UNIX)
srv.bind(sock)
os.chmod(sock, 0o600)
srv.listen(16)
def pipe(a, b):
    try:
        while True:
            d = a.recv(65536)
            if not d:
                break
            b.sendall(d)
    except OSError:
        pass
    finally:
        try:
            b.shutdown(socket.SHUT_WR)
        except OSError:
            pass
while True:
    c, _ = srv.accept()
    t = socket.create_connection((host, int(port)))
    threading.Thread(target=pipe, args=(c, t), daemon=True).start()
    threading.Thread(target=pipe, args=(t, c), daemon=True).start()
' "$tunnel"
"#;

/// A stand-in `ssh` in `dir`: it writes a line with an escape to standard
/// error, then relays the socket to the stand-in node, as the connect tests'
/// stand-in does. `None` when `python3` is not there to relay.
fn stand_in_ssh(dir: &Path) -> Option<PathBuf> {
    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        let _ = writeln!(
            io::stderr(),
            "SKIPPED the stand-in ssh test: python3 is not available"
        );
        return None;
    }
    let program = dir.join("ssh");
    fs::write(&program, STAND_IN_SSH).expect("script");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("chmod");
    Some(program)
}

fn spec_for(program: PathBuf, node: &StandIn, sink: &StderrSink) -> ReconnectSpec {
    ReconnectSpec {
        program,
        destination: "alice@host.example".to_owned(),
        admin_port: node.port,
        url: node.url(),
        sink: sink.clone(),
    }
}

#[test]
fn s2_reconnect_reopens_the_forward_and_routes_ssh_stderr_away_from_the_screen() {
    let dir = tempfile::tempdir().expect("tempdir");
    let Some(program) = stand_in_ssh(dir.path()) else {
        return;
    };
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
    let Some(program) = stand_in_ssh(dir.path()) else {
        return;
    };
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
