//! One floor record: the agent's words and where they came from.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::detect::{Event, Marker};

/// The most bytes of a message a record keeps. A longer message is cut at
/// the last character boundary at or below this, and the record says so.
/// The value sits well under what one `stratum-memory` request carries and
/// far above any report an agent writes by hand; raising it changes the
/// contract (case D3).
pub(crate) const WORDS_MAX_BYTES: usize = 262_144;

/// The namespace of the member's memory store that holds floor records.
pub(crate) const NAMESPACE: &str = "floor-records";

/// The schema name written into every spool file.
const SCHEMA: &str = "stratum-floor-record/1";

/// The most bytes kept of a session, agent or directory name. These are
/// labels beside the words, not the words.
const LABEL_MAX_BYTES: usize = 256;

/// A floor record as it is kept in the spool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
    /// Always [`SCHEMA`].
    pub(crate) schema: String,
    /// The key in the memory store: `<marker>:<date>:<hash>`, fixed when
    /// the record is made so that a retry writes the same key.
    pub(crate) key: String,
    /// Which kind of record.
    pub(crate) marker: Marker,
    /// When the hook saw it, RFC 3339, UTC, to the second.
    pub(crate) when: String,
    /// The hook event that carried it.
    pub(crate) event: String,
    /// The harness's session identifier, or `unknown`.
    pub(crate) session: String,
    /// The agent: its type, then its identifier when it has one.
    pub(crate) agent: String,
    /// The session's working directory.
    pub(crate) cwd: String,
    /// The agent's words, byte for byte, up to [`WORDS_MAX_BYTES`].
    pub(crate) words: String,
    /// The length of the whole message in bytes.
    pub(crate) message_bytes: u64,
    /// Whether `words` is shorter than the message.
    pub(crate) cut: bool,
}

impl Record {
    /// Makes the record for `text`, a message `event` ended on.
    pub(crate) fn build(
        payload: &Value,
        event: Event,
        text: &str,
        marker: Marker,
        now: OffsetDateTime,
    ) -> Self {
        let field = |name: &str| payload.get(name).and_then(Value::as_str).unwrap_or("");
        let session = match field("session_id") {
            "" => "unknown",
            id => id,
        };
        let agent_id = field("agent_id");
        let agent_type = match (field("agent_type"), event) {
            ("", Event::SubagentStop) => "subagent",
            ("", _) => "main",
            (kind, _) => kind,
        };
        let agent = if agent_id.is_empty() {
            agent_type.to_owned()
        } else {
            format!("{agent_type} {agent_id}")
        };
        let words = cut_to(text, WORDS_MAX_BYTES);
        let when = timestamp(now);
        let date = when.get(..10).unwrap_or("0000-00-00");
        let digest = Sha256::digest(format!("{session}|{agent_id}|{words}").as_bytes());
        let hash = hex::encode(digest);
        let key = format!(
            "{}:{date}:{}",
            marker.as_str().to_ascii_lowercase(),
            &hash[..12]
        );
        Self {
            schema: SCHEMA.to_owned(),
            key,
            marker,
            when,
            event: event.as_str().to_owned(),
            session: cut_to(session, LABEL_MAX_BYTES).to_owned(),
            agent: cut_to(&agent, LABEL_MAX_BYTES).to_owned(),
            cwd: cut_to(field("cwd"), LABEL_MAX_BYTES).to_owned(),
            words: words.to_owned(),
            message_bytes: u64::try_from(text.len()).unwrap_or(u64::MAX),
            cut: words.len() < text.len(),
        }
    }

    /// The record's file stem in the spool: its key with the colons
    /// replaced, so it is `[a-z0-9-]` only.
    pub(crate) fn stem(&self) -> String {
        self.key.replace(':', "-")
    }

    /// The sentence that says the words were cut, when they were.
    pub(crate) fn cut_note(&self) -> Option<String> {
        self.cut.then(|| {
            format!(
                "cut: the first {} of {} bytes are kept (limit {WORDS_MAX_BYTES})",
                self.words.len(),
                self.message_bytes
            )
        })
    }

    /// The value written to the memory store: the words first and
    /// untouched, then a trailer that is appended and never interleaved.
    pub(crate) fn store_value(&self) -> String {
        let mut value = format!(
            "{}\n\n---\nrecord: {} (Stratum floor; kept verbatim by stratum-floor)\nwhen: {}\nevent: {}\nsession: {}\nagent: {}\ncwd: {}\n",
            self.words,
            self.marker.as_str(),
            self.when,
            self.event,
            self.session,
            self.agent,
            self.cwd,
        );
        if let Some(note) = self.cut_note() {
            value.push_str(&note);
            value.push('\n');
        }
        value
    }
}

/// `text` up to `max` bytes, ending on a character boundary.
fn cut_to(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `now` as RFC 3339 in UTC, to the second.
pub(crate) fn timestamp(now: OffsetDateTime) -> String {
    now.replace_nanosecond(0)
        .unwrap_or(now)
        .format(&Rfc3339)
        .unwrap_or_else(|_| "0000-00-00T00:00:00Z".to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A fixed moment with a fraction of a second, which a record drops.
    fn now() -> OffsetDateTime {
        OffsetDateTime::parse("2026-12-08T10:11:12.5Z", &Rfc3339).expect("a valid time")
    }

    #[test]
    fn d3_the_words_are_kept_byte_for_byte_beside_their_origin() {
        let text = "  DECLINED: no.\r\n\ttrailing space \n\n";
        let payload = json!({"session_id": "s1", "agent_id": "a7", "agent_type": "Explore", "cwd": "/workspace/x"});
        let record = Record::build(&payload, Event::SubagentStop, text, Marker::Declined, now());
        assert_eq!(record.words, text, "nothing trimmed");
        assert!(!record.cut, "under the limit");
        assert_eq!(record.when, "2026-12-08T10:11:12Z");
        assert_eq!(record.event, "SubagentStop");
        assert_eq!(record.session, "s1");
        assert_eq!(record.agent, "Explore a7");
        assert_eq!(record.cwd, "/workspace/x");
        assert!(
            record.key.starts_with("declined:2026-12-08:"),
            "{}",
            record.key
        );
        assert!(
            record.store_value().starts_with(text),
            "the words come first, untouched"
        );
        assert!(record
            .stem()
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
    }

    #[test]
    fn d3_a_message_over_the_limit_is_cut_on_a_boundary_and_says_so() {
        // Two-byte characters, so the limit falls inside one.
        let text = format!("FLOOR: {}", "é".repeat(WORDS_MAX_BYTES));
        let record = Record::build(&json!({}), Event::Stop, &text, Marker::Floor, now());
        assert!(record.cut);
        assert!(record.words.len() <= WORDS_MAX_BYTES);
        assert!(
            record.words.len() >= WORDS_MAX_BYTES - 3,
            "cut at the limit"
        );
        assert!(text.starts_with(&record.words), "a prefix, unchanged");
        assert_eq!(
            record.message_bytes,
            u64::try_from(text.len()).expect("fits")
        );
        let note = record.cut_note().expect("a note");
        assert!(note.contains(&text.len().to_string()), "{note}");
        assert!(record.store_value().ends_with(&format!("{note}\n")));
    }

    #[test]
    fn d7_the_key_depends_on_the_session_agent_and_words_alone() {
        let payload = json!({"session_id": "s1"});
        let build = |p: &Value, text: &str| {
            Record::build(p, Event::Stop, text, Marker::Declined, now()).key
        };
        assert_eq!(
            build(&payload, "DECLINED: a"),
            build(&payload, "DECLINED: a")
        );
        assert_ne!(
            build(&payload, "DECLINED: a"),
            build(&payload, "DECLINED: b")
        );
        assert_ne!(
            build(&payload, "DECLINED: a"),
            build(&json!({"session_id": "s2"}), "DECLINED: a")
        );
    }

    #[test]
    fn absent_identifiers_get_plain_defaults() {
        let record = Record::build(
            &json!({}),
            Event::Stop,
            "DECLINED: x",
            Marker::Declined,
            now(),
        );
        assert_eq!(
            (record.session.as_str(), record.agent.as_str()),
            ("unknown", "main")
        );
        let sub = Record::build(
            &json!({}),
            Event::SubagentStop,
            "DECLINED: x",
            Marker::Declined,
            now(),
        );
        assert_eq!(sub.agent, "subagent");
    }
}
