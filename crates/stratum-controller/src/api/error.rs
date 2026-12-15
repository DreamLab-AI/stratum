//! The JSON error shape and the HTTP status of each error code.

use std::borrow::Cow;

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use stratum_node_core::ErrorCode;
use stratum_store::StoredResponse;

/// An error response: `{"error":{"code","message"[,"errors"]}}`.
///
/// Messages are fixed strings or built from typed errors whose `Display`
/// carries no request content and no secret.
#[derive(Debug, Clone)]
pub(crate) struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: Cow<'static, str>,
    errors: Option<serde_json::Value>,
    /// Seconds for a `Retry-After` header, when the refusal is retryable at a known time.
    retry_after: Option<u64>,
}

#[derive(Serialize)]
struct Envelope<'a> {
    error: Inner<'a>,
}

#[derive(Serialize)]
struct Inner<'a> {
    code: &'a str,
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    errors: Option<&'a serde_json::Value>,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            errors: None,
            retry_after: None,
        }
    }

    /// Adds a `Retry-After` header of `secs` seconds (at least 1).
    pub(crate) fn with_retry_after(mut self, secs: u64) -> Self {
        self.retry_after = Some(secs.max(1));
        self
    }

    /// An error with one of the codes `stratum-node-core` defines, at the
    /// status that code carries: `suspended` (403), `archive_required` and
    /// `pod_data_present` (409).
    pub(crate) fn coded(code: ErrorCode, message: impl Into<Cow<'static, str>>) -> Self {
        let status =
            StatusCode::from_u16(code.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        Self::new(status, code.as_str(), message)
    }

    /// 403 `suspended`: the key is a suspended member.
    pub(crate) fn suspended() -> Self {
        Self::coded(ErrorCode::SUSPENDED, "the member is suspended")
    }

    /// 409 `pod_data_present`: the key's earlier pod data has not been
    /// purged.
    pub(crate) fn pod_data_present() -> Self {
        Self::coded(
            ErrorCode::POD_DATA_PRESENT,
            "the key's earlier pod data has not been purged",
        )
    }

    pub(crate) fn bad_request(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    pub(crate) fn unauthorized(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", message)
    }

    pub(crate) fn forbidden(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    /// 404 `not_found` with a message of its own.
    pub(crate) fn not_found_because(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    /// 500 `internal` whose message tells the caller what state the node
    /// was left in; the cause is only logged.
    pub(crate) fn internal_saying(cause: &dyn std::fmt::Display, message: String) -> Self {
        tracing::error!(error = %cause, "internal error");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
    }

    pub(crate) fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "no such route")
    }

    /// 405 `method_not_allowed`; the caller adds the `Allow` header.
    pub(crate) fn method_not_allowed() -> Self {
        Self::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "method not allowed",
        )
    }

    pub(crate) fn conflict(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", message)
    }

    /// 409 `secret_released`: this lease has already been given this
    /// secret. The pod proxy tells it from the other 409 by the code.
    pub(crate) fn secret_released() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "secret_released",
            "this lease has been given this secret",
        )
    }

    pub(crate) fn payload_too_large() -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "request body is too large",
        )
    }

    /// The request body did not arrive within the body deadline
    /// ([`crate::REQUEST_BODY_TIMEOUT`] by default).
    pub(crate) fn request_timeout() -> Self {
        Self::new(
            StatusCode::REQUEST_TIMEOUT,
            "request_timeout",
            "request body was not received in time",
        )
    }

    pub(crate) fn unsupported_media_type() -> Self {
        Self::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "request body must be application/json",
        )
    }

    pub(crate) fn invalid(errors: serde_json::Value) -> Self {
        let mut err = Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid",
            "configuration is invalid",
        );
        err.errors = Some(errors);
        err
    }

    pub(crate) fn too_many_challenges() -> Self {
        Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_challenges",
            "too many outstanding challenges",
        )
    }

    pub(crate) fn backup_refused() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "backup_refused",
            "no backup recipient is configured",
        )
    }

    pub(crate) fn signer_backup_refused() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "backup_refused",
            "the signer has no backup recipient configured; set its recipients with the \
             signer-recipients one-off (see Restore in deploy/README.md)",
        )
    }

    pub(crate) fn keys_inconsistent(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(StatusCode::CONFLICT, "keys_inconsistent", message)
    }

    /// 403 `forbidden`-family refusals of an invitation (E2.3). Everyone but
    /// the invited identity receives [`ApiError::invitation_refused_uniform`].
    pub(crate) fn invitation_refused(message: &'static str) -> Self {
        Self::new(StatusCode::FORBIDDEN, "invitation_refused", message)
    }

    /// The one invitation refusal anyone but the invited identity sees.
    pub(crate) fn invitation_refused_uniform() -> Self {
        Self::invitation_refused("invitation cannot be redeemed")
    }

    pub(crate) fn invitations_disabled() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "invitations_disabled",
            "invitations are disabled on this node",
        )
    }

    pub(crate) fn capacity_exhausted() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "capacity_exhausted",
            "no tenant slot is free",
        )
    }

    /// 403 `self_invitation` (forum tier, FT73): a steward asked for an
    /// invitation for its own key.
    pub(crate) fn self_invitation() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "self_invitation",
            "a steward cannot invite its own key",
        )
    }

    /// 409 `subject_removed` (forum tier, FT72): a steward asked for an
    /// invitation for a key whose membership the administrator ended
    /// (removed or cancelled); only the administrator admits it again.
    pub(crate) fn subject_removed() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "subject_removed",
            "the administrator ended this key's membership; only the administrator can invite it again",
        )
    }

    /// 409 `subject_is_member` (forum tier, FT73): a steward asked for an
    /// invitation for a key that is a member already, in any state.
    pub(crate) fn subject_is_member() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "subject_is_member",
            "the key is a member of this node already",
        )
    }

    /// 409 `no_capacity` (forum tier): a steward's invitation would leave
    /// no free capacity, the members holding a slot and the outstanding
    /// invitations already filling `membership.max_tenants`. Distinct from
    /// `capacity_exhausted`, which is a redemption finding no slot.
    pub(crate) fn no_capacity() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "no_capacity",
            "no free capacity: every slot is held by a member or promised to an outstanding invitation",
        )
    }

    /// 503 `gate_unavailable`: a backup could not quiesce the gate (E2.23).
    pub(crate) fn gate_unavailable(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "gate_unavailable", message)
    }

    /// 503 `pod_unavailable`: the node has no pods, no canonical origin yet,
    /// or the pod server refused or failed a provisioning call.
    pub(crate) fn pod_unavailable(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "pod_unavailable", message)
    }

    /// An internal failure. The cause is logged, not returned.
    pub(crate) fn internal(cause: &dyn std::fmt::Display) -> Self {
        tracing::error!(error = %cause, "internal error");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "internal error",
        )
    }

    /// Returns the HTTP status.
    pub(crate) fn status(&self) -> StatusCode {
        self.status
    }

    /// Returns the JSON body bytes.
    pub(crate) fn body(&self) -> Vec<u8> {
        let envelope = Envelope {
            error: Inner {
                code: self.code,
                message: &self.message,
                errors: self.errors.as_ref(),
            },
        };
        serde_json::to_vec(&envelope).unwrap_or_else(|_| {
            br#"{"error":{"code":"internal","message":"internal error"}}"#.to_vec()
        })
    }

    /// Returns the error as a response to store for replay.
    pub(crate) fn stored(&self) -> StoredResponse {
        StoredResponse::new(self.status.as_u16(), self.body())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let retry_after = self.retry_after;
        let mut response = json_bytes(self.status, self.body());
        if let Some(secs) = retry_after {
            if let Ok(value) = HeaderValue::from_str(&secs.to_string()) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
        }
        response
    }
}

/// A response with a JSON body.
pub(crate) fn json_bytes(status: StatusCode, body: Vec<u8>) -> Response {
    let mut response = (status, body).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// Serialises `value` as a JSON response.
pub(crate) fn json<T: Serialize>(status: StatusCode, value: &T) -> Response {
    match serde_json::to_vec(value) {
        Ok(body) => json_bytes(status, body),
        Err(err) => ApiError::internal(&err).into_response(),
    }
}

/// Serialises `value` as a response to store for replay.
pub(crate) fn stored_json<T: Serialize>(status: StatusCode, value: &T) -> StoredResponse {
    match serde_json::to_vec(value) {
        Ok(body) => StoredResponse::new(status.as_u16(), body),
        Err(err) => ApiError::internal(&err).stored(),
    }
}

/// Turns a stored response back into an HTTP response, byte for byte.
pub(crate) fn from_stored(stored: StoredResponse) -> Response {
    let status = StatusCode::from_u16(stored.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_bytes(status, stored.into_body())
}

#[cfg(test)]
mod tests {
    use super::ApiError;

    /// Issue #117: the refusal names the signer's recipients, not one tool.
    #[test]
    fn issue_117_the_signer_backup_refusal_names_the_signer_recipients() {
        let stored = ApiError::signer_backup_refused().stored();
        assert_eq!(stored.status(), 409);
        let body = String::from_utf8(stored.into_body()).expect("utf-8");
        assert!(body.contains("backup_refused"), "{body}");
        assert!(body.contains("signer has no backup recipient"), "{body}");
        assert!(body.contains("signer-recipients"), "{body}");
        assert!(body.contains("Restore"), "{body}");
        assert!(!body.contains("stratum-instance"), "{body}");
    }
}
