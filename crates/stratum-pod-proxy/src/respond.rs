//! Answers the proxy makes itself, in the Step 1 error shape
//! `{"error":{"code":…,"message":…}}`. Every code and message is fixed
//! text: nothing from the request (and so nothing of a lease secret) is
//! ever put in an answer.

use std::borrow::Cow;

use serde::Serialize;
use stratum_gate::wire::{reason, GrammarError};
use stratum_node_core::ErrorCode;

/// Whether an answer carries its body: not for a `HEAD` request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Body {
    /// The body is written.
    #[default]
    Include,
    /// The body is left out; `Content-Length` still states its length.
    Omit,
}

/// A refusal: status, code, message and an optional `Retry-After`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) status: u16,
    pub(crate) code: &'static str,
    pub(crate) message: Cow<'static, str>,
    pub(crate) retry_after: Option<u64>,
}

impl Refusal {
    fn new(status: u16, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message: Cow::Borrowed(message),
            retry_after: None,
        }
    }

    fn of(code: ErrorCode, message: &'static str) -> Self {
        Self::new(code.status(), code.as_str(), message)
    }

    fn retry_after(mut self, secs: u64) -> Self {
        self.retry_after = Some(secs.max(1));
        self
    }

    /// 400: the head broke the gate's grammar. The message is the
    /// grammar's fixed text.
    pub(crate) fn grammar(err: GrammarError) -> Self {
        Self {
            status: 400,
            code: "bad_request",
            message: Cow::Owned(err.to_string()),
            retry_after: None,
        }
    }

    pub(crate) fn bad_request(message: &'static str) -> Self {
        Self::new(400, "bad_request", message)
    }

    pub(crate) fn not_found() -> Self {
        Self::new(404, "not_found", "no such route")
    }

    pub(crate) fn method_not_allowed() -> Self {
        Self::new(
            405,
            "method_not_allowed",
            "the grant does not declare this method for this container",
        )
    }

    pub(crate) fn unauthorized() -> Self {
        Self::new(401, "unauthorized", "a valid lease secret is required")
    }

    pub(crate) fn request_timeout() -> Self {
        Self::new(
            408,
            "request_timeout",
            "the request body did not arrive in time",
        )
    }

    pub(crate) fn payload_too_large() -> Self {
        Self::new(413, "payload_too_large", "the request body is too large")
    }

    pub(crate) fn lease_expired() -> Self {
        Self::of(
            ErrorCode::LEASE_EXPIRED,
            "the proxy's lease view has run out",
        )
        .retry_after(2)
    }

    pub(crate) fn lease_revoked() -> Self {
        Self::of(ErrorCode::LEASE_REVOKED, "the lease is not current")
    }

    pub(crate) fn lease_starting() -> Self {
        Self::of(ErrorCode::LEASE_STARTING, "the lease has not started").retry_after(2)
    }

    pub(crate) fn outside_grant() -> Self {
        Self::of(ErrorCode::OUTSIDE_GRANT, "the path is outside the grant")
    }

    pub(crate) fn busy() -> Self {
        Self::of(ErrorCode::BUSY, "the proxy is at its limits").retry_after(1)
    }

    pub(crate) fn rate_limited(retry_after: u64) -> Self {
        Self::of(
            ErrorCode::RATE_LIMITED,
            "signed pod request rate limit exceeded",
        )
        .retry_after(retry_after)
    }

    /// 429 on the result route: the lease's result bucket is empty.
    pub(crate) fn result_rate_limited(retry_after: u64) -> Self {
        Self::of(ErrorCode::RATE_LIMITED, "result rate limit exceeded").retry_after(retry_after)
    }

    pub(crate) fn pod_auth_refused() -> Self {
        Self::of(
            ErrorCode::POD_AUTH_REFUSED,
            "the pod server refused the signature; retry with a new request",
        )
        .retry_after(crate::POD_AUTH_RETRY_AFTER_SECS)
    }

    pub(crate) fn key_disabled() -> Self {
        Self::of(ErrorCode::KEY_DISABLED, "the application key is disabled")
    }

    pub(crate) fn outside_pod() -> Self {
        Self::of(
            ErrorCode::OUTSIDE_POD,
            "the path is outside the owner's pod",
        )
    }

    /// 409 on the secret route: this lease has been given this secret.
    pub(crate) fn secret_released() -> Self {
        Self::new(
            409,
            "secret_released",
            "this lease has been given this secret",
        )
    }

    /// 503 `secret_unavailable`, after the controller agreed and recorded
    /// the release but the signer did not give the value (its windows were
    /// not open yet after a restart, or it did not answer). It is **not**
    /// one of the 503 codes a job retries, because the controller has
    /// recorded this lease's release of the name and refuses a second ask
    /// with 409 `secret_released`: a retry would be told the lease has the
    /// secret when it does not. The attempt should end; the next lease is
    /// given the value.
    pub(crate) fn secret_unavailable() -> Self {
        Self::new(
            503,
            "secret_unavailable",
            "the secret could not be released to this lease; it will not be offered again on it",
        )
    }

    pub(crate) fn bad_gateway() -> Self {
        Self::new(502, "bad_gateway", "upstream did not answer")
    }

    pub(crate) fn gateway_timeout() -> Self {
        Self::new(504, "gateway_timeout", "upstream did not answer in time")
    }

    /// The whole answer, closing the connection. For a `HEAD` request
    /// ([`Body::Omit`]) the body is left out and `Content-Length` still
    /// states its length.
    pub(crate) fn encode(&self, with: Body) -> Vec<u8> {
        #[derive(Serialize)]
        struct Inner<'a> {
            code: &'a str,
            message: &'a str,
        }
        #[derive(Serialize)]
        struct Envelope<'a> {
            error: Inner<'a>,
        }
        let body = serde_json::to_vec(&Envelope {
            error: Inner {
                code: self.code,
                message: &self.message,
            },
        })
        .unwrap_or_default();
        let mut out = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
            self.status,
            reason(self.status),
            body.len()
        )
        .into_bytes();
        if let Some(secs) = self.retry_after {
            out.extend_from_slice(format!("Retry-After: {secs}\r\n").as_bytes());
        }
        out.extend_from_slice(b"Connection: close\r\n\r\n");
        if with == Body::Include {
            out.extend_from_slice(&body);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e3b_10_refusals_carry_the_contract_codes_and_statuses() {
        let cases = [
            (Refusal::lease_revoked(), 403, "lease_revoked"),
            (Refusal::outside_grant(), 403, "outside_grant"),
            (Refusal::lease_starting(), 503, "lease_starting"),
            (Refusal::lease_expired(), 503, "lease_expired"),
            (Refusal::busy(), 503, "busy"),
            (Refusal::pod_auth_refused(), 503, "pod_auth_refused"),
            (Refusal::rate_limited(3), 429, "rate_limited"),
        ];
        for (refusal, status, code) in cases {
            assert_eq!((refusal.status, refusal.code), (status, code), "{code}");
        }
        let text =
            String::from_utf8(Refusal::pod_auth_refused().encode(Body::Include)).expect("ascii");
        assert!(text.starts_with("HTTP/1.1 503 "), "status line: {text}");
        assert!(
            text.contains("\r\nRetry-After: 5\r\n"),
            "retry-after 5: {text}"
        );
        assert!(
            text.ends_with(r#"{"error":{"code":"pod_auth_refused","message":"the pod server refused the signature; retry with a new request"}}"#),
            "body: {text}"
        );
        let head = String::from_utf8(Refusal::not_found().encode(Body::Omit)).expect("ascii");
        assert!(
            head.ends_with("\r\n\r\n"),
            "a HEAD answer has no body: {head}"
        );
    }
}
