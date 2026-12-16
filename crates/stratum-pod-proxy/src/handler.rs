//! One request on a lease socket, from its first byte to its answer.
//!
//! The order of checks, each refusing without asking the signer:
//!
//! 1. the gate's grammar (400);
//! 2. the view's lease has run out (503 `lease_expired`);
//! 3. this socket's lease is not in the view (403 `lease_revoked`), or the
//!    presented secret is not this lease's (401 `unauthorized`);
//! 4. exact dispatch: any query is 400; then the result route (with its
//!    own bucket and held answers, see `result_route`), or a pod route, or
//!    404;
//! 5. on a pod route: an `ended` lease or one past its deadline (403
//!    `lease_revoked`), a `claimed` one (503 `lease_starting`); a method
//!    other than `GET`, `HEAD`, `PUT`, `DELETE` (405); a path outside the
//!    owner's granted containers or an ACL (403 `outside_grant`); a method
//!    the container does not declare (405); a declared body over the
//!    lease's limit (413); the concurrency limits and the body budget (503
//!    `busy`); the token buckets (429);
//! 6. the body, within the read stall and the body deadline (408);
//! 7. the lease again, on a fresh view;
//! 8. the signer, the gate, and the relay.
//!
//! The secret route (`GET /_lease/v1/secrets/<name>`, Step 4f slice 2) is
//! dispatched at step 4 beside the result route. A method other than `GET`
//! is 405; a `claimed` lease is 503 `lease_starting` and an `ended` one 403
//! `lease_revoked`; a name the lease's view does not list is 404; then the
//! controller is asked, which re-checks the lease and writes
//! `secret.released`, and only then the signer, which releases once per
//! lease and name. The value is written to the job and the proxy's copy is
//! cleared.
//!
//! The job's `Authorization` header is its lease secret. It is read only by
//! the secret check, never logged, never forwarded and never formatted:
//! the parsed head is never passed to a log macro or put in an error.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use stratum_gate::wire::{
    exchange, parse_request_head, read_limited, reason, relay, Answer, Conn, ConnectionEnd,
    Framing, HeadError, Outgoing, PodPath, RequestHead, UpstreamError, MAX_HEAD_BYTES,
};
use stratum_node_core::{ContainerGrant, PodMethod, Sha256Digest};
use stratum_signer::client::ClientError as SignerError;
use stratum_work_wire::lease::{LeaseId, LeaseSecret};
use stratum_work_wire::proxy::{
    canonical_body_sha256, JobResult, SecretReleaseRequest, ViewLease, ViewLeaseState,
    LEASE_RESULT_PATH, LEASE_SECRETS_PREFIX, MAX_RESULT_BYTES, RESULTS_PATH, SECRET_RELEASE_PATH,
};
use tokio::net::UnixStream;
use tokio::time::Instant;

use crate::limits::{CachedAnswer, Reservation, MAX_CACHED_ANSWER_BYTES};
use crate::respond::Refusal;
use crate::view::{HeldView, Lookup};
use crate::Shared;

/// The response fields relayed from upstream; nothing else passes.
const RELAYED_FIELDS: [&str; 4] = ["content-type", "content-length", "etag", "retry-after"];

/// The pod server's `WWW-Authenticate` on its own 401.
const POD_SERVER_CHALLENGE: &[u8] = b"Nostr realm=\"Solid\"";

/// How a request ended without a refusal to write. Either way the
/// connection is then closed.
enum Finish {
    /// An answer was relayed to the job.
    Relayed,
    /// The job went away or broke off; nothing more to write.
    Silent,
}

/// What the handler knows about the request when it must refuse.
#[derive(Default)]
struct Reply {
    body: crate::respond::Body,
}

/// Serves one connection: one request, one answer, then a lingering close.
pub(crate) async fn serve(shared: &Arc<Shared>, lease: LeaseId, stream: UnixStream) {
    let mut conn = Conn::new(stream);
    let mut reply = Reply::default();
    if let Err(refusal) = handle(shared, lease, &mut conn, &mut reply).await {
        tracing::info!(
            lease = %lease,
            status = refusal.status,
            code = refusal.code,
            "lease request refused"
        );
        let _ = conn
            .write_all_within(&refusal.encode(reply.body), shared.timeouts.stall)
            .await;
    }
    conn.shutdown(shared.timeouts.linger).await;
}

/// The lease as found at one moment: its view and its record.
struct Found {
    view: Arc<HeldView>,
    lease: Arc<ViewLease>,
}

/// Steps 2 and 3 of the order: the view's lease, the lease's presence.
fn look_up(shared: &Shared, lease: &LeaseId) -> Result<Found, Refusal> {
    match shared.view.lookup(lease, shared.clock.monotonic()) {
        Lookup::Expired => Err(Refusal::lease_expired()),
        Lookup::Absent => Err(Refusal::lease_revoked()),
        Lookup::Present { view, lease } => Ok(Found { view, lease }),
    }
}

/// The secret check: `Authorization: Bearer <secret>` exactly, compared by
/// hash in constant time with this lease's stored hash only.
fn secret_matches(head: &RequestHead, lease: &ViewLease) -> bool {
    head.get("authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|presented| {
            LeaseSecret::verify_presented(presented, lease.secret_sha256.as_bytes())
        })
}

async fn handle(
    shared: &Arc<Shared>,
    lease_id: LeaseId,
    conn: &mut Conn<UnixStream>,
    reply: &mut Reply,
) -> Result<Finish, Refusal> {
    let deadline = Instant::now() + shared.timeouts.head;
    let raw = match conn.read_head(MAX_HEAD_BYTES, deadline).await {
        Ok(raw) => raw,
        Err(HeadError::Grammar(err)) => return Err(Refusal::grammar(err)),
        Err(_) => return Ok(Finish::Silent),
    };
    let head = parse_request_head(&raw).map_err(Refusal::grammar)?;
    drop(raw);
    if head.method == "HEAD" {
        reply.body = crate::respond::Body::Omit;
    }

    let found = look_up(shared, &lease_id)?;
    if !secret_matches(&head, &found.lease) {
        tracing::warn!(lease = %lease_id, "lease secret missing or wrong");
        return Err(Refusal::unauthorized());
    }

    // Dispatch is on the exact target, so any query, an empty one
    // included, is refused before a route is chosen.
    if head.query().is_some() {
        return Err(Refusal::bad_request(
            "a query string is not accepted on a lease socket",
        ));
    }
    let path = head.path();
    if path == stratum_work_wire::proxy::LEASE_EXCHANGE_PATH {
        return exchange_route(shared, lease_id, conn, &head).await;
    }
    if path == LEASE_RESULT_PATH {
        if head.method == "POST" {
            return result_route(shared, lease_id, conn, &head).await;
        }
        return Err(Refusal::not_found());
    }
    if let Some(name) = path.strip_prefix(LEASE_SECRETS_PREFIX) {
        return secret_route(shared, lease_id, conn, &head, &found, name).await;
    }
    if path.starts_with("/pods/") {
        return pod_route(shared, lease_id, conn, &head, &found).await;
    }
    Err(Refusal::not_found())
}

/// The lease-state part of a pod route's checks, made at the head and
/// again after the body.
fn check_state(shared: &Shared, lease: &ViewLease) -> Result<(), Refusal> {
    match lease.state {
        ViewLeaseState::Started => {}
        ViewLeaseState::Claimed => return Err(Refusal::lease_starting()),
        _ => return Err(Refusal::lease_revoked()),
    }
    if shared.clock.now().as_secs() >= lease.deadline.as_secs() {
        return Err(Refusal::lease_revoked());
    }
    Ok(())
}

// Reverse RPC over the same lease socket. A job cannot supply a lease ID,
// another member's identity, a route, headers, or a target address.
async fn exchange_route(
    shared: &Arc<Shared>,
    lease: LeaseId,
    conn: &mut Conn<UnixStream>,
    head: &RequestHead,
) -> Result<Finish, Refusal> {
    use stratum_work_wire::proxy::{Exchange, WorkerExchange, EXCHANGE_PATH, MAX_EXCHANGE_BYTES};
    if head.method != "POST" {
        return Err(Refusal::method_not_allowed());
    }
    let length = head
        .content_length
        .ok_or_else(|| Refusal::bad_request("missing content length"))?;
    if usize::try_from(length).map_or(true, |n| n > MAX_EXCHANGE_BYTES) {
        return Err(Refusal::payload_too_large());
    }
    let _reservation = shared
        .limiter
        .reserve(lease, length)
        .ok_or_else(Refusal::busy)?;
    let current = look_up(shared, &lease)?;
    check_state(shared, &current.lease)?;
    shared
        .limiter
        .take_tokens(&current.lease.app_pk, shared.clock.monotonic())
        .map_err(Refusal::rate_limited)?;
    let Some(body) = read_body(shared, conn, length).await? else {
        return Ok(Finish::Silent);
    };
    let call: Exchange = serde_json::from_slice(&body)
        .map_err(|_| Refusal::bad_request("invalid sidecar exchange"))?;
    check_state(shared, &look_up(shared, &lease)?.lease)?;
    let body = serde_json::to_vec(&WorkerExchange {
        lease,
        exchange: call,
    })
    .map_err(|_| Refusal::bad_gateway())?;
    let request = Outgoing {
        method: "POST".into(),
        target: EXCHANGE_PATH.into(),
        headers: vec![
            ("Content-Type", "application/json".into()),
            ("Content-Length", body.len().to_string()),
        ],
        host: "localhost".into(),
        body,
    };
    let answer = exchange(&shared.controller, &request, shared.timeouts.upstream)
        .await
        .map_err(|_| Refusal::bad_gateway())?;
    match answer.head.status {
        200 => {}
        403 | 404 | 409 => return Err(Refusal::lease_revoked()),
        _ => return Err(Refusal::bad_gateway()),
    }
    let body = read_limited(answer, MAX_EXCHANGE_BYTES, shared.timeouts.upstream)
        .await
        .map_err(|_| Refusal::bad_gateway())?
        .ok_or_else(Refusal::bad_gateway)?;
    check_state(shared, &look_up(shared, &lease)?.lease)?;
    write_result_answer(
        shared,
        lease,
        conn,
        &CachedAnswer {
            status: 200,
            content_type: "application/json".into(),
            body,
        },
    )
    .await;
    Ok(Finish::Relayed)
}
fn pod_method(method: &str) -> Option<PodMethod> {
    PodMethod::ALL.into_iter().find(|m| m.as_str() == method)
}

/// The grant that governs `path`: the longest of the lease's containers
/// that holds it. `None` when the path is malformed, in another pod, an
/// ACL, or in no granted container.
fn governing_grant<'a>(lease: &'a ViewLease, path: &str) -> Option<(PodPath, &'a ContainerGrant)> {
    let path = PodPath::parse(path).ok()?;
    if path.owner() != lease.owner || path.is_acl() {
        return None;
    }
    let grant = lease
        .containers
        .iter()
        .filter(|grant| {
            path.as_str()
                .starts_with(grant.path.under(&lease.owner).as_str())
        })
        .max_by_key(|grant| grant.path.as_str().len())?;
    Some((path, grant))
}

async fn pod_route(
    shared: &Arc<Shared>,
    lease_id: LeaseId,
    conn: &mut Conn<UnixStream>,
    head: &RequestHead,
    found: &Found,
) -> Result<Finish, Refusal> {
    let lease = &found.lease;
    check_state(shared, lease)?;
    let method = pod_method(&head.method).ok_or_else(Refusal::method_not_allowed)?;
    let (path, grant) = governing_grant(lease, head.path()).ok_or_else(Refusal::outside_grant)?;
    if !grant.allows(method) {
        return Err(Refusal::method_not_allowed());
    }
    let length = head.content_length.unwrap_or(0);
    if length > lease.max_body_bytes {
        return Err(Refusal::payload_too_large());
    }
    let reservation = shared
        .limiter
        .reserve(lease_id, length)
        .ok_or_else(Refusal::busy)?;
    shared
        .limiter
        .take_tokens(&lease.app_pk, shared.clock.monotonic())
        .map_err(Refusal::rate_limited)?;

    let Some(body) = read_body(shared, conn, length).await? else {
        return Ok(Finish::Silent);
    };

    // The second check, on the view held now.
    let now = look_up(shared, &lease_id)?;
    if now.lease.secret_sha256 != lease.secret_sha256 {
        return Err(Refusal::lease_revoked());
    }
    check_state(shared, &now.lease)?;

    let authorization = sign(shared, lease_id, &now, method, &path, &body).await?;
    let request = build_request(head, method, &path, authorization, &now.view, body);
    let answer = exchange(&shared.gate, &request, shared.timeouts.upstream)
        .await
        .map_err(upstream_refusal)?;
    drop(request);
    if answer.head.status == 401 {
        if is_pod_server_401(&answer) {
            shared.pod_auth_refused.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(lease = %lease_id, "the pod server answered 401; relayed as pod_auth_refused");
            return Err(Refusal::pod_auth_refused());
        }
        tracing::error!(
            lease = %lease_id,
            "the gate answered 401 to a request the proxy built; relayed as it is"
        );
    }
    relay_answer(shared, lease_id, conn, answer, reservation).await;
    Ok(Finish::Relayed)
}

/// `GET /_lease/v1/secrets/<name>` (Step 4f, slice 2): one secret, once.
///
/// The proxy holds no secret and decides nothing about one. It checks what
/// it can see (the lease is `started`, the name is one the view lists),
/// asks the controller to allow the release, which writes `secret.released`
/// first, and asks the signer, which answers only for an enabled key with
/// a window open for this lease, once per lease and name. The value is
/// held in buffers that are cleared when they are dropped, and written to
/// the job with no `Content-Type` beyond `application/octet-stream`.
async fn secret_route(
    shared: &Arc<Shared>,
    lease_id: LeaseId,
    conn: &mut Conn<UnixStream>,
    head: &RequestHead,
    found: &Found,
    name: &str,
) -> Result<Finish, Refusal> {
    if head.method != "GET" {
        return Err(Refusal::method_not_allowed());
    }
    check_state(shared, &found.lease)?;
    if !stratum_node_core::is_valid_secret_name(name)
        || !found.lease.secrets.iter().any(|listed| listed == name)
    {
        return Err(Refusal::not_found());
    }
    let reservation = shared
        .limiter
        .reserve(lease_id, 0)
        .ok_or_else(Refusal::busy)?;
    shared
        .limiter
        .take_tokens(&found.lease.app_pk, shared.clock.monotonic())
        .map_err(Refusal::rate_limited)?;

    // The view again, as on every route that waits.
    let now = look_up(shared, &lease_id)?;
    if now.lease.secret_sha256 != found.lease.secret_sha256 {
        return Err(Refusal::lease_revoked());
    }
    check_state(shared, &now.lease)?;

    // The controller first: it re-checks and writes `secret.released`.
    let asked = serde_json::to_vec(&SecretReleaseRequest {
        lease: lease_id,
        name: name.to_owned(),
    })
    .map_err(|_| Refusal::bad_gateway())?;
    let request = Outgoing {
        method: "POST".to_owned(),
        target: SECRET_RELEASE_PATH.to_owned(),
        headers: vec![
            ("Content-Type", "application/json".to_owned()),
            ("Content-Length", asked.len().to_string()),
        ],
        host: "localhost".to_owned(),
        body: asked,
    };
    // From here the controller may have recorded the release, and a retry
    // would be told `secret_released`: every failure is `secret_unavailable`,
    // which a job does not retry (SJ76).
    let answer = exchange(&shared.controller, &request, shared.timeouts.upstream)
        .await
        .map_err(|_| Refusal::secret_unavailable())?;
    let status = answer.head.status;
    // The answer is `{}` or an error envelope. Only a 409 is read, for its
    // code: `secret_released` (already given on this lease) is not the
    // lease being over.
    let body = if status == 409 {
        read_limited(answer, 1024, shared.timeouts.upstream)
            .await
            .map_err(|_| Refusal::secret_unavailable())?
            .unwrap_or_default()
    } else {
        drop(answer);
        Vec::new()
    };
    match status {
        200 => {}
        404 => return Err(Refusal::not_found()),
        409 if contains(&body, br#""code":"secret_released""#) => {
            return Err(Refusal::secret_released());
        }
        409 => return Err(Refusal::lease_revoked()),
        other => {
            tracing::error!(lease = %lease_id, status = other, "the controller refused to release a secret");
            return Err(Refusal::secret_unavailable());
        }
    }

    // Then the signer, off the runtime.
    let client = shared.signer.clone();
    let pk = found.lease.app_pk;
    let lease = stratum_signer::wire::LeaseId::from_bytes(*lease_id.as_bytes());
    let asked_name = name.to_owned();
    let released =
        tokio::task::spawn_blocking(move || client.release_secret(&pk, lease, &asked_name)).await;
    let value = match released {
        Ok(Ok(value)) => value,
        Ok(Err(err)) => return Err(secret_refusal(lease_id, &err)),
        Err(_) => {
            tracing::error!(lease = %lease_id, "the signer call did not complete");
            return Err(Refusal::bad_gateway());
        }
    };
    let mut out = zeroize::Zeroizing::new(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            value.len()
        )
        .into_bytes(),
    );
    out.extend_from_slice(&value);
    drop(value);
    if let Err(err) = conn.write_all_within(&out, shared.timeouts.stall).await {
        tracing::info!(lease = %lease_id, ?err, "the job did not read its secret");
    }
    drop(out);
    drop(reservation);
    Ok(Finish::Relayed)
}

/// Whether `needle` occurs in `haystack`.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// What the job sees for a refusal of the signer to release a secret.
fn secret_refusal(lease: LeaseId, err: &SignerError) -> Refusal {
    match err.code() {
        Some("key_disabled") => Refusal::key_disabled(),
        Some("no_secret") => Refusal::not_found(),
        Some("secret_released") => Refusal::secret_released(),
        // The controller has recorded this lease's release of the name, so
        // a retry would be refused: a window that is not open (a signer
        // that restarted) and every other failure end the ask for good, and
        // the job is not told to retry (SJ76).
        Some("no_window") => {
            tracing::warn!(lease = %lease, "the signer has no open window for the lease");
            Refusal::secret_unavailable()
        }
        Some(code) => {
            tracing::error!(lease = %lease, code, "the signer refused a secret the controller allowed");
            Refusal::secret_unavailable()
        }
        None => {
            tracing::warn!(lease = %lease, error = %err, "the signer could not be reached");
            Refusal::secret_unavailable()
        }
    }
}

/// Reads exactly `length` body bytes. `Ok(None)` when the job broke off.
async fn read_body(
    shared: &Shared,
    conn: &mut Conn<UnixStream>,
    length: u64,
) -> Result<Option<Vec<u8>>, Refusal> {
    let n = usize::try_from(length).map_err(|_| Refusal::payload_too_large())?;
    match conn
        .read_body_within(n, shared.timeouts.stall, shared.timeouts.body)
        .await
    {
        Ok(body) => Ok(Some(body)),
        Err(err) if err.kind() == std::io::ErrorKind::TimedOut => Err(Refusal::request_timeout()),
        Err(_) => Ok(None),
    }
}

/// The pod server's own 401: its challenge and an empty body. The gate's
/// 401 has a JSON body and a bare `Nostr` challenge.
fn is_pod_server_401(answer: &Answer) -> bool {
    answer.head.status == 401
        && answer
            .head
            .values("www-authenticate")
            .any(|value| value == POD_SERVER_CHALLENGE)
        && matches!(answer.framing, Framing::Empty | Framing::Length(0))
}

/// Asks the signer, off the runtime, for the `Authorization` of this
/// request as the lease's application key.
async fn sign(
    shared: &Arc<Shared>,
    lease_id: LeaseId,
    found: &Found,
    method: PodMethod,
    path: &PodPath,
    body: &[u8],
) -> Result<String, Refusal> {
    let url = format!("{}{}", found.view.origin, path.as_str());
    // The body rule: a payload hash exactly when there is a body, which is
    // always for `PUT` and never otherwise.
    let payload = (method == PodMethod::Put).then(|| Sha256Digest::of(body));
    let client = shared.signer.clone();
    let pk = found.lease.app_pk;
    let lease = stratum_signer::wire::LeaseId::from_bytes(*lease_id.as_bytes());
    let signed = tokio::task::spawn_blocking(move || {
        client.sign(&pk, lease, method.as_str(), &url, payload.as_ref())
    })
    .await;
    match signed {
        Ok(Ok(authorization)) => Ok(authorization),
        Ok(Err(err)) => Err(signer_refusal(lease_id, &err)),
        Err(_) => {
            tracing::error!(lease = %lease_id, "the signer call did not complete");
            Err(Refusal::bad_gateway())
        }
    }
}

/// What the job sees for a signer refusal. A closed window is retryable:
/// a signer restart closes every window until the controller reopens it.
fn signer_refusal(lease: LeaseId, err: &SignerError) -> Refusal {
    match err.code() {
        Some("key_disabled") => Refusal::key_disabled(),
        Some("no_window") => Refusal::lease_starting(),
        Some("outside_pod") => Refusal::outside_pod(),
        Some(code) => {
            tracing::error!(lease = %lease, code, "the signer refused a request the proxy checked");
            Refusal::bad_gateway()
        }
        None => {
            tracing::warn!(lease = %lease, error = %err, "the signer could not be reached");
            Refusal::bad_gateway()
        }
    }
}

/// The upstream request, built from parsed parts only: the method, the
/// path, `Content-Type`, `If-Match` and `If-None-Match` from the job, the
/// canonical authority as `Host`, the signer's `Authorization`, and a
/// `Content-Length` generated from the held body for a `PUT`.
fn build_request(
    head: &RequestHead,
    method: PodMethod,
    path: &PodPath,
    authorization: String,
    view: &HeldView,
    body: Vec<u8>,
) -> Outgoing {
    let mut headers: Vec<(&'static str, String)> = vec![("Authorization", authorization)];
    for (name, lower) in [
        ("Content-Type", "content-type"),
        ("If-Match", "if-match"),
        ("If-None-Match", "if-none-match"),
    ] {
        for value in head.all(lower) {
            headers.push((name, value.to_owned()));
        }
    }
    if method == PodMethod::Put {
        headers.push(("Content-Length", body.len().to_string()));
    }
    Outgoing {
        method: method.as_str().to_owned(),
        target: path.as_str().to_owned(),
        headers,
        host: view.authority.clone(),
        body,
    }
}

fn upstream_refusal(err: UpstreamError) -> Refusal {
    match err {
        UpstreamError::Timeout => Refusal::gateway_timeout(),
        _ => Refusal::bad_gateway(),
    }
}

/// Relays `answer` with only the allowed fields, holding the request's
/// reservation until the relay has ended.
async fn relay_answer(
    shared: &Shared,
    lease_id: LeaseId,
    conn: &mut Conn<UnixStream>,
    mut answer: Answer,
    reservation: Reservation,
) {
    answer.head.headers.retain(|(name, _)| {
        RELAYED_FIELDS
            .iter()
            .any(|keep| name.eq_ignore_ascii_case(keep))
    });
    if let Err((err, written)) = relay(
        answer,
        conn,
        ConnectionEnd::Close,
        shared.timeouts.upstream,
        shared.timeouts.stall,
    )
    .await
    {
        tracing::info!(lease = %lease_id, ?err, written, "relay ended early");
    }
    drop(reservation);
}

/// The longest `resource` a result may name, in bytes: the controller's
/// own bound on a pod path it will record. A longer one can never be
/// recorded, so it is refused here and not sent.
pub(crate) const MAX_RESULT_RESOURCE_BYTES: usize = 1024;

/// `POST /_lease/v1/result`: the job's result, with the lease taken from
/// the socket, forwarded unsigned to the controller and its answer
/// relayed. Served on `claimed`, `started` and `ended` leases alike; the
/// controller decides.
///
/// A job is not trusted with the controller's time. In order: a missing
/// or oversize `Content-Length` (400, 413); the concurrency limits and the
/// body budget (503 `busy`); the lease's result bucket (429
/// `rate_limited` with `Retry-After`), all before the body is read; then
/// the body, the lease again, a body that is not a result or names a
/// `resource` over [`MAX_RESULT_RESOURCE_BYTES`] (400); then a final
/// answer the proxy already holds for this very result, which is given
/// again without asking; and only then the controller.
async fn result_route(
    shared: &Arc<Shared>,
    lease_id: LeaseId,
    conn: &mut Conn<UnixStream>,
    head: &RequestHead,
) -> Result<Finish, Refusal> {
    let length = head
        .content_length
        .ok_or_else(|| Refusal::bad_request("a result needs a content-length"))?;
    if usize::try_from(length).map_or(true, |n| n > MAX_RESULT_BYTES) {
        return Err(Refusal::payload_too_large());
    }
    let reservation = shared
        .limiter
        .reserve(lease_id, length)
        .ok_or_else(Refusal::busy)?;
    shared
        .limiter
        .take_result_token(lease_id, shared.clock.monotonic())
        .map_err(Refusal::result_rate_limited)?;
    let Some(body) = read_body(shared, conn, length).await? else {
        return Ok(Finish::Silent);
    };
    let found = look_up(shared, &lease_id)?;
    let result: JobResult = serde_json::from_slice(&body)
        .map_err(|_| Refusal::bad_request("the body is not a result"))?;
    if result
        .resource
        .as_ref()
        .is_some_and(|resource| resource.len() > MAX_RESULT_RESOURCE_BYTES)
    {
        return Err(Refusal::bad_request(
            "the result's resource is longer than 1024 bytes",
        ));
    }
    let report = result.for_lease(lease_id);
    let key = canonical_body_sha256(&report);
    if let Some(cached) = shared.limiter.cached_result(&lease_id, &key) {
        tracing::info!(lease = %lease_id, status = cached.status, "result answered again from the proxy");
        write_result_answer(shared, lease_id, conn, &cached).await;
        drop(reservation);
        return Ok(Finish::Relayed);
    }
    let report = serde_json::to_vec(&report)
        .map_err(|_| Refusal::bad_request("the body is not a result"))?;
    let request = Outgoing {
        method: "POST".to_owned(),
        target: RESULTS_PATH.to_owned(),
        headers: vec![
            ("Content-Type", "application/json".to_owned()),
            ("Content-Length", report.len().to_string()),
        ],
        host: "localhost".to_owned(),
        body: report,
    };
    let answer = exchange(&shared.controller, &request, shared.timeouts.upstream)
        .await
        .map_err(upstream_refusal)?;
    let status = answer.head.status;
    tracing::info!(lease = %lease_id, status, "result relayed to the controller");
    if !is_final_result_answer(&answer, found.lease.state) {
        relay_answer(shared, lease_id, conn, answer, reservation).await;
        return Ok(Finish::Relayed);
    }
    let content_type = answer
        .head
        .values("content-type")
        .next()
        .and_then(|value| std::str::from_utf8(value).ok())
        .unwrap_or("application/json")
        .to_owned();
    let body = read_limited(answer, MAX_CACHED_ANSWER_BYTES, shared.timeouts.upstream)
        .await
        .map_err(upstream_refusal)?
        .ok_or_else(Refusal::bad_gateway)?;
    let cached = CachedAnswer {
        status,
        content_type,
        body,
    };
    write_result_answer(shared, lease_id, conn, &cached).await;
    shared.limiter.cache_result(&lease_id, key, cached);
    drop(reservation);
    Ok(Finish::Relayed)
}

/// Whether the controller's answer to a result is final for that result
/// on that lease, and small enough to hold.
///
/// 200 is the acknowledgement, recorded now or earlier, and the same body
/// gets it again for good. 409 is final only once the lease is `started`
/// or `ended` in the view: it then holds a different result or is no
/// longer current, and neither changes. A `claimed` lease's 409 is not
/// kept, because the same result is accepted once the lease has started.
fn is_final_result_answer(answer: &Answer, state: ViewLeaseState) -> bool {
    let settled = match answer.head.status {
        200 => true,
        409 => matches!(state, ViewLeaseState::Started | ViewLeaseState::Ended),
        _ => false,
    };
    let fits = match answer.framing {
        Framing::Length(n) => usize::try_from(n).is_ok_and(|n| n <= MAX_CACHED_ANSWER_BYTES),
        _ => false,
    };
    settled && fits
}

/// Writes a kept answer to the job with the fields a relay would pass:
/// the status, `Content-Type`, a generated `Content-Length` and the body.
async fn write_result_answer(
    shared: &Shared,
    lease_id: LeaseId,
    conn: &mut Conn<UnixStream>,
    cached: &CachedAnswer,
) {
    let mut out = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        cached.status,
        reason(cached.status),
        cached.content_type,
        cached.body.len()
    )
    .into_bytes();
    out.extend_from_slice(&cached.body);
    if let Err(err) = conn.write_all_within(&out, shared.timeouts.stall).await {
        tracing::info!(lease = %lease_id, ?err, "the job did not read its result answer");
    }
}
