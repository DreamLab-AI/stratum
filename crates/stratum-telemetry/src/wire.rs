//! The telemetry messages, carried as federation rumor content.
//!
//! Three kinds, each `<PREFIX><sender name>:<JSON>` and at most
//! [`MAX_FEDERATION_CONTENT_BYTES`] long as the content sits in the rumor,
//! escaped ([`federation_content_encoded_len`]), the measure the
//! administrator route and the signer hold it to:
//!
//! - `STRATUM_TELEMETRY:` a live `systemscape --probe` frame (`{"v":1,...}`),
//!   unchanged from the timer script, so an older peer still reads it;
//! - `STRATUM_TELEMETRY_WANT:` `{"v":1,"since":T}`: someone on the sender is
//!   watching, so send frames, plus every recorded slot that opened after `T`;
//! - `STRATUM_TELEMETRY_HISTORY:` `{"v":1,"rows":[...]}`: recorded 150 s slots
//!   in `systemscape --record` row format, merged by slot time on arrival.
//!
//! The sender name is informational: the receiver names files after the peer
//! it configured for the verified sender DID, never after the content.

use serde_json::{json, Value};
use stratum_node_core::{
    federation_content_encoded_len, federation_content_fits, MAX_FEDERATION_CONTENT_BYTES,
};

/// Prefix of a live frame.
pub(crate) const FRAME: &str = "STRATUM_TELEMETRY:";
/// Prefix of a request for frames and missing history.
pub(crate) const WANT: &str = "STRATUM_TELEMETRY_WANT:";
/// Prefix of a batch of recorded slots.
pub(crate) const HISTORY: &str = "STRATUM_TELEMETRY_HISTORY:";

/// Protocol version inside every JSON body.
const VERSION: u64 = 1;

/// One decoded telemetry message.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Message {
    /// A live probe frame, as the JSON line the probe printed.
    Frame(String),
    /// Send frames; and send recorded slots opened after `since`.
    Want {
        /// Unix second of the newest slot the requester already holds.
        since: i64,
        /// Include aggregate activity in the next due frame only.
        activity: bool,
    },
    /// Recorded slots, each a [`valid_row`].
    History(Vec<Value>),
}

/// Decode a rumor's content; anything else (a person's message, a newer
/// version, a malformed body) is `None`.
pub(crate) fn parse(content: &str) -> Option<Message> {
    let (prefix, rest) = [WANT, HISTORY, FRAME]
        .iter()
        .find_map(|p| content.strip_prefix(p).map(|rest| (*p, rest)))?;
    let (_name, body) = rest.split_once(':')?;
    let value: Value = serde_json::from_str(body).ok()?;
    if value.get("v").and_then(Value::as_u64) != Some(VERSION) {
        return None;
    }
    match prefix {
        FRAME => value
            .is_object()
            .then(|| Message::Frame(body.trim().to_owned())),
        WANT => value
            .get("since")
            .and_then(Value::as_i64)
            .map(|since| Message::Want {
                since,
                activity: value.get("activity").and_then(Value::as_bool) == Some(true),
            }),
        _ => {
            let rows = value.get("rows")?.as_array()?;
            Some(Message::History(
                rows.iter().filter(|r| valid_row(r)).cloned().collect(),
            ))
        }
    }
}

/// A recorded slot: a JSON object with `"v":1`, an integer slot start `t`
/// and a positive length `secs`. Other fields are passed through untouched.
pub(crate) fn valid_row(row: &Value) -> bool {
    row.get("v").and_then(Value::as_u64) == Some(VERSION)
        && row.get("t").and_then(Value::as_i64).is_some()
        && row
            .get("secs")
            .and_then(Value::as_i64)
            .is_some_and(|s| s > 0)
}

/// Slot start of a [`valid_row`].
pub(crate) fn row_time(row: &Value) -> Option<i64> {
    row.get("t").and_then(Value::as_i64)
}

/// Whether a probe line is a frame worth sending: a version-1 JSON object.
pub(crate) fn valid_frame(line: &str) -> bool {
    serde_json::from_str::<Value>(line.trim())
        .is_ok_and(|v| v.is_object() && v.get("v").and_then(Value::as_u64) == Some(VERSION))
}

/// A live frame message, or `None` when it would not fit in one rumor.
pub(crate) fn frame(name: &str, line: &str) -> Option<String> {
    let content = format!("{FRAME}{name}:{}", line.trim());
    federation_content_fits(&content).then_some(content)
}

/// A want message.
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "encodes the optional activity bit on a want"
)]
pub(crate) fn want(name: &str, since: i64, activity: bool) -> String {
    let mut body = json!({"v": VERSION, "since": since});
    if activity {
        body["activity"] = json!(true);
    }
    format!("{WANT}{name}:{body}")
}

/// History messages carrying `rows` in order, each packed as full as the
/// content limit allows, counted in escaped bytes. A row too large for a
/// message on its own is dropped.
///
/// JSON escapes each character on its own, so the escaped length of the
/// message is the sum of the escaped lengths of its parts.
pub(crate) fn history(name: &str, rows: &[Value]) -> Vec<String> {
    let head = format!("{HISTORY}{name}:{{\"v\":{VERSION},\"rows\":[");
    let tail = "]}";
    let room = MAX_FEDERATION_CONTENT_BYTES.saturating_sub(
        federation_content_encoded_len(&head) + federation_content_encoded_len(tail),
    );
    let mut messages = Vec::new();
    let mut body = String::new();
    let mut used = 0usize;
    for row in rows {
        let text = row.to_string();
        let cost = federation_content_encoded_len(&text);
        if cost > room {
            continue;
        }
        let extra = cost + usize::from(!body.is_empty());
        if used + extra > room {
            messages.push(format!("{head}{body}{tail}"));
            body.clear();
            used = 0;
        }
        used += cost + usize::from(!body.is_empty());
        if !body.is_empty() {
            body.push(',');
        }
        body.push_str(&text);
    }
    if !body.is_empty() {
        messages.push(format!("{head}{body}{tail}"));
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(t: i64) -> Value {
        json!({"v": 1, "t": t, "secs": 150, "n": 30, "power_w": 412.5, "cpu_pct": 31.0,
               "gpu_temp": 61.0, "gpu_util": 87.0, "mem_pct": 44.0})
    }

    #[test]
    fn each_kind_round_trips() {
        let line = r#"{"v":1,"snapshot":{"cpu_pct":3.0}}"#;
        let sent = frame("peer-a", line).unwrap();
        assert!(
            sent.starts_with("STRATUM_TELEMETRY:peer-a:"),
            "the timer script's format"
        );
        assert_eq!(parse(&sent), Some(Message::Frame(line.into())));
        assert_eq!(
            parse(&want("peer-a", 1_795_000_000, false)),
            Some(Message::Want {
                since: 1_795_000_000,
                activity: false
            })
        );
        let rows: Vec<Value> = (0..3).map(|i| row(1_795_000_000 + i * 150)).collect();
        let sent = history("peer-a", &rows);
        assert_eq!(sent.len(), 1);
        assert_eq!(parse(&sent[0]), Some(Message::History(rows)));
    }

    #[test]
    fn other_content_is_not_telemetry() {
        for content in [
            "hello from the operator",
            "STRATUM_TELEMETRY:peer-a:not json",
            "STRATUM_TELEMETRY:peer-a:{\"v\":2}",
            "STRATUM_TELEMETRY_WANT:peer-a:{\"v\":1}",
            "STRATUM_TELEMETRY_HISTORY:peer-a:{\"v\":1,\"rows\":7}",
            "STRATUM_TELEMETRY_WANT:{\"v\":1,\"since\":3}",
        ] {
            assert_eq!(parse(content), None, "{content}");
        }
        let mixed = r#"STRATUM_TELEMETRY_HISTORY:peer-a:{"v":1,"rows":[{"v":1,"t":5,"secs":150},{"t":6},{"v":9,"t":7,"secs":150}]}"#;
        let Some(Message::History(rows)) = parse(mixed) else {
            panic!("a history with some bad rows still parses");
        };
        assert_eq!(rows.len(), 1, "only valid rows are kept");
    }

    #[test]
    fn two_hours_of_slots_pack_into_few_messages_under_the_limit() {
        let rows: Vec<Value> = (0..48).map(|i| row(1_795_000_000 + i * 150)).collect();
        let sent = history("sixteen-chars-xy", &rows);
        assert!(sent.len() <= 4, "48 slots took {} messages", sent.len());
        let mut back = Vec::new();
        for message in &sent {
            assert!(
                federation_content_fits(message),
                "{} bytes escaped",
                federation_content_encoded_len(message)
            );
            let Some(Message::History(rows)) = parse(message) else {
                panic!("unparseable chunk");
            };
            back.extend(rows);
        }
        assert_eq!(back, rows, "every row, in order");
    }

    /// A full history message passes the administrator route's limit,
    /// which measures content as it sits in the rumor, escaped: the rows
    /// are mostly quoted keys, so packing by raw length overfills it.
    #[test]
    fn a_full_history_message_fits_the_route_limit_escaped() {
        let rows: Vec<Value> = (0..200).map(|i| row(1_795_000_000 + i * 150)).collect();
        let name = "peer\"q";
        let sent = history(name, &rows);
        assert!(sent.len() > 1, "enough rows to fill a message");
        let mut back = Vec::new();
        for message in &sent {
            let escaped = federation_content_encoded_len(message);
            assert!(federation_content_fits(message), "{escaped} bytes escaped");
            let Some(Message::History(rows)) = parse(message) else {
                panic!("unparseable chunk");
            };
            back.extend(rows);
        }
        assert_eq!(back, rows, "every row, in order");
        let first = federation_content_encoded_len(&sent[0]);
        let one_row = federation_content_encoded_len(&rows[0].to_string());
        assert!(
            first + one_row + 1 > MAX_FEDERATION_CONTENT_BYTES,
            "packed full: {first} escaped bytes leave no room for another row"
        );
    }

    /// A frame that fits raw but not escaped is not sent; one that fits
    /// escaped is.
    #[test]
    fn a_frame_is_measured_escaped() {
        let pad = |n: usize| format!(r#"{{"v":1,"pad":"{}"}}"#, "\\\"".repeat(n));
        let over = pad(1500);
        assert!(format!("{FRAME}peer-a:{over}").len() <= MAX_FEDERATION_CONTENT_BYTES);
        assert_eq!(frame("peer-a", &over), None, "fits raw, not escaped");
        let under = pad(900);
        let sent = frame("peer-a", &under).expect("fits escaped");
        assert!(federation_content_fits(&sent));
    }

    #[test]
    fn an_oversized_frame_is_not_sent() {
        let big = format!(
            r#"{{"v":1,"pad":"{}"}}"#,
            "x".repeat(MAX_FEDERATION_CONTENT_BYTES)
        );
        assert_eq!(frame("peer-a", &big), None);
        assert!(valid_frame(&big));
        assert!(!valid_frame("{\"v\":2}"));
    }
}
