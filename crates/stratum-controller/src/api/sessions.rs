//! Interactive workspace session routes on `tenant.sock` (Step 4b Slice 1):
//!
//! | Route | Does |
//! |---|---|
//! | `POST /api/v1/sessions/attach` | ensures member's slot & workspace worker, mints a single-use attach ticket |
//! | `GET /api/v1/sessions/stream` | upgrades to RFC 6455 WebSocket and bridges to the runner's `stratum-pty` stream |
//!
//! Every route runs on `tenant.sock` (never loopback), verifies NIP-98 against
//! `<canonical_origin><path>`, and requires an `active` member (`suspended` →
//! 403 `suspended`, anyone else → 403). Live streams subscribe to
//! [`AppInner::session_revocations`](crate::server::AppInner) before consuming
//! the ticket, so suspending, removing, or cancelling the owner closes active
//! attachments immediately.
//!
//! The two log lines of a session, `issued workspace attach ticket` and
//! `workspace session stream closed`, name the member, slot and session, and as
//! `event` the ID of the signed attach that minted the ticket, so that an
//! operator can match them to the event the member's client signed. They hold
//! nothing else of it. An event ID is a digest of the whole event, so whoever
//! holds the log can check a guess at what was signed; an attach says no more
//! than which session was opened, at what size and when.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{self, HeaderName};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use stratum_node_core::{
    clamp_term_size, is_valid_session_name, parse_browser_ws_ticket, ws, AttachControl,
    AttachRequest, AttachTicketResponse, DidNostr, ErrorCode, EventId, MemberState, RequestPolicy,
    UnixTime, ASK_THE_OPERATOR, ATTACH_TICKET_HEADER, ATTACH_WS_SUBPROTOCOL,
    BROWSER_SESSION_ORIGIN_HEADER, MAX_WS_PAYLOAD_BYTES,
};
use stratum_store::{SlotError, SlotState};
use stratum_work_wire::runner::{
    attach_headers, pty_frame, ClientError, WindowControl, WorkspaceEnsureRequest,
    RUNNER_PTY_UPGRADE,
};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::UnixStream;
use tokio::sync::{broadcast, watch};

use super::context::RequestCtx;
use super::error::{json, ApiError};
use super::{blocking, parse_body};
use crate::fsutil;
use crate::runner_client::RunnerHandle;
use crate::server::App;
use crate::work::slots::{self, Finished, MissingSlotDir};

/// Lifetime of a single-use attach ticket: 30 seconds.
const TICKET_TTL_SECS: u64 = 30;
/// Maximum outstanding attach tickets held in memory at once.
const MAX_TICKETS: usize = 256;
/// Maximum live attach tickets per member. A further attach evicts that
/// member's oldest ticket, so one member cannot fill the table.
const MAX_TICKETS_PER_OWNER: usize = 4;
/// How long a used NIP-98 event ID is remembered: twice the signing window.
const REPLAY_RETENTION_SECS: u64 = 120;
/// Maximum event IDs remembered at once; above it, new requests get 429.
/// It exceeds what the gate's node-wide tenant allowance can admit over
/// [`REPLAY_RETENTION_SECS`] (7,320), so the gate's own limits can never
/// fill the set and lock every member out.
const MAX_REPLAY_IDS: usize = 8192;
/// Timeout for connecting to `runner.sock` and reading its `101` upgrade head.
const RUNNER_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum size of the runner's HTTP/1.1 `101` response head.
const MAX_RUNNER_HEAD: usize = 8 * 1024;
/// Timeout waiting for hyper to complete the HTTP/1.1 client upgrade.
const UPGRADE_TIMEOUT: Duration = Duration::from_secs(10);
/// Upper bound on buffered undecoded WebSocket bytes per live stream.
const MAX_WS_BUF: usize = MAX_WS_PAYLOAD_BYTES * 2;
/// Upper bound on buffered runner PTY bytes per live stream.
const MAX_RUNNER_BUF: usize = pty_frame::MAX_LEN * 2;
/// Size of one socket read chunk during PTY bridging.
const READ_BUF_LEN: usize = 8 * 1024;
/// Longest a write to the client may take. A client that does not read for
/// this long is disconnected; tmux keeps the session.
const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest a write of input or a resize to the runner may take. A runner
/// whose PTY stops taking input ends the stream after this; tmux keeps the
/// session.
const RUNNER_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest the closing EOF to the runner may take. It is a courtesy: the
/// runner also sees the socket drop, so a runner that will not read it does
/// not hold the stream's end.
const RUNNER_EOF_TIMEOUT: Duration = Duration::from_secs(2);

type Ctx = Extension<Arc<RequestCtx>>;

/// One issued, single-use interactive workspace attach ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttachTicket {
    owner: DidNostr,
    /// The ID of the signed attach event that minted the ticket, for the log:
    /// a browser's stream upgrade carries no signature of its own.
    event: EventId,
    generation: u64,
    suspension: u64,
    slot: String,
    session: String,
    cols: u16,
    rows: u16,
    expires_at: UnixTime,
    /// When the ticket was minted by a browser origin (attested by
    /// `stratum-gate` via [`BROWSER_SESSION_ORIGIN_HEADER`]), the exact origin
    /// permitted to redeem it via the browser WebSocket subprotocol form.
    /// CLI-minted tickets carry `None` and cannot be redeemed without NIP-98.
    browser_origin: Option<String>,
    /// Position in issue order, set by [`TicketStore::insert`]; the clock
    /// does not order tickets issued in the same second.
    serial: u64,
}

/// Outcome of attempting to consume an attach ticket.
#[derive(Debug)]
enum TakeTicket {
    /// Ticket matched `signer`, was unexpired, and has been atomically consumed.
    Valid(AttachTicket),
    /// Ticket exists and is unexpired, but belongs to another member (left untouched).
    WrongOwner,
    /// Ticket is missing, already consumed, or expired.
    MissingOrExpired,
}

/// Bounded in-memory set of NIP-98 event IDs already used on the session
/// routes. The attach ticket travels in a header the signature does not
/// cover, so without this a captured attach and stream pair could be
/// replayed within the signing window.
///
/// The set is memory only, so it starts empty after a restart. A durable
/// ceiling stands in for the forgotten IDs. The controller keeps, in a small
/// file in its state directory, a number `C` that is at least the signed
/// `created_at` of every session request it has accepted, written before the
/// request is answered. After a restart it refuses every session request whose
/// `created_at` is not later than the stored `C`, so nothing the lost set could
/// have held is accepted again, and it does not matter what the host clock
/// reads at the restart (a clock stepped back cannot reopen the window). A
/// request newer than `C` is accepted at once.
///
/// `C` is rounded up to [`CEILING_STEP_SECS`] and written only when a request
/// exceeds it, so a busy node writes at most once per step of signed time. A
/// request dated up to the verifier's skew in the future raises `C` with it,
/// so after a restart members can wait that long (plus the step). With no
/// usable file (first start, or a file that is missing, unreadable or
/// malformed) the fence is the start time plus the verifier's skew for that
/// one start, which is exact while the clock does not step back, and the file
/// is written afresh.
#[derive(Debug, Default)]
pub(crate) struct ReplaySet {
    inner: Mutex<HashMap<EventId, UnixTime>>,
    /// Requests signed at or before this second are refused (0: no fence).
    /// Fixed for the life of the process.
    fence_secs: u64,
    ceiling: Ceiling,
}

/// The durable ceiling: a number in `<state dir>/session-ceiling` that never
/// falls and is at least the `created_at` of every accepted request.
#[derive(Debug, Default)]
struct Ceiling {
    /// Where the number is kept; `None` keeps it in memory only (tests).
    dir: Option<PathBuf>,
    /// The value last written (or, with no directory, held). Held across the
    /// write so two accepts cannot store a lower value after a higher one.
    stored: Mutex<u64>,
}

/// Name of the ceiling file in the state directory.
pub(crate) const CEILING_FILE_NAME: &str = "session-ceiling";
/// The ceiling is stored rounded up to a multiple of this many seconds.
const CEILING_STEP_SECS: u64 = 10;
/// How far ahead of the clock a stored ceiling may be before the start warns
/// of it and a refusal says so. A ceiling is at most the verifier's clock
/// skew (60 seconds) plus the rounding step (10) ahead of the clock it was
/// written by, and the documented wait after a restart is about a minute and
/// a half, so up to 90 seconds ahead is ordinary. 180 seconds is twice that
/// and is also as long as `stratum attach` waits for a restart's fence to
/// clear: past it, a member's client gives up, and the number cannot be the
/// ordinary result of a clock within its tolerance.
///
/// It equals `NODE_START_BUDGET` in `stratum-node-cli`'s `gate` module (the
/// crates cannot share the constant), which is how that client tells this
/// ceiling from a restart's fence: its `Retry-After` is above the client's
/// budget, so it is not waited for. Change one and change the other.
const CEILING_FAR_AHEAD_SECS: u64 = 180;

/// Why the ceiling file could not be used.
enum Unusable {
    /// There is no file (a first start).
    Missing,
    /// There is one, and it is not acceptable.
    Bad(String),
}

impl Ceiling {
    /// Reads the file strictly: a regular file owned by the controller with
    /// mode `0600`, holding decimal digits and one newline, a value above 0.
    fn read(dir: &Path) -> Result<u64, Unusable> {
        let rules = fsutil::ReadRules {
            owner_only: true,
            max_len: 32,
        };
        let bytes = match fsutil::read_regular(&dir.join(CEILING_FILE_NAME), rules) {
            Ok(bytes) => bytes,
            Err(fsutil::ReadFileError::Missing) => return Err(Unusable::Missing),
            Err(err) => return Err(Unusable::Bad(err.to_string())),
        };
        let bad = |reason: &str| Err(Unusable::Bad(reason.to_owned()));
        let Some(digits) = bytes.strip_suffix(b"\n") else {
            return bad("the file does not end with a newline");
        };
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
            return bad("not decimal digits followed by one newline");
        }
        match std::str::from_utf8(digits)
            .ok()
            .and_then(|digits| digits.parse::<u64>().ok())
        {
            None => bad("the number is too large"),
            Some(0) => bad("the number is zero"),
            Some(value) => Ok(value),
        }
    }

    /// Makes the stored ceiling at least `created_at`, durably, and returns
    /// only once it is. Nothing changes on failure.
    fn raise(&self, created_at: u64) -> std::io::Result<()> {
        let mut stored = self.stored.lock().unwrap_or_else(PoisonError::into_inner);
        if created_at <= *stored {
            return Ok(());
        }
        let target = created_at
            .div_ceil(CEILING_STEP_SECS)
            .saturating_mul(CEILING_STEP_SECS);
        if let Some(dir) = &self.dir {
            fsutil::write_atomic(dir, CEILING_FILE_NAME, format!("{target}\n").as_bytes())?;
        }
        *stored = target;
        Ok(())
    }
}

/// Outcome of presenting an event ID to the [`ReplaySet`].
#[derive(Debug, PartialEq, Eq)]
enum Admit {
    /// First sight; the ID is now remembered.
    Fresh,
    /// The ID was used before.
    Replayed,
    /// The set is full of unexpired IDs; the request is not admitted.
    Full,
}

impl ReplaySet {
    /// A set for a controller that started at `start`, with its ceiling in
    /// `state_dir`. The fence is the stored ceiling; without a usable file it
    /// is `start` plus the verifier's clock skew, and the file is written.
    pub(crate) fn open(state_dir: &Path, start: UnixTime) -> Self {
        let (fence_secs, stored) = match Ceiling::read(state_dir) {
            Ok(found) => {
                let ahead = found.saturating_sub(start.as_secs());
                if ahead > CEILING_FAR_AHEAD_SECS {
                    tracing::warn!(
                        file = %state_dir.join(CEILING_FILE_NAME).display(),
                        ahead_secs = ahead,
                        "the session ceiling is far ahead of the clock, so session requests are refused until the clock reaches it (normally at most about 90 seconds ahead); a host clock that ran ahead and was corrected leaves it so; to clear it, stop the controller, delete the file, and start the controller again"
                    );
                }
                (found, found)
            }
            Err(unusable) => {
                if let Unusable::Bad(reason) = unusable {
                    tracing::warn!(
                        reason = %reason,
                        "the session ceiling file is unusable; fencing on the start time instead"
                    );
                }
                let fence = start
                    .as_secs()
                    .saturating_add(RequestPolicy::DEFAULT_MAX_CLOCK_SKEW.as_secs());
                (fence, 0)
            }
        };
        let set = Self {
            inner: Mutex::default(),
            fence_secs,
            ceiling: Ceiling {
                dir: Some(state_dir.to_path_buf()),
                stored: Mutex::new(stored),
            },
        };
        if stored == 0 {
            if let Err(err) = set.ceiling.raise(fence_secs) {
                tracing::error!(error = %err, "the session ceiling file could not be written; session requests are refused until it can be");
            }
        }
        set
    }

    /// Records, durably, that a request signed at `created_at` is accepted.
    /// Call it after [`require_fresh`](Self::require_fresh) and before
    /// anything is answered; an error means the request must be refused.
    pub(crate) fn make_durable(&self, created_at: UnixTime) -> Result<(), ApiError> {
        self.ceiling.raise(created_at.as_secs()).map_err(|err| {
            tracing::error!(error = %err, "the session ceiling file could not be written");
            ApiError::internal(&err)
        })
    }

    /// Checks and records `id` in one step, after pruning IDs older than
    /// [`REPLAY_RETENTION_SECS`].
    fn admit(&self, id: EventId, now: UnixTime) -> Admit {
        let mut map = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let horizon = now.as_secs().saturating_sub(REPLAY_RETENTION_SECS);
        map.retain(|_, seen| seen.as_secs() >= horizon);
        if map.contains_key(&id) {
            return Admit::Replayed;
        }
        if map.len() >= MAX_REPLAY_IDS {
            return Admit::Full;
        }
        map.insert(id, now);
        Admit::Fresh
    }

    /// Admits `id` or returns the refusal for the route: 401 for a replay,
    /// 429 `rate_limited` when the set is full.
    ///
    /// A request signed at or before the restart fence is refused with 503
    /// `busy` and a `Retry-After`, before it takes a slot in the set: the client
    /// signs afresh and succeeds once its timestamp clears the fence. The
    /// wait is how far the request's own timestamp is from clearing it, so a
    /// client whose clock runs slow is told to wait longer, not left to guess.
    fn require_fresh(
        &self,
        id: EventId,
        created_at: UnixTime,
        now: UnixTime,
    ) -> Result<(), ApiError> {
        if created_at.as_secs() <= self.fence_secs {
            let message = if self.fence_secs > now.as_secs().saturating_add(CEILING_FAR_AHEAD_SECS)
            {
                "the node's session ceiling is ahead of the clock, so session requests are \
                 refused until the clock reaches it; the operator can clear it by stopping the \
                 controller, deleting its session-ceiling file and starting it"
            } else {
                "the node has only just started; sign the request again in a moment"
            };
            return Err(ApiError::coded(ErrorCode::BUSY, message).with_retry_after(
                self.fence_secs
                    .saturating_add(1)
                    .saturating_sub(created_at.as_secs()),
            ));
        }
        match self.admit(id, now) {
            Admit::Fresh => Ok(()),
            Admit::Replayed => Err(ApiError::unauthorized(
                "this signed request has already been used",
            )),
            Admit::Full => Err(ApiError::coded(
                ErrorCode::RATE_LIMITED,
                "too many session requests; try again shortly",
            )),
        }
    }
}

/// In-memory store of single-use attach tickets.
#[derive(Debug, Default)]
pub(crate) struct TicketStore {
    inner: Mutex<Tickets>,
}

/// The tickets and the next issue serial, under one lock.
#[derive(Debug, Default)]
struct Tickets {
    map: HashMap<String, AttachTicket>,
    next_serial: u64,
}

impl TicketStore {
    /// Inserts a newly minted ticket after sweeping expired entries. At
    /// [`MAX_TICKETS_PER_OWNER`] the owner's oldest ticket is evicted.
    /// Returns `false` if the store is full of other members' tickets.
    fn insert(&self, token: String, mut ticket: AttachTicket, now: UnixTime) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let tickets = &mut *guard;
        tickets.map.retain(|_, entry| entry.expires_at > now);
        let owned: Vec<(&String, u64)> = tickets
            .map
            .iter()
            .filter(|(_, entry)| entry.owner == ticket.owner)
            .map(|(key, entry)| (key, entry.serial))
            .collect();
        if owned.len() >= MAX_TICKETS_PER_OWNER {
            if let Some(oldest) = owned
                .iter()
                .min_by_key(|(_, serial)| *serial)
                .map(|(key, _)| (*key).clone())
            {
                tickets.map.remove(&oldest);
            }
        }
        if tickets.map.len() >= MAX_TICKETS {
            return false;
        }
        ticket.serial = tickets.next_serial;
        tickets.next_serial = tickets.next_serial.wrapping_add(1);
        tickets.map.insert(token, ticket);
        true
    }

    /// Atomically validates and consumes `token` for `signer`.
    /// A ticket belonging to another owner is NOT removed.
    fn take(&self, token: &str, signer: DidNostr, now: UnixTime) -> TakeTicket {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let map = &mut guard.map;
        map.retain(|_, entry| entry.expires_at > now);
        match map.get(token) {
            None => TakeTicket::MissingOrExpired,
            Some(entry) if entry.owner != signer => TakeTicket::WrongOwner,
            Some(_) => map
                .remove(token)
                .map_or(TakeTicket::MissingOrExpired, TakeTicket::Valid),
        }
    }

    /// Atomically validates and consumes `token` for a browser WebSocket
    /// upgrade whose gate-verified origin equals `origin`.
    /// A CLI-minted ticket (`browser_origin == None`) or a ticket minted for a
    /// different origin is left untouched and refused as [`TakeTicket::WrongOwner`].
    fn take_browser(&self, token: &str, origin: &str, now: UnixTime) -> TakeTicket {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let map = &mut guard.map;
        map.retain(|_, entry| entry.expires_at > now);
        match map.get(token) {
            None => TakeTicket::MissingOrExpired,
            Some(entry) if entry.browser_origin.as_deref() != Some(origin) => {
                TakeTicket::WrongOwner
            }
            Some(_) => map
                .remove(token)
                .map_or(TakeTicket::MissingOrExpired, TakeTicket::Valid),
        }
    }

    /// Invalidates all pending attach tickets belonging to `owner`.
    pub(crate) fn revoke_owner(&self, owner: DidNostr) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.map.retain(|_, entry| entry.owner != owner);
    }
}

/// The interactive session routes merged into `tenant::router`.
pub(crate) fn router() -> Router<App> {
    Router::new()
        .route("/api/v1/sessions/attach", post(attach_route))
        .route("/api/v1/sessions/stream", get(stream_route))
}

async fn attach_route(State(app): State<App>, Extension(ctx): Ctx, headers: HeaderMap) -> Response {
    let origin_header = HeaderName::from_static(BROWSER_SESSION_ORIGIN_HEADER);
    let browser_origin = match single_header_str(&headers, &origin_header) {
        Ok(val) => val.filter(|s| !s.is_empty()),
        Err(err) => return err.into_response(),
    };
    blocking(app, move |app, now| attach(app, &ctx, now, browser_origin)).await
}

fn workspace_unavailable(message: impl Into<std::borrow::Cow<'static, str>>) -> ApiError {
    ApiError::coded(ErrorCode::WORKSPACE_UNAVAILABLE, message)
}

fn runner_unavailable(message: &'static str) -> ApiError {
    ApiError::coded(ErrorCode::RUNNER_UNAVAILABLE, message)
}

fn active_member_meta(
    store: &stratum_store::Store,
    signer: DidNostr,
) -> Result<(u64, u64), ApiError> {
    match store.member(signer).map_err(|e| ApiError::internal(&e))? {
        Some(member) if member.state() == MemberState::Active => {
            Ok((member.generation(), member.suspension()))
        }
        Some(member) if member.state() == MemberState::Suspended => Err(ApiError::suspended()),
        _ => Err(ApiError::forbidden("signer is not an active member")),
    }
}

/// Ensures `(owner, generation)` has an `assigned` workspace slot, reserving
/// and checking one on demand if the active member has none yet.
///
/// Called on a blocking thread with NO locks held.
fn ensure_assigned_slot(
    app: &App,
    runner: &RunnerHandle,
    owner: DidNostr,
    generation: u64,
    now: UnixTime,
) -> Result<String, ApiError> {
    // Ensure the controller has read the runner's slot inventory at least once.
    if !app.slots().is_known() {
        let _slot = app.slot_lock().blocking_lock();
        if !app.slots().is_known() {
            let info = runner.blocking().info().map_err(|_| {
                runner_unavailable("the runner's workspace slots could not be read")
            })?;
            app.slots().update(&info);
            let mut core = app.core();
            for seen in &info.slots {
                if !stratum_work_wire::runner::is_slot_name(&seen.slot) {
                    continue;
                }
                let any_marker = seen.marker.is_some()
                    || seen.wiping
                    || matches!(
                        seen.problem,
                        Some(
                            stratum_work_wire::runner::SlotProblem::MarkerUnreadable
                                | stratum_work_wire::runner::SlotProblem::MarkerOtherNode
                        )
                    );
                let marker = seen.marker.map(|m| stratum_store::MarkerIdentity {
                    owner: m.owner,
                    generation: m.generation,
                });
                crate::server::note_store_error(
                    "record_slot_seen",
                    core.store.record_slot_seen(
                        &stratum_store::SlotSeen {
                            slot: &seen.slot,
                            marker,
                            any_marker,
                            total_bytes: seen.total_bytes,
                            usable_bytes: seen.usable_bytes,
                        },
                        now,
                    ),
                );
            }
        }
    }

    // Reserve a free slot for this active member if they do not hold one yet.
    {
        let _owner = app.owners().blocking_lock(owner);
        let _slot = app.slot_lock().blocking_lock();
        let mut core = app.core();
        match core
            .store
            .workspace_slot_of(owner, generation)
            .map_err(|e| ApiError::internal(&e))?
        {
            Some(row) if matches!(row.state(), SlotState::Assigned | SlotState::Reserved) => {}
            Some(_) => {
                return Err(workspace_unavailable(
                    "the member's workspace slot is unavailable",
                ));
            }
            None => {
                if slots::named_elsewhere(&core.store, app.slots(), owner, generation) {
                    return Err(workspace_unavailable(
                        "another slot names this member and must be cleared first",
                    ));
                }
                let min = core.runtime.running.config().workspace_bytes_per_tenant();
                let candidates = app.slots().candidates(min);
                let names: Vec<&str> = candidates.iter().map(String::as_str).collect();
                match core
                    .store
                    .reserve_workspace_slot(owner, generation, &names, now)
                {
                    Ok(Some(_)) => {}
                    Ok(None) | Err(SlotError::InvalidTransition { .. }) => {
                        return Err(workspace_unavailable("no free workspace slot is available"));
                    }
                    Err(SlotError::OwnerMismatch) => {
                        return Err(ApiError::forbidden("signer is not an active member"));
                    }
                    Err(err) => return Err(ApiError::internal(&err)),
                }
            }
        }
    }

    // Finish the reservation (or verify an already-assigned slot against runner view).
    match slots::finish_reservation(app, runner, owner, generation) {
        Finished::Assigned(row) => Ok(row.slot().to_owned()),
        Finished::Pending(Some(missing)) => Err(workspace_unavailable(missing.message())),
        Finished::Pending(None) => Err(runner_unavailable(
            "the workspace slot is not prepared yet; try again",
        )),
        Finished::NoSlot => Err(workspace_unavailable(
            "no usable workspace slot is available",
        )),
    }
}

#[derive(serde::Serialize)]
struct SessionReply {
    #[serde(flatten)]
    ticket: AttachTicketResponse,
    #[serde(skip_serializing_if = "Option::is_none")]
    voice: Option<bool>,
}

/// `POST /api/v1/sessions/attach`: authenticates an active member, ensures
/// their workspace slot and `workspace/1` worker container are ready, and
/// returns a single-use attach ticket.
fn attach(
    app: &App,
    ctx: &RequestCtx,
    now: UnixTime,
    browser_origin: Option<String>,
) -> Result<Response, ApiError> {
    let verified = ctx.authenticate(now)?;
    app.attach_replays
        .require_fresh(verified.event_id(), verified.created_at(), now)?;
    app.attach_replays.make_durable(verified.created_at())?;
    let signer = verified.signer();
    let (generation, _) = {
        let core = app.core();
        active_member_meta(&core.store, signer)?
    };
    let request: AttachRequest = parse_body(ctx)?;
    if !is_valid_session_name(&request.session) {
        return Err(ApiError::bad_request(
            "session name must be 1..=32 characters: lowercase letters, digits, '-' or '_', starting with a lowercase letter or digit",
        ));
    }
    let (cols, rows) = clamp_term_size(request.cols, request.rows);
    let Some(runner) = app.runner() else {
        return Err(runner_unavailable("this node does not run workspace work"));
    };

    let slot = ensure_assigned_slot(app, runner, signer, generation, now)?;

    // Serialize workspace ensure with enforcement `stop_owner` for this owner.
    let _owner = app.owners().blocking_lock(signer);
    let (gen_before, susp_before) = {
        let core = app.core();
        active_member_meta(&core.store, signer)?
    };
    if gen_before != generation {
        return Err(ApiError::forbidden("membership changed; try again"));
    }

    let ensure_req = WorkspaceEnsureRequest {
        owner: signer,
        generation,
        slot: slot.clone(),
    };
    let ensured = runner
        .blocking()
        .ensure_workspace(&ensure_req)
        .map_err(|err| map_ensure_error(&err))?;

    // Confirm the member was not suspended while the container started.
    let (gen_after, susp_after) = {
        let core = app.core();
        active_member_meta(&core.store, signer)?
    };
    if gen_after != generation || susp_after != susp_before {
        return Err(ApiError::suspended());
    }

    let token = crate::fsutil::random_hex(32).map_err(|e| ApiError::internal(&e))?;
    let expires_at = UnixTime::from_secs(now.as_secs().saturating_add(TICKET_TTL_SECS));
    let ticket = AttachTicket {
        owner: signer,
        event: verified.event_id(),
        generation,
        suspension: susp_after,
        slot: slot.clone(),
        session: request.session.clone(),
        cols,
        rows,
        expires_at,
        browser_origin,
        serial: 0,
    };
    if !app.attach_tickets.insert(token.clone(), ticket, now) {
        return Err(ApiError::coded(
            ErrorCode::RATE_LIMITED,
            "too many pending attach tickets; try again",
        ));
    }
    tracing::info!(member = %signer, slot = %slot, session = %request.session, event = %verified.event_id(), "issued workspace attach ticket");
    let voice = super::installations::voice_available(app, signer, generation, app.clock.now())
        .unwrap_or(false)
        .then_some(true);
    Ok(json(
        StatusCode::OK,
        &SessionReply {
            ticket: AttachTicketResponse {
                ticket: token,
                slot,
                session: request.session,
                expires_at,
                reused: Some(ensured.reused),
            },
            voice,
        },
    ))
}

fn map_ensure_error(err: &ClientError) -> ApiError {
    // The daemon did not apply the worker's resource limits (it has no
    // cgroup delegation, say): retrying cannot help, the operator must act.
    if err.code() == Some("workspace_unavailable") && err.field() == Some("limits") {
        return workspace_unavailable(format!(
            "the node's container daemon did not apply the workspace's resource limits; \
             {ASK_THE_OPERATOR}"
        ));
    }
    if err.code() == Some("mount_source_missing") {
        if let Some(missing) = MissingSlotDir::from_field(err.field()) {
            return workspace_unavailable(missing.message());
        }
    }
    match err.code() {
        Some("mount_source_missing") => workspace_unavailable(format!(
            "{}; {ASK_THE_OPERATOR}",
            match err.field() {
                Some("workspace_gateway_dir") => {
                    "the node's model gateway has no socket directory for you"
                }
                Some("workspace_memory_dir") => {
                    "the node's shared memory has no directory for you \
                     (the operator makes it with `stratum-host.sh member-dirs`)"
                }
                _ => "a host directory this workspace needs does not exist",
            }
        )),
        Some("workspace_mismatch" | "workspace_in_use" | "conflict") => {
            workspace_unavailable("the workspace is not available")
        }
        _ => runner_unavailable("the runner could not start the workspace worker"),
    }
}

/// `GET /api/v1/sessions/stream`: validates NIP-98, consumes the single-use
/// attach ticket, connects to `runner.sock` (`Upgrade: stratum-pty`), and
/// upgrades the client connection to RFC 6455 WebSocket.
async fn stream_route(
    State(app): State<App>,
    Extension(ctx): Ctx,
    mut request: Request,
) -> Response {
    match stream_handshake(&app, &ctx, &mut request).await {
        Ok(response) => response,
        Err(err) => err.into_response(),
    }
}

fn single_header_str(
    headers: &axum::http::HeaderMap,
    name: &HeaderName,
) -> Result<Option<String>, ApiError> {
    let mut values = headers.get_all(name).iter();
    let first = values.next();
    if values.next().is_some() {
        return Err(ApiError::bad_request("a header appears more than once"));
    }
    first
        .map(|value| {
            value
                .to_str()
                .map(str::to_owned)
                .map_err(|_| ApiError::bad_request("header is not valid text"))
        })
        .transpose()
}

async fn authenticate_stream_ticket(
    app: &App,
    ctx: &RequestCtx,
    headers: &HeaderMap,
    now: UnixTime,
) -> Result<(DidNostr, AttachTicket, Option<&'static str>), ApiError> {
    let origin_header = HeaderName::from_static(BROWSER_SESSION_ORIGIN_HEADER);
    let browser_origin = single_header_str(headers, &origin_header)?.filter(|s| !s.is_empty());
    if ctx.authorization.is_none() {
        if let Some(origin) = browser_origin.as_deref() {
            {
                let core = app.core();
                let canonical = core.runtime.running.config().canonical_origin();
                let allowed = canonical == Some(origin)
                    || core
                        .runtime
                        .session_browser_origins()
                        .iter()
                        .any(|listed| listed == origin);
                if !allowed {
                    return Err(ApiError::forbidden(
                        "origin is not authorised for browser workspace sessions",
                    ));
                }
            }
            let ws_proto = single_header_str(headers, &header::SEC_WEBSOCKET_PROTOCOL)?
                .ok_or_else(|| ApiError::unauthorized("attach ticket is required"))?;
            let ticket_token = parse_browser_ws_ticket(&ws_proto).ok_or_else(|| {
                ApiError::unauthorized("valid browser attach subprotocol is required")
            })?;
            let ticket = match app.attach_tickets.take_browser(ticket_token, origin, now) {
                TakeTicket::Valid(ticket) => ticket,
                TakeTicket::WrongOwner => {
                    return Err(ApiError::forbidden(
                        "attach ticket belongs to another origin or caller",
                    ));
                }
                TakeTicket::MissingOrExpired => {
                    return Err(ApiError::unauthorized(
                        "attach ticket is missing, expired, or already used",
                    ));
                }
            };
            return Ok((ticket.owner, ticket, Some(ATTACH_WS_SUBPROTOCOL)));
        }
    }

    let verified = ctx.authenticate(now)?;
    app.attach_replays
        .require_fresh(verified.event_id(), verified.created_at(), now)?;
    let created_at = verified.created_at();
    let durable = app.clone();
    tokio::task::spawn_blocking(move || durable.attach_replays.make_durable(created_at))
        .await
        .map_err(|err| ApiError::internal(&err))??;
    let signer = verified.signer();

    let ticket_header = HeaderName::from_static(ATTACH_TICKET_HEADER);
    let ticket_token = single_header_str(headers, &ticket_header)?
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ApiError::unauthorized("attach ticket is required"))?;

    let ticket = match app.attach_tickets.take(&ticket_token, signer, now) {
        TakeTicket::Valid(ticket) => ticket,
        TakeTicket::WrongOwner => {
            return Err(ApiError::forbidden(
                "attach ticket belongs to another member",
            ));
        }
        TakeTicket::MissingOrExpired => {
            return Err(ApiError::unauthorized(
                "attach ticket is missing, expired, or already used",
            ));
        }
    };
    Ok((signer, ticket, None))
}

async fn stream_handshake(
    app: &App,
    ctx: &RequestCtx,
    request: &mut Request,
) -> Result<Response, ApiError> {
    let now = app.clock.now();

    let upgrade = single_header_str(request.headers(), &header::UPGRADE)?.unwrap_or_default();
    if !upgrade.trim().eq_ignore_ascii_case("websocket") {
        return Err(ApiError::bad_request("Upgrade: websocket is required"));
    }
    let ws_key = single_header_str(request.headers(), &header::SEC_WEBSOCKET_KEY)?
        .filter(|key| ws::is_valid_client_key(key))
        .ok_or_else(|| ApiError::bad_request("valid Sec-WebSocket-Key is required"))?;

    // Subscribe BEFORE validating/consuming the ticket so a concurrent
    // suspension cannot slip between the state check and the bridge loop.
    let revocations = app.session_revocations.subscribe();
    let shutdown = app.shutdown.subscribe();

    let (signer, ticket, negotiated_subprotocol) =
        authenticate_stream_ticket(app, ctx, request.headers(), now).await?;

    // Re-check member and slot state after subscribing to revocations.
    {
        let core = app.core();
        let (generation, suspension) = active_member_meta(&core.store, signer)?;
        if generation != ticket.generation || suspension != ticket.suspension {
            return Err(ApiError::suspended());
        }
        let assigned = core
            .store
            .workspace_slot(&ticket.slot)
            .map_err(|e| ApiError::internal(&e))?
            .is_some_and(|row| {
                row.state() == SlotState::Assigned
                    && row.owner() == Some(ticket.owner)
                    && row.generation() == Some(ticket.generation)
            });
        if !assigned {
            return Err(workspace_unavailable(
                "the workspace slot is no longer assigned to this member",
            ));
        }
    }

    let Some(runner) = app.runner() else {
        return Err(runner_unavailable("this node does not run workspace work"));
    };
    let (runner_stream, runner_buf, windows) = connect_runner_pty(runner.socket(), &ticket).await?;

    let on_upgrade = hyper::upgrade::on(request);
    let owner = ticket.owner;
    let slot = ticket.slot;
    let session = ticket.session;
    let event = ticket.event;
    tokio::spawn(async move {
        let reason = bridge_session(
            on_upgrade,
            runner_stream,
            runner_buf,
            Ends {
                windows,
                owner,
                revocations,
                shutdown,
            },
        )
        .await;
        log_stream_closed(&owner, &slot, &session, event, reason);
    });

    let accept = ws::accept_key(&ws_key);
    let accept_value = HeaderValue::from_str(&accept).map_err(|e| ApiError::internal(&e))?;
    let mut builder = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_ACCEPT, accept_value);
    if let Some(proto) = negotiated_subprotocol {
        builder = builder.header(header::SEC_WEBSOCKET_PROTOCOL, proto);
    }
    builder
        .body(Body::empty())
        .map_err(|e| ApiError::internal(&e))
}

/// Opens `runner.sock` and performs the HTTP/1.1 `Upgrade: stratum-pty`
/// handshake, returning the upgraded stream and any bytes already read past
/// the response header terminator.
async fn connect_runner_pty(
    socket: &std::path::Path,
    ticket: &AttachTicket,
) -> Result<(UnixStream, Vec<u8>, bool), ApiError> {
    let mut stream = tokio::time::timeout(RUNNER_CONNECT_TIMEOUT, UnixStream::connect(socket))
        .await
        .map_err(|_| runner_unavailable("runner connection timed out"))?
        .map_err(|_| runner_unavailable("runner socket is unreachable"))?;

    let req = format!(
        "GET /v1/workspaces/attach HTTP/1.1\r\n\
         Host: localhost\r\n\
         Connection: Upgrade\r\n\
         Upgrade: {RUNNER_PTY_UPGRADE}\r\n\
         {}: {}\r\n\
         {}: {}\r\n\
         {}: {}\r\n\
         {}: {}\r\n\
         {}: {}\r\n\
         {}: {}\r\n\r\n",
        attach_headers::OWNER,
        ticket.owner.to_hex(),
        attach_headers::GENERATION,
        ticket.generation,
        attach_headers::SLOT,
        ticket.slot,
        attach_headers::SESSION,
        ticket.session,
        attach_headers::COLS,
        ticket.cols,
        attach_headers::ROWS,
        ticket.rows,
    );
    tokio::time::timeout(RUNNER_CONNECT_TIMEOUT, stream.write_all(req.as_bytes()))
        .await
        .map_err(|_| runner_unavailable("runner upgrade write timed out"))?
        .map_err(|_| runner_unavailable("runner upgrade write failed"))?;

    let mut buf = Vec::with_capacity(512);
    let mut tmp = [0u8; 1024];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() >= MAX_RUNNER_HEAD {
            return Err(runner_unavailable("runner upgrade response too large"));
        }
        let n = tokio::time::timeout(RUNNER_CONNECT_TIMEOUT, stream.read(&mut tmp))
            .await
            .map_err(|_| runner_unavailable("runner upgrade read timed out"))?
            .map_err(|_| runner_unavailable("runner upgrade read failed"))?;
        if n == 0 {
            return Err(runner_unavailable("runner closed before upgrade"));
        }
        buf.extend_from_slice(&tmp[..n]);
    };

    let status_line = std::str::from_utf8(&buf[..head_end])
        .ok()
        .and_then(|head| head.split("\r\n").next())
        .unwrap_or_default();
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok());
    if status_code != Some(101) {
        return Err(match status_code {
            Some(409) => workspace_unavailable("the workspace worker is not ready"),
            _ => runner_unavailable("runner refused the workspace PTY attach"),
        });
    }

    let trailing = buf.split_off(head_end + 4);
    // Old runners close on unknown frame tags. Never probe them with one.
    let windows = advertises_windows(&buf[..head_end]);
    Ok((stream, trailing, windows))
}

fn advertises_windows(headers: &[u8]) -> bool {
    std::str::from_utf8(headers).is_ok_and(|head| {
        head.lines().any(|line| {
            line.split_once(':').is_some_and(|(key, value)| {
                key.eq_ignore_ascii_case(attach_headers::WINDOWS) && value.trim() == "1"
            })
        })
    })
}

async fn write_pty_frame(stream: &mut UnixStream, tag: u8, payload: &[u8]) -> std::io::Result<()> {
    let len = u32::try_from(payload.len())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "frame too large"))?;
    let mut header = [0u8; 5];
    header[0] = tag;
    header[1..5].copy_from_slice(&len.to_be_bytes());
    stream.write_all(&header).await?;
    if !payload.is_empty() {
        stream.write_all(payload).await?;
    }
    stream.flush().await
}

/// The one line logged when a stream ends: who, which slot and session, the
/// attach event that opened it, and why.
fn log_stream_closed(
    owner: &DidNostr,
    slot: &str,
    session: &str,
    attach: EventId,
    reason: EndReason,
) {
    tracing::info!(member = %owner, slot = %slot, session = %session, event = %attach, reason = reason.as_str(), "workspace session stream closed");
}

/// Why a workspace session stream ended, logged as the closing line's
/// `reason`. It names a cause only: no ticket, key or payload is ever part of
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndReason {
    /// The client closed the connection, sent a close frame, or a write to it
    /// failed because it was gone.
    ClientClosed,
    /// The runner ended the stream: its PTY ended (an `EOF` frame), its socket
    /// closed, or a write to it failed because it was gone.
    RunnerEnded,
    /// A write to the client did not finish within [`CLIENT_WRITE_TIMEOUT`].
    ClientWriteTimeout,
    /// A write to the runner did not finish within [`RUNNER_WRITE_TIMEOUT`].
    RunnerWriteTimeout,
    /// The owner was suspended, removed or cancelled.
    OwnerRevoked,
    /// The revocation feed lagged or closed, so the owner's state is unknown
    /// and the stream is ended to be safe.
    RevocationsLost,
    /// The controller is shutting down.
    Shutdown,
    /// The client or the runner sent something the bridge does not accept
    /// (an oversized or malformed frame, an unsupported opcode).
    ProtocolError,
    /// The client connection did not complete its upgrade in time.
    UpgradeFailed,
}

impl EndReason {
    /// The value logged as `reason`.
    const fn as_str(self) -> &'static str {
        match self {
            Self::ClientClosed => "client_closed",
            Self::RunnerEnded => "runner_ended",
            Self::ClientWriteTimeout => "client_write_timeout",
            Self::RunnerWriteTimeout => "runner_write_timeout",
            Self::OwnerRevoked => "owner_revoked",
            Self::RevocationsLost => "revocations_lost",
            Self::Shutdown => "shutdown",
            Self::ProtocolError => "protocol_error",
            Self::UpgradeFailed => "upgrade_failed",
        }
    }
}

/// What ends a bridge from outside: the owner's revocation or the server's
/// shutdown.
struct Ends {
    windows: bool,
    owner: DidNostr,
    revocations: broadcast::Receiver<DidNostr>,
    shutdown: watch::Receiver<bool>,
}

impl Ends {
    /// Resolves once the owner is revoked (or the revocation channel lagged
    /// or closed) or the server is shutting down, and says which.
    async fn ended(&mut self) -> EndReason {
        loop {
            tokio::select! {
                biased;
                revoked = self.revocations.recv() => match revoked {
                    Ok(did) if did != self.owner => {}
                    Ok(_) => return EndReason::OwnerRevoked,
                    Err(
                        broadcast::error::RecvError::Lagged(_)
                        | broadcast::error::RecvError::Closed,
                    ) => return EndReason::RevocationsLost,
                },
                changed = self.shutdown.changed() => {
                    if changed.is_err() || *self.shutdown.borrow() {
                        return EndReason::Shutdown;
                    }
                }
            }
        }
    }
}

/// The client end of a bridge: the upgraded connection, or any duplex stream
/// in a test.
trait ClientIo: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> ClientIo for T {}

/// Writes `bytes` to the client and flushes, within [`CLIENT_WRITE_TIMEOUT`].
/// The error says why not: a timeout, or a client that is gone.
async fn write_timed<C: ClientIo>(client: &mut C, bytes: &[u8]) -> Result<(), EndReason> {
    let write = async {
        client.write_all(bytes).await?;
        client.flush().await
    };
    match tokio::time::timeout(CLIENT_WRITE_TIMEOUT, write).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(EndReason::ClientClosed),
        Err(_) => Err(EndReason::ClientWriteTimeout),
    }
}

/// As [`write_timed`], and given up at once when the bridge is ended from
/// outside, so that a client that does not read cannot hold a revocation or
/// a shutdown behind its write.
async fn write_client<C: ClientIo>(
    client: &mut C,
    bytes: &[u8],
    ends: &mut Ends,
) -> Result<(), EndReason> {
    tokio::select! {
        biased;
        reason = ends.ended() => Err(reason),
        written = write_timed(client, bytes) => written,
    }
}

/// Writes one PTY frame to the runner within [`RUNNER_WRITE_TIMEOUT`], and
/// gives it up at once when the bridge is ended from outside, so that a
/// runner whose PTY takes no input cannot hold a revocation or a shutdown
/// behind a pending write. A write that did not finish may have sent part of
/// a frame: the caller then drops the runner socket without a further frame.
async fn write_runner(
    runner: &mut UnixStream,
    tag: u8,
    payload: &[u8],
    ends: &mut Ends,
) -> Result<(), EndReason> {
    tokio::select! {
        biased;
        reason = ends.ended() => Err(reason),
        written = tokio::time::timeout(RUNNER_WRITE_TIMEOUT, write_pty_frame(runner, tag, payload)) => {
            match written {
                Ok(Ok(())) => Ok(()),
                Ok(Err(_)) => Err(EndReason::RunnerEnded),
                Err(_) => Err(EndReason::RunnerWriteTimeout),
            }
        }
    }
}

/// Best-effort EOF to the runner, within [`RUNNER_EOF_TIMEOUT`]. Only after
/// a frame boundary: a runner socket whose last write did not finish is
/// dropped instead.
async fn send_eof(runner: &mut UnixStream) {
    let _ = tokio::time::timeout(
        RUNNER_EOF_TIMEOUT,
        write_pty_frame(runner, pty_frame::EOF, &[]),
    )
    .await;
}

/// Best-effort WebSocket close to the client, within [`CLIENT_WRITE_TIMEOUT`].
async fn close_client<C: ClientIo>(client: &mut C) {
    let close = ws::encode_frame(ws::Opcode::Close, &[], None);
    let _ = write_timed(client, &close).await;
}

/// WebSocket close status for an end the runner reports with a reason:
/// 1011, "the server hit an unexpected condition" (RFC 6455 section 7.4.1).
const CLOSE_RUNNER_ERROR: u16 = 1011;

/// The reasons the runner may give in an `EOF` frame, and the only text that
/// reaches a client from one. Anything else, including a reason from a newer
/// runner, is shown as [`RUNNER_ENDED_REASON`]. Never the runner's bytes
/// themselves: they cross a trust boundary, and a client may show them.
const RUNNER_END_REASONS: [&str; 3] = ["pty_write_timeout", "pty_write_failed", "protocol_error"];

/// The close reason for an `EOF` payload not in [`RUNNER_END_REASONS`].
const RUNNER_ENDED_REASON: &str = "runner_ended";

/// Best-effort WebSocket close with a status code and a reason chosen from
/// the fixed vocabulary above, within [`CLIENT_WRITE_TIMEOUT`]. The payload
/// is at most 2 + 17 bytes, well inside the 125 a control frame may carry.
async fn close_client_with_reason<C: ClientIo>(client: &mut C, runner_reason: &[u8]) {
    let reason = RUNNER_END_REASONS
        .into_iter()
        .find(|known| known.as_bytes() == runner_reason)
        .unwrap_or(RUNNER_ENDED_REASON);
    let mut payload = CLOSE_RUNNER_ERROR.to_be_bytes().to_vec();
    payload.extend_from_slice(reason.as_bytes());
    let close = ws::encode_frame(ws::Opcode::Close, &payload, None);
    let _ = write_timed(client, &close).await;
}

/// Bridges an upgraded client WebSocket connection with the runner's
/// `stratum-pty` stream, closing immediately when `owner` is revoked or the
/// server shuts down. Every write to the client is bounded by
/// [`CLIENT_WRITE_TIMEOUT`] and given up when the bridge is ended from
/// outside; on any end the runner is sent EOF. Returns why it ended.
async fn bridge_session(
    on_upgrade: OnUpgrade,
    mut runner: UnixStream,
    runner_buf: Vec<u8>,
    ends: Ends,
) -> EndReason {
    let Ok(Ok(upgraded)) = tokio::time::timeout(UPGRADE_TIMEOUT, on_upgrade).await else {
        send_eof(&mut runner).await;
        return EndReason::UpgradeFailed;
    };
    bridge_streams(TokioIo::new(upgraded), runner, runner_buf, ends).await
}

/// The bridge itself, once the client connection is upgraded.
async fn bridge_streams<C: ClientIo>(
    mut client: C,
    mut runner: UnixStream,
    mut runner_buf: Vec<u8>,
    mut ends: Ends,
) -> EndReason {
    let mut ws_buf: Vec<u8> = Vec::with_capacity(READ_BUF_LEN);
    let mut client_tmp = vec![0u8; READ_BUF_LEN];
    let mut runner_tmp = vec![0u8; READ_BUF_LEN];

    // Drain any initial PTY frames that arrived right behind the runner's 101.
    if let Flow::Close(reason) | Flow::Abandon(reason) =
        drain_runner_frames(&mut runner_buf, &mut client, &mut ends).await
    {
        send_eof(&mut runner).await;
        return reason;
    }

    loop {
        tokio::select! {
            biased;
            reason = ends.ended() => {
                // Both are bounded and independent, so a runner that will not
                // take the EOF does not delay closing the client.
                tokio::join!(send_eof(&mut runner), close_client(&mut client));
                return reason;
            }
            read = client.read(&mut client_tmp) => {
                match read {
                    Ok(0) | Err(_) => {
                        send_eof(&mut runner).await;
                        return EndReason::ClientClosed;
                    }
                    Ok(n) => {
                        if ws_buf.len().saturating_add(n) > MAX_WS_BUF {
                            send_eof(&mut runner).await;
                            return EndReason::ProtocolError;
                        }
                        ws_buf.extend_from_slice(&client_tmp[..n]);
                        match drain_client_frames(&mut ws_buf, &mut client, &mut runner, &mut ends).await {
                            Flow::Continue => {}
                            Flow::Close(reason) => {
                                send_eof(&mut runner).await;
                                return reason;
                            }
                            // A write to the runner did not finish: its
                            // framing is broken, so the socket is dropped.
                            Flow::Abandon(reason) => return reason,
                        }
                    }
                }
            }
            read = runner.read(&mut runner_tmp) => {
                match read {
                    Ok(0) | Err(_) => {
                        close_client(&mut client).await;
                        return EndReason::RunnerEnded;
                    }
                    Ok(n) => {
                        if runner_buf.len().saturating_add(n) > MAX_RUNNER_BUF {
                            close_client(&mut client).await;
                            return EndReason::ProtocolError;
                        }
                        runner_buf.extend_from_slice(&runner_tmp[..n]);
                        if let Flow::Close(reason) | Flow::Abandon(reason) =
                            drain_runner_frames(&mut runner_buf, &mut client, &mut ends).await
                        {
                            send_eof(&mut runner).await;
                            return reason;
                        }
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Continue,
    /// Close, for the reason given.
    Close(EndReason),
    /// Close, and send the runner nothing more: a write to it did not
    /// finish, so another frame would follow a partial one.
    Abandon(EndReason),
}

async fn drain_client_frames<C: ClientIo>(
    ws_buf: &mut Vec<u8>,
    client: &mut C,
    runner: &mut UnixStream,
    ends: &mut Ends,
) -> Flow {
    loop {
        match ws::decode_frame(ws_buf, ws::Role::Server) {
            Ok(Some((frame, consumed))) => {
                ws_buf.drain(..consumed);
                match frame.opcode {
                    ws::Opcode::Binary => {
                        for chunk in frame.payload.chunks(pty_frame::MAX_LEN) {
                            if let Err(reason) =
                                write_runner(runner, pty_frame::DATA, chunk, ends).await
                            {
                                return Flow::Abandon(reason);
                            }
                        }
                    }
                    ws::Opcode::Text => {
                        if ends.windows
                            && frame.payload.len() <= 256
                            && serde_json::from_slice::<WindowControl>(&frame.payload).is_ok()
                        {
                            if let Err(reason) =
                                write_runner(runner, pty_frame::WINDOW, &frame.payload, ends).await
                            {
                                return Flow::Abandon(reason);
                            }
                        } else if let Ok(AttachControl::Resize { cols, rows }) =
                            serde_json::from_slice::<AttachControl>(&frame.payload)
                        {
                            let (cols, rows) = clamp_term_size(cols, rows);
                            let mut body = [0u8; 4];
                            body[0..2].copy_from_slice(&cols.to_be_bytes());
                            body[2..4].copy_from_slice(&rows.to_be_bytes());
                            if let Err(reason) =
                                write_runner(runner, pty_frame::RESIZE, &body, ends).await
                            {
                                return Flow::Abandon(reason);
                            }
                        }
                    }
                    ws::Opcode::Ping => {
                        let pong = ws::encode_frame(ws::Opcode::Pong, &frame.payload, None);
                        if let Err(reason) = write_client(client, &pong, ends).await {
                            return Flow::Close(reason);
                        }
                    }
                    ws::Opcode::Pong => {}
                    ws::Opcode::Close => {
                        send_eof(runner).await;
                        close_client(client).await;
                        return Flow::Close(EndReason::ClientClosed);
                    }
                    _ => return Flow::Close(EndReason::ProtocolError),
                }
            }
            Ok(None) => return Flow::Continue,
            Err(_) => {
                send_eof(runner).await;
                return Flow::Close(EndReason::ProtocolError);
            }
        }
    }
}

async fn drain_runner_frames<C: ClientIo>(
    runner_buf: &mut Vec<u8>,
    client: &mut C,
    ends: &mut Ends,
) -> Flow {
    loop {
        if runner_buf.len() < 5 {
            return Flow::Continue;
        }
        let tag = runner_buf[0];
        let Ok(len) = usize::try_from(u32::from_be_bytes([
            runner_buf[1],
            runner_buf[2],
            runner_buf[3],
            runner_buf[4],
        ])) else {
            return Flow::Close(EndReason::ProtocolError);
        };
        if len > pty_frame::MAX_LEN {
            return Flow::Close(EndReason::ProtocolError);
        }
        if runner_buf.len() < 5 + len {
            return Flow::Continue;
        }
        let payload = runner_buf[5..5 + len].to_vec();
        runner_buf.drain(..5 + len);
        match tag {
            pty_frame::DATA | pty_frame::WINDOW if tag == pty_frame::DATA || ends.windows => {
                let opcode = if tag == pty_frame::WINDOW {
                    ws::Opcode::Text
                } else {
                    ws::Opcode::Binary
                };
                let frame = ws::encode_frame(opcode, &payload, None);
                if let Err(reason) = write_client(client, &frame, ends).await {
                    return Flow::Close(reason);
                }
            }
            pty_frame::EOF => {
                if payload.is_empty() {
                    close_client(client).await;
                } else {
                    close_client_with_reason(client, &payload).await;
                }
                return Flow::Close(EndReason::RunnerEnded);
            }
            _ => return Flow::Close(EndReason::ProtocolError),
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::http::header;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use stratum_node_core::{
        DidNostr, ErrorCode, EventId, NostrSecretKey, RequestPolicy, UnixTime,
    };

    use super::ApiError;

    use super::{
        map_ensure_error, Admit, AttachTicket, ReplaySet, TakeTicket, TicketStore,
        CEILING_FILE_NAME, MAX_REPLAY_IDS, MAX_TICKETS, MAX_TICKETS_PER_OWNER,
        REPLAY_RETENTION_SECS,
    };

    /// G41: a member the node's gateway does not list is told so, not that
    /// "the runner could not start the workspace worker".
    #[test]
    fn g41_a_missing_gateway_directory_is_named_to_the_member() {
        let refused = |field: Option<&str>| stratum_work_wire::runner::ClientError::Refused {
            status: 409,
            code: "mount_source_missing".to_owned(),
            message: String::new(),
            field: field.map(str::to_owned),
        };
        let shown = |field| format!("{:?}", map_ensure_error(&refused(field)));
        let gateway = shown(Some("workspace_gateway_dir"));
        assert!(
            gateway.contains("model gateway has no socket directory for you"),
            "{gateway}"
        );
        assert!(gateway.contains("workspace_unavailable"), "{gateway}");
        assert!(shown(Some("workspace_memory_dir")).contains("shared memory"));
        assert!(
            shown(Some("workspace_memory_dir")).contains("stratum-host.sh member-dirs"),
            "the memory refusal names the operator command"
        );
        // A per-slot directory names its kind, with no path and no "try again".
        for (field, phrase) in [
            ("workspace_auth_root", "credential directory"),
            ("workspace_cache_root", "cache directory"),
            ("workspace_member_skills_root", "skill directory"),
        ] {
            let text = shown(Some(field));
            assert!(text.contains(phrase), "{text}");
            assert!(text.contains("workspace_unavailable"), "{text}");
            assert!(text.contains(stratum_node_core::ASK_THE_OPERATOR), "{text}");
            assert!(!text.contains("try again"), "{text}");
        }
        assert!(shown(Some("mount")).contains("host directory"));
        assert!(!gateway.contains("could not start"), "{gateway}");
        // The client (`CliError::hint` in stratum-node-cli) keys its operator
        // advice on this phrase, so every such refusal must carry it.
        for field in [
            Some("workspace_gateway_dir"),
            Some("workspace_memory_dir"),
            None,
        ] {
            let shown = shown(field);
            assert!(
                shown.contains(stratum_node_core::ASK_THE_OPERATOR),
                "{shown}"
            );
        }
    }

    /// A daemon that did not apply the worker's limits is the operator's to
    /// fix: the member is told so, not to try again.
    #[test]
    fn a_workspace_whose_limits_were_not_applied_is_named_to_the_member() {
        let refused = stratum_work_wire::runner::ClientError::Refused {
            status: 409,
            code: "workspace_unavailable".to_owned(),
            message: String::new(),
            field: Some("limits".to_owned()),
        };
        let text = format!("{:?}", map_ensure_error(&refused));
        assert!(text.contains("workspace_unavailable"), "{text}");
        assert!(text.contains("resource limits"), "{text}");
        assert!(text.contains(stratum_node_core::ASK_THE_OPERATOR), "{text}");
    }

    fn test_did(byte: u8) -> DidNostr {
        NostrSecretKey::from_bytes(&[byte; 32])
            .expect("valid secret key")
            .public()
    }

    fn make_ticket(owner: DidNostr, expires_at: u64) -> AttachTicket {
        AttachTicket {
            owner,
            event: EventId::from_bytes([0xee; 32]),
            generation: 1,
            suspension: 0,
            slot: "slot0".to_owned(),
            session: "main".to_owned(),
            cols: 80,
            rows: 24,
            expires_at: UnixTime::from_secs(expires_at),
            browser_origin: None,
            serial: 0,
        }
    }

    #[test]
    fn browser_ticket_binds_exact_origin_and_refuses_cli_tickets() {
        let store = TicketStore::default();
        let owner =
            DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")
                .expect("valid key");
        let now = UnixTime::from_secs(1_800_000_000);

        // CLI-minted ticket cannot be redeemed as a browser ticket.
        assert!(store.insert(
            "cli".to_owned(),
            make_ticket(owner, now.as_secs() + 30),
            now
        ));
        assert!(matches!(
            store.take_browser("cli", "https://dreamlab-ai.com", now),
            TakeTicket::WrongOwner
        ));

        // Browser-minted ticket binds to its exact origin and is single-use.
        let mut bt = make_ticket(owner, now.as_secs() + 30);
        bt.browser_origin = Some("https://dreamlab-ai.com".to_owned());
        assert!(store.insert("browser".to_owned(), bt, now));
        assert!(matches!(
            store.take_browser("browser", "https://other.example", now),
            TakeTicket::WrongOwner
        ));
        assert!(matches!(
            store.take_browser("browser", "https://dreamlab-ai.com", now),
            TakeTicket::Valid(_)
        ));
        assert!(matches!(
            store.take_browser("browser", "https://dreamlab-ai.com", now),
            TakeTicket::MissingOrExpired
        ));
    }

    #[test]
    fn ticket_is_single_use_and_bound_to_owner() {
        let store = TicketStore::default();
        let alice = test_did(0x11);
        let bob = test_did(0x22);
        let now = UnixTime::from_secs(1000);
        assert!(
            store.insert("tok1".to_owned(), make_ticket(alice, 1030), now),
            "insert succeeds"
        );
        assert!(
            matches!(store.take("tok1", bob, now), TakeTicket::WrongOwner),
            "another member is refused without consuming the owner's ticket"
        );
        assert!(
            matches!(store.take("tok1", alice, now), TakeTicket::Valid(_)),
            "owner consumes their own ticket"
        );
        assert!(
            matches!(store.take("tok1", alice, now), TakeTicket::MissingOrExpired),
            "second use of same ticket is refused"
        );
    }

    #[test]
    fn ticket_expires_and_revokes_by_owner() {
        let store = TicketStore::default();
        let alice = test_did(0x11);
        let bob = test_did(0x22);
        let now = UnixTime::from_secs(1000);
        assert!(
            store.insert("a".to_owned(), make_ticket(alice, 1030), now),
            "insert alice"
        );
        assert!(
            store.insert("b".to_owned(), make_ticket(bob, 1030), now),
            "insert bob"
        );
        store.revoke_owner(alice);
        assert!(
            matches!(store.take("a", alice, now), TakeTicket::MissingOrExpired),
            "alice ticket revoked"
        );
        assert!(
            matches!(
                store.take("b", bob, UnixTime::from_secs(1030)),
                TakeTicket::MissingOrExpired
            ),
            "bob ticket expired at boundary"
        );
    }

    fn event(n: u32) -> EventId {
        let mut bytes = [0u8; 32];
        bytes[..4].copy_from_slice(&n.to_be_bytes());
        EventId::from_bytes(bytes)
    }

    #[test]
    fn a_used_event_id_is_refused_until_it_ages_out() {
        let set = ReplaySet::default();
        let t0 = UnixTime::from_secs(1000);
        assert_eq!(set.admit(event(1), t0), Admit::Fresh);
        assert_eq!(set.admit(event(1), t0), Admit::Replayed);
        let within = UnixTime::from_secs(1000 + REPLAY_RETENTION_SECS);
        assert_eq!(set.admit(event(1), within), Admit::Replayed);
        // Past twice the signing window the NIP-98 freshness check refuses
        // the event on its own, so the entry is pruned.
        let after = UnixTime::from_secs(1000 + REPLAY_RETENTION_SECS + 1);
        assert_eq!(set.admit(event(1), after), Admit::Fresh);
    }

    #[test]
    fn the_replay_set_holds_all_the_gate_can_admit_in_the_retention_window() {
        let limits = stratum_gate::TENANT_RATE_LIMITS;
        let admitted =
            u64::from(limits.node_rate) * REPLAY_RETENTION_SECS + u64::from(limits.node_burst);
        assert!(
            u64::try_from(MAX_REPLAY_IDS).expect("fits") >= admitted,
            "{MAX_REPLAY_IDS} ids cannot hold the {admitted} the gate admits in {REPLAY_RETENTION_SECS} s"
        );
    }

    #[test]
    fn a_full_replay_set_refuses_new_ids_with_429() {
        let set = ReplaySet::default();
        let now = UnixTime::from_secs(1000);
        for n in 0..u32::try_from(MAX_REPLAY_IDS).expect("fits") {
            assert_eq!(set.admit(event(n), now), Admit::Fresh);
        }
        let err = set
            .require_fresh(event(u32::MAX), now, now)
            .expect_err("full set refuses");
        assert_eq!(err.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(set.admit(event(0), now), Admit::Replayed);
    }

    fn retry_after(err: ApiError) -> Option<String> {
        err.into_response()
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    }

    fn ceiling_file(dir: &std::path::Path) -> String {
        std::fs::read_to_string(dir.join(CEILING_FILE_NAME)).expect("the ceiling file")
    }

    #[test]
    fn a_first_start_fences_on_the_start_time_and_stores_the_ceiling() {
        let skew = RequestPolicy::DEFAULT_MAX_CLOCK_SKEW.as_secs();
        let dir = tempfile::tempdir().expect("dir");
        let start = 10_000;
        let set = ReplaySet::open(dir.path(), UnixTime::from_secs(start));
        assert_eq!(ceiling_file(dir.path()), format!("{}\n", start + skew));
        let at = UnixTime::from_secs(start + 5);
        // A request signed at the furthest the verifier then allowed.
        let err = set
            .require_fresh(event(1), UnixTime::from_secs(start + skew), at)
            .expect_err("a request signed at the fence is refused");
        assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(retry_after(err).as_deref(), Some("1"));
        // A client whose clock runs slow is told to wait that much longer.
        let err = set
            .require_fresh(event(3), UnixTime::from_secs(start + 20), at)
            .expect_err("a slow client's request is inside the fence");
        assert_eq!(
            retry_after(err),
            Some(format!("{}", skew + 1 - 20)),
            "the wait is measured from the request's own timestamp"
        );
        // Refused requests take no slot; one second later is accepted.
        assert!(set.inner.lock().expect("lock").is_empty());
        let later = UnixTime::from_secs(start + skew + 1);
        set.require_fresh(event(2), later, later).expect("past it");
        set.make_durable(later).expect("durable");
        assert_eq!(ceiling_file(dir.path()), "10070\n", "rounded up to 10 s");
        assert_eq!(set.admit(event(2), later), Admit::Replayed);
    }

    #[test]
    fn a_stored_ceiling_fences_a_restart_whatever_the_clock_then_says() {
        let dir = tempfile::tempdir().expect("dir");
        let first = ReplaySet::open(dir.path(), UnixTime::from_secs(10_000));
        let accepted = UnixTime::from_secs(10_063);
        first
            .require_fresh(event(1), accepted, accepted)
            .expect("accepted");
        first.make_durable(accepted).expect("durable");
        assert_eq!(ceiling_file(dir.path()), "10070\n");
        drop(first);

        // The clock stepped back by 1000 s, then by none, then forward: the
        // accepted request, and anything signed up to the ceiling, is
        // refused each time; one second past it is accepted at once.
        for start in [9_000, 10_100, 90_000] {
            let set = ReplaySet::open(dir.path(), UnixTime::from_secs(start));
            for created in [10_000, 10_063, 10_070] {
                let err = set
                    .require_fresh(
                        event(1),
                        UnixTime::from_secs(created),
                        UnixTime::from_secs(created),
                    )
                    .expect_err("refused by the stored ceiling");
                assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE, "{start}");
                assert_eq!(retry_after(err), Some(format!("{}", 10_070 + 1 - created)));
            }
            let fresh = UnixTime::from_secs(10_071);
            set.require_fresh(event(9), fresh, fresh)
                .expect("newer than the ceiling: no blanket wait");
        }
    }

    #[test]
    fn the_ceiling_only_rises_and_a_failed_write_refuses_the_request() {
        let dir = tempfile::tempdir().expect("dir");
        let set = ReplaySet::open(dir.path(), UnixTime::from_secs(1_000));
        set.make_durable(UnixTime::from_secs(5_001)).expect("raise");
        assert_eq!(ceiling_file(dir.path()), "5010\n");
        set.make_durable(UnixTime::from_secs(2_000))
            .expect("lower is already covered");
        assert_eq!(ceiling_file(dir.path()), "5010\n", "never written down");
        set.make_durable(UnixTime::from_secs(5_010)).expect("equal");
        assert_eq!(ceiling_file(dir.path()), "5010\n");

        // A directory where the file belongs makes the replacement fail,
        // even for the superuser.
        std::fs::remove_file(dir.path().join(CEILING_FILE_NAME)).expect("remove");
        std::fs::create_dir(dir.path().join(CEILING_FILE_NAME)).expect("block");
        let err = set
            .make_durable(UnixTime::from_secs(5_011))
            .expect_err("not durable, so refused");
        assert_eq!(err.status(), StatusCode::INTERNAL_SERVER_ERROR);
        std::fs::remove_dir(dir.path().join(CEILING_FILE_NAME)).expect("unblock");
        set.make_durable(UnixTime::from_secs(5_011))
            .expect("the failed write left the stored value unchanged, so it is tried again");
        assert_eq!(ceiling_file(dir.path()), "5020\n");
    }

    #[test]
    fn an_unusable_ceiling_file_falls_back_to_the_start_time_and_is_rewritten() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let skew = RequestPolicy::DEFAULT_MAX_CLOCK_SKEW.as_secs();
        let start = 20_000;
        let cases: [(&str, &[u8]); 7] = [
            ("empty", b""),
            ("no newline", b"99999"),
            ("not a number", b"abc\n"),
            ("zero", b"0\n"),
            ("padded", b" 99999\n"),
            ("two lines", b"99999\n\n"),
            ("overflow", b"99999999999999999999999999\n"),
        ];
        for (name, content) in cases {
            let dir = tempfile::tempdir().expect("dir");
            std::fs::write(dir.path().join(CEILING_FILE_NAME), content).expect("write");
            std::fs::set_permissions(
                dir.path().join(CEILING_FILE_NAME),
                std::fs::Permissions::from_mode(0o600),
            )
            .expect("mode");
            let set = ReplaySet::open(dir.path(), UnixTime::from_secs(start));
            assert_eq!(set.fence_secs, start + skew, "{name}: never no fence");
            assert_eq!(
                ceiling_file(dir.path()),
                format!("{}\n", start + skew),
                "{name}"
            );
        }
        // Too open, and a symbolic link, are not trusted either.
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join(CEILING_FILE_NAME);
        std::fs::write(&path, b"99999\n").expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("mode");
        let set = ReplaySet::open(dir.path(), UnixTime::from_secs(start));
        assert_eq!(set.fence_secs, start + skew, "mode 0644");
        let dir = tempfile::tempdir().expect("dir");
        let target = dir.path().join("elsewhere");
        std::fs::write(&target, b"99999\n").expect("write");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).expect("mode");
        symlink(&target, dir.path().join(CEILING_FILE_NAME)).expect("link");
        let set = ReplaySet::open(dir.path(), UnixTime::from_secs(start));
        assert_eq!(set.fence_secs, start + skew, "symbolic link");
    }

    /// A table full of other members' tickets refuses a new member with the
    /// `rate_limited` code (HTTP 429) that the attach route answers, and the
    /// refusal changes nothing: every held ticket is still good. A member at
    /// their own cap still gets in while the table is full, because the
    /// eviction of their oldest ticket frees the place, and expired tickets
    /// free room at the next insert.
    #[test]
    fn a_full_ticket_table_refuses_a_new_member_with_429() {
        let store = TicketStore::default();
        let now = UnixTime::from_secs(1000);
        let owners = MAX_TICKETS / MAX_TICKETS_PER_OWNER;
        assert_eq!(owners * MAX_TICKETS_PER_OWNER, MAX_TICKETS);
        let owner = |n: usize| test_did(u8::try_from(n + 1).expect("few owners"));
        for member in 0..owners {
            for n in 0..MAX_TICKETS_PER_OWNER {
                // The first member's tickets expire soonest.
                let expires = if member == 0 { 1010 } else { 1040 };
                assert!(
                    store.insert(
                        format!("m{member}t{n}"),
                        make_ticket(owner(member), expires),
                        now
                    ),
                    "ticket {n} of member {member} fits while the table has room"
                );
            }
        }
        let late = test_did(0xEE);
        assert!(
            !store.insert("late".to_owned(), make_ticket(late, 1040), now),
            "the {MAX_TICKETS}-ticket table refuses a member holding none"
        );
        let refusal = ApiError::coded(
            ErrorCode::RATE_LIMITED,
            "too many pending attach tickets; try again",
        );
        assert_eq!(refusal.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(
            matches!(store.take("late", late, now), TakeTicket::MissingOrExpired),
            "a refused ticket was not stored"
        );
        // Still full: member 2 is at their own cap, and the eviction of their
        // oldest ticket is what frees the place their new one takes.
        assert!(store.insert("m2new".to_owned(), make_ticket(owner(2), 1040), now));
        assert!(
            matches!(
                store.take("m2t0", owner(2), now),
                TakeTicket::MissingOrExpired
            ),
            "their oldest ticket made room"
        );
        // Still full. Member 0's tickets expire at 1010, and the next insert
        // sweeps them, so the member who was refused now fits.
        let later = UnixTime::from_secs(1020);
        assert!(store.insert("late".to_owned(), make_ticket(late, 1060), later));
        assert!(
            matches!(
                store.take("m0t1", owner(0), later),
                TakeTicket::MissingOrExpired
            ),
            "member 0's tickets expired"
        );
        // The refusal, the eviction and the sweep touched nobody else's tickets.
        for member in [1, owners - 1] {
            for n in 0..MAX_TICKETS_PER_OWNER {
                assert!(
                    matches!(
                        store.take(&format!("m{member}t{n}"), owner(member), later),
                        TakeTicket::Valid(_)
                    ),
                    "ticket {n} of member {member} is intact"
                );
            }
        }
    }

    #[test]
    fn a_member_over_the_cap_loses_their_oldest_ticket_only() {
        let store = TicketStore::default();
        let alice = test_did(0x11);
        let bob = test_did(0x22);
        let now = UnixTime::from_secs(1000);
        assert!(store.insert("bob".to_owned(), make_ticket(bob, 1040), now));
        for n in 0..=MAX_TICKETS_PER_OWNER {
            let expires = 1010 + u64::try_from(n).expect("fits");
            assert!(store.insert(format!("a{n}"), make_ticket(alice, expires), now));
        }
        assert!(
            matches!(store.take("a0", alice, now), TakeTicket::MissingOrExpired),
            "the oldest ticket was evicted"
        );
        for n in 1..=MAX_TICKETS_PER_OWNER {
            assert!(
                matches!(
                    store.take(&format!("a{n}"), alice, now),
                    TakeTicket::Valid(_)
                ),
                "ticket a{n} survives"
            );
        }
        assert!(
            matches!(store.take("bob", bob, now), TakeTicket::Valid(_)),
            "another member is unaffected"
        );
    }

    #[test]
    fn a_member_at_the_cap_does_not_block_another_when_the_table_has_room() {
        let store = TicketStore::default();
        let alice = test_did(0x11);
        let bob = test_did(0x22);
        let now = UnixTime::from_secs(1000);
        for n in 0..MAX_TICKETS_PER_OWNER * 3 {
            assert!(store.insert(format!("a{n}"), make_ticket(alice, 1030), now));
        }
        assert!(store.insert("b".to_owned(), make_ticket(bob, 1030), now));
    }

    /// Why a stream ended is told apart: each way a bridge can end returns
    /// its own reason, which the closing log line carries.
    mod end_reasons {
        use std::time::Duration;

        use stratum_node_core::{ws, DidNostr};
        use stratum_work_wire::runner::pty_frame;
        use tokio::io::{duplex, AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};
        use tokio::net::UnixStream;
        use tokio::sync::{broadcast, watch};

        use super::super::{
            bridge_streams, EndReason, Ends, CLIENT_WRITE_TIMEOUT, RUNNER_WRITE_TIMEOUT,
        };

        struct Rig {
            /// The test's end of the client connection.
            client: DuplexStream,
            /// The test's end of `runner.sock`.
            runner: UnixStream,
            revoke: broadcast::Sender<DidNostr>,
            shutdown: watch::Sender<bool>,
            owner: DidNostr,
            task: tokio::task::JoinHandle<EndReason>,
        }

        fn rig(client_buffer: usize) -> Rig {
            rig_with_headers(client_buffer, b"")
        }

        fn rig_with_headers(client_buffer: usize, headers: &[u8]) -> Rig {
            let windows = super::super::advertises_windows(headers);
            let (client_ours, client_theirs) = duplex(client_buffer);
            let (runner_ours, runner_theirs) = UnixStream::pair().expect("socket pair");
            let (revoke, revocations) = broadcast::channel(8);
            let (shutdown, shutdown_rx) = watch::channel(false);
            let owner = super::test_did(7);
            let ends = Ends {
                windows,
                owner,
                revocations,
                shutdown: shutdown_rx,
            };
            let task = tokio::spawn(bridge_streams(
                client_theirs,
                runner_theirs,
                Vec::new(),
                ends,
            ));
            Rig {
                client: client_ours,
                runner: runner_ours,
                revoke,
                shutdown,
                owner,
                task,
            }
        }

        async fn reason(rig: Rig) -> EndReason {
            tokio::time::timeout(Duration::from_secs(60), rig.task)
                .await
                .expect("the bridge ended")
                .expect("the bridge did not panic")
        }

        fn frame(tag: u8, payload: &[u8]) -> Vec<u8> {
            let mut out = vec![tag];
            out.extend_from_slice(&u32::try_from(payload.len()).expect("small").to_be_bytes());
            out.extend_from_slice(payload);
            out
        }

        #[tokio::test(start_paused = true)]
        async fn only_a_capable_runner_receives_window_frames() {
            for (headers, capable) in [
                (b"HTTP/1.1 101 Switching Protocols".as_slice(), false),
                (b"x-stratum-windows: 0", false),
                (
                    b"HTTP/1.1 101 Switching Protocols\r\nX-Stratum-Windows: 1",
                    true,
                ),
            ] {
                let mut rig = rig_with_headers(8192, headers);
                let list = br#"{"type":"window_list"}"#;
                for text in [
                    br#"{"type":"window_list","session":"other"}"#.as_slice(),
                    list,
                ] {
                    rig.client
                        .write_all(&ws::encode_frame(ws::Opcode::Text, text, Some([1; 4])))
                        .await
                        .expect("request");
                }
                rig.client
                    .write_all(&ws::encode_frame(ws::Opcode::Binary, b"x", Some([2; 4])))
                    .await
                    .expect("binary");
                let mut expected = if capable {
                    frame(pty_frame::WINDOW, list)
                } else {
                    vec![]
                };
                expected.extend(frame(pty_frame::DATA, b"x"));
                let mut got = vec![0; expected.len()];
                rig.runner.read_exact(&mut got).await.expect("frames");
                assert_eq!(got, expected);
                if capable {
                    let reply = br#"{"type":"window_list","windows":[]}"#;
                    rig.runner
                        .write_all(&frame(pty_frame::WINDOW, reply))
                        .await
                        .expect("reply");
                    let expected = ws::encode_frame(ws::Opcode::Text, reply, None);
                    let mut got = vec![0; expected.len()];
                    rig.client.read_exact(&mut got).await.expect("text");
                    assert_eq!(got, expected);
                }
                rig.client.shutdown().await.expect("closed");
                assert_eq!(reason(rig).await, EndReason::ClientClosed);
            }
        }

        #[tokio::test(start_paused = true)]
        async fn the_client_closing_is_client_closed() {
            let rig = rig(64 * 1024);
            let Rig {
                client,
                runner,
                task,
                ..
            } = rig;
            drop(client);
            let reason = task.await.expect("joined");
            drop(runner);
            assert_eq!(reason, EndReason::ClientClosed);
        }

        #[tokio::test(start_paused = true)]
        async fn a_client_close_frame_is_client_closed() {
            let mut rig = rig(64 * 1024);
            let close = ws::encode_frame(ws::Opcode::Close, &[], Some([1, 2, 3, 4]));
            rig.client.write_all(&close).await.expect("sent");
            assert_eq!(reason(rig).await, EndReason::ClientClosed);
        }

        #[tokio::test(start_paused = true)]
        async fn the_runner_ending_its_pty_or_its_socket_is_runner_ended() {
            let mut rig_eof = rig(64 * 1024);
            rig_eof
                .runner
                .write_all(&frame(pty_frame::EOF, &[]))
                .await
                .expect("sent");
            assert_eq!(reason(rig_eof).await, EndReason::RunnerEnded);

            let rig_gone = rig(64 * 1024);
            let Rig {
                client,
                runner,
                task,
                ..
            } = rig_gone;
            drop(runner);
            let reason = task.await.expect("joined");
            drop(client);
            assert_eq!(reason, EndReason::RunnerEnded);
        }

        /// The bytes the client was sent after the runner's `EOF` frame
        /// carrying `payload`: the whole stream, read to its end.
        async fn client_bytes_after_runner_eof(payload: &[u8]) -> Vec<u8> {
            let mut rig = rig(64 * 1024);
            rig.runner
                .write_all(&frame(pty_frame::EOF, payload))
                .await
                .expect("sent");
            let Rig {
                mut client, task, ..
            } = rig;
            assert_eq!(task.await.expect("joined"), EndReason::RunnerEnded);
            let mut got = Vec::new();
            client.read_to_end(&mut got).await.expect("read");
            got
        }

        /// A close frame as the server sends it: unmasked, code then reason.
        fn close_frame(code: u16, reason: &str) -> Vec<u8> {
            let mut payload = code.to_be_bytes().to_vec();
            payload.extend_from_slice(reason.as_bytes());
            ws::encode_frame(ws::Opcode::Close, &payload, None)
        }

        /// Issue #74: a reason the runner gives is told to the client as
        /// close code 1011 and that reason, and an empty `EOF` keeps the
        /// empty close.
        #[tokio::test(start_paused = true)]
        async fn a_runner_reason_closes_the_client_with_1011_and_that_reason() {
            for reason in ["pty_write_timeout", "pty_write_failed", "protocol_error"] {
                assert_eq!(
                    client_bytes_after_runner_eof(reason.as_bytes()).await,
                    close_frame(1011, reason),
                    "{reason}"
                );
            }
            assert_eq!(
                client_bytes_after_runner_eof(&[]).await,
                ws::encode_frame(ws::Opcode::Close, &[], None),
                "an empty EOF closes with no code"
            );
        }

        /// Issue #74: only the fixed vocabulary reaches a client. Free text,
        /// control characters, an overlong payload and bytes that are not
        /// UTF-8 are each shown as the generic reason.
        #[tokio::test(start_paused = true)]
        async fn any_other_runner_reason_is_the_generic_one() {
            let long = "x".repeat(60_000);
            let cases: [&[u8]; 5] = [
                b"anything the runner likes",
                b"\x1b[31mred\x07",
                b"protocol_error and more",
                &[0xff, 0xfe, 0x00],
                long.as_bytes(),
            ];
            for payload in cases {
                assert_eq!(
                    client_bytes_after_runner_eof(payload).await,
                    close_frame(1011, "runner_ended"),
                    "payload of {} bytes",
                    payload.len()
                );
            }
        }

        #[tokio::test(start_paused = true)]
        async fn a_revocation_is_owner_revoked_and_a_shutdown_is_shutdown() {
            let rig_revoked = rig(64 * 1024);
            rig_revoked
                .revoke
                .send(rig_revoked.owner)
                .expect("subscribed");
            assert_eq!(reason(rig_revoked).await, EndReason::OwnerRevoked);

            let rig_down = rig(64 * 1024);
            rig_down.shutdown.send(true).expect("subscribed");
            assert_eq!(reason(rig_down).await, EndReason::Shutdown);
        }

        #[tokio::test(start_paused = true)]
        async fn another_members_revocation_does_not_end_the_stream() {
            let mut rig = rig(64 * 1024);
            rig.revoke.send(super::test_did(8)).expect("subscribed");
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert!(!rig.task.is_finished());
            rig.client.shutdown().await.expect("closed");
            assert_eq!(reason(rig).await, EndReason::ClientClosed);
        }

        #[tokio::test(start_paused = true)]
        async fn a_malformed_runner_frame_is_a_protocol_error() {
            let mut rig = rig(64 * 1024);
            rig.runner
                .write_all(&frame(0x7f, &[1, 2, 3]))
                .await
                .expect("sent");
            assert_eq!(reason(rig).await, EndReason::ProtocolError);
        }

        #[tokio::test(start_paused = true)]
        async fn a_client_that_does_not_read_is_a_client_write_timeout() {
            // A tiny client buffer that nobody reads: the first output
            // frames fill it and the next write blocks for the bound.
            let mut rig = rig(64);
            for _ in 0..4 {
                rig.runner
                    .write_all(&frame(pty_frame::DATA, &[b'x'; 200]))
                    .await
                    .expect("sent");
            }
            tokio::time::sleep(CLIENT_WRITE_TIMEOUT + Duration::from_secs(1)).await;
            assert_eq!(reason(rig).await, EndReason::ClientWriteTimeout);
        }

        #[tokio::test(start_paused = true)]
        async fn a_runner_that_takes_no_input_is_a_runner_write_timeout() {
            // The runner end is never read, so its socket buffer fills.
            let mut rig = rig(1024 * 1024);
            let chunk = vec![b'k'; 32 * 1024];
            let data = ws::encode_frame(ws::Opcode::Binary, &chunk, Some([9, 9, 9, 9]));
            let writer = async {
                loop {
                    if rig.client.write_all(&data).await.is_err() {
                        break;
                    }
                }
            };
            tokio::select! {
                () = writer => {}
                () = tokio::time::sleep(RUNNER_WRITE_TIMEOUT + Duration::from_secs(60)) => {}
            }
            let Rig {
                task,
                client,
                runner,
                ..
            } = rig;
            let reason = tokio::time::timeout(Duration::from_secs(60), task)
                .await
                .expect("ended")
                .expect("joined");
            drop((client, runner));
            assert_eq!(reason, EndReason::RunnerWriteTimeout);
        }

        #[tokio::test(start_paused = true)]
        async fn a_quiet_stream_stays_open_and_data_flows_both_ways() {
            // Sanity for the rig: data flows both ways and the stream stays
            // open while quiet.
            let mut rig = rig(64 * 1024);
            rig.runner
                .write_all(&frame(pty_frame::DATA, b"hello"))
                .await
                .expect("sent");
            let mut got = vec![0u8; 7];
            rig.client.read_exact(&mut got).await.expect("a frame");
            assert_eq!(&got[2..], b"hello");
            tokio::time::sleep(Duration::from_secs(3600)).await;
            assert!(!rig.task.is_finished());
            rig.client.shutdown().await.expect("closed");
            assert_eq!(reason(rig).await, EndReason::ClientClosed);
        }
    }

    /// A log line buffer for the warnings a start gives.
    #[derive(Clone, Default)]
    struct LogBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LogBuffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("log").extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
        type Writer = LogBuffer;
        fn make_writer(&'a self) -> LogBuffer {
            self.clone()
        }
    }

    /// Opens a set over `dir` and returns it with what it logged.
    fn open_logged(dir: &std::path::Path, start: u64) -> (ReplaySet, String) {
        let log = LogBuffer::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(log.clone())
            .with_ansi(false)
            .finish();
        let set = tracing::subscriber::with_default(subscriber, || {
            ReplaySet::open(dir, UnixTime::from_secs(start))
        });
        let text = String::from_utf8(log.0.lock().expect("log").clone()).expect("utf-8");
        (set, text)
    }

    fn write_ceiling(dir: &std::path::Path, content: &[u8]) {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(CEILING_FILE_NAME);
        std::fs::write(&path, content).expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("mode");
    }

    /// The closing line names the reason, and carries nothing a ticket or a
    /// key could be read from.
    #[test]
    fn the_closing_line_carries_the_reason() {
        let log = LogBuffer::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(log.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            super::log_stream_closed(
                &test_did(3),
                "slot0",
                "main",
                EventId::from_bytes([0x5a; 32]),
                super::EndReason::ClientWriteTimeout,
            );
        });
        let text = String::from_utf8(log.0.lock().expect("log").clone()).expect("utf-8");
        assert!(text.contains("workspace session stream closed"), "{text}");
        assert!(text.contains("reason=\"client_write_timeout\""), "{text}");
        assert!(
            text.contains(&format!("event={}", "5a".repeat(32))),
            "{text}"
        );
        assert!(
            text.contains("slot=slot0") && text.contains("session=main"),
            "{text}"
        );
        assert!(!text.to_lowercase().contains("ticket"), "{text}");
    }

    fn refusal_text(err: &ApiError) -> String {
        String::from_utf8(err.body()).expect("utf-8")
    }

    /// A stored ceiling far ahead of the clock is trusted (the start time does
    /// not matter, so a clock stepped back cannot reopen the window), but it
    /// is no longer silent: the start warns, naming the file, how far ahead it
    /// is and the remedy, and the refusal says the ceiling is ahead of the
    /// clock instead of that the node has only just started.
    #[test]
    fn a_ceiling_far_ahead_of_the_clock_is_warned_about_and_explained() {
        let dir = tempfile::tempdir().expect("dir");
        let start = 1_000_000;
        let year = 31_536_000;
        write_ceiling(dir.path(), format!("{}\n", start + year).as_bytes());
        let (set, log) = open_logged(dir.path(), start);
        assert_eq!(set.fence_secs, start + year, "still trusted as it is");
        assert!(log.contains("WARN"), "a warning: {log}");
        assert!(log.contains(CEILING_FILE_NAME), "names the file: {log}");
        assert!(
            log.contains(&format!("ahead_secs={year}")),
            "how far: {log}"
        );
        assert!(
            log.contains("stop the controller") && log.contains("delete"),
            "the remedy: {log}"
        );
        let now = UnixTime::from_secs(start + 5);
        let err = set
            .require_fresh(event(1), now, now)
            .expect_err("fenced by the stored ceiling");
        assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
        let text = refusal_text(&err);
        assert!(text.contains("ahead of the clock"), "{text}");
        assert!(!text.contains("only just started"), "{text}");
    }

    /// The ordinary ceiling, up to the documented minute and a half ahead,
    /// logs nothing and keeps the ordinary answer.
    #[test]
    fn an_ordinary_ceiling_stays_quiet_and_keeps_the_ordinary_answer() {
        let dir = tempfile::tempdir().expect("dir");
        let start = 1_000_000;
        write_ceiling(dir.path(), format!("{}\n", start + 90).as_bytes());
        let (set, log) = open_logged(dir.path(), start);
        assert!(!log.contains("WARN"), "no warning: {log}");
        let err = set
            .require_fresh(
                event(1),
                UnixTime::from_secs(start),
                UnixTime::from_secs(start),
            )
            .expect_err("fenced");
        let text = refusal_text(&err);
        assert!(text.contains("only just started"), "{text}");
    }

    /// The reason a ceiling file is unusable says what is wrong with it. A
    /// number missing only its newline is not "not a number".
    #[test]
    fn the_reason_a_ceiling_file_is_unusable_is_accurate() {
        let cases: [(&[u8], &str); 5] = [
            (b"179719", "newline"),
            (b"abc\n", "digits"),
            (b"0\n", "zero"),
            (b"99999999999999999999999999\n", "too large"),
            (b"99999\n\n", "digits"),
        ];
        for (content, expect) in cases {
            let dir = tempfile::tempdir().expect("dir");
            write_ceiling(dir.path(), content);
            let (_, log) = open_logged(dir.path(), 1_000);
            assert!(log.contains(expect), "{content:?}: {log}");
            assert!(
                !log.contains("not a decimal number above zero"),
                "{content:?}: {log}"
            );
        }
        // The missing newline is named for what it is, not as a bad number.
        let dir = tempfile::tempdir().expect("dir");
        write_ceiling(dir.path(), b"179719");
        let (_, log) = open_logged(dir.path(), 1_000);
        assert!(!log.contains("not a number"), "{log}");
    }
}
