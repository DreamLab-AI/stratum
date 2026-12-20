//! The start-up sequence shared by `stratumd serve`: open the store, settle
//! the node key, prepare bootstrap, reconcile the projection and decide the
//! listen address.

use std::collections::BTreeSet;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use stratum_node_config::{Config, ConfigDocument};
use stratum_node_core::{DidNostr, UnixTime};
use stratum_store::{Actor, NodeDidRecord, RestoreHold, Store};

use crate::configs;
use crate::fsutil;
use crate::projection;
use crate::signer_client::{SignerBridge, SignerBridgeError};
use crate::token::{self, TokenFileError};

/// File name of the store inside the state directory.
pub const DATABASE_FILE_NAME: &str = "stratum.db";

/// The listen address used before any configuration exists.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:7460";

/// Prefix of the staging directories a backup builds in. A backup stages in
/// `<backup_dir>/.staging-backup-<unix time>-<8 lowercase hex>/`; at start,
/// only entries matching exactly that name, that are directories (not
/// symbolic links) and that the running user owns are removed as the remains
/// of an interrupted run. Anything else beginning `.staging-` is left alone.
pub const BACKUP_STAGING_PREFIX: &str = ".staging-";

/// Why `stratumd serve` refused to start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BootError {
    /// The listen address is not a loopback address (E1.1). A `--listen`
    /// override is exempt only when private-network binding was asserted
    /// ([`ServeOptions::with_bind_private_network`](crate::ServeOptions::with_bind_private_network)).
    #[error("listen address {0} is not a loopback address")]
    NonLoopbackListen(SocketAddr),
    /// The state directory still holds legacy version 1 keystore material
    /// (`node-key` or `.node-key.tmp-*`). Run `stratum-signer keymove` before
    /// starting the controller (E3b.3).
    #[error("legacy key material still present in state directory: {}", .0.join(", "))]
    LegacyKeyMaterial(Vec<String>),
    /// Inspecting the state directory for legacy key material failed.
    #[error("could not check state directory for legacy key material")]
    LegacyKeyCheck(#[source] stratum_signer::KeystoreError),
    /// The state directory could not be created.
    #[error("state directory could not be prepared")]
    StateDir(#[source] io::Error),
    /// The store could not be opened.
    #[error("store could not be opened")]
    Store(#[source] stratum_store::OpenError),
    /// The store could not be read or written.
    #[error("store operation failed")]
    Database(#[source] stratum_store::DatabaseError),
    /// The signer process could not be reached or refused the startup query.
    #[error("signer unavailable at boot")]
    Signer(#[source] SignerBridgeError),
    /// Another process recorded a different node DID than the key the signer
    /// holds (E1.11).
    #[error("store records node {recorded} but the signer holds {key}")]
    NodeDidConflict {
        /// The DID the store records.
        recorded: DidNostr,
        /// The DID of the key held by the signer.
        key: DidNostr,
    },
    /// The bootstrap token could not be prepared.
    #[error("bootstrap token could not be prepared")]
    Token(#[source] TokenFileError),
    /// The head revision could not be marked active.
    #[error("head revision could not be activated")]
    Activate(#[source] stratum_store::ActivateError),
    /// A stored revision does not validate, which the store never accepts.
    #[error("stored configuration revision {0} does not validate")]
    InvalidStoredConfig(u64),
    /// The boot task stopped before finishing.
    #[error("boot was interrupted")]
    Interrupted,
    /// The state directory's lock is held by another `stratumd serve`,
    /// `restore` or `purge`, or could not be taken (E3a.18).
    #[error("state directory is locked")]
    StateLocked(#[source] crate::statelock::StateLockError),
    /// The listener could not be bound.
    #[error("listener could not be bound")]
    Bind(#[source] io::Error),
    /// The pod admin key could not be created or loaded (E2.18).
    #[error("control directory could not be prepared")]
    Control(#[source] crate::control::ControlError),
    /// A controller socket could not be bound in the run directory.
    #[error("controller socket could not be bound")]
    Socket(#[source] io::Error),
    /// The control directory lies inside the pod data directory or the
    /// backup directory, so the pod admin key would be archived (E2.18).
    #[error("control directory lies inside the pod data or backup directory")]
    ControlDirExposed,
    /// The federation TLS CA certificate bundle could not be loaded.
    #[error("federation TLS CA bundle could not be loaded: {0}")]
    FederationTls(String),
    /// `--provider-attestation-key` could not be read as an owner-only file
    /// holding one secret key (64 hex digits or nsec).
    #[error("provider attestation key could not be loaded: {0}")]
    ProviderAttestationKey(String),
    /// `--memory-grant-dir` is too long for a member's grant socket path,
    /// `<dir>/<64 hex digits>/memory-grant.sock`, to fit a Unix socket
    /// address (Step 4e).
    #[error("memory grant directory is longer than {max} bytes", max = crate::memory::sidecar::MAX_GRANT_DIR_BYTES)]
    MemoryGrantDirTooLong,
}

/// The runtime state the server keeps beside the store.
#[derive(Debug)]
pub(crate) struct Runtime {
    /// The configuration the process is running: the active revision, or
    /// the seed while none is active.
    pub(crate) running: ConfigDocument,
    /// Reasons `/readyz` reports `degraded`; empty when healthy.
    pub(crate) degraded: BTreeSet<&'static str>,
    /// Whether the store was restored and the administrator has not yet
    /// released it (ADR D08, Step 5 5a): no relay connection is opened and
    /// no federated request is answered. Derived from the audit chain at
    /// boot; only the release clears it (a restore recorded before Step 5
    /// is also cleared by a configuration apply).
    pub(crate) restored: bool,
    /// Whether the hold is one a configuration apply also ends: a restore
    /// recorded before Step 5, which had no release. Always `false` for a
    /// restore made since.
    pub(crate) restored_until_apply: bool,
    /// The latest applied revision while it is not running: an apply whose
    /// differences are not all live is held until the restart. A removal
    /// it makes from `node.browser_origins` or `membership.stewards` still
    /// counts at once (review FT-1, M2): see [`Runtime::browser_origins`]
    /// and [`Runtime::is_steward`]. So does a stricter admission setting
    /// (review FT-2, N1): see [`Runtime::invitations_enabled`] and the
    /// limits beside it. `None` while the head revision runs.
    pub(crate) held: Option<ConfigDocument>,
}

impl Runtime {
    /// Makes `doc` the running configuration; nothing is held any more.
    pub(crate) fn run(&mut self, doc: ConfigDocument) {
        self.running = doc;
        self.held = None;
    }

    /// Whether the node may open a relay connection or answer a federated
    /// request now: it is not held after a restore and the running
    /// configuration has `federation.egress_enabled` on. The one place three
    /// paths (outbox delivery, relay subscriptions, and the memory answer
    /// and request routes) read it from, so they cannot drift. The inbound
    /// wrap (`federation::receive`) does not use it: it checks the hold
    /// only, because with egress off and no hold a node still takes a wrap
    /// handed to it.
    pub(crate) fn federation_allowed(&self) -> bool {
        !self.restored && self.running.config().federation_egress_enabled()
    }

    /// `node.browser_origins` as the gate is to apply it now: the running
    /// entries less any that a held revision no longer lists. A removal
    /// takes effect at once; an addition waits until its revision runs.
    pub(crate) fn browser_origins(&self) -> Vec<String> {
        let held = self.held.as_ref().map(|doc| doc.config().browser_origins());
        self.running
            .config()
            .browser_origins()
            .iter()
            .filter(|origin| held.is_none_or(|list| list.contains(origin)))
            .cloned()
            .collect()
    }

    /// `node.session_browser_origins` as the gate is to apply it now: the
    /// running entries less any that a held revision no longer lists (FT74).
    pub(crate) fn session_browser_origins(&self) -> Vec<String> {
        let held = self
            .held
            .as_ref()
            .map(|doc| doc.config().session_browser_origins());
        self.running
            .config()
            .session_browser_origins()
            .iter()
            .filter(|origin| held.is_none_or(|list| list.contains(origin)))
            .cloned()
            .collect()
    }

    /// `membership.stewards` in force now, as the directory publishes them
    /// to the gate: the running keys less any that a held revision no
    /// longer lists, as [`Runtime::is_steward`] decides.
    pub(crate) fn stewards(&self) -> Vec<String> {
        self.running
            .config()
            .stewards()
            .iter()
            .filter(|key| self.is_steward(key))
            .cloned()
            .collect()
    }

    /// Whether `key`, 64 lower-case hexadecimal digits, is a steward now:
    /// listed in the running configuration and, while a revision is held,
    /// in that revision too. A removal takes effect at once; an addition
    /// waits until its revision runs.
    pub(crate) fn is_steward(&self, key: &str) -> bool {
        self.running.config().is_steward(key)
            && self
                .held
                .as_ref()
                .is_none_or(|doc| doc.config().is_steward(key))
    }

    /// Whether `membership.invitations_enabled` holds now: only while the
    /// running configuration and, while a revision is held, that revision
    /// both enable invitations. Turning them off takes effect at once;
    /// turning them on waits until its revision runs (review FT-2, N1).
    #[expect(
        clippy::disallowed_methods,
        reason = "the one sanctioned reader: it takes the stricter value"
    )]
    pub(crate) fn invitations_enabled(&self) -> bool {
        self.stricter(Config::invitations_enabled)
    }

    /// `membership.max_tenants` in force now: the smaller of the running
    /// value and the held revision's.
    #[expect(
        clippy::disallowed_methods,
        reason = "the one sanctioned reader: it takes the stricter value"
    )]
    pub(crate) fn max_tenants(&self) -> u32 {
        self.stricter(Config::max_tenants)
    }

    /// `membership.invitation_ttl_secs` in force now, the administrator's
    /// default lifetime: the smaller of the running value and the held
    /// revision's.
    #[expect(
        clippy::disallowed_methods,
        reason = "the one sanctioned reader: it takes the stricter value"
    )]
    pub(crate) fn invitation_ttl_secs(&self) -> u32 {
        self.stricter(Config::invitation_ttl_secs)
    }

    /// `membership.steward_invitation_ttl_secs` in force now, the longest
    /// lifetime a steward may give: the smaller of the running value and
    /// the held revision's.
    #[expect(
        clippy::disallowed_methods,
        reason = "the one sanctioned reader: it takes the stricter value"
    )]
    pub(crate) fn steward_invitation_ttl_secs(&self) -> u32 {
        self.stricter(Config::steward_invitation_ttl_secs)
    }

    /// `limits.admission_requests_per_minute` in force now, as the
    /// directory publishes it to the gate for the admission and steward
    /// windows: the smaller of the running value and the held revision's.
    #[expect(
        clippy::disallowed_methods,
        reason = "the one sanctioned reader: it takes the stricter value"
    )]
    pub(crate) fn admission_requests_per_minute(&self) -> u32 {
        self.stricter(Config::admission_requests_per_minute)
    }

    /// The stricter of `read` over the running configuration and, while a
    /// revision is held, over that revision: the smaller value, which for
    /// a `bool` (`false < true`) is both being `true`. Every admission
    /// setting that a held apply may tighten is read through here, so that
    /// a tightening never waits for the restart and a loosening always
    /// does. `membership.removal_grace_days` is deliberately not: a shorter
    /// grace brings a purge forward, which is not the safe direction.
    fn stricter<T: Ord>(&self, read: impl Fn(&Config) -> T) -> T {
        let running = read(self.running.config());
        match &self.held {
            Some(doc) => running.min(read(doc.config())),
            None => running,
        }
    }
}

/// Everything the boot sequence produced.
#[derive(Debug)]
pub(crate) struct Booted {
    pub(crate) store: Store,
    pub(crate) signer: SignerBridge,
    pub(crate) runtime: Runtime,
    pub(crate) listen: SocketAddr,
}

/// Which addresses a listen override may name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum OverrideScope {
    /// Loopback addresses only (the default, E1.1).
    #[default]
    LoopbackOnly,
    /// Any address: the caller asserted that the network namespace is
    /// private (`--bind-private-network`).
    PrivateNetwork,
}

/// Checks that `addr` is a loopback address.
pub(crate) fn require_loopback(addr: SocketAddr) -> Result<(), BootError> {
    if addr.ip().is_loopback() {
        Ok(())
    } else {
        Err(BootError::NonLoopbackListen(addr))
    }
}

/// Runs the boot sequence on `state_dir`. See the crate documentation for
/// the order and the reasons for it.
///
/// `scope` governs the `listen` override only; the configured
/// `listen.address` is always required to be loopback.
pub(crate) fn boot(
    state_dir: &Path,
    signer_admin_socket: &Path,
    listen: Option<SocketAddr>,
    scope: OverrideScope,
    now: UnixTime,
) -> Result<Booted, BootError> {
    if let Some(addr) = listen {
        if scope == OverrideScope::LoopbackOnly {
            require_loopback(addr)?;
        }
    }
    fsutil::create_dir_all(state_dir).map_err(BootError::StateDir)?;
    // E3b.3: refuse to start while any version 1 keystore file or temporary
    // secret remains in the state directory.
    let mut legacy =
        stratum_signer::legacy_key_material(state_dir).map_err(BootError::LegacyKeyCheck)?;
    crate::backup::clean_snapshot_scratch(state_dir);
    // The contract refuses "any key file or temporary secret", not only the
    // two names the signer's check knows (review S17).
    let scan = scan_state_for_keys(state_dir).map_err(BootError::StateDir)?;
    for name in scan.keys {
        if !legacy.contains(&name) {
            legacy.push(name);
        }
    }
    if !legacy.is_empty() {
        legacy.sort();
        return Err(BootError::LegacyKeyMaterial(legacy));
    }
    if !scan.unknown.is_empty() {
        tracing::warn!(
            names = %scan.unknown.join(", "),
            "state directory holds entries the controller does not write"
        );
    }
    let mut store = Store::open(state_dir.join(DATABASE_FILE_NAME)).map_err(BootError::Store)?;
    let recorded = store.node_did().map_err(BootError::Database)?;
    let (signer, reconcile_clean) = match settle_key(&mut store, signer_admin_socket, now) {
        Ok(settled) => settled,
        // The store already names the node: start without the signer, with
        // `signer` degraded, and let the key sync worker reconcile when it
        // answers (E3b.35a, review S02). A first start still needs it.
        Err(BootError::Signer(err)) if recorded.is_some() => {
            let did = recorded.unwrap_or_else(|| unreachable!("guarded by is_some"));
            tracing::error!(
                error = %err,
                "signer unreachable at start; serving degraded until it answers"
            );
            (
                SignerBridge::new(signer_admin_socket.to_path_buf(), did, None),
                false,
            )
        }
        Err(err) => return Err(err),
    };

    let mut degraded = BTreeSet::new();
    if !reconcile_clean {
        degraded.insert("signer");
    }
    if let Err(err) = store.verify_audit() {
        tracing::error!(error = %err, "audit chain failed verification at boot");
        degraded.insert("audit");
    }
    token::ensure(&mut store, state_dir, now).map_err(BootError::Token)?;
    if let Err(err) = projection::reconcile(&mut store, state_dir, now) {
        tracing::error!(error = %err, "stratum.toml could not be reconciled");
        degraded.insert("projection");
    }

    let head = store.head_revision().map_err(BootError::Database)?;
    let active = store.active_revision().map_err(BootError::Database)?;
    if head.get() > 0 && active.is_none_or(|rev| rev < head) {
        store
            .set_active_revision(head, now, Actor::System)
            .map_err(BootError::Activate)?;
    }
    let running = if head.get() == 0 {
        configs::seed_document().ok_or(BootError::InvalidStoredConfig(0))?
    } else {
        let text = store
            .config_text(head)
            .map_err(BootError::Database)?
            .ok_or(BootError::InvalidStoredConfig(head.get()))?;
        configs::parse_stored(&text).ok_or(BootError::InvalidStoredConfig(head.get()))?
    };
    let hold = store.restore_hold().map_err(BootError::Database)?;

    // An override was checked against `scope` before anything was touched.
    let listen = if let Some(addr) = listen {
        addr
    } else {
        let addr = running.config().listen_address();
        require_loopback(addr)?;
        addr
    };
    clean_backup_staging(running.config().backup_dir());
    recover_half_deleted_backups(&store, running.config().backup_dir());
    Ok(Booted {
        store,
        signer,
        runtime: Runtime {
            running,
            degraded,
            restored: hold.is_held(),
            restored_until_apply: hold == RestoreHold::UntilApplyOrRelease,
            held: None,
        },
        listen,
    })
}

/// Contacts the signer over `signer_admin_socket`, settles the node identity
/// against the store (E1.11), and runs startup key reconciliation (E3b.4).
fn settle_key(
    store: &mut Store,
    signer_admin_socket: &Path,
    now: UnixTime,
) -> Result<(SignerBridge, bool), BootError> {
    let list = SignerBridge::list_keys_at(signer_admin_socket)
        .map_err(|err| BootError::Signer(SignerBridgeError::Client(err)))?;
    let key = list.node;
    if let Some(recorded) = store.node_did().map_err(BootError::Database)? {
        if recorded != key {
            return Err(BootError::NodeDidConflict { recorded, key });
        }
    } else {
        match store
            .set_node_did_if_absent(key, now)
            .map_err(BootError::Database)?
        {
            NodeDidRecord::Recorded(did) | NodeDidRecord::AlreadyRecorded(did) if did == key => {}
            other => {
                return Err(BootError::NodeDidConflict {
                    recorded: other.did(),
                    key,
                })
            }
        }
    }
    let signer = SignerBridge::new(signer_admin_socket.to_path_buf(), key, Some(list.boot));
    let summary = signer
        .reconcile_keys(store, now)
        .map_err(BootError::Signer)?;
    if summary.orphans_destroyed > 0 || summary.pending_destroyed > 0 {
        tracing::info!(
            orphans = summary.orphans_destroyed,
            pending = summary.pending_destroyed,
            "reconciled application keys with signer at boot"
        );
    }
    if !summary.is_clean() {
        tracing::error!(
            missing = summary.missing_from_signer,
            damaged = summary.damaged_files,
            "signer keystore disagrees with store at boot"
        );
    }
    Ok((signer, summary.is_clean()))
}

/// The fixed start of every keystore file's first line, version 1 and 2
/// alike, as `stratum-signer` defines it.
const KEYSTORE_HEADER_PREFIX: &[u8] = stratum_signer::KEYSTORE_HEADER_PREFIX.as_bytes();

/// Names in the state directory the controller itself writes, beside
/// which nothing is expected.
const KNOWN_STATE_NAMES: [&str; 7] = [
    DATABASE_FILE_NAME,
    "stratum.db-wal",
    "stratum.db-shm",
    "stratum.db-journal",
    crate::token::BOOTSTRAP_TOKEN_FILE_NAME,
    crate::projection::CONFIG_FILE_NAME,
    crate::api::sessions::CEILING_FILE_NAME,
];

/// What [`scan_state_for_keys`] found.
#[derive(Debug, Default)]
struct StateScan {
    /// Entries that hold or may hold key material.
    keys: Vec<String>,
    /// Other entries the controller does not write; listed, not refused.
    unknown: Vec<String>,
}

/// Whether `name` is (or starts with) 64 lower-case hex digits: a
/// keystore version 2 file name, or a temporary beside one.
fn named_like_public_key(name: &[u8]) -> bool {
    name.len() >= 64
        && name[..64]
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether the regular file `path` begins with a keystore header. Opens it
/// as [`fsutil::open_regular`] does (no symbolic link followed, no blocking
/// on a FIFO, checks on the open handle) and reads only the header's
/// length; the content is never logged. Anything not a regular file is
/// `false`.
fn starts_with_keystore_header(path: &Path) -> io::Result<bool> {
    use std::io::Read as _;

    let rules = fsutil::ReadRules {
        owner_only: false,
        max_len: u64::MAX,
    };
    let file = match fsutil::open_regular(path, rules) {
        Ok((file, _)) => file,
        Err(fsutil::ReadFileError::Io(err)) => return Err(err),
        Err(_) => return Ok(false),
    };
    let mut head = Vec::with_capacity(KEYSTORE_HEADER_PREFIX.len());
    file.take(u64::try_from(KEYSTORE_HEADER_PREFIX.len()).unwrap_or(u64::MAX))
        .read_to_end(&mut head)?;
    Ok(head == KEYSTORE_HEADER_PREFIX)
}

/// Lists the top-level entries of `state_dir` that hold or may hold key
/// material (review S17): any name beginning `node-key` or `.node-key`, any
/// name beginning with 64 lower-case hex digits (a version 2 key file or
/// its temporary), and any regular file whose content begins with a
/// keystore header. Every other name the controller does not write is
/// returned as unknown. Names are compared as bytes, so a name that is not
/// UTF-8 cannot slip past the checks; it is listed lossily.
fn scan_state_for_keys(state_dir: &Path) -> io::Result<StateScan> {
    use std::os::unix::ffi::OsStrExt as _;

    let mut scan = StateScan::default();
    for entry in std::fs::read_dir(state_dir)? {
        let entry = entry?;
        let raw = entry.file_name();
        let bytes = raw.as_bytes();
        let shown = raw.to_string_lossy().into_owned();
        let by_name = bytes.starts_with(b"node-key")
            || bytes.starts_with(b".node-key")
            || named_like_public_key(bytes)
            || bytes.strip_prefix(b".").is_some_and(named_like_public_key);
        let file_type = entry.file_type()?;
        let by_content = file_type.is_file()
            && match starts_with_keystore_header(&entry.path()) {
                Ok(found) => found,
                // A file the controller cannot read in its own state
                // directory is not one it wrote; refuse rather than guess.
                Err(err) if err.kind() == io::ErrorKind::PermissionDenied => true,
                Err(err) => return Err(err),
            };
        if by_name || by_content {
            scan.keys.push(shown);
        } else if !KNOWN_STATE_NAMES
            .iter()
            .any(|known| known.as_bytes() == bytes)
        {
            scan.unknown.push(shown);
        }
    }
    scan.keys.sort();
    scan.unknown.sort();
    Ok(scan)
}

/// Whether `name` is exactly a staging directory name a backup or an
/// archive creates: [`BACKUP_STAGING_PREFIX`], `backup-` or `archive-`, 1 to
/// 20 decimal digits (the Unix time), `-` and 8 lowercase hex digits.
pub(crate) fn is_backup_staging_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(BACKUP_STAGING_PREFIX).and_then(|rest| {
        rest.strip_prefix(crate::backup::BACKUP_DIR_PREFIX)
            .or_else(|| rest.strip_prefix(crate::archive::ARCHIVE_DIR_PREFIX))
    }) else {
        return false;
    };
    crate::backup::is_stamp(rest)
}

/// Finishes or reverses the backup deletions an earlier run stopped in the
/// middle of: a `.deleting-<name>` directory whose deletion the audit chain
/// records is removed, and one it does not record is put back as the backup
/// `<name>`, since nothing says the administrator deleted it. A directory
/// whose record cannot be looked up is left for the next start.
fn recover_half_deleted_backups(store: &Store, backup_dir: &Path) {
    use std::os::unix::fs::MetadataExt as _;

    // The same trust boundary as the staging sweep: in a directory another
    // user can write to, a rename could dress up a finished backup as a
    // tombstone.
    let private = std::fs::metadata(backup_dir).is_ok_and(|meta| {
        meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o022 == 0
    });
    if !private {
        return;
    }
    let done = crate::backups::recover_tombstones(backup_dir, |name| {
        store
            .backup_deletion_sequence(name)
            .ok()
            .map(|sequence| sequence.is_some())
    });
    for (name, what) in done {
        match what {
            crate::backups::Recovery::PutBack => {
                tracing::warn!(directory = %name, "put back a backup whose deletion was never recorded");
            }
            crate::backups::Recovery::Removed => {
                tracing::warn!(directory = %name, "finished removing a backup whose deletion was recorded");
            }
        }
    }
}

/// Removes staging directories left in the backup directory by an
/// interrupted backup: only entries whose name matches
/// [`is_backup_staging_name`] exactly, that are directories rather than
/// symbolic links, and that are owned by the running user (round 3 review
/// A22). Nothing is removed when the backup directory itself is owned by
/// another user or is writable by group or others.
fn clean_backup_staging(backup_dir: &Path) {
    use std::os::unix::fs::MetadataExt as _;

    let euid = rustix::process::geteuid().as_raw();
    // In a backup directory another user can write to, that user could
    // rename one of the operator's finished backups (owned by this user) to
    // a staging name and have it deleted here; such a directory is outside
    // the trust boundary, so nothing in it is removed.
    let Ok(dir_meta) = std::fs::metadata(backup_dir) else {
        return;
    };
    if dir_meta.uid() != euid || dir_meta.mode() & 0o022 != 0 {
        tracing::warn!(
            "backup directory is not owned by this user or is writable by others; stale staging directories are not removed"
        );
        return;
    }
    let Ok(entries) = std::fs::read_dir(backup_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(text) = name.to_str() else { continue };
        if !is_backup_staging_name(text) {
            continue;
        }
        let path: PathBuf = entry.path();
        let ours = std::fs::symlink_metadata(&path)
            .is_ok_and(|meta| meta.file_type().is_dir() && meta.uid() == euid);
        if !ours {
            tracing::warn!(dir = %text, "entry named like backup staging is not a directory this user owns; left in place");
            continue;
        }
        match std::fs::remove_dir_all(&path) {
            Ok(()) => {
                tracing::warn!(dir = %text, "removed staging directory of an interrupted backup");
            }
            Err(err) => {
                tracing::error!(dir = %text, error = %err, "could not remove stale backup staging directory");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_backup_staging_name;

    #[test]
    fn staging_names_match_exactly() {
        for good in [
            ".staging-backup-1-deadbeef",
            ".staging-backup-1764720000-0123abcd",
            ".staging-backup-0-00000000",
            ".staging-archive-1-deadbeef",
            ".staging-archive-1764720000-0123abcd",
        ] {
            assert!(is_backup_staging_name(good), "matches: {good}");
        }
        for bad in [
            ".staging-import",
            ".staging-",
            ".staging-backup-",
            ".staging-backup-1-",
            ".staging-backup--deadbeef",
            ".staging-backup-1-DEADBEEF",
            ".staging-backup-1-deadbeef0",
            ".staging-archive-",
            ".staging-archive-1-",
            ".staging-archive-1-DEADBEEF",
            ".staging-archives-1-deadbeef",
            "archive-1-deadbeef",
            ".staging-backup-1-deadbee",
            ".staging-backup-x-deadbeef",
            ".staging-backup-1-deadbeef/",
            ".staging-backup-123456789012345678901-deadbeef",
            "staging-backup-1-deadbeef",
            "backup-1-deadbeef",
        ] {
            assert!(!is_backup_staging_name(bad), "does not match: {bad}");
        }
    }
}
