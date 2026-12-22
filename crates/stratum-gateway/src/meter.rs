//! Reading the usage an upstream reports, from a whole answer or from the
//! lines of a streamed one.
//!
//! Nothing here keeps or logs what it reads: a line is parsed, its numbers
//! are taken, and it is dropped.

use std::fmt;

use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::value::RawValue;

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

/// The values, as text, of the fields `names` of the JSON object `text`; the
/// last of a repeated one. Everything else is checked to be JSON and passed
/// over, so nothing in an answer is copied or built into a tree. `None` when
/// `text` is not one JSON object.
fn fields<'a, const N: usize>(text: &'a [u8], names: [&str; N]) -> Option<[Option<&'a str>; N]> {
    let mut reader = serde_json::Deserializer::from_slice(text);
    let found = reader.deserialize_map(Pick(names)).ok()?;
    reader.end().ok()?;
    Some(found.map(|value| value.map(RawValue::get)))
}

/// Picks named fields out of an object.
struct Pick<'n, const N: usize>([&'n str; N]);

impl<'de, const N: usize> Visitor<'de> for Pick<'_, N> {
    type Value = [Option<&'de RawValue>; N];

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut found = [None; N];
        while let Some(place) = map.next_key_seed(Place(&self.0))? {
            match place.and_then(|place| found.get_mut(place)) {
                Some(slot) => *slot = Some(map.next_value::<&RawValue>()?),
                None => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(found)
    }
}

/// Reads a key as its place among the names looked for.
struct Place<'n>(&'n [&'n str]);

impl<'de> DeserializeSeed<'de> for Place<'_> {
    type Value = Option<usize>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl Visitor<'_> for Place<'_> {
    type Value = Option<usize>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a key")
    }

    fn visit_str<E: de::Error>(self, key: &str) -> Result<Self::Value, E> {
        Ok(self.0.iter().position(|name| *name == key))
    }
}

/// A count: a whole number, or nothing.
fn count(value: Option<&str>) -> Option<u64> {
    serde_json::from_str(value?).ok()
}

/// The counts in one `usage` object, given as text. Anthropic's cache tokens
/// are input: counted at the input price, which overstates a cache read.
fn from_usage(api: Api, usage: &str) -> Reported {
    let usage = usage.as_bytes();
    match api {
        Api::Openai => fields(usage, ["prompt_tokens", "completion_tokens"])
            .map(|[input, output]| Reported {
                input: count(input),
                output: count(output),
            })
            .unwrap_or_default(),
        // A tool call is counted as a request, never in tokens.
        Api::Mcp => Reported::default(),
        Api::Anthropic => fields(
            usage,
            [
                "input_tokens",
                "cache_creation_input_tokens",
                "cache_read_input_tokens",
                "output_tokens",
            ],
        )
        .map(|[input, created, read, output]| Reported {
            input: count(input).map(|tokens| {
                tokens
                    .saturating_add(count(created).unwrap_or(0))
                    .saturating_add(count(read).unwrap_or(0))
            }),
            output: count(output),
        })
        .unwrap_or_default(),
    }
}

/// The usage in a whole (not streamed) answer.
pub(crate) fn from_body(api: Api, body: &[u8]) -> Reported {
    // A tool's answer reports no tokens.
    if api == Api::Mcp {
        return Reported::default();
    }
    fields(body, ["usage"])
        .and_then(|[usage]| usage)
        .map(|usage| from_usage(api, usage))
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
                && fields(data, ["type"])
                    .and_then(|[kind]| kind)
                    .and_then(|kind| serde_json::from_str::<String>(kind).ok())
                    .is_some_and(|kind| kind == "message_stop")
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
    let Some([usage, message]) = fields(data, ["usage", "message"]) else {
        return Reported::default();
    };
    let mut reported = Reported::default();
    if let Some(usage) = usage {
        reported.merge(from_usage(api, usage));
    }
    // Anthropic's `message_start` nests the message, and its usage.
    let message = message.and_then(|message| fields(message.as_bytes(), ["usage"]));
    if let Some([Some(usage)]) = message {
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
    use proptest::prelude::*;
    use serde_json::Value;

    use super::*;

    /// The usage reading by a whole parse into a tree, which the scan stands
    /// in for: what it says of any JSON is what the scan must say.
    mod by_tree {
        use super::*;

        fn count(usage: &Value, field: &str) -> Option<u64> {
            usage.get(field).and_then(Value::as_u64)
        }

        fn from_usage(api: Api, usage: &Value) -> Reported {
            match api {
                Api::Openai => Reported {
                    input: count(usage, "prompt_tokens"),
                    output: count(usage, "completion_tokens"),
                },
                Api::Mcp => Reported::default(),
                Api::Anthropic => Reported {
                    input: count(usage, "input_tokens").map(|tokens| {
                        ["cache_creation_input_tokens", "cache_read_input_tokens"]
                            .iter()
                            .filter_map(|field| count(usage, field))
                            .fold(tokens, u64::saturating_add)
                    }),
                    output: count(usage, "output_tokens"),
                },
            }
        }

        pub(super) fn from_body(api: Api, tree: &Value) -> Reported {
            tree.get("usage")
                .map(|usage| from_usage(api, usage))
                .unwrap_or_default()
        }

        pub(super) fn from_event(api: Api, tree: &Value) -> Reported {
            let mut reported = from_body(api, tree);
            if let Some(usage) = tree.pointer("/message/usage") {
                reported.merge(from_usage(api, usage));
            }
            reported
        }

        pub(super) fn is_end(tree: &Value) -> bool {
            tree.get("type").and_then(Value::as_str) == Some("message_stop")
        }
    }

    /// Keys the reading looks for, some written with escapes, and others
    /// that only look like them.
    fn key() -> impl Strategy<Value = String> {
        prop_oneof![
            6 => prop::sample::select(vec![
                "usage", "message", "type",
                "prompt_tokens", "completion_tokens",
                "input_tokens", "output_tokens",
                "cache_creation_input_tokens", "cache_read_input_tokens",
            ]).prop_map(|name| format!("\"{name}\"")),
            1 => prop::sample::select(vec![
                r#""\u0075sage""#, r#""usag\u0065""#, r#""prompt\u005ftokens""#,
                r#""input\u005Ftokens""#, r#""m\u0065ssage""#, r#""typ\u0065""#,
            ]).prop_map(str::to_owned),
            1 => prop::sample::select(vec![
                r#""Usage""#, r#""usage ""#, r#""\"usage\"""#, r#""usage\u0000""#, r#""""#, r#""é""#,
            ]).prop_map(str::to_owned),
        ]
    }

    fn scalar() -> impl Strategy<Value = String> {
        prop_oneof![
            4 => (0_u64..5000).prop_map(|number| number.to_string()),
            1 => any::<u64>().prop_map(|number| number.to_string()),
            2 => prop::sample::select(vec![
                "0", "-0", "-1", "1.0", "1.5", "0.0", "1e2", "1E+2", "10e-1", "1e300",
                "18446744073709551615", "18446744073709551616",
                "-9223372036854775809", "123456789012345678901234567890",
                "true", "false", "null",
            ]).prop_map(str::to_owned),
            2 => prop::sample::select(vec![
                r#""message_stop""#, r#""message\u005fstop""#, r#""12""#, r#""usage""#, r#""\\""#,
                r#""{\"usage\":{\"prompt_tokens\":9,\"input_tokens\":9}}""#,
                r#""\\\",\"usage\":{\"prompt_tokens\":9}""#, r#""}]\ud83d\ude00[{""#, r#""\n\t\/ü""#,
            ]).prop_map(str::to_owned),
        ]
    }

    fn space() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec!["", "", "", " ", "\t", " \r\n "])
    }

    /// The text of an object of such fields, with repeated keys as often as
    /// they fall.
    fn object(field: impl Strategy<Value = (String, String)>) -> impl Strategy<Value = String> {
        prop::collection::vec((space(), field, space()), 0..6).prop_map(|fields| {
            let fields: Vec<String> = fields
                .iter()
                .map(|(before, (key, value), after)| {
                    format!("{before}{key}{after}:{value}{before}")
                })
                .collect();
            format!("{{{}}}", fields.join(","))
        })
    }

    /// A field `name` holding an object of `field`s.
    fn named(
        name: &'static str,
        field: impl Strategy<Value = (String, String)>,
    ) -> impl Strategy<Value = (String, String)> {
        object(field).prop_map(move |value| (format!("\"{name}\""), value))
    }

    /// JSON text: mostly an object shaped somewhat like an answer, with
    /// anything at all in it.
    fn json() -> impl Strategy<Value = String> {
        let value = scalar().prop_recursive(3, 24, 5, |inner| {
            prop_oneof![
                3 => object((key(), inner.clone())),
                1 => prop::collection::vec(inner, 0..4)
                    .prop_map(|items| format!("[{}]", items.join(" ,"))),
            ]
        });
        let usage = || named("usage", (key(), scalar()));
        let answer = object(prop_oneof![
            3 => (key(), value.clone()),
            2 => usage(),
            1 => named("message", prop_oneof![usage(), (key(), scalar())]),
        ]);
        (space(), prop_oneof![9 => answer, 1 => value], space())
            .prop_map(|(before, text, after)| format!("{before}{text}{after}"))
    }

    /// Asserts that the scan and the whole parse read `text` alike, and
    /// returns whether there was a count to read. Text the parse refuses is
    /// not compared.
    fn read_alike(text: &str) -> Result<bool, TestCaseError> {
        let Ok(tree) = serde_json::from_str::<Value>(text) else {
            return Ok(false);
        };
        let mut found = false;
        let line = format!("data:{text}");
        for api in [Api::Openai, Api::Anthropic] {
            let expected = by_tree::from_body(api, &tree);
            prop_assert_eq!(
                from_body(api, text.as_bytes()),
                expected,
                "{:?} {}",
                api,
                text
            );
            found |= expected != Reported::default();
            // A line is read only when the word is in it, unescaped.
            let expected = if text.contains("\"usage\"") {
                by_tree::from_event(api, &tree)
            } else {
                Reported::default()
            };
            prop_assert_eq!(
                from_line(api, line.as_bytes()),
                expected,
                "{:?} {}",
                api,
                line
            );
        }
        let ends = text.contains("message_stop") && by_tree::is_end(&tree);
        prop_assert_eq!(is_end(Api::Anthropic, text.as_bytes()), ends, "{}", text);
        Ok(found)
    }

    #[test]
    fn the_scan_reads_any_json_as_a_whole_parse_does() {
        let cases = 8000;
        let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig {
            cases,
            failure_persistence: None,
            ..ProptestConfig::default()
        });
        let (counted, valid) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
        runner
            .run(
                &(
                    json(),
                    any::<prop::sample::Index>(),
                    "[\\[\\]{}\",:0-9 \\\\]",
                ),
                |(text, at, put)| {
                    prop_assert!(serde_json::from_str::<Value>(&text).is_ok(), "{}", text);
                    counted.set(counted.get() + u32::from(read_alike(&text)?));
                    // The same with one character replaced: often no longer JSON,
                    // and otherwise JSON of a shape nobody chose.
                    let mut changed: Vec<char> = text.chars().collect();
                    let at = at.index(changed.len());
                    changed.splice(at..=at, put.chars());
                    let changed: String = changed.into_iter().collect();
                    valid.set(
                        valid.get() + u32::from(serde_json::from_str::<Value>(&changed).is_ok()),
                    );
                    read_alike(&changed)?;
                    Ok(())
                },
            )
            .expect("the scan and the parse agree");
        println!(
            "{} with counts, {} changed and still JSON",
            counted.get(),
            valid.get()
        );
        assert!(counted.get() > cases / 8, "{} had a count", counted.get());
        assert!(valid.get() > cases / 10, "{} were still JSON", valid.get());
    }

    /// What a whole parse refuses and the scan reads: such an answer used to
    /// report nothing. Text that is no JSON object at all reports nothing.
    #[test]
    fn the_scan_reads_usage_beside_what_a_tree_cannot_hold() {
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        for beside in ["1e999", r#""\ud800""#, &deep] {
            let text = format!(r#"{{"x":{beside},"usage":{{"prompt_tokens":3}}}}"#);
            assert!(serde_json::from_str::<Value>(&text).is_err(), "{text}");
            assert_eq!(
                from_body(Api::Openai, text.as_bytes()).input,
                Some(3),
                "{text}"
            );
        }
        for broken in [
            r#"{"usage":{"prompt_tokens":3},}"#,
            r#"{"usage":{"prompt_tokens":3},"x":[1,]}"#,
            r#"{"usage":{"prompt_tokens":3},"x":"\q"}"#,
            r#"{"usage":{"prompt_tokens":03}}"#,
            r#"{"usage":{"prompt_tokens":3}}{}"#,
            r#"{"usage":{"prompt_tokens":3},"x":"#,
        ] {
            let read = from_body(Api::Openai, broken.as_bytes());
            assert_eq!(read, Reported::default(), "{broken}");
        }
    }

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

    /// What the scan makes of answers no upstream should send is what a full
    /// parse would.
    #[test]
    fn usage_is_read_as_a_whole_parse_would_read_it() {
        let some = |input, output| Reported { input, output };
        for (body, expected) in [
            // The last of a repeated field, and a key written with escapes.
            (
                r#"{"usage":{"prompt_tokens":1},"usage":{"prompt_tokens":2,"prompt_tokens":3}}"#,
                some(Some(3), None),
            ),
            (r#"{"\u0075sage":{"prompt_tokens":4}}"#, some(Some(4), None)),
            // Only the top level counts, and only whole numbers.
            (
                r#"{"choices":[{"usage":{"prompt_tokens":5}}]}"#,
                some(None, None),
            ),
            (
                r#"{"usage":{"prompt_tokens":-1,"completion_tokens":1.5}}"#,
                some(None, None),
            ),
            (
                r#"{"usage":{"prompt_tokens":"6","completion_tokens":7}}"#,
                some(None, Some(7)),
            ),
            (r#"{"usage":null}"#, some(None, None)),
            (r#"{"usage":[1]}"#, some(None, None)),
            // Not JSON to its end.
            (r#"{"usage":{"prompt_tokens":8}"#, some(None, None)),
            (r#"{"usage":{"prompt_tokens":8}} x"#, some(None, None)),
            (r#"[{"usage":{"prompt_tokens":8}}]"#, some(None, None)),
        ] {
            assert_eq!(from_body(Api::Openai, body.as_bytes()), expected, "{body}");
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
