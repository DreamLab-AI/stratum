//! Joining: the invitation, the node's notice and the membership operation.

use std::fmt;

use serde::Deserialize;
use stratum_node_core::{
    admission_notice_v1_sha256, DidNostr, InvitationId, MemberState, PodPath, Sha256Digest,
};

/// Why invitation text is not an invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvitationProblem;

impl fmt::Display for InvitationProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("An invitation is 32 characters, the digits 0 to 9 and the letters a to f.")
    }
}

impl std::error::Error for InvitationProblem {}

/// Reads an invitation as pasted or as carried in the fragment:
/// surrounding whitespace is ignored, and the rest must be the 32
/// lower-case hex digits `stratum invite` prints.
///
/// # Errors
///
/// Returns [`InvitationProblem`] for anything else.
///
/// # Examples
///
/// ```
/// use stratum_web_core::parse_invitation;
///
/// assert!(parse_invitation(" 00112233445566778899aabbccddeeff\n").is_ok());
/// assert!(parse_invitation("00112233445566778899AABBCCDDEEFF").is_err());
/// assert!(parse_invitation("").is_err());
/// ```
pub fn parse_invitation(text: &str) -> Result<InvitationId, InvitationProblem> {
    text.trim().parse().map_err(|_| InvitationProblem)
}

/// The node's answer to `GET /api/v1/admission/notice`, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// The node's own identifier, which the admission claim names.
    pub node: DidNostr,
    /// The notice text the joiner accepts.
    pub text: String,
    /// The SHA-256 of the text, which the admission claim carries.
    pub sha256: Sha256Digest,
}

/// Why the node's notice is not acted on. Nothing is signed after one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeProblem {
    /// The answer is not the notice object.
    Unreadable,
    /// The node says its origin is not the one this page was served from.
    OtherOrigin,
    /// The text does not hash to the digest sent with it.
    HashMismatch,
    /// The text is not the admission notice this page knows.
    UnknownNotice,
}

impl fmt::Display for NoticeProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unreadable => "The node's admission notice could not be read.",
            Self::OtherOrigin => {
                "The node reports a different address from the one this page was opened at, so \
                 nothing was signed."
            }
            Self::HashMismatch => {
                "The node's admission notice does not match its own checksum, so nothing was \
                 signed."
            }
            Self::UnknownNotice => {
                "The node's admission notice is not the one this page knows, so nothing was \
                 signed. Use an up-to-date `stratum` client to read and accept it."
            }
        })
    }
}

impl std::error::Error for NoticeProblem {}

#[derive(Deserialize)]
struct WireNotice {
    node: DidNostr,
    origin: String,
    notice: String,
    notice_sha256: Sha256Digest,
}

/// Checks the node's notice as `stratum join` does: the origin it reports
/// is `origin`, the text hashes to the digest beside it, and that digest is
/// the admission notice this build knows.
///
/// # Errors
///
/// Returns the [`NoticeProblem`] naming the first failed check.
pub fn check_notice(body: &[u8], origin: &str) -> Result<Notice, NoticeProblem> {
    let wire: WireNotice = serde_json::from_slice(body).map_err(|_| NoticeProblem::Unreadable)?;
    if wire.origin != origin {
        return Err(NoticeProblem::OtherOrigin);
    }
    let received = Sha256Digest::of(wire.notice.as_bytes());
    if received != wire.notice_sha256 {
        return Err(NoticeProblem::HashMismatch);
    }
    if received != admission_notice_v1_sha256() {
        return Err(NoticeProblem::UnknownNotice);
    }
    Ok(Notice {
        node: wire.node,
        text: wire.notice,
        sha256: received,
    })
}

/// The signer's own membership, from `GET /api/v1/admission/operation` or
/// the answer to a redemption or a confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    /// The membership's operation, named again when confirming. Empty in a
    /// confirmation's answer, which does not carry it.
    pub operation_id: String,
    /// Whose membership it is.
    pub did: DidNostr,
    /// Its state.
    pub state: MemberState,
    /// The pod's address; empty while the membership is only reserved.
    pub pod_url: String,
    /// The node's last provisioning error, if it reported one.
    pub last_error: Option<String>,
}

#[derive(Deserialize)]
struct WireOperation {
    #[serde(default)]
    operation_id: String,
    did: DidNostr,
    state: MemberState,
    pod_url: String,
    #[serde(default)]
    last_error: Option<String>,
}

/// Reads a membership answer, or `None` when it is not one (including a
/// state this build does not know).
pub fn parse_operation(body: &[u8]) -> Option<Operation> {
    let wire: WireOperation = serde_json::from_slice(body).ok()?;
    Some(Operation {
        operation_id: wire.operation_id,
        did: wire.did,
        state: wire.state,
        pod_url: wire.pod_url,
        last_error: wire
            .last_error
            .map(|text| text.chars().filter(|c| !c.is_control()).take(200).collect()),
    })
}

/// Why a membership answer is not trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationProblem {
    /// It is about another key.
    OtherMember,
    /// It names a pod address other than this key's pod on this origin.
    OtherPod,
}

impl fmt::Display for OperationProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OtherMember => "The node answered about a different key.",
            Self::OtherPod => "The node reports a pod address that is not this key's pod here.",
        })
    }
}

impl std::error::Error for OperationProblem {}

/// Checks that a membership answer is about `me` and names `me`'s pod on
/// `origin`, as `stratum join` does. A membership still `reserved` may
/// leave the address empty.
///
/// # Errors
///
/// Returns the [`OperationProblem`] naming the failed check.
pub fn check_operation(
    operation: &Operation,
    me: &DidNostr,
    origin: &str,
) -> Result<(), OperationProblem> {
    if operation.did != *me {
        return Err(OperationProblem::OtherMember);
    }
    let pod_url = format!("{origin}{}", PodPath::pod_root(me));
    let pending = operation.state == MemberState::Reserved && operation.pod_url.is_empty();
    if operation.pod_url != pod_url && !pending {
        return Err(OperationProblem::OtherPod);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use stratum_node_core::ADMISSION_NOTICE_V1;

    use super::*;

    const ORIGIN: &str = "https://stratum.example";
    const KEY: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

    fn me() -> DidNostr {
        DidNostr::from_hex(KEY).expect("a valid key")
    }

    fn notice_body(origin: &str, text: &str, sha256: &str) -> Vec<u8> {
        serde_json::json!({
            "node": format!("did:nostr:{KEY}"),
            "origin": origin,
            "notice": text,
            "notice_sha256": sha256,
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn the_known_notice_from_this_origin_is_accepted() {
        let sha = admission_notice_v1_sha256().to_hex();
        let notice = check_notice(&notice_body(ORIGIN, ADMISSION_NOTICE_V1, &sha), ORIGIN)
            .expect("accepted");
        assert_eq!(notice.node, me());
        assert_eq!(notice.text, ADMISSION_NOTICE_V1);
        assert_eq!(notice.sha256, admission_notice_v1_sha256());
    }

    #[test]
    fn a_notice_that_fails_a_check_is_refused_before_anything_is_signed() {
        let sha = admission_notice_v1_sha256().to_hex();
        let other_text = "Different words.";
        let other_sha = Sha256Digest::of(other_text.as_bytes()).to_hex();
        for (body, problem) in [
            (
                notice_body("https://elsewhere.example", ADMISSION_NOTICE_V1, &sha),
                NoticeProblem::OtherOrigin,
            ),
            (
                notice_body(ORIGIN, other_text, &sha),
                NoticeProblem::HashMismatch,
            ),
            (
                notice_body(ORIGIN, other_text, &other_sha),
                NoticeProblem::UnknownNotice,
            ),
            (b"{}".to_vec(), NoticeProblem::Unreadable),
        ] {
            assert_eq!(check_notice(&body, ORIGIN), Err(problem));
        }
    }

    fn operation(state: &str, pod_url: &str) -> Operation {
        let body = serde_json::json!({
            "operation_id": "op-1",
            "did": format!("did:nostr:{KEY}"),
            "state": state,
            "pod_url": pod_url,
        });
        parse_operation(body.to_string().as_bytes()).expect("an operation")
    }

    #[test]
    fn an_operation_must_be_about_this_key_and_this_pod() {
        let pod = format!("{ORIGIN}/pods/{KEY}/");
        assert_eq!(
            check_operation(&operation("active", &pod), &me(), ORIGIN),
            Ok(())
        );
        assert_eq!(
            check_operation(&operation("reserved", ""), &me(), ORIGIN),
            Ok(())
        );
        assert_eq!(
            check_operation(&operation("active", ""), &me(), ORIGIN),
            Err(OperationProblem::OtherPod)
        );
        assert_eq!(
            check_operation(
                &operation("active", "https://elsewhere.example/pods/x/"),
                &me(),
                ORIGIN
            ),
            Err(OperationProblem::OtherPod)
        );
        let other =
            DidNostr::from_hex("c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5")
                .expect("a valid key");
        assert_eq!(
            check_operation(&operation("active", &pod), &other, ORIGIN),
            Err(OperationProblem::OtherMember)
        );
    }

    #[test]
    fn an_unknown_state_or_shape_is_not_an_operation() {
        assert_eq!(parse_operation(b"{}"), None);
        let odd = serde_json::json!({
            "operation_id": "op-1",
            "did": format!("did:nostr:{KEY}"),
            "state": "frozen",
            "pod_url": "",
        });
        assert_eq!(parse_operation(odd.to_string().as_bytes()), None);
    }

    #[test]
    fn a_provisioning_error_is_made_plain() {
        let body = serde_json::json!({
            "operation_id": "op-1",
            "did": format!("did:nostr:{KEY}"),
            "state": "reserved",
            "pod_url": "",
            "last_error": "pod\u{7} server\nunreachable",
        });
        let operation = parse_operation(body.to_string().as_bytes()).expect("an operation");
        assert_eq!(
            operation.last_error.as_deref(),
            Some("pod serverunreachable")
        );
    }
}
