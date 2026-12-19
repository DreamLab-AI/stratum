//! One memory server, reached over its Unix socket.
//!
//! The server (`stratum-memory`) speaks newline-delimited JSON-RPC (MCP).
//! A [`Session`] makes one connection, initialises it and calls tools on it,
//! every read and write bounded by one deadline, so a server that never
//! answers costs at most the hook's budget. The approach is
//! `stratum-floor`'s store client, cut down to what recall needs: no
//! read-back, because a recall hint that did not stick is retried on the
//! next prompt, not owed to anyone.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

/// The longest line read from a server. Four search results at their size
/// limit fit many times over.
const LINE_MAX_BYTES: u64 = 4 * 1024 * 1024;

/// One initialised connection to a memory server.
#[derive(Debug)]
pub(crate) struct Session {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_id: u64,
    deadline: Instant,
}

impl Session {
    /// Connects to `socket` and initialises the session. Every read and
    /// write on it ends at `deadline`.
    ///
    /// # Errors
    ///
    /// When the socket cannot be connected to, or the server does not
    /// complete the handshake before the deadline.
    pub(crate) fn open(socket: &Path, deadline: Instant) -> Result<Self> {
        let writer =
            UnixStream::connect(socket).with_context(|| format!("connect {}", socket.display()))?;
        let reader = BufReader::new(writer.try_clone().context("socket")?);
        let mut session = Self {
            reader,
            writer,
            next_id: 1,
            deadline,
        };
        let init = session.request(
            "initialize",
            &json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "stratum-recall", "version": env!("CARGO_PKG_VERSION") }
            }),
        )?;
        if init.get("error").is_some() {
            bail!("initialize refused");
        }
        session.send(&json!({
            "jsonrpc": "2.0", "method": "notifications/initialized", "params": {}
        }))?;
        Ok(session)
    }

    /// Calls one tool and returns its structured body.
    ///
    /// # Errors
    ///
    /// When the server stops answering, answers with a JSON-RPC error, marks
    /// the result `isError`, says `success: false`, or returns no JSON body.
    pub(crate) fn tool(&mut self, name: &str, arguments: &Value) -> Result<Value> {
        let reply = self.request(
            "tools/call",
            &json!({ "name": name, "arguments": arguments }),
        )?;
        if reply.get("error").is_some() {
            bail!("{name} refused");
        }
        let result = reply.get("result").unwrap_or(&Value::Null);
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            bail!("{name} failed");
        }
        let body = structured_body(result);
        if body.is_null() {
            bail!("{name} returned no JSON body");
        }
        if body.get("success").and_then(Value::as_bool) == Some(false) {
            bail!("{name} said success: false");
        }
        Ok(body)
    }

    fn request(&mut self, method: &str, params: &Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        loop {
            let line = self.read_line(method)?;
            let Ok(reply) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            if reply.get("id").and_then(Value::as_u64) == Some(id) {
                return Ok(reply);
            }
        }
    }

    fn send(&mut self, message: &Value) -> Result<()> {
        let remaining = self.remaining("write")?;
        let mut line = message.to_string();
        line.push('\n');
        self.writer
            .set_write_timeout(Some(remaining))
            .and_then(|()| self.writer.write_all(line.as_bytes()))
            .and_then(|()| self.writer.flush())
            .map_err(|err| anyhow!(describe(&err, "write")))
    }

    fn read_line(&mut self, waiting_for: &str) -> Result<String> {
        let remaining = self.remaining(waiting_for)?;
        self.reader
            .get_ref()
            .set_read_timeout(Some(remaining))
            .map_err(|err| anyhow!(describe(&err, waiting_for)))?;
        let mut line = String::new();
        let read = self
            .reader
            .by_ref()
            .take(LINE_MAX_BYTES)
            .read_line(&mut line)
            .map_err(|err| anyhow!(describe(&err, waiting_for)))?;
        if read == 0 {
            bail!("connection closed while waiting for {waiting_for}");
        }
        if !line.ends_with('\n') {
            bail!("the answer to {waiting_for} was cut short");
        }
        Ok(line)
    }

    fn remaining(&self, doing: &str) -> Result<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            bail!("timed out before {doing}");
        }
        Ok(left)
    }
}

/// A tool result's structured body: `structuredContent` when it is an
/// object, otherwise the first text content parsed as JSON.
fn structured_body(result: &Value) -> Value {
    if let Some(body) = result.get("structuredContent").filter(|b| b.is_object()) {
        return body.clone();
    }
    result
        .pointer("/content/0/text")
        .and_then(Value::as_str)
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(Value::is_object)
        .unwrap_or(Value::Null)
}

fn describe(err: &std::io::Error, doing: &str) -> String {
    if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) {
        format!("timed out waiting for {doing}")
    } else {
        format!("{doing}: {err}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_is_read_from_either_place_a_server_puts_it() {
        let structured = json!({"structuredContent": {"count": 0}, "content": []});
        assert_eq!(structured_body(&structured), json!({"count": 0}));
        let text = json!({"content": [{"type": "text", "text": "{\"found\": true}"}]});
        assert_eq!(structured_body(&text), json!({"found": true}));
        let prose = json!({"content": [{"type": "text", "text": "stored"}]});
        assert_eq!(structured_body(&prose), Value::Null, "prose is no body");
    }
}
