//! Zero-I/O core types for Stratum pod nodes.
//!
//! **Pre-release:** this is `0.1.0-alpha`. The API and formats may change
//! before 0.1.0.
//!
//! A Stratum node is administered by a Nostr key. This crate holds the parts
//! of that model that need no I/O, so the controller, the command-line client
//! and any other implementation agree byte for byte:
//!
//! - **Principals.** [`DidNostr`] is a `did:nostr` identifier over a BIP-340
//!   x-only public key, convertible to and from hex and NIP-19 `npub`.
//! - **Identifiers.** [`EventId`], [`Sha256Digest`], [`ChallengeId`],
//!   [`InvitationId`], [`OperationId`], [`Revision`] and [`UnixTime`] each
//!   have one canonical
//!   text form and validate on construction and deserialisation.
//! - **Events.** [`SignedEvent`] is a NIP-01 event whose ID and signature
//!   have been verified; [`UnsignedEvent`] is one waiting to be signed by a
//!   [`NostrSecretKey`].
//! - **Signed requests.** [`verify_request`] checks an `Authorization: Nostr`
//!   header against the request the server received, under a profile
//!   stricter than NIP-98, and returns a [`VerifiedRequest`].
//!   [`NostrSecretKey::sign_request`] produces such headers, and
//!   [`NostrSecretKey::sign_request_with_nonce`] adds a random `nonce` tag
//!   so identical requests signed in one second are distinct events.
//!   [`verify_request_without_body`] checks everything but the body digest,
//!   for a proxy that never sees the body, and returns a
//!   [`BodyUncheckedRequest`]. [`UnverifiedRequest`] parses a header once so
//!   its claimed author can be looked up before a signature is verified.
//! - **Bootstrap claims.** [`ClaimBody`] is the immutable body an
//!   administrator signs to claim a node, kept as the exact bytes issued.
//! - **Pod paths.** [`PodPath`] is a request path under the pod allow-list
//!   (`/pods/<pk>/…` or `/pods/<pk>.acl`) and its shape rules, with the
//!   owner, container and sibling-ACL helpers a client needs;
//!   [`is_valid_pod_query`] checks a query string.
//! - **Admission.** [`AdmissionClaim`] is the body a tenant signs to redeem
//!   an invitation ([`InvitationId`]) after reading
//!   [`ADMISSION_NOTICE_V1`]; [`MemberState`] names the states a membership
//!   moves through, with one predicate each for capacity, provisioning and
//!   the gate's directory. [`DirectoryMemberState`] is the gate's tolerant
//!   reading of a directory entry, which keeps an unknown state as a
//!   refused member instead of failing the whole document.
//! - **Member administration.** [`MemberActionRequest`], [`RemoveRequest`],
//!   [`SuspendResponse`], [`ResumeResponse`], [`ArchiveResponse`],
//!   [`RemoveResponse`] and [`MemberView`] are the bodies of the
//!   administrator's suspend, resume, archive, remove and member-view
//!   routes; [`Enforcement`] reports whether the gate applies a suspension,
//!   and [`RemovalArchive`] is an archive reference or a waiver.
//!   [`ErrorCode`] defines the codes Steps 3a and 3b add, from
//!   `suspended` to `lease_expired`.
//! - **Applications and installations (Step 3b).** [`ValidManifest`]
//!   validates an application [`Manifest`] against the node's
//!   [`JobCeilings`], naming the member and [`ManifestRule`] of a refusal;
//!   [`ImageId`], [`ContainerPath`], [`MilliCpus`] and [`JobLimits`] are its
//!   parts. [`render_offered`] renders the [`OfferedGrant`], the WAC
//!   authorisations a member consents to, byte for byte as the controller
//!   stores them. [`Schedule`] does the period arithmetic of an interval
//!   schedule. The tenant and
//!   administrator route bodies, the identifiers ([`ApplicationId`],
//!   [`InstallationId`], [`JobId`]), the states and the
//!   [`EnforcementParts`] of a withdrawal or suspension are in the same
//!   group, and [`DirectoryAppKey`] is the gate directory's `app_keys`
//!   entry.
//! - **Calendar schedules (Step 4f).** [`CalendarSchedule`] is a restricted
//!   five-field cron read in UTC or an IANA time zone: [`CalendarSchedule::latest_at_or_before`],
//!   [`CalendarSchedule::next_after`] and
//!   [`CalendarSchedule::min_gap_from`] are what a scheduler and a client's
//!   preview need, and each refusal names its [`CalendarRule`].
//!   [`MissedPolicy`] says what becomes of occurrences that passed while
//!   nothing could run, [`ManifestSchedule`] is the bound an application's
//!   author sets, and [`ScheduleRequest`] is the body that sets, pauses or
//!   resumes a schedule.
//! - **Workspace slots (Step 3b-3).** [`SlotListResponse`] and [`SlotEntry`]
//!   show the administrator each slot's state, owner, sizes, quarantine
//!   ([`QuarantineView`], [`MarkerView`]) and the runner's last report
//!   ([`SlotRunnerView`]); [`WipeWorkspaceRequest`] and
//!   [`ReinstateSlotRequest`] are the bodies of the wipe and reinstatement
//!   routes, [`ReleaseWorkspaceRequest`] is the body of the release of a
//!   departed member's slot (answered with a [`WipeWorkspaceResponse`]), and [`WipeBlockedEntry`] names the entry a wipe stopped at.
//! - **Profile document.** [`profile_card_path`] and [`profile_owner`] give
//!   the one public path per pod and the gate's byte-exact matcher for it;
//!   [`profile_card`] and [`profile_acl`] are the document and ACL a client
//!   writes (plain JSON-LD, `application/ld+json`), [`profile_webid`] is
//!   the `WebID` they give, and [`card_names_owner`] is the strict rule that
//!   decides whether a card links its `WebID` to the owner's DID and to no
//!   other DID, key or sameAs target, and speaks only of its own subject.
//! - **Memory access from a federated node (Step 4e).**
//!   [`MemoryGrantRequest`] is the body a member signs to grant one
//!   principal on a trusted peer read access to named memory namespaces,
//!   and [`MemoryGrantView`] is the stored grant. [`MemoryRequestEnvelope`]
//!   and [`MemoryRequestBody`] are the request the grantee signs, carried
//!   in a rumor of kind [`MEMORY_REQUEST_KIND`]; [`MemoryAnswer`] is the
//!   answer, of kind [`MEMORY_ANSWER_KIND`], and [`fit_memory_answer`]
//!   fits it to one rumor. The two kind numbers are provisional.
//!
//! The crate never reads a clock, a random source, the environment, the
//! filesystem or the network. The current time, auxiliary signing
//! randomness, challenge bytes and the expected request are all parameters,
//! which keeps every check deterministic and testable.
//!
//! Cryptography comes from maintained crates: BIP-340 Schnorr from `k256`,
//! SHA-256 from `sha2`, bech32 from `bech32`. The signing and verification
//! paths are tested against the published BIP-340 vectors.
//!
//! # Replay protection
//!
//! [`verify_request`] proves who signed a request, for which URL, method and
//! body, and roughly when. It does not make a request single use. A server
//! must record [`VerifiedRequest::event_id`] durably and refuse a repeat.
//!
//! # Example
//!
//! ```
//! use stratum_node_core::{verify_request, ExpectedRequest, NostrSecretKey, RequestPolicy, UnixTime};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // Client side: sign a request. Use real randomness for the 32 bytes.
//! let key = NostrSecretKey::from_nsec(
//!     "nsec1vl029mgpspedva04g90vltkh6fvh240zqtv9k0t9af8935ke9laqsnlfe5",
//! )?;
//! let body = br#"{"node":"did:nostr:...","operation_id":"op-1"}"#;
//! let request = ExpectedRequest::new("POST", "http://127.0.0.1:7070/api/v1/config/apply", Some(body));
//! let now = UnixTime::from_secs(1_764_720_000);
//! let header = key.sign_request(&request, now, &[0x42; 32])?;
//!
//! // Server side: verify it against what actually arrived.
//! let verified = verify_request(&header, &request, now, &RequestPolicy::new())?;
//! assert_eq!(verified.signer(), key.public());
//! # Ok(())
//! # }
//! ```

mod admission;
mod app_egress;
mod app_secrets;
mod backups;
mod calendar;
mod claim;
mod did;
mod directory;
mod encoding;
mod error_code;
mod event;
mod federation;
mod grant;
mod id;
mod installations;
mod lan;
mod manifest;
mod members;
mod memory;
mod origin;
mod pod_path;
mod profile;
mod request;
mod schedule;
mod schnorr;
mod secret;
mod sessions;
mod workspace;
mod zone;

pub use admission::{
    admission_notice_v1_sha256, AdmissionClaim, AdmissionFields, CheckAdmissionError,
    DirectoryMemberState, MemberState, ParseAdmissionError, ParseMemberStateError,
    ADMISSION_CLAIM_PURPOSE, ADMISSION_NOTICE_V1,
};
pub use app_egress::{
    egress_in_force, egress_offer, egress_widens, is_valid_egress_host, is_valid_lan_host,
    lan_in_force, ApplicationEgressRequest, ApplicationEgressResponse, EgressApproval,
    EgressConsented, EgressDestination, EgressDestinationError, EgressOffered, EgressTerms,
    InstallationEgressView, LanDestination, ManifestEgress, OfferedEgress, ReconsentRequest,
    ReconsentResponse, EGRESS_STATEMENT, MAX_EGRESS_DESTINATIONS, MAX_EGRESS_HOST_LEN,
    MAX_LAN_DESTINATIONS,
};
pub use app_secrets::{
    is_valid_secret_name, verify_secret_recipient, DeleteSecretRequest, ManifestSecret,
    SecretRecipientError, SecretResponse, SecretState, SecretView, SecretsResponse,
    SetSecretRequest, MAX_MANIFEST_SECRETS, MAX_SECRET_DESCRIPTION_CHARS, MAX_SECRET_NAME_LEN,
    MAX_SECRET_VALUE_BYTES, MIN_SECRET_VALUE_BYTES, SECRET_RECIPIENT_DOMAIN,
    SECRET_RECIPIENT_FRESH_SECS, SECRET_RECIPIENT_KIND,
};
pub use backups::{BackupEntryView, BackupList, DeleteBackupRequest, DeleteBackupResponse};
pub use calendar::{
    calendar_time_text, CalendarError, CalendarField, CalendarRule, CalendarSchedule, MinGap,
    MissedPolicy, Occurrences, ParseMissedPolicyError, CALENDAR_TZ_UTC, MAX_CALENDAR_TEXT_BYTES,
    MAX_CALENDAR_TIME, MIN_CALENDAR_GAP_SECS, MISSED_COUNT_CAP, MISSED_GRACE_SECS,
};
pub use claim::{CheckClaimError, ClaimBody, ClaimFields, ParseClaimError, CLAIM_BODY_VERSION};
pub use did::{DidNostr, ParseDidError};
pub use directory::DirectoryAppKey;
pub use error_code::{ErrorCode, ASK_THE_OPERATOR};
pub use event::{ParseEventError, SignedEvent, UnsignedEvent};
pub use federation::{
    federation_content_encoded_len, federation_content_fits, is_receipted_kind, is_valid_relay_url,
    AddPeerRequest, FederationDirection, FederationMessageList, FederationPeerView,
    FederationRumor, InboxMessageView, OutboxMessageView, OutboxState, ParseDirectionError,
    PeerList, PeerState, ReleaseHoldRequest, ReleaseHoldResponse, SendFederationMessageRequest,
    WithdrawPeerRequest, DEFAULT_FEDERATION_KIND, FEDERATION_RECEIPT_CONTENT,
    FEDERATION_RECEIPT_KIND, MAX_FEDERATION_CONTENT_BYTES, MAX_PEER_ALLOWED_KINDS,
    NIP59_GIFT_WRAP_KIND, NIP59_SEAL_KIND,
};
pub use grant::{render_container, render_offered, OfferedContainer, OfferedGrant};
pub use id::{
    ChallengeId, EventId, InvitationId, OperationId, ParseIdError, Revision, Sha256Digest,
    UnixTime, OPERATION_ID_MAX_LEN,
};
pub use installations::{
    ApplicationActionRequest, ApplicationId, ApplicationList, ApplicationState,
    ApplicationStateResponse, ApplicationView, ApproveApplicationRequest,
    ApproveApplicationResponse, Catalogue, CatalogueEntry, CleanupRequest, CleanupResponse,
    ConsentRequest, ConsentResponse, CreateInstallationRequest, CreateInstallationResponse,
    EnforcementParts, GrantState, InstallationActionRequest, InstallationId, InstallationList,
    InstallationState, InstallationView, JobCounts, JobId, JobList, JobOutcome, JobState, JobView,
    KeyReason, KeyStatus, KeysPart, LeaseState, ResumeInstallationResponse, RunRequest,
    RunResponse, ScheduleAction, ScheduleRequest, ScheduleResponse, ScheduleView, WithdrawResponse,
    WorkPart, WorkspaceGrant, WorkspaceSlotState, WorkspaceView,
};
pub use lan::{
    first_overlap, is_never_reachable, is_private_space, lan_address_allowed, lan_literal_allowed,
    parse_host_addresses, parse_lan_cidrs, Cidr, LanCidrError, HOST_ADDRESSES_ENV, MAX_LAN_CIDRS,
};
pub use manifest::{
    valid_tool_name, AclMode, ContainerGrant, ContainerPath, ContainerPathError, ImageId,
    JobCeilings, JobLimits, Manifest, ManifestError, ManifestLimits, ManifestProfile, ManifestRule,
    ManifestSchedule, MilliCpus, ParseImageIdError, ParseNameError, PodMethod, ValidManifest,
    WorkspaceMode, MAX_CONTAINERS, MAX_LABEL_CHARS, MAX_MANIFEST_SCHEDULE_INTERVAL_SECS,
    MEMORY_STEP_BYTES, MIN_MEMORY_BYTES, MIN_TIMEOUT_SECS,
};
pub use members::{
    ArchiveResponse, Enforcement, MemberActionRequest, MemberView, ParseRemovalArchiveError,
    RemovalArchive, RemoveRequest, RemoveResponse, ResumeResponse, SuspendResponse,
};
pub use memory::{
    fit_memory_answer, is_memory_kind, is_valid_memory_namespace, MemoryAccess, MemoryAnswer,
    MemoryAnswerStatus, MemoryGrantError, MemoryGrantList, MemoryGrantRequest,
    MemoryGrantRevocation, MemoryGrantRevokeRequest, MemoryGrantState, MemoryGrantView, MemoryOp,
    MemoryOperation, MemoryRequestBody, MemoryRequestEnvelope, MemoryRequestError, MemoryResult,
    RemoteMemoryQueued, RemoteMemoryRequest, RemoteMemoryState, RemoteMemoryView,
    DEFAULT_MEMORY_SEARCH_LIMIT, MAX_MEMORY_AUTHORIZATION_BYTES, MAX_MEMORY_GRANTS_PER_MEMBER,
    MAX_MEMORY_GRANT_LIST, MAX_MEMORY_GRANT_NAMESPACES, MAX_MEMORY_GRANT_SECS,
    MAX_MEMORY_KEY_BYTES, MAX_MEMORY_NAMESPACE_BYTES, MAX_MEMORY_QUERY_BYTES,
    MAX_MEMORY_REQUEST_BODY_BYTES, MAX_MEMORY_SEARCH_LIMIT, MAX_MEMORY_SNIPPET_CHARS,
    MAX_MEMORY_VALUE_BYTES, MEMORY_ANSWER_KIND, MEMORY_FEDERATED_PATH, MEMORY_REMOTE_ANSWERED_SECS,
    MEMORY_REMOTE_PENDING_SECS, MEMORY_REQUEST_KIND, MEMORY_WIRE_VERSION,
};
pub use origin::{
    check_browser_origins, check_https_origin, BrowserOriginsError, HttpsOriginError,
    MAX_BROWSER_ORIGINS,
};
pub use pod_path::{is_acl_path, is_valid_pod_query, ParsePodPathError, PodPath};
pub use profile::{
    card_names_owner, profile_acl, profile_card, profile_card_path, profile_owner, profile_webid,
    PROFILE_CARD_RELATIVE, PROFILE_CONTENT_TYPE, PROFILE_MAX_BYTES,
};
pub use request::{
    verify_request, verify_request_without_body, BodyUncheckedRequest, ExpectedRequest,
    RequestPolicy, RequestPolicyError, RequestTarget, UnverifiedRequest, VerifiedRequest,
    VerifyRequestError, HTTP_AUTH_KIND,
};
pub use schedule::{
    check_schedule_secs, EndedPeriods, Schedule, ScheduleError, MAX_SCHEDULE_SECS,
    MIN_SCHEDULE_SECS,
};
pub use secret::{NostrSecretKey, ParseKeyError, SignError};
pub use sessions::{
    clamp_term_size, format_browser_ws_protocols, is_valid_attach_ticket, is_valid_session_name,
    parse_browser_ws_ticket, ws, AttachControl, AttachRequest, AttachTicketResponse,
    ATTACH_TICKET_HEADER, ATTACH_WS_SUBPROTOCOL, ATTACH_WS_TICKET_PREFIX,
    BROWSER_SESSION_ORIGIN_HEADER, DEFAULT_SESSION_NAME, DEFAULT_TERM_COLS, DEFAULT_TERM_ROWS,
    MAX_SESSION_NAME_LEN, MAX_TERM_DIM, MAX_WS_PAYLOAD_BYTES,
};
pub use workspace::{
    release_reason_is_valid, MarkerView, QuarantineView, ReinstateSlotRequest,
    ReinstateSlotResponse, ReleaseWorkspaceRequest, SlotEntry, SlotListResponse, SlotRunnerView,
    WipeBlockedEntry, WipeWorkspaceRequest, WipeWorkspaceResponse, MAX_RELEASE_REASON_CHARS,
};

/// The version of the signed-request profile [`verify_request`] enforces and
/// [`NostrSecretKey::sign_request`] and
/// [`NostrSecretKey::sign_request_with_nonce`] produce. The `nonce` tag is
/// outside the profile, which ignores tags it does not name.
pub const REQUEST_PROFILE_VERSION: u32 = 1;

/// Compiles and runs the README example as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
