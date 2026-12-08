//! The client for a member's read-only memory grant socket (Step 4e).
//!
//! `stratum-memory --grant-socket` offers `memory_search` and
//! `memory_retrieve` only, within a named namespace and with bounded
//! output. The controller connects to
//! `<memory-grant-dir>/<member hex>/memory-grant.sock`, sends one
//! `tools/call` line and reads one answer line. No `initialize` is needed:
//! the sidecar answers each line on its own.
//!
//! Every read has one deadline that covers waiting for a slot, connecting,
//! writing and reading, and at most [`MAX_MEMORY_READS`] reads run at once
//! on the node. A read that waits for a slot past its deadline fails like
//! a slow sidecar: the asker is told `unavailable`.
//!
//! One grantor holds at most [`MAX_READS_PER_GRANTOR`] of those reads at
//! once, so a grant whose reads are slow cannot keep every slot busy and
//! starve the other grants on the node. A read over that cap fails at
//! once, before it waits for a node slot, and the asker is told
//! `unavailable` as for a read that found no slot.
//!
//! What comes back is checked again here, even though the sidecar already
//! bounds it: a row from a namespace other than the one asked for is
//! dropped (MG24), a search keeps at most the limit asked for, and an
//! answer line longer than [`MAX_SIDECAR_LINE_BYTES`] is an error.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{json, Value};
use stratum_node_core::{DidNostr, MemoryOperation, MemoryResult, MAX_MEMORY_VALUE_BYTES};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixStream;
use tokio::sync::Semaphore;

/// The grant socket's file name inside a member's directory.
pub(crate) const GRANT_SOCKET_NAME: &str = "memory-grant.sock";

/// The longest grant directory a member's socket path fits under: a Unix
/// socket address holds 107 bytes, and the rest of the path is a slash,
/// 64 hexadecimal digits, a slash and `memory-grant.sock`.
pub const MAX_GRANT_DIR_BYTES: usize = 107 - 1 - 64 - 1 - GRANT_SOCKET_NAME.len();

/// Whether member grant sockets under `dir` fit a Unix socket address.
pub(crate) fn grant_dir_fits(dir: &Path) -> bool {
    dir.as_os_str().len() <= MAX_GRANT_DIR_BYTES
}

/// The deadline of one read, slot wait included: 10 seconds.
pub const MEMORY_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// The most reads in flight on the node at once.
pub const MAX_MEMORY_READS: usize = 4;

/// The most reads in flight at once for one grantor, inside
/// [`MAX_MEMORY_READS`]: half the node's slots, so a slow grant always
/// leaves room for another.
pub const MAX_READS_PER_GRANTOR: usize = 2;

/// The longest answer line read from the sidecar: 64 KiB, far above what
/// ten 300-character snippets or one 3,000-byte value take.
pub(crate) const MAX_SIDECAR_LINE_BYTES: usize = 64 * 1024;

/// What a read returned: the results, already bounded, and whether the
/// sidecar cut a value.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SidecarRead {
    pub(crate) results: Vec<MemoryResult>,
    pub(crate) truncated: bool,
}

/// Why a read failed. Each one answers the asker `unavailable`; the kind
/// is for the log only.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SidecarError {
    /// The deadline passed, waiting for a slot or for the sidecar.
    #[error("the memory sidecar did not answer within the deadline")]
    Timeout,
    /// The socket is missing or the connection failed.
    #[error("memory sidecar connection failed: {0}")]
    Io(#[from] std::io::Error),
    /// The answer was not what the grant socket sends.
    #[error("memory sidecar answer is malformed: {0}")]
    Protocol(&'static str),
    /// The tool reported a failure.
    #[error("memory sidecar refused or failed the call")]
    Tool,
    /// The grantor already holds [`MAX_READS_PER_GRANTOR`] reads.
    #[error("the grantor already holds the most reads allowed at once")]
    Busy,
}

/// The reads each grantor holds, at most [`MAX_READS_PER_GRANTOR`]. A
/// grantor holding none has no entry, so the map holds only grantors with
/// a read waiting or running, never one per grantor ever seen.
#[derive(Debug, Default)]
struct GrantorSlots {
    held: Mutex<HashMap<DidNostr, usize>>,
}

/// One grantor slot, given back when dropped.
#[derive(Debug)]
struct GrantorSlot {
    slots: Arc<GrantorSlots>,
    grantor: DidNostr,
}

impl GrantorSlots {
    /// Takes a slot for `grantor`, or `None` when it holds the most.
    fn take(self: &Arc<Self>, grantor: DidNostr) -> Option<GrantorSlot> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let count = held.entry(grantor).or_default();
        if *count >= MAX_READS_PER_GRANTOR {
            return None;
        }
        *count += 1;
        Some(GrantorSlot {
            slots: Arc::clone(self),
            grantor,
        })
    }
}

impl Drop for GrantorSlot {
    fn drop(&mut self) {
        let mut held = self
            .slots
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = held.get_mut(&self.grantor) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                held.remove(&self.grantor);
            }
        }
    }
}

/// The grant sockets of every member under one directory, with the node's
/// read slots and the read deadline.
#[derive(Debug, Clone)]
pub(crate) struct GrantSidecar {
    dir: PathBuf,
    deadline: Duration,
    slots: Arc<Semaphore>,
    grantor_slots: Arc<GrantorSlots>,
}

impl GrantSidecar {
    /// The sockets under `dir`, each read bounded by `deadline`.
    pub(crate) fn new(dir: PathBuf, deadline: Duration) -> Self {
        Self {
            dir,
            deadline,
            slots: Arc::new(Semaphore::new(MAX_MEMORY_READS)),
            grantor_slots: Arc::default(),
        }
    }

    /// How many grantors hold a read slot now.
    #[cfg(test)]
    fn grantors_reading(&self) -> usize {
        self.grantor_slots
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// The directory the sockets are under.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// The grant socket of `member`.
    pub(crate) fn socket(&self, member: DidNostr) -> PathBuf {
        self.dir.join(member.to_hex()).join(GRANT_SOCKET_NAME)
    }

    /// Reads `namespace` of `member`'s memory through the grant socket.
    ///
    /// # Errors
    ///
    /// [`SidecarError::Busy`] at once when `member` already holds
    /// [`MAX_READS_PER_GRANTOR`] reads; [`SidecarError::Timeout`] when the
    /// deadline passes, waiting for a node slot included; the other
    /// variants for a missing socket, a failed connection, a malformed
    /// answer or a failed tool call.
    pub(crate) async fn read(
        &self,
        member: DidNostr,
        namespace: &str,
        op: MemoryOperation<'_>,
    ) -> Result<SidecarRead, SidecarError> {
        // The grantor's slot first, so a read over its cap never waits in
        // the node's queue ahead of another grantor's.
        let _grantor_slot = self.grantor_slots.take(member).ok_or(SidecarError::Busy)?;
        let socket = self.socket(member);
        let call = async {
            let _slot = self
                .slots
                .acquire()
                .await
                .map_err(|_| SidecarError::Protocol("read slots closed"))?;
            let request = request_line(namespace, op).ok_or(SidecarError::Protocol(
                "operation the grant socket has no tool for",
            ))?;
            let line = exchange(&socket, &request).await?;
            parse_answer(&line, namespace, op)
        };
        tokio::time::timeout(self.deadline, call)
            .await
            .map_err(|_| SidecarError::Timeout)?
    }
}

/// Connects, writes one line and reads one line of at most
/// [`MAX_SIDECAR_LINE_BYTES`].
async fn exchange(socket: &Path, request: &str) -> Result<Vec<u8>, SidecarError> {
    let stream = UnixStream::connect(socket).await?;
    let (read_half, mut write_half) = stream.into_split();
    write_half.write_all(request.as_bytes()).await?;
    write_half.write_all(b"\n").await?;
    write_half.flush().await?;
    let limit = u64::try_from(MAX_SIDECAR_LINE_BYTES + 1).unwrap_or(u64::MAX);
    let mut reader = BufReader::new(read_half.take(limit));
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line).await?;
    if line.len() > MAX_SIDECAR_LINE_BYTES {
        return Err(SidecarError::Protocol("answer line too long"));
    }
    if line.last() != Some(&b'\n') {
        return Err(SidecarError::Protocol("answer line not terminated"));
    }
    Ok(line)
}

/// The `tools/call` line for one operation: the tool name and the
/// admitted arguments, nothing else. `None` for an operation the grant
/// socket has no tool for.
pub(crate) fn request_line(namespace: &str, op: MemoryOperation<'_>) -> Option<String> {
    let (name, arguments) = match op {
        MemoryOperation::Search { query, limit } => (
            "memory_search",
            json!({ "query": query, "namespace": namespace, "limit": limit }),
        ),
        MemoryOperation::Retrieve { key } => (
            "memory_retrieve",
            json!({ "key": key, "namespace": namespace }),
        ),
        _ => return None,
    };
    Some(
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments },
        })
        .to_string(),
    )
}

/// The structured body of a `tools/call` answer, or the error that stops
/// it.
fn structured(line: &[u8]) -> Result<Value, SidecarError> {
    let answer: Value =
        serde_json::from_slice(line).map_err(|_| SidecarError::Protocol("not JSON"))?;
    let result = answer
        .get("result")
        .ok_or(SidecarError::Protocol("no result"))?;
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        return Err(SidecarError::Tool);
    }
    let body = result
        .get("structuredContent")
        .ok_or(SidecarError::Protocol("no structured content"))?;
    if body.get("success").and_then(Value::as_bool) != Some(true) {
        return Err(SidecarError::Tool);
    }
    Ok(body.clone())
}

/// A string member of `value`, or `None`.
fn text<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value.get(name).and_then(Value::as_str)
}

/// Turns the sidecar's answer into results for `namespace`.
pub(crate) fn parse_answer(
    line: &[u8],
    namespace: &str,
    op: MemoryOperation<'_>,
) -> Result<SidecarRead, SidecarError> {
    let body = structured(line)?;
    match op {
        MemoryOperation::Search { limit, .. } => {
            let rows = body
                .get("results")
                .and_then(Value::as_array)
                .ok_or(SidecarError::Protocol("search without results"))?;
            let results = rows
                .iter()
                .filter(|row| text(row, "namespace") == Some(namespace))
                .filter_map(|row| {
                    Some(MemoryResult {
                        namespace: namespace.to_owned(),
                        key: text(row, "key")?.to_owned(),
                        score: row.get("score").and_then(Value::as_f64),
                        snippet: Some(text(row, "snippet").unwrap_or_default().to_owned()),
                        value: None,
                        value_bytes: None,
                    })
                })
                .take(usize::try_from(limit).unwrap_or(usize::MAX))
                .collect();
            Ok(SidecarRead {
                results,
                truncated: false,
            })
        }
        MemoryOperation::Retrieve { key } => {
            let found = body.get("found").and_then(Value::as_bool) == Some(true)
                && text(&body, "namespace") == Some(namespace)
                && text(&body, "key") == Some(key);
            let value = text(&body, "value").filter(|_| found);
            let Some(value) = value else {
                return Ok(SidecarRead {
                    results: Vec::new(),
                    truncated: false,
                });
            };
            if value.len() > MAX_MEMORY_VALUE_BYTES {
                return Err(SidecarError::Protocol("value over the grant bound"));
            }
            let truncated = body.get("truncated").and_then(Value::as_bool) == Some(true);
            let value_bytes = body.get("value_bytes").and_then(Value::as_u64);
            Ok(SidecarRead {
                results: vec![MemoryResult {
                    namespace: namespace.to_owned(),
                    key: key.to_owned(),
                    score: None,
                    snippet: None,
                    value: Some(value.to_owned()),
                    value_bytes: if truncated { value_bytes } else { None },
                }],
                truncated,
            })
        }
        _ => Err(SidecarError::Protocol(
            "operation the grant socket has no tool for",
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::{json, Value};
    use stratum_node_core::{MemoryOperation, NostrSecretKey};
    use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
    use tokio::net::UnixListener;

    use super::{
        parse_answer, request_line, GrantSidecar, SidecarError, GRANT_SOCKET_NAME,
        MAX_MEMORY_READS, MAX_READS_PER_GRANTOR, MAX_SIDECAR_LINE_BYTES,
    };

    const SEARCH: MemoryOperation<'static> = MemoryOperation::Search {
        query: "release plan",
        limit: 5,
    };
    const RETRIEVE: MemoryOperation<'static> = MemoryOperation::Retrieve { key: "plan" };

    /// A `tools/call` answer line carrying `body` as the sidecar's
    /// `tool_result` does: `isError` unless the body is a success.
    fn answer(body: &Value) -> Vec<u8> {
        let is_error = body["success"] != json!(true);
        let mut line = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "content": [{"type": "text", "text": body.to_string()}],
                "structuredContent": body,
                "isError": is_error,
            }
        })
        .to_string()
        .into_bytes();
        line.push(b'\n');
        line
    }

    #[test]
    fn a_grant_directory_fits_only_when_the_socket_path_does() {
        use super::{grant_dir_fits, MAX_GRANT_DIR_BYTES};
        assert_eq!(MAX_GRANT_DIR_BYTES, 24);
        let fits = std::path::PathBuf::from(format!("/{}", "d".repeat(23)));
        let long = std::path::PathBuf::from(format!("/{}", "d".repeat(24)));
        assert!(grant_dir_fits(&fits));
        assert!(!grant_dir_fits(&long));
        let socket = fits.join("ab".repeat(32)).join(super::GRANT_SOCKET_NAME);
        assert_eq!(socket.as_os_str().len(), 107, "at the limit");
    }

    #[test]
    fn the_request_carries_the_tool_and_the_admitted_arguments_only() {
        let search: Value =
            serde_json::from_str(&request_line("notes", SEARCH).expect("a tool")).expect("json");
        assert_eq!(search["method"], "tools/call");
        assert_eq!(search["params"]["name"], "memory_search");
        assert_eq!(
            search["params"]["arguments"],
            json!({"query": "release plan", "namespace": "notes", "limit": 5})
        );
        let retrieve: Value =
            serde_json::from_str(&request_line("notes", RETRIEVE).expect("a tool")).expect("json");
        assert_eq!(retrieve["params"]["name"], "memory_retrieve");
        assert_eq!(
            retrieve["params"]["arguments"],
            json!({"key": "plan", "namespace": "notes"})
        );
    }

    /// MG24: a row from another namespace is dropped even if the sidecar
    /// sent it, and a search keeps at most the limit asked for.
    #[test]
    fn mg24_a_row_from_another_namespace_is_dropped_and_the_limit_holds() {
        let rows: Vec<Value> = (0..8)
            .map(|i| json!({"namespace": "notes", "key": format!("k{i}"), "score": 0.5, "snippet": "s"}))
            .chain([json!({"namespace": "private", "key": "secret", "snippet": "x"})])
            .collect();
        let line = answer(&json!({"success": true, "count": 9, "results": rows}));
        let read = parse_answer(&line, "notes", SEARCH).expect("parses");
        assert_eq!(read.results.len(), 5, "the limit asked for");
        assert!(read.results.iter().all(|r| r.namespace == "notes"));
        assert!(read.results.iter().all(|r| r.key != "secret"));
        assert!(read.results.iter().all(|r| r.value.is_none()));
        assert!(!read.truncated);

        let only_other = answer(
            &json!({"success": true, "results": [{"namespace": "private", "key": "secret", "snippet": "x"}]}),
        );
        let read = parse_answer(&only_other, "notes", SEARCH).expect("parses");
        assert_eq!(read.results.len(), 0, "positive control: nothing leaks");
    }

    #[test]
    fn a_retrieve_carries_the_value_and_its_stored_length_when_cut() {
        let cut = answer(
            &json!({"success": true, "found": true, "namespace": "notes", "key": "plan",
                    "value": "abc", "truncated": true, "value_bytes": 5120}),
        );
        let read = parse_answer(&cut, "notes", RETRIEVE).expect("parses");
        assert!(read.truncated);
        assert_eq!(read.results.len(), 1);
        assert_eq!(read.results[0].value.as_deref(), Some("abc"));
        assert_eq!(read.results[0].value_bytes, Some(5120));

        let whole = answer(
            &json!({"success": true, "found": true, "namespace": "notes", "key": "plan",
                    "value": "abc", "truncated": false, "value_bytes": 3}),
        );
        let read = parse_answer(&whole, "notes", RETRIEVE).expect("parses");
        assert!(!read.truncated);
        assert_eq!(read.results[0].value_bytes, None, "only when cut");

        for miss in [
            json!({"success": true, "found": false, "namespace": "notes", "key": "plan"}),
            json!({"success": true, "found": true, "namespace": "other", "key": "plan", "value": "x"}),
            json!({"success": true, "found": true, "namespace": "notes", "key": "other", "value": "x"}),
        ] {
            let read = parse_answer(&answer(&miss), "notes", RETRIEVE).expect("parses");
            assert_eq!(read.results.len(), 0, "{miss} is a miss");
        }
    }

    #[test]
    fn a_failed_or_malformed_answer_is_an_error() {
        let refused = answer(&json!({"success": false, "error": "no"}));
        assert!(matches!(
            parse_answer(&refused, "notes", SEARCH),
            Err(SidecarError::Tool)
        ));
        let unsuccessful = answer(&json!({"success": false}));
        assert!(matches!(
            parse_answer(&unsuccessful, "notes", SEARCH),
            Err(SidecarError::Tool)
        ));
        assert!(matches!(
            parse_answer(b"not json\n", "notes", SEARCH),
            Err(SidecarError::Protocol(_))
        ));
        let oversized = answer(
            &json!({"success": true, "found": true, "namespace": "notes", "key": "plan",
                    "value": "x".repeat(3001)}),
        );
        assert!(matches!(
            parse_answer(&oversized, "notes", RETRIEVE),
            Err(SidecarError::Protocol(_))
        ));
    }

    /// How a stand-in grant socket answers.
    #[derive(Clone, Copy)]
    enum Behaviour {
        /// One search row.
        Answer,
        /// Never answers.
        Hang,
        /// An answer line longer than the bound.
        Flood,
    }

    /// Serves `behaviour` on `member`'s grant socket under `dir`, counting
    /// the connections in flight at once in `peak`.
    fn stand_in(
        dir: &std::path::Path,
        member: stratum_node_core::DidNostr,
        behaviour: Behaviour,
        peak: std::sync::Arc<(AtomicUsize, AtomicUsize)>,
    ) {
        let member_dir = dir.join(member.to_hex());
        std::fs::create_dir_all(&member_dir).expect("member directory");
        let listener = UnixListener::bind(member_dir.join(GRANT_SOCKET_NAME)).expect("bind");
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let peak = std::sync::Arc::clone(&peak);
                tokio::spawn(async move {
                    let now = peak.0.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.1.fetch_max(now, Ordering::SeqCst);
                    let (read, mut write) = stream.into_split();
                    let mut reader = BufReader::new(read);
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line).await;
                    match behaviour {
                        Behaviour::Answer => {
                            let body = json!({"success": true, "results": [
                                {"namespace": "notes", "key": "plan", "score": 0.7, "snippet": "s"}
                            ]});
                            let _ = write.write_all(&answer(&body)).await;
                        }
                        Behaviour::Hang => {
                            // Never answers; the connection ends when the
                            // caller gives up and closes it.
                            let mut rest = Vec::new();
                            let _ = reader.read_to_end(&mut rest).await;
                        }
                        Behaviour::Flood => {
                            let _ = write
                                .write_all(&vec![b'x'; MAX_SIDECAR_LINE_BYTES + 10])
                                .await;
                        }
                    }
                    peak.0.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
    }

    /// A directory under `/tmp`, so socket paths fit whatever `TMPDIR` is.
    fn short_dir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("mg")
            .tempdir_in("/tmp")
            .expect("temporary directory")
    }

    fn member() -> stratum_node_core::DidNostr {
        NostrSecretKey::from_hex(&"11".repeat(32))
            .expect("key")
            .public()
    }

    #[tokio::test]
    async fn a_read_through_the_socket_returns_the_rows() {
        let dir = short_dir();
        let peak = std::sync::Arc::default();
        stand_in(dir.path(), member(), Behaviour::Answer, peak);
        let sidecar =
            GrantSidecar::new(dir.path().to_path_buf(), std::time::Duration::from_secs(5));
        let read = sidecar.read(member(), "notes", SEARCH).await.expect("read");
        assert_eq!(read.results.len(), 1);
        assert_eq!(read.results[0].key, "plan");
        assert_eq!(read.results[0].snippet.as_deref(), Some("s"));
    }

    /// MG21: an absent socket fails the read.
    #[tokio::test]
    async fn mg21_an_absent_socket_fails_the_read() {
        let dir = short_dir();
        let sidecar =
            GrantSidecar::new(dir.path().to_path_buf(), std::time::Duration::from_secs(5));
        assert!(matches!(
            sidecar.read(member(), "notes", SEARCH).await,
            Err(SidecarError::Io(_))
        ));
    }

    #[tokio::test]
    async fn an_answer_line_over_the_bound_fails_the_read() {
        let dir = short_dir();
        stand_in(
            dir.path(),
            member(),
            Behaviour::Flood,
            std::sync::Arc::default(),
        );
        let sidecar =
            GrantSidecar::new(dir.path().to_path_buf(), std::time::Duration::from_secs(5));
        assert!(matches!(
            sidecar.read(member(), "notes", SEARCH).await,
            Err(SidecarError::Protocol(_))
        ));
    }

    fn member_n(n: u8) -> stratum_node_core::DidNostr {
        NostrSecretKey::from_hex(&format!("{n:02x}").repeat(32))
            .expect("key")
            .public()
    }

    /// MG21: no more than four reads are in flight on the node at once:
    /// with two reads for each of three grantors against sockets that
    /// never answer, four connect and two wait for a slot; every one fails
    /// once the deadline passes.
    #[tokio::test]
    async fn mg21_a_slow_sidecar_times_out_and_at_most_four_reads_run() {
        let dir = short_dir();
        let peak = std::sync::Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
        let grantors = [member_n(0x11), member_n(0x12), member_n(0x13)];
        for grantor in grantors {
            stand_in(
                dir.path(),
                grantor,
                Behaviour::Hang,
                std::sync::Arc::clone(&peak),
            );
        }
        let sidecar =
            GrantSidecar::new(dir.path().to_path_buf(), std::time::Duration::from_secs(2));
        let reads: Vec<_> = grantors
            .iter()
            .flat_map(|&grantor| [grantor; MAX_READS_PER_GRANTOR])
            .map(|grantor| {
                let sidecar = sidecar.clone();
                tokio::spawn(async move { sidecar.read(grantor, "notes", SEARCH).await })
            })
            .collect();
        assert_eq!(reads.len(), MAX_MEMORY_READS + 2);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            peak.0.load(Ordering::SeqCst),
            MAX_MEMORY_READS,
            "four reads in flight while two wait"
        );
        for read in reads {
            let outcome = read.await.expect("task");
            assert!(matches!(outcome, Err(SidecarError::Timeout)), "{outcome:?}");
        }
    }

    /// MG21: one grantor holds at most two reads at once, so a slow grant
    /// cannot take every slot on the node. A third read for that grantor
    /// fails at once, as a read that found no slot does, while another
    /// grantor's read is still served; once a held read ends, the grantor
    /// reads again.
    #[tokio::test]
    async fn mg21_one_grantor_holds_at_most_two_reads() {
        let dir = short_dir();
        let slow = member_n(0x21);
        let other = member_n(0x22);
        let peak = std::sync::Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
        stand_in(
            dir.path(),
            slow,
            Behaviour::Hang,
            std::sync::Arc::clone(&peak),
        );
        stand_in(
            dir.path(),
            other,
            Behaviour::Answer,
            std::sync::Arc::default(),
        );
        let sidecar =
            GrantSidecar::new(dir.path().to_path_buf(), std::time::Duration::from_secs(2));
        let held: Vec<_> = (0..MAX_READS_PER_GRANTOR)
            .map(|_| {
                let sidecar = sidecar.clone();
                tokio::spawn(async move { sidecar.read(slow, "notes", SEARCH).await })
            })
            .collect();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(peak.0.load(Ordering::SeqCst), MAX_READS_PER_GRANTOR);

        let started = std::time::Instant::now();
        let third = sidecar.read(slow, "notes", SEARCH).await;
        assert!(matches!(third, Err(SidecarError::Busy)), "{third:?}");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "refused without waiting"
        );
        assert_eq!(peak.0.load(Ordering::SeqCst), MAX_READS_PER_GRANTOR);

        let served = sidecar.read(other, "notes", SEARCH).await;
        assert_eq!(served.expect("another grantor is served").results.len(), 1);

        for read in held {
            let outcome = read.await.expect("task");
            assert!(matches!(outcome, Err(SidecarError::Timeout)), "{outcome:?}");
        }
        assert_eq!(sidecar.grantors_reading(), 0, "nothing left held");
        let again = sidecar.read(slow, "notes", SEARCH).await;
        assert!(
            matches!(again, Err(SidecarError::Timeout)),
            "a slot again once the held reads ended: {again:?}"
        );
    }
}
