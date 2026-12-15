//! `stratum-gate`: the only listener a remote caller reaches on a Stratum
//! node.
//!
//! The gate treats every byte on its listener as hostile. It holds nothing
//! durable (no key, no database, no state volume): an in-memory copy of the
//! member directory, a replay cache and a random boot identifier. It is
//! trusted for three things only: the membership check, confining callers
//! to pod, admission, steward and tenant routes, and filtering headers. The pod server
//! verifies every signature and access rule again.
//!
//! # What a request goes through
//!
//! A request is read under a strict HTTP/1.1 grammar and refused with 400
//! if it breaks it. For `/pods/<64 lowercase hex>/…` and
//! `/pods/<64 lowercase hex>.acl` the decisions are, in order:
//!
//! 1. grammar (400), path outside the allow-list (404), path shape (400);
//! 2. `Host` other than the canonical authority (421), `Origin` other than
//!    the canonical origin (403) unless it is a listed browser origin on the
//!    member listener (see "Browser origins");
//!
//!    2a. a listed browser origin's preflight (`OPTIONS` with
//!    `Access-Control-Request-Method`): answered by the gate, 204 or 403
//!    `preflight_refused`, and never forwarded;
//! 3. no directory, or its lease has run out (503 `gate_unavailable`, logged
//!    as `lease_expired` when the lease has run out; this
//!    also covers the unsigned profile read, so a gate whose lease has run
//!    out serves nothing from a pod);
//! 4. method other than `GET`, `HEAD`, `PUT`, `DELETE`, or `DELETE` of a
//!    root ACL (405);
//!
//!    then **the unsigned profile read**: a `GET` or `HEAD` with no
//!    `Authorization` field at all whose request target, as received, is
//!    byte for byte `/pods/<64 lowercase hex>/profile/card.jsonld`. It is
//!    forwarded when the owner is `provisioned`, `active` or `suspended`
//!    and fewer than [`MAX_PROFILE_READS`] are in flight (503 otherwise);
//!    any other owner gets the same 404, field for field and byte for
//!    byte, as a private or missing card. See "The profile read" below;
//! 5. `Authorization` missing or not a well-formed event (401 with
//!    `WWW-Authenticate: Nostr`). Any `Authorization` field, even an empty
//!    or malformed one, selects this signed processing;
//! 6. the claimed author is `suspended` (403 `suspended`); otherwise not
//!    `active`, and not a `provisioned` owner addressing their own pod
//!    (403), decided before any signature is verified;
//! 7. signature, event ID, kind, tags, URL (`<canonical origin><path>[?query]`
//!    exactly as received), method or time (401);
//! 8. the owner in the path is `suspended` (403 `suspended`, whoever signs,
//!    the owner included); otherwise not `active` and not a `provisioned`
//!    owner who is the requester (404);
//! 9. a body larger than `max_pod_body_bytes`, or than the whole body
//!    budget, by its `Content-Length` (413); a `PUT` to an owner the
//!    directory marks `over_quota` (507 `insufficient_storage`, decided on
//!    the head alone, bytes that came with it discarded); the length is
//!    reserved from the body budget (503 with `Stratum-Busy: gate` and `Retry-After: 1` if it does
//!    not fit now); the whole body is read (408 if it stalls or misses the
//!    whole-body deadline). Then, by the clock read again and under one
//!    lock: the lease is tested once more (503, as in decision 3); the
//!    requester's and the owner's state are read again from the directory
//!    held now (`suspended` or unknown at either end is 403 `suspended`,
//!    anything decisions 6 and 8 would now refuse is refused as they
//!    would); a `PUT` to an owner now over quota is 507; and for a write,
//!    writes paused (503 with `Stratum-Busy: gate` and `Retry-After`), pod volume low (507),
//!    otherwise a write permit is taken. A refusal here returns what was
//!    taken before it, so a request refused with 408, 503 or 507 spends
//!    nothing and can be sent again unchanged, and a slow upload never
//!    holds a write permit;
//! 10. by a clock read immediately before it, the replay reservation: an
//!     event dated before the gate's start during its first 60 seconds
//!     (401), one that has left the signing window while its body arrived
//!     (401), one already reserved (401), cache full (503);
//! 11. the upstream request is built from the parsed parts and sent once;
//!     the permit and the budget are released when the pod server answers.
//!
//! The upstream request carries the parsed method, the validated path and
//! query, the body, the `Authorization` value unchanged and only
//! `Content-Type`, `Content-Length`, `Accept`, `If-Match`, `If-None-Match`
//! and `Range`; the gate sets `Host` itself. The gate sets its own framing
//! on the response.
//!
//! A member's file shares its origin with the front page, so of a pod
//! server's answer, whatever its status and on either listener, only the
//! fields a pod client needs are relayed: `Content-Type`,
//! `Content-Encoding`, `ETag`, `Last-Modified`, `Content-Range`,
//! `Accept-Ranges`, `Location`, `Link`, `WAC-Allow`, `Allow`,
//! `Accept-Patch`, `Accept-Post`, `Accept-Put`, `MS-Author-Via`,
//! `Updates-Via`, `WWW-Authenticate`, `Retry-After`, `Date` and `Vary`.
//! Every other field is dropped, known to the gate or not, and the gate
//! then adds `Content-Security-Policy: sandbox`, `X-Content-Type-Options:
//! nosniff` and `Cache-Control: no-store`. A controller's answer loses only
//! `Set-Cookie`, every `Access-Control-*` field, `Service-Worker-Allowed`
//! and the hop-by-hop fields. The gate's own refusals are JSON with
//! `X-Content-Type-Options: nosniff`. The only `Access-Control-*` fields a
//! caller ever sees are the gate's own (see "Browser origins").
//!
//! # The profile read
//!
//! The one request served without a signature. Upstream it is always a
//! `GET` (also for a `HEAD`, so that the card can be read and judged), and
//! carries no `Authorization`, no body and only `Host`,
//! `Accept: application/ld+json` (whatever the caller sent) and
//! `Connection: close`: no conditional or range field. An upstream 200 whose
//! `Content-Type` is exactly `application/ld+json`, whose body is at most
//! [`PROFILE_MAX_BYTES`](stratum_node_core::PROFILE_MAX_BYTES) and which
//! [`card_names_owner`](stratum_node_core::card_names_owner) says links
//! its `WebID` to the owner and to no other DID, key or sameAs target (given the card's own address under the canonical
//! origin) is answered 200 with `Content-Type: application/ld+json`,
//! `Content-Length`, `ETag` and `Last-Modified` (each when upstream sent
//! exactly one), `X-Content-Type-Options: nosniff`,
//! `Content-Security-Policy: sandbox` and `Cache-Control: no-store`, plus
//! `Connection: close` when the connection ends; the body for `GET` only
//! (a `HEAD` states the length a `GET` has). A card that does not name its
//! owner is the gate's own 404, byte for byte the answer for a missing one,
//! and is logged as `profile_not_owner` (a missing or private card is
//! `profile_not_served`). Every other upstream answer is the gate's
//! own 404; an upstream that cannot be reached or breaks off is 503
//! `pod_unavailable`; an exchange whose answer, served or refused, is not
//! written within [`PROFILE_DEADLINE`] has its connection closed with no
//! answer, and a slot is held until its answer is written. The owner's
//! state and the lease are tested against the directory held at the time,
//! under the directory's lock, before forwarding and again once the answer
//! is in: an owner no longer listed then gets the same 404, and a lease run
//! out by then gets 503, so the card is not relayed. It takes no write
//! permit, no body budget and no replay entry. A later request on the same
//! connection is judged on its own.
//!
//! A refusal of a `HEAD` request carries the same status and fields as the
//! `GET` refusal, `Content-Length` included, and no body.
//!
//! `/api/v1/admission/<name>` is served for the four names the controller
//! serves (`notice`, `redeem`, `operation`, `confirm`; any other is 404).
//! It goes through the grammar, `Host` and `Origin` (a listed browser
//! origin's preflight is answered there, as on a pod path), its rate limit (429
//! with `Retry-After`: `limits.admission_requests_per_minute` on `notice`
//! and on `redeem`, a token bucket shared by `operation` and `confirm`)
//! and a 64 KiB body limit, then to the controller's `tenant.sock` with
//! `Authorization`, `Content-Type` and `Content-Length` only. The
//! controller authenticates it. The tenant route paths
//! (`/api/v1/catalogue`, `/api/v1/installations`,
//! `/api/v1/installations/<id>` and `/api/v1/installations/<id>/<action>`;
//! the session routes; and the Step 4e memory routes
//! `/api/v1/memory/grants` (`GET`, `POST`),
//! `/api/v1/memory/grants/<grant_id>/revoke` (`POST`),
//! `/api/v1/memory/remote` (`POST`) and `/api/v1/memory/remote/<rumor_id>`
//! (`GET`), each identifier 64 lower-case hexadecimal digits; all exactly,
//! with no query) go to `tenant.sock` with the same three fields,
//! for an `active` member whose signature the gate has verified. Refusals,
//! in order: on the proxy listener, or when the claimed author is a listed
//! application key, 403 `app_forbidden`; a method the path does not take,
//! 405; a directory lease that has run out, 503 `gate_unavailable`; a
//! claimed author who is not an `active` member, 403 (`suspended` for a
//! suspended one, else `forbidden`); a signature, event ID, kind, tag, URL,
//! method or time that fails, 401; a declared body over 64 KiB, 413; the
//! member's or the node's tenant bucket empty ([`TENANT_RATE_LIMITS`]), 429
//! `rate_limited` with `Retry-After`; and, once the body is held, a
//! `payload` tag that is not the body's SHA-256, 401. The requester is
//! logged only once verified. The controller verifies the request again.
//! Every other path is 404, `/api/v1/memory/federated` (the name a
//! federated memory request is signed for, never an HTTP route) among
//! them. Because only an `active` member is forwarded, a suspended member
//! cannot revoke a memory grant through the gate, although the controller
//! would allow it; a suspended grantor's grants answer nothing meanwhile.
//!
//! `/api/v1/steward/invitations` (forum tier) is the steward route, matched
//! as the whole target (a query, a trailing `/` or any other path under
//! `/api/v1/steward` is 404). It goes through the grammar, `Host` and
//! `Origin` (with a listed origin's preflight), then: on the proxy listener,
//! 403 `app_forbidden`; a method other than `POST`, 405 with `Allow: POST`;
//! a lease that has run out, 503; no NIP-98 `Authorization`, 401; a
//! claimed author that is a listed application key, 403 `app_forbidden`;
//! a claimed author that is not one of the directory's `stewards`, 403
//! `forbidden`, with no signature checked; a signature that does not
//! verify over the canonical URL (freshness aside, so the controller can
//! answer a resend), 401; a body over 64 KiB, 413; a `payload` tag that is
//! not the body's SHA-256, 401; then the steward's own window at
//! `limits.admission_requests_per_minute`, apart from `redeem`'s and every
//! other steward's, 429 with `Retry-After`. Only then does it go to
//! `tenant.sock` with `Authorization`, `Content-Type` and `Content-Length`
//! only, and the steward is logged as the requester. Nothing but a
//! steward's verified request takes from its window. The controller
//! authenticates the request again and decides it.
//!
//! # Browser origins
//!
//! The directory carries `browser_origins` (`node.browser_origins`, at
//! most eight lower-case `https://` origins; an answer with a malformed
//! entry is refused whole and the gate keeps what it held; an answer
//! without the field lists none). While it lists none, the gate answers
//! every request byte for byte as alpha.13 did, except on the steward
//! route, which alpha.13 did not serve (404 there).
//!
//! The directory also carries `stewards` (`membership.stewards` in force,
//! at most four keys in lower-case hex; malformed, repeated or too many
//! refuses the answer whole; absent lists none).
//!
//! While it lists some, the CORS routes are the pod paths (the unsigned
//! profile read included), the four admission routes and the steward
//! route, on the member listener only. On those routes:
//!
//! - an `Origin` byte-equal to a listed entry passes decision 2; on every
//!   other route, and on the proxy listener, it is a foreign origin (403);
//! - a preflight from a listed origin is answered at decision 2a: 204 with
//!   `Access-Control-Allow-Origin` naming that origin,
//!   `Access-Control-Allow-Methods` (`GET, HEAD, PUT, DELETE` on a pod path,
//!   `GET, HEAD, POST` on an admission route, `POST` on the steward route),
//!   `Access-Control-Allow-Headers` (`Accept, Authorization, Content-Type,
//!   If-Match, If-None-Match, Range` on a pod path; `Accept, Authorization,
//!   Content-Type` on an admission or the steward route, which forward no
//!   other field), `Access-Control-Max-Age` of
//!   [`PREFLIGHT_MAX_AGE_SECS`], `Vary: Origin`, `nosniff` and `no-store`,
//!   no `Content-Length` and no body. It is the same for every path of the
//!   route and is decided before the lease, the method and membership, so
//!   it reveals nothing; it takes no rate token. A preflight asking for
//!   another method, a field outside the route's list, or naming two
//!   methods, is
//!   403 `preflight_refused` with `Vary: Origin` and no
//!   `Access-Control-Allow-Origin`;
//! - every other answer, relayed or refused by the gate, carries `Vary`
//!   naming `Origin` once (merged into a relayed `Vary`), whatever the
//!   request's `Origin`; to a listed origin it also carries
//!   `Access-Control-Allow-Origin` naming it and
//!   `Access-Control-Expose-Headers: ETag, Last-Modified, Location, Link,
//!   WAC-Allow, Allow, Accept-Patch, Accept-Post, Accept-Put, Content-Range,
//!   Accept-Ranges, Retry-After, WWW-Authenticate, MS-Author-Via,
//!   Updates-Via`. A malformed pod path's 400 is a pod route's answer and
//!   carries them; a refusal made before a route class exists (grammar,
//!   a path outside the allow-list) or without a directory does not.
//!
//! `Access-Control-Allow-Credentials` is never sent, and
//! `Access-Control-Allow-Origin` is never `*` nor any value but the
//! request's own listed `Origin`. `Origin` is not forwarded upstream. The
//! signature is still verified against `<canonical origin><target>`, so a
//! page on a listed origin signs the node's URL, as any client does.
//!
//! # The front page
//!
//! `/` is a single-page application, embedded in the binary and served from
//! memory with its four assets at `/_stratum/assets/<build-id>/<name>`
//! (`app.css`, `boot.js`, `stratum_web.js`, `stratum_web_bg.wasm`). The
//! build identifier is the first 16 hexadecimal digits of a SHA-256 over
//! the five embedded files, computed once at start, so a new build has new
//! asset URLs. These are the only routes besides the profile read that need
//! no signature. They are served on the member listener only (403
//! `app_forbidden` on the proxy listener), to `GET` and `HEAD` only (405),
//! under the same `Host` and `Origin` rules as every route, and need a
//! directory (503) because the page's `Content-Security-Policy` names the
//! canonical origin; the lease is not tested. A target is matched byte for
//! byte as received: a query, another identifier, another name or any
//! other path at or under `/_stratum` is 404, and `/index.html` is not the
//! page. Nothing at or under `/_stratum` is ever forwarded.
//!
//! The page is `no-store` and carries a policy that allows script and
//! style from `<canonical origin>/_stratum/assets/` only, never `'self'`,
//! so it cannot load a member's file as code. An asset is immutable for a
//! year under a strong `ETag` (its own SHA-256), answers a matching
//! `If-None-Match` with 304, and is sandboxed if opened as a document.
//! Nothing is compressed. The whole answer must be written within
//! [`WEB_RESPONSE_DEADLINE`]. No rate bucket counts these requests: the
//! gate keeps no per-address limit on any route, and they cost it no
//! upstream exchange, no lock and no memory beyond the connection.
//!
//! # The directory
//!
//! A background client long-polls the controller's `gate.sock`. Each answer
//! replaces the directory when its epoch differs from the one held, whatever
//! its revision, and renews a lease of at most [`MAX_LEASE_SECS`]. Each
//! request reports `drained` (writes paused and no permit held; a write
//! holds its permit only from after its body is read until the pod server
//! answers) and
//! `tainted` (within [`TAINT_SECS`] of the gate's start or of a forwarded
//! write that ended without an answer from the pod server).
//!
//! # Bounds
//!
//! At most [`MAX_CONNECTIONS`] connections are served at once; a request
//! head is at most [`MAX_HEAD_BYTES`] and must arrive within
//! [`REQUEST_HEAD_TIMEOUT`]; a body read that makes no progress for
//! [`REQUEST_BODY_TIMEOUT`], or a pod request body not complete within
//! [`REQUEST_BODY_DEADLINE`], ends the request (408 for a pod request, the
//! connection closed for an admission request). Pod request bodies held
//! in memory at once total at most the body budget
//! ([`DEFAULT_BODY_BUDGET_BYTES`] unless
//! [`GateOptions::with_body_budget_bytes`] says otherwise); admission bodies
//! are outside it, being bounded at [`MAX_ADMISSION_BODY_BYTES`] each.
//!
//! The optional proxy listener ([`GateOptions::with_proxy_listen`] or
//! [`GateOptions::with_proxy_listen_at`]) serves at most
//! [`MAX_PROXY_CONNECTIONS`] connections and holds at most
//! [`DEFAULT_PROXY_BODY_BUDGET_BYTES`] of bodies, both counted inside the
//! gate-wide figures. These are ceilings: an option may lower them, and
//! [`start`] refuses one that would raise them ([`StartError::ProxyLimit`]),
//! so members always keep their headroom. The listener may be given a host
//! name, resolved once at start; every address it resolves to is bound, all
//! of them sharing the one connection limit, and a name that resolves to
//! nothing is refused ([`StartError::ProxyUnresolved`]).
//!
//! The member listener takes a host name the same way
//! ([`GateOptions::with_listen_at`]): resolved once at start, every address
//! it names bound, all of them sharing the gate-wide [`MAX_CONNECTIONS`],
//! and a name that resolves to nothing refused
//! ([`StartError::ListenUnresolved`]). In a container, a network alias that
//! exists on one network only binds the listener to that network's address
//! alone.
//!
//! # Reuse
//!
//! The request grammar, the upstream exchange and the token buckets are
//! public in [`wire`], for the pod proxy.
//!
//! # Request log
//!
//! One JSON line per request goes to standard output (or the writer given to
//! [`GateOptions::with_log_writer`]): time, method, route class (`pod`,
//! `admission`, `steward`, `tenant`, `web` for the front page and everything under
//! `/_stratum`, `other`, or `unparsed`), owner key, requester key, decision,
//! status and byte counts, and, for a request whose `Origin` is a listed
//! browser origin, that `origin` (a preflight's decision is `preflight` or
//! `preflight_refused`). Never an `Authorization`
//! value, a query string or a body.
//!
//! # Examples
//!
//! ```no_run
//! use stratum_gate::GateOptions;
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let gate = stratum_gate::start(GateOptions::new("pod:3000", "/run/stratum")).await?;
//! println!("gate listening on {}", gate.local_addr());
//! gate.shutdown().await;
//! # Ok(())
//! # }
//! ```

mod budget;
mod clock;
mod directory;
mod handler;
mod http;
mod log;
mod poller;
mod ratelimit;
mod replay;
mod stream_pump;
mod upstream;
mod web;
pub mod wire;

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use stratum_node_core::{RequestPolicy, UnixTime};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, Semaphore};
use tokio::task::JoinHandle;

pub use budget::DEFAULT_BODY_BUDGET_BYTES;
pub use clock::{Clock, ManualClock, SystemClock};
pub use directory::{MAX_LEASE_SECS, TAINT_SECS};
pub use handler::{
    BUDGET_RETRY_AFTER_SECS, MAX_ADMISSION_BODY_BYTES, PAUSED_RETRY_AFTER_SECS,
    PREFLIGHT_MAX_AGE_SECS,
};
pub use http::MAX_HEAD_BYTES;
pub use poller::POLL_WAIT_SECS;
pub use ratelimit::{
    PodRateLimits, ADMISSION_SIGNED_BURST, ADMISSION_SIGNED_RATE, DEFAULT_APP_KEYS_BURST,
    DEFAULT_APP_KEYS_RATE, DEFAULT_NODE_BURST, DEFAULT_NODE_RATE, DEFAULT_PRINCIPAL_BURST,
    DEFAULT_PRINCIPAL_RATE, TENANT_RATE_LIMITS,
};
pub use replay::{DEFAULT_REPLAY_CAPACITY, MUTATION_FUTURE_ALLOWANCE_SECS, REPLAY_RETENTION_SECS};

use crate::budget::BodyBudget;
use crate::directory::{ListenerKind, State};
use crate::log::RequestLog;
use crate::ratelimit::{AdmissionLimiter, PodRateLimiter};
use crate::replay::ReplayCache;
use crate::web::WebSurface;

/// Most connections served at once: 256. Further callers wait in the
/// kernel's listen backlog until one closes.
pub const MAX_CONNECTIONS: usize = 256;

/// Most connections served at once on the proxy listener (`proxy-gate`): 16,
/// counting toward [`MAX_CONNECTIONS`] so members keep at least 240. This
/// is the default and the ceiling: [`start`] refuses a higher figure.
pub const MAX_PROXY_CONNECTIONS: usize = 16;

/// Buffered pod request body budget on the proxy listener: 128 MiB,
/// counting toward [`DEFAULT_BODY_BUDGET_BYTES`] so members keep at least
/// 384 MiB. This is the default and the ceiling: [`start`] refuses a
/// higher figure.
pub const DEFAULT_PROXY_BODY_BUDGET_BYTES: u64 = 128 * 1024 * 1024;

/// Where a listener binds: one socket address, or a host name and port
/// resolved once when the gate starts. Used for both the proxy listener and
/// the member listener (the name is historical: the proxy listener had it
/// first).
///
/// A host name lets a container bind a listener to its address on one
/// named network without fixing that address in advance: give the
/// container a network alias that exists on that network only, and pass
/// the alias. Every address the name resolves to is bound; on the proxy
/// listener all of them share the one [`MAX_PROXY_CONNECTIONS`] limit and
/// body budget, and on the member listener the gate-wide
/// [`MAX_CONNECTIONS`]. A name that resolves to no address is refused at
/// start.
///
/// # Examples
///
/// ```
/// use stratum_gate::ProxyListen;
///
/// let addr: ProxyListen = "127.0.0.1:7462".parse()?;
/// assert_eq!(addr, ProxyListen::Addr("127.0.0.1:7462".parse()?));
///
/// let host: ProxyListen = "gate-proxy-listener:7462".parse()?;
/// assert_eq!(
///     host,
///     ProxyListen::Host { host: "gate-proxy-listener".to_owned(), port: 7462 }
/// );
///
/// assert!("no-port".parse::<ProxyListen>().is_err());
/// assert!("under_score:7462".parse::<ProxyListen>().is_err());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProxyListen {
    /// Bind exactly this address.
    Addr(SocketAddr),
    /// Resolve `host` when the gate starts and bind every address it names,
    /// each on `port`.
    Host {
        /// A DNS host name: letters, digits, `-` and `.`, not starting or
        /// ending with `-` or `.`, at most 253 bytes.
        host: String,
        /// The port to bind on every resolved address.
        port: u16,
    },
}

impl From<SocketAddr> for ProxyListen {
    fn from(addr: SocketAddr) -> Self {
        Self::Addr(addr)
    }
}

impl std::fmt::Display for ProxyListen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Addr(addr) => write!(f, "{addr}"),
            Self::Host { host, port } => write!(f, "{host}:{port}"),
        }
    }
}

/// Why a listen value could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("expected IP:PORT, [IPv6]:PORT or HOST:PORT with a DNS host name")]
pub struct ProxyListenParseError;

impl FromStr for ProxyListen {
    type Err = ProxyListenParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if let Ok(addr) = text.parse::<SocketAddr>() {
            return Ok(Self::Addr(addr));
        }
        let (host, port) = text.rsplit_once(':').ok_or(ProxyListenParseError)?;
        let port: u16 = port.parse().map_err(|_| ProxyListenParseError)?;
        let valid_host = !host.is_empty()
            && host.len() <= 253
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
            && !host.starts_with(['-', '.'])
            && !host.ends_with(['-', '.'])
            // All digits and dots would be a malformed IPv4 address.
            && !host.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        if !valid_host {
            return Err(ProxyListenParseError);
        }
        Ok(Self::Host {
            host: host.to_owned(),
            port,
        })
    }
}

/// Longest time to receive a complete request head, from accept or from the
/// end of the previous response: 10 seconds.
pub const REQUEST_HEAD_TIMEOUT: Duration = Duration::from_secs(10);

/// Longest a body read may make no progress: 10 seconds. A pod request
/// body that stalls this long is refused with 408; an admission body that
/// does closes the connection.
pub const REQUEST_BODY_TIMEOUT: Duration = Duration::from_secs(10);

/// Longest a whole pod request body may take to arrive, however steadily it
/// comes: 300 seconds. Past it the request is refused with 408.
pub const REQUEST_BODY_DEADLINE: Duration = Duration::from_secs(300);

/// Longest the gate waits for an upstream response head, and for each read
/// of an upstream body: 60 seconds.
pub const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(60);

/// Longest pause between attempts to reach the controller: 5 seconds.
pub const RECONNECT_BACKOFF_MAX: Duration = Duration::from_secs(5);

/// Most unsigned profile reads in flight at once: 32. A further one is
/// refused with 503.
pub const MAX_PROFILE_READS: usize = 32;

/// Longest an unsigned profile exchange may take, from the moment the gate
/// takes it up as the profile read until its answer, served or refused, is
/// written: 10 seconds. Past it the connection is closed with no answer.
pub const PROFILE_DEADLINE: Duration = Duration::from_secs(10);

/// Longest the gate takes to write the front page or one of its assets,
/// head and body: 60 seconds. Past it the connection is closed. The routes
/// are unsigned, so this bounds how long a caller that reads slowly, but
/// never stalls, can hold a connection.
pub const WEB_RESPONSE_DEADLINE: Duration = Duration::from_secs(60);

/// The default listen address, `127.0.0.1:7461`.
pub const DEFAULT_LISTEN: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 7461);

/// The controller's socket for the directory, in the run directory.
pub const GATE_SOCKET: &str = "gate.sock";

/// The controller's socket for tenant routes, in the run directory.
pub const TENANT_SOCKET: &str = "tenant.sock";

fn len_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// The read and upstream deadlines.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timeouts {
    pub(crate) head: Duration,
    pub(crate) body: Duration,
    pub(crate) body_total: Duration,
    pub(crate) upstream: Duration,
    /// The whole of one directory poll, head and body.
    pub(crate) poll: Duration,
    /// The whole of one unsigned profile exchange.
    pub(crate) profile: Duration,
}

/// Everything a connection and the directory client share.
#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) started_at: UnixTime,
    pub(crate) boot_id: String,
    pub(crate) state: Arc<State>,
    pub(crate) replay: ReplayCache,
    pub(crate) body_budget: Arc<BodyBudget>,
    pub(crate) proxy_body_budget: Arc<BodyBudget>,
    pub(crate) admission_limiter: AdmissionLimiter,
    pub(crate) pod_limiter: Option<PodRateLimiter>,
    /// The tenant routes' buckets: per verified member and node-wide.
    pub(crate) tenant_limiter: Option<PodRateLimiter>,
    pub(crate) log: RequestLog,
    pub(crate) upstream: String,
    pub(crate) tenant_sock: PathBuf,
    pub(crate) gate_sock: PathBuf,
    pub(crate) timeouts: Timeouts,
    pub(crate) reconnect_max: Duration,
    pub(crate) policy: RequestPolicy,
    /// Slots for unsigned profile reads in flight.
    pub(crate) profile_slots: Arc<Semaphore>,
    /// The embedded front page and its assets.
    pub(crate) web: WebSurface,
}

/// Whether the listen address may be non-loopback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListenScope {
    LoopbackOnly,
    PrivateNetwork,
}

/// Options for [`start`].
pub struct GateOptions {
    listen: ProxyListen,
    proxy_listen: Option<ProxyListen>,
    scope: ListenScope,
    upstream: String,
    run_dir: PathBuf,
    clock: Arc<dyn Clock>,
    log: Box<dyn Write + Send>,
    timeouts: Timeouts,
    replay_capacity: usize,
    body_budget_bytes: u64,
    proxy_body_budget_bytes: u64,
    proxy_max_connections: usize,
    pod_rate_limits: Option<PodRateLimits>,
    tenant_rate_limits: Option<PodRateLimits>,
    reconnect_max: Duration,
}

impl std::fmt::Debug for GateOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GateOptions")
            .field("listen", &self.listen)
            .field("proxy_listen", &self.proxy_listen)
            .field("scope", &self.scope)
            .field("upstream", &self.upstream)
            .field("run_dir", &self.run_dir)
            .field("clock", &self.clock)
            .field("timeouts", &self.timeouts)
            .field("replay_capacity", &self.replay_capacity)
            .field("body_budget_bytes", &self.body_budget_bytes)
            .field("proxy_body_budget_bytes", &self.proxy_body_budget_bytes)
            .field("proxy_max_connections", &self.proxy_max_connections)
            .field("pod_rate_limits", &self.pod_rate_limits)
            .field("tenant_rate_limits", &self.tenant_rate_limits)
            .field("reconnect_max", &self.reconnect_max)
            .finish_non_exhaustive()
    }
}

impl GateOptions {
    /// Forwards pod routes to `upstream` (`host:port`, plain HTTP) and uses
    /// the controller sockets in `run_dir`, listening on [`DEFAULT_LISTEN`]
    /// with the system clock, standard output for the request log and the
    /// default bounds.
    pub fn new(upstream: impl Into<String>, run_dir: impl Into<PathBuf>) -> Self {
        Self {
            listen: ProxyListen::Addr(DEFAULT_LISTEN),
            proxy_listen: None,
            scope: ListenScope::LoopbackOnly,
            upstream: upstream.into(),
            run_dir: run_dir.into(),
            clock: Arc::new(SystemClock),
            log: Box::new(std::io::stdout()),
            timeouts: Timeouts {
                head: REQUEST_HEAD_TIMEOUT,
                body: REQUEST_BODY_TIMEOUT,
                body_total: REQUEST_BODY_DEADLINE,
                upstream: UPSTREAM_TIMEOUT,
                poll: poller::POLL_DEADLINE,
                profile: PROFILE_DEADLINE,
            },
            replay_capacity: DEFAULT_REPLAY_CAPACITY,
            body_budget_bytes: DEFAULT_BODY_BUDGET_BYTES,
            proxy_body_budget_bytes: DEFAULT_PROXY_BODY_BUDGET_BYTES,
            proxy_max_connections: MAX_PROXY_CONNECTIONS,
            pod_rate_limits: Some(PodRateLimits::default()),
            tenant_rate_limits: Some(TENANT_RATE_LIMITS),
            reconnect_max: RECONNECT_BACKOFF_MAX,
        }
    }

    /// Sets the listen address. It must be a loopback address unless
    /// [`with_bind_private_network`](Self::with_bind_private_network) is set.
    #[must_use]
    pub fn with_listen(mut self, addr: SocketAddr) -> Self {
        self.listen = ProxyListen::Addr(addr);
        self
    }

    /// Sets the member listener to an address or to a host name resolved
    /// when the gate starts ([`ProxyListen`]). Every address the name
    /// resolves to is bound, all sharing [`MAX_CONNECTIONS`]; each must be
    /// loopback unless
    /// [`with_bind_private_network`](Self::with_bind_private_network) is set.
    #[must_use]
    pub fn with_listen_at(mut self, listen: ProxyListen) -> Self {
        self.listen = listen;
        self
    }

    /// Enables the second listener on `proxy-gate` for application keys only.
    /// Must be a loopback address unless
    /// [`with_bind_private_network`](Self::with_bind_private_network) is set.
    #[must_use]
    pub fn with_proxy_listen(mut self, addr: SocketAddr) -> Self {
        self.proxy_listen = Some(ProxyListen::Addr(addr));
        self
    }

    /// Enables the second listener on `proxy-gate` at an address or at a host
    /// name resolved when the gate starts ([`ProxyListen`]). Every address
    /// must be a loopback address unless
    /// [`with_bind_private_network`](Self::with_bind_private_network) is set.
    #[must_use]
    pub fn with_proxy_listen_at(mut self, listen: ProxyListen) -> Self {
        self.proxy_listen = Some(listen);
        self
    }

    /// Lowers the proxy listener's buffered pod body budget
    /// ([`DEFAULT_PROXY_BODY_BUDGET_BYTES`] by default, and at most that),
    /// further capped by the global body budget. [`start`] refuses a figure
    /// above [`DEFAULT_PROXY_BODY_BUDGET_BYTES`] with
    /// [`StartError::ProxyLimit`].
    #[must_use]
    pub fn with_proxy_body_budget_bytes(mut self, bytes: u64) -> Self {
        self.proxy_body_budget_bytes = bytes;
        self
    }

    /// Lowers the proxy listener's connection limit
    /// ([`MAX_PROXY_CONNECTIONS`] by default, and at most that). [`start`]
    /// refuses a figure above [`MAX_PROXY_CONNECTIONS`] with
    /// [`StartError::ProxyLimit`].
    #[must_use]
    pub fn with_proxy_max_connections(mut self, connections: usize) -> Self {
        self.proxy_max_connections = connections;
        self
    }

    /// Replaces the signed pod-request rate limits
    /// ([`PodRateLimits::default`] by default), or disables them when `None`.
    /// For tests only (E3b.11a); the gate binary always uses the defaults.
    #[must_use]
    pub fn with_pod_rate_limits(mut self, limits: Option<PodRateLimits>) -> Self {
        self.pod_rate_limits = limits;
        self
    }

    /// Replaces the tenant-route rate limits ([`TENANT_RATE_LIMITS`] by
    /// default), or disables them when `None`. For tests only; the gate
    /// binary always uses the defaults. The application-key figures are
    /// not read.
    #[must_use]
    pub fn with_tenant_rate_limits(mut self, limits: Option<PodRateLimits>) -> Self {
        self.tenant_rate_limits = limits;
        self
    }

    /// Asserts that the network namespace is private, so the listen address
    /// may be a non-loopback address such as `0.0.0.0:7461`; the same rule
    /// as `stratumd --bind-private-network`. For a container whose port is
    /// published on the host's loopback address only. Nothing else changes:
    /// `Host` must still be the canonical authority.
    #[must_use]
    pub fn with_bind_private_network(mut self) -> Self {
        self.scope = ListenScope::PrivateNetwork;
        self
    }

    /// Replaces the clock.
    #[must_use]
    pub fn with_clock(mut self, clock: impl Clock + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// Sends the request log to `writer` instead of standard output.
    #[must_use]
    pub fn with_log_writer(mut self, writer: impl Write + Send + 'static) -> Self {
        self.log = Box::new(writer);
        self
    }

    /// Replaces the head deadline and the body stall deadline
    /// ([`REQUEST_HEAD_TIMEOUT`] and [`REQUEST_BODY_TIMEOUT`] by default).
    /// For tests; the binary uses the defaults.
    #[must_use]
    pub fn with_read_timeouts(mut self, head: Duration, body: Duration) -> Self {
        self.timeouts.head = head;
        self.timeouts.body = body;
        self
    }

    /// Replaces the whole-body deadline for pod request bodies
    /// ([`REQUEST_BODY_DEADLINE`] by default). For tests; the binary uses
    /// the default.
    #[must_use]
    pub fn with_body_deadline(mut self, deadline: Duration) -> Self {
        self.timeouts.body_total = deadline;
        self
    }

    /// Replaces the upstream deadline ([`UPSTREAM_TIMEOUT`] by default).
    #[must_use]
    pub fn with_upstream_timeout(mut self, timeout: Duration) -> Self {
        self.timeouts.upstream = timeout;
        self
    }

    /// Replaces the one deadline for a whole directory poll, connect, send,
    /// head and body ([`POLL_WAIT_SECS`] plus 15 seconds by default). For
    /// tests; the binary uses the default.
    #[must_use]
    pub fn with_poll_deadline(mut self, deadline: Duration) -> Self {
        self.timeouts.poll = deadline;
        self
    }

    /// Replaces the deadline for an unsigned profile exchange
    /// ([`PROFILE_DEADLINE`] by default). For tests; the binary uses the
    /// default.
    #[must_use]
    pub fn with_profile_deadline(mut self, deadline: Duration) -> Self {
        self.timeouts.profile = deadline;
        self
    }

    /// Replaces the replay cache capacity ([`DEFAULT_REPLAY_CAPACITY`] by
    /// default).
    #[must_use]
    pub fn with_replay_capacity(mut self, capacity: usize) -> Self {
        self.replay_capacity = capacity;
        self
    }

    /// Replaces the gate-wide budget for buffered pod request bodies
    /// ([`DEFAULT_BODY_BUDGET_BYTES`] by default). A pod request reserves its
    /// `Content-Length` from the budget before its body is read and returns
    /// it when the upstream exchange ends; one that does not fit now is
    /// refused with 503 and `Retry-After: 1`, and one larger than the whole
    /// budget with 413.
    #[must_use]
    pub fn with_body_budget_bytes(mut self, bytes: u64) -> Self {
        self.body_budget_bytes = bytes;
        self
    }

    /// Replaces the longest pause between attempts to reach the controller
    /// ([`RECONNECT_BACKOFF_MAX`] by default).
    #[must_use]
    pub fn with_reconnect_backoff_max(mut self, max: Duration) -> Self {
        self.reconnect_max = max;
        self
    }

    /// Returns the run directory.
    pub fn run_dir(&self) -> &Path {
        &self.run_dir
    }
}

/// Why the gate refused to start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StartError {
    /// The listen address is not loopback and the private-network assertion
    /// was not given.
    #[error("listen address {0} is not a loopback address; pass --bind-private-network only where the port cannot be reached from other machines")]
    NotLoopback(SocketAddr),
    /// The boot identifier could not be drawn from the operating system.
    #[error("drawing the boot identifier failed")]
    Random,
    /// The listener could not be bound.
    #[error("binding the listener failed")]
    Bind(#[source] std::io::Error),
    /// A proxy listener limit was set above the contract's ceiling
    /// ([`MAX_PROXY_CONNECTIONS`] connections, [`DEFAULT_PROXY_BODY_BUDGET_BYTES`]
    /// of bodies), which would take member headroom.
    #[error("the proxy listener's {limit} of {value} is above its ceiling of {ceiling}")]
    ProxyLimit {
        /// Which limit: `"connection limit"` or `"body budget"`.
        limit: &'static str,
        /// The figure given.
        value: u64,
        /// The most the contract allows.
        ceiling: u64,
    },
    /// The proxy listener's host name could not be resolved, or resolved to
    /// no address.
    #[error("the proxy listener's host name {host:?} resolved to no address")]
    ProxyUnresolved {
        /// The host name given.
        host: String,
        /// The resolver's error, or a not-found error for an empty answer.
        #[source]
        source: std::io::Error,
    },
    /// The member listener's host name (`--listen`) could not be resolved,
    /// or resolved to no address.
    #[error("the member listener's host name {host:?} resolved to no address")]
    ListenUnresolved {
        /// The host name given.
        host: String,
        /// The resolver's error, or a not-found error for an empty answer.
        #[source]
        source: std::io::Error,
    },
}

/// A running gate.
#[derive(Debug)]
pub struct GateHandle {
    addrs: Vec<SocketAddr>,
    proxy_addrs: Vec<SocketAddr>,
    boot_id: String,
    shutdown: Vec<oneshot::Sender<()>>,
    proxy_shutdown: Vec<oneshot::Sender<()>>,
    accept: Vec<JoinHandle<()>>,
    proxy_accept: Vec<JoinHandle<()>>,
    poller: JoinHandle<()>,
    body_budget: Arc<BodyBudget>,
    proxy_body_budget: Arc<BodyBudget>,
    /// The connection permits every proxy address shares.
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the unit tests"))]
    proxy_permits: Arc<Semaphore>,
}

impl GateHandle {
    /// Returns the address the member listener is bound to. When a host
    /// name resolved to several addresses, this is the first;
    /// [`local_addrs`](Self::local_addrs) lists them all.
    pub fn local_addr(&self) -> SocketAddr {
        // `start` binds at least one member address or fails.
        self.addrs[0]
    }

    /// Returns every address the member listener is bound to, in
    /// resolution order (never empty). They share [`MAX_CONNECTIONS`].
    pub fn local_addrs(&self) -> &[SocketAddr] {
        &self.addrs
    }

    /// Returns the address the proxy listener is bound to, if enabled. When
    /// a host name resolved to several addresses, this is the first;
    /// [`proxy_addrs`](Self::proxy_addrs) lists them all.
    pub fn proxy_addr(&self) -> Option<SocketAddr> {
        self.proxy_addrs.first().copied()
    }

    /// Returns every address the proxy listener is bound to, in resolution
    /// order (empty when the proxy listener is not enabled). They share one
    /// connection limit and one body budget.
    pub fn proxy_addrs(&self) -> &[SocketAddr] {
        &self.proxy_addrs
    }

    /// Returns this gate's boot identifier: 16 random bytes in hex, new at
    /// every start.
    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }

    /// Returns how many bytes are reserved from the body budget now.
    ///
    /// A pod request reserves its declared `Content-Length` once its head
    /// has passed every decision taken before the body (the quota test
    /// included), immediately before the first body byte is read, and
    /// returns it when the upstream exchange ends or the request is
    /// refused. A non-zero value therefore means some request is reading
    /// or holding a body.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use stratum_gate::GateOptions;
    ///
    /// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let gate = stratum_gate::start(GateOptions::new("pod:3000", "/run/stratum")).await?;
    /// assert_eq!(gate.body_bytes_reserved(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn body_bytes_reserved(&self) -> u64 {
        self.body_budget.used()
    }

    /// Returns how many bytes are reserved from the proxy listener's body
    /// budget now.
    pub fn proxy_body_bytes_reserved(&self) -> u64 {
        self.proxy_body_budget.used()
    }

    /// Stops accepting connections and stops the directory client.
    /// Requests already accepted run to completion on their own tasks, so an
    /// upstream write in flight is not abandoned.
    pub async fn shutdown(mut self) {
        for tx in self.shutdown.drain(..) {
            let _ = tx.send(());
        }
        for tx in self.proxy_shutdown.drain(..) {
            let _ = tx.send(());
        }
        for handle in self.accept.drain(..) {
            let _ = handle.await;
        }
        for handle in self.proxy_accept.drain(..) {
            let _ = handle.await;
        }
        self.poller.abort();
        let _ = (&mut self.poller).await;
    }
}

/// Starts the gate: binds the listener (and optional proxy listener) and
/// starts the directory client.
///
/// # Errors
///
/// [`StartError`] when a listen address is refused, a proxy listener limit
/// is above its ceiling, a listener's host name resolves to nothing, the
/// boot identifier cannot be drawn, or a listener cannot be bound.
pub async fn start(options: GateOptions) -> Result<GateHandle, StartError> {
    if let ProxyListen::Addr(addr) = options.listen {
        if !addr.ip().is_loopback() && options.scope != ListenScope::PrivateNetwork {
            return Err(StartError::NotLoopback(addr));
        }
    }
    check_proxy_limits(&options)?;
    let member_targets = resolve_listen(&options.listen, |host, source| {
        StartError::ListenUnresolved { host, source }
    })
    .await?;
    let proxy_targets = match &options.proxy_listen {
        Some(listen) => {
            resolve_listen(listen, |host, source| StartError::ProxyUnresolved {
                host,
                source,
            })
            .await?
        }
        None => Vec::new(),
    };
    start_resolved(options, member_targets, proxy_targets).await
}

/// [`start`] after the member and proxy listeners' addresses are resolved.
/// `member_targets` is never empty.
async fn start_resolved(
    options: GateOptions,
    member_targets: Vec<SocketAddr>,
    proxy_targets: Vec<SocketAddr>,
) -> Result<GateHandle, StartError> {
    for target in member_targets.iter().chain(&proxy_targets) {
        if !target.ip().is_loopback() && options.scope != ListenScope::PrivateNetwork {
            return Err(StartError::NotLoopback(*target));
        }
    }
    let mut boot = [0u8; 16];
    getrandom::fill(&mut boot).map_err(|_| StartError::Random)?;
    let member_listeners = bind_all(member_targets).await?;
    let proxy_listeners = bind_all(proxy_targets).await?;
    for (_, addr) in member_listeners
        .iter()
        .filter(|(_, a)| !a.ip().is_loopback())
    {
        tracing::warn!(
            %addr,
            "listening on a non-loopback address; the caller has asserted that the network is private and the port is published only on the host's loopback address"
        );
    }
    let started_at = options.clock.now();
    // The first monotonic reading fixes the system clock's origin.
    let _ = options.clock.monotonic();
    let boot_id = hex::encode(boot);
    let proxy_budget_cap = options
        .proxy_body_budget_bytes
        .min(options.body_budget_bytes);
    let shared = Arc::new(Shared {
        clock: options.clock,
        started_at,
        boot_id: boot_id.clone(),
        state: Arc::new(State::new(started_at)),
        replay: ReplayCache::new(options.replay_capacity),
        body_budget: BodyBudget::new(options.body_budget_bytes),
        proxy_body_budget: BodyBudget::new(proxy_budget_cap),
        admission_limiter: AdmissionLimiter::default(),
        pod_limiter: options.pod_rate_limits.map(PodRateLimiter::new),
        tenant_limiter: options.tenant_rate_limits.map(PodRateLimiter::new),
        log: RequestLog::new(options.log),
        upstream: options.upstream,
        tenant_sock: options.run_dir.join(TENANT_SOCKET),
        gate_sock: options.run_dir.join(GATE_SOCKET),
        timeouts: options.timeouts,
        reconnect_max: options.reconnect_max,
        policy: RequestPolicy::new(),
        profile_slots: Arc::new(Semaphore::new(MAX_PROFILE_READS)),
        // The build identifier and the entity tags, computed once.
        web: WebSurface::embedded(),
    });
    let body_budget = Arc::clone(&shared.body_budget);
    let proxy_body_budget = Arc::clone(&shared.proxy_body_budget);
    let poller = tokio::spawn(poller::run(Arc::clone(&shared)));
    let global_permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    // Every member address is served under the gate-wide permits alone, so
    // a host name that resolves to several addresses still gets
    // MAX_CONNECTIONS in all (less what the proxy listener holds).
    let mut addrs = Vec::with_capacity(member_listeners.len());
    let mut shutdown = Vec::with_capacity(member_listeners.len());
    let mut accept = Vec::with_capacity(member_listeners.len());
    for (bound, local) in member_listeners {
        let (tx, rx) = oneshot::channel();
        accept.push(tokio::spawn(accept_loop(
            bound,
            Arc::clone(&shared),
            ListenerKind::Member,
            Arc::clone(&global_permits),
            None,
            rx,
        )));
        tracing::info!(addr = %local, boot = %boot_id, web = %shared.web.build_id(), "stratum-gate listening");
        addrs.push(local);
        shutdown.push(tx);
    }
    // One semaphore for every proxy address, so a host name that resolves
    // to several addresses still gets MAX_PROXY_CONNECTIONS in all.
    let proxy_permits = Arc::new(Semaphore::new(options.proxy_max_connections));
    let mut proxy_addrs = Vec::with_capacity(proxy_listeners.len());
    let mut proxy_shutdown = Vec::with_capacity(proxy_listeners.len());
    let mut proxy_accept = Vec::with_capacity(proxy_listeners.len());
    for (bound, local) in proxy_listeners {
        let (ptx, prx) = oneshot::channel();
        proxy_accept.push(tokio::spawn(accept_loop(
            bound,
            Arc::clone(&shared),
            ListenerKind::Proxy,
            Arc::clone(&global_permits),
            Some(Arc::clone(&proxy_permits)),
            prx,
        )));
        tracing::info!(%local, boot = %boot_id, "stratum-gate proxy listener active");
        proxy_addrs.push(local);
        proxy_shutdown.push(ptx);
    }
    Ok(GateHandle {
        addrs,
        proxy_addrs,
        boot_id,
        shutdown,
        proxy_shutdown,
        accept,
        proxy_accept,
        poller,
        body_budget,
        proxy_body_budget,
        proxy_permits,
    })
}

/// Binds every target in order, returning each listener with the address
/// it is bound to.
async fn bind_all(targets: Vec<SocketAddr>) -> Result<Vec<(TcpListener, SocketAddr)>, StartError> {
    let mut listeners = Vec::with_capacity(targets.len());
    for target in targets {
        let bound = TcpListener::bind(target).await.map_err(StartError::Bind)?;
        let local = bound.local_addr().map_err(StartError::Bind)?;
        listeners.push((bound, local));
    }
    Ok(listeners)
}

/// Refuses proxy listener limits above the contract's ceilings: the
/// listener's figures count inside the gate's global ones, so a higher
/// figure would take the headroom the contract promises members.
fn check_proxy_limits(options: &GateOptions) -> Result<(), StartError> {
    if options.proxy_max_connections > MAX_PROXY_CONNECTIONS {
        return Err(StartError::ProxyLimit {
            limit: "connection limit",
            value: len_u64(options.proxy_max_connections),
            ceiling: len_u64(MAX_PROXY_CONNECTIONS),
        });
    }
    if options.proxy_body_budget_bytes > DEFAULT_PROXY_BODY_BUDGET_BYTES {
        return Err(StartError::ProxyLimit {
            limit: "body budget",
            value: options.proxy_body_budget_bytes,
            ceiling: DEFAULT_PROXY_BODY_BUDGET_BYTES,
        });
    }
    Ok(())
}

/// The addresses to bind a listener on: the address given, or every
/// distinct address the host name resolves to now, in resolution order.
/// `unresolved` names the listener in the refusal when the name resolves to
/// nothing.
async fn resolve_listen(
    listen: &ProxyListen,
    unresolved: fn(String, std::io::Error) -> StartError,
) -> Result<Vec<SocketAddr>, StartError> {
    match listen {
        ProxyListen::Addr(addr) => Ok(vec![*addr]),
        ProxyListen::Host { host, port } => {
            let resolved = tokio::net::lookup_host((host.as_str(), *port))
                .await
                .map_err(|source| unresolved(host.clone(), source))?;
            let mut addrs: Vec<SocketAddr> = Vec::new();
            for addr in resolved {
                if !addrs.contains(&addr) {
                    addrs.push(addr);
                }
            }
            if addrs.is_empty() {
                return Err(unresolved(
                    host.clone(),
                    std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "the name resolved to no address",
                    ),
                ));
            }
            Ok(addrs)
        }
    }
}

/// Serves at most [`MAX_CONNECTIONS`] connections globally (and, for the
/// proxy listener, at most `listener_permits` of them); each runs on its own
/// task holding its permit(s).
///
/// A connection is accepted first and its permits taken afterwards, and the
/// loop accepts no further connection until they are. An idle listener
/// therefore holds no permit: several addresses that share one limit (a
/// proxy host name that resolves to more than one) can together serve the
/// whole of it, and at most one accepted connection per listener waits
/// unread while the limit is reached.
async fn accept_loop(
    listener: TcpListener,
    shared: Arc<Shared>,
    kind: ListenerKind,
    global_permits: Arc<Semaphore>,
    listener_permits: Option<Arc<Semaphore>>,
    mut stop: oneshot::Receiver<()>,
) {
    loop {
        let accepted = tokio::select! {
            _ = &mut stop => return,
            accepted = listener.accept() => accepted,
        };
        let stream = match accepted {
            Ok((stream, _)) => stream,
            Err(err) => {
                if !matches!(
                    err.kind(),
                    std::io::ErrorKind::ConnectionRefused
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::ConnectionReset
                ) {
                    tracing::error!(error = %err, "accept failed");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                continue;
            }
        };
        let local_permit = match &listener_permits {
            Some(sem) => tokio::select! {
                _ = &mut stop => return,
                permit = Arc::clone(sem).acquire_owned() => match permit {
                    Ok(permit) => Some(permit),
                    Err(_) => return,
                },
            },
            None => None,
        };
        let global_permit = tokio::select! {
            _ = &mut stop => return,
            permit = Arc::clone(&global_permits).acquire_owned() => match permit {
                Ok(permit) => permit,
                Err(_) => return,
            },
        };
        let shared = Arc::clone(&shared);
        tokio::spawn(async move {
            handler::serve_connection(shared, stream, kind).await;
            drop(global_permit);
            drop(local_permit);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpStream;

    /// Every address of a proxy listener shares one limit of
    /// [`MAX_PROXY_CONNECTIONS`]: with 16 connections held across two
    /// addresses, a further connection on either is not served until one of
    /// the 16 closes. (A host name that resolves to several addresses binds
    /// them through this same path.)
    #[tokio::test]
    async fn proxy_addresses_share_one_connection_limit() {
        let options = GateOptions::new("127.0.0.1:9", std::env::temp_dir().join("no-run-dir"))
            .with_listen("127.0.0.1:0".parse().expect("addr"))
            .with_log_writer(std::io::sink())
            .with_read_timeouts(Duration::from_secs(30), Duration::from_secs(30));
        let targets = vec![
            "127.0.0.1:0".parse().expect("addr"),
            "127.0.0.2:0".parse().expect("addr"),
        ];
        let gate = start_resolved(options, vec!["127.0.0.1:0".parse().expect("addr")], targets)
            .await
            .expect("starts");
        let addrs = gate.proxy_addrs().to_vec();
        assert_eq!(addrs.len(), 2, "both addresses bound");
        assert_eq!(gate.proxy_addr(), Some(addrs[0]), "first address");

        // An idle listener holds no permit, or two addresses could serve
        // only 15 between them.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            gate.proxy_permits.available_permits(),
            MAX_PROXY_CONNECTIONS,
            "idle addresses reserve nothing"
        );

        let mut held = Vec::new();
        for i in 0..MAX_PROXY_CONNECTIONS {
            held.push(TcpStream::connect(addrs[i % 2]).await.expect("connect"));
        }
        for _ in 0..500 {
            if gate.proxy_permits.available_permits() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            gate.proxy_permits.available_permits(),
            0,
            "16 connections accepted and holding the shared permits"
        );

        let mut extras = Vec::new();
        for addr in &addrs {
            let mut extra = TcpStream::connect(addr).await.expect("backlog");
            extra
                .write_all(b"GET /x HTTP/1.1\r\nHost: h\r\n\r\n")
                .await
                .expect("write");
            let mut byte = [0u8; 1];
            let early =
                tokio::time::timeout(Duration::from_millis(300), extra.read(&mut byte)).await;
            assert!(early.is_err(), "{addr}: a 17th connection is not served");
            extras.push(extra);
        }

        drop(held.drain(..2));
        for mut extra in extras {
            let mut raw = Vec::new();
            tokio::time::timeout(Duration::from_secs(5), extra.read_to_end(&mut raw))
                .await
                .expect("served once a slot frees")
                .expect("read");
            assert!(raw.starts_with(b"HTTP/1.1 "), "answered");
        }
        gate.shutdown().await;
    }
}
