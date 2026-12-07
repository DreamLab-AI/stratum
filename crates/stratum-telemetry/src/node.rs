//! The local Stratum node, reached through the `stratum` CLI so that request
//! signing stays in the one client that already does it.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use stratum_node_core::{DidNostr, FederationMessageList};

/// How long one CLI call may take before it is killed.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// The CLI's own response limit is 4 MiB; allow a little over for framing.
const MAX_OUTPUT: u64 = 5 * 1024 * 1024;

/// What the daemon needs from its node.
pub(crate) trait Node {
    /// Queue `content` for `peer` in the node's federation outbox.
    fn send(&mut self, peer: &DidNostr, content: &str) -> Result<()>;
    /// The node's newest federation messages (administrator listing).
    fn messages(&mut self) -> Result<FederationMessageList>;
}

/// The `stratum` CLI signing with the operator key.
pub(crate) struct Cli {
    /// Path of the `stratum` binary.
    pub(crate) bin: PathBuf,
    /// Path of the operator's `nsec` key file.
    pub(crate) key_file: PathBuf,
}

impl Cli {
    fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        let mut child = Command::new(&self.bin)
            .arg("--key-file")
            .arg(&self.key_file)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("start {}", self.bin.display()))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| anyhow!("no stderr"))?;
        let out = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.take(MAX_OUTPUT).read_to_end(&mut buf);
            buf
        });
        let err = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.take(16 * 1024).read_to_end(&mut buf);
            buf
        });
        let status = wait(&mut child, CALL_TIMEOUT)?;
        let out = out.join().unwrap_or_default();
        let err = err.join().unwrap_or_default();
        if !status {
            let why = String::from_utf8_lossy(&err);
            let line = why
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("no message");
            bail!(
                "stratum {}: {}",
                args.join(" ").chars().take(60).collect::<String>(),
                line.trim()
            );
        }
        Ok(out)
    }
}

/// Wait for `child`, killing it after `limit`. Returns whether it succeeded.
fn wait(child: &mut Child, limit: Duration) -> Result<bool> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.success());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("timed out after {}s", limit.as_secs());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl Node for Cli {
    fn send(&mut self, peer: &DidNostr, content: &str) -> Result<()> {
        let peer = peer.to_string();
        self.run(&["federation", "send", &peer, "--message", content, "--yes"])
            .map(drop)
    }

    fn messages(&mut self) -> Result<FederationMessageList> {
        let out = self.run(&["--json", "federation", "messages"])?;
        serde_json::from_slice(&out).context("federation messages: unexpected JSON")
    }
}
