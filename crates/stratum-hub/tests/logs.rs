//! H6: the hub's log carries no request or response content. A TRACE-level
//! subscriber captures everything the hub itself logs while it serves
//! requests whose content is a sentinel.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use common::{call, fake_resident, rpc, start, text};
use serde_json::json;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .expect("capture lock")
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_hub_log_holds_no_request_or_response_content() {
    let capture = Capture::default();
    let writer = capture.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .try_init()
        .expect("the only subscriber of this test binary");

    let hub = start("", &fake_resident("fake", "")).await;
    let socket = hub.resident();

    // Request content: a tool argument the child echoes back (response
    // content), a notification method name, and a refused method name.
    let echo = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "echo", "arguments": {"text": "SENTINEL-ARG-91c2"}}
    });
    let answer = rpc(&socket, "fake", &echo).await;
    assert_eq!(text(&answer), "SENTINEL-ARG-91c2", "the child did echo it");
    rpc(
        &socket,
        "fake",
        &json!({"jsonrpc": "2.0", "method": "notifications/SENTINEL-NOTE-91c2"}),
    )
    .await;
    rpc(
        &socket,
        "fake",
        &json!({"jsonrpc": "2.0", "id": 2, "method": "SENTINEL-METHOD-91c2/x"}),
    )
    .await;
    assert_eq!(text(&rpc(&socket, "fake", &call(3, "pong")).await), "pong");
    hub.hub.shutdown().await;

    let log = String::from_utf8_lossy(&capture.0.lock().expect("capture lock")).into_owned();
    assert!(log.contains("child started"), "the capture works: {log}");
    assert!(!log.contains("SENTINEL"), "content reached the log:\n{log}");
}
