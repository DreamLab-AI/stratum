//! Reading the usage an upstream reports, from a whole answer or from the
//! lines of a streamed one.
//!
//! Nothing here keeps or logs what it reads: a line is parsed, its numbers
//! are taken, and it is dropped.

use serde_json::Value;

use crate::config::Api;

/// Token counts an upstream reported. Either may be absent: an Anthropic
/// stream reports input at its start and output at its end.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Reported {
    pub(crate) input: Option<u64>,
    pub(crate) output: Option<u64>,
}

impl Reported {
    /// Later reports replace earlier ones, part by part.
    fn merge(&mut self, later: Self) {
        if later.input.is_some() {
            self.input = later.input;
        }
        if later.output.is_some() {
            self.output = later.output;
        }
    }
}

fn count(usage: &Value, field: &str) -> Option<u64> {
    usage.get(field).and_then(Value::as_u64)
}

/// The counts in one `usage` object. Anthropic's cache tokens are input:
/// counted at the input price, which overstates a cache read.
fn from_usage(api: Api, usage: &Value) -> Reported {
    match api {
        Api::Openai => Reported {
            input: count(usage, "prompt_tokens"),
            output: count(usage, "completion_tokens"),
        },
        // A tool call is counted as a request, never in tokens.
        Api::Mcp => Reported::default(),
        Api::Anthropic => {
            let input = count(usage, "input_tokens").map(|tokens| {
                tokens
                    .saturating_add(count(usage, "cache_creation_input_tokens").unwrap_or(0))
                    .saturating_add(count(usage, "cache_read_input_tokens").unwrap_or(0))
            });
            Reported {
                input,
                output: count(usage, "output_tokens"),
            }
        }
    }
}

/// The usage in a whole (not streamed) answer.
pub(crate) fn from_body(api: Api, body: &[u8]) -> Reported {
    // A tool's answer reports no tokens, and may be large and deeply nested:
    // it is not built into a tree to find that out.
    if api == Api::Mcp {
        return Reported::default();
    }
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| value.get("usage").map(|usage| from_usage(api, usage)))
        .unwrap_or_default()
}

/// Whether a `data:` payload is the API's end-of-stream marker: `[DONE]`
/// (`OpenAI` style) or an event of type `message_stop` (Anthropic style).
/// Only after it is a count read from the stream the request's final count.
fn is_end(api: Api, data: &[u8]) -> bool {
    match api {
        Api::Openai => data.trim_ascii() == b"[DONE]",
        // A route of the mcp API is never streamed.
        Api::Mcp => false,
        Api::Anthropic => {
            contains(data, b"message_stop")
                && serde_json::from_slice::<Value>(data).is_ok_and(|event| {
                    event.get("type").and_then(Value::as_str) == Some("message_stop")
                })
        }
    }
}

/// The payload of a `data:` line of a server-sent event stream.
fn payload(line: &[u8]) -> Option<&[u8]> {
    line.strip_prefix(b"data:")
}

/// The usage in one line of a server-sent event stream, if it is a `data:`
/// line that carries any.
fn from_line(api: Api, line: &[u8]) -> Reported {
    let Some(data) = payload(line) else {
        return Reported::default();
    };
    // Most lines are text deltas: skip the parse unless the word is there.
    if !contains(data, b"\"usage\"") {
        return Reported::default();
    }
    let Ok(event) = serde_json::from_slice::<Value>(data) else {
        return Reported::default();
    };
    let mut reported = Reported::default();
    if let Some(usage) = event.get("usage").filter(|usage| usage.is_object()) {
        reported.merge(from_usage(api, usage));
    }
    // Anthropic's `message_start` nests the message, and its usage.
    if let Some(usage) = event.pointer("/message/usage") {
        reported.merge(from_usage(api, usage));
    }
    reported
}

/// Whether `needle` occurs in `haystack`.
pub(crate) fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

/// Splits a streamed answer into lines, so each can be read for usage and
/// checked before it is forwarded. A line longer than the limit is passed
/// on in pieces, unread.
#[derive(Debug)]
pub(crate) struct Lines {
    api: Api,
    max_line: usize,
    partial: Vec<u8>,
    /// The current line outgrew the limit: its remainder is passed through.
    overlong: bool,
    reported: Reported,
    /// The end-of-stream marker has been read.
    ended: bool,
}

impl Lines {
    pub(crate) fn new(api: Api, max_line: usize) -> Self {
        Self {
            api,
            max_line,
            partial: Vec::new(),
            overlong: false,
            reported: Reported::default(),
            ended: false,
        }
    }

    /// Takes the next bytes of the answer and returns what can be forwarded
    /// now: whole lines, and any piece of an overlong one. Bytes are never
    /// reordered or changed.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut ready = Vec::with_capacity(self.partial.len() + chunk.len());
        let mut rest = chunk;
        while let Some(end) = rest.iter().position(|b| *b == b'\n') {
            let (head, tail) = rest.split_at(end + 1);
            rest = tail;
            if self.overlong {
                self.overlong = false;
            } else {
                self.partial.extend_from_slice(head);
                let line = std::mem::take(&mut self.partial);
                self.read(&line);
                ready.extend_from_slice(&line);
                continue;
            }
            ready.extend_from_slice(head);
        }
        if self.overlong {
            ready.extend_from_slice(rest);
        } else if self.partial.len() + rest.len() > self.max_line {
            ready.append(&mut self.partial);
            ready.extend_from_slice(rest);
            self.overlong = true;
        } else {
            self.partial.extend_from_slice(rest);
        }
        ready
    }

    /// What is left when the stream ends without a final newline.
    pub(crate) fn finish(&mut self) -> Vec<u8> {
        let line = std::mem::take(&mut self.partial);
        self.read(&line);
        line
    }

    fn read(&mut self, line: &[u8]) {
        self.reported.merge(from_line(self.api, line));
        if payload(line).is_some_and(|data| is_end(self.api, data)) {
            self.ended = true;
        }
    }

    /// The usage read so far. A running count until [`Lines::ended`].
    pub(crate) fn reported(&self) -> Reported {
        self.reported
    }

    /// Whether the stream's end marker has been read, which makes the usage
    /// read so far the request's final usage.
    pub(crate) fn ended(&self) -> bool {
        self.ended
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_whole_answer_reports_usage_in_either_style() {
        let openai = br#"{"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":7,"total_tokens":19}}"#;
        assert_eq!(
            from_body(Api::Openai, openai),
            Reported {
                input: Some(12),
                output: Some(7)
            }
        );
        let anthropic = br#"{"content":[],"usage":{"input_tokens":3,"cache_creation_input_tokens":100,"cache_read_input_tokens":20,"output_tokens":9}}"#;
        assert_eq!(
            from_body(Api::Anthropic, anthropic),
            Reported {
                input: Some(123),
                output: Some(9)
            },
            "cache tokens count as input"
        );
        for silent in [&b"{}"[..], b"not json", br#"{"usage":null}"#, b""] {
            assert_eq!(from_body(Api::Openai, silent), Reported::default());
        }
    }

    #[test]
    fn a_stream_is_forwarded_unchanged_whatever_the_chunking() {
        let stream = b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n\
                       data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\n\
                       data: [DONE]\n\n";
        for size in [1, 2, 7, 64, stream.len()] {
            let mut lines = Lines::new(Api::Openai, 1024);
            let mut out = Vec::new();
            for chunk in stream.chunks(size) {
                out.extend(lines.push(chunk));
            }
            out.extend(lines.finish());
            assert_eq!(out, stream, "chunks of {size}");
            assert_eq!(
                lines.reported(),
                Reported {
                    input: Some(5),
                    output: Some(2)
                },
                "chunks of {size}"
            );
        }
    }

    #[test]
    fn an_anthropic_stream_reports_input_at_the_start_and_output_at_the_end() {
        let mut lines = Lines::new(Api::Anthropic, 1024);
        lines.push(
            b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":25,\"output_tokens\":1}}}\n\n",
        );
        assert_eq!(
            lines.reported(),
            Reported {
                input: Some(25),
                output: Some(1)
            }
        );
        lines.push(
            b"event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":15}}\n\n",
        );
        assert_eq!(
            lines.reported(),
            Reported {
                input: Some(25),
                output: Some(15)
            },
            "the delta replaces the output and keeps the input"
        );
    }

    #[test]
    fn a_count_is_final_only_after_the_end_marker() {
        let mut lines = Lines::new(Api::Anthropic, 1024);
        lines.push(
            b"data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":25,\"output_tokens\":1}}}\n\n",
        );
        lines.push(
            b"data: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"message_stop\"}}\n\n",
        );
        lines.push(b"data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":15}}\n\n");
        assert!(
            !lines.ended(),
            "text that spells the marker is not the marker"
        );
        lines.push(b"event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n");
        assert!(lines.ended(), "message_stop ends an Anthropic stream");

        let mut lines = Lines::new(Api::Openai, 1024);
        lines.push(
            b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\n",
        );
        assert!(!lines.ended(), "a usage chunk alone is a running count");
        lines.push(b"data: [DONE]");
        assert!(!lines.ended(), "the line is not whole yet");
        lines.finish();
        assert!(lines.ended(), "[DONE] ends an OpenAI stream");
    }

    #[test]
    fn an_overlong_line_is_passed_through_unread_and_the_next_line_is_read() {
        let mut lines = Lines::new(Api::Openai, 16);
        let long = format!(
            "data: {{\"usage\":{{\"prompt_tokens\":1,\"completion_tokens\":1}},\"pad\":\"{}\"}}\n",
            "x".repeat(64)
        );
        let next = "data: {\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":4}}";
        let mut out = Vec::new();
        for chunk in long.as_bytes().chunks(10) {
            out.extend(lines.push(chunk));
        }
        assert_eq!(out, long.as_bytes(), "every byte of the long line is out");
        assert_eq!(lines.reported(), Reported::default(), "and none was read");
        // Longer than the limit and without a newline: passed on, unread.
        let (a, b) = next.as_bytes().split_at(10);
        out.clear();
        out.extend(lines.push(a));
        out.extend(lines.push(b));
        out.extend(lines.finish());
        assert_eq!(out, next.as_bytes());
    }

    #[test]
    fn a_line_without_a_final_newline_is_read_at_the_end() {
        let mut lines = Lines::new(Api::Openai, 1024);
        let out = lines.push(b"data: {\"usage\":{\"prompt_tokens\":2,\"completion_tokens\":3}}");
        assert!(out.is_empty(), "held until the line ends");
        assert_eq!(lines.finish().len(), 57);
        assert_eq!(
            lines.reported(),
            Reported {
                input: Some(2),
                output: Some(3)
            }
        );
    }

    #[test]
    fn contains_finds_a_slice_and_never_an_empty_one() {
        assert!(contains(b"abcdef", b"cde"), "inside");
        assert!(!contains(b"abcdef", b"cdf"), "absent");
        assert!(!contains(b"abc", b""), "an empty needle matches nothing");
        assert!(!contains(b"ab", b"abc"), "longer than the haystack");
    }
}
