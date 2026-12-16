//! The worker thread of the TUI (S1).
//!
//! Every request the interface makes runs here, so the input loop never waits
//! on the network: `q`, Esc and Ctrl-C work while a request hangs, and the
//! interface only ever applies finished answers.
//!
//! Before every signed request the worker reads the unsigned `/readyz` and
//! compares the node DID with the pinned one (TU11), including each of the
//! Audit screen's two or three requests. A different DID ends the job with
//! [`Outcome::Mismatch`] and no further signed request is sent.
//!
//! The check and the request are separate connections (each request builds
//! its own client), so a node swapped in between the two is not noticed by
//! that one request. A signed read that reached such a node could be replayed
//! within its validity window, because reads skip the replay table. The DID
//! is also only what the node says of itself, so the check guards against an
//! accidental swap, not against an impostor that repeats the public DID.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::thread;

use serde_json::Value;
use stratum_node_core::DidNostr;

use super::{bounded, Screen};
use crate::error::CliError;
use crate::session::Session;
use crate::ssh::{Prompting, StderrSink, Tunnel};
use crate::url::LoopbackUrl;
use crate::views::{
    audit_tail_lines, backup_list_lines, checkpoint_lines, invitation_list_lines,
    member_list_lines, peer_list_lines, workspace_slot_lines, StatusView,
};
use crate::wire::Readyz;

/// How many audit records one fetch asks for.
const AUDIT_PAGE: usize = 50;

/// One refresh of one screen.
#[derive(Debug)]
pub(super) struct FetchJob {
    pub(super) session: Session,
    pub(super) screen: Screen,
    pub(super) pinned: DidNostr,
    pub(super) audit_cursor: Option<u64>,
    pub(super) source: Option<std::sync::Arc<super::hardware::Source>>,
}

/// What it takes to open the `ssh` forward again.
#[derive(Debug, Clone)]
pub(super) struct ReconnectSpec {
    pub(super) program: PathBuf,
    pub(super) destination: String,
    pub(super) admin_port: u16,
    pub(super) url: LoopbackUrl,
    pub(super) sink: StderrSink,
    /// The host-side check (#157), made on every reconnect; `None` when the
    /// TUI was not given an exchange directory (no `--ssh` check).
    pub(super) check: Option<Box<super::host_check::HostCheck>>,
}

/// Work for the worker.
#[derive(Debug)]
pub(super) enum Job {
    Catalogue {
        session: Session,
        pinned: DidNostr,
        application: stratum_node_core::ApplicationId,
        action: crate::ApplicationAction,
    },
    Fetch(FetchJob),
    /// Open the forward again and run the TU11 check on it.
    Reconnect {
        base: Session,
        spec: ReconnectSpec,
        pinned: DidNostr,
    },
}

/// A page of audit records and the checkpoint above it.
#[derive(Debug)]
pub(super) struct AuditPage {
    pub(super) checkpoint: Vec<String>,
    pub(super) tail: Vec<String>,
    pub(super) has_records: bool,
    pub(super) cursor: Option<u64>,
}

/// What a successful fetch brought.
#[derive(Debug)]
pub(super) enum Fetched {
    Applications(Vec<stratum_node_core::ApplicationView>),
    Ready { ready: Box<Readyz>, raw: Value },
    Lines(Vec<String>),
    Audit(AuditPage),
    Hardware(super::hardware::Batch),
}

/// How a job ended.
#[derive(Debug)]
pub(super) enum Outcome {
    Fetched(Fetched),
    /// The node's DID is not the pinned one. No signed request was sent.
    Mismatch {
        pinned: DidNostr,
        observed: DidNostr,
    },
    Failed(CliError),
    /// The host-side check refused (or could not be made) on a reconnect. No
    /// signed request was sent, and none may follow until a later reconnect's
    /// check passes.
    HostRefused(CliError),
}

/// A finished job, for the interface to apply.
#[derive(Debug)]
pub(super) enum Msg {
    Done {
        screen: Screen,
        outcome: Outcome,
    },
    Reconnected {
        /// The new forward and the session through it, when it came up and
        /// the node there is the pinned one.
        link: Option<Box<(Tunnel, Session)>>,
        outcome: Outcome,
    },
}

/// Starts the worker. It ends when `jobs` is closed or `msgs` is.
pub(super) fn spawn(jobs: Receiver<Job>, msgs: Sender<Msg>) {
    let _ = thread::Builder::new()
        .name("stratum-tui-worker".to_owned())
        .spawn(move || {
            while let Ok(job) = jobs.recv() {
                if msgs.send(run(job)).is_err() {
                    break;
                }
            }
        });
}

/// Runs one job to its end.
pub(super) fn run(job: Job) -> Msg {
    match job {
        Job::Catalogue {
            session,
            pinned,
            application,
            action,
        } => {
            let result = (|| {
                read_pinned(&session, pinned)?;
                session
                    .change_catalogue(pinned, application, action)
                    .map_err(Outcome::Failed)?;
                read_pinned(&session, pinned)?;
                session
                    .catalogue_view()
                    .map(Fetched::Applications)
                    .map_err(Outcome::Failed)
            })();
            Msg::Done {
                screen: Screen::Applications,
                outcome: match result {
                    Ok(f) => Outcome::Fetched(f),
                    Err(e) => e,
                },
            }
        }
        Job::Fetch(job) => Msg::Done {
            screen: job.screen,
            outcome: fetch(&job),
        },
        Job::Reconnect { base, spec, pinned } => reconnect(&base, &spec, pinned),
    }
}

/// Reads `/readyz` and checks its DID against the pinned one.
fn read_pinned(session: &Session, pinned: DidNostr) -> Result<StatusView, Outcome> {
    let view = session.status_view().map_err(Outcome::Failed)?;
    if view.ready.node_did != pinned {
        return Err(Outcome::Mismatch {
            pinned,
            observed: view.ready.node_did,
        });
    }
    Ok(view)
}

/// Refreshes one screen: the pin check first, then the screen's own request.
pub(super) fn fetch(job: &FetchJob) -> Outcome {
    let view = match read_pinned(&job.session, job.pinned) {
        Ok(view) => view,
        Err(outcome) => return outcome,
    };
    if job.screen.hardware() {
        let Some(source) = &job.source else {
            return Outcome::Failed(CliError::Local("missing telemetry source".into()));
        };
        return Outcome::Fetched(Fetched::Hardware(source.read(job.screen)));
    }
    if matches!(
        job.screen,
        Screen::Status | Screen::Upgrade | Screen::Coding
    ) {
        return Outcome::Fetched(Fetched::Ready {
            ready: Box::new(view.ready),
            raw: view.raw,
        });
    }
    match fetch_signed(&job.session, job.screen, job.pinned, job.audit_cursor) {
        Ok(fetched) => Outcome::Fetched(fetched),
        Err(outcome) => outcome,
    }
}

/// The signed read behind one screen. Only called right after the pin check.
fn fetch_signed(
    session: &Session,
    screen: Screen,
    pinned: DidNostr,
    cursor: Option<u64>,
) -> Result<Fetched, Outcome> {
    if screen == Screen::Applications {
        return session
            .catalogue_view()
            .map(Fetched::Applications)
            .map_err(Outcome::Failed);
    }
    if screen == Screen::Audit {
        return fetch_audit(session, pinned, cursor).map(Fetched::Audit);
    }
    fetch_lines(session, screen)
        .map(|lines| Fetched::Lines(bounded(lines)))
        .map_err(Outcome::Failed)
}

/// The signed list behind a screen that shows one.
fn fetch_lines(session: &Session, screen: Screen) -> Result<Vec<String>, CliError> {
    Ok(match screen {
        Screen::Members => member_list_lines(&session.member_list_view()?.value),
        Screen::Invitations => invitation_list_lines(&session.invitation_list_view()?.value),
        Screen::Backups => backup_list_lines(&session.backup_list_view()?.value),
        Screen::Federation => peer_list_lines(&session.peer_list_view()?.value),
        Screen::Workspace => workspace_slot_lines(&session.workspace_slots_view()?.value),
        Screen::Audit
        | Screen::Applications
        | Screen::Status
        | Screen::Upgrade
        | Screen::System
        | Screen::Activity
        | Screen::Coding => {
            return Err(CliError::Local(
                "this screen has no signed list to read".to_owned(),
            ))
        }
    })
}

/// The audit checkpoint and the next page of the tail (TU32): the newest
/// records on the first call, the records after `cursor` on later ones.
///
/// The caller has just checked the DID for the checkpoint; the check is made
/// again before each further signed request.
fn fetch_audit(
    session: &Session,
    pinned: DidNostr,
    cursor: Option<u64>,
) -> Result<AuditPage, Outcome> {
    let failed = Outcome::Failed;
    let checkpoint = session.audit_checkpoint_view().map_err(failed)?;
    read_pinned(session, pinned)?;
    let tail = if let Some(cursor) = cursor {
        session
            .audit_tail_view(Some(cursor), Some(AUDIT_PAGE))
            .map_err(failed)?
    } else {
        let first = session
            .audit_tail_view(None, Some(AUDIT_PAGE))
            .map_err(failed)?;
        if first.value.has_more {
            let start = first
                .value
                .latest_sequence
                .saturating_sub(u64::try_from(AUDIT_PAGE).unwrap_or(u64::MAX));
            read_pinned(session, pinned)?;
            session
                .audit_tail_view(Some(start), Some(AUDIT_PAGE))
                .map_err(failed)?
        } else {
            first
        }
    };
    let new_cursor = match tail.value.records.last() {
        Some(last) => Some(last.sequence),
        None if cursor.is_none() => Some(tail.value.latest_sequence),
        None => cursor,
    };
    Ok(AuditPage {
        checkpoint: bounded(checkpoint_lines(&checkpoint.value)),
        tail: bounded(audit_tail_lines(&tail.value)),
        has_records: !tail.value.records.is_empty(),
        cursor: new_cursor,
    })
}

/// Opens the forward again (S2) and runs the TU11 check on what answers.
///
/// A forward whose node reports another DID is closed again at once and
/// nothing signed is sent through it.
fn reconnect(base: &Session, spec: &ReconnectSpec, pinned: DidNostr) -> Msg {
    let tunnel = match Tunnel::open_routed(
        &spec.program,
        &spec.destination,
        spec.admin_port,
        &spec.sink,
        Prompting::Never,
    ) {
        Ok(tunnel) => tunnel,
        Err(err) => {
            return Msg::Reconnected {
                link: None,
                outcome: Outcome::Failed(CliError::Local(format!(
                    "reconnect failed: {err}. If ssh needed a password or a passphrase, it \
                     cannot ask here: quit and reconnect from the shell, where it can"
                ))),
            }
        }
    };
    // The host's own check first (#157): a refusal ends the forward, and no
    // signed request is sent through it. The reason is shown on the screen.
    if let Some(check) = &spec.check {
        if let Err(err) = check.run(pinned) {
            drop(tunnel);
            return Msg::Reconnected {
                link: None,
                outcome: Outcome::HostRefused(err),
            };
        }
    }
    let session = base.for_node(spec.url.clone(), Some(tunnel.socket().to_path_buf()));
    match read_pinned(&session, pinned) {
        Ok(view) => Msg::Reconnected {
            link: Some(Box::new((tunnel, session))),
            outcome: Outcome::Fetched(Fetched::Ready {
                ready: Box::new(view.ready),
                raw: view.raw,
            }),
        },
        Err(outcome) => Msg::Reconnected {
            link: None,
            outcome,
        },
    }
}
