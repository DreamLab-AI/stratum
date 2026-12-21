//! The controller's attestation of a provider dispatch.
//!
//! When the controller forwards a member's signed shared-tool call to the
//! operator broker over `--provider-socket`, it has already verified the
//! member's NIP-98 signature and looked up the installation. The frame it
//! sends carries the owner, generation and dispatch as plain JSON, which
//! anyone who can write to a socket further down the chain could also
//! write. An attestation is the controller's own signature over those
//! facts, so a service behind the broker (the team memory store) can check
//! them against the controller's public key instead of believing the
//! broker.
//!
//! The envelope is a NIP-01 event signed with BIP-340 through
//! `stratum-node-core` (which delegates to `k256`); nothing here touches
//! curve arithmetic. Its kind and tags are a node-internal convention, not a
//! published format: the event is never sent to a relay.
//!
//! Tags, each exactly once and no others: `actor` (the member's 64 lower-case
//! hex digit key), `generation` (decimal), `dispatch` (the controller's
//! 32 hex digit dispatch id), `tool`, `op` when the call names an
//! operation (`stratum_provider.input_type`), and `call` when the call's
//! space and input can be bound (see below). The content is fixed.
//!
//! ## What the call does: the `call` tag
//!
//! Who calls is not enough: a party that can read a member's frame within
//! the window could otherwise keep the actor, generation, dispatch and
//! operation and rewrite the input (another value, another delete target)
//! or the space, and spend the dispatch first. So the attestation also
//! carries `call`, the SHA-256, as 64 lower-case hex digits, of the
//! [canonical encoding](canonical_json) of the object
//!
//! ```text
//! {"input": <input>, "op": <op or null>, "space": <space>}
//! ```
//!
//! computed by [`call_digest`]. On the controller's side `space` is the
//! signed `stratum_provider.data_class`, `op` is
//! `stratum_provider.input_type` and `input` is the JSON value that the
//! signed `stratum_provider.input` string holds, which is what a broker
//! forwards as the `team_memory` call's `space`, `op` and `input`. When the
//! string is not JSON in the canonical subset (a speech request's plain
//! text, say) or `data_class` is absent, the attestation has no `call` tag,
//! and a service that requires one refuses it. A broker that rewrites the
//! input (a privacy filter that redacts) therefore cannot forward to a
//! service that checks `call`: the rewritten call is refused.
//!
//! **Wire format.** The `call` tag was added on 21 December 2026, before any
//! deployment turned attestation on; a verifier from before that date
//! refuses an attestation carrying it as malformed.
//!
//! ## The canonical encoding
//!
//! [`canonical_json`] writes a JSON value as RFC 8785 (JSON
//! Canonicalization Scheme) does, restricted to values whose numbers are
//! integers of magnitude at most 2^53 - 1 ([`MAX_CANONICAL_INTEGER`]); any
//! other number makes the value non-canonical and the function returns
//! `None`, so there is never a question of how a fraction or a large
//! integer is written. Precisely:
//!
//! - no whitespace anywhere;
//! - `null`, `true`, `false` as written;
//! - an integer in decimal, with a leading `-` when negative and no other
//!   sign, leading zero, fraction or exponent. A number written with a
//!   fraction or exponent, even `1.0` or `1e2`, and `-0`, are read as
//!   non-integers and refused;
//! - a string in double quotes, with `"` and `\` escaped by a backslash,
//!   U+0008, U+0009, U+000A, U+000C and U+000D as `\b`, `\t`, `\n`, `\f`
//!   and `\r`, every other code point below U+0020 as `\u00` and two
//!   lower-case hex digits, and every other code point (including `/`,
//!   U+007F and all non-ASCII) as its UTF-8 bytes;
//! - an array's elements in order, separated by `,`;
//! - an object's members sorted by their names compared as sequences of
//!   UTF-16 code units (RFC 8785, section 3.2.3), each written as name, `:`,
//!   value, separated by `,`. A parsed object cannot hold a name twice.
//!
//! ```
//! use stratum_node_core::{NostrSecretKey, UnixTime};
//! use stratum_work_wire::attest::{call_digest, sign, verify, Dispatch};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let input = serde_json::json!({"value": "meet at ten"});
//! let call = call_digest("team-alpha", Some("put"), &input).ok_or("not canonical")?;
//! let controller = NostrSecretKey::from_hex(&"07".repeat(32))?;
//! let now = UnixTime::from_secs(1_800_000_000);
//! let facts = Dispatch {
//!     actor: &"ab".repeat(32),
//!     generation: 3,
//!     dispatch: &"cd".repeat(16),
//!     tool: "shared_memory",
//!     op: Some("put"),
//!     call: Some(&call),
//! };
//! let json = sign(&controller, &facts, now, &[0u8; 32])?;
//! let seen = verify(&json, &controller.public(), now)?;
//! assert_eq!(seen.generation, 3);
//! assert_eq!(seen.op.as_deref(), Some("put"));
//! // The store recomputes the digest from the call it was given.
//! let input = serde_json::json!({"value": "meet at ten"});
//! assert_eq!(
//!     seen.call.as_deref(),
//!     call_digest("team-alpha", Some("put"), &input).as_deref()
//! );
//! # Ok(())
//! # }
//! ```

use serde_json::Value;
use sha2::{Digest as _, Sha256};
use stratum_node_core::{
    DidNostr, NostrSecretKey, SignError, SignedEvent, UnixTime, UnsignedEvent,
};

/// The event kind of an attestation. In the ephemeral range, and distinct
/// from NIP-98's 27235, so a request signature can never stand for one.
pub const KIND: u16 = 27_240;

/// The fixed content of an attestation.
pub const CONTENT: &str = "stratum provider dispatch";

/// How old an attestation may be, in seconds, when it is checked. The
/// controller signs just before it connects to the broker, which has four
/// seconds to answer, so a minute covers a slow privacy filter and modest
/// clock difference while keeping a captured attestation short-lived.
pub const MAX_AGE_SECS: u64 = 60;

/// How far in the future an attestation's time may be, for clock skew.
pub const MAX_SKEW_SECS: u64 = 5;

/// The facts the controller attests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dispatch<'a> {
    /// The member's key, 64 lower-case hex digits, as NIP-98 verified it.
    pub actor: &'a str,
    /// The installation's generation.
    pub generation: u64,
    /// The controller's dispatch id, 32 lower-case hex digits.
    pub dispatch: &'a str,
    /// The shared tool called.
    pub tool: &'a str,
    /// The operation the call names, if any.
    pub op: Option<&'a str>,
    /// [`call_digest`] of the call's space, operation and input, when they
    /// can be bound (64 lower-case hex digits).
    pub call: Option<&'a str>,
}

/// What a verified attestation says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attested {
    /// The member's key, 64 lower-case hex digits.
    pub actor: String,
    /// The installation's generation.
    pub generation: u64,
    /// The controller's dispatch id.
    pub dispatch: String,
    /// The shared tool called.
    pub tool: String,
    /// The operation, if the call named one.
    pub op: Option<String>,
    /// [`call_digest`] of the call's space, operation and input, if bound.
    pub call: Option<String>,
    /// When the controller signed it.
    pub created_at: UnixTime,
}

/// Why an attestation was not accepted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AttestError {
    /// The JSON is not a validly signed NIP-01 event.
    #[error("attestation is not a validly signed event")]
    Unsigned,
    /// The event is signed by a key other than the controller's.
    #[error("attestation is not signed by the controller")]
    WrongSigner,
    /// The event is not an attestation (wrong kind or content).
    #[error("event is not a provider dispatch attestation")]
    WrongKind,
    /// A tag is missing, repeated, unknown or malformed.
    #[error("attestation tags are malformed")]
    Malformed,
    /// The attestation is older than [`MAX_AGE_SECS`] or more than
    /// [`MAX_SKEW_SECS`] in the future.
    #[error("attestation is stale or from the future")]
    Stale,
}

fn valid_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Signs `facts` as the controller at `now`, with BIP-340 auxiliary
/// randomness `aux_rand`, and returns the event JSON.
///
/// # Errors
///
/// As for [`NostrSecretKey::sign_event`]: in practice only when a field
/// holds a control character, which the controller's own ids never do.
pub fn sign(
    key: &NostrSecretKey,
    facts: &Dispatch<'_>,
    now: UnixTime,
    aux_rand: &[u8; 32],
) -> Result<String, SignError> {
    let mut event = UnsignedEvent::new(KIND, now)
        .with_tag(["actor", facts.actor])
        .with_tag(["generation", &facts.generation.to_string()])
        .with_tag(["dispatch", facts.dispatch])
        .with_tag(["tool", facts.tool]);
    if let Some(op) = facts.op {
        event = event.with_tag(["op", op]);
    }
    if let Some(call) = facts.call {
        event = event.with_tag(["call", call]);
    }
    Ok(key
        .sign_event(&event.with_content(CONTENT), aux_rand)?
        .to_json())
}

/// Verifies `json` as an attestation signed by `controller` and fresh at
/// `now`, and returns what it says.
///
/// # Errors
///
/// An [`AttestError`] naming the first check that failed.
pub fn verify(json: &str, controller: &DidNostr, now: UnixTime) -> Result<Attested, AttestError> {
    let event = SignedEvent::from_json(json.as_bytes()).map_err(|_| AttestError::Unsigned)?;
    if event.author() != *controller {
        return Err(AttestError::WrongSigner);
    }
    if event.kind() != KIND || event.content() != CONTENT {
        return Err(AttestError::WrongKind);
    }
    let at = event.created_at().as_secs();
    if at.saturating_add(MAX_AGE_SECS) < now.as_secs()
        || at > now.as_secs().saturating_add(MAX_SKEW_SECS)
    {
        return Err(AttestError::Stale);
    }
    let (mut actor, mut generation, mut dispatch, mut tool, mut op, mut call) =
        (None, None, None, None, None, None);
    for tag in event.tags() {
        let [name, value] = tag.as_slice() else {
            return Err(AttestError::Malformed);
        };
        let slot = match name.as_str() {
            "actor" => &mut actor,
            "generation" => &mut generation,
            "dispatch" => &mut dispatch,
            "tool" => &mut tool,
            "op" => &mut op,
            "call" => &mut call,
            _ => return Err(AttestError::Malformed),
        };
        if slot.replace(value.clone()).is_some() {
            return Err(AttestError::Malformed);
        }
    }
    let (Some(actor), Some(generation), Some(dispatch), Some(tool)) =
        (actor, generation, dispatch, tool)
    else {
        return Err(AttestError::Malformed);
    };
    let generation = generation
        .parse::<u64>()
        .ok()
        .filter(|g| g.to_string() == generation)
        .ok_or(AttestError::Malformed)?;
    if !valid_hex(&actor, 64)
        || !valid_hex(&dispatch, 32)
        || tool.is_empty()
        || call.as_deref().is_some_and(|c| !valid_hex(c, 64))
    {
        return Err(AttestError::Malformed);
    }
    Ok(Attested {
        actor,
        generation,
        dispatch,
        tool,
        op,
        call,
        created_at: event.created_at(),
    })
}

/// The largest integer magnitude, 2^53 - 1, that [`canonical_json`]
/// accepts: the range every JSON implementation reads exactly.
pub const MAX_CANONICAL_INTEGER: u64 = (1 << 53) - 1;

/// Writes `value` in the canonical encoding described in the [module
/// documentation](self#the-canonical-encoding): RFC 8785 restricted to
/// integers of magnitude at most [`MAX_CANONICAL_INTEGER`]. Returns `None`
/// for a value holding any other number.
///
/// ```
/// use stratum_work_wire::attest::canonical_json;
///
/// let v = serde_json::json!({"b": [1, -2, null], "a": "x\ny", "é": true});
/// assert_eq!(
///     canonical_json(&v).as_deref(),
///     Some(r#"{"a":"x\ny","b":[1,-2,null],"é":true}"#)
/// );
/// assert_eq!(canonical_json(&serde_json::json!(1.5)), None);
/// ```
#[must_use]
pub fn canonical_json(value: &Value) -> Option<String> {
    let mut out = String::new();
    write_canonical(value, &mut out)?;
    Some(out)
}

fn write_canonical(value: &Value, out: &mut String) -> Option<()> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            let magnitude = n
                .as_u64()
                .or_else(|| n.as_i64().map(i64::unsigned_abs))
                .filter(|m| *m <= MAX_CANONICAL_INTEGER)?;
            if n.as_i64().is_some_and(i64::is_negative) {
                out.push('-');
            }
            out.push_str(&magnitude.to_string());
        }
        // serde_json escapes exactly the set RFC 8785 does, in the same
        // forms (lower-case hex), and writes everything else as UTF-8.
        Value::String(s) => out.push_str(&serde_json::to_string(s).ok()?),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out)?;
            }
            out.push(']');
        }
        Value::Object(members) => {
            let mut sorted: Vec<_> = members.iter().collect();
            sorted.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (i, (name, item)) in sorted.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(name).ok()?);
                out.push(':');
                write_canonical(item, out)?;
            }
            out.push('}');
        }
    }
    Some(())
}

/// The SHA-256, as 64 lower-case hex digits, of the [canonical
/// encoding](canonical_json) of `{"input": input, "op": op, "space":
/// space}`, with an absent `op` written as `null`. `None` when `input` is
/// not canonical.
///
/// ```
/// use stratum_work_wire::attest::call_digest;
///
/// let input = serde_json::json!({"id": "0a", "version": "0b"});
/// let reordered = serde_json::json!({"version": "0b", "id": "0a"});
/// assert_eq!(
///     call_digest("team-alpha", Some("delete"), &input),
///     call_digest("team-alpha", Some("delete"), &reordered)
/// );
/// assert_ne!(
///     call_digest("team-alpha", Some("delete"), &input),
///     call_digest("team-bravo", Some("delete"), &input)
/// );
/// ```
#[must_use]
pub fn call_digest(space: &str, op: Option<&str>, input: &Value) -> Option<String> {
    let mut bound = serde_json::Map::new();
    bound.insert("input".into(), input.clone());
    bound.insert("op".into(), op.map_or(Value::Null, Value::from));
    bound.insert("space".into(), Value::from(space));
    let text = canonical_json(&Value::Object(bound))?;
    Some(hex::encode(Sha256::digest(text.as_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u8) -> NostrSecretKey {
        NostrSecretKey::from_hex(&format!("{n:02x}").repeat(32)).expect("test key")
    }

    fn facts() -> (String, String) {
        ("ab".repeat(32), "cd".repeat(16))
    }

    #[test]
    fn a_fresh_attestation_by_the_controller_is_read_back_exactly() {
        let (actor, dispatch) = facts();
        let call = "ef".repeat(32);
        let now = UnixTime::from_secs(1_800_000_000);
        let d = Dispatch {
            actor: &actor,
            generation: 7,
            dispatch: &dispatch,
            tool: "shared_memory",
            op: Some("delete"),
            call: Some(&call),
        };
        let json = sign(&key(1), &d, now, &[9; 32]).expect("sign");
        let seen = verify(&json, &key(1).public(), now).expect("verify");
        assert_eq!(
            seen,
            Attested {
                actor,
                generation: 7,
                dispatch,
                tool: "shared_memory".into(),
                op: Some("delete".into()),
                call: Some(call),
                created_at: now,
            }
        );
    }

    #[test]
    fn another_signer_a_stale_time_and_tampering_are_refused() {
        let (actor, dispatch) = facts();
        let now = UnixTime::from_secs(1_800_000_000);
        let d = Dispatch {
            actor: &actor,
            generation: 7,
            dispatch: &dispatch,
            tool: "shared_memory",
            op: None,
            call: None,
        };
        let json = sign(&key(1), &d, now, &[0; 32]).expect("sign");
        assert_eq!(
            verify(&json, &key(2).public(), now),
            Err(AttestError::WrongSigner)
        );
        let late = UnixTime::from_secs(now.as_secs() + MAX_AGE_SECS + 1);
        assert_eq!(
            verify(&json, &key(1).public(), late),
            Err(AttestError::Stale)
        );
        let early = UnixTime::from_secs(now.as_secs() - MAX_SKEW_SECS - 1);
        assert_eq!(
            verify(&json, &key(1).public(), early),
            Err(AttestError::Stale)
        );
        let edited = json.replace("\"7\"", "\"8\"");
        assert_ne!(edited, json);
        assert_eq!(
            verify(&edited, &key(1).public(), now),
            Err(AttestError::Unsigned)
        );
        // A correctly signed event of another kind is not an attestation.
        let other = key(1)
            .sign_event(
                &UnsignedEvent::new(27_235, now).with_content(CONTENT),
                &[0; 32],
            )
            .expect("sign")
            .to_json();
        assert_eq!(
            verify(&other, &key(1).public(), now),
            Err(AttestError::WrongKind)
        );
        // Repeated or unknown tags are refused even when signed.
        let doubled = key(1)
            .sign_event(
                &UnsignedEvent::new(KIND, now)
                    .with_tag(["actor", &actor])
                    .with_tag(["actor", &actor])
                    .with_tag(["generation", "7"])
                    .with_tag(["dispatch", &dispatch])
                    .with_tag(["tool", "shared_memory"])
                    .with_content(CONTENT),
                &[0; 32],
            )
            .expect("sign")
            .to_json();
        assert_eq!(
            verify(&doubled, &key(1).public(), now),
            Err(AttestError::Malformed)
        );
    }

    /// RFC 8785, section 3.2.3: members sorted by UTF-16 code units, so
    /// U+1F600 (a surrogate pair, 0xD83D...) sorts before U+FB33, unlike a
    /// UTF-8 byte order; U+0080 is written as UTF-8 and the carriage
    /// return as `\r`.
    #[test]
    fn member_order_follows_rfc_8785_utf16_order() {
        let v: Value = serde_json::from_str(
            r#"{"\u20ac":1,"\r":2,"\ufb33":3,"1":4,"\ud83d\ude00":5,"\u0080":6,"\u00f6":7}"#,
        )
        .expect("vector");
        assert_eq!(
            canonical_json(&v).expect("canonical"),
            "{\"\\r\":2,\"1\":4,\"\u{80}\":6,\"\u{f6}\":7,\"\u{20ac}\":1,\"\u{1f600}\":5,\"\u{fb33}\":3}"
        );
    }

    /// Strings: the two-character escapes, `\u00xx` in lower case for the
    /// other controls, and nothing else escaped. Integers in plain decimal
    /// up to 2^53 - 1; anything else is not canonical.
    #[test]
    fn strings_and_numbers_are_written_exactly_and_floats_are_refused() {
        let s = "\u{8}\t\n\u{c}\r\"\\\u{1}\u{1f}/\u{7f}é";
        assert_eq!(
            canonical_json(&Value::from(s)).expect("canonical"),
            "\"\\b\\t\\n\\f\\r\\\"\\\\\\u0001\\u001f/\u{7f}é\""
        );
        let ints: Value =
            serde_json::from_str("[0,-1,9007199254740991,-9007199254740991]").expect("ints");
        assert_eq!(
            canonical_json(&ints).as_deref(),
            Some("[0,-1,9007199254740991,-9007199254740991]")
        );
        for refused in [
            "9007199254740992",
            "-9007199254740992",
            "1.5",
            "1e2",
            "1.0",
            "-0",
            "[{\"a\":0.1}]",
        ] {
            let v: Value = serde_json::from_str(refused).expect("number");
            assert_eq!(canonical_json(&v), None, "{refused}");
            assert_eq!(
                call_digest("team-alpha", Some("put"), &v),
                None,
                "{refused}"
            );
        }
        let nested: Value =
            serde_json::from_str(" { \"b\" : [ true , false , null ] , \"a\" : { } } ")
                .expect("nested");
        assert_eq!(
            canonical_json(&nested).as_deref(),
            Some(r#"{"a":{},"b":[true,false,null]}"#)
        );
    }

    /// The digests, computed independently with `printf '%s' <canonical
    /// text> | sha256sum`.
    #[test]
    fn call_digest_vectors() {
        assert_eq!(
            call_digest(
                "team-alpha",
                Some("put"),
                &serde_json::json!({"value":"meet at ten"})
            )
            .as_deref(),
            Some("b7b0b4f518fcb708d415933ee929b2f8862f4b2cd1054584c59495dee4fe001f")
        );
        let target: Value = serde_json::from_str(
            r#"{"version":"0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b","id":"0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a"}"#,
        )
        .expect("target");
        assert_eq!(
            call_digest("team-alpha", Some("delete"), &target).as_deref(),
            Some("7bea38f286c3772e79d22dfb31f45b8564b0d8907c536c78e870dc9ca6e0a9a0")
        );
        assert_eq!(
            call_digest("private", None, &serde_json::json!({})).as_deref(),
            Some("e838c5be0aca0cd36c75409301106134aa93e27adb22c82e1c81590cd2921cfb")
        );
    }

    /// A `call` tag must be 64 lower-case hex digits, at most once.
    #[test]
    fn a_malformed_or_repeated_call_tag_is_refused() {
        let (actor, dispatch) = facts();
        let now = UnixTime::from_secs(1_800_000_000);
        let signed = |calls: &[&str]| {
            let mut e = UnsignedEvent::new(KIND, now)
                .with_tag(["actor", &actor])
                .with_tag(["generation", "7"])
                .with_tag(["dispatch", &dispatch])
                .with_tag(["tool", "shared_memory"]);
            for c in calls {
                e = e.with_tag(["call", c]);
            }
            key(1)
                .sign_event(&e.with_content(CONTENT), &[0; 32])
                .expect("sign")
                .to_json()
        };
        let good = "ab".repeat(32);
        assert_eq!(
            verify(&signed(&[&good]), &key(1).public(), now)
                .expect("control")
                .call,
            Some(good.clone())
        );
        for bad in [
            signed(&[&"AB".repeat(32)]),
            signed(&[&"ab".repeat(31)]),
            signed(&[&good, &good]),
        ] {
            assert_eq!(
                verify(&bad, &key(1).public(), now),
                Err(AttestError::Malformed)
            );
        }
    }
}
