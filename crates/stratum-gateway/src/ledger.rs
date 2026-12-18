//! Each member's usage, the budget check, and the database that keeps both
//! across a restart.
//!
//! Usage is counted per member, UTC day, route and model. The counters live
//! in memory, under one lock with the reservations of requests in flight, so
//! the budget check and the reservation it leads to are one step. Every
//! settled request is also sent to a writer thread, which adds it to a
//! `SQLite` database and syncs it; the counters are read back from there at
//! start. A request in flight when the process is killed is never settled
//! and so is not counted: at most `max_in_flight_per_member` requests a
//! member.
//!
//! What an upstream reports is not trusted without bound: a count is capped
//! at a multiple of what the request reserved, every sum saturates, and the
//! database is repaired at start if a counter in it is not a whole number.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;
use time::{Date, Month, OffsetDateTime};

use crate::config::{Budget, Period};

/// Seconds in a UTC day.
const DAY_SECS: i64 = 86_400;
/// Days of usage kept in the database. A budget looks back one month at
/// most; the rest is for the operator's own reading.
const KEEP_DAYS: i64 = 400;
/// The database's `user_version`.
const SCHEMA_VERSION: i64 = 1;
/// Most settled requests written in one transaction.
const MAX_BATCH: usize = 256;
/// How long the writer waits before trying a failed write again.
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// The most output tokens one request is charged, as a multiple of the
/// output it reserved. An upstream that keeps the output limit it was sent
/// never reports more than the reservation itself.
pub(crate) const OUTPUT_CAP_MULTIPLE: u64 = 4;
/// The most input tokens one request is charged, as a multiple of the bytes
/// it reserved, plus [`INPUT_CAP_ALLOWANCE`].
pub(crate) const INPUT_CAP_MULTIPLE: u64 = 4;
/// Input tokens allowed on top of the multiple, for what an upstream adds
/// to a short request (a chat template, a tool preamble).
pub(crate) const INPUT_CAP_ALLOWANCE: u64 = 16_384;
/// The counter columns of the `usage` table.
const COUNTER_COLUMNS: [&str; 5] = [
    "requests",
    "estimated",
    "input_tokens",
    "output_tokens",
    "cost_micros",
];

/// Why the usage database could not be opened.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LedgerError {
    /// A file operation on the state directory or the database file.
    #[error("{path}: {source}")]
    Io {
        /// The file or directory.
        path: PathBuf,
        /// The operating system's reason.
        source: io::Error,
    },
    /// `SQLite` refused the database.
    #[error("usage database {path}: {reason}")]
    Database {
        /// The database file.
        path: PathBuf,
        /// What `SQLite` said.
        reason: String,
    },
    /// A counter in the database is neither a whole number nor a number
    /// that can be repaired into one.
    #[error(
        "usage database {path}: column {column} of the row for {row} holds a {found}, not a \
         number; correct or delete that row with sqlite3"
    )]
    Corrupt {
        /// The database file.
        path: PathBuf,
        /// The counter column.
        column: &'static str,
        /// The row: its member, day, route and model.
        row: String,
        /// The `SQLite` type found.
        found: String,
    },
    /// The database was written by a later version of the gateway.
    #[error("usage database {path} has schema version {found}; this build reads {SCHEMA_VERSION}")]
    Version {
        /// The database file.
        path: PathBuf,
        /// The version found.
        found: i64,
    },
}

/// Where the gateway reads the time. The system clock, unless a test
/// supplies another.
#[derive(Clone)]
pub struct Clock(Arc<dyn Fn() -> SystemTime + Send + Sync>);

impl Clock {
    /// The system clock.
    #[must_use]
    pub fn system() -> Self {
        Self(Arc::new(SystemTime::now))
    }

    /// A clock that asks `now` each time.
    #[must_use]
    pub fn from_fn(now: impl Fn() -> SystemTime + Send + Sync + 'static) -> Self {
        Self(Arc::new(now))
    }

    /// Seconds since the Unix epoch.
    pub(crate) fn unix(&self) -> i64 {
        let now = (self.0)();
        match now.duration_since(UNIX_EPOCH) {
            Ok(since) => i64::try_from(since.as_secs()).unwrap_or(i64::MAX),
            Err(before) => -i64::try_from(before.duration().as_secs()).unwrap_or(i64::MAX),
        }
    }
}

impl fmt::Debug for Clock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Clock")
    }
}

/// The first day of a period and the first day after it, as days since the
/// Unix epoch, for the period that holds `day`.
fn period_days(period: Period, day: i64) -> (i64, i64) {
    match period {
        Period::Day => (day, day + 1),
        Period::Month => {
            let Ok(date) = OffsetDateTime::from_unix_timestamp(day.saturating_mul(DAY_SECS))
                .map(OffsetDateTime::date)
            else {
                return (day, day + 1);
            };
            let first = date.replace_day(1).unwrap_or(date);
            let (year, month) = match date.month() {
                Month::December => (date.year() + 1, Month::January),
                other => (date.year(), other.next()),
            };
            let next = Date::from_calendar_date(year, month, 1).unwrap_or(first);
            (day_of(first), day_of(next))
        }
    }
}

fn day_of(date: Date) -> i64 {
    date.midnight()
        .assume_utc()
        .unix_timestamp()
        .div_euclid(DAY_SECS)
}

/// A day number as an RFC 3339 instant, 00:00 UTC.
fn rfc3339(day: i64) -> String {
    OffsetDateTime::from_unix_timestamp(day.saturating_mul(DAY_SECS))
        .ok()
        .and_then(|at| at.format(&Rfc3339).ok())
        .unwrap_or_default()
}

/// What one or more requests used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counters {
    pub(crate) requests: u64,
    pub(crate) estimated: u64,
    pub(crate) input_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) cost_micros: u64,
}

impl Counters {
    fn add(&mut self, other: &Self) {
        self.requests = self.requests.saturating_add(other.requests);
        self.estimated = self.estimated.saturating_add(other.estimated);
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cost_micros = self.cost_micros.saturating_add(other.cost_micros);
    }

    fn tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// What usage is counted under. Ordered so one member's days are adjacent.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    member: String,
    day: i64,
    route: String,
    model: String,
}

/// The prices of the model a request names, in millionths of the operator's
/// unit for a million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Prices {
    pub(crate) input: u64,
    pub(crate) output: u64,
}

impl Prices {
    /// The cost of these tokens, rounded up.
    pub(crate) fn cost(self, input_tokens: u64, output_tokens: u64) -> u64 {
        let total = u128::from(input_tokens) * u128::from(self.input)
            + u128::from(output_tokens) * u128::from(self.output);
        u64::try_from(total.div_ceil(1_000_000)).unwrap_or(u64::MAX)
    }
}

/// A request in flight: what it is assumed to cost until it is settled.
#[derive(Debug)]
struct Held {
    member: String,
    route: String,
    tokens: u64,
    cost_micros: u64,
    /// Always 1: a request in flight counts against a `requests` limit.
    requests: u64,
}

#[derive(Debug, Default)]
struct State {
    usage: BTreeMap<Key, Counters>,
    held: BTreeMap<u64, Held>,
    next_hold: u64,
}

impl State {
    /// What `member` used on the routes `budget` covers, from `from` up to
    /// but not including `until`.
    fn used(&self, member: &str, budget: &Budget, from: i64, until: i64) -> Counters {
        let mut total = Counters::default();
        for (key, counters) in self.range(member, from, until) {
            if budget.covers(&key.route) {
                total.add(counters);
            }
        }
        total
    }

    fn range(
        &self,
        member: &str,
        from: i64,
        until: i64,
    ) -> impl Iterator<Item = (&Key, &Counters)> {
        let edge = |day| Key {
            member: member.to_owned(),
            day,
            route: String::new(),
            model: String::new(),
        };
        self.usage.range(edge(from)..edge(until))
    }

    /// The reservations of `member`'s requests in flight on the routes
    /// `budget` covers: tokens, then cost, then requests.
    fn reserved(&self, member: &str, budget: &Budget) -> (u64, u64, u64) {
        self.held
            .values()
            .filter(|held| held.member == member && budget.covers(&held.route))
            .fold((0_u64, 0_u64, 0_u64), |(tokens, cost, requests), held| {
                (
                    tokens.saturating_add(held.tokens),
                    cost.saturating_add(held.cost_micros),
                    requests.saturating_add(held.requests),
                )
            })
    }
}

/// A budget a request does not fit in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) budget: String,
    pub(crate) period: Period,
    /// `tokens`, `cost_micros` or `requests`.
    pub(crate) limit_kind: &'static str,
    pub(crate) limit: u64,
    pub(crate) used: u64,
    pub(crate) reserved: u64,
    pub(crate) requested: u64,
    /// When the budget resets, RFC 3339.
    pub(crate) resets_at: String,
    /// Seconds until then.
    pub(crate) retry_after: u64,
}

/// What a request is counted as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Charge {
    /// Metered in tokens and cost, and as one request: a chat request.
    Tokens,
    /// One request and nothing else: a tool call. It is checked against a
    /// `requests` limit only, so a spent token or cost budget does not
    /// refuse it, and it is charged one request whatever was reported.
    Call,
}

/// What a request asks to reserve.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ask<'a> {
    pub(crate) charge: Charge,
    pub(crate) member: &'a str,
    pub(crate) budgets: &'a [Budget],
    pub(crate) route: &'a str,
    pub(crate) model: &'a str,
    /// The request's bytes: no tokeniser is assumed to make more tokens
    /// than that.
    pub(crate) input_tokens: u64,
    /// The request's output limit, times its `n`.
    pub(crate) output_tokens: u64,
    pub(crate) prices: Prices,
}

enum Message {
    Add(Key, Counters),
    /// Answered once everything before it is in the database, or has failed.
    Sync(mpsc::Sender<()>),
}

/// Usage, reservations and the database behind them.
pub(crate) struct Ledger {
    state: Mutex<State>,
    writer: Mutex<Option<mpsc::Sender<Message>>>,
    thread: Mutex<Option<thread::JoinHandle<()>>>,
    writable: Arc<AtomicBool>,
    clock: Clock,
}

impl fmt::Debug for Ledger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ledger")
            .field("writable", &self.writable.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Ledger {
    /// Opens (creating if absent) the database at `path`, in a state
    /// directory only the gateway's user can enter, and reads the usage in
    /// it.
    pub(crate) fn open(
        state_dir: &Path,
        path: &Path,
        clock: Clock,
    ) -> Result<Arc<Self>, LedgerError> {
        let io_error = |at: &Path| {
            let at = at.to_owned();
            move |source| LedgerError::Io { path: at, source }
        };
        if state_dir.exists() {
            let meta = fs::symlink_metadata(state_dir).map_err(io_error(state_dir))?;
            if meta.is_dir()
                && meta.uid() == rustix::process::geteuid().as_raw()
                && (meta.mode() & 0o777) != 0o700
            {
                fs::set_permissions(state_dir, fs::Permissions::from_mode(0o700))
                    .map_err(io_error(state_dir))?;
            } else if (meta.mode() & 0o777) != 0o700 {
                tracing::warn!(
                    path = %state_dir.display(),
                    mode = format_args!("{:o}", meta.mode() & 0o777),
                    "the state directory is not mode 0700 and was left as it is: it is a symlink, \
                     not a directory, or not owned by the user the gateway runs as"
                );
            }
        } else {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(state_dir)
                .map_err(io_error(state_dir))?;
        }
        // Created private before `SQLite` opens it; its journal files take
        // the same mode.
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)
            .map_err(io_error(path))?;
        let database = |error: rusqlite::Error| LedgerError::Database {
            path: path.to_owned(),
            reason: error.to_string(),
        };
        let connection = Connection::open(path).map_err(database)?;
        connection
            .execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;")
            .map_err(database)?;
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(database)?;
        match version {
            0 => connection
                .execute_batch(
                    "CREATE TABLE IF NOT EXISTS usage (
                         member TEXT NOT NULL,
                         day INTEGER NOT NULL,
                         route TEXT NOT NULL,
                         model TEXT NOT NULL,
                         requests INTEGER NOT NULL,
                         estimated INTEGER NOT NULL,
                         input_tokens INTEGER NOT NULL,
                         output_tokens INTEGER NOT NULL,
                         cost_micros INTEGER NOT NULL,
                         PRIMARY KEY (member, day, route, model)
                     ) WITHOUT ROWID;
                     PRAGMA user_version = 1;",
                )
                .map_err(database)?,
            SCHEMA_VERSION => {}
            found => {
                return Err(LedgerError::Version {
                    path: path.to_owned(),
                    found,
                })
            }
        }
        let today = clock.unix().div_euclid(DAY_SECS);
        connection
            .execute(
                "DELETE FROM usage WHERE day < ?1",
                params![today - KEEP_DAYS],
            )
            .map_err(database)?;
        repair(&connection, path)?;
        let usage = load(&connection).map_err(database)?;

        let (sender, receiver) = mpsc::channel();
        let writable = Arc::new(AtomicBool::new(true));
        let thread = {
            let writable = Arc::clone(&writable);
            thread::Builder::new()
                .name("usage-writer".to_owned())
                .spawn(move || write_loop(connection, &receiver, &writable))
                .map_err(io_error(path))?
        };
        Ok(Arc::new(Self {
            state: Mutex::new(State {
                usage,
                ..State::default()
            }),
            writer: Mutex::new(Some(sender)),
            thread: Mutex::new(Some(thread)),
            writable,
            clock,
        }))
    }

    /// Whether the last write to the database succeeded.
    pub(crate) fn writable(&self) -> bool {
        self.writable.load(Ordering::Relaxed)
    }

    /// Checks every budget that covers the route and, if the request fits
    /// them all, reserves it. One step under one lock: two requests cannot
    /// both be admitted into the same remaining room.
    pub(crate) fn reserve(self: &Arc<Self>, ask: &Ask<'_>) -> Result<Hold, Refusal> {
        let now = self.clock.unix();
        let today = now.div_euclid(DAY_SECS);
        let (tokens, cost_micros) = match ask.charge {
            Charge::Tokens => (
                ask.input_tokens.saturating_add(ask.output_tokens),
                ask.prices.cost(ask.input_tokens, ask.output_tokens),
            ),
            Charge::Call => (0, 0),
        };
        let mut state = self.state.lock().expect("ledger lock poisoned");
        for budget in ask.budgets.iter().filter(|b| b.covers(ask.route)) {
            let (from, until) = period_days(budget.period, today);
            let used = state.used(ask.member, budget, from, until);
            let (held_tokens, held_cost, held_requests) = state.reserved(ask.member, budget);
            let requests = ("requests", budget.requests, used.requests, held_requests, 1);
            let checks = match ask.charge {
                Charge::Tokens => vec![
                    ("tokens", budget.tokens, used.tokens(), held_tokens, tokens),
                    (
                        "cost_micros",
                        budget.cost_micros,
                        used.cost_micros,
                        held_cost,
                        cost_micros,
                    ),
                    requests,
                ],
                Charge::Call => vec![requests],
            };
            for (limit_kind, limit, used, reserved, requested) in checks {
                let Some(limit) = limit else { continue };
                if used.saturating_add(reserved).saturating_add(requested) > limit {
                    let resets = until.saturating_mul(DAY_SECS);
                    return Err(Refusal {
                        budget: budget.name.clone(),
                        period: budget.period,
                        limit_kind,
                        limit,
                        used,
                        reserved,
                        requested,
                        resets_at: rfc3339(until),
                        retry_after: u64::try_from(resets.saturating_sub(now))
                            .unwrap_or(0)
                            .max(1),
                    });
                }
            }
        }
        let id = state.next_hold;
        state.next_hold += 1;
        state.held.insert(
            id,
            Held {
                member: ask.member.to_owned(),
                route: ask.route.to_owned(),
                tokens,
                cost_micros,
                requests: 1,
            },
        );
        Ok(Hold {
            ledger: Arc::clone(self),
            id,
            charge: ask.charge,
            key: Key {
                member: ask.member.to_owned(),
                day: today,
                route: ask.route.to_owned(),
                model: ask.model.to_owned(),
            },
            reserved_input: ask.input_tokens,
            reserved_output: ask.output_tokens,
            prices: ask.prices,
            progress: Progress::NotSent,
            streamed: false,
            ended: false,
        })
    }

    /// Ends a reservation, counting `charge` if there is one.
    fn settle(&self, id: u64, key: &Key, charge: Option<Counters>) {
        {
            let mut state = self.state.lock().expect("ledger lock poisoned");
            state.held.remove(&id);
            if let Some(charge) = &charge {
                state.usage.entry(key.clone()).or_default().add(charge);
            }
        }
        let Some(charge) = charge else { return };
        let sender = self.writer.lock().expect("ledger writer lock poisoned");
        let sent = sender
            .as_ref()
            .is_some_and(|sender| sender.send(Message::Add(key.clone(), charge)).is_ok());
        if !sent {
            // Only after `close`: counted in memory, lost to the next start.
            self.writable.store(false, Ordering::Relaxed);
            tracing::error!("a request was settled after the usage database closed");
        }
    }

    /// Waits until everything settled so far is in the database, or has
    /// failed to be written.
    pub(crate) fn sync(&self) {
        let (done, wait) = mpsc::channel();
        let sent = self
            .writer
            .lock()
            .expect("ledger writer lock poisoned")
            .as_ref()
            .is_some_and(|sender| sender.send(Message::Sync(done)).is_ok());
        if sent {
            let _ = wait.recv();
        }
    }

    /// Writes what is queued and stops the writer.
    pub(crate) fn close(&self) {
        self.sync();
        drop(
            self.writer
                .lock()
                .expect("ledger writer lock poisoned")
                .take(),
        );
        let thread = self
            .thread
            .lock()
            .expect("ledger thread lock poisoned")
            .take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }

    /// One member's budgets and usage, for `GET /stratum/usage`.
    pub(crate) fn report(&self, member: &str, budgets: &[Budget]) -> Value {
        let now = self.clock.unix();
        let today = now.div_euclid(DAY_SECS);
        let state = self.state.lock().expect("ledger lock poisoned");
        let budgets: Vec<Value> = budgets
            .iter()
            .map(|budget| {
                let (from, until) = period_days(budget.period, today);
                let used = state.used(member, budget, from, until);
                let (held_tokens, held_cost, held_requests) = state.reserved(member, budget);
                let mut entry = json!({
                    "name": budget.name,
                    "period": budget.period.as_str(),
                    "resets_at": rfc3339(until),
                    "routes": budget.routes,
                });
                if let Some(limit) = budget.tokens {
                    entry["tokens"] =
                        json!({"limit": limit, "used": used.tokens(), "reserved": held_tokens});
                }
                if let Some(limit) = budget.cost_micros {
                    entry["cost_micros"] =
                        json!({"limit": limit, "used": used.cost_micros, "reserved": held_cost});
                }
                if let Some(limit) = budget.requests {
                    entry["requests"] =
                        json!({"limit": limit, "used": used.requests, "reserved": held_requests});
                }
                entry
            })
            .collect();
        let rows = |from: i64, until: i64| -> Vec<Value> {
            let mut by_model: BTreeMap<(&str, &str), Counters> = BTreeMap::new();
            for (key, counters) in state.range(member, from, until) {
                by_model
                    .entry((&key.route, &key.model))
                    .or_default()
                    .add(counters);
            }
            by_model
                .into_iter()
                .map(|((route, model), c)| {
                    json!({
                        "route": route,
                        "model": model,
                        "requests": c.requests,
                        "estimated_requests": c.estimated,
                        "input_tokens": c.input_tokens,
                        "output_tokens": c.output_tokens,
                        "cost_micros": c.cost_micros,
                    })
                })
                .collect()
        };
        let (month_from, month_until) = period_days(Period::Month, today);
        json!({
            "member": member,
            "budgets": budgets,
            "day": {"from": rfc3339(today), "usage": rows(today, today + 1)},
            "month": {"from": rfc3339(month_from), "usage": rows(month_from, month_until)},
        })
    }
}

/// Makes every counter a whole number that is not negative, so [`load`]
/// cannot fail on one. `SQLite` turns an integer sum that overflows into a
/// floating-point number; a build that added without saturating could leave
/// one behind, and it is clamped here to the largest counter. Anything that
/// is not a number at all is refused, naming the row.
fn repair(connection: &Connection, path: &Path) -> Result<(), LedgerError> {
    let database = |error: rusqlite::Error| LedgerError::Database {
        path: path.to_owned(),
        reason: error.to_string(),
    };
    for column in COUNTER_COLUMNS {
        // A cast of a real to an integer truncates and clamps to the range.
        let repaired = connection
            .execute(
                &format!(
                    "UPDATE usage SET {column} = CAST(MAX({column}, 0) AS INTEGER) \
                     WHERE typeof({column}) = 'real' \
                        OR (typeof({column}) = 'integer' AND {column} < 0)"
                ),
                [],
            )
            .map_err(database)?;
        if repaired > 0 {
            tracing::warn!(
                column,
                rows = repaired,
                "usage database held counters that were not whole numbers; clamped"
            );
        }
        let odd = connection
            .query_row(
                &format!(
                    "SELECT member, day, route, model, typeof({column}) FROM usage \
                     WHERE typeof({column}) <> 'integer' LIMIT 1"
                ),
                [],
                |row| {
                    let (member, day, route, model): (String, i64, String, String) =
                        (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
                    Ok(LedgerError::Corrupt {
                        path: path.to_owned(),
                        column,
                        row: format!("member {member}, day {day}, route {route}, model {model}"),
                        found: row.get(4)?,
                    })
                },
            )
            .map(Some)
            .or_else(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(database(other)),
            })?;
        if let Some(corrupt) = odd {
            return Err(corrupt);
        }
    }
    Ok(())
}

fn load(connection: &Connection) -> rusqlite::Result<BTreeMap<Key, Counters>> {
    let mut statement = connection.prepare(
        "SELECT member, day, route, model, requests, estimated, input_tokens, output_tokens, \
         cost_micros FROM usage",
    )?;
    let count = |row: &rusqlite::Row<'_>, index: usize| -> rusqlite::Result<u64> {
        let value: i64 = row.get(index)?;
        Ok(u64::try_from(value).unwrap_or(0))
    };
    let rows = statement.query_map([], |row| {
        Ok((
            Key {
                member: row.get(0)?,
                day: row.get(1)?,
                route: row.get(2)?,
                model: row.get(3)?,
            },
            Counters {
                requests: count(row, 4)?,
                estimated: count(row, 5)?,
                input_tokens: count(row, 6)?,
                output_tokens: count(row, 7)?,
                cost_micros: count(row, 8)?,
            },
        ))
    })?;
    rows.collect()
}

/// A counter as `SQLite` stores it.
fn stored(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// The statement that adds one settled request to its row. Each sum
/// saturates at the largest integer: `SQLite` would otherwise turn an
/// overflowing sum into a floating-point number, which cannot be read back.
fn upsert_sql() -> String {
    let sums: Vec<String> = COUNTER_COLUMNS
        .iter()
        .map(|column| {
            format!(
                "{column} = CASE WHEN {column} > {max} - excluded.{column} THEN {max} \
                 ELSE {column} + excluded.{column} END",
                max = i64::MAX
            )
        })
        .collect();
    format!(
        "INSERT INTO usage (member, day, route, model, requests, estimated, input_tokens, \
         output_tokens, cost_micros) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
         ON CONFLICT (member, day, route, model) DO UPDATE SET {}",
        sums.join(", ")
    )
}

fn write_batch(connection: &mut Connection, batch: &[(Key, Counters)]) -> rusqlite::Result<()> {
    let transaction = connection.transaction()?;
    {
        let mut statement = transaction.prepare_cached(&upsert_sql())?;
        for (key, counters) in batch {
            statement.execute(params![
                key.member,
                key.day,
                key.route,
                key.model,
                stored(counters.requests),
                stored(counters.estimated),
                stored(counters.input_tokens),
                stored(counters.output_tokens),
                stored(counters.cost_micros),
            ])?;
        }
    }
    transaction.commit()
}

/// Adds settled requests to the database until every sender is gone. A
/// failed write marks the ledger unwritable and is tried again; nothing is
/// dropped while the process lives.
fn write_loop(
    mut connection: Connection,
    receiver: &mpsc::Receiver<Message>,
    writable: &AtomicBool,
) {
    let mut pending: Vec<(Key, Counters)> = Vec::new();
    let mut waiting: Vec<mpsc::Sender<()>> = Vec::new();
    let mut open = true;
    while open || !pending.is_empty() {
        let first = if pending.is_empty() {
            receiver
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        } else {
            receiver.recv_timeout(RETRY_AFTER)
        };
        let mut incoming = Vec::new();
        match first {
            Ok(message) => incoming.push(message),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => open = false,
        }
        while pending.len() + incoming.len() < MAX_BATCH {
            match receiver.try_recv() {
                Ok(message) => incoming.push(message),
                Err(_) => break,
            }
        }
        for message in incoming {
            match message {
                Message::Add(key, counters) => pending.push((key, counters)),
                Message::Sync(done) => waiting.push(done),
            }
        }
        if !pending.is_empty() {
            match write_batch(&mut connection, &pending) {
                Ok(()) => {
                    pending.clear();
                    if !writable.swap(true, Ordering::Relaxed) {
                        tracing::info!("usage database writable again");
                    }
                }
                Err(error) => {
                    if writable.swap(false, Ordering::Relaxed) {
                        tracing::error!(%error, "usage database write failed; requests refused");
                    }
                    if !open {
                        tracing::error!(
                            lost = pending.len(),
                            "usage database closed with settled requests unwritten"
                        );
                        pending.clear();
                    }
                }
            }
        }
        // Answered whether or not the write worked: the caller reads
        // `writable` for that.
        for done in waiting.drain(..) {
            let _ = done.send(());
        }
    }
}

/// How far a request got, for what it is charged if nothing more is known.
#[derive(Debug, Clone, Copy)]
enum Progress {
    /// Not sent upstream: nothing is charged.
    NotSent,
    /// Sent. `received` counts the answer's bytes; the two reports are what
    /// the upstream said it used, where it has.
    Sent {
        received: u64,
        input: Option<u64>,
        output: Option<u64>,
    },
}

/// One request's reservation. Settled exactly once: by [`Hold::release`], or
/// when it is dropped, from whatever is known by then.
#[derive(Debug)]
pub(crate) struct Hold {
    ledger: Arc<Ledger>,
    id: u64,
    charge: Charge,
    key: Key,
    reserved_input: u64,
    reserved_output: u64,
    prices: Prices,
    progress: Progress,
    /// The answer is a stream, so the bytes received follow what has been
    /// generated.
    streamed: bool,
    /// The answer ended properly, so what was reported is final.
    ended: bool,
}

impl Hold {
    /// The request has gone to the upstream: from now on it is charged.
    pub(crate) fn sent(&mut self) {
        if matches!(self.progress, Progress::NotSent) {
            self.progress = Progress::Sent {
                received: 0,
                input: None,
                output: None,
            };
        }
    }

    /// `bytes` more of the answer arrived.
    pub(crate) fn received(&mut self, bytes: u64) {
        if let Progress::Sent { received, .. } = &mut self.progress {
            *received = received.saturating_add(bytes);
        }
    }

    /// The upstream reported the request's input tokens.
    pub(crate) fn report_input(&mut self, tokens: u64) {
        if let Progress::Sent { input, .. } = &mut self.progress {
            *input = Some(tokens);
        }
    }

    /// The upstream reported the request's output tokens so far. A running
    /// count until [`Hold::ended`] is called.
    pub(crate) fn report_output(&mut self, tokens: u64) {
        if let Progress::Sent { output, .. } = &mut self.progress {
            *output = Some(tokens);
        }
    }

    /// The answer is a stream: its bytes arrive as it is generated.
    pub(crate) fn streamed(&mut self) {
        self.streamed = true;
    }

    /// The answer ended properly: a whole body was read to its end, or a
    /// stream's end marker was read. What was reported is now final.
    pub(crate) fn ended(&mut self) {
        self.ended = true;
    }

    /// Ends the reservation and charges nothing: the upstream refused the
    /// request, or it never reached one.
    pub(crate) fn release(mut self) {
        self.progress = Progress::NotSent;
    }

    /// What the request is charged.
    ///
    /// - The answer ended properly: the output the upstream reported, or
    ///   without a report the answer's bytes, at most the reservation.
    /// - A stream was cut after some of it arrived: the larger of those
    ///   bytes (at most the reservation) and the last count reported. A
    ///   count read before the end is a running count, never taken alone.
    /// - Anything else that was sent (no answer in time, the member gone
    ///   before the answer, a body that broke): the whole reserved output,
    ///   because the upstream may have generated all of it.
    ///
    /// Input is the upstream's report or the request's bytes. Both are
    /// capped at a multiple of the reservation, so no report, however
    /// large, costs a member more than that.
    fn charge(&self) -> Option<Counters> {
        let Progress::Sent {
            received,
            input,
            output,
        } = self.progress
        else {
            return None;
        };
        if self.charge == Charge::Call {
            return Some(Counters {
                requests: 1,
                ..Counters::default()
            });
        }
        let by_bytes = received.min(self.reserved_output);
        let (uncapped_output, known) = if self.ended {
            (output.unwrap_or(by_bytes), output.is_some())
        } else if self.streamed && received > 0 {
            (by_bytes.max(output.unwrap_or(0)), false)
        } else {
            (self.reserved_output, false)
        };
        let input_cap = self
            .reserved_input
            .saturating_mul(INPUT_CAP_MULTIPLE)
            .saturating_add(INPUT_CAP_ALLOWANCE);
        let output_cap = self.reserved_output.saturating_mul(OUTPUT_CAP_MULTIPLE);
        let uncapped_input = input.unwrap_or(self.reserved_input);
        let input_tokens = uncapped_input.min(input_cap);
        let output_tokens = uncapped_output.min(output_cap);
        let capped = input_tokens < uncapped_input || output_tokens < uncapped_output;
        if capped {
            tracing::warn!(
                route = %self.key.route,
                model = %self.key.model,
                reported_input = uncapped_input,
                reported_output = uncapped_output,
                input_cap,
                output_cap,
                "an upstream reported more than the request could use; capped"
            );
        }
        Some(Counters {
            requests: 1,
            estimated: u64::from(input.is_none() || !known || capped),
            input_tokens,
            output_tokens,
            cost_micros: self.prices.cost(input_tokens, output_tokens),
        })
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let charge = self.charge();
        if let Some(charge) = &charge {
            tracing::info!(
                member = &self.key.member[..8],
                route = %self.key.route,
                model = %self.key.model,
                input_tokens = charge.input_tokens,
                output_tokens = charge.output_tokens,
                cost_micros = charge.cost_micros,
                estimated = charge.estimated == 1,
                "request settled"
            );
        }
        self.ledger.settle(self.id, &self.key, charge);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMBER: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    /// 2026-12-08T12:00:00Z.
    const NOON: u64 = 1_796_731_200;

    fn budget(tokens: Option<u64>, cost: Option<u64>, period: Period) -> Vec<Budget> {
        vec![Budget {
            name: "b".to_owned(),
            period,
            tokens,
            cost_micros: cost,
            requests: None,
            routes: None,
        }]
    }

    fn ask(budgets: &[Budget], input: u64, output: u64) -> Ask<'_> {
        Ask {
            charge: Charge::Tokens,
            member: MEMBER,
            budgets,
            route: "r",
            model: "m",
            input_tokens: input,
            output_tokens: output,
            prices: Prices {
                input: 1_000_000,
                output: 3_000_000,
            },
        }
    }

    fn open(dir: &Path, at: u64) -> Arc<Ledger> {
        let clock = Clock::from_fn(move || UNIX_EPOCH + Duration::from_secs(at));
        Ledger::open(dir, &dir.join("usage.sqlite"), clock).expect("ledger opens")
    }

    #[test]
    fn a_month_runs_from_its_first_day_to_the_next_first() {
        let day = |text: &str| {
            let date = Date::parse(text, &time::format_description::well_known::Iso8601::DATE)
                .expect("a date");
            day_of(date)
        };
        assert_eq!(
            period_days(Period::Month, day("2026-12-08")),
            (day("2026-12-01"), day("2027-01-01")),
            "December rolls into the next year"
        );
        assert_eq!(
            period_days(Period::Month, day("2028-02-29")),
            (day("2028-02-01"), day("2028-03-01")),
            "a leap February"
        );
        assert_eq!(
            period_days(Period::Day, day("2026-12-08")),
            (day("2026-12-08"), day("2026-12-09")),
            "a day"
        );
        assert_eq!(rfc3339(day("2026-12-09")), "2026-12-09T00:00:00Z");
    }

    #[test]
    fn cost_is_rounded_up() {
        let prices = Prices {
            input: 1_000_000,
            output: 3_000_000,
        };
        assert_eq!(prices.cost(10, 5), 25, "whole micros");
        let tiny = Prices {
            input: 1,
            output: 0,
        };
        assert_eq!(tiny.cost(1, 0), 1, "a fraction of a micro is one");
        assert_eq!(tiny.cost(0, 0), 0, "nothing costs nothing");
    }

    #[test]
    fn a_reservation_counts_until_it_is_settled_and_the_report_replaces_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ledger = open(dir.path(), NOON);
        let budgets = budget(Some(100), None, Period::Day);

        let mut first = ledger
            .reserve(&ask(&budgets, 40, 20))
            .expect("60 of 100 fits");
        let refusal = ledger
            .reserve(&ask(&budgets, 40, 20))
            .expect_err("60 more does not fit beside a reservation of 60");
        assert_eq!(
            (
                refusal.limit_kind,
                refusal.limit,
                refusal.used,
                refusal.reserved,
                refusal.requested
            ),
            ("tokens", 100, 0, 60, 60)
        );
        assert_eq!(refusal.resets_at, "2026-12-09T00:00:00Z");
        assert_eq!(refusal.retry_after, 43_200, "twelve hours to midnight");

        first.sent();
        first.report_input(10);
        first.report_output(5);
        first.ended();
        drop(first);
        let second = ledger
            .reserve(&ask(&budgets, 40, 20))
            .expect("15 used and 60 asked fits in 100");
        second.release();
        let report = ledger.report(MEMBER, &budgets);
        assert_eq!(
            report["budgets"][0]["tokens"],
            json!({"limit": 100, "used": 15, "reserved": 0}),
            "{report}"
        );
        assert_eq!(report["day"]["usage"][0]["cost_micros"], 25, "{report}");
        ledger.close();
    }

    #[test]
    fn an_unreported_request_is_charged_the_estimate_and_an_unsent_one_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ledger = open(dir.path(), NOON);
        let budgets = budget(Some(10_000), None, Period::Day);

        drop(ledger.reserve(&ask(&budgets, 400, 100)).expect("fits"));
        let report = ledger.report(MEMBER, &budgets);
        assert_eq!(report["day"]["usage"], json!([]), "never sent: {report}");

        // A whole answer read to its end without usage: its bytes, then
        // the reservation when there are more bytes than that.
        for bytes in [30, 5_000] {
            let mut hold = ledger.reserve(&ask(&budgets, 400, 100)).expect("fits");
            hold.sent();
            hold.received(bytes);
            hold.ended();
            drop(hold);
        }
        let usage = &ledger.report(MEMBER, &budgets)["day"]["usage"][0];
        assert_eq!(usage["requests"], 2, "{usage}");
        assert_eq!(usage["estimated_requests"], 2, "{usage}");
        assert_eq!(usage["input_tokens"], 800, "the requests' bytes: {usage}");
        assert_eq!(
            usage["output_tokens"], 130,
            "30 bytes, then the reservation of 100: {usage}"
        );
        ledger.close();
    }

    /// One request's charge: `(input, output, estimated)`.
    fn charged(ledger: &Arc<Ledger>, shape: impl FnOnce(&mut Hold)) -> (u64, u64, u64) {
        let budgets = budget(Some(u64::MAX), None, Period::Day);
        let before = ledger.report(MEMBER, &budgets)["day"]["usage"][0].clone();
        let mut hold = ledger.reserve(&ask(&budgets, 400, 100)).expect("fits");
        hold.sent();
        shape(&mut hold);
        drop(hold);
        let after = ledger.report(MEMBER, &budgets)["day"]["usage"][0].clone();
        let grew =
            |field: &str| after[field].as_u64().unwrap_or(0) - before[field].as_u64().unwrap_or(0);
        (
            grew("input_tokens"),
            grew("output_tokens"),
            grew("estimated_requests"),
        )
    }

    #[test]
    fn a_running_count_never_replaces_the_estimate_before_the_end() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ledger = open(dir.path(), NOON);
        // H1: a stream cut after `message_start` said "1 output token".
        assert_eq!(
            charged(&ledger, |hold| {
                hold.streamed();
                hold.report_input(25);
                hold.report_output(1);
                hold.received(60);
            }),
            (25, 60, 1),
            "the bytes that arrived, not the placeholder count"
        );
        assert_eq!(
            charged(&ledger, |hold| {
                hold.streamed();
                hold.report_output(80);
                hold.received(60);
            }),
            (400, 80, 1),
            "the larger of the bytes and the running count"
        );
        assert_eq!(
            charged(&ledger, |hold| {
                hold.streamed();
                hold.report_input(25);
                hold.report_output(17);
                hold.received(900);
                hold.ended();
            }),
            (25, 17, 0),
            "after the end marker the count is the charge"
        );
    }

    #[test]
    fn a_sent_request_with_no_known_outcome_is_charged_its_whole_reservation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ledger = open(dir.path(), NOON);
        // M3: sent, then a timeout or the member gone before any answer.
        assert_eq!(charged(&ledger, |_| {}), (400, 100, 1));
        assert_eq!(
            charged(&ledger, Hold::streamed),
            (400, 100, 1),
            "a stream that was cut before any of it arrived"
        );
        assert_eq!(
            charged(&ledger, |hold| hold.received(30)),
            (400, 100, 1),
            "a whole answer that broke part way: all of it was generated"
        );
    }

    #[test]
    fn a_reported_count_is_capped_at_a_multiple_of_the_reservation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ledger = open(dir.path(), NOON);
        assert_eq!(
            charged(&ledger, |hold| {
                hold.report_input(u64::MAX);
                hold.report_output(u64::MAX);
                hold.ended();
            }),
            (
                400 * INPUT_CAP_MULTIPLE + INPUT_CAP_ALLOWANCE,
                100 * OUTPUT_CAP_MULTIPLE,
                1
            ),
            "capped, and counted as estimated"
        );
        assert_eq!(
            charged(&ledger, |hold| {
                hold.report_input(1_000);
                hold.report_output(150);
                hold.ended();
            }),
            (1_000, 150, 0),
            "a report a little over the reservation is taken as it is"
        );
    }

    #[test]
    fn a_counter_saturates_in_the_database_and_a_broken_one_is_repaired_at_start() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("usage.sqlite");
        let budgets = budget(None, Some(u64::MAX), Period::Day);
        let ledger = open(dir.path(), NOON);
        ledger.close();
        let day = i64::try_from(NOON).expect("fits") / DAY_SECS;
        let other = Connection::open(&path).expect("second connection");
        // A row at the largest counter, as a hostile count once left it.
        other
            .execute(
                "INSERT INTO usage VALUES (?1, ?2, 'r', 'm', 1, 0, ?3, ?3, ?3)",
                params![MEMBER, day, i64::MAX],
            )
            .expect("insert");
        let ledger = open(dir.path(), NOON);
        let mut hold = ledger.reserve(&ask(&budgets, 10, 10)).expect("fits");
        hold.sent();
        hold.report_input(10);
        hold.report_output(10);
        hold.ended();
        drop(hold);
        ledger.close();
        let (kind, value): (String, i64) = other
            .query_row(
                "SELECT typeof(input_tokens), input_tokens FROM usage",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("one row");
        assert_eq!((kind.as_str(), value), ("integer", i64::MAX), "saturated");
        open(dir.path(), NOON).close();

        // What an unsaturated sum leaves: a real. Clamped at the next start.
        other
            .execute_batch(
                "UPDATE usage SET output_tokens = 9.3e18, cost_micros = -5, requests = 2.0",
            )
            .expect("break");
        let ledger = open(dir.path(), NOON);
        let row = ledger.report(MEMBER, &budgets)["day"]["usage"][0].clone();
        assert_eq!(row["output_tokens"], i64::MAX, "{row}");
        assert_eq!(row["cost_micros"], 0, "{row}");
        assert_eq!(row["requests"], 2, "{row}");
        ledger.close();
        let kinds: String = other
            .query_row(
                "SELECT typeof(output_tokens) || typeof(cost_micros) || typeof(requests) \
                 FROM usage",
                [],
                |row| row.get(0),
            )
            .expect("one row");
        assert_eq!(kinds, "integerintegerinteger", "rewritten as whole numbers");

        // Not a number at all: refused, naming the row and the column.
        other
            .execute_batch("UPDATE usage SET estimated = 'many'")
            .expect("break");
        let clock = Clock::from_fn(move || UNIX_EPOCH + Duration::from_secs(NOON));
        let error = Ledger::open(dir.path(), &path, clock).expect_err("refused");
        let text = error.to_string();
        assert!(
            text.contains("column estimated") && text.contains("route r") && text.contains("text"),
            "{text}"
        );
    }

    /// A budget that sets only a request limit.
    fn request_budget(limit: u64) -> Vec<Budget> {
        vec![Budget {
            requests: Some(limit),
            ..budget(None, None, Period::Day).remove(0)
        }]
    }

    fn call(budgets: &[Budget]) -> Ask<'_> {
        Ask {
            charge: Charge::Call,
            input_tokens: 0,
            output_tokens: 0,
            ..ask(budgets, 0, 0)
        }
    }

    #[test]
    fn a_requests_limit_counts_settled_calls_and_calls_in_flight() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ledger = open(dir.path(), NOON);
        let budgets = request_budget(2);

        let mut first = ledger.reserve(&call(&budgets)).expect("1 of 2");
        let second = ledger
            .reserve(&call(&budgets))
            .expect("2 of 2, one in flight");
        let refusal = ledger
            .reserve(&call(&budgets))
            .expect_err("a third beside two in flight");
        assert_eq!(
            (
                refusal.limit_kind,
                refusal.limit,
                refusal.used,
                refusal.reserved,
                refusal.requested
            ),
            ("requests", 2, 0, 2, 1)
        );

        first.sent();
        drop(first);
        second.release();
        let _third = ledger
            .reserve(&call(&budgets))
            .expect("one settled, one released");
        let report = ledger.report(MEMBER, &budgets);
        assert_eq!(
            report["budgets"][0]["requests"],
            json!({"limit": 2, "used": 1, "reserved": 1}),
            "{report}"
        );
        assert!(report["budgets"][0].get("tokens").is_none(), "{report}");
    }

    #[test]
    fn a_call_is_one_request_and_nothing_else_and_ignores_token_limits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ledger = open(dir.path(), NOON);
        let mut budgets = budget(Some(10), Some(10), Period::Day);
        budgets[0].requests = Some(5);

        // A chat that overran its limit: 15 reported against 10.
        let mut chat = ledger.reserve(&ask(&budgets, 10, 0)).expect("fits");
        chat.sent();
        chat.report_input(15);
        drop(chat);
        ledger
            .reserve(&ask(&budgets, 1, 0))
            .expect_err("the token limit is spent");

        let mut tool = Ask {
            model: "loom.browse",
            ..call(&budgets)
        };
        tool.route = "tools";
        let mut hold = ledger
            .reserve(&tool)
            .expect("a spent token limit does not refuse a call");
        hold.sent();
        hold.received(10_000);
        hold.report_output(99);
        hold.ended();
        drop(hold);
        let report = ledger.report(MEMBER, &budgets);
        let rows = report["day"]["usage"].as_array().expect("rows");
        let row = rows
            .iter()
            .find(|row| row["model"] == "loom.browse")
            .expect("the tool's row");
        assert_eq!(
            (
                row["requests"].as_u64(),
                row["estimated_requests"].as_u64(),
                row["input_tokens"].as_u64(),
                row["output_tokens"].as_u64(),
                row["cost_micros"].as_u64()
            ),
            (Some(1), Some(0), Some(0), Some(0), Some(0)),
            "{row}"
        );
        assert_eq!(
            report["budgets"][0]["requests"]["used"], 2,
            "chat and the call both count: {report}"
        );
        assert_eq!(report["budgets"][0]["tokens"]["used"], 15, "{report}");
    }

    #[test]
    fn a_requests_limit_counts_chat_too_and_survives_a_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let budgets = request_budget(1);
        {
            let ledger = open(dir.path(), NOON);
            let mut chat = ledger.reserve(&ask(&budgets, 1, 1)).expect("1 of 1");
            chat.sent();
            drop(chat);
            ledger.close();
        }
        let ledger = open(dir.path(), NOON);
        let refusal = ledger
            .reserve(&call(&budgets))
            .expect_err("the chat request counted");
        assert_eq!((refusal.limit_kind, refusal.used), ("requests", 1));
    }

    #[test]
    fn a_cost_limit_refuses_by_cost() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ledger = open(dir.path(), NOON);
        let budgets = budget(None, Some(100), Period::Month);
        // 10 input at 1 and 30 output at 3 micros a token: 100.
        let hold = ledger
            .reserve(&ask(&budgets, 10, 30))
            .expect("exactly the limit");
        let refusal = ledger
            .reserve(&ask(&budgets, 1, 0))
            .expect_err("one micro more");
        assert_eq!(
            (refusal.limit_kind, refusal.reserved, refusal.requested),
            ("cost_micros", 100, 1)
        );
        assert_eq!(refusal.resets_at, "2027-01-01T00:00:00Z");
        hold.release();
        ledger.close();
    }

    #[test]
    fn usage_survives_a_close_and_an_open_and_resets_with_the_period() {
        let dir = tempfile::tempdir().expect("tempdir");
        let budgets = budget(Some(100), None, Period::Day);
        {
            let ledger = open(dir.path(), NOON);
            let mut hold = ledger.reserve(&ask(&budgets, 50, 50)).expect("fits");
            hold.sent();
            hold.report_input(50);
            hold.report_output(45);
            hold.ended();
            drop(hold);
            ledger.close();
        }
        let ledger = open(dir.path(), NOON + 60);
        assert!(
            ledger.reserve(&ask(&budgets, 5, 5)).is_err(),
            "95 of 100 used before the restart"
        );
        ledger.close();

        let tomorrow = open(dir.path(), NOON + 86_400);
        let hold = tomorrow
            .reserve(&ask(&budgets, 50, 50))
            .expect("a new day, a new budget");
        hold.release();
        let monthly = budget(Some(100), None, Period::Month);
        assert!(
            tomorrow.reserve(&ask(&monthly, 5, 5)).is_err(),
            "the month still holds yesterday's 95"
        );
        tomorrow.close();
    }

    #[test]
    fn a_failed_write_marks_the_ledger_unwritable_and_a_later_one_recovers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ledger = open(dir.path(), NOON);
        let budgets = budget(None, Some(u64::MAX), Period::Day);
        let other = Connection::open(dir.path().join("usage.sqlite")).expect("second connection");
        other
            .execute_batch("ALTER TABLE usage RENAME TO moved")
            .expect("rename");
        let mut hold = ledger.reserve(&ask(&budgets, 1, 1)).expect("fits");
        hold.sent();
        drop(hold);
        ledger.sync();
        assert!(!ledger.writable(), "the table is gone");

        other
            .execute_batch("ALTER TABLE moved RENAME TO usage")
            .expect("rename back");
        thread::sleep(RETRY_AFTER + Duration::from_millis(500));
        ledger.sync();
        assert!(ledger.writable(), "the queued request was written");
        ledger.close();
        let count: i64 = other
            .query_row("SELECT requests FROM usage", [], |row| row.get(0))
            .expect("one row");
        assert_eq!(count, 1, "nothing was dropped");
    }

    #[test]
    fn a_database_from_a_later_version_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("usage.sqlite");
        Connection::open(&path)
            .expect("create")
            .execute_batch("PRAGMA user_version = 9")
            .expect("set version");
        let error = Ledger::open(dir.path(), &path, Clock::system()).expect_err("refused");
        assert!(
            matches!(error, LedgerError::Version { found: 9, .. }),
            "{error}"
        );
    }

    #[test]
    fn existing_0755_state_directory_is_tightened_to_0700() {
        let parent = tempfile::tempdir().expect("tempdir");
        let state_dir = parent.path().join("state");
        fs::create_dir(&state_dir).expect("mkdir");
        fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o755)).expect("chmod 0755");
        let path = state_dir.join("usage.sqlite");
        let ledger = Ledger::open(&state_dir, &path, Clock::system()).expect("open");
        let mode = fs::symlink_metadata(&state_dir).expect("meta").mode() & 0o777;
        assert_eq!(mode, 0o700, "state dir tightened from 0755 to 0700");
        ledger.close();
    }
}
