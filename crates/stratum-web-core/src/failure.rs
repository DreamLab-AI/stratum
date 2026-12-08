//! What went wrong, and how the page says so.

use serde::Deserialize;

use crate::sign::SignedEventProblem;

/// The longest server-supplied text shown in a message.
const MAX_SERVER_TEXT: usize = 200;

/// A refusal from the node: its status, its code and its message.
///
/// The node's routes answer a failure with `{"error":{"code","message"}}`.
/// The pod server's own refusals have no such body, and get a code from the
/// status, as the command-line client gives them.
///
/// # Examples
///
/// ```
/// use stratum_web_core::Refusal;
///
/// let body = br#"{"error":{"code":"suspended","message":"the member is suspended"}}"#;
/// let refusal = Refusal::from_response(403, body);
/// assert_eq!(refusal.code, "suspended");
/// assert_eq!(Refusal::from_response(412, b"").code, "precondition_failed");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The HTTP status.
    pub status: u16,
    /// The error code: the envelope's, or one derived from the status.
    pub code: String,
    /// The node's message, shortened and stripped of control characters;
    /// empty when the answer had no envelope.
    pub message: String,
    /// The `Retry-After` seconds, when the answer carried them.
    pub retry_after: Option<u64>,
    /// How far this device's clock is ahead of the answer's `Date`, in
    /// seconds, when the answer carried one.
    pub clock_ahead_secs: Option<i64>,
}

#[derive(Deserialize)]
struct Envelope {
    error: Detail,
}

#[derive(Deserialize)]
struct Detail {
    code: String,
    #[serde(default)]
    message: String,
}

impl Refusal {
    /// Reads a failing answer's status and body.
    pub fn from_response(status: u16, body: &[u8]) -> Self {
        let (code, message) = match serde_json::from_slice::<Envelope>(body) {
            Ok(envelope) => (plain(&envelope.error.code), plain(&envelope.error.message)),
            Err(_) => (code_for_status(status), String::new()),
        };
        Self {
            status,
            code,
            message,
            retry_after: None,
            clock_ahead_secs: None,
        }
    }

    /// Adds the `Retry-After` value, read as whole seconds.
    #[must_use]
    pub fn with_retry_after(mut self, value: Option<&str>) -> Self {
        self.retry_after = value.and_then(|text| text.trim().parse().ok());
        self
    }

    /// Adds the difference between this device's clock and the answer's
    /// `Date`.
    #[must_use]
    pub fn with_clock_ahead(mut self, secs: Option<i64>) -> Self {
        self.clock_ahead_secs = secs;
        self
    }

    /// Returns `true` when the code is `code`.
    pub fn is(&self, code: &str) -> bool {
        self.code == code
    }
}

/// Removes control characters and shortens text a server supplied.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_SERVER_TEXT)
        .collect()
}

/// The code for a status that came with no envelope.
fn code_for_status(status: u16) -> String {
    match status {
        400 => "bad_request",
        401 => "unauthorized",
        403 => "forbidden",
        404 => "not_found",
        405 => "method_not_allowed",
        408 => "request_timeout",
        409 => "conflict",
        412 => "precondition_failed",
        413 => "payload_too_large",
        415 => "unsupported_media_type",
        421 => "misdirected_request",
        429 => "too_many_requests",
        500 => "internal",
        502 => "bad_gateway",
        504 => "gateway_timeout",
        507 => "insufficient_storage",
        other => return format!("http_{other}"),
    }
    .to_owned()
}

/// Why a request produced no usable answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The node refused it.
    Refused(Refusal),
    /// The member, or the extension, declined to sign. A decision, never
    /// retried by the page. The text is the extension's own.
    Declined(String),
    /// The extension is locked. The text is the extension's own.
    Locked(String),
    /// There is no `window.nostr`.
    NoExtension,
    /// A signed request was planned while the page had no key. The
    /// extension was not asked and nothing was sent.
    NoKey,
    /// The extension returned an event the page will not send.
    BadEvent(SignedEventProblem),
    /// The request failed before any answer arrived. For a write, the node
    /// may or may not have acted.
    Network,
    /// The answer was longer than the page reads.
    TooLarge,
    /// The answer was not what the API contract says.
    Unreadable(&'static str),
}

/// Whether a request only reads, or would change something on the node.
///
/// It decides what a lost answer means: a read can simply be asked again; a
/// write may have happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    /// The request changes nothing.
    Read,
    /// The request writes, deletes or acts.
    Write,
}

/// Says what a failure means, in words for the member.
///
/// # Examples
///
/// ```
/// use stratum_web_core::{describe, Failure, Intent, Refusal};
///
/// let stale = Failure::Refused(Refusal::from_response(401, b"").with_clock_ahead(Some(400)));
/// assert!(describe(&stale, Intent::Read).contains("clock is about 7 minutes ahead"));
/// assert!(describe(&Failure::Network, Intent::Write).contains("may or may not"));
/// ```
pub fn describe(failure: &Failure, intent: Intent) -> String {
    match failure {
        Failure::Refused(refusal) => describe_refusal(refusal),
        Failure::Declined(text) => {
            let detail = plain(text);
            if detail.is_empty() {
                "The signature was declined, so nothing was sent.".to_owned()
            } else {
                format!("The signature was declined, so nothing was sent. ({detail})")
            }
        }
        Failure::Locked(_) => {
            "PodKey is locked. Unlock it, then try again. Nothing was sent.".to_owned()
        }
        Failure::NoExtension => {
            "No signing extension answered. Install or enable PodKey, then check again.".to_owned()
        }
        Failure::NoKey => "Nothing was signed or sent: this page is not using a key at the \
             moment. Continue with PodKey first."
            .to_owned(),
        Failure::BadEvent(problem) => format!("Nothing was sent: {problem}."),
        Failure::Network if intent == Intent::Write => {
            "The answer was lost on the way. The node may or may not \
             have made the change, so it has not been sent again. Reload the list to see what \
             happened."
                .to_owned()
        }
        Failure::Network => {
            "The node could not be reached. Check the connection and try again.".to_owned()
        }
        Failure::TooLarge => "The answer is larger than this page reads. Use the `stratum` \
             command-line client for it."
            .to_owned(),
        Failure::Unreadable(what) => {
            format!("The node's answer could not be read: {what}.")
        }
    }
}

/// The length of the signing window, in seconds, on either side.
const SIGNING_WINDOW_SECS: i64 = 60;

fn describe_refusal(refusal: &Refusal) -> String {
    let retry = refusal
        .retry_after
        .map(|secs| format!(" Try again in {secs} s."))
        .unwrap_or_default();
    match (refusal.status, refusal.code.as_str()) {
        (401, _) => describe_unauthorised(refusal),
        (_, "suspended") => "The administrator has suspended this membership. Nothing can be \
             done with this key on this node until they resume it."
            .to_owned(),
        (_, "invitations_disabled") => {
            "Invitations are closed on this node. Ask its administrator.".to_owned()
        }
        (_, "invitation_refused") => format!(
            "The node did not accept this invitation{}. Check that it was issued for the key \
             shown, or ask the administrator for a new one.",
            reason(refusal)
        ),
        (_, "capacity_exhausted") => {
            "This node has no free place for a new member. Ask its administrator.".to_owned()
        }
        (_, "pod_data_present") => "This key was a member before and its earlier pod data has \
             not been purged. Ask the administrator."
            .to_owned(),
        (_, "workspace_present") => "This key was a member before and its earlier workspace has \
             not been wiped. Ask the administrator."
            .to_owned(),
        (_, "app_forbidden") => {
            "This key is an application's key, which cannot use this page.".to_owned()
        }
        (403, _) => format!("The node refused this request{}.", reason(refusal)),
        (404, _) => "The node has nothing at that address.".to_owned(),
        (409, _) => format!("The node could not do this now{}.", reason(refusal)),
        (412, _) => "It changed, or already exists, so nothing was written. Reload and try again."
            .to_owned(),
        (413, _) => "The node refused this as too large.".to_owned(),
        (421, _) => "This page was opened at a name the node does not answer to. Open it at the \
             node's own address."
            .to_owned(),
        (429, _) => format!("Too many requests.{retry}"),
        (507, _) => "The pod is out of storage, so nothing was written.".to_owned(),
        (503, "gate_unavailable" | "pod_unavailable") | (502 | 504, _) => {
            format!("The node is not ready{}.{retry}", reason(refusal))
        }
        (status, code) => format!("The node answered {status} ({code}){}.", reason(refusal)),
    }
}

/// The node's own message as a trailing clause, when it sent one.
fn reason(refusal: &Refusal) -> String {
    if refusal.message.is_empty() {
        String::new()
    } else {
        format!(": {}", refusal.message)
    }
}

/// A 401 is the signature: stale, replayed or made with a wrong clock.
fn describe_unauthorised(refusal: &Refusal) -> String {
    match refusal.clock_ahead_secs {
        Some(ahead) if ahead.abs() > SIGNING_WINDOW_SECS => {
            let minutes = (ahead.unsigned_abs() + 30) / 60;
            let direction = if ahead > 0 { "ahead of" } else { "behind" };
            format!(
                "The node refused the signature because this device's clock is about {minutes} \
                 minutes {direction} the node's. A signature is valid for 60 seconds. Correct \
                 the clock, then try again."
            )
        }
        _ => "The node refused the signature. A signature is valid for 60 seconds, so this \
             happens when approval took longer than that, or when this device's clock is wrong. \
             Check the clock, then try again."
            .to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(status: u16, code: &str, message: &str) -> Failure {
        let body = format!(r#"{{"error":{{"code":"{code}","message":"{message}"}}}}"#);
        Failure::Refused(Refusal::from_response(status, body.as_bytes()))
    }

    #[test]
    fn the_envelope_is_read_and_its_text_is_made_plain() {
        let body = b"{\"error\":{\"code\":\"x\\u0007y\",\"message\":\"line\\nbreak\"}}";
        let refusal = Refusal::from_response(409, body);
        assert_eq!(refusal.code, "xy");
        assert_eq!(refusal.message, "linebreak");
        let long = format!(
            r#"{{"error":{{"code":"c","message":"{}"}}}}"#,
            "m".repeat(5000)
        );
        assert_eq!(
            Refusal::from_response(409, long.as_bytes()).message.len(),
            MAX_SERVER_TEXT
        );
    }

    #[test]
    fn a_body_without_the_envelope_takes_its_code_from_the_status() {
        for (status, code) in [
            (401, "unauthorized"),
            (404, "not_found"),
            (507, "insufficient_storage"),
            (418, "http_418"),
        ] {
            assert_eq!(Refusal::from_response(status, b"<html>").code, code);
        }
    }

    #[test]
    fn the_doorway_states_have_their_own_words() {
        assert!(describe(&refused(403, "suspended", "x"), Intent::Read).contains("suspended"));
        assert!(
            describe(&refused(403, "invitations_disabled", "x"), Intent::Write).contains("closed")
        );
        assert!(describe(
            &refused(403, "invitation_refused", "invitation has expired"),
            Intent::Write
        )
        .contains("invitation has expired"));
        assert!(
            describe(&refused(409, "capacity_exhausted", "x"), Intent::Write)
                .contains("no free place")
        );
    }

    #[test]
    fn a_stale_clock_is_named_with_its_direction() {
        let ahead = Refusal::from_response(401, b"").with_clock_ahead(Some(125));
        assert!(describe_refusal(&ahead).contains("2 minutes ahead of"));
        let behind = Refusal::from_response(401, b"").with_clock_ahead(Some(-3600));
        assert!(describe_refusal(&behind).contains("60 minutes behind"));
        // Within the window the clock is not blamed outright.
        let fine = Refusal::from_response(401, b"").with_clock_ahead(Some(5));
        assert!(describe_refusal(&fine).contains("valid for 60 seconds"));
        assert!(!describe_refusal(&fine).contains("minutes"));
    }

    #[test]
    fn a_lost_answer_to_a_write_is_never_called_a_failure_to_write() {
        let text = describe(&Failure::Network, Intent::Write);
        assert!(text.contains("may or may not"));
        assert!(text.contains("not been sent again"));
        assert!(!describe(&Failure::Network, Intent::Read).contains("may or may not"));
    }

    #[test]
    fn retry_after_is_read_as_seconds_only() {
        let refusal = Refusal::from_response(429, b"").with_retry_after(Some(" 12 "));
        assert_eq!(refusal.retry_after, Some(12));
        assert!(describe_refusal(&refusal).contains("12 s"));
        let odd = Refusal::from_response(429, b"").with_retry_after(Some("Wed, 21 Oct"));
        assert_eq!(odd.retry_after, None);
    }

    #[test]
    fn a_decline_and_a_lock_say_nothing_was_sent() {
        assert!(describe(
            &Failure::Declined("User rejected".to_owned()),
            Intent::Write
        )
        .contains("nothing was sent"));
        assert!(
            describe(&Failure::Locked(String::new()), Intent::Write).contains("Nothing was sent")
        );
    }
}
