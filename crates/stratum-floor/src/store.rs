//! The member's memory store, reached over its Unix socket.
//!
//! The server (`stratum-memory`) speaks newline-delimited JSON-RPC (MCP).
//! This client makes one connection, initialises it and calls tools on it,
//! all against one deadline, so a server that never answers costs a bounded
//! wait and nothing more.
//!
//! A store is believed only on positive evidence: `memory_store` must answer
//! `success: true`, and `memory_retrieve` must then return the value that
//! was sent. Everything else is a failure with a reason.

use std::fmt;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Instant;

use serde_json::{json, Value};

use crate::record::{Record, NAMESPACE};

/// The longest line read from the server. A listing of a hundred records at
/// their size limit fits; a server that sends more is not answered further.
const LINE_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// The most characters of a server's own error text that are repeated in a
/// failure's reason.
const REASON_MAX_CHARS: usize = 300;

/// Why a call to the store did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The store could not be reached or stopped answering: the socket is
    /// missing, the connection closed, or the deadline passed. Later calls
    /// on the same connection would fail the same way.
    Unreachable(String),
    /// The store answered and did not take this record: a refusal,
    /// `success: false`, an answer without `success`, or a read-back that
    /// differs. Another record may still succeed.
    NotTaken(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(why) => write!(f, "the memory store did not answer: {why}"),
            Self::NotTaken(why) => write!(f, "the memory store did not take it: {why}"),
        }
    }
}

/// One initialised connection to the memory server.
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
    /// [`Failure::Unreachable`] when the socket cannot be connected to or
    /// the server does not complete the handshake in time.
    pub(crate) fn open(socket: &Path, deadline: Instant) -> Result<Self, Failure> {
        let writer = UnixStream::connect(socket)
            .map_err(|err| Failure::Unreachable(format!("connect {}: {err}", socket.display())))?;
        let reader = writer
            .try_clone()
            .map(BufReader::new)
            .map_err(|err| Failure::Unreachable(format!("socket: {err}")))?;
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
                "clientInfo": { "name": "stratum-floor", "version": env!("CARGO_PKG_VERSION") }
            }),
        )?;
        if let Some(error) = init.get("error") {
            return Err(Failure::Unreachable(format!(
                "initialize refused: {}",
                brief(error)
            )));
        }
        session.send(&json!({
            "jsonrpc": "2.0", "method": "notifications/initialized", "params": {}
        }))?;
        Ok(session)
    }

    /// Stores `record` and reads it back.
    ///
    /// # Errors
    ///
    /// [`Failure::NotTaken`] unless the server answered `success: true` and
    /// then returned the same value; [`Failure::Unreachable`] when it
    /// stopped answering.
    pub(crate) fn store(&mut self, record: &Record) -> Result<(), Failure> {
        let value = record.store_value();
        self.tool(
            "memory_store",
            &json!({ "namespace": NAMESPACE, "key": record.key, "value": value }),
        )?;
        let back = self.tool(
            "memory_retrieve",
            &json!({ "namespace": NAMESPACE, "key": record.key }),
        )?;
        if back.get("found").and_then(Value::as_bool) != Some(true) {
            return Err(Failure::NotTaken(
                "the store said success, and the key is not there when read back".to_owned(),
            ));
        }
        if back.get("value").and_then(Value::as_str) != Some(value.as_str()) {
            return Err(Failure::NotTaken(
                "the value read back differs from the value sent".to_owned(),
            ));
        }
        Ok(())
    }

    /// The stored floor records, newest first, as `(key, value)`; at most
    /// `limit`, which the server caps at 100.
    ///
    /// # Errors
    ///
    /// As [`Session::store`], for the listing call.
    pub(crate) fn list(&mut self, limit: u32) -> Result<Vec<(String, String)>, Failure> {
        let body = self.tool(
            "memory_list",
            &json!({ "namespace": NAMESPACE, "limit": limit }),
        )?;
        let text = |row: &Value, field: &str| {
            row.get(field)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Ok(body
            .get("entries")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .map(|row| (text(row, "key"), text(row, "value")))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Calls one tool and returns its structured body, which must say
    /// `success: true`.
    fn tool(&mut self, name: &str, arguments: &Value) -> Result<Value, Failure> {
        let reply = self.request(
            "tools/call",
            &json!({ "name": name, "arguments": arguments }),
        )?;
        if let Some(error) = reply.get("error") {
            return Err(Failure::NotTaken(format!("{name}: {}", brief(error))));
        }
        let result = reply.get("result").unwrap_or(&Value::Null);
        let body = structured_body(result);
        let success = body.get("success").and_then(Value::as_bool);
        let is_error = result.get("isError").and_then(Value::as_bool) == Some(true);
        match success {
            Some(true) if !is_error => Ok(body),
            Some(true | false) => Err(Failure::NotTaken(format!(
                "{name} failed: {}",
                body.get("error").map_or_else(
                    || "no reason given".to_owned(),
                    |e| e.as_str().map_or_else(|| brief(e), shorten)
                )
            ))),
            None => Err(Failure::NotTaken(format!(
                "{name} answered without `success`, which is not a confirmation"
            ))),
        }
    }

    /// Sends one request and returns the reply that carries its id.
    fn request(&mut self, method: &str, params: &Value) -> Result<Value, Failure> {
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

    fn send(&mut self, message: &Value) -> Result<(), Failure> {
        let remaining = self.remaining("write")?;
        let mut line = message.to_string();
        line.push('\n');
        self.writer
            .set_write_timeout(Some(remaining))
            .and_then(|()| self.writer.write_all(line.as_bytes()))
            .and_then(|()| self.writer.flush())
            .map_err(|err| Failure::Unreachable(describe(&err, "write")))
    }

    fn read_line(&mut self, waiting_for: &str) -> Result<String, Failure> {
        let remaining = self.remaining(waiting_for)?;
        self.reader
            .get_ref()
            .set_read_timeout(Some(remaining))
            .map_err(|err| Failure::Unreachable(describe(&err, waiting_for)))?;
        let mut line = String::new();
        let read = self
            .reader
            .by_ref()
            .take(LINE_MAX_BYTES)
            .read_line(&mut line)
            .map_err(|err| Failure::Unreachable(describe(&err, waiting_for)))?;
        if read == 0 {
            return Err(Failure::Unreachable(format!(
                "connection closed while waiting for {waiting_for}"
            )));
        }
        if !line.ends_with('\n') {
            return Err(Failure::Unreachable(format!(
                "the answer to {waiting_for} was cut short or over {LINE_MAX_BYTES} bytes"
            )));
        }
        Ok(line)
    }

    fn remaining(&self, doing: &str) -> Result<std::time::Duration, Failure> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Failure::Unreachable(format!("timed out before {doing}")));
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

/// A JSON-RPC error object, or any other value, as a short reason.
fn brief(value: &Value) -> String {
    value
        .get("message")
        .and_then(Value::as_str)
        .map_or_else(|| shorten(&value.to_string()), shorten)
}

fn shorten(text: &str) -> String {
    let mut short: String = text.chars().take(REASON_MAX_CHARS).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    short.replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_is_read_from_either_place_a_server_puts_it() {
        let structured = json!({"structuredContent": {"success": true}, "content": []});
        assert_eq!(structured_body(&structured), json!({"success": true}));
        let text = json!({"content": [{"type": "text", "text": "{\"success\": false}"}]});
        assert_eq!(structured_body(&text), json!({"success": false}));
        let plain = json!({"content": [{"type": "text", "text": "stored"}]});
        assert_eq!(structured_body(&plain), Value::Null, "prose is no body");
        assert_eq!(structured_body(&json!({})), Value::Null);
    }

    #[test]
    fn a_reason_is_one_short_line() {
        let long = "x\n".repeat(400);
        let short = shorten(&long);
        assert!(short.chars().count() <= REASON_MAX_CHARS + 1, "bounded");
        assert!(!short.contains('\n'), "one line");
        assert_eq!(brief(&json!({"code": -1, "message": "no"})), "no");
    }
}
