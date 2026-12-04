//! The signer's operations, independent of any socket: the keys, their
//! revisions and windows, and every signature the signer makes.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use stratum_node_core::{DidNostr, PodPath, SignedEvent, UnixTime, UnsignedEvent, HTTP_AUTH_KIND};
use zeroize::Zeroizing;

use crate::backup::ExportError;
use crate::export::{self, exported};
use crate::keys::{
    valid_installation, valid_origin, AppKeyMeta, AppRecord, KeysDir, KeysError, Record,
    MAX_APP_KEYS,
};
use crate::keystore::{Created, KeyMaterial};
use crate::signer::{
    APP_DATA_KIND, ARCHIVE_MANIFEST_DOMAIN, BACKUP_MANIFEST_DOMAIN, MAX_CHALLENGE_LEN,
    MIN_CHALLENGE_LEN, RESTORE_PROOF_DOMAIN,
};
use crate::wire::{
    codes, BootId, ChallengeKey, CreateKeyRequest, CreateKeyResponse, ExportResponse, KeyListEntry,
    KeyListResponse, KeyState, KeyStateResponse, LeaseId, Nip98Request, NodeSignRequest,
    StaleRevision,
};

/// The most windows one key may have open at once.
pub const MAX_WINDOWS_PER_KEY: usize = 16;

/// The furthest ahead a window's `until` may be: one day. A lease lasts at
/// most an hour, so this only refuses nonsense.
pub const MAX_WINDOW_SECS: u64 = 86_400;

/// How many times signing draws fresh auxiliary randomness when the derived
/// BIP-340 nonce is zero, which has negligible probability.
const MAX_SIGN_ATTEMPTS: usize = 2;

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
    /// Set once the record is unlinked; the entry may still be held by a
    /// request that looked it up before.
    destroyed: bool,
}

impl AppKey {
    fn open_windows(&mut self, now: u64) -> usize {
        self.windows.retain(|_, until| *until > now);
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
/// at the moment it is made.
pub struct Custody {
    dir: KeysDir,
    node: KeyMaterial,
    apps: RwLock<BTreeMap<DidNostr, Arc<Mutex<AppKey>>>>,
    damaged: Mutex<Vec<String>>,
    /// Serialises creation, so the installation check and the count bound
    /// hold.
    create: Mutex<()>,
    boot: BootId,
    clock: Clock,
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
                    destroyed: false,
                };
                (pk, Arc::new(Mutex::new(key)))
            })
            .collect();
        Ok(Self {
            dir,
            node: loaded.node,
            apps: RwLock::new(apps),
            damaged: Mutex::new(loaded.damaged),
            create: Mutex::new(()),
            boot: BootId::from_bytes(boot),
            clock,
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

    fn now(&self) -> u64 {
        self.clock.now().as_secs()
    }

    /// Looks up an application key. The node key is never found here.
    fn app(&self, pk: &DidNostr) -> Option<Arc<Mutex<AppKey>>> {
        self.apps
            .read()
            .expect("key table lock poisoned")
            .get(pk)
            .map(Arc::clone)
    }

    /// `POST /v1/keys`: makes a new application key, disabled at revision 1.
    ///
    /// Idempotent by installation: a key for the same installation with the
    /// same owner, generation and origin is returned as it is.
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
        let existing: Vec<Arc<Mutex<AppKey>>> = self
            .apps
            .read()
            .expect("key table lock poisoned")
            .values()
            .map(Arc::clone)
            .collect();
        for entry in &existing {
            let key = entry.lock().expect("key lock poisoned");
            if key.destroyed || key.record.meta.installation != meta.installation {
                continue;
            }
            if key.record.meta == meta {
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
        match self.dir.create_record(&record) {
            Ok(Created::Written) => {}
            Ok(Created::AlreadyExists) | Err(_) => return Err(Refusal::internal()),
        }
        let Record::App(record) = record else {
            return Err(Refusal::internal());
        };
        let rev = record.rev;
        self.apps.write().expect("key table lock poisoned").insert(
            pk,
            Arc::new(Mutex::new(AppKey {
                record,
                windows: BTreeMap::new(),
                destroyed: false,
            })),
        );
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
    /// and the revision unchanged, so a retry applies). A destroy of a key
    /// the signer does not hold unlinks any record under its name (one
    /// listed as damaged) and answers `destroyed`.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 404 `unknown_key` for an enable or disable of a key
    /// the signer does not hold (the node key included), 409
    /// `stale_revision` with the current revision and state, 500 `internal`
    /// when the write fails (nothing changes in memory then).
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
            return match change {
                KeyChange::Destroy => {
                    // A record under this name may still be on disk, listed
                    // as damaged; destroy unlinks it all the same.
                    self.dir
                        .remove(&pk.to_hex())
                        .map_err(|_| Refusal::internal())?;
                    let name = pk.to_hex();
                    self.damaged
                        .lock()
                        .expect("damaged list lock poisoned")
                        .retain(|entry| *entry != name);
                    Ok(KeyStateResponse {
                        pk: *pk,
                        state: KeyState::Destroyed,
                        rev,
                        boot: self.boot,
                    })
                }
                _ => Err(Refusal::unknown_key()),
            };
        };
        let mut key = entry.lock().expect("key lock poisoned");
        if key.destroyed {
            return match change {
                KeyChange::Destroy => Ok(KeyStateResponse {
                    pk: *pk,
                    state: KeyState::Destroyed,
                    rev: key.record.rev,
                    boot: self.boot,
                }),
                _ => Err(Refusal::unknown_key()),
            };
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
            key.record.state = KeyState::Disabled;
            key.windows.clear();
        }
        match change {
            KeyChange::Enable | KeyChange::Disable => {
                let previous = (key.record.rev, key.record.state);
                key.record.rev = rev;
                key.record.state = change.target();
                if self.dir.replace_record(&key.record).is_err() {
                    key.record.rev = previous.0;
                    if change == KeyChange::Enable {
                        key.record.state = previous.1;
                    }
                    return Err(Refusal::internal());
                }
            }
            KeyChange::Destroy => {
                if self.dir.remove(&pk.to_hex()).is_err() {
                    return Err(Refusal::internal());
                }
                key.destroyed = true;
                key.record.rev = rev;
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
        let mut key = entry.lock().expect("key lock poisoned");
        if key.destroyed {
            return Err(Refusal::unknown_key());
        }
        if key.record.state != KeyState::Enabled {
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
            entry
                .lock()
                .expect("key lock poisoned")
                .windows
                .remove(&lease);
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
        let entries: Vec<Arc<Mutex<AppKey>>> = self
            .apps
            .read()
            .expect("key table lock poisoned")
            .values()
            .map(Arc::clone)
            .collect();
        let mut keys = Vec::with_capacity(entries.len());
        for entry in entries {
            let mut key = entry.lock().expect("key lock poisoned");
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
        let key = entry.lock().expect("key lock poisoned");
        if key.destroyed {
            return Err(Refusal::key_disabled());
        }
        check_url(&request.url, &key.record.meta)?;
        if key.record.state != KeyState::Enabled {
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
            NodeSignRequest::RestoreProof(content) => restore_proof_event(&content.challenge, now)?,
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
                let key = entry.lock().expect("key lock poisoned");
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
        let entries: Vec<Arc<Mutex<AppKey>>> = self
            .apps
            .read()
            .expect("key table lock poisoned")
            .values()
            .map(Arc::clone)
            .collect();
        let guards: Vec<_> = entries
            .iter()
            .map(|entry| entry.lock().expect("key lock poisoned"))
            .collect();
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
    // `acl_path` is `None` exactly for the root ACL and for a non-container
    // whose last segment ends in `.acl`: the contract's ACL test.
    if parsed.acl_path().is_none() {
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
