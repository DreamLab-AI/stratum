//! What the request policy hands to handlers: the validated `Host`, the
//! method, path and buffered body, and the two credential headers.

use std::fmt;

use axum::body::Bytes;
use axum::http::Method;
use stratum_node_core::{
    verify_request, DidNostr, ExpectedRequest, RequestPolicy, UnixTime, VerifiedRequest,
    VerifyRequestError,
};
use stratum_store::{Store, StoredResponse};
use zeroize::Zeroizing;

use super::error::ApiError;

/// A request that passed the loopback policy or the tenant socket's policy.
pub(crate) struct RequestCtx {
    /// The `Host` header: validated as a loopback authority on the loopback
    /// API; as received (possibly empty) on the tenant socket.
    pub(crate) host: String,
    /// The origin a signed URL must name: `http://<Host>` on the loopback
    /// API, `node.canonical_origin` on the tenant socket.
    pub(crate) origin: String,
    pub(crate) method: Method,
    pub(crate) path: String,
    /// Raw query string without leading `?`, if present.
    pub(crate) query: Option<String>,
    /// The body for methods that carry one, `None` for `GET` and `HEAD`.
    pub(crate) body: Option<Bytes>,
    pub(crate) authorization: Option<String>,
    pub(crate) bootstrap_token: Option<Zeroizing<Vec<u8>>>,
}

impl fmt::Debug for RequestCtx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestCtx")
            .field("host", &self.host)
            .field("origin", &self.origin)
            .field("method", &self.method)
            .field("path", &self.path)
            .field("query", &self.query)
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
    /// The URL a signature must cover: the origin followed by the path and
    /// any query string.
    pub(crate) fn trusted_url(&self) -> String {
        match &self.query {
            Some(query) => format!("{}{}?{query}", self.origin, self.path),
            None => format!("{}{}", self.origin, self.path),
        }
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

    /// Authenticates a mutating request in the contract's order: verify the
    /// signature, then `authorise` the signer, then look up a stored
    /// response by event ID.
    ///
    /// Administrator routes pass [`require_admin`] as `authorise`, so a
    /// signer who is not the administrator is refused (403) before the
    /// replay table is consulted. The claim route, which has no
    /// administrator to check yet, passes [`no_authorisation`]; its own
    /// already-bound and token checks run in the store after the lookup.
    ///
    /// A request whose event ID has a stored response gets that response,
    /// even when it is now outside the clock window: everything except
    /// freshness (signature, URL, method, payload) is still verified, by
    /// re-running the verifier at the event's own `created_at`, and the
    /// signer must still pass `authorise`. A request with no stored
    /// response must be fresh; an unseen stale request gets the freshness
    /// refusal (401) whoever signed it.
    pub(crate) fn authenticate_mutation(
        &self,
        store: &Store,
        now: UnixTime,
        authorise: fn(&Store, &VerifiedRequest) -> Result<(), ApiError>,
    ) -> Result<Mutating, ApiError> {
        let stored = |verified: &VerifiedRequest| {
            store
                .stored_response(verified.event_id())
                .map_err(|e| ApiError::internal(&e))
        };
        match self.verify(now) {
            Ok(verified) => {
                authorise(store, &verified)?;
                Ok(match stored(&verified)? {
                    Some(response) => Mutating::Stored(response),
                    None => Mutating::Fresh(verified),
                })
            }
            Err(Some(
                err @ (VerifyRequestError::CreatedTooLongAgo { created_at, .. }
                | VerifyRequestError::CreatedTooFarInFuture { created_at, .. }),
            )) => {
                if let Ok(verified) = self.verify(created_at) {
                    if authorise(store, &verified).is_ok() {
                        if let Some(response) = stored(&verified)? {
                            return Ok(Mutating::Stored(response));
                        }
                    }
                }
                Err(self.refusal(Some(err)))
            }
            Err(err) => Err(self.refusal(err)),
        }
    }

    /// The signer of a request whose signature, URL, method and body
    /// verify, freshness aside: verified at `now`, or, if only freshness
    /// fails, at the event's own `created_at`. `None` when the request does
    /// not verify. Used to refuse a suspended key on `redeem` and `confirm`
    /// before any stored response is looked up (E3a.3, review D07), stale
    /// resends included.
    pub(crate) fn verified_signer(&self, now: UnixTime) -> Option<DidNostr> {
        match self.verify(now) {
            Ok(verified) => Some(verified.signer()),
            Err(Some(
                VerifyRequestError::CreatedTooLongAgo { created_at, .. }
                | VerifyRequestError::CreatedTooFarInFuture { created_at, .. },
            )) => self.verify(created_at).ok().map(|v| v.signer()),
            Err(_) => None,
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

/// The `authorise` step of [`RequestCtx::authenticate_mutation`] for the
/// claim route: nothing to check before the replay lookup.
#[expect(
    clippy::unnecessary_wraps,
    reason = "matches the authorise signature of authenticate_mutation"
)]
pub(crate) fn no_authorisation(_: &Store, _: &VerifiedRequest) -> Result<(), ApiError> {
    Ok(())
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
            origin: "http://127.0.0.1:7460".to_owned(),
            method: Method::POST,
            path: "/api/v1/bootstrap/claim".to_owned(),
            query: None,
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
