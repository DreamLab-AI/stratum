//! What the request policy hands to handlers: the validated `Host`, the
//! method, path and buffered body, and the two credential headers.

use std::fmt;

use axum::body::Bytes;
use axum::http::Method;
use stratum_node_core::{
    verify_request, ExpectedRequest, RequestPolicy, UnixTime, VerifiedRequest, VerifyRequestError,
};
use stratum_store::{Store, StoredResponse};
use zeroize::Zeroizing;

use super::error::ApiError;

/// A request that passed the loopback policy.
pub(crate) struct RequestCtx {
    /// The `Host` header, validated as a loopback authority.
    pub(crate) host: String,
    pub(crate) method: Method,
    pub(crate) path: String,
    /// The body for methods that carry one, `None` for `GET` and `HEAD`.
    pub(crate) body: Option<Bytes>,
    pub(crate) authorization: Option<String>,
    pub(crate) bootstrap_token: Option<Zeroizing<Vec<u8>>>,
}

impl fmt::Debug for RequestCtx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestCtx")
            .field("host", &self.host)
            .field("method", &self.method)
            .field("path", &self.path)
            .field("body_len", &self.body.as_ref().map(Bytes::len))
            .field(
                "authorization",
                &self.authorization.as_ref().map(|_| "<present>"),
            )
            .field(
                "bootstrap_token",
                &self.bootstrap_token.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

impl RequestCtx {
    /// The URL a signature must cover: `http://<Host><path>`.
    pub(crate) fn trusted_url(&self) -> String {
        format!("http://{}{}", self.host, self.path)
    }

    /// Runs the signed-request verifier against this request at `now`.
    fn verify(&self, now: UnixTime) -> Result<VerifiedRequest, Option<VerifyRequestError>> {
        let header = self.authorization.as_deref().ok_or(None)?;
        let url = self.trusted_url();
        let expected = ExpectedRequest::new(self.method.as_str(), &url, self.body.as_deref());
        verify_request(header, &expected, now, &RequestPolicy::new()).map_err(Some)
    }

    fn refusal(&self, err: Option<VerifyRequestError>) -> ApiError {
        match err {
            None => ApiError::unauthorized("a signed request is required"),
            Some(err) => {
                tracing::info!(reason = %err, path = %self.path, "signed request refused");
                ApiError::unauthorized(err.to_string())
            }
        }
    }

    /// Verifies the `Authorization` header against this request.
    pub(crate) fn authenticate(&self, now: UnixTime) -> Result<VerifiedRequest, ApiError> {
        self.verify(now).map_err(|err| self.refusal(err))
    }

    /// Authenticates a mutating request, answering a repeat from the replay
    /// table before any other check.
    ///
    /// A request whose event ID has a stored response gets that response,
    /// even when it is now outside the clock window: everything except
    /// freshness (signature, URL, method, payload) is still verified, by
    /// re-running the verifier at the event's own `created_at`. A request
    /// with no stored response must be fresh.
    pub(crate) fn authenticate_mutation(
        &self,
        store: &Store,
        now: UnixTime,
    ) -> Result<Mutating, ApiError> {
        let stored = |verified: &VerifiedRequest| {
            store
                .stored_response(verified.event_id())
                .map_err(|e| ApiError::internal(&e))
        };
        match self.verify(now) {
            Ok(verified) => Ok(match stored(&verified)? {
                Some(response) => Mutating::Stored(response),
                None => Mutating::Fresh(verified),
            }),
            Err(Some(
                err @ (VerifyRequestError::CreatedTooLongAgo { created_at, .. }
                | VerifyRequestError::CreatedTooFarInFuture { created_at, .. }),
            )) => {
                if let Ok(verified) = self.verify(created_at) {
                    if let Some(response) = stored(&verified)? {
                        return Ok(Mutating::Stored(response));
                    }
                }
                Err(self.refusal(Some(err)))
            }
            Err(err) => Err(self.refusal(err)),
        }
    }

    /// Verifies the request and that it was signed by the bound
    /// administrator.
    pub(crate) fn authenticate_admin(
        &self,
        store: &Store,
        now: UnixTime,
    ) -> Result<VerifiedRequest, ApiError> {
        let verified = self.authenticate(now)?;
        require_admin(store, &verified)?;
        Ok(verified)
    }
}

/// The result of [`RequestCtx::authenticate_mutation`].
#[derive(Debug)]
pub(crate) enum Mutating {
    /// A fresh, verified request not seen before.
    Fresh(VerifiedRequest),
    /// A repeat: the stored response of the earlier request.
    Stored(StoredResponse),
}

/// Refuses unless `verified` was signed by the bound administrator.
pub(crate) fn require_admin(store: &Store, verified: &VerifiedRequest) -> Result<(), ApiError> {
    match store.administrator() {
        Ok(Some(admin)) if admin.did() == verified.signer() => Ok(()),
        Ok(Some(_)) => Err(ApiError::forbidden("signer is not the administrator")),
        Ok(None) => Err(ApiError::forbidden("no administrator is bound")),
        Err(err) => Err(ApiError::internal(&err)),
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Bytes;
    use axum::http::Method;
    use zeroize::Zeroizing;

    use super::RequestCtx;

    #[test]
    fn request_context_debug_hides_credentials() {
        let token = "cd".repeat(32);
        let authorization = "Nostr eyJzZWNyZXQtYXV0aG9yaXphdGlvbiI6dHJ1ZX0=".to_owned();
        let ctx = RequestCtx {
            host: "127.0.0.1:7460".to_owned(),
            method: Method::POST,
            path: "/api/v1/bootstrap/claim".to_owned(),
            body: Some(Bytes::from_static(b"{}")),
            authorization: Some(authorization),
            bootstrap_token: Some(Zeroizing::new(token.clone().into_bytes())),
        };
        let shown = format!("{ctx:?}");
        assert!(!shown.contains(&token), "token absent from Debug: {shown}");
        assert!(
            !shown.contains("eyJzZWNy"),
            "authorization absent from Debug: {shown}"
        );
        assert!(
            shown.contains("redacted"),
            "Debug marks the token redacted: {shown}"
        );
    }
}
