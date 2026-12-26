//! The claims, in one `SQLite` file (AR14 to AR17).
//!
//! A row is written by one atomic insert before the worker runs, unique on the
//! intent id and on the card version, and is never deleted. It is *running*,
//! *finished* (it holds the signed request) or *failed* (it holds the code).
//!
//! **Live or stopped.** The process remembers which intents its own calls are
//! working on, and drops one when its call ends however it ends: a return, a
//! panic or a dropped future. A running row that is remembered is live (AR17);
//! one that is not was left by a run that stopped (AR16).
//!
//! **Two processes.** That rule holds only while one [`Store`] has the file,
//! so opening takes an exclusive `flock` on `<file>.lock` and keeps it. A
//! second responder on the same file, in this process or another, is not
//! built (`state_in_use`). The lock is local to one host.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::{Connection, OptionalExtension as _};
use stratum_instance_lock::{InstanceLock, LockError};

use crate::config::ActivationError;
use crate::refusal::Refusal;
use crate::responder::Proposal;

/// What a row says of an intent.
pub(crate) enum Entry {
    Live,
    Stopped,
    Finished(Box<Proposal>),
    Failed(String),
}

/// What an attempt to claim found.
pub(crate) enum Claim<'a> {
    Taken(Held<'a>),
    /// The intent already has a row.
    Intent(Entry),
    /// Another intent has the card version.
    Card,
}

struct Inner {
    connection: Connection,
    live: HashSet<String>,
}

pub(crate) struct Store {
    inner: Mutex<Inner>,
    _lock: InstanceLock,
}

/// A claim this call holds. Dropping it says the call has ended.
pub(crate) struct Held<'a> {
    store: &'a Store,
    intent: String,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.store.inner().live.remove(&self.intent);
    }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "used as the argument of `map_err`"
)]
fn broken(error: rusqlite::Error) -> Refusal {
    Refusal::Unavailable(format!("state file: {error}"))
}

fn entry(inner: &Inner, intent: &str) -> Result<Option<Entry>, Refusal> {
    type Row = (Option<String>, Option<String>);
    let row: Option<Row> = inner
        .connection
        .query_row(
            "SELECT failed, request FROM dispatch WHERE intent = ?1",
            [intent],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(broken)?;
    Ok(match row {
        None => None,
        Some((Some(code), _)) => Some(Entry::Failed(code)),
        Some((None, Some(request))) => {
            let request = serde_json::from_str(&request)
                .map_err(|error| Refusal::Unavailable(format!("state file: {error}")))?;
            Some(Entry::Finished(Box::new(Proposal { request })))
        }
        Some(_) if inner.live.contains(intent) => Some(Entry::Live),
        Some(_) => Some(Entry::Stopped),
    })
}

impl Store {
    /// Opens or creates the file, mode 0600, and takes it for this value.
    pub(crate) fn open(path: &Path) -> Result<Self, ActivationError> {
        let failed = |reason: String| ActivationError::State {
            path: path.to_owned(),
            reason,
        };
        // Created private before `SQLite` opens it.
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)
            .map_err(|error| failed(error.to_string()))?;
        // One lock whatever name the file is reached by through symlinks.
        let real = fs::canonicalize(path).map_err(|error| failed(error.to_string()))?;
        let mut name = OsString::from(&real);
        name.push(".lock");
        let lock = InstanceLock::acquire(&PathBuf::from(name)).map_err(|error| match error {
            LockError::AlreadyServed(_) => ActivationError::StateInUse(path.to_owned()),
            other => failed(other.to_string()),
        })?;
        let connection = Connection::open(&real).map_err(|error| failed(error.to_string()))?;
        connection
            .execute_batch(
                "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;
                 CREATE TABLE IF NOT EXISTS dispatch (
                     intent TEXT NOT NULL PRIMARY KEY,
                     board TEXT NOT NULL,
                     card_d TEXT NOT NULL,
                     card_version TEXT NOT NULL,
                     claimed_at INTEGER NOT NULL,
                     failed TEXT,
                     request TEXT,
                     UNIQUE (board, card_d, card_version),
                     CHECK (failed IS NULL OR request IS NULL)
                 ) WITHOUT ROWID;",
            )
            .map_err(|error| failed(error.to_string()))?;
        Ok(Self {
            inner: Mutex::new(Inner {
                connection,
                live: HashSet::new(),
            }),
            _lock: lock,
        })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The row of `intent`, if it has one.
    pub(crate) fn lookup(&self, intent: &str) -> Result<Option<Entry>, Refusal> {
        entry(&self.inner(), intent)
    }

    /// Claims `intent` and the card version together, durably. This blocks on
    /// the disk.
    pub(crate) fn claim(
        &self,
        intent: &str,
        board: &str,
        card_d: &str,
        card_version: &str,
        now: u64,
    ) -> Result<Claim<'_>, Refusal> {
        let mut inner = self.inner();
        let added = inner
            .connection
            .execute(
                "INSERT OR IGNORE INTO dispatch (intent, board, card_d, card_version, claimed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                (
                    intent,
                    board,
                    card_d,
                    card_version,
                    i64::try_from(now).unwrap_or(i64::MAX),
                ),
            )
            .map_err(broken)?;
        if added == 1 {
            inner.live.insert(intent.to_owned());
            return Ok(Claim::Taken(Held {
                store: self,
                intent: intent.to_owned(),
            }));
        }
        Ok(entry(&inner, intent)?.map_or(Claim::Card, Claim::Intent))
    }

    /// Records the signed request of a held claim.
    pub(crate) fn finish(&self, held: &Held<'_>, proposal: &Proposal) -> Result<(), Refusal> {
        let request = serde_json::to_string(&proposal.request)
            .map_err(|error| Refusal::Unavailable(format!("state file: {error}")))?;
        self.record(
            "UPDATE dispatch SET request = ?2 WHERE intent = ?1",
            (&held.intent, request),
        )
    }

    /// Records why a held claim failed. It stays claimed.
    pub(crate) fn fail(&self, held: &Held<'_>, code: &str) -> Result<(), Refusal> {
        self.record(
            "UPDATE dispatch SET failed = ?2 WHERE intent = ?1",
            (&held.intent, code),
        )
    }

    fn record(&self, sql: &str, values: impl rusqlite::Params) -> Result<(), Refusal> {
        match self.inner().connection.execute(sql, values) {
            Ok(1) => Ok(()),
            Ok(_) => Err(Refusal::Unavailable("state file: the claim is gone".into())),
            Err(error) => Err(broken(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Store;

    /// A claim has to survive a power cut, which no test can show: this holds
    /// the setting that asks `SQLite` for it.
    #[test]
    fn ar14_claims_are_written_in_full() {
        let dir = tempfile::tempdir().expect("scratch");
        let store = Store::open(&dir.path().join("s.sqlite")).expect("open");
        let synchronous: i64 = store
            .inner()
            .connection
            .query_row("PRAGMA synchronous", [], |row| row.get(0))
            .expect("pragma");
        assert_eq!(synchronous, 2, "FULL");
    }
}
