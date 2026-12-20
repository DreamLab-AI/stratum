//! Metadata and private tmux views, scoped to a single verified worker exec.
//! Only a separate, fixed list-windows invocation produces metadata. Never
//! interpret interactive output or write a control into the terminal.
use std::time::Duration;

use futures_util::StreamExt as _;
use serde::Serialize;
use serde_json::json;
use stratum_work_wire::runner::{pty_frame, WindowControl};
use tokio::time::{sleep, Instant};

use super::{
    ContainerId, ExecSpec, PtySession, RuntimeBackend, JOB_USER, TMUX_SOCKET_PATH, WORKSPACE_TARGET,
};

const FORMAT: &str = "#{pid} #{session_id} #{session_attached} #{window_index} #{window_id} #{window_active} #{window_activity} #{window_name}";

#[derive(Debug, Serialize)]
struct Window {
    id: String,
    name: String,
    active: bool,
    activity: u64,
    #[serde(skip)]
    index: u32,
}

struct List {
    server: u32,
    session: u32,
    attached: bool,
    windows: Vec<Window>,
}

impl List {
    // The user confirmed an identity and a displayed name. An index is
    // only a locator and can change when another window closes.
    fn confirmed_index(&self, old: &Self, id: &str) -> Option<u32> {
        if self.server != old.server || self.session != old.session {
            return None;
        }
        let requested = old.windows.iter().find(|w| w.id == id)?;
        self.windows
            .iter()
            .find(|w| w.id == id && w.name == requested.name)
            .map(|w| w.index)
    }
}

fn parse(bytes: &[u8]) -> Option<List> {
    let mut rows = Vec::new();
    let mut identity = None;
    for line in std::str::from_utf8(bytes).ok()?.lines() {
        let mut fields = line.splitn(8, ' ');
        let server: u32 = fields.next()?.parse().ok()?;
        let session: u32 = fields.next()?.strip_prefix('$')?.parse().ok()?;
        let attached = fields.next()?.parse::<u32>().ok()? > 0;
        let key = (server, session, attached);
        if identity.replace(key).is_some_and(|old| old != key) {
            return None;
        }
        let index = fields.next()?.parse().ok()?;
        let id = fields.next()?;
        let number = id.strip_prefix('@')?.parse::<u32>().ok()?;
        if id != format!("@{number}")
            || rows.len() >= 128
            || rows.iter().any(|w: &Window| w.id == id || w.index == index)
        {
            return None;
        }
        let active = match fields.next()? {
            "1" => true,
            "0" => false,
            _ => return None,
        };
        let activity = fields.next()?.parse().ok()?;
        let name = fields
            .next()?
            .chars()
            .filter(|c| {
                !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
            .take(96)
            .collect();
        rows.push(Window {
            id: id.to_owned(),
            name,
            active,
            activity,
            index,
        });
    }
    let (server, session, attached) = identity?;
    (rows.iter().filter(|w| w.active).count() == 1).then_some(List {
        server,
        session,
        attached,
        windows: rows,
    })
}

fn spec(args: &[&str]) -> ExecSpec {
    let mut cmd = vec![
        "tmux".to_owned(),
        "-u".to_owned(),
        "-S".to_owned(),
        TMUX_SOCKET_PATH.to_owned(),
    ];
    cmd.extend(args.iter().map(|s| (*s).to_owned()));
    ExecSpec {
        user: JOB_USER.to_owned(),
        working_dir: WORKSPACE_TARGET.to_owned(),
        env: vec![
            "HOME=/home/stratum".into(),
            "TERM=xterm-256color".into(),
            "LC_ALL=C.UTF-8".into(),
        ],
        cmd,
    }
}

fn view_spec(view: &str, session: u32, index: u32) -> ExecSpec {
    // A session group would silently select a neighbour when the target
    // dies. Link only the requested window and replace the empty pane.
    spec(&[
        "new-session",
        "-d",
        "-s",
        view,
        "",
        ";",
        "set-option",
        "-t",
        view,
        "destroy-unattached",
        "on",
        ";",
        "link-window",
        "-k",
        "-s",
        &format!("${session}:{index}"),
        "-t",
        &format!("={view}:{{start}}"),
        ";",
        "attach-session",
        "-f",
        "ignore-size,active-pane",
        "-t",
        &format!("={view}"),
    ])
}

fn random() -> Option<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(hex::encode(bytes))
}

struct Selected {
    id: String,
    view: String,
    session: u32,
}

/// The authority and switch fence for one attached stream. Created only
/// after verifying the owner, generation, slot, labels and worker mounts.
pub struct Windows {
    worker: ContainerId,
    session: String,
    size: (u16, u16),
    source: Option<(u32, u32)>,
    listed: Option<List>,
    selected: Option<Selected>,
    resume: Option<String>,
    next_list: Option<Instant>,
    clients: Vec<String>,
}

impl std::fmt::Debug for Windows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Windows").finish_non_exhaustive()
    }
}

impl Windows {
    pub(super) fn new(worker: ContainerId, session: String, size: (u16, u16)) -> Self {
        Self {
            worker,
            session,
            size,
            source: None,
            listed: None,
            selected: None,
            resume: None,
            next_list: None,
            clients: Vec::new(),
        }
    }

    // Docker keeps a TTY exec alive after both halves of the hijacked
    // socket close. Give each exec a private stop channel in worker tmpfs.
    // The supervisor signals only its own child. No client lookup by tty,
    // no terminal input and no server-wide detach. All commands remain argv.
    pub(super) fn supervise(&mut self, mut spec: ExecSpec) -> Option<ExecSpec> {
        const START: &str = r#"
fifo=$1
shift
mkfifo -m 600 "$fifo" || exit 1
trap 'rm -f -- "$fifo"' EXIT
exec 9<> "$fifo" || exit 1
exec 8<&0
"$@" <&8 8<&- 9>&- &
client=$!
read -r <&9 &
watch=$!
wait -n -p ended
if [[ ${ended:-} = "$watch" ]]; then
    kill -HUP "$client" 2>/dev/null
else
    kill "$watch" 2>/dev/null
fi
wait
"#;
        let path = format!("/run/tmux/.view-{}", random()?);
        let mut args = vec![
            "/bin/bash".into(),
            "-c".into(),
            START.into(),
            "_".into(),
            path.clone(),
        ];
        args.append(&mut spec.cmd);
        spec.cmd = args;
        self.clients.push(path);
        Some(spec)
    }

    pub(crate) async fn release(&mut self, backend: &impl RuntimeBackend, keep: usize) {
        // Keep the retiring path until the stop exec finishes so cancellation
        // during a switch still leaves it available to final cleanup.
        while self.clients.len() > keep {
            let mut stop = spec(&[]);
            stop.cmd = vec![
                "/bin/bash".into(),
                "-c".into(),
                r#"if [[ -p $1 ]]; then printf '\n' 9<> "$1" >&9; fi"#.into(),
                "_".into(),
                self.clients[0].clone(),
            ];
            let done = tokio::time::timeout(Duration::from_secs(2), async {
                let mut process = backend.exec_pty(&self.worker, &stop).await.ok()?;
                while let Some(chunk) = process.output.next().await {
                    chunk.ok()?;
                }
                Some(())
            })
            .await;
            if !matches!(done, Ok(Some(()))) {
                tracing::warn!("workspace client cleanup unconfirmed");
            }
            self.clients.remove(0);
        }
    }

    async fn list(&self, backend: &impl RuntimeBackend, name: &str) -> Option<List> {
        let query = spec(&["list-windows", "-t", &format!("={name}"), "-F", FORMAT]);
        let mut query = backend.exec_pty(&self.worker, &query).await.ok()?;
        let mut bytes = Vec::new();
        while let Some(chunk) = query.output.next().await {
            let chunk = chunk.ok()?;
            if bytes.len().saturating_add(chunk.len()) > pty_frame::MAX_LEN {
                return None;
            }
            bytes.extend(chunk);
        }
        parse(&bytes)
    }

    // A client may use native tmux commands, or the source may vanish
    // while a linked window survives. Do not infer focus from a cached ID.
    async fn current(&self, backend: &impl RuntimeBackend) -> Option<List> {
        let Some(selected) = &self.selected else {
            return self.list(backend, &self.session).await;
        };
        let (source, view) = tokio::join!(
            self.list(backend, &self.session),
            self.list(backend, &selected.view)
        );
        let (source, view) = (source?, view?);
        if self.source != Some((source.server, source.session))
            || view.server != source.server
            || view.session != selected.session
            || !view.attached
            || view.windows.len() != 1
            || view.windows[0].id != selected.id
            || !source.windows.iter().any(|w| w.id == selected.id)
        {
            return None;
        }
        Some(source)
    }

    pub(super) async fn accepts_input(&self, backend: &impl RuntimeBackend) -> bool {
        self.selected.is_none()
            || matches!(
                tokio::time::timeout(Duration::from_secs(2), self.current(backend)).await,
                Ok(Some(_))
            )
    }

    pub(super) fn resize(&mut self, cols: u16, rows: u16) {
        self.size = (cols, rows);
    }

    pub(super) fn paused(&self) -> bool {
        self.resume.is_some()
    }

    pub(super) async fn control(
        &mut self,
        backend: &impl RuntimeBackend,
        bytes: &[u8],
    ) -> Option<(Vec<u8>, Option<PtySession>)> {
        let control = serde_json::from_slice::<WindowControl>(bytes).ok()?;
        if let WindowControl::WindowResume { nonce } = control {
            if self.resume.as_ref() != Some(&nonce) {
                return None;
            }
            if self.selected.is_some() {
                self.current(backend).await?;
            }
            self.resume = None;
            return Some((vec![], None));
        }
        if self.paused() {
            return None;
        }
        let mut replacement = None;
        let reply = match control {
            WindowControl::WindowList {} => {
                if self.next_list.is_some_and(|t| Instant::now() < t) {
                    return Some((vec![], None));
                }
                self.next_list = Some(Instant::now() + Duration::from_secs(1));
                let Some(mut list) = self.current(backend).await else {
                    if self.selected.is_some() {
                        return None;
                    }
                    self.listed = None;
                    return Some((br#"{"type":"window_list","windows":[]}"#.to_vec(), None));
                };
                let source = (list.server, list.session);
                if self.source.is_some_and(|pinned| pinned != source) {
                    return None;
                }
                if let Some(selected) = &self.selected {
                    for row in &mut list.windows {
                        row.active = row.id == selected.id;
                    }
                } else if !list.attached {
                    self.listed = None;
                    return Some((br#"{"type":"window_list","windows":[]}"#.to_vec(), None));
                }
                let reply = json!({"type":"window_list","windows":list.windows});
                self.source = Some(source);
                self.listed = Some(list);
                reply
            }
            WindowControl::WindowSwitch { id, confirm: true } => {
                let old = self.listed.take()?;
                let list = self.current(backend).await?;
                let index = list.confirmed_index(&old, &id)?;
                let view = format!("_stratum_{}", random()?);
                let cmd = self.supervise(view_spec(&view, list.session, index))?;
                let pty = backend.exec_pty(&self.worker, &cmd).await.ok()?;
                // Starting docker exec does not establish that tmux attached.
                // Verify the link by stable id before exposing output or input.
                let mut session = None;
                for attempt in 0..5 {
                    sleep(Duration::from_millis(30 << attempt)).await;
                    if let Some(v) = self.list(backend, &view).await {
                        if v.server != list.server || v.windows.len() != 1 || v.windows[0].id != id
                        {
                            return None;
                        }
                        if v.attached {
                            session = Some(v.session);
                            break;
                        }
                    }
                    if attempt == 4 {
                        return None;
                    }
                }
                backend
                    .resize_exec(&pty.exec_id, self.size.0, self.size.1)
                    .await
                    .ok()?;
                let nonce = random()?;
                self.resume = Some(nonce.clone());
                self.selected = Some(Selected {
                    id: id.clone(),
                    view,
                    session: session?,
                });
                self.next_list = None;
                replacement = Some(pty);
                json!({"type":"window_switched","id":id,"nonce":nonce})
            }
            _ => return None,
        };
        let reply = serde_json::to_vec(&reply).ok()?;
        (reply.len() <= pty_frame::MAX_LEN).then_some((reply, replacement))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeBackend;
    use stratum_work_wire::runner::pty_frame::{DATA, WINDOW};
    use tokio::io::{duplex, AsyncReadExt as _};

    fn fixture() -> Windows {
        Windows::new(
            ContainerId::parse(&"aa".repeat(32)).expect("id"),
            "work".into(),
            (80, 24),
        )
    }

    #[test]
    fn names_are_display_data_and_mixed_sessions_are_rejected() {
        let bytes = "9 $4 1 2 @45 1 123 Space #; $home 🗺\r\n9 $4 1 5 @77 0 112 invisible\u{202e}\n";
        let list = parse(bytes.as_bytes()).expect("metadata");
        assert_eq!(list.windows[0].name, "Space #; $home 🗺");
        assert_eq!(list.windows[1].name, "invisible");
        assert_eq!(list.windows[0].activity, 123);
        assert!(parse(bytes.replace("9 $4 1 5", "9 $5 1 5").as_bytes()).is_none());
        assert!(parse(bytes.replace("@77", "@45").as_bytes()).is_none());
        assert!(parse(bytes.replace("@77", "@77;").as_bytes()).is_none());
        assert!(parse(b"no server running\n").is_none());
    }

    #[test]
    fn a_new_occupant_of_the_same_index_is_never_the_target() {
        let old = parse(b"9 $2 1 3 @7 1 123 Review").expect("list");
        for stale in [
            "9 $2 1 3 @8 1 123 Review",
            "9 $3 1 3 @7 1 123 Review",
            "9 $2 1 3 @7 1 123 Renamed",
            "8 $2 1 3 @7 1 123 Review",
        ] {
            let fresh = parse(stale.as_bytes()).expect("valid row");
            assert_eq!(fresh.confirmed_index(&old, "@7"), None);
        }
        let moved = parse(b"9 $2 1 6 @7 1 124 Review").expect("renumbered");
        assert_eq!(moved.confirmed_index(&old, "@7"), Some(6));
    }

    #[tokio::test]
    async fn switching_requires_confirmation_and_a_list_on_this_attachment() {
        let backend = FakeBackend::new();
        let mut state = fixture();
        for msg in [
            r#"{"type":"window_switch","id":"@1","confirm":true}"#,
            r#"{"type":"window_switch","id":"@1","confirm":false}"#,
            r#"{"type":"window_switch","id":"@1","session":"other","confirm":true}"#,
            r#"{"type":"window_resume","nonce":"old"}"#,
        ] {
            assert!(state.control(&backend, msg.as_bytes()).await.is_none());
        }
        state.resume = Some("new".into());
        assert!(state
            .control(&backend, br#"{"type":"window_resume","nonce":"old"}"#)
            .await
            .is_none());
        assert!(state.paused());
    }

    #[tokio::test]
    async fn queued_input_is_discarded_until_the_matching_resume() {
        let mut view = fixture();
        view.resume = Some("fresh".into());
        let (mut client, server) = duplex(1024);
        let (input, mut target) = duplex(1024);
        let pty = PtySession {
            exec_id: "new".into(),
            input: Box::pin(input),
            output: Box::pin(futures_util::stream::pending()),
        };
        let task = tokio::spawn(async move {
            super::super::relay_frames(
                &FakeBackend::new(),
                server,
                pty,
                Duration::from_secs(2),
                Some(view),
            )
            .await
        });
        for (tag, bytes) in [
            (DATA, b"stale".as_slice()),
            (WINDOW, br#"{"type":"window_resume","nonce":"fresh"}"#),
            (DATA, b"new"),
        ] {
            super::super::write_pty_frame(&mut client, tag, bytes)
                .await
                .expect("frame");
        }
        drop(client);
        task.await.expect("relay");
        let mut bytes = Vec::new();
        target.read_to_end(&mut bytes).await.expect("input");
        assert_eq!(bytes, b"new");
    }

    #[tokio::test]
    async fn switch_marker_precedes_new_output_and_replaces_ready_old_output() {
        use super::super::{pump_output, OutputStream};
        use std::sync::atomic::AtomicBool;
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let stream = |bytes: &[u8]| -> OutputStream {
            Box::pin(futures_util::stream::iter([Ok(bytes.to_vec())]))
        };
        let mut old = stream(b"old");
        let (mut out, mut reader) = duplex(128);
        tx.send((b"marker".to_vec(), Some(stream(b"new"))))
            .await
            .expect("event");
        pump_output(
            &mut old,
            &mut out,
            Duration::from_secs(1),
            &AtomicBool::new(false),
            rx,
        )
        .await;
        drop(out);
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await.expect("frames");
        assert_eq!(bytes, b"\x04\0\0\0\x06marker\x01\0\0\0\x03new\x03\0\0\0\0");
    }

    // Real tmux, no tenant socket and no interactive terminal reads/writes.
    #[test]
    #[ignore = "requires python3, tmux and a local PTY"]
    fn real_private_view_does_not_switch_the_source_client() {
        let cmd = view_spec("_stratum_test", 0, 1);
        let output = std::process::Command::new("python3")
            .args(["-c", include_str!("private_view.py"), FORMAT])
            .args(&cmd.cmd[4..])
            .output()
            .expect("python3");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let list = parse(&output.stdout).expect("production format");
        assert_eq!(list.windows.len(), 2);
        assert_eq!(list.windows[1].name, "Review #2");
        assert!(list.windows[0].active);
        assert!(list.attached);
    }
}

#[cfg(test)]
mod live;
