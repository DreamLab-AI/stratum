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
    KeyListResponse, KeyState, LeaseId, NodeSignRequest,
};
use stratum_store::{Actor, AppKey, ConfirmedKeyState, KeyConfirmation, KeyDisableReason, Store};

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
}

impl SignerBridge {
    /// Creates a bridge for `socket` expecting `node_did`, with initial boot
    /// identifier `boot`.
    pub(crate) fn new(socket: PathBuf, node_did: DidNostr, boot: BootId) -> Self {
        let client = AdminClient::new(&socket).with_timeout(SIGNER_TIMEOUT);
        Self {
            socket,
            client,
            node_did,
            tracked: Mutex::new(TrackedState {
                last_boot: Some(boot),
                reconciled_boot: None,
                active_windows: BTreeMap::new(),
            }),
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

    /// Returns `true` if a clean key reconcile has finished since the last
    /// controller start.
    pub(crate) fn is_reconciled(&self) -> bool {
        self.lock().reconciled_boot.is_some()
    }

    /// Returns the last observed signer boot identifier.
    pub(crate) fn last_boot(&self) -> Option<BootId> {
        self.lock().last_boot
    }

    /// Queries `GET /v1/keys`.
    pub(crate) fn list_keys(&self) -> Result<KeyListResponse, SignerBridgeError> {
        let list = self.client.list_keys()?;
        if list.node != self.node_did {
            return Err(SignerBridgeError::WrongNode {
                expected: self.node_did,
                found: list.node,
            });
        }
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
    /// restart reopens it (E3b.2). If the signer reports a new boot
    /// identifier, every other remembered window is reopened as well.
    pub(crate) fn open_window(
        &self,
        pk: &DidNostr,
        lease: LeaseId,
        until: u64,
    ) -> Result<BootId, ClientError> {
        let boot = self.client.open_window(pk, lease, until)?;
        let to_reopen: Vec<(DidNostr, LeaseId, u64)> = {
            let mut guard = self.lock();
            let boot_changed = guard.last_boot != Some(boot);
            guard.active_windows.insert((*pk, lease), until);
            if boot_changed {
                guard.last_boot = Some(boot);
                guard
                    .active_windows
                    .iter()
                    .filter(|(&(other_pk, other_lease), _)| {
                        !(other_pk == *pk && other_lease == lease)
                    })
                    .map(|(&(other_pk, other_lease), &other_until)| {
                        (other_pk, other_lease, other_until)
                    })
                    .collect()
            } else {
                Vec::new()
            }
        };
        for (other_pk, other_lease, other_until) in to_reopen {
            let _ = self.client.open_window(&other_pk, other_lease, other_until);
        }
        Ok(boot)
    }

    /// Closes a signing window at the signer and removes it from remembered
    /// active windows.
    pub(crate) fn close_window(
        &self,
        pk: &DidNostr,
        lease: LeaseId,
    ) -> Result<BootId, ClientError> {
        let boot = self.client.close_window(pk, lease)?;
        let mut guard = self.lock();
        guard.active_windows.remove(&(*pk, lease));
        Ok(boot)
    }

    /// Reconciles the signer's keys against `store` (E3b.2, E3b.4):
    ///
    /// - destroys any key on the signer (including damaged files whose name is
    ///   a valid public key) that no row in `store` names;
    /// - destroys keys marked `destroyed` or `destroy_pending` in `store`;
    /// - drives undestroyed store keys to their desired enabled/disabled state
    ///   at a revision strictly above the signer's current revision, and
    ///   records the signer's confirmation;
    /// - reopens any remembered non-expired lease windows for enabled keys
    ///   when the signer's boot identifier changed (or on demand).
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
        let boot_hex = boot.to_hex();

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
                let _ = self.client.destroy(&entry.pk, rev)?;
                orphans_destroyed += 1;
            }
        }
        // Destroy damaged files whose filename parses as an unrecorded public key.
        let mut remaining_damaged = 0usize;
        for name in &list.damaged {
            if let Ok(pk) = DidNostr::from_hex(name) {
                if !stored_by_pk.contains_key(&pk) && self.client.destroy(&pk, 1).is_ok() {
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
                    let resp = self.client.destroy(&key.pk(), rev)?;
                    store.record_app_key_confirmation(
                        key.pk(),
                        &KeyConfirmation {
                            state: ConfirmedKeyState::Destroyed,
                            rev: resp.rev,
                            boot: boot_hex.clone(),
                        },
                    )?;
                    pending_destroyed += 1;
                }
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
            let (confirmed_state, confirmed_rev) =
                if desired_enabled == signer_enabled && entry.rev >= key.key_rev() {
                    let state = if signer_enabled {
                        ConfirmedKeyState::Enabled
                    } else {
                        ConfirmedKeyState::Disabled
                    };
                    (state, entry.rev)
                } else {
                    let target_rev = key.key_rev().max(entry.rev.saturating_add(1));
                    let resp = if desired_enabled {
                        self.client.enable(&key.pk(), target_rev)?
                    } else {
                        self.client.disable(&key.pk(), target_rev)?
                    };
                    let state = match resp.state {
                        KeyState::Enabled => ConfirmedKeyState::Enabled,
                        KeyState::Destroyed => ConfirmedKeyState::Destroyed,
                        _ => ConfirmedKeyState::Disabled,
                    };
                    (state, resp.rev)
                };

            store.record_app_key_confirmation(
                key.pk(),
                &KeyConfirmation {
                    state: confirmed_state,
                    rev: confirmed_rev,
                    boot: boot_hex.clone(),
                },
            )?;
            if confirmed_state == ConfirmedKeyState::Enabled {
                enabled_pks.insert(key.pk());
            }
        }

        // 3. Reopen remembered live lease windows if the signer has no window
        //    or restarted (boot changed).
        let windows_to_reopen: Vec<(DidNostr, LeaseId, u64)> = {
            let mut guard = self.lock();
            guard
                .active_windows
                .retain(|_, until| *until > now.as_secs());
            let boot_changed = guard.last_boot != Some(boot);
            let list: Vec<_> = guard
                .active_windows
                .iter()
                .filter(|((pk, _), _)| {
                    enabled_pks.contains(pk)
                        && (boot_changed
                            || signer_by_pk.get(pk).is_some_and(|entry| entry.windows == 0))
                })
                .map(|(&(pk, lease), &until)| (pk, lease, until))
                .collect();
            guard.last_boot = Some(boot);
            if missing_from_signer == 0 && remaining_damaged == 0 {
                guard.reconciled_boot = Some(boot);
            }
            list
        };

        let mut windows_reopened = 0usize;
        for (pk, lease, until) in windows_to_reopen {
            if self.client.open_window(&pk, lease, until).is_ok() {
                windows_reopened += 1;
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

    /// Synchronises all keys owned by `owner` at `generation` with the signer
    /// (called after member suspend, resume or remove).
    pub(crate) fn sync_owner_keys(
        &self,
        store: &mut Store,
        owner: DidNostr,
        generation: u64,
        now: UnixTime,
    ) -> Result<(), SignerBridgeError> {
        let keys: Vec<AppKey> = store
            .app_keys()?
            .into_iter()
            .filter(|k| k.owner() == owner && k.generation() == generation && !k.is_destroyed())
            .collect();
        for key in keys {
            if key.is_destroy_pending() {
                let rev = key.key_rev().saturating_add(1);
                let resp = self.client.destroy(&key.pk(), rev)?;
                store.record_app_key_confirmation(
                    key.pk(),
                    &KeyConfirmation {
                        state: ConfirmedKeyState::Destroyed,
                        rev: resp.rev,
                        boot: resp.boot.to_hex(),
                    },
                )?;
                store.mark_app_key_destroyed(Actor::System, key.pk(), generation, None, now)?;
            } else if key.is_enabled() && key.reasons().is_empty() {
                let resp = match self.client.enable(&key.pk(), key.key_rev()) {
                    Ok(resp) => resp,
                    Err(ClientError::Refused {
                        code,
                        current: Some(cur),
                        ..
                    }) if code == wire::codes::STALE_REVISION => {
                        self.client.enable(&key.pk(), cur.rev.saturating_add(1))?
                    }
                    Err(err) => return Err(err.into()),
                };
                store.record_app_key_confirmation(
                    key.pk(),
                    &KeyConfirmation {
                        state: ConfirmedKeyState::Enabled,
                        rev: resp.rev,
                        boot: resp.boot.to_hex(),
                    },
                )?;
            } else {
                let resp = match self.client.disable(&key.pk(), key.key_rev()) {
                    Ok(resp) => resp,
                    Err(ClientError::Refused {
                        code,
                        current: Some(cur),
                        ..
                    }) if code == wire::codes::STALE_REVISION => {
                        self.client.disable(&key.pk(), cur.rev.saturating_add(1))?
                    }
                    Err(err) => return Err(err.into()),
                };
                store.record_app_key_confirmation(
                    key.pk(),
                    &KeyConfirmation {
                        state: ConfirmedKeyState::Disabled,
                        rev: resp.rev,
                        boot: resp.boot.to_hex(),
                    },
                )?;
            }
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
