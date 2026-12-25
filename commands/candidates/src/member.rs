//! Private member MCP transport. Never fall back to the shared memory endpoint.
use super::*;
use std::{
    io::{BufRead, BufReader},
    os::unix::net::UnixStream,
};

pub(super) struct Member {
    channel: BufReader<UnixStream>,
    id: u64,
    end: Instant,
}
impl Member {
    pub(super) fn open() -> Result<Self> {
        let path = std::env::var_os("STRATUM_MEMBER_MEMORY_SOCKET")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/run/memory/memory.sock"));
        ensure!(
            path.is_absolute(),
            "expected an absolute member socket path"
        );
        let mut session = Self {
            channel: BufReader::new(
                UnixStream::connect(path).context("private member memory unavailable")?,
            ),
            id: 0,
            end: Instant::now() + Duration::from_secs(20),
        };
        let init=session.request("initialize",json!({"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"stratum-candidates","version":env!("CARGO_PKG_VERSION")}}))?;
        ensure!(
            init["serverInfo"]["name"] == "stratum-memory",
            "expected private Stratum memory"
        );
        session.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
        Ok(session)
    }
    fn remaining(&self) -> Result<Duration> {
        self.end
            .checked_duration_since(Instant::now())
            .context("memory deadline")
    }
    fn send(&mut self, value: Value) -> Result<()> {
        let stream = self.channel.get_ref();
        stream.set_write_timeout(Some(self.remaining()?))?;
        writeln!(&*stream, "{value}")?;
        Ok(())
    }
    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}))?;
        let mut bytes = Vec::new();
        loop {
            self.channel
                .get_ref()
                .set_read_timeout(Some(self.remaining()?))?;
            let buf = self.channel.fill_buf()?;
            ensure!(!buf.is_empty(), "memory connection closed");
            let end = buf.iter().position(|b| *b == b'\n');
            let n = end.map_or(buf.len(), |i| i + 1);
            ensure!(bytes.len() + n <= 8 * 1024 * 1024, "oversize memory reply");
            bytes.extend_from_slice(&buf[..n]);
            self.channel.consume(n);
            if end.is_some() {
                break;
            }
        }
        let mut answer: Value = serde_json::from_slice(&bytes)?;
        ensure!(
            answer["jsonrpc"] == "2.0"
                && answer["id"] == self.id
                && answer.get("error").is_none()
                && answer["result"].is_object(),
            "invalid memory response"
        );
        Ok(answer["result"].take())
    }
    fn call(&mut self, tool: &str, ns: &str, mut args: Value) -> Result<Value> {
        args["namespace"] = json!(ns);
        let mut result = self.request("tools/call", json!({"name":tool,"arguments":args}))?;
        let body = result["structuredContent"].take();
        ensure!(
            result["isError"] != true && body["success"] == true,
            "memory tool refused or failed"
        );
        Ok(body)
    }
    pub(super) fn get(&mut self, ns: &str, key: &str) -> Result<Option<String>> {
        let result = self.call("memory_retrieve", ns, json!({"key":key}))?;
        ensure!(
            result["key"] == key && result["namespace"] == ns && result["truncated"] != true,
            "memory identity mismatch or truncated record"
        );
        if result["found"] == false {
            return Ok(None);
        }
        ensure!(result["found"] == true, "missing retrieval status");
        Ok(Some(
            result["value"]
                .as_str()
                .context("missing value")?
                .to_owned(),
        ))
    }
    pub(super) fn put(&mut self, ns: &str, key: &str, value: &str) -> Result<()> {
        if let Some(previous) = self.get(ns, key)? {
            ensure!(previous == value, "immutable record conflicts");
            return Ok(());
        }
        let result = self.call("memory_store", ns, json!({"key":key,"value":value}))?;
        ensure!(
            result["stored"] == true && result["namespace"] == ns && result["key"] == key,
            "write unconfirmed"
        );
        ensure!(
            self.get(ns, key)?.as_deref() == Some(value),
            "read-back mismatch"
        );
        Ok(())
    }
    pub(super) fn search(&mut self, ns: &str, query: &str) -> Result<Vec<String>> {
        ensure!(
            !query.trim().is_empty() && query.len() <= 512,
            "invalid query"
        );
        let result = self.call("memory_search", ns, json!({"query":query,"limit":50}))?;
        let rows = result["results"]
            .as_array()
            .context("invalid search response")?;
        ensure!(
            rows.len() < 50,
            "too many matches, narrow the query or retrieve by key"
        );
        rows.iter()
            .map(|r| {
                ensure!(r["namespace"] == ns, "search namespace mismatch");
                Ok(r["key"].as_str().context("missing search key")?.to_owned())
            })
            .collect()
    }
}
