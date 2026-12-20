//! Opt-in disposable Docker fixture. No mounts, credentials or live sessions.
//! Only the fixture uses the Docker CLI. Relay calls use the real backend.
use super::super::{relay_frames, write_pty_frame};
use super::*;
use crate::docker::DockerBackend;
use serde_json::Value;
use std::{path::Path, process::Command, sync::Arc};
use tokio::io::{duplex, AsyncReadExt as _, DuplexStream};

struct Fixture(ContainerId);

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker")
        .args(["--host", "unix:///var/run/docker.sock"])
        .args(args)
        .output()
        .expect("docker");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("utf8")
        .trim()
        .to_string()
}

impl Drop for Fixture {
    fn drop(&mut self) {
        docker(&["rm", "-f", self.0.as_str()]);
    }
}

impl Fixture {
    fn new() -> Self {
        let image = std::env::var("D30_IMAGE").expect("local workspace image tag");
        let id = docker(&[
            "run",
            "--pull=never",
            "-d",
            "--network=none",
            "--read-only",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--user",
            JOB_USER,
            "--pids-limit=96",
            "--memory=192m",
            "--tmpfs",
            "/run/tmux:uid=65532,gid=65532,mode=0700",
            "--tmpfs",
            "/tmp:mode=1777",
            "--tmpfs",
            "/workspace:uid=65532,gid=65532,mode=0700",
            "--entrypoint",
            "/bin/sleep",
            &image,
            "180",
        ]);
        let f = Self(ContainerId::parse(&id).expect("container id"));
        f.tmux(&[
            "new-session",
            "-d",
            "-s",
            "source",
            "-n",
            "first",
            "/usr/bin/tee",
            "/tmp/first",
        ]);
        f.tmux(&[
            "new-window",
            "-d",
            "-t",
            "source",
            "-n",
            "second",
            "/usr/bin/tee",
            "/tmp/second",
        ]);
        f
    }
    fn exec(&self, args: &[&str]) -> String {
        docker(&[&["exec", self.0.as_str()][..], args].concat())
    }
    fn tmux(&self, args: &[&str]) -> String {
        self.exec(&[&["tmux", "-S", TMUX_SOCKET_PATH][..], args].concat())
    }
    async fn connect(&self, backend: Arc<DockerBackend>) -> DuplexStream {
        let mut view = Windows::new(self.0.clone(), "source".into(), (80, 24));
        let cmd = view
            .supervise(spec(&["attach-session", "-t", "=source"]))
            .expect("supervise");
        let pty = backend.exec_pty(&self.0, &cmd).await.expect("attach");
        let (client, server) = duplex(65536);
        tokio::spawn(async move {
            relay_frames(&*backend, server, pty, Duration::from_secs(3), Some(view)).await
        });
        sleep(Duration::from_millis(120)).await;
        client
    }
    async fn counts(&self, clients: usize, sessions: usize) {
        let mut counts = (0, 0);
        for _ in 0..10 {
            counts = (
                self.tmux(&["list-clients", "-F", "#{client_session}"])
                    .lines()
                    .count(),
                self.tmux(&["list-sessions", "-F", "#{session_name}"])
                    .lines()
                    .count(),
            );
            if counts == (clients, sessions) {
                return;
            }
            sleep(Duration::from_millis(150)).await;
        }
        assert_eq!(counts, (clients, sessions));
    }
}

async fn send(c: &mut DuplexStream, msg: Value) {
    write_pty_frame(c, pty_frame::WINDOW, msg.to_string().as_bytes())
        .await
        .expect("control");
}

async fn reply(c: &mut DuplexStream) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let tag = c.read_u8().await.expect("tag");
            let mut buf =
                vec![0; usize::try_from(c.read_u32().await.expect("length")).expect("size")];
            c.read_exact(&mut buf).await.expect("payload");
            match tag {
                pty_frame::WINDOW => return serde_json::from_slice(&buf).expect("metadata"),
                pty_frame::EOF => return Value::Null,
                pty_frame::DATA => (),
                _ => panic!("bad tag"),
            }
        }
    })
    .await
    .expect("reply")
}

async fn choose(c: &mut DuplexStream) -> Value {
    send(c, json!({"type":"window_list"})).await;
    let list = reply(c).await;
    assert_eq!(list["windows"][0]["active"], true);
    assert_eq!(list["windows"][1]["name"], "second");
    list["windows"][1]["id"].clone()
}

async fn switch(c: &mut DuplexStream, id: &Value) {
    send(c, json!({"type":"window_switch","id":id,"confirm":true})).await;
    write_pty_frame(c, pty_frame::DATA, b"stale\r")
        .await
        .expect("queued");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires local disposable Docker workspace image and socket"]
async fn live_views() {
    let f = Fixture::new();
    let backend =
        Arc::new(DockerBackend::connect(Path::new("/var/run/docker.sock")).expect("backend"));
    let observer = f.connect(Arc::clone(&backend)).await;
    let mut a = f.connect(Arc::clone(&backend)).await;
    f.counts(2, 1).await;
    let id = choose(&mut a).await;
    switch(&mut a, &id).await;
    let ack = reply(&mut a).await;
    assert_eq!(ack["type"], "window_switched");
    assert_eq!(ack["id"], id);
    assert_eq!(
        f.tmux(&["display-message", "-p", "-t", "source:", "#{window_name}"]),
        "first"
    );
    send(&mut a, json!({"type":"window_resume","nonce":ack["nonce"]})).await;
    write_pty_frame(&mut a, pty_frame::DATA, b"fresh\r")
        .await
        .expect("new input");
    sleep(Duration::from_millis(500)).await;
    assert_eq!(f.exec(&["cat", "/tmp/second"]), "fresh");
    assert_eq!(f.exec(&["cat", "/tmp/first"]), "");
    eprintln!("isolated selection and queued input OK");
    f.counts(2, 2).await;
    send(&mut a, json!({"type":"window_list"})).await;
    let list = reply(&mut a).await;
    assert_eq!(list["windows"][1]["active"], true);
    switch(&mut a, &list["windows"][0]["id"]).await;
    let back = reply(&mut a).await;
    assert_eq!(back["id"], list["windows"][0]["id"]);
    drop(a);
    f.counts(1, 1).await;
    eprintln!("disconnect cleanup OK");

    aborted_and_changed_views(&f, &backend).await;
    parallel_views(&f, &backend).await;
    for change in ["rename-window", "kill-window"] {
        let mut c = f.connect(Arc::clone(&backend)).await;
        let id = choose(&mut c).await;
        if change == "rename-window" {
            f.tmux(&[change, "-t", "source:1", "different"]);
        } else {
            f.tmux(&[change, "-t", "source:1"]);
        }
        switch(&mut c, &id).await;
        assert_eq!(reply(&mut c).await, Value::Null);
        drop(c);
        f.counts(1, 1).await;
        if change == "rename-window" {
            f.tmux(&[change, "-t", "source:1", "second"]);
        }
        eprintln!("{change} rejected");
    }
    f.tmux(&[
        "new-window",
        "-d",
        "-t",
        "source:1",
        "-n",
        "second",
        "/usr/bin/tee",
        "/tmp/third",
    ]);
    let mut c = f.connect(Arc::clone(&backend)).await;
    let id = choose(&mut c).await;
    switch(&mut c, &id).await;
    let ack = reply(&mut c).await;
    send(&mut c, json!({"type":"window_resume","nonce":ack["nonce"]})).await;
    sleep(Duration::from_millis(400)).await;
    f.tmux(&["new-session", "-d", "-s", "other", "/bin/sleep", "60"]);
    f.tmux(&["kill-session", "-t", "source"]);
    write_pty_frame(&mut c, pty_frame::DATA, b"wrong\r")
        .await
        .expect("input");
    assert_eq!(reply(&mut c).await, Value::Null);
    assert_eq!(f.exec(&["cat", "/tmp/third"]), "");
    eprintln!("source loss rejected");
    drop(observer);
    f.counts(0, 1).await;
    sleep(Duration::from_millis(250)).await;
    assert_eq!(f.exec(&["find", "/run/tmux", "-name", ".view-*"]), "");
}

async fn aborted_and_changed_views(f: &Fixture, backend: &Arc<DockerBackend>) {
    // A second switch before resume invalidates the stream. Both
    // synthetic inputs must stay out of both tee sinks.
    let mut c = f.connect(Arc::clone(backend)).await;
    let id = choose(&mut c).await;
    switch(&mut c, &id).await;
    switch(&mut c, &id).await;
    let _ = reply(&mut c).await;
    drop(c);
    f.counts(1, 1).await;
    let mut c = f.connect(Arc::clone(backend)).await;
    let id = choose(&mut c).await;
    switch(&mut c, &id).await;
    drop(c);
    sleep(Duration::from_millis(600)).await;
    f.counts(1, 1).await;
    assert_eq!(f.exec(&["cat", "/tmp/first"]), "");
    assert_eq!(f.exec(&["cat", "/tmp/second"]), "fresh");
    eprintln!("concurrent switch and aborted switch cleanup OK");
    let mut c = f.connect(Arc::clone(backend)).await;
    let id = choose(&mut c).await;
    switch(&mut c, &id).await;
    let ack = reply(&mut c).await;
    let sessions = f.tmux(&["list-sessions", "-F", "#{session_name}"]);
    let private = sessions
        .lines()
        .find(|s| s.starts_with("_stratum_"))
        .expect("private");
    f.tmux(&[
        "new-window",
        "-t",
        private,
        "-n",
        "different",
        "/usr/bin/tee",
        "/tmp/different",
    ]);
    send(&mut c, json!({"type":"window_resume","nonce":ack["nonce"]})).await;
    write_pty_frame(&mut c, pty_frame::DATA, b"wrong\r")
        .await
        .expect("input");
    assert_eq!(reply(&mut c).await, Value::Null);
    drop(c);
    f.counts(1, 1).await;
    assert_eq!(f.exec(&["cat", "/tmp/different"]), "");
    eprintln!("private view drift rejected");
}

async fn parallel_views(f: &Fixture, backend: &Arc<DockerBackend>) {
    let mut a = f.connect(Arc::clone(backend)).await;
    let mut b = f.connect(Arc::clone(backend)).await;
    let (left, right) = tokio::join!(choose(&mut a), choose(&mut b));
    tokio::join!(switch(&mut a, &left), switch(&mut b, &right));
    let (aa, bb) = tokio::join!(reply(&mut a), reply(&mut b));
    assert_eq!(aa["id"], left);
    assert_eq!(bb["id"], right);
    assert_ne!(aa["nonce"], bb["nonce"]);
    f.counts(3, 3).await;
    write_pty_frame(&mut b, pty_frame::RESIZE, &[0, 100, 0, 30])
        .await
        .expect("resize");
    send(&mut a, json!({"type":"window_resume","nonce":bb["nonce"]})).await;
    write_pty_frame(&mut a, pty_frame::DATA, b"crossed\r")
        .await
        .expect("queued");
    assert_eq!(reply(&mut a).await, Value::Null);
    f.counts(2, 2).await;
    send(&mut b, json!({"type":"window_resume","nonce":bb["nonce"]})).await;
    write_pty_frame(&mut b, pty_frame::DATA, b"isolated\r")
        .await
        .expect("input");
    sleep(Duration::from_millis(500)).await;
    assert_eq!(f.exec(&["cat", "/tmp/second"]), "fresh\nisolated");
    assert_eq!(f.exec(&["cat", "/tmp/first"]), "");
    assert!(f
        .tmux(&["list-clients", "-F", "#{client_width}x#{client_height}"])
        .lines()
        .any(|s| s == "100x30"));
    f.tmux(&["kill-window", "-t", "source:1"]);
    assert_eq!(reply(&mut b).await, Value::Null);
    f.counts(1, 1).await;
    f.tmux(&[
        "new-window",
        "-d",
        "-t",
        "source:1",
        "-n",
        "second",
        "/usr/bin/tee",
        "/tmp/reused",
    ]);
    eprintln!("concurrent clients, foreign resume, resize and target exit OK");
}
