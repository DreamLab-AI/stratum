//! Starting and stopping the gateway.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};

use crate::config::{Api, Config, DecisionMode, Locality};
use crate::consent::{Consents, Verdict};
use crate::decision::Spent;
use crate::ledger::{Clock, Ledger, LedgerError};
use crate::lock::{InstanceLock, LockError, SOCKET_LOCK, STATE_LOCK};
use crate::server::{self, Shared};
use crate::socket::{Binder, SocketError};
use crate::tool_class::{needs_decision, tool_class, ToolClass};
use crate::upstream::{Dialer, TlsError};

/// How long a stop waits for requests in hand to settle.
const STOP_GRACE: Duration = Duration::from_secs(10);

/// Why the gateway could not start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StartError {
    /// Another gateway holds the socket or state directory, or a lock file is
    /// not one to use. Nothing of the other gateway's was touched.
    #[error(transparent)]
    Lock(#[from] LockError),
    /// The certificate authorities for `https` routes could not be loaded.
    #[error(transparent)]
    Tls(#[from] TlsError),
    /// The usage database, or the database of used decisions, could not be
    /// opened.
    #[error(transparent)]
    Ledger(#[from] LedgerError),
    /// A consent file is configured and cannot be used.
    #[error("{0}")]
    Consent(String),
    /// A member's socket could not be created.
    #[error(transparent)]
    Socket(#[from] SocketError),
}

/// A running gateway: one listener per configured member.
#[derive(Debug)]
pub struct Gateway {
    sockets: Vec<PathBuf>,
    ledger: Arc<Ledger>,
    stop: watch::Sender<bool>,
    alive: mpsc::Receiver<()>,
    // Held for the gateway's life, both dropped last: the socket
    // directory's, then the state directory's.
    locks: (InstanceLock, InstanceLock),
}

impl Gateway {
    /// Opens the usage database, loads the certificate authorities, reads
    /// the consent file and binds every member's socket. Must be called
    /// inside a Tokio runtime.
    ///
    /// # Errors
    ///
    /// [`StartError`] when any of those fails; nothing is left listening.
    pub fn start(config: Config) -> Result<Self, StartError> {
        Self::start_at(config, Clock::system())
    }

    /// [`Gateway::start`] with a clock of the caller's, so a test can move
    /// time across a budget's reset. Compiled only with the `test-util`
    /// feature.
    ///
    /// # Errors
    ///
    /// As [`Gateway::start`].
    #[cfg(feature = "test-util")]
    pub fn start_with_clock(config: Config, clock: Clock) -> Result<Self, StartError> {
        Self::start_at(config, clock)
    }

    fn start_at(config: Config, clock: Clock) -> Result<Self, StartError> {
        // First, before the database or any socket: a second start must
        // leave the first's files as they are.
        // Both locks, socket directory first, before any side effect: the
        // sockets are unlinked in one directory and the database lives in
        // another, and two configurations may share either.
        crate::socket::prepare_dir(&config.socket_dir).map_err(StartError::Socket)?;
        let socket_lock = InstanceLock::acquire(&config.socket_dir, SOCKET_LOCK)?;
        let state_lock = InstanceLock::acquire(&config.state_dir, STATE_LOCK)?;
        let dialer = Dialer::new(&config)?;
        let consents = Consents::open(config.consent_file());
        if let Some(why) = consents.refresh() {
            return Err(StartError::Consent(why));
        }
        let ledger = Ledger::open(&config.state_dir, &config.database_path(), clock.clone())?;
        let spent = match config.tool_decisions.mode {
            DecisionMode::Report => None,
            DecisionMode::Enforce => Some(Spent::open(&config.decisions_path())?),
        };

        let mut binder = Binder::prepare(&config)?;
        let mut listeners = Vec::with_capacity(config.members.len());
        let mut sockets = Vec::with_capacity(config.members.len());
        for member in &config.members {
            let path = config.socket_path(member);
            match binder.bind(&path) {
                Ok(listener) => {
                    listeners.push(listener);
                    sockets.push(path);
                }
                Err(error) => {
                    for made in &sockets {
                        let _ = fs::remove_file(made);
                    }
                    binder.finish();
                    ledger.close();
                    return Err(error.into());
                }
            }
        }
        binder.finish();

        let shared = Arc::new(Shared::new(
            config,
            Arc::clone(&ledger),
            consents,
            dialer,
            spent,
            clock,
        ));
        let (stop, stopped) = watch::channel(false);
        let (alive, ended) = mpsc::channel(1);
        for (index, listener) in listeners.into_iter().enumerate() {
            tokio::spawn(server::serve(
                listener,
                Arc::clone(&shared),
                index,
                stopped.clone(),
                alive.clone(),
            ));
        }
        tracing::info!(
            members = sockets.len(),
            routes = shared.config.routes.len(),
            "gateway listening"
        );
        Ok(Self {
            sockets,
            ledger,
            stop,
            alive: ended,
            locks: (socket_lock, state_lock),
        })
    }

    /// The sockets being served, one per member, in the configuration's
    /// order.
    #[must_use]
    pub fn socket_paths(&self) -> &[PathBuf] {
        &self.sockets
    }

    /// Stops accepting, ends requests in hand (each is settled from what is
    /// known of it), writes the usage database and removes the sockets.
    pub async fn shutdown(mut self) {
        let _ = self.stop.send(true);
        // Every task holds a sender; the channel closes when the last ends.
        if tokio::time::timeout(STOP_GRACE, self.alive.recv())
            .await
            .is_err()
        {
            tracing::warn!("requests still in hand at shutdown; their usage is not recorded");
        }
        let ledger = Arc::clone(&self.ledger);
        // The writer's last sync blocks; keep it off the runtime's threads.
        let _ = tokio::task::spawn_blocking(move || ledger.close()).await;
        // Only the sockets this process bound are in the list.
        for socket in &self.sockets {
            let _ = fs::remove_file(socket);
        }
        drop(self.locks);
    }
}

/// What `stratum-gateway check` prints: each member's socket, routes and
/// budgets, with whether each remote route has a recorded consent. Loads
/// the certificate authorities and reads the consent file, opens no socket
/// and no database, and never prints a key.
///
/// # Errors
///
/// [`StartError`] for certificate authorities that cannot be loaded or a
/// configured consent file that cannot be used.
pub fn describe(config: &Config) -> Result<Vec<String>, StartError> {
    Dialer::new(config)?;
    let consents = Consents::open(config.consent_file());
    if let Some(why) = consents.refresh() {
        return Err(StartError::Consent(why));
    }
    let mut lines = Vec::new();
    for member in config.members() {
        lines.push(format!("{}", config.socket_path(member).display()));
        for route in config.granted(member) {
            let standing = match route.locality {
                Locality::Local => "usable",
                Locality::Remote => match consents.verdict(&member.id, route) {
                    Verdict::Recorded => "usable, consent recorded",
                    Verdict::Missing => "REFUSED, no consent recorded",
                    Verdict::Unavailable => "REFUSED, no consent_file configured",
                },
            };
            let key = if route.key.is_some() {
                "key held"
            } else {
                "no key"
            };
            let (offers, names): (&str, Vec<&str>) = if route.api == Api::Mcp {
                ("tools", route.tools.iter().map(String::as_str).collect())
            } else {
                (
                    "models",
                    route.models.iter().map(|m| m.name.as_str()).collect(),
                )
            };
            lines.push(format!(
                "  route {} ({} {}, {} at {}, class {}, {key}): {standing}; {offers} {}",
                route.name,
                route.api.as_str(),
                route.locality.as_str(),
                if route.tls { "https" } else { "http" },
                route.host,
                route.data_class,
                names.join(", ")
            ));
        }
        for budget in &member.budgets {
            let limit = |name: &str, value: Option<u64>| {
                value.map_or_else(String::new, |value| format!(" {name}={value}"))
            };
            lines.push(format!(
                "  budget {} per {}:{}{}{}",
                budget.name,
                budget.period.as_str(),
                limit("tokens", budget.tokens),
                limit("cost_micros", budget.cost_micros),
                limit("requests", budget.requests)
            ));
        }
        if member.budgets.is_empty() {
            lines.push("  no budget: unlimited".to_owned());
        }
    }
    if config.routes.iter().any(|route| route.api == Api::Mcp) {
        lines.push(describe_decisions(config));
        lines.extend(describe_approvers(config));
    }
    Ok(lines)
}

/// The approvers' keys, one a line, so that an operator can go through them.
fn describe_approvers(config: &Config) -> impl Iterator<Item = String> + '_ {
    config.tool_decisions.approvers.iter().map(|key| {
        let member = config.members.iter().any(|member| member.id == *key);
        let note = if member {
            " (a member of this gateway)"
        } else {
            ""
        };
        format!("approver {key}{note}")
    })
}

/// The mode of `[tool_decisions]`, and the tools it bears on.
fn describe_decisions(config: &Config) -> String {
    let rules = &config.tool_decisions;
    let named: BTreeSet<String> = config
        .routes
        .iter()
        .flat_map(|route| &route.tools)
        .filter_map(|tool| {
            let class = tool_class(tool);
            needs_decision(class).then(|| {
                format!(
                    "{tool} ({})",
                    class.map_or("unclassified", ToolClass::as_str)
                )
            })
        })
        .collect();
    let named = if named.is_empty() {
        "no tool offered needs one".to_owned()
    } else {
        let needing: Vec<String> = named.into_iter().collect();
        format!("needed by {}", needing.join(", "))
    };
    format!(
        "tool decisions: {}, {} approver(s); {named}",
        rules.mode.as_str(),
        rules.approvers.len()
    )
}
