//! Opt-in Systemscape `OpenMetrics` counts. Only fixed numeric gauges leave
//! loopback, inside an already due frame. Never forward exporter text.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const INTERVAL: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(crate) struct Activity {
    pub(crate) port: Option<u16>,
    last: Option<(Instant, Option<Value>)>,
}

impl Activity {
    pub(crate) fn enrich(&mut self, line: &str, now: Instant) -> Option<String> {
        let port = self.port?;
        if self
            .last
            .as_ref()
            .is_none_or(|(at, _)| now.duration_since(*at) >= INTERVAL)
        {
            self.last = Some((now, scrape(port)));
        }
        let counts = self.last.as_ref()?.1.as_ref()?;
        let mut frame: Value = serde_json::from_str(line).ok()?;
        frame
            .as_object_mut()?
            .insert("activity".into(), counts.clone());
        Some(frame.to_string())
    }
}

fn scrape(port: u16) -> Option<Value> {
    let timeout = Duration::from_millis(500);
    let mut stream =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), timeout).ok()?;
    stream.set_write_timeout(Some(timeout)).ok()?;
    stream
        .write_all(b"GET /metrics HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .ok()?;
    let started = Instant::now();
    let mut buf = [0; 4096];
    let mut data = Vec::new();
    loop {
        stream
            .set_read_timeout(Some(timeout.checked_sub(started.elapsed())?))
            .ok()?;
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        if data.len() + n > 65536 {
            return None;
        }
        data.extend_from_slice(&buf[..n]);
    }
    let (header, body) = std::str::from_utf8(&data).ok()?.split_once("\r\n\r\n")?;
    if !header.starts_with("HTTP/1.1 200 ") || !body.ends_with("# EOF\n") {
        return None;
    }
    counts(body)
}

fn counts(body: &str) -> Option<Value> {
    let gauge = |label: &str| {
        body.lines()
            .find_map(|line| line.strip_prefix(label)?.parse::<u32>().ok())
    };
    Some(json!({
        "active": gauge("systemscape_activity_sessions{state=\"active\"} ")?,
        "error": gauge("systemscape_activity_sessions{state=\"error\"} ")?,
        "stuck": gauge("systemscape_activity_sessions{state=\"stuck\"} ")?,
        "tools": gauge("systemscape_activity_records{kind=\"tool\"} "),
        "failures": gauge("systemscape_activity_records{kind=\"failure\"} "),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_counts_leave_loopback() {
        let body = r#"systemscape_activity_sessions{state="active"} 3
systemscape_activity_sessions{state="stuck"} 0
systemscape_activity_sessions{state="error"} 1
systemscape_activity_records{kind="tool"} 123
systemscape_activity_records{kind="prompt"} 456
unknown{private="secret"} 45"#;
        assert_eq!(
            counts(body),
            Some(json!({"active":3,"error":1,"stuck":0,"tools":123,"failures":null}))
        );
        assert!(counts(&body.replace(" 3", " -3")).is_none());
    }
}
