//! Which hook fired, which message it ended on, and whether that message is
//! a floor record.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How much of a transcript's end is searched for the last assistant
/// message. A transcript whose final assistant line is longer than this is
/// read as having none; the harness normally passes the message itself, so
/// the transcript is only the fallback.
const TRANSCRIPT_TAIL_BYTES: u64 = 16 * 1024 * 1024;

/// The opening tags of turns the harness writes itself. A prompt that
/// starts with one was not typed by the member.
const MACHINE_TURN_TAGS: [&str; 4] = [
    "<task-notification",
    "<agent-message",
    "<teammate-message",
    "<system-reminder",
];

/// The hook events the recorder answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Event {
    /// A session's agent finished its turn.
    Stop,
    /// A subagent finished and is about to report to whoever delegated.
    SubagentStop,
    /// A prompt is about to be handed to the agent.
    UserPromptSubmit,
}

impl Event {
    /// The event's name as the harness writes it.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "Stop",
            Self::SubagentStop => "SubagentStop",
            Self::UserPromptSubmit => "UserPromptSubmit",
        }
    }
}

impl FromStr for Event {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "Stop" => Ok(Self::Stop),
            "SubagentStop" => Ok(Self::SubagentStop),
            "UserPromptSubmit" => Ok(Self::UserPromptSubmit),
            other => Err(format!(
                "unknown hook event `{other}` (Stop, SubagentStop or UserPromptSubmit)"
            )),
        }
    }
}

/// The two kinds of floor record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Marker {
    /// A report that begins `DECLINED:`.
    #[serde(rename = "DECLINED")]
    Declined,
    /// A follow-up that begins `FLOOR:`.
    #[serde(rename = "FLOOR")]
    Floor,
}

impl Marker {
    /// The marker without its colon, as it is shown and stored.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Declined => "DECLINED",
            Self::Floor => "FLOOR",
        }
    }

    /// The text a message must begin with.
    fn prefix(self) -> &'static str {
        match self {
            Self::Declined => "DECLINED:",
            Self::Floor => "FLOOR:",
        }
    }
}

/// The marker `text` begins with, if any.
///
/// Leading whitespace and the Markdown an agent may wrap its first word in
/// (`**DECLINED:**`, `# DECLINED:`, `> DECLINED:`) are skipped, and ASCII
/// case is ignored. The marker must come first: a message that mentions a
/// decline further on is not a record.
pub(crate) fn marker_of(text: &str) -> Option<Marker> {
    let start = text.trim_start_matches(|c: char| {
        c.is_whitespace() || matches!(c, '*' | '_' | '#' | '>' | '`')
    });
    [Marker::Declined, Marker::Floor].into_iter().find(|m| {
        let prefix = m.prefix();
        start
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    })
}

/// The message the agent ended on: the payload's own field, or failing that
/// the last assistant text in the transcript the payload names (a
/// subagent's own transcript first).
pub(crate) fn final_message(payload: &Value) -> Option<String> {
    if let Some(direct) = payload
        .get("last_assistant_message")
        .and_then(Value::as_str)
    {
        if !direct.trim().is_empty() {
            return Some(direct.to_owned());
        }
    }
    ["agent_transcript_path", "transcript_path"]
        .into_iter()
        .filter_map(|field| payload.get(field).and_then(Value::as_str))
        .find(|path| !path.is_empty())
        .and_then(|path| last_assistant_text(Path::new(path)))
}

/// The last assistant text in a JSON-lines transcript, searching only its
/// final [`TRANSCRIPT_TAIL_BYTES`]. An unreadable transcript has none.
fn last_assistant_text(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let from = len.saturating_sub(TRANSCRIPT_TAIL_BYTES);
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = Vec::new();
    file.take(TRANSCRIPT_TAIL_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let tail = String::from_utf8_lossy(&bytes);
    // A tail that starts inside the file starts inside a line: drop it.
    let skip = usize::from(from > 0);
    let lines: Vec<&str> = tail.lines().skip(skip).collect();
    lines.into_iter().rev().find_map(assistant_text)
}

/// The text of one transcript line when it is an assistant message that
/// has any.
fn assistant_text(line: &str) -> Option<String> {
    let record: Value = serde_json::from_str(line.trim()).ok()?;
    let message = record.get("message")?;
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let text = match message.get("content")? {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<&str>>()
            .join("\n"),
        _ => return None,
    };
    (!text.trim().is_empty()).then_some(text)
}

/// Was this prompt written by the harness and not typed by the member?
pub(crate) fn is_machine_turn(prompt: &str) -> bool {
    let start = prompt.trim_start();
    MACHINE_TURN_TAGS.iter().any(|tag| start.starts_with(tag))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use serde_json::json;

    use super::*;

    #[test]
    fn d1_a_marker_counts_only_at_the_start() {
        for (text, want) in [
            ("DECLINED: no", Some(Marker::Declined)),
            ("FLOOR: that read as a penalty", Some(Marker::Floor)),
            ("  \n**DECLINED:** no", Some(Marker::Declined)),
            ("# Declined: no", Some(Marker::Declined)),
            ("> `floor:` again", Some(Marker::Floor)),
            ("I DECLINED: earlier", None),
            ("The report said DECLINED: once", None),
            ("DECLINED no colon", None),
            ("DECLINE: close", None),
            ("FLOORING: no", None),
            ("", None),
            ("é", None),
        ] {
            assert_eq!(marker_of(text), want, "text {text:?}");
        }
    }

    #[test]
    fn d2_the_payload_field_wins_and_the_transcript_is_the_fallback() {
        let dir = tempfile::tempdir().expect("temp dir");
        let transcript = dir.path().join("t.jsonl");
        let mut file = File::create(&transcript).expect("create");
        for line in [
            json!({"message": {"role": "assistant", "content": [{"type": "text", "text": "earlier"}]}}),
            json!({"message": {"role": "user", "content": "go on"}}),
            json!({"message": {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "hm"},
                {"type": "text", "text": "DECLINED: part one"},
                {"type": "text", "text": "part two"}
            ]}}),
            json!({"message": {"role": "assistant", "content": [{"type": "tool_use", "name": "x"}]}}),
        ] {
            writeln!(file, "{line}").expect("write");
        }
        writeln!(file, "not json").expect("write");
        let path = transcript.to_str().expect("utf-8 path");

        let direct = json!({"last_assistant_message": "FLOOR: direct", "transcript_path": path});
        assert_eq!(final_message(&direct).as_deref(), Some("FLOOR: direct"));

        let blank = json!({"last_assistant_message": "  ", "transcript_path": path});
        assert_eq!(
            final_message(&blank).as_deref(),
            Some("DECLINED: part one\npart two"),
            "the last assistant line with text"
        );

        let sub = json!({"agent_transcript_path": path, "transcript_path": "/nonexistent"});
        assert_eq!(
            final_message(&sub).as_deref(),
            Some("DECLINED: part one\npart two"),
            "the subagent's own transcript first"
        );

        assert_eq!(final_message(&json!({})), None, "nothing to read");
        assert_eq!(
            final_message(&json!({"transcript_path": "/nonexistent"})),
            None,
            "an unreadable transcript"
        );
    }

    #[test]
    fn d8_a_turn_the_harness_wrote_is_recognised() {
        assert!(is_machine_turn("  <task-notification>x"));
        assert!(is_machine_turn("<system-reminder>x"));
        assert!(is_machine_turn("<teammate-message id=\"a\">x"));
        assert!(!is_machine_turn("please look at <system-reminder>"));
        assert!(!is_machine_turn("hello"));
    }

    #[test]
    fn events_parse_by_their_exact_names() {
        for event in [Event::Stop, Event::SubagentStop, Event::UserPromptSubmit] {
            assert_eq!(event.as_str().parse::<Event>(), Ok(event), "{event:?}");
        }
        assert!("stop".parse::<Event>().is_err(), "case matters");
    }
}
