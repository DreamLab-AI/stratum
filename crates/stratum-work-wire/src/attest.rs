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
//! 32 hex digit dispatch id), `tool`, and `op` when the call names an
//! operation (`stratum_provider.input_type`). The content is fixed.
//!
//! ```
//! use stratum_node_core::{NostrSecretKey, UnixTime};
//! use stratum_work_wire::attest::{sign, verify, Dispatch};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let controller = NostrSecretKey::from_hex(&"07".repeat(32))?;
//! let now = UnixTime::from_secs(1_800_000_000);
//! let facts = Dispatch {
//!     actor: &"ab".repeat(32),
//!     generation: 3,
//!     dispatch: &"cd".repeat(16),
//!     tool: "shared_memory",
//!     op: Some("put"),
//! };
//! let json = sign(&controller, &facts, now, &[0u8; 32])?;
//! let seen = verify(&json, &controller.public(), now)?;
//! assert_eq!(seen.generation, 3);
//! assert_eq!(seen.op.as_deref(), Some("put"));
//! # Ok(())
//! # }
//! ```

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
    let (mut actor, mut generation, mut dispatch, mut tool, mut op) =
        (None, None, None, None, None);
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
    if !valid_hex(&actor, 64) || !valid_hex(&dispatch, 32) || tool.is_empty() {
        return Err(AttestError::Malformed);
    }
    Ok(Attested {
        actor,
        generation,
        dispatch,
        tool,
        op,
        created_at: event.created_at(),
    })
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
        let now = UnixTime::from_secs(1_800_000_000);
        let d = Dispatch {
            actor: &actor,
            generation: 7,
            dispatch: &dispatch,
            tool: "shared_memory",
            op: Some("delete"),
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
}
