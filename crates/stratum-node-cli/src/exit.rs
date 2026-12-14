//! The process exit codes of `stratum`, stable across releases.
//!
//! | Code | Meaning |
//! |---|---|
//! | 0 | Success; for `status`, the node is `ready` |
//! | 1 | Local failure: a key, token or resume file, the clock, or writing output |
//! | 2 | The node could not be reached, or `attach`'s terminal stream was cut |
//! | 3 | `status`: the node is `unconfigured` |
//! | 4 | `status`: the node is `degraded` |
//! | 5 | The node sent a response that does not follow the API contract |
//! | 6 | Changes were previewed but not applied: no confirmation |
//! | 7 | A local check refused the node's answer (claim body, manifest signature, admission notice, probe, an offered grant the manifest does not render), a profile card that does not name its owner, or an ACL that would give an application `Control` |
//! | 8 | A bounded wait ran out: `join` (the pod was not provisioned within `--wait-secs`), `member suspend --wait` (the suspension was not yet enforced) or `memory remote search`/`retrieve` (no answer within `--wait-secs`; `memory remote show` reads it later) |
//! | 9 | `export`: the archive was written, but an entry changed, vanished or was skipped during the walk |
//! | 10 | Server error `bad_request` |
//! | 11 | Server error `unauthorized` |
//! | 12 | Server error `forbidden` |
//! | 13 | Server error `not_found` |
//! | 14 | Server error `conflict` |
//! | 15 | Server error `payload_too_large` |
//! | 16 | Server error `unsupported_media_type` |
//! | 17 | Server error `invalid`, or a preview that reports validation errors |
//! | 18 | Server error `too_many_challenges` |
//! | 19 | Server error `backup_refused` |
//! | 20 | Server error `internal` |
//! | 21 | A server error code this client does not know |
//! | 22 | Server error `request_timeout` |
//! | 23 | Server error `capacity_exhausted` |
//! | 24 | Server error `invitation_refused` |
//! | 25 | Server error `invitations_disabled` |
//! | 26 | Server error `gate_unavailable` |
//! | 27 | Server error `too_many_requests` |
//! | 28 | Server error `misdirected_request` |
//! | 29 | Server error `method_not_allowed` |
//! | 30 | Server error `insufficient_storage` |
//! | 31 | `precondition_failed`: a conditional pod write found another version |
//! | 32 | Server error `bad_gateway` (the gate got no valid answer upstream) |
//! | 33 | Server error `gateway_timeout` (the gate's upstream did not answer in time) |
//! | 34 | Server error `suspended` (the administrator suspended the membership the request depends on) |
//! | 35 | Server error `archive_required` (`member remove` needs an archive from the current suspension) |
//! | 36 | Server error `pod_data_present` (the key's earlier pod data has not been purged) |
//! | 38 | Server error `pod_unavailable` (the pod server cannot be reached, or the node has no pods) |
//! | 39 | Server error `workspace_unavailable` (an installation asked for a workspace and the node has no slots, or none free) |
//! | 40 | Server error `application_unavailable` (the application is not `approved`) |
//! | 41 | Server error `image_absent` or `image_has_volumes` (approval found the image missing from the tenant daemon, or declaring a volume) |
//! | 42 | `app install`: a container's ACL did not read back as written, or consent was refused (by the node, or because the installation stopped being `pending_consent`); consent was not sent or not recorded, and what was written was removed |
//! | 43 | `app withdraw` or `app cleanup`: the grant's ACL cleanup is still pending for at least one container |
//! | 44 | An ACL the client would have to rewrite holds a statement it does not evaluate; nothing was written to that ACL |
//! | 45 | Server error `runner_unavailable`: the node's runner could not be reached or refused. An approval stored nothing; a consent may have been recorded, and the client says which. |
//! | 46 | Server error `signer_unavailable` (the node committed an installation's create or consent, but the signer has not yet made or enabled its key; a rerun of the install, or `app list`, finishes a create, and the node itself finishes a consent) |
//! | 47 | Server error `workspace_present` (the key's earlier workspace has not been wiped) |
//! | 48 | Server error `workspace_in_use` (a container of the slot's owner, or one mounting the slot, still exists) |
//! | 49 | Server error `workspace_wipe_incomplete` (the wipe stopped at an entry it could not remove; each blocked entry is printed) |
//! | 50 | Server error `workspace_mismatch` (a slot's marker or filesystem is not what the request expects; the slot is quarantined) |
//! | 51 | `guide check` or `guide apply`: the proposal or plan file was refused by a local check (an unknown member, an unknown, reserved or repeated field, a value of the wrong type or with the shape of a secret, a plan changed after it was written); nothing about it was sent |
//! | 52 | `guide apply`: the plan is stale (the node or its configuration is not what the plan was checked against); nothing was applied |
//! | 53 | `memory remote`: the granting node answered `refused` (no live grant for this key, grantor and namespace, the grantor is not active, or the signed request did not verify; the granting node does not say which) |
//! | 54 | `memory remote`: the granting node answered `stale` (the signed request was more than 60 seconds old or ahead when it arrived: clocks apart, or a node offline) |
//! | 55 | `memory remote`: the granting node answered `busy` (more than 30 requests a minute on the grant) |
//! | 56 | `memory remote`: the granting node answered `unavailable` (the grantor's memory could not be read) |
//! | 57 | `memory remote`: no answer arrived within 120 seconds of sending; a later one is dropped |
//! | 58 | Server error `schedule_too_frequent` or `schedule_fixed`: the schedule runs more often than the node or the application allows, the installation has no calendar schedule to change, or the application allows only the `skip` policy; nothing was stored |
//! | 59 | Server error `member_limit`: the member already holds the most installations the node allows (`limits.installations_per_tenant`); nothing was stored |
//! | 60 | Server error `no_capacity`: `steward invite` found no free capacity (every slot is held by a member or promised to an outstanding invitation); nothing was stored |
//! | 61 | Server error `self_invitation`: `steward invite` named the steward's own key; nothing was stored |
//! | 62 | Server error `subject_removed`: `steward invite` named a key whose membership the administrator ended (removed or cancelled); only the administrator can invite it again; nothing was stored |
//! | 63 | Server error `subject_is_member`: `steward invite` named a key that is a member already; nothing was stored |
//! | 64 | Invalid command line, a calendar schedule the parser refuses included: nothing was sent |
//! | 65 | `app secret`: the secret was refused, locally (the node's signature over its secret recipient does not verify, or the name is not declared) or by the node (`secret_undeclared`, `secret_invalid`, `secret_stale`); nothing was stored |
//! | 66 | `app secret list`: a secret the application requires has no value (`unset` or `missing`) |
//! | 67 | Server error `terms_changed`, or the client's own check of the egress terms: the node's hash is not the hash of the terms it sent, or it offers a destination or secret name the application's manifest does not declare, or the terms moved between the offer and the consent; nothing was consented |
//! | 68 | `app egress`: the member consented to destinations and none is in force now (the node's switch is off, the approval was withdrawn, or the manifest no longer lists them) |
//! | 69 | `vault push`, `vault pull`, `vault sync` or `vault repair`: the command completed, but something needs the member's eye: a conflict was kept (both versions are kept in the folder and the pod), a file could not be synced and was skipped (a link, a file over the limit, an unreadable file or folder), a path could not be applied, or `repair` could not rewrite a blob from the folder |
//! | 70 | `vault push`, `vault pull`, `vault sync` or `vault repair`: another vault command is running on the same folder (it holds the folder's lock); nothing was changed, and the command is safe to run again when the other has finished. `vault status` takes no lock and never exits 70 |
//!
//! Code 37 is unassigned. An earlier pre-release gave it to `lease_expired`,
//! when that was only the gate's log name for a decision. `lease_expired` is
//! now the pod proxy's 503 to a job, one of the [`JOB_ONLY_CODES`] no person
//! meets, and like them exits 21 if it ever reaches the client.

/// `guide check` or `guide apply`: a local check refused the proposal or
/// plan file, and nothing about it was sent to the node.
pub const GUIDE_REFUSED: u8 = 51;
/// `guide apply`: the plan is stale, because the node or its configuration
/// is not what the plan was checked against; nothing was applied.
pub const PLAN_STALE: u8 = 52;
/// Success. For `status`, the node is `ready`.
pub const OK: u8 = 0;
/// A local failure: a key, token or resume file, the clock, or output.
pub const FAILURE: u8 = 1;
/// The node could not be reached, or `attach`'s terminal stream was cut:
/// it ended without a WebSocket Close frame or a clean TLS close.
pub const UNREACHABLE: u8 = 2;
/// `status`: the node is `unconfigured`.
pub const UNCONFIGURED: u8 = 3;
/// `status`: the node is `degraded`.
pub const DEGRADED: u8 = 4;
/// The node's response does not follow the API contract.
pub const PROTOCOL: u8 = 5;
/// Changes were previewed but not applied because nothing confirmed them.
pub const NOT_CONFIRMED: u8 = 6;
/// A local check refused the node's answer (including an offered grant the
/// manifest does not render), or the client refused to write an ACL that
/// would give an application `Control`.
pub const REFUSED: u8 = 7;
/// A bounded wait ran out. For `join`, the pod was not provisioned within
/// the wait; rerun `join` to continue. For `member suspend --wait`, the
/// suspension is still `enforcing`; `member show` reports when it is
/// `enforced`. For `memory remote search` or `retrieve`, no answer arrived
/// within `--wait-secs`; `memory remote show` reads it later.
pub const TIMED_OUT: u8 = 8;
/// `export`: the archive and manifest were written, but at least one entry
/// changed, vanished or was skipped during the walk; the manifest lists
/// them.
pub const EXPORT_INCOMPLETE: u8 = 9;
/// Server error `bad_request` (HTTP 400).
pub const BAD_REQUEST: u8 = 10;
/// Server error `unauthorized` (HTTP 401).
pub const UNAUTHORIZED: u8 = 11;
/// Server error `forbidden` (HTTP 403).
pub const FORBIDDEN: u8 = 12;
/// Server error `not_found` (HTTP 404).
pub const NOT_FOUND: u8 = 13;
/// Server error `conflict` (HTTP 409): stale revision, already bound or
/// operation conflict.
pub const CONFLICT: u8 = 14;
/// Server error `payload_too_large` (HTTP 413).
pub const PAYLOAD_TOO_LARGE: u8 = 15;
/// Server error `unsupported_media_type` (HTTP 415).
pub const UNSUPPORTED_MEDIA_TYPE: u8 = 16;
/// Server error `invalid`, or a preview with validation errors. The node
/// sends it with HTTP 422 on the configuration routes and with HTTP 400 for
/// an application's manifest (with `error.field` naming the member); the
/// exit code follows the code, not the status.
pub const INVALID: u8 = 17;
/// Server error `too_many_challenges` (HTTP 429).
pub const TOO_MANY_CHALLENGES: u8 = 18;
/// Server error `backup_refused` (HTTP 409): no backup recipient configured.
pub const BACKUP_REFUSED: u8 = 19;
/// Server error `internal` (HTTP 500).
pub const INTERNAL: u8 = 20;
/// A server error code this client does not know.
pub const UNKNOWN_SERVER_ERROR: u8 = 21;
/// Server error `request_timeout` (HTTP 408): the node gave up waiting for
/// the request to arrive.
pub const REQUEST_TIMEOUT: u8 = 22;
/// Server error `capacity_exhausted` (HTTP 409): every tenant slot is
/// taken; the invitation is still `issued`.
pub const CAPACITY_EXHAUSTED: u8 = 23;
/// Server error `invitation_refused` (HTTP 403): the invitation is unknown,
/// expired, revoked, used or for another identity.
pub const INVITATION_REFUSED: u8 = 24;
/// Server error `invitations_disabled` (HTTP 403):
/// `membership.invitations_enabled` is off.
pub const INVITATIONS_DISABLED: u8 = 25;
/// Server error `gate_unavailable` (HTTP 503). From the node's API: the gate
/// could not be paused and drained for a backup. From the gate: pod writes
/// are paused for a backup or archive, or the gate has not heard from the
/// node's controller in time (its directory lease ran out). The gate
/// forwarded nothing, so the request can be retried shortly.
pub const GATE_UNAVAILABLE: u8 = 26;
/// Server error `too_many_requests` (HTTP 429): over the admission rate
/// limit.
pub const TOO_MANY_REQUESTS: u8 = 27;
/// Server error `misdirected_request` (HTTP 421): `Host` is not the node's
/// canonical authority, so `--origin` is wrong.
pub const MISDIRECTED_REQUEST: u8 = 28;
/// Server error `method_not_allowed` (HTTP 405), including a `DELETE` of
/// the root ACL.
pub const METHOD_NOT_ALLOWED: u8 = 29;
/// Server error `insufficient_storage` (HTTP 507): the pod volume is low
/// and writes are stopped.
pub const INSUFFICIENT_STORAGE: u8 = 30;
/// `precondition_failed` (HTTP 412): `--if-match` named another version,
/// or `--create-only` found the resource already there.
pub const PRECONDITION_FAILED: u8 = 31;
/// Server error `bad_gateway` (HTTP 502): the gate got no valid answer
/// from the pod server or the controller.
pub const BAD_GATEWAY: u8 = 32;
/// Server error `gateway_timeout` (HTTP 504): the pod server or the
/// controller did not answer the gate in time. A write may or may not have
/// happened; read before writing again.
pub const GATEWAY_TIMEOUT: u8 = 33;
/// Server error `suspended` (HTTP 403): the administrator has suspended the
/// membership the request depends on, the caller's own or the pod owner's.
/// Signed requests by or to a suspended member are refused until the
/// administrator resumes it; an existing public profile stays readable.
pub const SUSPENDED: u8 = 34;
/// Server error `archive_required` (HTTP 409): `member remove` needs an
/// archive taken during the member's current suspension. Run
/// `member archive` first, or waive it with `--no-archive`.
pub const ARCHIVE_REQUIRED: u8 = 35;
/// Server error `pod_data_present` (HTTP 409): an invitation or redemption
/// for a removed or cancelled key whose earlier pod data has not been
/// purged yet.
pub const POD_DATA_PRESENT: u8 = 36;
/// Server error `pod_unavailable` (HTTP 503): the pod server could not be
/// reached or broke off (from the gate), or the node runs without pods or
/// has no canonical origin yet (from the controller).
pub const POD_UNAVAILABLE: u8 = 38;
/// Server error `workspace_unavailable` (HTTP 409): the installation asked
/// for a workspace and the node has no slot for it: it has no slots at all,
/// or none is free.
pub const WORKSPACE_UNAVAILABLE: u8 = 39;
/// Server error `application_unavailable` (HTTP 409): the application is
/// withdrawn or disabled, so it cannot be installed.
pub const APPLICATION_UNAVAILABLE: u8 = 40;
/// Server error `image_absent` or `image_has_volumes` (HTTP 409): approval
/// found the manifest's image ID missing from the tenant daemon, or found
/// that the image declares a volume.
pub const IMAGE_REFUSED: u8 = 41;
/// `app install` did not complete its consent: a container's ACL did not
/// read back as written, the installation stopped being `pending_consent`
/// before a write, or the node refused the consent. Consent was not sent,
/// or not recorded, and the client removed what it had written (the error
/// lists anything it could not remove).
pub const GRANT_NOT_CONFIRMED: u8 = 42;
/// `app withdraw` or `app cleanup`: the withdrawn grant's ACL cleanup is
/// still pending for at least one container; run `stratum app cleanup`
/// again.
pub const CLEANUP_PENDING: u8 = 43;
/// An ACL the client would have to rewrite holds a statement it does not
/// evaluate (an `acl:agentGroup`, an `acl:origin`, an agent class other than
/// `foaf:Agent`, an unknown predicate or type, an ACL that is not Turtle);
/// nothing was written to that ACL.
pub const ACL_NOT_EVALUATED: u8 = 44;
/// Server error `runner_unavailable` (HTTP 503): the node's runner could
/// not be reached or refused. An approval stored nothing. A consent that
/// asks for a workspace may have been recorded before the runner was
/// needed: `app install` reads the installation and says which. A wipe may
/// still be running: send the same request again.
pub const RUNNER_UNAVAILABLE: u8 = 45;
/// Server error `signer_unavailable` (HTTP 503): the node committed an
/// installation's create or consent, but the signer did not finish its step
/// (making the application key, or confirming it enabled). The commit
/// stays. After a create, `app install` again with the same
/// `--operation-id`, or `app list`, finishes it (and so does the node's
/// next start); after a consent the node's key sync keeps trying, and
/// `app show` reports when the installation is `active`.
pub const SIGNER_UNAVAILABLE: u8 = 46;
/// Server error `workspace_present` (HTTP 409): an invitation or redemption
/// for a key whose earlier workspace slot has not been wiped yet.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::exit;
///
/// assert_eq!(exit::for_server_code("workspace_present"), exit::WORKSPACE_PRESENT);
/// assert_eq!(exit::WORKSPACE_PRESENT, 47);
/// ```
pub const WORKSPACE_PRESENT: u8 = 47;
/// Server error `workspace_in_use` (HTTP 409): a wipe was refused because a
/// container of the slot's owner, or a container mounting the slot, still
/// exists. Nothing was deleted.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::exit;
///
/// assert_eq!(exit::for_server_code("workspace_in_use"), exit::WORKSPACE_IN_USE);
/// assert_eq!(exit::WORKSPACE_IN_USE, 48);
/// ```
pub const WORKSPACE_IN_USE: u8 = 48;
/// Server error `workspace_wipe_incomplete` (HTTP 409): the wipe stopped at
/// an entry it could not remove. The slot keeps its state; the error's
/// details name each blocked entry as `path: reason`.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::exit;
///
/// assert_eq!(
///     exit::for_server_code("workspace_wipe_incomplete"),
///     exit::WORKSPACE_WIPE_INCOMPLETE
/// );
/// assert_eq!(exit::WORKSPACE_WIPE_INCOMPLETE, 49);
/// ```
pub const WORKSPACE_WIPE_INCOMPLETE: u8 = 49;
/// Server error `workspace_mismatch` (HTTP 409): a slot's marker or
/// filesystem is not what the request expects. The node quarantines the
/// slot; `stratum workspace list` shows why.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::exit;
///
/// assert_eq!(exit::for_server_code("workspace_mismatch"), exit::WORKSPACE_MISMATCH);
/// assert_eq!(exit::WORKSPACE_MISMATCH, 50);
/// ```
pub const WORKSPACE_MISMATCH: u8 = 50;
/// `memory remote`: the granting node answered `refused`. A missing,
/// revoked or expired grant, a grantor who is not `active`, a namespace not
/// granted and a request that did not verify all give this one answer.
pub const MEMORY_REFUSED: u8 = 53;
/// `memory remote`: the granting node answered `stale`: the signed request
/// was more than 60 seconds old or ahead of its clock when it arrived.
pub const MEMORY_STALE: u8 = 54;
/// `memory remote`: the granting node answered `busy`: more than 30
/// requests a minute on the grant.
pub const MEMORY_BUSY: u8 = 55;
/// `memory remote`: the granting node answered `unavailable`: the
/// grantor's memory could not be read.
pub const MEMORY_UNAVAILABLE: u8 = 56;
/// `memory remote`: no answer arrived within 120 seconds of sending, so the
/// asking node marked the request `expired`; a later answer is dropped.
pub const MEMORY_EXPIRED: u8 = 57;
/// Server error `schedule_too_frequent` or `schedule_fixed` (HTTP 409): the
/// schedule asked for runs more often than the node or the application
/// allows; or the installation has no calendar schedule to change; or the
/// application's manifest allows only the `skip` policy. Nothing was
/// stored.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::exit;
///
/// assert_eq!(exit::for_server_code("schedule_too_frequent"), exit::SCHEDULE_REFUSED);
/// assert_eq!(exit::for_server_code("schedule_fixed"), exit::SCHEDULE_REFUSED);
/// assert_eq!(exit::SCHEDULE_REFUSED, 58);
/// ```
pub const SCHEDULE_REFUSED: u8 = 58;
/// Server error `member_limit` (HTTP 409): the member already holds
/// `limits.installations_per_tenant` installations that are active or
/// waiting for consent. Nothing was stored.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::exit;
///
/// assert_eq!(exit::for_server_code("member_limit"), exit::MEMBER_LIMIT);
/// assert_eq!(exit::MEMBER_LIMIT, 59);
/// ```
pub const MEMBER_LIMIT: u8 = 59;

/// Server error `no_capacity` (HTTP 409, forum tier): a steward's
/// invitation would leave no free capacity, the members holding a slot and
/// the outstanding invitations already filling `membership.max_tenants`;
/// nothing was stored.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::exit;
///
/// assert_eq!(exit::for_server_code("no_capacity"), exit::NO_CAPACITY);
/// assert_eq!(exit::NO_CAPACITY, 60);
/// ```
pub const NO_CAPACITY: u8 = 60;

/// Server error `self_invitation` (HTTP 403, forum tier): `steward invite`
/// named the steward's own key; nothing was stored.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::exit;
///
/// assert_eq!(exit::for_server_code("self_invitation"), exit::SELF_INVITATION);
/// assert_eq!(exit::SELF_INVITATION, 61);
/// ```
pub const SELF_INVITATION: u8 = 61;

/// Server error `subject_removed` (HTTP 409, forum tier): `steward invite`
/// named a key whose membership the administrator ended (removed or
/// cancelled); only the administrator can invite it again. Nothing was
/// stored.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::exit;
///
/// assert_eq!(exit::for_server_code("subject_removed"), exit::SUBJECT_REMOVED);
/// assert_eq!(exit::SUBJECT_REMOVED, 62);
/// ```
pub const SUBJECT_REMOVED: u8 = 62;

/// Server error `subject_is_member` (HTTP 409, forum tier): `steward
/// invite` named a key that is a member of the node already; nothing was
/// stored.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::exit;
///
/// assert_eq!(exit::for_server_code("subject_is_member"), exit::SUBJECT_IS_MEMBER);
/// assert_eq!(exit::SUBJECT_IS_MEMBER, 63);
/// ```
pub const SUBJECT_IS_MEMBER: u8 = 63;
/// The command line could not be parsed, or names a calendar schedule the
/// parser refuses; nothing was sent.
pub const USAGE: u8 = 64;
/// `app secret`: a secret was refused, by a local check (the node's
/// signature over its secret recipient did not verify, or the name is not
/// one the application declares) or by the node (`secret_undeclared`,
/// `secret_invalid` or `secret_stale`). Nothing was stored.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::exit;
///
/// assert_eq!(exit::for_server_code("secret_invalid"), exit::SECRET_REFUSED);
/// assert_eq!(exit::for_server_code("secret_undeclared"), exit::SECRET_REFUSED);
/// assert_eq!(exit::for_server_code("secret_stale"), exit::SECRET_REFUSED);
/// assert_eq!(exit::SECRET_REFUSED, 65);
/// ```
pub const SECRET_REFUSED: u8 = 65;
/// Egress terms that cannot be consented to: `terms_changed` from the node
/// (the terms moved, or the consent named none), or the client's own check
/// found the node's hash is not the hash of the terms it sent, or a
/// destination or secret name the manifest does not declare. Nothing was
/// consented; the terms are read again with `stratum app egress`.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::exit;
///
/// assert_eq!(exit::for_server_code("terms_changed"), exit::TERMS_CHANGED);
/// assert_eq!(exit::TERMS_CHANGED, 67);
/// ```
pub const TERMS_CHANGED: u8 = 67;
/// `app egress`: the member consented to destinations and none is in force
/// now. The list was printed.
pub const EGRESS_DISABLED: u8 = 68;
/// `app secret list`: a secret the application requires has no value,
/// because it was never set, it was deleted, or it was lost (a restore
/// carries no secret values). The list was printed.
pub const SECRET_MISSING: u8 = 66;
/// `vault push`, `vault pull`, `vault sync`, `vault repair`: the command
/// completed, but a conflict was kept, a file was skipped, a path could not
/// be applied, or a blob could not be repaired from the folder. The report
/// says which.
pub const VAULT_ATTENTION: u8 = 69;
/// `vault push`, `vault pull`, `vault sync`, `vault repair`: another vault
/// command that changes things is running on the same folder and holds its
/// lock. Nothing was changed, so a script may wait and run the command
/// again.
pub const VAULT_BUSY: u8 = 70;

/// The server error codes no person meets, which therefore have no exit code
/// of their own and fall to [`UNKNOWN_SERVER_ERROR`] (21) if they ever reach
/// the client.
///
/// `busy` is also the controller's 503 to a session request while the node has
/// only just started; `stratum attach` waits that out, and only if it never
/// clears does `busy` reach the person, as exit 21 with the node's message.
///
/// The first ten are the answers a job sees on its lease socket: the pod
/// proxy's own refusals (`lease_revoked`, `outside_grant`, `lease_starting`,
/// `lease_expired`, `busy`, `pod_auth_refused`) and the signer's refusals the
/// proxy relays (`key_disabled`, `no_window`, `outside_pod`,
/// `payload_rule`). The last two are the runner's refusals, which only the
/// controller sees (`container_identity_conflict`, `create_expired`). No
/// route a person calls answers any of them: a person signs with their own
/// key, never through a lease.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::exit;
///
/// for code in exit::JOB_ONLY_CODES {
///     assert_eq!(exit::for_server_code(code), exit::UNKNOWN_SERVER_ERROR);
/// }
/// ```
pub const JOB_ONLY_CODES: [&str; 12] = [
    "lease_revoked",
    "outside_grant",
    "lease_starting",
    "lease_expired",
    "busy",
    "pod_auth_refused",
    "key_disabled",
    "no_window",
    "outside_pod",
    "payload_rule",
    "container_identity_conflict",
    "create_expired",
];

/// Returns the exit code for a server error code from the API contract.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::exit;
///
/// assert_eq!(exit::for_server_code("conflict"), exit::CONFLICT);
/// assert_eq!(exit::for_server_code("request_timeout"), exit::REQUEST_TIMEOUT);
/// assert_eq!(exit::for_server_code("capacity_exhausted"), exit::CAPACITY_EXHAUSTED);
/// assert_eq!(exit::for_server_code("suspended"), exit::SUSPENDED);
/// assert_eq!(exit::for_server_code("pod_unavailable"), exit::POD_UNAVAILABLE);
/// assert_eq!(exit::for_server_code("image_has_volumes"), exit::IMAGE_REFUSED);
/// assert_eq!(exit::for_server_code("runner_unavailable"), exit::RUNNER_UNAVAILABLE);
/// assert_eq!(exit::for_server_code("signer_unavailable"), exit::SIGNER_UNAVAILABLE);
/// assert_eq!(exit::for_server_code("workspace_present"), exit::WORKSPACE_PRESENT);
/// assert_eq!(exit::for_server_code("workspace_in_use"), exit::WORKSPACE_IN_USE);
/// assert_eq!(
///     exit::for_server_code("workspace_wipe_incomplete"),
///     exit::WORKSPACE_WIPE_INCOMPLETE
/// );
/// assert_eq!(exit::for_server_code("workspace_mismatch"), exit::WORKSPACE_MISMATCH);
/// assert_eq!(exit::for_server_code("something_new"), exit::UNKNOWN_SERVER_ERROR);
/// // `lease_expired` is the pod proxy's answer to a job; no person meets it.
/// assert_eq!(exit::for_server_code("lease_expired"), exit::UNKNOWN_SERVER_ERROR);
/// ```
pub fn for_server_code(code: &str) -> u8 {
    match code {
        "bad_request" => BAD_REQUEST,
        "unauthorized" => UNAUTHORIZED,
        "forbidden" | "app_forbidden" => FORBIDDEN,
        "not_found" => NOT_FOUND,
        "conflict" => CONFLICT,
        "payload_too_large" => PAYLOAD_TOO_LARGE,
        "unsupported_media_type" => UNSUPPORTED_MEDIA_TYPE,
        "invalid" => INVALID,
        "too_many_challenges" => TOO_MANY_CHALLENGES,
        "backup_refused" => BACKUP_REFUSED,
        "internal" => INTERNAL,
        "request_timeout" => REQUEST_TIMEOUT,
        "capacity_exhausted" => CAPACITY_EXHAUSTED,
        "invitation_refused" => INVITATION_REFUSED,
        "invitations_disabled" => INVITATIONS_DISABLED,
        "gate_unavailable" => GATE_UNAVAILABLE,
        "too_many_requests" | "rate_limited" => TOO_MANY_REQUESTS,
        "misdirected_request" => MISDIRECTED_REQUEST,
        "method_not_allowed" => METHOD_NOT_ALLOWED,
        "insufficient_storage" => INSUFFICIENT_STORAGE,
        "precondition_failed" => PRECONDITION_FAILED,
        "bad_gateway" => BAD_GATEWAY,
        "gateway_timeout" => GATEWAY_TIMEOUT,
        "suspended" => SUSPENDED,
        "archive_required" => ARCHIVE_REQUIRED,
        "pod_data_present" => POD_DATA_PRESENT,
        "pod_unavailable" => POD_UNAVAILABLE,
        "workspace_unavailable" => WORKSPACE_UNAVAILABLE,
        "application_unavailable" => APPLICATION_UNAVAILABLE,
        "image_absent" | "image_has_volumes" => IMAGE_REFUSED,
        "runner_unavailable" => RUNNER_UNAVAILABLE,
        "signer_unavailable" => SIGNER_UNAVAILABLE,
        "workspace_present" => WORKSPACE_PRESENT,
        "workspace_in_use" => WORKSPACE_IN_USE,
        "workspace_wipe_incomplete" => WORKSPACE_WIPE_INCOMPLETE,
        "workspace_mismatch" => WORKSPACE_MISMATCH,
        "schedule_too_frequent" | "schedule_fixed" => SCHEDULE_REFUSED,
        "member_limit" => MEMBER_LIMIT,
        "no_capacity" => NO_CAPACITY,
        "self_invitation" => SELF_INVITATION,
        "subject_removed" => SUBJECT_REMOVED,
        "subject_is_member" => SUBJECT_IS_MEMBER,
        "secret_undeclared" | "secret_invalid" | "secret_stale" => SECRET_REFUSED,
        "terms_changed" => TERMS_CHANGED,
        _ => UNKNOWN_SERVER_ERROR,
    }
}
