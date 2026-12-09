//! Every request the page makes, as data.

use serde_json::json;
use stratum_node_core::{
    AdmissionClaim, DidNostr, InstallationActionRequest, InstallationId, OperationId, PodPath,
    RunRequest, Sha256Digest,
};

use crate::failure::Failure;
use crate::sign::SignRequest;

/// The media type of API requests and answers.
pub const JSON: &str = "application/json";

/// The media type asked of a container, for its listing.
pub const LD_JSON: &str = "application/ld+json";

/// The `Accept` value for a resource of any type.
pub const ACCEPT_ANY: &str = "*/*";

/// The most read of an API answer, a listing or a profile document.
const MAX_ANSWER_BYTES: u64 = 4 * 1024 * 1024;

/// An HTTP method the page uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// `GET`.
    Get,
    /// `PUT`.
    Put,
    /// `POST`.
    Post,
    /// `DELETE`.
    Delete,
}

impl Method {
    /// Returns the method token as sent and as signed.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Put => "PUT",
            Self::Post => "POST",
            Self::Delete => "DELETE",
        }
    }

    /// Returns `true` for a method that changes something on the node.
    pub const fn is_mutation(self) -> bool {
        !matches!(self, Self::Get)
    }
}

/// What a request sends as its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// No body, and no `payload` tag.
    None,
    /// These bytes.
    Bytes(Vec<u8>),
    /// The file the member chose, which the view layer holds.
    ChosenFile,
}

/// A condition on a write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Precondition {
    /// Write whatever is there.
    None,
    /// Only create: `If-None-Match: *`.
    CreateOnly,
    /// Only replace the version with this entity tag: `If-Match`.
    IfMatch(String),
}

/// Whether a request carries a signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth {
    /// Signed through the extension, by the key the request was planned
    /// for ([`Request::signer`]).
    Signed,
    /// Sent with no `Authorization` field.
    Unsigned,
}

/// How much of the answer the view layer reads, and into what.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadAs {
    /// Into memory as bytes, refusing a longer body.
    Bytes(u64),
    /// Into a `Blob` the view layer keeps, refusing a longer body. A
    /// refusal's body is still read as bytes.
    Blob(u64),
}

/// One request: what is sent, what is signed and how the answer is read.
///
/// The URL is built once, by [`Request::url`], and that string is both
/// signed and fetched.
///
/// # Examples
///
/// ```
/// use stratum_web_core::{Method, Request};
///
/// let request = Request::catalogue();
/// assert_eq!(request.method, Method::Get);
/// assert_eq!(request.url("https://stratum.example"), "https://stratum.example/api/v1/catalogue");
/// assert_eq!(request.headers(), [("Accept", "application/json".to_owned())]);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The method.
    pub method: Method,
    /// The request target: an absolute path with no query.
    pub path: String,
    /// The `Accept` value.
    pub accept: &'static str,
    /// The body.
    pub body: Body,
    /// The body's media type, for a request with a body.
    pub content_type: Option<String>,
    /// The body's SHA-256, for a request with a body.
    pub payload: Option<Sha256Digest>,
    /// The write condition.
    pub precondition: Precondition,
    /// Whether it is signed.
    pub auth: Auth,
    /// The key a signed request was planned for: the one the page was using
    /// when the core decided to send it. The signature must be this key's,
    /// however long the request then waits for its turn at the extension.
    /// `None` for an unsigned request, and for a signed one planned while
    /// the page had no key, which is never signed or sent.
    pub signer: Option<DidNostr>,
    /// How the answer is read.
    pub read: ReadAs,
}

impl Request {
    fn get(path: impl Into<String>, accept: &'static str) -> Self {
        Self {
            method: Method::Get,
            path: path.into(),
            accept,
            body: Body::None,
            content_type: None,
            payload: None,
            precondition: Precondition::None,
            auth: Auth::Signed,
            signer: None,
            read: ReadAs::Bytes(MAX_ANSWER_BYTES),
        }
    }

    fn with_bytes(mut self, method: Method, bytes: Vec<u8>, content_type: &str) -> Self {
        self.method = method;
        self.payload = Some(Sha256Digest::of(&bytes));
        self.body = Body::Bytes(bytes);
        self.content_type = Some(content_type.to_owned());
        self
    }

    fn post_json(path: impl Into<String>, bytes: Vec<u8>) -> Self {
        Self::get(path, JSON).with_bytes(Method::Post, bytes, JSON)
    }

    /// `GET /api/v1/admission/notice`, unsigned: the node's identity and
    /// the notice a joiner accepts.
    pub fn notice() -> Self {
        Self {
            auth: Auth::Unsigned,
            ..Self::get("/api/v1/admission/notice", JSON)
        }
    }

    /// `GET /api/v1/admission/operation`: the signer's own membership.
    pub fn operation() -> Self {
        Self::get("/api/v1/admission/operation", JSON)
    }

    /// `POST /api/v1/admission/redeem` with the admission claim's bytes.
    pub fn redeem(claim: &AdmissionClaim) -> Self {
        Self::post_json("/api/v1/admission/redeem", claim.as_bytes().to_vec())
    }

    /// `POST /api/v1/admission/confirm`, naming the node and the operation.
    pub fn confirm(node: &DidNostr, operation_id: &str) -> Self {
        let body = json!({"node": node, "operation_id": operation_id});
        Self::post_json("/api/v1/admission/confirm", body.to_string().into_bytes())
    }

    /// `GET /api/v1/catalogue`: the applications the node has approved.
    pub fn catalogue() -> Self {
        Self::get("/api/v1/catalogue", JSON)
    }

    /// `GET /api/v1/installations`: the member's installations.
    pub fn installations() -> Self {
        Self::get("/api/v1/installations", JSON)
    }

    /// `GET /api/v1/installations/<id>`: one installation.
    pub fn installation(id: &InstallationId) -> Self {
        Self::get(format!("/api/v1/installations/{id}"), JSON)
    }

    /// `GET /api/v1/installations/<id>/jobs`: its jobs.
    pub fn jobs(id: &InstallationId) -> Self {
        Self::get(format!("/api/v1/installations/{id}/jobs"), JSON)
    }

    /// `POST /api/v1/installations/<id>/run` for one period.
    ///
    /// # Panics
    ///
    /// Does not panic: the body is a struct of a string and an integer.
    pub fn run(id: &InstallationId, operation_id: OperationId, period: u64) -> Self {
        let body = serde_json::to_vec(&RunRequest {
            operation_id,
            period: Some(period),
        })
        .expect("serde_json cannot fail on a string and an integer");
        Self::post_json(format!("/api/v1/installations/{id}/run"), body)
    }

    /// `POST /api/v1/installations/<id>/withdraw`.
    pub fn withdraw(id: &InstallationId, operation_id: OperationId) -> Self {
        Self::post_json(
            format!("/api/v1/installations/{id}/withdraw"),
            action_body(operation_id),
        )
    }

    /// `POST /api/v1/installations/<id>/resume`.
    pub fn resume(id: &InstallationId, operation_id: OperationId) -> Self {
        Self::post_json(
            format!("/api/v1/installations/{id}/resume"),
            action_body(operation_id),
        )
    }

    /// `GET` of a container, for its JSON-LD listing.
    pub fn list(container: &PodPath) -> Self {
        Self::get(container.as_str(), LD_JSON)
    }

    /// `GET` of a resource into memory, such as the profile card or its ACL.
    pub fn read(path: &PodPath) -> Self {
        Self::get(path.as_str(), ACCEPT_ANY)
    }

    /// `GET` of a resource into a `Blob` of at most `limit` bytes, for a
    /// download or a preview.
    pub fn fetch_blob(path: &PodPath, limit: u64) -> Self {
        Self {
            read: ReadAs::Blob(limit),
            ..Self::get(path.as_str(), ACCEPT_ANY)
        }
    }

    /// `PUT` of bytes the page wrote itself.
    pub fn put_bytes(
        path: &PodPath,
        bytes: Vec<u8>,
        content_type: &str,
        precondition: Precondition,
    ) -> Self {
        Self {
            precondition,
            ..Self::get(path.as_str(), ACCEPT_ANY).with_bytes(Method::Put, bytes, content_type)
        }
    }

    /// `PUT` of the chosen file, whose digest the view layer computed.
    pub fn put_file(
        path: &PodPath,
        sha256: Sha256Digest,
        content_type: &str,
        precondition: Precondition,
    ) -> Self {
        Self {
            method: Method::Put,
            body: Body::ChosenFile,
            content_type: Some(content_type.to_owned()),
            payload: Some(sha256),
            precondition,
            ..Self::get(path.as_str(), ACCEPT_ANY)
        }
    }

    /// `DELETE` of a resource.
    pub fn delete(path: &PodPath) -> Self {
        Self {
            method: Method::Delete,
            ..Self::get(path.as_str(), ACCEPT_ANY)
        }
    }

    /// Records `key`, the key the page is using now, as the one a signed
    /// request must be signed by. An unsigned request is left as it is.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::DidNostr;
    /// use stratum_web_core::Request;
    ///
    /// let key = DidNostr::from_hex(
    ///     "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
    /// )?;
    /// let planned = Request::catalogue().planned_for(Some(&key));
    /// assert_eq!(planned.expected_signer(), Ok(Some(&key)));
    /// // With no key there is nothing to check a signature against.
    /// assert!(Request::catalogue().planned_for(None).expected_signer().is_err());
    /// // The notice is unsigned whoever is using the page.
    /// assert_eq!(Request::notice().planned_for(Some(&key)).expected_signer(), Ok(None));
    /// # Ok::<(), stratum_node_core::ParseDidError>(())
    /// ```
    #[must_use]
    pub fn planned_for(mut self, key: Option<&DidNostr>) -> Self {
        self.signer = match self.auth {
            Auth::Signed => key.copied(),
            Auth::Unsigned => None,
        };
        self
    }

    /// Returns the key the signature must be made by: `None` for a request
    /// that is sent unsigned.
    ///
    /// # Errors
    ///
    /// Returns [`Failure::NoKey`] for a signed request that was planned
    /// while the page had no key. The view layer then asks the extension
    /// for nothing and sends nothing.
    pub fn expected_signer(&self) -> Result<Option<&DidNostr>, Failure> {
        match (self.auth, &self.signer) {
            (Auth::Unsigned, _) => Ok(None),
            (Auth::Signed, Some(key)) => Ok(Some(key)),
            (Auth::Signed, None) => Err(Failure::NoKey),
        }
    }

    /// Returns the absolute URL on `origin`: the string that is signed and
    /// fetched.
    pub fn url(&self, origin: &str) -> String {
        format!("{origin}{}", self.path)
    }

    /// Returns what a signature for this request is bound to.
    pub fn sign_request(&self, origin: &str) -> SignRequest {
        SignRequest {
            method: self.method.as_str(),
            url: self.url(origin),
            payload: self.payload,
        }
    }

    /// Returns the header fields other than `Authorization`, in order.
    ///
    /// These are among the fields the gate forwards: `Accept`,
    /// `Content-Type`, `If-Match` and `If-None-Match`.
    pub fn headers(&self) -> Vec<(&'static str, String)> {
        let mut headers = vec![("Accept", self.accept.to_owned())];
        if let Some(content_type) = &self.content_type {
            headers.push(("Content-Type", content_type.clone()));
        }
        match &self.precondition {
            Precondition::None => {}
            Precondition::CreateOnly => headers.push(("If-None-Match", "*".to_owned())),
            Precondition::IfMatch(etag) => headers.push(("If-Match", etag.clone())),
        }
        headers
    }
}

/// The body of an installation action that names only an operation.
fn action_body(operation_id: OperationId) -> Vec<u8> {
    serde_json::to_vec(&InstallationActionRequest { operation_id })
        .expect("serde_json cannot fail on a string")
}

#[cfg(test)]
mod tests {
    use stratum_node_core::{admission_notice_v1_sha256, AdmissionFields, InvitationId};

    use super::*;

    const ORIGIN: &str = "https://stratum.example";
    const KEY: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

    fn owner() -> DidNostr {
        DidNostr::from_hex(KEY).expect("a valid key")
    }

    #[test]
    fn a_body_is_hashed_and_a_bodiless_request_has_no_payload() {
        let get = Request::catalogue();
        assert_eq!(get.payload, None);
        assert_eq!(get.sign_request(ORIGIN).payload, None);
        let op: OperationId = "web-1".parse().expect("valid");
        let post = Request::run(&InstallationId::from_bytes([1; 16]), op, 7);
        let Body::Bytes(bytes) = &post.body else {
            panic!("a run has a body")
        };
        assert_eq!(bytes, br#"{"operation_id":"web-1","period":7}"#);
        assert_eq!(post.payload, Some(Sha256Digest::of(bytes)));
        assert_eq!(post.method.as_str(), "POST");
        assert_eq!(
            post.url(ORIGIN),
            format!("{ORIGIN}/api/v1/installations/{}/run", "01".repeat(16))
        );
    }

    #[test]
    fn only_the_notice_is_unsigned() {
        assert_eq!(Request::notice().auth, Auth::Unsigned);
        let root = PodPath::pod_root(&owner());
        for request in [
            Request::operation(),
            Request::catalogue(),
            Request::installations(),
            Request::list(&root),
            Request::read(&root),
            Request::delete(&root.join("a").expect("valid")),
        ] {
            assert_eq!(request.auth, Auth::Signed, "{}", request.path);
        }
    }

    #[test]
    fn a_signed_request_names_its_key_or_is_refused() {
        let key = owner();
        let root = PodPath::pod_root(&key);
        for request in [
            Request::operation(),
            Request::list(&root),
            Request::delete(&root.join("a").expect("valid")),
            Request::put_bytes(&root, Vec::new(), "text/plain", Precondition::CreateOnly),
        ] {
            assert_eq!(
                request.expected_signer(),
                Err(Failure::NoKey),
                "{}: as built, no key is expected, so it is refused",
                request.path
            );
            assert_eq!(
                request.clone().planned_for(None).expected_signer(),
                Err(Failure::NoKey),
                "{}",
                request.path
            );
            let planned = request.planned_for(Some(&key));
            assert_eq!(planned.signer, Some(key));
            assert_eq!(planned.expected_signer(), Ok(Some(&key)));
        }
        let notice = Request::notice().planned_for(Some(&key));
        assert_eq!(notice.signer, None, "an unsigned request names no key");
        assert_eq!(notice.expected_signer(), Ok(None));
    }

    #[test]
    fn the_redemption_body_is_the_claim_byte_for_byte() {
        let claim = AdmissionClaim::new(AdmissionFields {
            node: owner(),
            subject: owner(),
            invitation: InvitationId::from_bytes([2; 16]),
            notice_sha256: admission_notice_v1_sha256(),
        });
        let request = Request::redeem(&claim);
        assert_eq!(request.body, Body::Bytes(claim.as_bytes().to_vec()));
        assert_eq!(request.content_type.as_deref(), Some(JSON));
    }

    #[test]
    fn the_confirmation_names_the_node_as_a_did() {
        let request = Request::confirm(&owner(), "op-1");
        let Body::Bytes(bytes) = &request.body else {
            panic!("a confirmation has a body")
        };
        let value: serde_json::Value = serde_json::from_slice(bytes).expect("json");
        assert_eq!(value["node"], format!("did:nostr:{KEY}"));
        assert_eq!(value["operation_id"], "op-1");
    }

    #[test]
    fn write_conditions_become_the_fields_the_gate_forwards() {
        let path = PodPath::pod_root(&owner()).join("a.txt").expect("valid");
        let create =
            Request::put_bytes(&path, b"x".to_vec(), "text/plain", Precondition::CreateOnly);
        assert_eq!(
            create.headers(),
            [
                ("Accept", "*/*".to_owned()),
                ("Content-Type", "text/plain".to_owned()),
                ("If-None-Match", "*".to_owned()),
            ]
        );
        let replace = Request::put_file(
            &path,
            Sha256Digest::of(b"x"),
            "text/plain",
            Precondition::IfMatch("\"abc\"".to_owned()),
        );
        assert_eq!(replace.headers()[2], ("If-Match", "\"abc\"".to_owned()));
        assert_eq!(replace.body, Body::ChosenFile);
        assert!(replace.method.is_mutation());
    }
}
