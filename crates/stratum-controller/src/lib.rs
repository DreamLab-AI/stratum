//! The Stratum node controller, `stratumd`.
//!
//! This internal crate composes `stratum-node-core` (signed requests, claim
//! bodies), `stratum-node-config` (schema, preview, public hash),
//! `stratum-store` (the authoritative SQLite state) and `stratum-signer`
//! (node key custody) into a loopback HTTP API, a setup page and three
//! offline commands. The `stratumd` binary is a thin `clap` front end over
//! [`start`], [`restore_with_pods`], [`verify_restore_with_pods`],
//! [`PurgeRun`], [`verify_archive`] and [`audit_verify`].
//!
//! # Nodes with pods (Step 2)
//!
//! [`ServeOptions::with_pods`] (`stratumd serve --run-dir --control-dir
//! --pod-upstream --pod-data-dir`, all four or none) runs the node with
//! pods. Without it the node behaves exactly as in Step 1: no sockets, no
//! pod calls, `/readyz` reports `"pod": null`, and backups have the Step 1
//! format.
//!
//! | Place | Content |
//! |---|---|
//! | `<run-dir>/tenant.sock` | Mode `0600`. Serves the four admission routes (`/api/v1/admission/notice`, `redeem`, `operation`, `confirm`) and the member routes (installations, sessions, and the Step 4e memory grant routes: `/api/v1/memory/grants`, `/api/v1/memory/grants/{grant_id}/revoke`, `/api/v1/memory/remote`, `/api/v1/memory/remote/{rumor_id}`), signed over `<node.canonical_origin><path>`; 503 `pod_unavailable` while no canonical origin is set. |
//! | `<run-dir>/gate.sock` | Mode `0600`. Serves only `GET /internal/v1/directory`: a random epoch per start, an in-memory revision, an immediate answer for another epoch or a newer revision and a long poll otherwise, a 300 s lease, `pod_writes` (`open`, `paused`, `low_space`), the `provisioned`, `active` and `suspended` members each with `over_quota`, and the limits. Every request records the gate's boot identifier, `drained` and `tainted`; one gate is served at a time (see [Member lifecycle](#member-lifecycle-step-3a)). |
//! | `<control-dir>/admin-key` | The pod admin key: 32 random bytes as hex, `0600`, created only if absent, never rewritten, logged, served or backed up. A control directory inside the pod data or backup directory refuses the start. |
//! | `<control-dir>/canonical-origin` | The canonical origin and a newline, written at start and after each committed configuration that sets one. |
//!
//! The controller calls exactly two pod routes over plain HTTP:
//! `POST /_admin/provision/<lowercase pk>` with `x-pod-admin-key`, once per
//! attempt, and `GET /.well-known/nodeinfo/2.1` for `/readyz`, which is
//! `degraded` when the pod server reports open registration or a version
//! other than [`PINNED_POD_VERSION`]. `/readyz` also reports `build`: this
//! crate's version and the lock-file SHA-256 from
//! `STRATUM_BUILD_LOCK_SHA256` at build time (`null` when absent).
//!
//! The reconciler provisions every `reserved` member at start and after
//! each redemption, checks the returned pod URL is exactly
//! `<origin>/pods/<pk>/`, records the last failure, and retries with a delay
//! doubling from [`PROVISION_RETRY_BASE`] to [`PROVISION_RETRY_CAP`]. A
//! crash between the pod call and the store write is repaired by calling
//! the idempotent admin route again at the next start. A free-space monitor
//! publishes `low_space` when the pod volume falls below
//! `limits.min_pod_free_bytes`.
//!
//! The writer lock is held by each provisioning call, by member repair and
//! cancel, and by a backup or archive for its whole run; it is always taken
//! before the store lock.
//!
//! # Isolated work (Step 3b-2)
//!
//! [`PodOptions::with_work`] with a [`WorkOptions`] (`stratumd serve
//! --runner-socket --proxy-socket-dir`, both or neither, and only with the
//! four pod flags) runs isolated work. Without it nothing changes: no
//! `proxy.sock`, no runner calls, and the work workers return at once.
//!
//! | Place | Content |
//! |---|---|
//! | `<proxy-socket-dir>/proxy.sock` | Mode `0600`, alone in its directory, which must be apart from the run, control and state directories. Serves only the proxy's routes (`GET /internal/v1/leases`, `POST /internal/v1/results`); every other path is 404. |
//! | `<egress-socket-dir>/egress.sock` | Step 4f, slice 3, only with `--egress-socket-dir` (or `STRATUM_EGRESS_SOCKET_DIR`), which needs the runner and proxy flags. Mode `0600`, alone in its own directory, which must be apart from the run, control and state directories **and from the proxy's**. Serves only the egress service's one route (`POST /internal/v1/egress`); every other path is 404. Without it the node offers no egress. |
//! | `<runner-socket>` | The runner's socket, made by the runner. The controller is its only client; an unreachable runner never refuses the start and is never evidence that work stopped. |
//!
//! The administrator's application and installation routes are on the
//! loopback API; the member's installation routes are on `tenant.sock`
//! only, never on the loopback router.
//!
//! **Lock order** (never reversed): the per-owner lock, then the writer
//! lock, then the store (`Core`) lock, then the directory reservation; the
//! store lock is never held across an `.await`.
//!
//! # Member lifecycle (Step 3a)
//!
//! | Route | Does |
//! |---|---|
//! | `POST /api/v1/members/{pk}/suspend` | `provisioned` or `active` → `suspended`; answers `{state, enforcement, directory_rev, suspension}` |
//! | `POST /api/v1/members/{pk}/resume` | `suspended` → the state it remembered; `{state}` |
//! | `POST /api/v1/members/{pk}/archive` | the administrator's encrypted archive of a suspended member whose suspension is `enforced`, refused for 310 s after the start and after the last answer to a replaced gate; `{directory, entries, bytes, manifest}` |
//! | `POST /api/v1/members/{pk}/remove` | `suspended` → `removed`, with `require_archive` (default `true`); `{did, state, purge_not_before, archive, other_members_grants: "untouched"}` |
//! | `GET /api/v1/members/{pk}` | one member as it is now, with current `enforcement`; never stored |
//!
//! Each `POST` is signed by the administrator and carries `node` and an
//! `operation_id` the store binds to the action, the member, the member's
//! generation and the body: a resend returns the stored response, any
//! other reuse is 409. A state the transition table does not allow is 409
//! `conflict`; the new refusals are `suspended` (403), `archive_required`
//! (409) and `pod_data_present` (409). These routes need a node with pods.
//!
//! Suspend, resume, remove and a change of `over_quota` publish a directory
//! revision in the same step as the commit: the directory lock is taken
//! before the store transaction and the revision published after it, so
//! no other change can publish that number first. The node serves exactly
//! one gate, tracked by boot identifier, and the newest wins: a boot
//! identifier never seen before takes over at once, and the identifiers it
//! replaced are refused 409 from then on, a parked long poll included. A
//! suspension is `enforcing` until a gate polls in this epoch holding the
//! revision that first listed it, or 310 s after the later of the start and
//! the last answer sent; for [`ENFORCEMENT_FALLBACK`] (310 s) after the last
//! answer sent to a replaced gate, polls mark nothing newly enforced.
//! Nothing about enforcement is stored, so a restart begins at
//! `enforcing`. Times come from [`Clock::monotonic`].
//!
//! `redeem` and `confirm` refuse a `suspended` signer with 403 `suspended`
//! before any stored response is looked up, stale resends included.
//! Repair refuses `suspended` and `removed` members before any pod call.
//! An invitation, and a redemption, for a `removed` or `cancelled` key is
//! 409 `pod_data_present` while any of its pod data is on disk.
//!
//! **Pod data** is one set of names, defined once: the directory
//! `pods/<pk>/` under the pod data root and every regular file of `pods/`
//! named `<pk>.` and a non-empty suffix. The quota measurer, the archive,
//! purge and the `pod_data_present` test all use it; a name that merely
//! starts with the key never matches. The `pod_data_present` test counts a
//! matching name of any type; the other three refuse one of the wrong type.
//! Purge and the measurement never cross a mount point, and purge refuses
//! where the kernel reports no mount IDs.
//!
//! **Quota.** One pod at a time, on a blocking worker holding no store or
//! directory lock, rounds [`MEASURE_INTERVAL`] apart, and each pod right
//! after it is provisioned or repaired: `pod_bytes` sums the regular files'
//! lengths, links not followed, hard links once. A result carries the
//! generation; a failed walk changes nothing; a walk over
//! [`SLOW_MEASUREMENT`] is a warning.
//!
//! **Archive.** After the stored-response lookup, the suspended and
//! enforced checks, the replaced-gate hold (refused for
//! [`ENFORCEMENT_FALLBACK`] after the later of the start and the last
//! answer sent to a replaced gate, whose lease may still run) and the
//! shared backup/archive flag, the archive takes
//! the writer lock, pauses writes, waits for the gate to report itself
//! drained and untainted, reads only that member's pod data, and writes
//! `<backup_dir>/archive-<time>-<hex>/` holding [`ARCHIVE_POD_FILE`] (tar,
//! zstd and `age` to the backup recipients, as a backup's pod archive) and
//! [`ARCHIVE_MANIFEST`], an [`ArchiveManifest`] signed by the node. The
//! manifest's event ID is the archive's reference, recorded against the
//! generation and suspension number. [`verify_archive`] (`stratumd
//! verify-archive`) checks it without unpacking to disk.
//!
//! **Purge.** [`PurgeRun`] (`stratumd purge --member <did>`) is offline:
//! it takes the state directory's lock, refuses unless the member is
//! `removed` or `cancelled`, its `purge_not_before` has passed and the
//! clock is not behind the last audit entry, prints what it rests on,
//! appends `purge.begun`, deletes that member's pod data by descriptor
//! relative to one opened `pods/` (no link followed, no mount crossed),
//! syncs and appends `purge.done`. An interrupted purge resumes.
//!
//! **State directory lock.** `serve`, `restore` and `purge` each take an
//! exclusive `flock` on `<parent>/.<state directory name>`
//! [`STATE_LOCK_SUFFIX`] and refuse while another holds it.
//!
//! # State directory
//!
//! | File | Content |
//! |---|---|
//! | `stratum.db` | The store: configuration revisions, administrator binding, challenges, replay table, audit chain. |
//! | `bootstrap-token` | While unbound only: 64 lowercase hex characters and a newline, mode `0600`. Never served over HTTP. |
//! | `stratum.toml` | A projection of the head revision's exact text. Never read back as state. |
//!
//! # Boot order (`stratumd serve`)
//!
//! 1. A `--listen` override that is not a loopback address is refused before
//!    anything is touched (E1.1), unless the caller asserted a private
//!    network namespace with `--bind-private-network`
//!    ([`ServeOptions::with_bind_private_network`]); such a bind is logged at
//!    `warn` level.
//! 2. The state directory is created (`0700`) and the store opened.
//! 3. The node key is the signer's (Step 3b-1). The start is refused while
//!    the state directory holds any key file or temporary secret: a name
//!    beginning `node-key` or `.node-key`, a name beginning with 64 lower-case
//!    hex digits, or a regular file whose content begins with a keystore
//!    header (E3b.3, review S17); other unknown names are logged. The
//!    signer's node key must be the DID the store records, or the start
//!    fails closed (E1.11); on a first start its DID is recorded. When the
//!    store already records the node and the signer cannot be reached, the
//!    controller starts with `signer` degraded (E3b.35a, review S02); the
//!    key sync worker reconciles once the signer answers. A first start
//!    still needs the signer.
//! 4. The audit chain is verified; a failure makes `/readyz` report
//!    `degraded`.
//! 5. Bootstrap: while no administrator is bound, a well-formed token file
//!    is (re)installed in the store, or a fresh token is created exclusively
//!    and installed, so concurrent starts converge on one token. Once bound,
//!    a stale token file is removed. Nothing else is seeded.
//! 6. `stratum.toml` is reconciled from the head revision: written by
//!    temporary file, fsync, rename and directory fsync when missing or
//!    different, with a `config.projection_repaired` audit record (E1.5). A
//!    failure degrades readiness. A file never changes state and never
//!    reopens bootstrap.
//! 7. The head revision becomes active if it is ahead of the active marker
//!    (non-live changes take effect at the next start).
//! 8. The listen address is the active configuration's `listen.address`
//!    (default `127.0.0.1:7460`) unless overridden; the configured address
//!    must be loopback, whatever the flag says.
//!    Staging directories of interrupted backups are removed: only entries
//!    named exactly `.staging-backup-<unix time>-<8 lowercase hex>` that are
//!    directories (not symbolic links) owned by the running user, and only
//!    when the backup directory is this user's and not writable by others.
//!
//! # Request pipeline
//!
//! Reading a request before authentication is bounded: at most
//! [`MAX_CONNECTIONS`] connections are served at once (further clients wait
//! in the listen backlog), a request head must arrive within
//! [`REQUEST_HEAD_TIMEOUT`] of accept or of the previous response (the
//! connection is closed otherwise, which also closes idle kept-alive
//! connections), and a body within [`REQUEST_BODY_TIMEOUT`] of its head
//! (408 `request_timeout` otherwise).
//!
//! Every request passes the loopback policy before routing, and every
//! response, refusals and unknown routes included, carries
//! `Content-Security-Policy: default-src 'self'; frame-ancestors 'none'`,
//! `X-Content-Type-Options: nosniff`, `Cache-Control: no-store` and
//! `Referrer-Policy: no-referrer`. No CORS header is ever sent.
//!
//! 1. `Host` must be an IPv4 literal in 127.0.0.0/8, `[::1]` or
//!    `localhost`, with any port (403 otherwise, 400 when absent). `Forwarded` and
//!    `X-Forwarded-*` are never read.
//! 2. A present `Origin` must equal `http://<Host>` (403).
//! 3. Methods other than `GET` and `HEAD` need `Content-Type:
//!    application/json` (415) and a body within `limits.max_body_bytes`,
//!    256 KiB by default (413). The body is buffered once.
//! 4. Authentication: [`stratum_node_core::verify_request`] with the
//!    injected clock and the trusted URL `http://<Host><path>`; then the
//!    administrator check. `/healthz`, `/readyz`, `/setup` (and its two
//!    assets) and the schema are open; preview is open until an
//!    administrator is bound.
//! 5. Mutations: on administrator routes the order is signature, then the
//!    administrator check, then the stored response by event ID; on the
//!    claim, signature, then the stored response (there is no administrator
//!    yet). A seen event ID returns its stored response before the token,
//!    freshness and already-bound checks; a resend outside the clock window
//!    is still verified for signature, URL, method and body. The
//!    change list is previewed on the text of the request's own
//!    `base_revision` (422 with the validation errors if invalid), the
//!    request's `node` must be this node (403), and the store's mutation
//!    entry point decides staleness (409), operation-ID retries and replay,
//!    so neither can be skipped. Committed results are stored as exact
//!    response bytes and status, and a repeat returns them (E1.8).
//! 6. After a commit the projection is written; an apply activates the new
//!    revision immediately when every field that differs from the running
//!    configuration is `live`, and otherwise reports `restart_required`.
//!    Either way, an entry the applied revision drops from
//!    `node.browser_origins` or `membership.stewards` counts as removed at
//!    once; an entry it adds waits until the revision runs (forum tier,
//!    FT74).
//!
//! # Backup
//!
//! `POST /api/v1/backup` with no recipient in the running configuration
//! records a `backup.refused` operation through the store, whose stored
//! 409 `backup_refused` response a retry receives again without growing the
//! audit log, and creates nothing. Otherwise, in
//! `<backup_dir>/.staging-backup-<time>-<hex>/`: a `VACUUM INTO` snapshot,
//! taken beside the live database and encrypted with `age` to the backup
//! recipients ([`BACKUP_DATABASE_SEALED`]; the plaintext is removed); the
//! head text read from the snapshot, encrypted the same way
//! ([`BACKUP_CONFIG_SEALED`]); the keystore encrypted by the signer to its
//! own post-quantum recipients (`node-key.age`); and `manifest.json`, a
//! NIP-78 event, format [`BACKUP_FORMAT_VERSION_SEALED`], signed with
//! `sign_backup_manifest` whose content is a [`Manifest`]: format version,
//! node DID, creation time, the snapshot's head revision, the audit
//! checkpoint read and verified from the snapshot itself, and each file's
//! name, SHA-256 and size. Files and directory are synced, the directory is
//! renamed to `backup-<time>-<hex>`, and the parent synced. Only then is the
//! `backup.created` operation recorded; if the store reports a retry, the
//! new directory is removed and the stored response returned. A failure at
//! any step removes the staging directory, and stale staging directories
//! are removed at start.
//!
//! On a node with pods a backup is quiesced first: one at a time (a second
//! is 409), under the writer lock (a provisioning call in flight finishes
//! first), with pod writes paused in the directory until the gate that was
//! paused reports itself drained and untainted, within [`DRAIN_TIMEOUT`].
//! Any failure is 503 `gate_unavailable` with nothing written; writes are
//! resumed on every path. The backup then also holds
//! [`BACKUP_POD_ARCHIVE`]: the whole pod data directory as tar, zstd and
//! `age` to the backup recipients. Its name, size and SHA-256 are in the
//! signed manifest, which states the archive's entry and byte counts.
//!
//! # Restore
//!
//! [`restore`] (`stratumd restore`) needs an absent or empty destination,
//! the backup directory, two `0600` files holding `AGE-SECRET-KEY-PQ-1…`
//! identities (the backup recipients' for the store, configuration and pod
//! archive; the signer's for the keystore export; both required, review
//! D1), and the node DID the operator expects. It lists the backup (exactly
//! the four names of one format, regular files, no symlinks; formats 1 and
//! 2 with a plaintext store and configuration are still read), copies each
//! file
//! into a staging directory beside the destination with race-checked opens,
//! verifies the manifest signature for the expected DID, the file list,
//! sizes and hashes, decrypts the keystore in memory with the signer's
//! identity and checks its DID, decrypts a format 3 backup's store and
//! configuration with the backup identity into staging (bounded), and
//! checks that the snapshot records that node, that its audit chain
//! verifies and ends exactly at the manifest checkpoint, and that the
//! exported text is its head revision. It then installs the database and
//! key in staging, expires every challenge (the replay table is kept),
//! appends a `node.restored` audit record, writes the projection, and
//! renames the staged state directory into place. Any failure removes the
//! staging directory and leaves the destination untouched, with one
//! exception: if syncing the parent directory fails *after* that rename,
//! the restore reports [`RestoreError::InstalledUnconfirmed`] ("installed,
//! durability not confirmed"; `stratumd restore` prints the report, warns
//! and exits with status 3). Files in the backup are opened with
//! `O_NOFOLLOW | O_NONBLOCK` and checked on the open handle. Until an
//! administrator releases the node (`POST /api/v1/restore/release`),
//! `/readyz` reports `"restored": true` and the node is held (ADR D08, Step
//! 5): it opens no relay connection, takes no inbound wrap and answers no
//! federated request. A configuration apply does not end the hold, and the
//! release is refused until [`verify_restore_and_record`] has recorded a pass
//! for that same restore; both are derived from the audit log, so they
//! survive restarts.
//!
//! [`restore_with_pods`] also installs a backup's pod archive into an
//! existing, empty pod data directory (`--pod-data-dir`), run with the node,
//! gate and pod server stopped. The archive is unpacked and validated in a
//! staging directory inside the pod data directory before anything is
//! installed: only regular files and directories, no path that escapes, no
//! repeated name, at most [`MAX_POD_ENTRIES`] entries and the manifest's
//! byte count. The staged pod entries are then renamed into place, and the
//! state directory after them; if the state install fails the pod entries
//! are removed again. A backup with a pod archive needs a pod data
//! directory, and a backup without one restores only if its store holds no
//! members. A Step 1 store is migrated when the restore opens it.
//!
//! [`verify_restore`] loads the key with `load_expecting`, signs a fresh
//! random restore-proof challenge and verifies it for the expected DID, and
//! checks that the restored audit chain verifies and extends the manifest
//! checkpoint (the restore appends records, so equality would fail).
//! [`verify_restore_with_pods`] also checks that every `provisioned`,
//! `active` or `suspended` member has `pods/<pk>/` and `pods/<pk>.acl` in
//! the pod data directory. [`verify_restore_and_record`], which `stratumd
//! verify-restore` runs, also records a pass on a held node as
//! `node.restore_verified`, naming the restore by the sequence and chain hash
//! of its `node.restored` record; it refuses a backup other than the one that
//! was restored.
//!
//! A restore takes the state directory's lock, reinstates exactly the
//! membership the backup held, and both it and `verify-restore` report
//! every member with state and generation ([`MemberSummary`]), so the
//! administrator can re-apply later suspensions and removals before the
//! gate starts.
//!
//! # Secrets
//!
//! The bootstrap token, key bytes and pod admin key never appear in
//! responses, errors, `Debug` output or `tracing` events. The token is compared only by the
//! store, in constant time over digests.

mod api;
mod archive;
mod backup;
mod backups;
mod boot;
mod broker;
mod checkpoints;
mod clock;
mod configs;
mod control;
mod convert;
mod directory;
mod egress;
mod federation;
mod fsutil;
mod keysync;
mod listener;
mod memory;
mod pod;
mod podarchive;
mod poddata;
mod projection;
mod proxyview;
mod purge;
mod quota;
mod readiness_work;
mod reconcile;
mod restore;
mod runner_client;
mod server;
mod signer_client;
mod sockets;
mod statelock;
mod token;
mod work;

pub use api::{
    ADMISSION_OPERATION_PREFIX, BOOTSTRAP_TOKEN_HEADER, CONTENT_SECURITY_POLICY,
    INVITATION_REFUSED_ACTION, INVITATION_REVOKE_REFUSED_ACTION, MAX_INVITATION_TTL_SECS,
    MIN_INVITATION_TTL_SECS, TENANT_MAX_BODY,
};
pub use archive::{
    verify_archive, ArchiveManifest, VerifyArchiveError, VerifyArchiveReport, ARCHIVE_DIR_PREFIX,
    ARCHIVE_FILES, ARCHIVE_FORMAT_NAME, ARCHIVE_FORMAT_VERSION, ARCHIVE_MANIFEST, ARCHIVE_POD_FILE,
};
pub use backup::{
    BackupError, BackupStage, Manifest, ManifestFile, BACKUP_CONFIG, BACKUP_CONFIG_SEALED,
    BACKUP_CREATED_ACTION, BACKUP_DATABASE, BACKUP_DATABASE_SEALED, BACKUP_FILES,
    BACKUP_FILES_SEALED, BACKUP_FORMAT_NAME, BACKUP_FORMAT_VERSION, BACKUP_FORMAT_VERSION_PODS,
    BACKUP_FORMAT_VERSION_SEALED, BACKUP_KEY, BACKUP_MANIFEST, BACKUP_POD_ARCHIVE,
    BACKUP_REFUSED_ACTION,
};
pub use backups::{BackupDeleteStage, DELETING_PREFIX as BACKUP_DELETING_PREFIX};
pub use boot::{BootError, BACKUP_STAGING_PREFIX, DATABASE_FILE_NAME, DEFAULT_LISTEN};
pub use checkpoints::{CheckpointDirReport, CheckpointFileError, SignedCheckpoint};
#[cfg(debug_assertions)]
pub use clock::FileClock;
pub use clock::{Clock, ManualClock, SystemClock};
pub use control::{ControlError, ADMIN_KEY_FILE_NAME, CANONICAL_ORIGIN_FILE_NAME};
pub use directory::{
    DIRECTORY_LEASE_SECS, DRAIN_TIMEOUT, ENFORCEMENT_FALLBACK, MAX_DIRECTORY_WAIT_SECS,
    REPLACED_GATES_REMEMBERED,
};
pub use fsutil::ReadFileError;
pub use listener::{MAX_CONNECTIONS, REQUEST_BODY_TIMEOUT, REQUEST_HEAD_TIMEOUT};
pub use memory::{
    MAX_GRANT_DIR_BYTES, MAX_MEMORY_READS, MAX_READS_PER_GRANTOR, MEMORY_READ_TIMEOUT,
};
pub use pod::{FreeSpace, ManualFreeSpace, StatvfsFreeSpace, PINNED_POD_VERSION};
pub use podarchive::{PodArchiveError, PodArchiveFacts, MAX_POD_ENTRIES};
pub use projection::{ProjectionError, CONFIG_FILE_NAME, PROJECTION_REPAIRED_ACTION};
pub use purge::{PurgeError, PurgeReport, PurgeRestsOn, PurgeRun, PurgeStage};
pub use quota::{MEASURE_INTERVAL, SLOW_MEASUREMENT};
pub use restore::{
    audit_verify, audit_verify_dir, audit_verify_signed, restore, restore_with_pods,
    verify_restore, verify_restore_and_record, verify_restore_with_pods, AuditVerifyError,
    FileRefusal, MemberSummary, RestoreError, RestoreReport, RestoredInstallation,
    RestoredKeySummary, VerifyRestoreError, VerifyRestoreReport, RESTORED_ACTION,
};
pub use runner_client::RunnerError;
pub use server::{
    start, AppKeyFault, PodOptions, ProvisionFault, ServeError, ServeOptions, ServerHandle,
    SessionVoice, WorkOptions, FREE_SPACE_INTERVAL, MAX_SOCKET_CONNECTIONS, PROVISION_RETRY_BASE,
    PROVISION_RETRY_CAP, SIGNER_RETRY_BASE,
};
pub use signer_client::{SignerBridgeError, DEFAULT_SIGNER_ADMIN_SOCKET};
pub use sockets::{GATE_SOCKET_NAME, PROXY_SOCKET_NAME, TENANT_SOCKET_NAME};
pub use statelock::{StateLockError, STATE_LOCK_SUFFIX};
pub use token::{TokenFileError, BOOTSTRAP_TOKEN_FILE_NAME};
