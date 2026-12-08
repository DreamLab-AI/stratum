//! `stratum memory`: a member's grants of read access to their memory for a
//! principal on a trusted peer node, and the asking side of a federated
//! memory request (Step 4e). Every command goes through the gate and is
//! signed with the member's own key.

use std::thread;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::{json, Value as Json};
use stratum_node_core::{
    DidNostr, EventId, MemoryAccess, MemoryAnswer, MemoryAnswerStatus, MemoryGrantList,
    MemoryGrantRequest, MemoryGrantRevokeRequest, MemoryGrantState, MemoryGrantView, MemoryOp,
    MemoryRequestBody, MemoryResult, NostrSecretKey, OperationId, RemoteMemoryQueued,
    RemoteMemoryRequest, RemoteMemoryState, RemoteMemoryView, UnixTime, MEMORY_FEDERATED_PATH,
    MEMORY_REMOTE_PENDING_SECS,
};

use crate::client::{self, MAX_RESPONSE_BYTES};
use crate::error::CliError;
use crate::exit;
use crate::gate::{GateClient, Request, Route, JSON};
use crate::origin::{CanonicalOrigin, GateTarget};
use crate::output::sanitize;
use crate::redact;
use crate::session::{operation_id, to_body, Confirmation, Session};
use crate::wire::NoticeResponse;

/// The member routes of the controller, through the gate.
const GRANTS: &str = "/api/v1/memory/grants";
const REMOTE: &str = "/api/v1/memory/remote";
/// The unsigned route that names the node and its origin.
const NOTICE: &str = "/api/v1/admission/notice";

/// How often `memory remote` asks whether the answer has arrived.
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// What the member is told before granting, and what the client prints
/// with the grant: the limits of what a grant can promise.
pub const MEMORY_GRANT_STATEMENT: &str = "\
The grantee asks through their own node. Your node checks the grantee's own \
signature on every request, so the peer node cannot ask in their name \
without their key; if the peer node holds the grantee's key, it is the \
grantee. Each answer rests in plaintext on the asking node, where its \
operator can read it, until the grantee reads it or, unread, for about ten \
minutes (at most eleven). Revoking stops the next request; an answer already sent is not \
recalled.";

/// When a grant ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GrantExpiry {
    /// This long after now, at most 90 days.
    In(Duration),
    /// At this Unix time: for a retry with `--operation-id`, which must
    /// send the same body.
    At(UnixTime),
}

/// Options for [`Session::memory_grant_create`].
#[derive(Debug, Clone)]
pub struct MemoryGrantOptions {
    /// The trusted peer node the grantee asks through.
    pub peer: DidNostr,
    /// The principal on that node: the key that signs each request.
    pub grantee: DidNostr,
    /// The namespaces granted, 1 to 16.
    pub namespaces: Vec<String>,
    /// When the grant ends.
    pub expiry: GrantExpiry,
    /// The operation ID to reuse when retrying; random when `None`.
    pub operation_id: Option<String>,
    /// Whether to ask first.
    pub confirmation: Confirmation,
}

/// What a federated memory request asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MemoryQuery {
    /// Search one namespace.
    Search {
        /// The search text, 1 to 512 bytes.
        query: String,
        /// Results asked for, 1 to 10; the granting node's default (5)
        /// when `None`.
        limit: Option<u32>,
    },
    /// Read one entry.
    Retrieve {
        /// The key, 1 to 256 bytes.
        key: String,
    },
}

/// Options for [`Session::memory_remote_ask`].
#[derive(Debug, Clone)]
pub struct MemoryAskOptions {
    /// The granting node: the peer the request is carried to.
    pub peer: DidNostr,
    /// The member on that node whose grant this is.
    pub grantor: DidNostr,
    /// The granting node's canonical origin, which the request is signed
    /// for.
    pub grantor_origin: CanonicalOrigin,
    /// The namespace asked about; the grant must name it.
    pub namespace: String,
    /// What is asked.
    pub query: MemoryQuery,
    /// How long to wait for the answer; zero sends and returns at once.
    pub wait: Duration,
}

/// A member's context for one command: the gate and the key.
struct Member<'a> {
    session: &'a Session,
    gate: GateClient,
    key: NostrSecretKey,
}

impl Member<'_> {
    /// `GET path`, signed, parsed as `T`.
    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<(T, Json), CliError> {
        self.gate
            .fetch(
                &Request::new("GET", path, JSON),
                Some(&self.key),
                MAX_RESPONSE_BYTES,
            )?
            .into_json(Route::Admission)
    }

    /// `POST path` with a JSON body, signed, parsed as `T`.
    fn post<T: DeserializeOwned>(&self, path: &str, body: &[u8]) -> Result<(T, Json), CliError> {
        self.gate
            .fetch(
                &Request::new("POST", path, JSON).with_body(body, JSON),
                Some(&self.key),
                MAX_RESPONSE_BYTES,
            )?
            .into_json(Route::Admission)
    }

    /// The node behind the gate, from its unsigned admission notice, which
    /// must name the origin the client was given.
    fn node(&self) -> Result<DidNostr, CliError> {
        let (notice, _raw): (NoticeResponse, Json) = self
            .gate
            .fetch(&Request::new("GET", NOTICE, JSON), None, MAX_RESPONSE_BYTES)?
            .into_json(Route::Admission)?;
        let origin = self.gate.target().origin().as_str();
        if notice.origin != origin {
            return Err(CliError::Refused(format!(
                "the node reports its origin as {}, not {origin}",
                sanitize(&notice.origin)
            )));
        }
        Ok(notice.node)
    }

    /// Notes the operation ID and what a retry must repeat.
    fn note_operation(&self, operation: &OperationId, flags: &str) -> Result<(), CliError> {
        self.session.output().note(&format!(
            "operation id: {operation} (to retry after a lost response, pass --operation-id \
             {operation}{flags}: the retry must send the same request)"
        ))
    }
}

impl Session {
    /// Runs `command` as the key's member through `target`.
    fn as_member(
        &self,
        target: &GateTarget,
        command: impl FnOnce(&Member<'_>) -> Result<u8, CliError>,
    ) -> Result<u8, CliError> {
        let member = Member {
            session: self,
            gate: GateClient::new(target.clone())?.with_busy_retries(*self.output()),
            key: self.key()?,
        };
        command(&member)
    }

    /// `stratum memory grant create`: grants `grantee` on the trusted peer
    /// `peer` read access to the named namespaces of the member's memory
    /// until the expiry. Notes [`MEMORY_GRANT_STATEMENT`] on standard error
    /// (with `--yes` too), then asks. Signed.
    ///
    /// The grant's identifier is the signed request's event ID. The node
    /// replaces an earlier live grant to the same peer and grantee. The
    /// command prints what the grantee needs to ask: this node's DID and
    /// canonical origin, and the member's DID.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a grant the rules refuse before anything is
    /// sent (a grantee who is the member or the peer, 0 or more than 16
    /// namespaces, an invalid name, an expiry not ahead or more than 90
    /// days ahead); [`CliError::NotConfirmed`]; [`CliError::Refused`] when
    /// the node answers with a grant that is not the one asked for; key,
    /// transport, protocol and server errors (`forbidden` when grants are
    /// not enabled on the node or the peer is not trusted for memory
    /// access, `conflict` at 32 live grants, `suspended`).
    pub fn memory_grant_create(
        &self,
        target: &GateTarget,
        options: &MemoryGrantOptions,
    ) -> Result<u8, CliError> {
        let operation = operation_id(options.operation_id.as_deref())?;
        self.as_member(target, |member| {
            let node = member.node()?;
            let now = client::now()?;
            let expires_at = match options.expiry {
                GrantExpiry::At(at) => at,
                GrantExpiry::In(span) => UnixTime::from_secs(now.as_secs().saturating_add(span.as_secs())),
            };
            let request = MemoryGrantRequest {
                node,
                peer: options.peer,
                grantee: options.grantee,
                namespaces: options.namespaces.clone(),
                access: MemoryAccess::Read,
                expires_at,
                operation_id: operation.clone(),
            };
            let namespaces = request
                .validate(member.key.public(), now)
                .map_err(|err| CliError::Usage(format!("memory grant: {err}")))?;
            // Shown with --yes too: what a grant cannot promise.
            self.output().note(MEMORY_GRANT_STATEMENT)?;
            let question = format!(
                "grant {} on peer {} read access to {} of your memory until {} (unix time)?",
                options.grantee,
                options.peer,
                namespace_list(&namespaces),
                expires_at
            );
            if !self.confirmed(&question, options.confirmation)? {
                return Err(CliError::NotConfirmed);
            }
            member.note_operation(&operation, &format!(" --expires-at {expires_at}"))?;
            let body = to_body(&request)?;
            let (grant, raw): (MemoryGrantView, Json) = member.post(GRANTS, &body)?;
            if grant.grantor != member.key.public()
                || grant.peer != options.peer
                || grant.grantee != options.grantee
                || grant.namespaces != namespaces
            {
                return Err(CliError::Refused(format!(
                    "asked to grant {} on {}, the node answered with grant {} of {} to {} on {}",
                    options.grantee, options.peer, grant.grant_id, grant.grantor, grant.grantee, grant.peer
                )));
            }
            let origin = member.gate.target().origin().as_str();
            self.output().json(&json!({
                "grant": raw,
                "operation_id": operation.as_str(),
                "node": node,
                "origin": origin,
            }))?;
            self.output().line(&format!("grant {}: {}", grant.grant_id, grant_line(&grant)))?;
            self.output().line(&format!(
                "the grantee asks through their own node with:\n  stratum memory remote search \
                 <QUERY> --peer {node} --grantor {} --grantor-origin {origin} --namespace <NAMESPACE>",
                grant.grantor
            ))?;
            Ok(exit::OK)
        })
    }

    /// `stratum memory grant list`: the member's own grants, live and
    /// revoked, newest first, at most 64. Signed.
    ///
    /// # Errors
    ///
    /// Key, transport, protocol and server errors (`suspended` while the
    /// membership is suspended).
    pub fn memory_grant_list(&self, target: &GateTarget) -> Result<u8, CliError> {
        self.as_member(target, |member| {
            let (list, raw): (MemoryGrantList, Json) = member.get(GRANTS)?;
            self.output().json(&raw)?;
            if list.grants.is_empty() {
                self.output().line("no memory grants")?;
            }
            for grant in &list.grants {
                self.output()
                    .line(&format!("{}  {}", grant.grant_id, grant_line(grant)))?;
            }
            Ok(exit::OK)
        })
    }

    /// `stratum memory grant revoke <GRANT_ID>`: revokes one of the
    /// member's grants; the next request under it is refused. Asks first.
    /// Signed.
    ///
    /// # Errors
    ///
    /// [`CliError::NotConfirmed`]; key, transport, protocol and server
    /// errors (`not_found` for a grant that is not the member's,
    /// `conflict` for one already revoked).
    pub fn memory_grant_revoke(
        &self,
        target: &GateTarget,
        grant_id: EventId,
        operation_id_arg: Option<&str>,
        confirmation: Confirmation,
    ) -> Result<u8, CliError> {
        let operation = operation_id(operation_id_arg)?;
        self.as_member(target, |member| {
            let node = member.node()?;
            if !self.confirmed(
                &format!("revoke memory grant {grant_id}? An answer already sent is not recalled"),
                confirmation,
            )? {
                return Err(CliError::NotConfirmed);
            }
            member.note_operation(&operation, "")?;
            let body = to_body(&MemoryGrantRevokeRequest {
                node,
                operation_id: operation.clone(),
            })?;
            let (grant, raw): (MemoryGrantView, Json) =
                member.post(&format!("{GRANTS}/{grant_id}/revoke"), &body)?;
            if grant.grant_id != grant_id || grant.state != MemoryGrantState::Revoked {
                return Err(CliError::Refused(format!(
                    "asked to revoke grant {grant_id}, the node answered with grant {} {}",
                    grant.grant_id, grant.state
                )));
            }
            self.output().json(&raw)?;
            self.output()
                .line(&format!("grant {}: {}", grant.grant_id, grant_line(&grant)))?;
            Ok(exit::OK)
        })
    }

    /// `stratum memory remote search` and `retrieve`: asks the granting
    /// node `peer`, through the member's own node, for what the grantor's
    /// grant allows, then waits for the answer.
    ///
    /// The request is signed twice with the member's key: once for the
    /// granting node, as `POST <grantor origin>/api/v1/memory/federated`
    /// over the request body, which only the granting node verifies; and
    /// once for the member's own node, which carries it. The answer is
    /// read every two seconds until it arrives, the request expires (120
    /// seconds after sending) or the wait ends. An answer is shown once:
    /// the node deletes it when it is read. Text in the answer comes from
    /// another node and is printed with control characters escaped.
    ///
    /// Returns [`exit::OK`] for `ok` (with or without results), and
    /// [`exit::MEMORY_REFUSED`], [`exit::MEMORY_STALE`],
    /// [`exit::MEMORY_BUSY`], [`exit::MEMORY_UNAVAILABLE`] or
    /// [`exit::MEMORY_EXPIRED`] for the other outcomes. With a zero wait
    /// the request is sent and its rumor ID printed.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a request its own rules refuse (namespace,
    /// query, limit or key out of bounds, or an envelope over its size)
    /// before anything is sent; [`CliError::TimedOut`] when the wait ends
    /// with no answer (`memory remote show` reads it later);
    /// [`CliError::Refused`] when the node answers about another request;
    /// key, transport, protocol and server errors (`forbidden` for a peer
    /// not trusted for memory requests or egress off, `rate_limited` over
    /// 30 requests a minute, `suspended`).
    pub fn memory_remote_ask(
        &self,
        target: &GateTarget,
        options: &MemoryAskOptions,
    ) -> Result<u8, CliError> {
        let operation = operation_id(None)?;
        self.as_member(target, |member| {
            let node = member.node()?;
            let (op, query, limit, key) = match &options.query {
                MemoryQuery::Search { query, limit } => {
                    (MemoryOp::Search, Some(query.clone()), *limit, None)
                }
                MemoryQuery::Retrieve { key } => {
                    (MemoryOp::Retrieve, None, None, Some(key.clone()))
                }
            };
            let inner = MemoryRequestBody {
                node: options.peer,
                peer: node,
                grantor: options.grantor,
                op,
                namespace: options.namespace.clone(),
                query,
                limit,
                key,
            };
            inner
                .operation()
                .map_err(|err| CliError::Usage(format!("memory remote: {err}")))?;
            let text = serde_json::to_string(&inner)
                .map_err(|err| CliError::Local(format!("encoding the request failed: {err}")))?;
            let url = options.grantor_origin.url(MEMORY_FEDERATED_PATH);
            let authorization = client::sign(&member.key, "POST", &url, Some(text.as_bytes()))?;
            redact::register_text_secret(&authorization);
            let request = RemoteMemoryRequest {
                node,
                peer: options.peer,
                authorization,
                body: text,
                operation_id: operation.clone(),
            };
            request
                .envelope()
                .check()
                .map_err(|err| CliError::Usage(format!("memory remote: {err}")))?;
            let body = to_body(&request)?;
            let (queued, _raw): (RemoteMemoryQueued, Json) = member.post(REMOTE, &body)?;
            if queued.peer != options.peer || !is_rumor_id(&queued.rumor_id) {
                return Err(CliError::Refused(format!(
                    "asked to carry a request to {}, the node answered with rumor {} to {}",
                    options.peer,
                    sanitize(&queued.rumor_id),
                    queued.peer
                )));
            }
            self.output().note(&format!(
                "sent request {} to {}; its answer is shown once",
                queued.rumor_id, queued.peer
            ))?;
            if options.wait.is_zero() {
                self.output().json(&json!({
                    "rumor_id": queued.rumor_id,
                    "peer": queued.peer,
                    "state": RemoteMemoryState::Pending,
                }))?;
                self.output().line(&format!(
                    "request {}: pending; read it within {MEMORY_REMOTE_PENDING_SECS} s with \
                     `stratum memory remote show {}`",
                    queued.rumor_id, queued.rumor_id
                ))?;
                return Ok(exit::OK);
            }
            let deadline = Instant::now() + options.wait;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(CliError::TimedOut(format!(
                        "no answer to request {} within {} s; `stratum memory remote show {}` \
                         reads it later (the request expires {MEMORY_REMOTE_PENDING_SECS} s \
                         after it was sent)",
                        queued.rumor_id,
                        options.wait.as_secs(),
                        queued.rumor_id
                    )));
                }
                thread::sleep(POLL_INTERVAL.min(left));
                let (view, raw) = member.remote(&queued.rumor_id)?;
                if view.state != RemoteMemoryState::Pending {
                    return self.show_remote(&view, &raw);
                }
            }
        })
    }

    /// `stratum memory remote show <RUMOR_ID>`: where a request the member
    /// sent stands: `pending`, `answered` with the answer (shown once, then
    /// deleted by the node) or `expired`. An unknown request, another
    /// member's, or an answer unread for
    /// [`MEMORY_REMOTE_ANSWERED_SECS`](stratum_node_core::MEMORY_REMOTE_ANSWERED_SECS)
    /// seconds is `not_found`.
    /// Signed.
    ///
    /// Returns what [`memory_remote_ask`](Self::memory_remote_ask) returns
    /// for an answer, [`exit::MEMORY_EXPIRED`] for an expired request, and
    /// [`exit::OK`] for one still pending.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for an identifier that is not 64 lowercase
    /// hexadecimal digits; key, transport, protocol and server errors.
    pub fn memory_remote_show(&self, target: &GateTarget, rumor_id: &str) -> Result<u8, CliError> {
        if !is_rumor_id(rumor_id) {
            return Err(CliError::Usage(format!(
                "{} is not a request identifier (64 lowercase hexadecimal digits)",
                sanitize(rumor_id)
            )));
        }
        self.as_member(target, |member| {
            let (view, raw) = member.remote(rumor_id)?;
            self.show_remote(&view, &raw)
        })
    }

    /// Prints a remote request's state and answer, and returns its exit
    /// code.
    fn show_remote(&self, view: &RemoteMemoryView, raw: &Json) -> Result<u8, CliError> {
        self.output().json(raw)?;
        let answer = match (view.state, &view.answer) {
            (RemoteMemoryState::Pending, _) => {
                self.output().line(&format!(
                    "request {}: pending (expires {MEMORY_REMOTE_PENDING_SECS} s after it was sent)",
                    view.rumor_id
                ))?;
                return Ok(exit::OK);
            }
            (RemoteMemoryState::Answered, Some(answer)) => answer,
            (RemoteMemoryState::Answered, None) => {
                return Err(CliError::Protocol(
                    "an answered request without its answer".to_owned(),
                ))
            }
            _ => {
                self.output().line(&format!(
                    "request {}: expired: no answer arrived within {MEMORY_REMOTE_PENDING_SECS} \
                     s; a later one is dropped",
                    view.rumor_id
                ))?;
                return Ok(exit::MEMORY_EXPIRED);
            }
        };
        self.output().line(&format!(
            "answer from {}: {}{}",
            view.peer,
            answer.status,
            if answer.truncated { " (truncated)" } else { "" }
        ))?;
        for result in &answer.results {
            self.output().line(&result_line(result))?;
        }
        if answer.status == MemoryAnswerStatus::Ok && answer.results.is_empty() {
            self.output().line("no results")?;
        }
        Ok(answer_code(answer))
    }
}

impl Member<'_> {
    /// `GET /api/v1/memory/remote/<rumor_id>`, checked to be that request.
    fn remote(&self, rumor_id: &str) -> Result<(RemoteMemoryView, Json), CliError> {
        let (view, raw): (RemoteMemoryView, Json) = self.get(&format!("{REMOTE}/{rumor_id}"))?;
        if view.rumor_id != rumor_id {
            return Err(CliError::Refused(format!(
                "asked for request {rumor_id}, the node answered about {}",
                sanitize(&view.rumor_id)
            )));
        }
        Ok((view, raw))
    }
}

/// The exit code of an answer.
fn answer_code(answer: &MemoryAnswer) -> u8 {
    match answer.status {
        MemoryAnswerStatus::Ok => exit::OK,
        MemoryAnswerStatus::Stale => exit::MEMORY_STALE,
        MemoryAnswerStatus::Busy => exit::MEMORY_BUSY,
        MemoryAnswerStatus::Unavailable => exit::MEMORY_UNAVAILABLE,
        _ => exit::MEMORY_REFUSED,
    }
}

/// Whether `text` is a rumor ID: 64 lowercase hexadecimal digits.
fn is_rumor_id(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// The namespaces, quoted and escaped, comma-separated.
fn namespace_list(namespaces: &[String]) -> String {
    namespaces
        .iter()
        .map(|name| format!("\"{}\"", sanitize(name)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// One grant, after its identifier.
fn grant_line(grant: &MemoryGrantView) -> String {
    let revoked = grant
        .revoked_reason
        .map(|reason| format!(" ({reason})"))
        .unwrap_or_default();
    format!(
        "{}{revoked}  grantee {} on {}  {} {}  until {} (unix time)",
        grant.state,
        grant.grantee,
        grant.peer,
        grant.access,
        namespace_list(&grant.namespaces),
        grant.expires_at
    )
}

/// One result of an answer: namespace and key, then the snippet or value,
/// all escaped, since they come from another node.
fn result_line(result: &MemoryResult) -> String {
    let score = result
        .score
        .map(|score| format!("  score {score:.3}"))
        .unwrap_or_default();
    let cut = match result.value_bytes {
        Some(stored) => format!("  (cut; {stored} bytes stored)"),
        None => String::new(),
    };
    let text = result
        .value
        .as_deref()
        .or(result.snippet.as_deref())
        .unwrap_or_default();
    format!(
        "{}/{}{score}{cut}\n  {}",
        sanitize(&result.namespace),
        sanitize(&result.key),
        sanitize(text)
    )
}

#[cfg(test)]
mod tests {
    use super::{answer_code, is_rumor_id};
    use crate::exit;
    use stratum_node_core::{MemoryAnswer, MemoryAnswerStatus};

    #[test]
    fn each_answer_status_has_its_exit_code() {
        for (status, code) in [
            (MemoryAnswerStatus::Ok, exit::OK),
            (MemoryAnswerStatus::Refused, exit::MEMORY_REFUSED),
            (MemoryAnswerStatus::Stale, exit::MEMORY_STALE),
            (MemoryAnswerStatus::Busy, exit::MEMORY_BUSY),
            (MemoryAnswerStatus::Unavailable, exit::MEMORY_UNAVAILABLE),
        ] {
            assert_eq!(answer_code(&MemoryAnswer::status(status)), code, "{status}");
        }
    }

    #[test]
    fn a_rumor_id_is_64_lowercase_hex_digits() {
        assert!(is_rumor_id(&"ab".repeat(32)));
        assert!(!is_rumor_id(&"AB".repeat(32)));
        assert!(!is_rumor_id(&"ab".repeat(31)));
        assert!(!is_rumor_id(&format!("{}/x", "ab".repeat(32))));
    }
}
