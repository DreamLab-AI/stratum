//! Controller client for `stratum-signer` over `signer-admin.sock`
//! (Step 3b-1: E3b.2, E3b.4, E3b.35a).
//!
//! The controller holds no private key material. Every node signature
//! (backup manifest, archive manifest, restore proof), encrypted keystore
//! export, restore challenge and application key lifecycle operation goes
//! through [`AdminClient`] over `signer-admin.sock`.
//!
//! [`SignerBridge`] tracks the signer's boot identifier, runs startup and
//! boot-change key reconciliation against the store, and remembers active
//! lease windows so that a signer restart (which clears in-memory windows)
//! triggers automatic reopening of live windows on the next call (E3b.2).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use stratum_node_core::{DidNostr, SignedEvent, UnixTime};
use stratum_signer::client::{AdminClient, ClientError};
use stratum_signer::wire::{
    self, BootId, ChallengeKey, CreateKeyRequest, CreateKeyResponse, ExportResponse,
    KeyListResponse, KeyState, KeyStateResponse, LeaseId, NodeSignRequest,
};
use stratum_store::{Actor, AppKey, ConfirmedKeyState, KeyConfirmation, KeyDisableReason, Store};
use tokio::sync::Notify;

/// Default socket path for `stratum-signer`'s administration socket.
pub const DEFAULT_SIGNER_ADMIN_SOCKET: &str = "/run/signer-admin/signer-admin.sock";

/// Default socket timeout for administration calls to `stratum-signer`.
const SIGNER_TIMEOUT: Duration = Duration::from_secs(10);

/// Why talking to the signer or reconciling keys with it failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SignerBridgeError {
    /// The signer refused or could not be reached.
    #[error("signer administration call failed: {0}")]
    Client(#[from] ClientError),
    /// The signer reported a different node identity than expected.
    #[error("signer reports node {found} instead of {expected}")]
    WrongNode {
        /// Expected node DID.
        expected: DidNostr,
        /// Node DID reported by the signer.
        found: DidNostr,
    },
    /// Updating the store during reconciliation failed.
    #[error("store error during key reconciliation")]
    Store(#[from] stratum_store::DatabaseError),
    /// Updating an application key record failed.
    #[error("application key state error during reconciliation")]
    AppKey(#[from] stratum_store::AppKeyError),
    /// A test's injected failure after the signer created a key and before
    /// the store recorded it ([`AppKeyFault`](crate::AppKeyFault)).
    #[error("injected failure after the signer created the key")]
    InjectedFault,
    /// The signer answered a key change with another key, state or
    /// revision than the one asked for; nothing is recorded (review S06).
    #[error("signer answered {asked} of a key with state {state} at revision {rev}")]
    UnexpectedAnswer {
        /// The change asked for: `enable`, `disable` or `destroy`.
        asked: &'static str,
        /// The state the signer answered.
        state: &'static str,
        /// The revision the signer answered.
        rev: u64,
    },
}

/// Summary of one key reconciliation pass against the signer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReconcileSummary {
    pub(crate) boot: BootId,
    pub(crate) orphans_destroyed: usize,
    pub(crate) pending_destroyed: usize,
    pub(crate) missing_from_signer: usize,
    pub(crate) damaged_files: usize,
    pub(crate) windows_reopened: usize,
}

impl ReconcileSummary {
    /// Returns `true` when the signer and store agreed on every key with no
    /// damaged records remaining.
    pub(crate) fn is_clean(&self) -> bool {
        self.missing_from_signer == 0 && self.damaged_files == 0
    }
}

#[derive(Debug, Default)]
struct TrackedState {
    /// The signer boot identifier of the last answer seen, `None` until the
    /// signer has answered once (a start with the signer down, review S02).
    last_boot: Option<BootId>,
    reconciled_boot: Option<BootId>,
    /// Live signing windows the controller has opened: `(app_pk, lease) -> until`.
    /// Reopened when the signer restarts with a new boot identifier (E3b.2).
    active_windows: BTreeMap<(DidNostr, LeaseId), u64>,
}

/// Controller-side handle to `stratum-signer` over `signer-admin.sock`.
#[derive(Debug)]
pub(crate) struct SignerBridge {
    socket: PathBuf,
    client: AdminClient,
    node_did: DidNostr,
    tracked: Mutex<TrackedState>,
    /// Wakes the key sync worker: a new boot identifier was seen, or a key
    /// change failed and must be retried (review S01, S04).
    wake: Notify,
}

/// A key change the controller asks of the signer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Enable,
    Disable,
    Destroy,
}

impl Change {
    /// The state a successful answer must report.
    const fn target(self) -> KeyState {
        match self {
            Self::Enable => KeyState::Enabled,
            Self::Disable => KeyState::Disabled,
            Self::Destroy => KeyState::Destroyed,
        }
    }

    /// The route's last segment.
    const fn as_str(self) -> &'static str {
        match self {
            Self::Enable => "enable",
            Self::Disable => "disable",
            Self::Destroy => "destroy",
        }
    }
}

/// How a destroy of a key the store holds as destroyed or pending
/// destruction ended at the signer.
#[derive(Debug)]
enum Destroyed {
    /// The signer destroyed it now, or answered an earlier destroy at the
    /// same revision again.
    Confirmed(KeyStateResponse),
    /// The signer had already destroyed it: a `stale_revision` refusal in
    /// state `destroyed`, or `unknown_key`. A refusal carries no boot
    /// identifier, so no confirmation is recorded; a destroyed row needs
    /// none ([`key_unsettled`]).
    AlreadyGone,
}

/// What a key change does with a `stale_revision` refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnStale {
    /// Ask again once at the signer's revision plus one.
    Retry,
    /// Return the refusal.
    Refuse,
}

/// Whether `key`'s last confirmation leaves it to be settled with the
/// signer: undestroyed and either pending destruction, never confirmed,
/// confirmed in another state than the store wants, or confirmed below the
/// store's revision (review S01). A confirmation above the store's revision
/// (the signer ahead, review S03) counts as settled, so the worker does not
/// retry it for ever.
pub(crate) fn key_unsettled(key: &AppKey) -> bool {
    if key.is_destroyed() {
        return false;
    }
    if key.is_destroy_pending() {
        return true;
    }
    let desired = if key.is_enabled() && key.reasons().is_empty() {
        ConfirmedKeyState::Enabled
    } else {
        ConfirmedKeyState::Disabled
    };
    key.confirmed()
        .is_none_or(|c| c.state != desired || c.rev < key.key_rev())
}

/// Checks a key change answer against the request (review S06): the same
/// key, the state asked for, and, for enable and disable, the revision
/// asked for. A destroy of a key already destroyed answers the signer's own
/// last revision, so only its key and state are checked.
fn check_answer(
    pk: &DidNostr,
    change: Change,
    rev: u64,
    resp: &KeyStateResponse,
) -> Result<(), SignerBridgeError> {
    let rev_ok = change == Change::Destroy || resp.rev == rev;
    if resp.pk == *pk && resp.state == change.target() && rev_ok {
        Ok(())
    } else {
        Err(SignerBridgeError::UnexpectedAnswer {
            asked: change.as_str(),
            state: resp.state.as_str(),
            rev: resp.rev,
        })
    }
}

/// The confirmed state a checked answer records.
fn confirmed_state(state: KeyState) -> ConfirmedKeyState {
    match state {
        KeyState::Enabled => ConfirmedKeyState::Enabled,
        KeyState::Destroyed => ConfirmedKeyState::Destroyed,
        // `check_answer` has already required the state asked for; any
        // other state is recorded as the fail-closed one.
        _ => ConfirmedKeyState::Disabled,
    }
}

/// Whether [`SignerBridge::sync_owner_keys`] may destroy `destroy_pending`
/// keys immediately (only when the caller holds `Pods::writer`) or must defer
/// destruction to the key sync worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DestroyKeys {
    /// The caller holds `Pods::writer` (or the node has no pods), so key
    /// destruction is safe with respect to backups.
    Allow,
    /// The caller does not hold `Pods::writer`; leave `destroy_pending` keys
    /// for the key sync worker and wake it.
    Defer,
}

impl SignerBridge {
    /// Creates a bridge for `socket` expecting `node_did`. `boot` is the
    /// signer's boot identifier when it answered at start, or `None` when
    /// the controller started with the signer unreachable (review S02).
    pub(crate) fn new(socket: PathBuf, node_did: DidNostr, boot: Option<BootId>) -> Self {
        let client = AdminClient::new(&socket).with_timeout(SIGNER_TIMEOUT);
        Self {
            socket,
            client,
            node_did,
            tracked: Mutex::new(TrackedState {
                last_boot: boot,
                reconciled_boot: None,
                active_windows: BTreeMap::new(),
            }),
            wake: Notify::new(),
        }
    }

    /// Records the boot identifier an answer carried. A new one un-reconciles
    /// the bridge (the signer restarted: its windows are gone and its keys
    /// must be listed again) and wakes the key sync worker (review S04, D2).
    /// Returns whether the boot identifier changed.
    fn observe_boot(&self, boot: BootId) -> bool {
        let changed = {
            let mut guard = self.lock();
            let changed = guard.last_boot != Some(boot);
            guard.last_boot = Some(boot);
            changed
        };
        if changed {
            self.wake.notify_one();
        }
        changed
    }

    /// Asks the key sync worker to run a reconcile soon: a key change was
    /// not confirmed (review S01).
    pub(crate) fn request_sync(&self) {
        self.wake.notify_one();
    }

    /// Resolves when [`request_sync`](Self::request_sync) is called or a new
    /// boot identifier is seen.
    pub(crate) async fn woken(&self) {
        self.wake.notified().await;
    }

    /// Makes one key change and checks the answer (review S06). A
    /// `stale_revision` refusal is retried once at the signer's revision
    /// plus one, as before (review S03 stays with the lead), unless it
    /// reports the key destroyed: no revision brings a destroyed key back,
    /// so that refusal is returned as it came.
    fn change_checked(
        &self,
        pk: &DidNostr,
        change: Change,
        rev: u64,
        stale: OnStale,
    ) -> Result<KeyStateResponse, SignerBridgeError> {
        let call = |rev: u64| match change {
            Change::Enable => self.client.enable(pk, rev),
            Change::Disable => self.client.disable(pk, rev),
            Change::Destroy => self.client.destroy(pk, rev),
        };
        let (resp, asked) = match call(rev) {
            Ok(resp) => (resp, rev),
            Err(ClientError::Refused {
                code,
                current: Some(cur),
                ..
            }) if stale == OnStale::Retry
                && code == wire::codes::STALE_REVISION
                && cur.state != KeyState::Destroyed =>
            {
                let next = cur.rev.saturating_add(1);
                (call(next)?, next)
            }
            Err(err) => return Err(err.into()),
        };
        self.observe_boot(resp.boot);
        check_answer(pk, change, asked, &resp)?;
        Ok(resp)
    }

    /// Destroys a key the store holds as destroyed or pending destruction,
    /// treating the signer's two answers for a key it has already destroyed
    /// as final: 409 `stale_revision` with state `destroyed` (destroyed
    /// earlier in this signer process, at a higher revision) and 404
    /// `unknown_key`. Neither is retried. Any other refusal is an error.
    fn destroy_final(&self, pk: &DidNostr, rev: u64) -> Result<Destroyed, SignerBridgeError> {
        match self.change_checked(pk, Change::Destroy, rev, OnStale::Refuse) {
            Ok(resp) => Ok(Destroyed::Confirmed(resp)),
            Err(SignerBridgeError::Client(ClientError::Refused {
                status,
                code,
                current,
                ..
            })) if (code == wire::codes::STALE_REVISION
                && current.is_some_and(|cur| cur.state == KeyState::Destroyed))
                || (status == 404 && code == wire::codes::UNKNOWN_KEY) =>
            {
                tracing::info!(pk = %pk.to_hex(), status, code = %code, "signer reports the key already destroyed");
                Ok(Destroyed::AlreadyGone)
            }
            Err(err) => Err(err),
        }
    }

    /// Returns the socket path.
    pub(crate) fn socket(&self) -> &PathBuf {
        &self.socket
    }

    /// Returns the node's DID.
    pub(crate) fn node_did(&self) -> DidNostr {
        self.node_did
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TrackedState> {
        self.tracked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns `true` if a clean key reconcile has finished for the signer's
    /// current boot: one has run since this controller started, and no
    /// answer since has carried another boot identifier (review D2, S04).
    pub(crate) fn is_reconciled(&self) -> bool {
        let guard = self.lock();
        guard.reconciled_boot.is_some() && guard.reconciled_boot == guard.last_boot
    }

    /// Queries `GET /v1/keys` and records the boot identifier it carries.
    pub(crate) fn list_keys(&self) -> Result<KeyListResponse, SignerBridgeError> {
        let list = self.client.list_keys()?;
        if list.node != self.node_did {
            return Err(SignerBridgeError::WrongNode {
                expected: self.node_did,
                found: list.node,
            });
        }
        self.observe_boot(list.boot);
        Ok(list)
    }

    /// Signs a backup manifest through `POST /v1/node/sign`.
    pub(crate) fn sign_backup_manifest(
        &self,
        manifest: wire::BackupManifest,
    ) -> Result<SignedEvent, ClientError> {
        self.client
            .sign_node(&NodeSignRequest::BackupManifest(manifest))
    }

    /// Signs an archive manifest through `POST /v1/node/sign`.
    pub(crate) fn sign_archive_manifest(
        &self,
        manifest: wire::ArchiveManifest,
    ) -> Result<SignedEvent, ClientError> {
        self.client
            .sign_node(&NodeSignRequest::ArchiveManifest(manifest))
    }

    /// Requests the encrypted keystore export through `POST /v1/export`.
    /// Takes no recipients: the signer encrypts only to its own configured
    /// post-quantum recipients.
    pub(crate) fn export(&self) -> Result<ExportResponse, ClientError> {
        self.client.export()
    }

    /// Creates a key at the signer (starts disabled at rev 1).
    pub(crate) fn create_key(
        &self,
        request: &CreateKeyRequest,
    ) -> Result<CreateKeyResponse, ClientError> {
        self.client.create_key(request)
    }

    /// Opens a signing window at the signer and remembers it so a signer
    /// restart reopens it (E3b.2). An answer carrying a new boot identifier
    /// un-reconciles the bridge and wakes the key sync worker, whose
    /// reconcile reopens every other remembered window (review S04).
    pub(crate) fn open_window(
        &self,
        pk: &DidNostr,
        lease: LeaseId,
        until: u64,
    ) -> Result<BootId, ClientError> {
        let boot = self.client.open_window(pk, lease, until)?;
        self.lock().active_windows.insert((*pk, lease), until);
        self.observe_boot(boot);
        Ok(boot)
    }

    /// Closes a signing window at the signer and removes it from remembered
    /// active windows. A new boot identifier in the answer is handled as in
    /// [`open_window`](Self::open_window).
    pub(crate) fn close_window(
        &self,
        pk: &DidNostr,
        lease: LeaseId,
    ) -> Result<BootId, ClientError> {
        let boot = self.client.close_window(pk, lease)?;
        self.lock().active_windows.remove(&(*pk, lease));
        self.observe_boot(boot);
        Ok(boot)
    }

    /// Reconciles the signer's keys against `store` (E3b.2, E3b.4):
    ///
    /// - destroys any key on the signer (including damaged files whose name is
    ///   a valid public key) that no row in `store` names;
    /// - destroys keys marked `destroyed` or `destroy_pending` in `store`;
    /// - drives undestroyed store keys to their desired enabled/disabled state
    ///   at a revision strictly above the signer's current revision, and
    ///   records the signer's checked answer, stamped with the boot
    ///   identifier that answer carried (review S04, S06);
    /// - reopens remembered non-expired lease windows of enabled keys the
    ///   first time it runs for a signer boot, and wherever the signer
    ///   reports no window for the key.
    ///
    /// The bridge counts as reconciled for the listing's boot only when the
    /// pass was clean and no answer carried another boot identifier.
    #[expect(
        clippy::too_many_lines,
        reason = "four-phase key reconciliation pass across signer and store"
    )]
    pub(crate) fn reconcile_keys(
        &self,
        store: &mut Store,
        now: UnixTime,
    ) -> Result<ReconcileSummary, SignerBridgeError> {
        let list = self.list_keys()?;
        let boot = list.boot;

        let stored_keys = store.app_keys()?;
        let stored_by_pk: HashMap<DidNostr, AppKey> =
            stored_keys.into_iter().map(|k| (k.pk(), k)).collect();
        let signer_by_pk: HashMap<DidNostr, &wire::KeyListEntry> =
            list.keys.iter().map(|entry| (entry.pk, entry)).collect();

        let mut orphans_destroyed = 0usize;
        let mut pending_destroyed = 0usize;
        let mut missing_from_signer = 0usize;

        // 1. Destroy keys on the signer that no row in the store names.
        for entry in &list.keys {
            if !stored_by_pk.contains_key(&entry.pk) {
                let rev = entry.rev.saturating_add(1);
                self.change_checked(&entry.pk, Change::Destroy, rev, OnStale::Refuse)?;
                orphans_destroyed += 1;
            }
        }
        // Destroy damaged files whose filename parses as an unrecorded public key.
        let mut remaining_damaged = 0usize;
        for name in &list.damaged {
            if let Ok(pk) = DidNostr::from_hex(name) {
                if !stored_by_pk.contains_key(&pk)
                    && self
                        .change_checked(&pk, Change::Destroy, 1, OnStale::Refuse)
                        .is_ok()
                {
                    orphans_destroyed += 1;
                    continue;
                }
            }
            remaining_damaged += 1;
        }

        // 2. Reconcile every row in the store against what the signer reports.
        let mut enabled_pks = HashSet::new();
        for key in stored_by_pk.values() {
            if key.is_destroyed() || key.is_destroy_pending() {
                if let Some(entry) = signer_by_pk.get(&key.pk()) {
                    let rev = key.key_rev().max(entry.rev).saturating_add(1);
                    if let Destroyed::Confirmed(resp) = self.destroy_final(&key.pk(), rev)? {
                        store.record_app_key_confirmation(
                            key.pk(),
                            &KeyConfirmation {
                                state: ConfirmedKeyState::Destroyed,
                                rev: resp.rev,
                                boot: resp.boot.to_hex(),
                            },
                        )?;
                    }
                    pending_destroyed += 1;
                }
                // After a restart the removal's operation is not known: the
                // store does not keep it on the key, so this record names
                // none (review S22).
                if key.is_destroy_pending() && !key.is_destroyed() {
                    store.mark_app_key_destroyed(
                        Actor::System,
                        key.pk(),
                        key.generation(),
                        None,
                        now,
                    )?;
                }
                continue;
            }

            let Some(entry) = signer_by_pk.get(&key.pk()) else {
                missing_from_signer += 1;
                continue;
            };

            let desired_enabled = key.is_enabled() && key.reasons().is_empty();
            let signer_enabled = entry.state == KeyState::Enabled;
            let confirmation = if desired_enabled == signer_enabled && entry.rev >= key.key_rev() {
                let state = if signer_enabled {
                    ConfirmedKeyState::Enabled
                } else {
                    ConfirmedKeyState::Disabled
                };
                KeyConfirmation {
                    state,
                    rev: entry.rev,
                    boot: boot.to_hex(),
                }
            } else {
                let target_rev = key.key_rev().max(entry.rev.saturating_add(1));
                let change = if desired_enabled {
                    Change::Enable
                } else {
                    Change::Disable
                };
                let resp = self.change_checked(&key.pk(), change, target_rev, OnStale::Refuse)?;
                KeyConfirmation {
                    state: confirmed_state(resp.state),
                    rev: resp.rev,
                    boot: resp.boot.to_hex(),
                }
            };
            let enabled = confirmation.state == ConfirmedKeyState::Enabled;
            store.record_app_key_confirmation(key.pk(), &confirmation)?;
            if enabled {
                enabled_pks.insert(key.pk());
            }
        }

        // 3. Reopen remembered live lease windows: all of them the first time
        //    this boot is reconciled, otherwise where the signer has none.
        let windows_to_reopen: Vec<(DidNostr, LeaseId, u64)> = {
            let mut guard = self.lock();
            guard
                .active_windows
                .retain(|_, until| *until > now.as_secs());
            let first_for_boot = guard.reconciled_boot != Some(boot);
            guard
                .active_windows
                .iter()
                .filter(|((pk, _), _)| {
                    enabled_pks.contains(pk)
                        && (first_for_boot
                            || signer_by_pk.get(pk).is_some_and(|entry| entry.windows == 0))
                })
                .map(|(&(pk, lease), &until)| (pk, lease, until))
                .collect()
        };

        let mut windows_reopened = 0usize;
        for (pk, lease, until) in windows_to_reopen {
            if let Ok(answer) = self.client.open_window(&pk, lease, until) {
                self.observe_boot(answer);
                windows_reopened += 1;
            }
        }

        {
            let mut guard = self.lock();
            if missing_from_signer == 0 && remaining_damaged == 0 && guard.last_boot == Some(boot) {
                guard.reconciled_boot = Some(boot);
            }
        }

        Ok(ReconcileSummary {
            boot,
            orphans_destroyed,
            pending_destroyed,
            missing_from_signer,
            damaged_files: remaining_damaged,
            windows_reopened,
        })
    }

    /// Whether any undestroyed key in `store` is not yet settled with the
    /// signer ([`key_unsettled`]).
    pub(crate) fn store_unsettled(store: &Store) -> Result<bool, SignerBridgeError> {
        Ok(store.app_keys()?.iter().any(key_unsettled))
    }

    /// Synchronises all keys owned by `owner` at `generation` with the signer
    /// (called after member suspend, resume or remove). Every answer is
    /// checked against the request before it is recorded (review S06). A
    /// key the signer reports already destroyed is final
    /// ([`destroy_final`](Self::destroy_final)). Each destruction's record
    /// names `operation_id`, the member operation that led to it (review
    /// S22). On an error the caller asks the key sync worker to retry
    /// ([`request_sync`](Self::request_sync)).
    pub(crate) fn sync_owner_keys(
        &self,
        store: &mut Store,
        owner: DidNostr,
        generation: u64,
        operation_id: Option<&str>,
        now: UnixTime,
        destroy: DestroyKeys,
    ) -> Result<(), SignerBridgeError> {
        let keys: Vec<AppKey> = store
            .app_keys()?
            .into_iter()
            .filter(|k| k.owner() == owner && k.generation() == generation && !k.is_destroyed())
            .collect();
        for key in keys {
            if key.is_destroy_pending() {
                if destroy == DestroyKeys::Defer {
                    self.request_sync();
                    continue;
                }
                let rev = key.key_rev().saturating_add(1);
                if let Destroyed::Confirmed(resp) = self.destroy_final(&key.pk(), rev)? {
                    store.record_app_key_confirmation(
                        key.pk(),
                        &KeyConfirmation {
                            state: confirmed_state(resp.state),
                            rev: resp.rev,
                            boot: resp.boot.to_hex(),
                        },
                    )?;
                }
                store.mark_app_key_destroyed(
                    Actor::System,
                    key.pk(),
                    generation,
                    operation_id,
                    now,
                )?;
                continue;
            }
            let change = if key.is_enabled() && key.reasons().is_empty() {
                Change::Enable
            } else {
                Change::Disable
            };
            let resp = self.change_checked(&key.pk(), change, key.key_rev(), OnStale::Retry)?;
            store.record_app_key_confirmation(
                key.pk(),
                &KeyConfirmation {
                    state: confirmed_state(resp.state),
                    rev: resp.rev,
                    boot: resp.boot.to_hex(),
                },
            )?;
        }
        Ok(())
    }

    /// Utility for comparing undestroyed keys in the store against the key
    /// list returned by the signer's export or `/v1/keys`.
    pub(crate) fn keys_match_store(
        store_keys: &[AppKey],
        signer_keys: &[wire::ExportedKey],
    ) -> bool {
        if store_keys.len() != signer_keys.len() {
            return false;
        }
        let mut by_pk: HashMap<DidNostr, &AppKey> = HashMap::with_capacity(store_keys.len());
        for key in store_keys {
            by_pk.insert(key.pk(), key);
        }
        for entry in signer_keys {
            let Some(key) = by_pk.get(&entry.pk) else {
                return false;
            };
            if key.installation_id() != entry.installation
                || key.owner() != entry.owner
                || key.generation() != entry.generation
                || key.origin() != entry.origin
            {
                return false;
            }
        }
        true
    }

    /// Utility for comparing undestroyed keys in the store against the key
    /// list returned by `GET /v1/keys` (for `verify-restore`).
    pub(crate) fn list_matches_store(
        store_keys: &[AppKey],
        signer_keys: &[wire::KeyListEntry],
    ) -> bool {
        if store_keys.len() != signer_keys.len() {
            return false;
        }
        let mut by_pk: HashMap<DidNostr, &AppKey> = HashMap::with_capacity(store_keys.len());
        for key in store_keys {
            by_pk.insert(key.pk(), key);
        }
        for entry in signer_keys {
            let Some(key) = by_pk.get(&entry.pk) else {
                return false;
            };
            if key.installation_id() != entry.installation
                || key.owner() != entry.owner
                || key.generation() != entry.generation
                || key.origin() != entry.origin
            {
                return false;
            }
        }
        true
    }

    /// Issues a restore challenge for `key` over `signer-admin.sock`.
    pub(crate) fn challenge(
        socket: &std::path::Path,
        key: ChallengeKey,
        challenge: &[u8],
    ) -> Result<SignedEvent, ClientError> {
        AdminClient::new(socket)
            .with_timeout(SIGNER_TIMEOUT)
            .challenge(key, challenge)
    }

    /// Lists keys directly from a signer socket (used offline by
    /// `verify-restore`).
    pub(crate) fn list_keys_at(socket: &std::path::Path) -> Result<KeyListResponse, ClientError> {
        AdminClient::new(socket)
            .with_timeout(SIGNER_TIMEOUT)
            .list_keys()
    }
}

/// Formats a key's disable reasons as wire strings.
pub(crate) fn reason_names(reasons: &[KeyDisableReason]) -> Vec<String> {
    reasons.iter().map(|r| r.as_str().to_owned()).collect()
}
