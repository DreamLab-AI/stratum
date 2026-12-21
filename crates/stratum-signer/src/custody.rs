//! The signer's operations, independent of any socket: the keys, their
//! revisions and windows, and every signature the signer makes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use stratum_node_core::{
    federation_content_fits, DidNostr, FederationRumor, PodPath, SignedEvent, UnixTime,
    UnsignedEvent, HTTP_AUTH_KIND, NIP59_GIFT_WRAP_KIND, NIP59_SEAL_KIND, SECRET_RECIPIENT_DOMAIN,
    SECRET_RECIPIENT_KIND,
};
use zeroize::Zeroizing;

use crate::backup::ExportError;
use crate::export::{self, exported};
use crate::keylock::KeyLock;
use crate::keys::{
    valid_installation, valid_origin, AppKeyMeta, AppRecord, KeysDir, KeysError, Record,
    MAX_APP_KEYS,
};
use crate::keystore::{Created, KeyMaterial};
use crate::secrets::Secrets;
use crate::signer::{
    APP_DATA_KIND, ARCHIVE_MANIFEST_DOMAIN, AUDIT_CHECKPOINT_DOMAIN, BACKUP_MANIFEST_DOMAIN,
    MAX_CHALLENGE_LEN, MIN_CHALLENGE_LEN, RESTORE_PROOF_DOMAIN,
};
use crate::wire::{
    codes, BootId, ChallengeKey, CreateKeyRequest, CreateKeyResponse, ExportResponse,
    FederationUnwrapRequest, FederationUnwrapResponse, FederationWrapRequest,
    FederationWrapResponse, KeyListEntry, KeyListResponse, KeyState, KeyStateResponse, LeaseId,
    Nip98Request, NodeSignRequest, StaleRevision,
};

/// The most windows one key may have open at once.
pub const MAX_WINDOWS_PER_KEY: usize = 16;

/// The furthest ahead a window's `until` may be: one day. A lease lasts at
/// most an hour, so this only refuses nonsense.
pub const MAX_WINDOW_SECS: u64 = 86_400;

/// How many times signing draws fresh auxiliary randomness when the derived
/// BIP-340 nonce is zero, which has negligible probability.
const MAX_SIGN_ATTEMPTS: usize = 2;

mod secret_ops;

/// The HTTP methods an application key may sign.
const APP_METHODS: [&str; 4] = ["GET", "HEAD", "PUT", "DELETE"];

/// The prefix every path an application key signs for starts with.
const PODS_PREFIX: &str = "/pods/";

/// The signer's clock, in whole Unix seconds.
///
/// [`Clock::system`] reads the operating system's clock. [`Clock::manual`]
/// returns a clock and a handle that sets it, for tests.
#[derive(Clone)]
pub struct Clock(Arc<dyn Fn() -> UnixTime + Send + Sync>);

impl Clock {
    /// The operating system's clock.
    pub fn system() -> Self {
        Self(Arc::new(|| {
            UnixTime::from_secs(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_secs()),
            )
        }))
    }

    /// A clock that reads whatever its [`ManualClock`] handle last set,
    /// starting at `start`.
    ///
    /// # Panics
    ///
    /// Panics if the clock's lock is poisoned, which only an earlier panic while
    /// holding it can cause.
    pub fn manual(start: UnixTime) -> (Self, ManualClock) {
        let now = Arc::new(Mutex::new(start));
        let reader = Arc::clone(&now);
        let clock = Self(Arc::new(move || {
            *reader.lock().expect("manual clock lock poisoned")
        }));
        (clock, ManualClock(now))
    }

    /// Returns the current time.
    pub fn now(&self) -> UnixTime {
        (self.0)()
    }
}

impl fmt::Debug for Clock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Clock").field(&self.now()).finish()
    }
}

/// The handle that sets a [`Clock::manual`] clock.
#[derive(Debug, Clone)]
pub struct ManualClock(Arc<Mutex<UnixTime>>);

impl ManualClock {
    /// Sets the time.
    ///
    /// # Panics
    ///
    /// Panics if the clock's lock is poisoned, which only an earlier panic while
    /// holding it can cause.
    pub fn set(&self, now: UnixTime) {
        *self.0.lock().expect("manual clock lock poisoned") = now;
    }
}

/// One application key in memory: its record and its open windows.
struct AppKey {
    record: AppRecord,
    /// Open windows by lease, each with the Unix second it closes at.
    windows: BTreeMap<LeaseId, u64>,
    /// The secrets already released, by lease and name. Dropped with the
    /// lease's window, so it holds at most as many leases as there are
    /// windows.
    released: BTreeSet<(LeaseId, String)>,
    /// Set once the record is unlinked; the entry may still be held by a
    /// request that looked it up before.
    destroyed: bool,
    /// Set when a disable or destroy failed its write: the key signs
    /// nothing and opens no window, while `record` still says what is on
    /// disk, so answers and the list never claim a state that was not
    /// written. Cleared by the next successful write.
    halted: bool,
}

impl AppKey {
    fn open_windows(&mut self, now: u64) -> usize {
        self.windows.retain(|_, until| *until > now);
        let windows = &self.windows;
        self.released
            .retain(|(lease, _)| windows.contains_key(lease));
        self.windows.len()
    }
}

/// A refusal: an error code with its HTTP status and a fixed message, and
/// for `stale_revision` the key's current revision and state.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct Refusal {
    /// The HTTP status.
    pub status: u16,
    /// One of the [`codes`].
    pub code: &'static str,
    /// A fixed message that never names a secret.
    pub message: &'static str,
    /// For `stale_revision`: the key's current revision and state.
    pub current: Option<StaleRevision>,
}

impl Refusal {
    pub(crate) const fn new(status: u16, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message,
            current: None,
        }
    }

    fn unknown_key() -> Self {
        Self::new(
            404,
            codes::UNKNOWN_KEY,
            "no application key with this public key",
        )
    }

    fn key_disabled() -> Self {
        Self::new(403, codes::KEY_DISABLED, "the key may not sign")
    }

    fn outside_pod() -> Self {
        Self::new(
            403,
            codes::OUTSIDE_POD,
            "the url is not a non-acl path in the key owner's pod at the key's origin",
        )
    }

    fn payload_rule() -> Self {
        Self::new(
            400,
            codes::PAYLOAD_RULE,
            "payload_sha256 must be 64 lower-case hex digits, present for PUT only",
        )
    }

    fn internal() -> Self {
        Self::new(500, codes::INTERNAL, "the signer failed")
    }

    fn stale(current: StaleRevision) -> Self {
        Self {
            status: 409,
            code: codes::STALE_REVISION,
            message: "the key is at or past this revision in another state",
            current: Some(current),
        }
    }
}

/// The key change an enable, disable or destroy asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeyChange {
    /// Let the key sign within windows.
    Enable,
    /// Stop the key signing and close its windows.
    Disable,
    /// Delete the key's record.
    Destroy,
}

impl KeyChange {
    const fn target(self) -> KeyState {
        match self {
            Self::Enable => KeyState::Enabled,
            Self::Disable => KeyState::Disabled,
            Self::Destroy => KeyState::Destroyed,
        }
    }
}

/// Every key the signer holds, and the operations on them.
///
/// The node key is held apart from the application keys and is reachable
/// only through the node purposes and restore challenges; no application
/// key operation accepts it. Application keys each sit behind their own
/// lock: a state change writes and syncs the record under that lock before
/// it answers, and a signature checks state and window under the same lock
/// at the moment it is made. On that lock administration goes first: a
/// disable, or a window opened or closed, waits for the one signature being
/// made and never for the signing requests waiting behind it.
pub struct Custody {
    dir: KeysDir,
    node: KeyMaterial,
    apps: RwLock<BTreeMap<DidNostr, Arc<KeyLock<AppKey>>>>,
    /// The highest revision each key destroyed by this process was
    /// destroyed at. In memory only: keystore version 2 unlinks the record
    /// and has no place to keep it. One entry per key this process held or
    /// damaged record it unlinked, so it is bounded by what this process
    /// created or found at start.
    tombstones: Mutex<BTreeMap<DidNostr, u64>>,
    damaged: Mutex<Vec<String>>,
    /// Serialises creation, so the installation check and the count bound
    /// hold.
    create: Mutex<()>,
    boot: BootId,
    clock: Clock,
    /// How many NIP-98 signatures this process has made.
    nip98_signed: AtomicU64,
    /// The secrets volume, when the signer was started with one.
    secrets: Option<Secrets>,
}

impl fmt::Debug for Custody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Custody")
            .field("node", &self.node.did())
            .field("boot", &self.boot)
            .finish_non_exhaustive()
    }
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Custody>();
};

impl Custody {
    /// Opens the keystore in `keys_dir` with the system clock.
    ///
    /// Leftover temporary files are removed. A directory with no key yet
    /// (a recipients file may exist) gets a fresh node key, then the version
    /// marker. Unusable entries are listed in [`KeyListResponse::damaged`]
    /// and never used. A fresh boot identifier is drawn, and no window is
    /// open.
    ///
    /// # Errors
    ///
    /// Returns [`KeysError`] when the directory fails its checks, its
    /// marker names an unknown version, it holds no node key or more than
    /// one, it holds files but no marker, or a read or write fails.
    pub fn open(keys_dir: &Path) -> Result<Self, KeysError> {
        Self::open_with_clock(keys_dir, Clock::system())
    }

    /// As [`open`](Self::open), with `clock` in place of the system clock.
    ///
    /// # Errors
    ///
    /// As for [`open`](Self::open).
    pub fn open_with_clock(keys_dir: &Path, clock: Clock) -> Result<Self, KeysError> {
        let dir = KeysDir::open(keys_dir)?;
        let loaded = dir.load_for_serving()?;
        let mut boot = [0u8; 16];
        getrandom::fill(&mut boot).map_err(|_| KeysError::Randomness)?;
        let apps = loaded
            .apps
            .into_iter()
            .map(|record| {
                let pk = record.material.did();
                let key = AppKey {
                    record,
                    windows: BTreeMap::new(),
                    released: BTreeSet::new(),
                    destroyed: false,
                    halted: false,
                };
                (pk, Arc::new(KeyLock::new(key)))
            })
            .collect();
        Ok(Self {
            dir,
            node: loaded.node,
            apps: RwLock::new(apps),
            tombstones: Mutex::new(BTreeMap::new()),
            damaged: Mutex::new(loaded.damaged),
            create: Mutex::new(()),
            boot: BootId::from_bytes(boot),
            clock,
            nip98_signed: AtomicU64::new(0),
            secrets: None,
        })
    }

    /// Returns this process's boot identifier.
    pub fn boot(&self) -> BootId {
        self.boot
    }

    /// Returns the node key's DID.
    pub fn node_did(&self) -> DidNostr {
        self.node.did()
    }

    /// Returns how many NIP-98 signatures this process has made: counted
    /// at the signing step, so a refusal that came after a signature would
    /// still show here.
    pub fn nip98_signatures(&self) -> u64 {
        self.nip98_signed.load(Ordering::Relaxed)
    }

    fn now(&self) -> u64 {
        self.clock.now().as_secs()
    }

    /// Looks up an application key. The node key is never found here.
    fn app(&self, pk: &DidNostr) -> Option<Arc<KeyLock<AppKey>>> {
        self.apps
            .read()
            .expect("key table lock poisoned")
            .get(pk)
            .map(Arc::clone)
    }

    /// `POST /v1/keys`: makes a new application key, disabled at revision 1.
    ///
    /// Idempotent by installation: a key for the same installation with the
    /// same owner, generation and origin is returned as it is, after the
    /// directory is synced. The hard link of the new record is the commit
    /// point: if removing the temporary or syncing the directory fails after
    /// it, the key is held and listed and the answer is 500, so a retry
    /// returns that key (synced) rather than making a second.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 400 `bad_request` for an installation or origin
    /// outside its grammar, 409 `installation_conflict` when the
    /// installation has a key with other attributes, 409 `too_many_keys` at
    /// [`MAX_APP_KEYS`], 500 `internal` when the write fails.
    ///
    /// # Panics
    ///
    /// Panics if a key lock is poisoned, which only an earlier panic while
    /// holding it can cause.
    pub fn create_key(&self, request: &CreateKeyRequest) -> Result<CreateKeyResponse, Refusal> {
        if !valid_installation(&request.installation) || !valid_origin(&request.origin) {
            return Err(Refusal::new(
                400,
                codes::BAD_REQUEST,
                "installation or origin is malformed",
            ));
        }
        let meta = AppKeyMeta {
            installation: request.installation.clone(),
            owner: request.owner,
            generation: request.generation,
            origin: request.origin.clone(),
        };
        let _create = self.create.lock().expect("create lock poisoned");
        let existing: Vec<Arc<KeyLock<AppKey>>> = self
            .apps
            .read()
            .expect("key table lock poisoned")
            .values()
            .map(Arc::clone)
            .collect();
        for entry in &existing {
            let key = entry.lock();
            if key.destroyed || key.record.meta.installation != meta.installation {
                continue;
            }
            if key.record.meta == meta {
                // The record may be the one a failed create linked; it is
                // answered only once the directory entry is durable.
                self.dir.sync().map_err(|_| Refusal::internal())?;
                return Ok(CreateKeyResponse {
                    pk: key.record.material.did(),
                    rev: key.record.rev,
                    boot: self.boot,
                });
            }
            return Err(Refusal::new(
                409,
                codes::INSTALLATION_CONFLICT,
                "this installation has a key with other attributes",
            ));
        }
        if existing.len() >= MAX_APP_KEYS {
            return Err(Refusal::new(
                409,
                codes::TOO_MANY_KEYS,
                "the keystore holds the most application keys it may",
            ));
        }
        let material = KeyMaterial::generate().map_err(|_| Refusal::internal())?;
        let pk = material.did();
        if pk == self.node.did() {
            return Err(Refusal::internal());
        }
        let record = Record::App(AppRecord {
            material,
            meta,
            rev: 1,
            state: KeyState::Disabled,
        });
        let written = match self.dir.create_record_linked(&record) {
            Ok(Created::Written) => true,
            Err(failed) if failed.linked => false,
            Ok(Created::AlreadyExists) | Err(_) => return Err(Refusal::internal()),
        };
        let Record::App(record) = record else {
            return Err(Refusal::internal());
        };
        let rev = record.rev;
        self.apps.write().expect("key table lock poisoned").insert(
            pk,
            Arc::new(KeyLock::new(AppKey {
                record,
                windows: BTreeMap::new(),
                released: BTreeSet::new(),
                destroyed: false,
                halted: false,
            })),
        );
        if !written {
            tracing::warn!(pk = %pk.to_hex(), "application key linked but not synced");
            return Err(Refusal::internal());
        }
        tracing::info!(pk = %pk.to_hex(), "application key created");
        Ok(CreateKeyResponse {
            pk,
            rev,
            boot: self.boot,
        })
    }

    /// `POST /v1/keys/{pk}/enable`, `/disable` and `/destroy`.
    ///
    /// The change is made only at a revision above the key's; the record is
    /// written and synced before this returns. The same change repeated at
    /// the key's current revision answers the current state (idempotent);
    /// any other change at or below it is `stale_revision`. Disable and
    /// destroy close every window of the key and stop it signing before the
    /// write, and stay in effect if the write fails (the answer is then 500
    /// and the recorded revision and state stay those on disk, so a retry
    /// applies and nothing claims the change was made).
    ///
    /// A key this process destroyed keeps its destroy revision in memory: a
    /// change at or below it is `stale_revision` with state `destroyed`, the
    /// same destroy repeated is answered again, and a later destroy raises
    /// it. A destroy of a key the signer does not hold and has no such
    /// revision for (one destroyed before this process started, or a record
    /// listed as damaged) unlinks any record under its name, syncs the
    /// directory and answers `destroyed` at the revision asked.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 404 `unknown_key` for an enable or disable of a key
    /// the signer does not hold (the node key included) above any
    /// remembered destroy revision, 409 `stale_revision` with the current
    /// revision and state, 500 `internal` when the write fails.
    ///
    /// # Panics
    ///
    /// Panics if a key lock is poisoned, which only an earlier panic while
    /// holding it can cause.
    pub fn change_key(
        &self,
        pk: &DidNostr,
        change: KeyChange,
        rev: u64,
    ) -> Result<KeyStateResponse, Refusal> {
        if *pk == self.node.did() {
            return Err(Refusal::unknown_key());
        }
        let Some(entry) = self.app(pk) else {
            return self.change_absent_key(pk, change, rev);
        };
        let mut key = entry.lock();
        if key.destroyed {
            // Destroyed while this request waited for the lock; its
            // tombstone was recorded before the entry was dropped.
            drop(key);
            return self.change_absent_key(pk, change, rev);
        }
        let current = StaleRevision {
            rev: key.record.rev,
            state: key.record.state,
        };
        if rev <= key.record.rev {
            if rev == key.record.rev && key.record.state == change.target() {
                return Ok(KeyStateResponse {
                    pk: *pk,
                    state: key.record.state,
                    rev,
                    boot: self.boot,
                });
            }
            return Err(Refusal::stale(current));
        }
        // Disable and destroy take effect in memory before the write and
        // stay in effect if it fails: the key stops signing at once, and the
        // revision stays where it was, so the controller's retry applies.
        if change != KeyChange::Enable {
            key.halted = true;
            key.windows.clear();
            key.released.clear();
        }
        match change {
            KeyChange::Enable | KeyChange::Disable => {
                let previous = (key.record.rev, key.record.state);
                key.record.rev = rev;
                key.record.state = change.target();
                if self.dir.replace_record(&key.record).is_err() {
                    // The rename may or may not have happened; the next
                    // start reads whichever record is on disk. Memory keeps
                    // the one known to have been written.
                    (key.record.rev, key.record.state) = previous;
                    return Err(Refusal::internal());
                }
                key.halted = false;
            }
            KeyChange::Destroy => {
                // The records go first: if this fails the key is still
                // there and the retry removes them; if the key's own
                // record cannot then be unlinked, the retry finds the
                // records already gone.
                self.remove_secrets(pk)?;
                if self.dir.remove(&pk.to_hex()).is_err() {
                    return Err(Refusal::internal());
                }
                key.destroyed = true;
                key.record.rev = rev;
                self.remember_destroyed(pk, rev);
                drop(key);
                self.apps
                    .write()
                    .expect("key table lock poisoned")
                    .remove(pk);
                tracing::info!(pk = %pk.to_hex(), rev, "application key destroyed");
                return Ok(KeyStateResponse {
                    pk: *pk,
                    state: KeyState::Destroyed,
                    rev,
                    boot: self.boot,
                });
            }
        }
        tracing::info!(pk = %pk.to_hex(), rev, state = %change.target(), "application key changed");
        Ok(KeyStateResponse {
            pk: *pk,
            state: change.target(),
            rev,
            boot: self.boot,
        })
    }

    /// Raises the remembered destroy revision of `pk` to `rev`.
    fn remember_destroyed(&self, pk: &DidNostr, rev: u64) {
        let mut tombstones = self.tombstones.lock().expect("tombstone lock poisoned");
        let highest = tombstones.entry(*pk).or_insert(rev);
        *highest = (*highest).max(rev);
    }

    /// An enable, disable or destroy of a key the signer does not hold.
    fn change_absent_key(
        &self,
        pk: &DidNostr,
        change: KeyChange,
        rev: u64,
    ) -> Result<KeyStateResponse, Refusal> {
        let destroyed_at = self
            .tombstones
            .lock()
            .expect("tombstone lock poisoned")
            .get(pk)
            .copied();
        let destroyed = |rev| KeyStateResponse {
            pk: *pk,
            state: KeyState::Destroyed,
            rev,
            boot: self.boot,
        };
        match (change, destroyed_at) {
            (KeyChange::Destroy, Some(at)) if rev == at => Ok(destroyed(rev)),
            (_, Some(at)) if rev <= at => Err(Refusal::stale(StaleRevision {
                rev: at,
                state: KeyState::Destroyed,
            })),
            (KeyChange::Destroy, _) => {
                // A record under this name may still be on disk, listed as
                // damaged; destroy unlinks it all the same, and syncs the
                // directory whether or not it was there.
                self.remove_secrets(pk)?;
                let removed = self
                    .dir
                    .remove(&pk.to_hex())
                    .map_err(|_| Refusal::internal())?;
                let name = pk.to_hex();
                self.damaged
                    .lock()
                    .expect("damaged list lock poisoned")
                    .retain(|entry| *entry != name);
                // Remembered only when a record was there or one is already
                // remembered, so the set stays bounded by the keys and
                // damaged records this process saw.
                if removed || destroyed_at.is_some() {
                    self.remember_destroyed(pk, rev);
                }
                Ok(destroyed(rev))
            }
            _ => Err(Refusal::unknown_key()),
        }
    }

    /// `POST /v1/keys/{pk}/window`: opens (or extends) the window for one
    /// lease. Windows live in memory only.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 404 `unknown_key` (the node key included), 409
    /// `key_not_enabled` for a disabled key, 400 `bad_window` for an
    /// `until` not in the future or more than [`MAX_WINDOW_SECS`] ahead,
    /// 409 `too_many_windows` beyond [`MAX_WINDOWS_PER_KEY`].
    ///
    /// # Panics
    ///
    /// Panics if a key lock is poisoned, which only an earlier panic while
    /// holding it can cause.
    pub fn open_window(
        &self,
        pk: &DidNostr,
        lease: LeaseId,
        until: u64,
    ) -> Result<BootId, Refusal> {
        if *pk == self.node.did() {
            return Err(Refusal::unknown_key());
        }
        let entry = self.app(pk).ok_or_else(Refusal::unknown_key)?;
        let mut key = entry.lock();
        if key.destroyed {
            return Err(Refusal::unknown_key());
        }
        if key.record.state != KeyState::Enabled || key.halted {
            return Err(Refusal::new(
                409,
                codes::KEY_NOT_ENABLED,
                "a window cannot be opened on a disabled key",
            ));
        }
        let now = self.now();
        if until <= now || until - now > MAX_WINDOW_SECS {
            return Err(Refusal::new(
                400,
                codes::BAD_WINDOW,
                "until must be in the future and at most a day ahead",
            ));
        }
        key.open_windows(now);
        if !key.windows.contains_key(&lease) && key.windows.len() >= MAX_WINDOWS_PER_KEY {
            return Err(Refusal::new(
                409,
                codes::TOO_MANY_WINDOWS,
                "the key has the most open windows it may",
            ));
        }
        key.windows.insert(lease, until);
        Ok(self.boot)
    }

    /// `DELETE /v1/keys/{pk}/window/{lease}`: closes one window. Closing a
    /// window that is not open succeeds.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 404 `unknown_key` for the node key. A key the signer
    /// does not hold has no window, so its close succeeds.
    ///
    /// # Panics
    ///
    /// Panics if a key lock is poisoned, which only an earlier panic while
    /// holding it can cause.
    pub fn close_window(&self, pk: &DidNostr, lease: LeaseId) -> Result<BootId, Refusal> {
        if *pk == self.node.did() {
            return Err(Refusal::unknown_key());
        }
        if let Some(entry) = self.app(pk) {
            let mut key = entry.lock();
            key.windows.remove(&lease);
            key.released.retain(|(held, _)| *held != lease);
        }
        Ok(self.boot)
    }

    /// `GET /v1/keys`: every application key, the damaged entries, the
    /// node key and the boot identifier.
    ///
    /// # Panics
    ///
    /// Panics if a key lock is poisoned, which only an earlier panic while
    /// holding it can cause.
    pub fn list_keys(&self) -> KeyListResponse {
        let now = self.now();
        let entries: Vec<Arc<KeyLock<AppKey>>> = self
            .apps
            .read()
            .expect("key table lock poisoned")
            .values()
            .map(Arc::clone)
            .collect();
        let mut keys = Vec::with_capacity(entries.len());
        for entry in entries {
            let mut key = entry.lock();
            if key.destroyed {
                continue;
            }
            let windows = u32::try_from(key.open_windows(now)).unwrap_or(u32::MAX);
            let record = &key.record;
            keys.push(KeyListEntry {
                pk: record.material.did(),
                installation: record.meta.installation.clone(),
                owner: record.meta.owner,
                generation: record.meta.generation,
                origin: record.meta.origin.clone(),
                state: record.state,
                rev: record.rev,
                windows,
            });
        }
        keys.sort_by_key(|entry| entry.pk.to_hex());
        KeyListResponse {
            boot: self.boot,
            node: self.node.did(),
            keys,
            damaged: self
                .damaged
                .lock()
                .expect("damaged list lock poisoned")
                .clone(),
        }
    }

    /// `POST /v1/nip98`: signs one request as an application key.
    ///
    /// Checks, in order: the method is `GET`, `HEAD`, `PUT` or `DELETE`;
    /// `payload_sha256` is 64 lower-case hex digits and present exactly for
    /// `PUT`; the key is an application key the signer holds; the URL is
    /// exactly the key's origin followed by a path that passes the gate's
    /// path grammar, lies in `/pods/<owner>/` of the key's owner, has no
    /// query or fragment, and is not an ACL; then, under the key's lock, the
    /// key is enabled and a window for this lease is open by the signer's
    /// clock. The event is built here: kind 27235, tags `u`, `method`,
    /// `payload` when there is a body, and `["nonce", <32 hex>]` from the
    /// operating system's generator; `created_at` from the signer's clock;
    /// empty content.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 400 `bad_method`, 400 `payload_rule`, 403
    /// `key_disabled` (also for an unknown key and the node key), 403
    /// `outside_pod`, 403 `no_window`, 500 `internal`.
    ///
    /// # Panics
    ///
    /// Panics if a key lock is poisoned, which only an earlier panic while
    /// holding it can cause.
    pub fn sign_nip98(&self, request: &Nip98Request) -> Result<String, Refusal> {
        if !APP_METHODS.contains(&request.method.as_str()) {
            return Err(Refusal::new(
                400,
                codes::BAD_METHOD,
                "the method must be GET, HEAD, PUT or DELETE",
            ));
        }
        let payload = match (&request.payload_sha256, request.method.as_str()) {
            (Some(hash), "PUT") if hash.len() == 64 && is_lower_hex(hash) => Some(hash.clone()),
            (None, "GET" | "HEAD" | "DELETE") => None,
            _ => return Err(Refusal::payload_rule()),
        };
        if request.pk == self.node.did() {
            return Err(Refusal::key_disabled());
        }
        let entry = self.app(&request.pk).ok_or_else(Refusal::key_disabled)?;
        // Behind any administrator: a disable waits for the signature
        // being made, never for the requests queued here.
        let key = entry.lock_to_sign();
        if key.destroyed {
            return Err(Refusal::key_disabled());
        }
        check_url(&request.url, &key.record.meta)?;
        if key.record.state != KeyState::Enabled || key.halted {
            return Err(Refusal::key_disabled());
        }
        let now = self.clock.now();
        match key.windows.get(&request.lease) {
            Some(until) if *until > now.as_secs() => {}
            _ => {
                return Err(Refusal::new(
                    403,
                    codes::NO_WINDOW,
                    "no window is open for this key and lease",
                ))
            }
        }
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| Refusal::internal())?;
        let mut event = UnsignedEvent::new(HTTP_AUTH_KIND, now)
            .with_tag(["u", request.url.as_str()])
            .with_tag(["method", request.method.as_str()]);
        if let Some(hash) = payload {
            event = event.with_tag(["payload".to_owned(), hash]);
        }
        event = event.with_tag(["nonce".to_owned(), hex::encode(nonce)]);
        let signed = sign_with(&key.record.material, &event)?;
        drop(key);
        self.nip98_signed.fetch_add(1, Ordering::Relaxed);
        let token = base64::engine::general_purpose::STANDARD.encode(signed.to_json());
        Ok(format!("Nostr {token}"))
    }

    /// `POST /v1/node/sign`: signs node content under its purpose's fixed
    /// kind and domain tag. Manifests must name this node in `node_did`.
    /// The content is re-serialised from the parsed schema, so what is
    /// signed is exactly the schema's fields.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 400 `content_schema` for a manifest naming another
    /// node, 400 `bad_challenge` for a restore challenge outside 16 to 256
    /// bytes of lower-case hex, 500 `internal`.
    pub fn sign_node(&self, request: &NodeSignRequest) -> Result<SignedEvent, Refusal> {
        let now = self.clock.now();
        let schema = || {
            Refusal::new(
                400,
                codes::CONTENT_SCHEMA,
                "the content does not match the purpose's schema",
            )
        };
        let event = match request {
            NodeSignRequest::BackupManifest(manifest) => {
                if manifest.node_did != self.node.did() {
                    return Err(schema());
                }
                let json = serde_json::to_string(manifest).map_err(|_| schema())?;
                UnsignedEvent::new(APP_DATA_KIND, now)
                    .with_tag(["d", BACKUP_MANIFEST_DOMAIN])
                    .with_content(json)
            }
            NodeSignRequest::ArchiveManifest(manifest) => {
                if manifest.node_did != self.node.did() {
                    return Err(schema());
                }
                let json = serde_json::to_string(manifest).map_err(|_| schema())?;
                UnsignedEvent::new(APP_DATA_KIND, now)
                    .with_tag(["d", ARCHIVE_MANIFEST_DOMAIN])
                    .with_content(json)
            }
            NodeSignRequest::AuditCheckpoint(checkpoint) => {
                if checkpoint.node_did != self.node.did() {
                    return Err(schema());
                }
                let json = serde_json::to_string(checkpoint).map_err(|_| schema())?;
                UnsignedEvent::new(APP_DATA_KIND, now)
                    .with_tag(["d", AUDIT_CHECKPOINT_DOMAIN])
                    .with_content(json)
            }
            NodeSignRequest::RestoreProof(content) => restore_proof_event(&content.challenge, now)?,
            NodeSignRequest::SecretRecipient => {
                let secrets = self.secrets_volume()?;
                UnsignedEvent::new(SECRET_RECIPIENT_KIND, now)
                    .with_tag(["d", SECRET_RECIPIENT_DOMAIN])
                    .with_content(secrets.recipient().to_string())
            }
        };
        sign_with(&self.node, &event)
    }

    /// `POST /v1/challenge`: answers a restore challenge with the node key
    /// or an application key, in any state but destroyed, so a restored
    /// keystore's disabled keys can prove they are present.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 404 `unknown_key`, 400 `bad_challenge`, 500
    /// `internal`.
    ///
    /// # Panics
    ///
    /// Panics if a key lock is poisoned, which only an earlier panic while
    /// holding it can cause.
    pub fn answer_challenge(
        &self,
        pk: ChallengeKey,
        challenge: &str,
    ) -> Result<SignedEvent, Refusal> {
        let event = restore_proof_event(challenge, self.clock.now())?;
        match pk {
            ChallengeKey::Node => sign_with(&self.node, &event),
            ChallengeKey::App(pk) => {
                if pk == self.node.did() {
                    return Err(Refusal::unknown_key());
                }
                let entry = self.app(&pk).ok_or_else(Refusal::unknown_key)?;
                let key = entry.lock();
                if key.destroyed {
                    return Err(Refusal::unknown_key());
                }
                sign_with(&key.record.material, &event)
            }
        }
    }

    /// `POST /v1/export`: encrypts the whole keystore to the recipients in
    /// the signer's own configuration, read afresh from the `keys`
    /// directory.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 409 `no_recipients` when none is configured, 500
    /// `internal` when the configuration cannot be read or encryption
    /// fails.
    ///
    /// # Panics
    ///
    /// Panics if a key lock is poisoned, which only an earlier panic while
    /// holding it can cause.
    pub fn export(&self) -> Result<ExportResponse, Refusal> {
        let recipients = self
            .dir
            .read_recipients()
            .map_err(|_| Refusal::internal())?;
        if recipients.is_empty() {
            return Err(Refusal::new(
                409,
                codes::NO_RECIPIENTS,
                "no export recipient is configured",
            ));
        }
        let entries: Vec<Arc<KeyLock<AppKey>>> = self
            .apps
            .read()
            .expect("key table lock poisoned")
            .values()
            .map(Arc::clone)
            .collect();
        let guards: Vec<_> = entries.iter().map(|entry| entry.lock()).collect();
        let records: Vec<&AppRecord> = guards
            .iter()
            .filter(|key| !key.destroyed)
            .map(|key| &key.record)
            .collect();
        let mut keys: Vec<_> = records.iter().map(|record| exported(record)).collect();
        keys.sort_by_key(|key| key.pk.to_hex());
        let plaintext =
            export::build_plaintext(&self.node, &records).map_err(|_| Refusal::internal())?;
        drop(guards);
        let ciphertext = export::encrypt(&plaintext, &recipients).map_err(|err| match err {
            ExportError::NoRecipients => Refusal::new(
                409,
                codes::NO_RECIPIENTS,
                "no export recipient is configured",
            ),
            _ => Refusal::internal(),
        })?;
        Ok(ExportResponse {
            ciphertext: base64::engine::general_purpose::STANDARD.encode(ciphertext),
            recipients: recipients.iter().map(ToString::to_string).collect(),
            node: self.node.did(),
            keys,
        })
    }

    /// `POST /v1/federation/wrap`: seals a rumor with this node's key (kind
    /// `13`) and gift-wraps it with a fresh ephemeral key (kind `1059`) for
    /// `request.peer` using NIP-44 v2.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 400 `bad_request` when the content is empty or exceeds
    /// [`MAX_FEDERATION_CONTENT_BYTES`](stratum_node_core::MAX_FEDERATION_CONTENT_BYTES) as it sits in the rumor, escaped
    /// ([`federation_content_fits`]), 500 `internal` on random source or
    /// signing failure. The escaped measure keeps the sealed and wrapped
    /// event inside the receiving signer's 16 KiB request bound, and holds
    /// every caller to the limit the controller's routes apply.
    pub fn wrap_federation(
        &self,
        request: &FederationWrapRequest,
    ) -> Result<FederationWrapResponse, Refusal> {
        if request.content.is_empty() || !federation_content_fits(&request.content) {
            return Err(Refusal::new(
                400,
                codes::BAD_REQUEST,
                "federation message content must be 1..=4096 bytes as escaped in the rumor",
            ));
        }
        let sender_hex = self.node.did().to_hex();
        let rumor_id = FederationRumor::compute_id(
            &sender_hex,
            request.created_at.as_secs(),
            request.kind,
            &request.tags,
            &request.content,
        )
        .map_err(|_| Refusal::internal())?;
        let rumor = FederationRumor {
            id: rumor_id.clone(),
            pubkey: sender_hex,
            created_at: request.created_at.as_secs(),
            kind: request.kind,
            tags: request.tags.clone(),
            content: request.content.clone(),
        };
        let rumor_json = serde_json::to_vec(&rumor).map_err(|_| Refusal::internal())?;

        // Seal (kind 13): NIP-44 encrypted rumor, signed by this node's key.
        let seal_conv =
            crate::nip44::conversation_key(self.node.secret_bytes(), request.peer.as_bytes())
                .map_err(|_| Refusal::internal())?;
        let mut seal_nonce = [0u8; 32];
        getrandom::fill(&mut seal_nonce).map_err(|_| Refusal::internal())?;
        let seal_content = crate::nip44::encrypt(&seal_conv, &rumor_json, &seal_nonce)
            .map_err(|_| Refusal::internal())?;
        let seal_unsigned =
            UnsignedEvent::new(NIP59_SEAL_KIND, self.clock.now()).with_content(seal_content);
        let seal = sign_with(&self.node, &seal_unsigned)?;
        let seal_json = serde_json::to_vec(&seal).map_err(|_| Refusal::internal())?;

        // Gift wrap (kind 1059): NIP-44 encrypted seal, signed by a fresh ephemeral key.
        let ephemeral = KeyMaterial::generate().map_err(|_| Refusal::internal())?;
        let wrap_conv =
            crate::nip44::conversation_key(ephemeral.secret_bytes(), request.peer.as_bytes())
                .map_err(|_| Refusal::internal())?;
        let mut wrap_nonce = [0u8; 32];
        getrandom::fill(&mut wrap_nonce).map_err(|_| Refusal::internal())?;
        let wrap_content = crate::nip44::encrypt(&wrap_conv, &seal_json, &wrap_nonce)
            .map_err(|_| Refusal::internal())?;
        let wrap_unsigned = UnsignedEvent::new(NIP59_GIFT_WRAP_KIND, self.clock.now())
            .with_tag(["p", request.peer.to_hex().as_str()])
            .with_content(wrap_content);
        let wrap = sign_with(&ephemeral, &wrap_unsigned)?;

        Ok(FederationWrapResponse { rumor_id, wrap })
    }

    /// `POST /v1/federation/unwrap`: verifies and decrypts an inbound NIP-59
    /// gift-wrap (kind `1059`) addressed to this node key, verifies the inner
    /// kind `13` seal signature, and verifies `rumor.pubkey == seal.author()`
    /// and the canonical rumor ID.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 400 `bad_request` when the wrap is not kind `1059`, is
    /// not addressed to this node key, fails NIP-44 decryption, contains a
    /// forged or malformed seal, or carries a mismatched rumor.
    pub fn unwrap_federation(
        &self,
        request: &FederationUnwrapRequest,
    ) -> Result<FederationUnwrapResponse, Refusal> {
        let invalid = || Refusal::new(400, codes::BAD_REQUEST, "invalid NIP-59 federation wrap");
        if request.wrap.kind() != NIP59_GIFT_WRAP_KIND {
            return Err(invalid());
        }
        let own_hex = self.node.did().to_hex();
        let addressed_to_us = request
            .wrap
            .tags()
            .iter()
            .any(|tag| tag.len() >= 2 && tag[0] == "p" && tag[1] == own_hex);
        if !addressed_to_us {
            return Err(invalid());
        }

        // Decrypt outer wrap with node key + ephemeral wrap author.
        let wrap_conv = crate::nip44::conversation_key(
            self.node.secret_bytes(),
            request.wrap.author().as_bytes(),
        )
        .map_err(|_| invalid())?;
        let seal_bytes =
            crate::nip44::decrypt(&wrap_conv, request.wrap.content()).map_err(|_| invalid())?;
        let seal: SignedEvent = serde_json::from_slice(&seal_bytes).map_err(|_| invalid())?;
        if seal.kind() != NIP59_SEAL_KIND {
            return Err(invalid());
        }

        // Decrypt inner seal with node key + verified seal signer.
        let seal_conv =
            crate::nip44::conversation_key(self.node.secret_bytes(), seal.author().as_bytes())
                .map_err(|_| invalid())?;
        let rumor_bytes =
            crate::nip44::decrypt(&seal_conv, seal.content()).map_err(|_| invalid())?;
        let rumor: FederationRumor = serde_json::from_slice(&rumor_bytes).map_err(|_| invalid())?;
        if rumor.pubkey != seal.author().to_hex() || !rumor.has_valid_id() {
            return Err(invalid());
        }

        Ok(FederationUnwrapResponse {
            sender: seal.author(),
            rumor,
        })
    }
}

/// Builds the restore-proof event for a hex challenge.
fn restore_proof_event(challenge: &str, now: UnixTime) -> Result<UnsignedEvent, Refusal> {
    let bytes = challenge.len() / 2;
    if !challenge.len().is_multiple_of(2)
        || !(MIN_CHALLENGE_LEN..=MAX_CHALLENGE_LEN).contains(&bytes)
        || !is_lower_hex(challenge)
    {
        return Err(Refusal::new(
            400,
            codes::BAD_CHALLENGE,
            "the challenge must be 16 to 256 bytes of lower-case hex",
        ));
    }
    Ok(UnsignedEvent::new(APP_DATA_KIND, now)
        .with_tag(["d", RESTORE_PROOF_DOMAIN])
        .with_tag(["challenge", challenge]))
}

/// Checks a NIP-98 URL against a key's origin and owner.
fn check_url(url: &str, meta: &AppKeyMeta) -> Result<(), Refusal> {
    let path = url
        .strip_prefix(meta.origin.as_str())
        .filter(|path| path.starts_with(PODS_PREFIX))
        .ok_or_else(Refusal::outside_pod)?;
    if path.contains(['?', '#']) {
        return Err(Refusal::outside_pod());
    }
    let parsed = PodPath::parse(path).map_err(|_| Refusal::outside_pod())?;
    let owner_root = format!("{PODS_PREFIX}{}/", meta.owner.to_hex());
    if parsed.owner() != meta.owner || !path.starts_with(&owner_root) {
        return Err(Refusal::outside_pod());
    }
    // The contract's single ACL test in `stratum-node-core`.
    if parsed.is_acl() {
        return Err(Refusal::outside_pod());
    }
    Ok(())
}

fn is_lower_hex(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Signs `event` with `material`, drawing fresh auxiliary randomness.
fn sign_with(material: &KeyMaterial, event: &UnsignedEvent) -> Result<SignedEvent, Refusal> {
    for _ in 0..MAX_SIGN_ATTEMPTS {
        let mut aux = Zeroizing::new([0u8; 32]);
        getrandom::fill(aux.as_mut_slice()).map_err(|_| Refusal::internal())?;
        match material.key().sign_event(event, &aux) {
            Ok(signed) => return Ok(signed),
            Err(stratum_node_core::SignError::ZeroNonce) => {}
            Err(_) => return Err(Refusal::internal()),
        }
    }
    Err(Refusal::internal())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;

    use stratum_node_core::MAX_FEDERATION_CONTENT_BYTES;

    use super::*;
    use crate::testpoint;

    const T0: u64 = 1_764_720_000;

    fn owner() -> DidNostr {
        stratum_node_core::NostrSecretKey::from_hex(&"01".repeat(32))
            .expect("valid key")
            .public()
    }

    fn lease() -> LeaseId {
        LeaseId::from_bytes([1; 16])
    }

    fn fresh() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let keys = dir.path().join("keys");
        std::fs::create_dir(&keys).expect("keys dir");
        std::fs::set_permissions(&keys, std::fs::Permissions::from_mode(0o700)).expect("mode");
        (dir, keys)
    }

    fn open(keys: &Path) -> Custody {
        let (clock, _) = Clock::manual(UnixTime::from_secs(T0));
        Custody::open_with_clock(keys, clock).expect("open")
    }

    fn request(installation: &str) -> CreateKeyRequest {
        CreateKeyRequest {
            installation: installation.to_owned(),
            owner: owner(),
            generation: 1,
            origin: "https://node.example".to_owned(),
        }
    }

    fn create(custody: &Custody, installation: &str) -> DidNostr {
        custody
            .create_key(&request(installation))
            .expect("create")
            .pk
    }

    fn sign(custody: &Custody, pk: &DidNostr) -> Result<String, &'static str> {
        custody
            .sign_nip98(&Nip98Request {
                pk: *pk,
                lease: lease(),
                method: "GET".to_owned(),
                url: format!("https://node.example/pods/{}/reports/", owner().to_hex()),
                payload_sha256: None,
            })
            .map_err(|refusal| refusal.code)
    }

    fn state_of(custody: &Custody, pk: &DidNostr) -> Option<(KeyState, u64)> {
        custody
            .list_keys()
            .keys
            .iter()
            .find(|entry| entry.pk == *pk)
            .map(|entry| (entry.state, entry.rev))
    }

    fn key_files(keys: &Path) -> usize {
        std::fs::read_dir(keys)
            .expect("read")
            .filter(|entry| {
                entry
                    .as_ref()
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .len()
                    == 64
            })
            .count()
    }

    fn stale(
        result: Result<KeyStateResponse, Refusal>,
    ) -> Option<(u16, &'static str, StaleRevision)> {
        result.err().map(|refusal| {
            (
                refusal.status,
                refusal.code,
                refusal.current.expect("current"),
            )
        })
    }

    fn wrap_content(custody: &Custody, content: String) -> Result<(), (u16, &'static str)> {
        let peer = stratum_node_core::NostrSecretKey::from_hex(&"02".repeat(32))
            .expect("valid key")
            .public();
        custody
            .wrap_federation(&FederationWrapRequest {
                peer,
                kind: 14,
                tags: vec![vec!["p".to_owned(), peer.to_hex()]],
                content,
                created_at: UnixTime::from_secs(T0),
            })
            .map(drop)
            .map_err(|refusal| (refusal.status, refusal.code))
    }

    /// The signer holds rumor content to 4,096 bytes as it sits in the
    /// rumor, escaped, so every caller meets the same measure: 4,096
    /// quotes (8,192 escaped) are refused, while 4,096 plain bytes and
    /// 2,048 quotes (4,096 escaped) are wrapped. Empty content is refused.
    #[test]
    fn wrap_content_is_measured_escaped() {
        let (_dir, keys) = fresh();
        let custody = open(&keys);
        let refused = Err((400, codes::BAD_REQUEST));
        assert_eq!(
            wrap_content(&custody, "\"".repeat(MAX_FEDERATION_CONTENT_BYTES)),
            refused
        );
        assert_eq!(
            wrap_content(&custody, format!("x{}", "\"".repeat(2048))),
            refused,
            "one escaped byte over"
        );
        assert_eq!(wrap_content(&custody, String::new()), refused);
        assert_eq!(
            wrap_content(&custody, "x".repeat(MAX_FEDERATION_CONTENT_BYTES)),
            Ok(())
        );
        assert_eq!(wrap_content(&custody, "\"".repeat(2048)), Ok(()));
    }

    /// S09: a destroyed key's revision is remembered, so a delayed change
    /// at or below it is `stale_revision` with state `destroyed`.
    #[test]
    fn a_destroyed_keys_revision_refuses_delayed_changes() {
        let (_dir, keys) = fresh();
        let custody = open(&keys);
        let pk = create(&custody, "inst-a");
        custody
            .change_key(&pk, KeyChange::Disable, 4)
            .expect("disable");
        custody
            .change_key(&pk, KeyChange::Destroy, 5)
            .expect("destroy");
        let gone = StaleRevision {
            rev: 5,
            state: KeyState::Destroyed,
        };
        for (change, rev) in [
            (KeyChange::Destroy, 3),
            (KeyChange::Enable, 2),
            (KeyChange::Disable, 5),
            (KeyChange::Enable, 5),
        ] {
            assert_eq!(
                stale(custody.change_key(&pk, change, rev)),
                Some((409, codes::STALE_REVISION, gone)),
                "{change:?} at {rev}"
            );
        }
        let again = custody
            .change_key(&pk, KeyChange::Destroy, 5)
            .expect("the same destroy repeated");
        assert_eq!((again.state, again.rev), (KeyState::Destroyed, 5));
        assert_eq!(
            custody
                .change_key(&pk, KeyChange::Enable, 6)
                .err()
                .map(|refusal| refusal.code),
            Some(codes::UNKNOWN_KEY),
            "a change above the destroy names a key that no longer exists"
        );
        let later = custody
            .change_key(&pk, KeyChange::Destroy, 7)
            .expect("a later destroy");
        assert_eq!((later.state, later.rev), (KeyState::Destroyed, 7));
        assert_eq!(
            stale(custody.change_key(&pk, KeyChange::Destroy, 6)),
            Some((
                409,
                codes::STALE_REVISION,
                StaleRevision {
                    rev: 7,
                    state: KeyState::Destroyed
                }
            )),
            "the remembered revision rises with a later destroy"
        );
    }

    /// S10: a destroy whose directory sync failed is not acknowledged by a
    /// retry that finds the name already gone.
    #[test]
    fn a_retried_destroy_syncs_before_it_answers() {
        let (_dir, keys) = fresh();
        let custody = open(&keys);
        let pk = create(&custody, "inst-a");
        testpoint::fail("keys:sync", u32::MAX);
        let first = custody.change_key(&pk, KeyChange::Destroy, 2);
        assert_eq!(
            first.err().map(|refusal| refusal.status),
            Some(500),
            "sync fails"
        );
        assert!(!keys.join(pk.to_hex()).exists(), "the unlink happened");
        let retried = custody.change_key(&pk, KeyChange::Destroy, 2);
        assert_eq!(
            retried.err().map(|refusal| refusal.status),
            Some(500),
            "the retry meets ENOENT and must still sync"
        );
        testpoint::clear();
        let done = custody
            .change_key(&pk, KeyChange::Destroy, 2)
            .expect("the sync works");
        assert_eq!(done.state, KeyState::Destroyed);
    }

    /// S11: a create whose temporary unlink or directory sync fails after
    /// the link adopts the key; the retry returns it, makes no second key,
    /// and syncs before it answers.
    #[test]
    fn a_create_that_fails_after_the_link_adopts_the_key() {
        for point in ["keys:linked", "keys:sync"] {
            let (_dir, keys) = fresh();
            let custody = open(&keys);
            testpoint::fail(point, 1);
            let failed = custody.create_key(&request("inst-a"));
            testpoint::clear();
            assert_eq!(
                failed.err().map(|refusal| refusal.status),
                Some(500),
                "{point}: the create fails"
            );
            assert_eq!(
                key_files(&keys),
                2,
                "{point}: node key and the linked record"
            );
            assert_eq!(
                custody.list_keys().keys.len(),
                1,
                "{point}: the key is listed"
            );
            testpoint::fail("keys:sync", 1);
            assert_eq!(
                custody
                    .create_key(&request("inst-a"))
                    .err()
                    .map(|refusal| refusal.status),
                Some(500),
                "{point}: the retry syncs before it answers"
            );
            testpoint::clear();
            let retried = custody.create_key(&request("inst-a")).expect("retry");
            assert_eq!(key_files(&keys), 2, "{point}: no second key");
            assert_eq!(
                custody
                    .list_keys()
                    .keys
                    .iter()
                    .map(|k| k.pk)
                    .collect::<Vec<_>>(),
                vec![retried.pk],
                "{point}: the retry answers the adopted key"
            );
            drop(custody);
            let custody = open(&keys);
            assert_eq!(
                state_of(&custody, &retried.pk),
                Some((KeyState::Disabled, 1)),
                "{point}: on disk after restart"
            );
        }
    }

    /// S12 and E3b.2: a disable whose write fails stops the key signing at
    /// once, but the answers and the list keep reporting what is on disk,
    /// so a retry at the old revision is stale, not acknowledged.
    #[test]
    fn a_failed_disable_fails_closed_without_claiming_the_old_revision() {
        for point in ["keys:temp-written", "keys:renamed"] {
            let (_dir, keys) = fresh();
            let custody = open(&keys);
            let pk = create(&custody, "inst-a");
            custody
                .change_key(&pk, KeyChange::Enable, 2)
                .expect("enable");
            custody.open_window(&pk, lease(), T0 + 300).expect("window");
            assert!(sign(&custody, &pk).is_ok(), "{point}: signs before");

            testpoint::fail(point, 1);
            let failed = custody.change_key(&pk, KeyChange::Disable, 3);
            testpoint::clear();
            assert_eq!(
                failed.err().map(|r| r.status),
                Some(500),
                "{point}: write fails"
            );
            assert_eq!(
                sign(&custody, &pk),
                Err(codes::KEY_DISABLED),
                "{point}: stops at once"
            );
            assert_eq!(
                custody
                    .open_window(&pk, lease(), T0 + 300)
                    .err()
                    .map(|r| r.code),
                Some(codes::KEY_NOT_ENABLED),
                "{point}: no window opens on it"
            );
            // After a failed rename or sync the new record may or may not
            // be durable; memory keeps the last one known to be.
            assert_eq!(
                state_of(&custody, &pk),
                Some((KeyState::Enabled, 2)),
                "{point}: listed as last known written"
            );
            {
                assert_eq!(
                    stale(custody.change_key(&pk, KeyChange::Disable, 2)),
                    Some((
                        409,
                        codes::STALE_REVISION,
                        StaleRevision {
                            rev: 2,
                            state: KeyState::Enabled
                        }
                    )),
                    "a disable at the old revision is not acknowledged without a write"
                );
            }
            let retried = custody
                .change_key(&pk, KeyChange::Disable, 3)
                .expect("the retry applies");
            assert_eq!((retried.state, retried.rev), (KeyState::Disabled, 3));
            drop(custody);
            let custody = open(&keys);
            assert_eq!(
                state_of(&custody, &pk),
                Some((KeyState::Disabled, 3)),
                "{point}: on disk after restart"
            );
        }
    }

    /// The only application key of a keystore.
    fn only_key(custody: &Custody) -> DidNostr {
        let listed = custody.list_keys();
        assert_eq!(listed.keys.len(), 1, "one key");
        listed.keys[0].pk
    }

    /// After a restart: nothing damaged and no temporary left.
    fn clean_after_restart(keys: &Path, custody: &Custody, point: &str) {
        assert!(
            custody.list_keys().damaged.is_empty(),
            "{point}: nothing damaged"
        );
        let leftovers: Vec<String> = std::fs::read_dir(keys)
            .expect("read")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(
            leftovers.is_empty(),
            "{point}: temporaries removed: {leftovers:?}"
        );
    }

    const KILLED_DISABLE: &str =
        "custody::tests::e3b_2_a_disable_killed_at_each_boundary_leaves_one_whole_record";

    /// S31 and E3b.2: a signer killed at each write boundary of a disable
    /// restarts with the old record or the new one, whole, never a mixture
    /// or a lost key, and the controller's retry applies.
    #[test]
    fn e3b_2_a_disable_killed_at_each_boundary_leaves_one_whole_record() {
        if let Some(dir) = testpoint::child_dir() {
            let custody = open(&dir);
            let pk = only_key(&custody);
            let _ = custody.change_key(&pk, KeyChange::Disable, 3);
            return;
        }
        for (point, after) in [
            ("keys:temp-written", (KeyState::Enabled, 2)),
            ("keys:renamed", (KeyState::Disabled, 3)),
            ("keys:sync", (KeyState::Disabled, 3)),
        ] {
            let (_dir, keys) = fresh();
            let pk = {
                let custody = open(&keys);
                let pk = create(&custody, "inst-a");
                custody
                    .change_key(&pk, KeyChange::Enable, 2)
                    .expect("enable");
                pk
            };
            testpoint::run_killed_at(KILLED_DISABLE, point, &keys);
            let custody = open(&keys);
            assert_eq!(
                state_of(&custody, &pk),
                Some(after),
                "{point}: one whole record"
            );
            clean_after_restart(&keys, &custody, point);
            let retried = custody
                .change_key(&pk, KeyChange::Disable, 3)
                .expect("the retry applies");
            assert_eq!(
                (retried.state, retried.rev),
                (KeyState::Disabled, 3),
                "{point}"
            );
        }
    }

    const KILLED_CREATE: &str =
        "custody::tests::e3b_2_a_create_killed_at_each_boundary_leaves_no_key_or_one";

    /// S31 and E3b.2: a create killed before the link leaves no key; one
    /// killed after it leaves the key, disabled at revision 1, which the
    /// retry by installation returns.
    #[test]
    fn e3b_2_a_create_killed_at_each_boundary_leaves_no_key_or_one() {
        if let Some(dir) = testpoint::child_dir() {
            let _ = open(&dir).create_key(&request("inst-a"));
            return;
        }
        for (point, kept) in [("keys:temp-written", false), ("keys:linked", true)] {
            let (_dir, keys) = fresh();
            drop(open(&keys));
            testpoint::run_killed_at(KILLED_CREATE, point, &keys);
            let custody = open(&keys);
            let listed = custody.list_keys().keys;
            assert_eq!(
                listed.len(),
                usize::from(kept),
                "{point}: keys after restart"
            );
            if let Some(entry) = listed.first() {
                assert_eq!((entry.state, entry.rev), (KeyState::Disabled, 1), "{point}");
            }
            clean_after_restart(&keys, &custody, point);
            let retried = custody.create_key(&request("inst-a")).expect("retry");
            assert_eq!(
                only_key(&custody),
                retried.pk,
                "{point}: one key after the retry"
            );
            assert_eq!(key_files(&keys), 2, "{point}: node key and one record");
        }
    }

    const KILLED_DESTROY: &str =
        "custody::tests::e3b_2_a_destroy_killed_after_the_unlink_stays_destroyed";

    /// S31 and E3b.2: a destroy killed after the unlink and before the
    /// directory sync restarts with the key gone; the retry is answered.
    #[test]
    fn e3b_2_a_destroy_killed_after_the_unlink_stays_destroyed() {
        if let Some(dir) = testpoint::child_dir() {
            let custody = open(&dir);
            let pk = only_key(&custody);
            let _ = custody.change_key(&pk, KeyChange::Destroy, 4);
            return;
        }
        let (_dir, keys) = fresh();
        let pk = {
            let custody = open(&keys);
            let pk = create(&custody, "inst-a");
            custody
                .change_key(&pk, KeyChange::Disable, 3)
                .expect("disable");
            pk
        };
        testpoint::run_killed_at(KILLED_DESTROY, "keys:unlinked", &keys);
        let custody = open(&keys);
        assert!(custody.list_keys().keys.is_empty(), "gone after restart");
        clean_after_restart(&keys, &custody, "keys:unlinked");
        let retried = custody
            .change_key(&pk, KeyChange::Destroy, 4)
            .expect("the retry is answered");
        assert_eq!(retried.state, KeyState::Destroyed);
    }

    /// E3b.2 (S38: the same case as the chmod test in
    /// `tests/keystore_v2.rs`, with an injected failure so it runs as any
    /// user): a destroy whose unlink fails keeps the key from signing and
    /// its retry applies.
    #[test]
    fn a_failed_destroy_fails_closed_and_its_retry_applies() {
        let (_dir, keys) = fresh();
        let custody = open(&keys);
        let pk = create(&custody, "inst-a");
        custody
            .change_key(&pk, KeyChange::Enable, 2)
            .expect("enable");
        custody.open_window(&pk, lease(), T0 + 300).expect("window");
        testpoint::fail("keys:unlinked", 1);
        let failed = custody.change_key(&pk, KeyChange::Destroy, 3);
        testpoint::clear();
        assert_eq!(
            failed.err().map(|r| r.status),
            Some(500),
            "the destroy fails"
        );
        assert_eq!(
            sign(&custody, &pk),
            Err(codes::KEY_DISABLED),
            "but stops signing"
        );
        let done = custody
            .change_key(&pk, KeyChange::Destroy, 3)
            .expect("the retry applies");
        assert_eq!((done.state, done.rev), (KeyState::Destroyed, 3));
        assert!(!keys.join(pk.to_hex()).exists(), "unlinked");
    }
}
