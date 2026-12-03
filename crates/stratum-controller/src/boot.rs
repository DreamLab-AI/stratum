//! The start-up sequence shared by `stratumd serve`: open the store, settle
//! the node key, prepare bootstrap, reconcile the projection and decide the
//! listen address.

use std::collections::BTreeSet;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use stratum_node_config::ConfigDocument;
use stratum_node_core::{DidNostr, UnixTime};
use stratum_signer::{KeystoreError, NodeSigner};
use stratum_store::{action, Actor, AuditError, NodeDidRecord, Store};

use crate::configs;
use crate::fsutil;
use crate::projection;
use crate::restore::RESTORED_ACTION;
use crate::token::{self, TokenFileError};

/// File name of the store inside the state directory.
pub const DATABASE_FILE_NAME: &str = "stratum.db";

/// The listen address used before any configuration exists.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:7460";

/// Prefix of the staging directories a backup builds in; any left at start
/// are the remains of an interrupted run and are removed.
pub const BACKUP_STAGING_PREFIX: &str = ".staging-";

/// Prefix of the keystore temporaries a crashed key creation can leave.
const KEY_TEMP_PREFIX: &str = ".node-key.tmp-";

/// Why `stratumd serve` refused to start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BootError {
    /// The listen address is not a loopback address (E1.1). A `--listen`
    /// override is exempt only when private-network binding was asserted
    /// ([`ServeOptions::with_bind_private_network`](crate::ServeOptions::with_bind_private_network)).
    #[error("listen address {0} is not a loopback address")]
    NonLoopbackListen(SocketAddr),
    /// The state directory could not be created.
    #[error("state directory could not be prepared")]
    StateDir(#[source] io::Error),
    /// The store could not be opened.
    #[error("store could not be opened")]
    Store(#[source] stratum_store::OpenError),
    /// The store could not be read or written.
    #[error("store operation failed")]
    Database(#[source] stratum_store::DatabaseError),
    /// The node key could not be loaded or created (E1.11). A recorded node
    /// DID with a missing or different key lands here, and nothing is
    /// generated.
    #[error("node key unavailable")]
    Keystore(#[source] KeystoreError),
    /// Another process recorded a different node DID than the key this
    /// process loaded.
    #[error("store records node {recorded} but the keystore holds {key}")]
    NodeDidConflict {
        /// The DID the store records.
        recorded: DidNostr,
        /// The DID of the loaded key.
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
    /// The listener could not be bound.
    #[error("listener could not be bound")]
    Bind(#[source] io::Error),
}

/// The runtime state the server keeps beside the store.
#[derive(Debug)]
pub(crate) struct Runtime {
    /// The configuration the process is running: the active revision, or
    /// the seed while none is active.
    pub(crate) running: ConfigDocument,
    /// Reasons `/readyz` reports `degraded`; empty when healthy.
    pub(crate) degraded: BTreeSet<&'static str>,
    /// Whether the store was restored and no configuration has been applied
    /// since (ADR D08): federation egress is reported disabled.
    pub(crate) restored: bool,
}

/// Everything the boot sequence produced.
#[derive(Debug)]
pub(crate) struct Booted {
    pub(crate) store: Store,
    pub(crate) signer: NodeSigner,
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
    let mut store = Store::open(state_dir.join(DATABASE_FILE_NAME)).map_err(BootError::Store)?;
    let signer = settle_key(&mut store, state_dir, now)?;
    report_key_temporaries(state_dir);

    let mut degraded = BTreeSet::new();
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
    let restored = restored_since_last_apply(&store).map_err(|err| match err {
        AuditError::Database(db) => BootError::Database(db),
        _ => BootError::InvalidStoredConfig(head.get()),
    })?;

    // An override was checked against `scope` before anything was touched.
    let listen = if let Some(addr) = listen {
        addr
    } else {
        let addr = running.config().listen_address();
        require_loopback(addr)?;
        addr
    };
    clean_backup_staging(running.config().backup_dir());
    Ok(Booted {
        store,
        signer,
        runtime: Runtime {
            running,
            degraded,
            restored,
        },
        listen,
    })
}

/// Loads the node key the store expects, or creates one on a fresh volume
/// (E1.11).
fn settle_key(store: &mut Store, state_dir: &Path, now: UnixTime) -> Result<NodeSigner, BootError> {
    if let Some(recorded) = store.node_did().map_err(BootError::Database)? {
        return NodeSigner::load_expecting(state_dir, &recorded).map_err(BootError::Keystore);
    }
    let signer = NodeSigner::create_or_load(state_dir).map_err(BootError::Keystore)?;
    let key = signer.node_did();
    match store
        .set_node_did_if_absent(key, now)
        .map_err(BootError::Database)?
    {
        NodeDidRecord::Recorded(did) | NodeDidRecord::AlreadyRecorded(did) if did == key => {
            Ok(signer)
        }
        other => Err(BootError::NodeDidConflict {
            recorded: other.did(),
            key,
        }),
    }
}

/// Warns about keystore temporaries left by a crashed key creation; they are
/// never removed automatically because a concurrent creator may own one.
fn report_key_temporaries(state_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(state_dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(KEY_TEMP_PREFIX)
        {
            tracing::warn!(
                file = %entry.file_name().to_string_lossy(),
                "keystore temporary from an interrupted key creation found; remove it while no controller runs"
            );
        }
    }
}

/// Removes staging directories left in the backup directory by an
/// interrupted backup.
fn clean_backup_staging(backup_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(backup_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(BACKUP_STAGING_PREFIX) {
            continue;
        }
        let path: PathBuf = entry.path();
        match std::fs::remove_dir_all(&path) {
            Ok(()) => {
                tracing::warn!(dir = %name.to_string_lossy(), "removed staging directory of an interrupted backup");
            }
            Err(err) => {
                tracing::error!(dir = %name.to_string_lossy(), error = %err, "could not remove stale backup staging directory");
            }
        }
    }
}

/// Whether the last restore record is later than the last applied
/// configuration.
pub(crate) fn restored_since_last_apply(store: &Store) -> Result<bool, AuditError> {
    const PAGE: usize = 512;
    let mut from = 0;
    let mut last_restore = None;
    let mut last_apply = None;
    loop {
        let entries = store.audit_entries(from, PAGE)?;
        let Some(last) = entries.last() else { break };
        let next = last.sequence().saturating_add(1);
        for entry in &entries {
            match entry.record().action() {
                RESTORED_ACTION => last_restore = Some(entry.sequence()),
                action::CONFIG_APPLIED => last_apply = Some(entry.sequence()),
                _ => {}
            }
        }
        if entries.len() < PAGE {
            break;
        }
        from = next;
    }
    Ok(match (last_restore, last_apply) {
        (Some(restore), Some(apply)) => restore > apply,
        (Some(_), None) => true,
        (None, _) => false,
    })
}
