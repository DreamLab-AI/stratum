//! The runner's behaviour on workspace slots: `POST /v1/slots/{slot}/reserve`,
//! `POST /v1/slots/{slot}/wipe`, the slot list of `/v1/info`, and the
//! checks behind a create that mounts a slot.
//!
//! # What keeps a slot's data with its owner
//!
//! - A slot is mounted into a job only when its marker names the job's
//!   owner and generation, was written by this node, records no wipe, and
//!   the slot's filesystem is the one the marker recorded (checked when
//!   the create is begun, under its owner's turn).
//! - A reserve writes a marker only on a slot with no marker, after a
//!   check container found it empty, with a root that carries nothing a
//!   previous owner could have left on it (extended attributes, ACLs,
//!   inode flags, a mode other than 0700); it never replaces a marker.
//! - The slot a job is given is the filesystem the runner checked, in the
//!   tenant daemon's view too. A check container's report is compared
//!   with the runner's view at the reserve, and again before the first
//!   job mounts the slot after the runner starts or after the runner's
//!   view of the slot changes (another filesystem, or the slot mounted
//!   again). Between those, jobs mount the slot with no check container.
//! - A wipe is refused unless its request names the marker's owner and
//!   generation (or says the slot is quarantined), and while any container
//!   of that owner, or any container mounting the slot, exists. The marker
//!   records the wipe before the wipe container starts, and is deleted
//!   only after that container reported the slot emptied, and named as
//!   the filesystem it emptied the one the runner sees at the slot, before
//!   the wipe and after it. For a wipe aimed at an owner that is also the
//!   filesystem the marker recorded, which was required before the wipe
//!   began; a quarantined slot is wiped as it is, so there the marker's
//!   record is not compared.
//!
//! # A tenant's file names
//!
//! The entry a wipe stopped at is a tenant's file name. It goes to the
//! caller in `blocked` and is never logged. The wipe writes it in
//! printable characters only, and what is read from the report file is
//! put through the same rule again ([`SlotRefusal::blocked`]).
//!
//! # Ordering
//!
//! A slot is *busy* while a reserve checks it or a wipe deletes in it; a
//! busy slot is not reserved, wiped or mounted. A wipe takes the turns of
//! the owners it concerns only while it looks for their containers, then
//! marks the slot busy and releases them, so a long wipe never delays an
//! enforcement stop. A create holds its owner's turn, so a wipe either
//! finds the create's container or the create finds the slot busy.

use std::time::{SystemTime, UNIX_EPOCH};

use stratum_node_core::{DidNostr, ErrorCode, ImageId};
use stratum_work_wire::runner::{
    codes, slot_container_name, BlockedEntry, ContainerState, CreateRequest, ReserveRequest,
    Reserved, SlotInfo, SlotMarker, SlotProblem, SlotRole, WipeRequest, Wiped, WorkspaceMount,
    LABEL_OWNER, LABEL_ROLE, LABEL_RUNNER, LABEL_SLOT,
};
use tokio::time::Instant;

use super::marker::{Marker, MarkerRead, ReportReadError, MARKER_VERSION};
use super::{Activity, SlotFacts, SlotStore, SlotsStartError};
use crate::backend::{ContainerFacts, RuntimeBackend};
use crate::cgroup::CgroupReader;
use crate::profile::{oneoff_spec, OneOffSources};
use crate::refusal::Refusal;
use crate::service::Runner;
use crate::wipe::{printable, CheckReport, Report, WipeOutcome};

/// The `field` of a 409 `workspace_mismatch` whose marker is another
/// owner's, another generation's, or records a wipe.
pub const FIELD_MARKER: &str = "marker";
/// The `field` of a 409 `workspace_mismatch` when the check container
/// found entries in the slot, or could not read its root.
pub const FIELD_NOT_EMPTY: &str = "not_empty";
/// The `field` of a 409 `workspace_mismatch` when the slot as the tenant
/// daemon resolved it is not the filesystem the runner sees.
pub const FIELD_DAEMON_VIEW_DIFFERS: &str = "daemon_view_differs";

/// A refusal of a slot route: a [`Refusal`], and for a wipe that stopped,
/// the entry it stopped at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotRefusal {
    /// The status, code, message and field.
    pub refusal: Refusal,
    /// The entries a wipe could not remove (`workspace_wipe_incomplete`);
    /// empty otherwise. A path here is a tenant's file name: it goes to
    /// the caller and is never logged. Path and reason hold no control
    /// character, no invisible or direction-changing character: each is
    /// written as the `\xNN` of its bytes.
    pub blocked: Vec<BlockedEntry>,
}

impl From<Refusal> for SlotRefusal {
    fn from(refusal: Refusal) -> Self {
        Self {
            refusal,
            blocked: Vec::new(),
        }
    }
}

impl From<crate::backend::BackendError> for SlotRefusal {
    fn from(err: crate::backend::BackendError) -> Self {
        Refusal::from(err).into()
    }
}

/// 409 `workspace_mismatch` naming what disagrees.
const fn mismatch(field: &'static str) -> Refusal {
    Refusal {
        status: 409,
        code: ErrorCode::WORKSPACE_MISMATCH.as_str(),
        message: "the slot's marker or filesystem disagrees with the request",
        field: Some(field),
    }
}

fn problem(problem: SlotProblem) -> Refusal {
    mismatch(problem.as_str())
}

const BUSY: Refusal = Refusal::conflict("a reserve or wipe of the slot is running");

const fn internal(message: &'static str) -> Refusal {
    Refusal {
        status: 500,
        code: "internal",
        message,
        field: None,
    }
}

const WIPE_FAILED: Refusal = Refusal {
    status: 500,
    code: codes::WIPE_FAILED,
    message: "the wipe container left no valid report; the slot keeps its marker",
    field: None,
};

const WIPE_RUNNING: Refusal = Refusal {
    status: 409,
    code: codes::WIPE_RUNNING,
    message: "the wipe is still running; send the request again to wait for it",
    field: None,
};

/// The wipe container reported the slot emptied, but named another
/// filesystem than the one the runner sees at the slot, or none: the
/// daemon bound something else, so the slot is not shown to be empty.
const WIPE_ELSEWHERE: Refusal = Refusal {
    status: 500,
    code: codes::WIPE_FAILED,
    message: "the wipe container did not empty the filesystem the runner sees at the slot; the slot keeps its marker",
    field: None,
};

/// A check container that left no report says nothing about the slot, so
/// this is not a mismatch (which would quarantine a slot that may be
/// fine): the reserve failed and can be sent again.
const CHECK_FAILED: Refusal = Refusal {
    status: 502,
    code: codes::DAEMON_ERROR,
    message: "the check container left no valid report; nothing was reserved",
    field: None,
};

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// How a one-off container ended.
enum OneOff {
    /// It exited, and this is what its report file held.
    Finished {
        exit_code: Option<i64>,
        report: Result<Report, ReportReadError>,
    },
    /// The wait ran out; the container is still there.
    TimedOut,
}

impl OneOff {
    /// The report, if the container exited 0 and left a valid one. A
    /// container that was killed, or exited non-zero, never gives a
    /// report, whatever its file holds.
    fn report(self) -> Option<Report> {
        match self {
            Self::Finished {
                exit_code: Some(0),
                report: Ok(report),
            } => Some(report),
            _ => None,
        }
    }
}

/// Finds the image of the container the runner itself runs in, to start
/// one-off containers from it.
///
/// `hostname` is the content of `/etc/hostname`, which the container
/// runtime sets to the container's 12-digit ID prefix. The container with
/// that ID must carry `org.stratum.runner` equal to `node`; its image ID
/// is the answer.
///
/// # Errors
///
/// [`SlotsStartError::OwnImage`] when the hostname is not a container ID,
/// the daemon does not answer or knows no such container, the label is
/// missing or names another node, or the image is not an image ID.
pub async fn own_image<B: RuntimeBackend>(
    backend: &B,
    node: &DidNostr,
    hostname: &str,
) -> Result<ImageId, SlotsStartError> {
    let id = hostname.trim();
    let is_id =
        (12..=64).contains(&id.len()) && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !is_id {
        return Err(SlotsStartError::OwnImage(
            "the hostname is not a container ID; name the image with --wipe-image",
        ));
    }
    let facts = backend
        .inspect(id)
        .await
        .map_err(|_| SlotsStartError::OwnImage("the tenant daemon did not answer"))?
        .ok_or(SlotsStartError::OwnImage(
            "the tenant daemon has no container with the runner's hostname as its ID",
        ))?;
    if facts.labels.get(LABEL_RUNNER) != Some(&node.to_string()) {
        return Err(SlotsStartError::OwnImage(
            "the container does not carry org.stratum.runner with this node's DID",
        ));
    }
    facts
        .profile
        .image
        .parse()
        .map_err(|_| SlotsStartError::OwnImage("the container's image is not an image ID"))
}

/// Checks a wipe's request against the marker it found.
///
/// Without `quarantined` the marker must be absent, name exactly the
/// expected owner and generation (with or without a wipe begun), or be a
/// wipe-only marker, which names nobody and was written by an earlier wipe
/// that passed this check. With `quarantined` any marker is accepted.
fn check_wipe_marker(found: &MarkerRead, request: &WipeRequest) -> Result<(), Refusal> {
    if request.quarantined {
        return Ok(());
    }
    match found {
        MarkerRead::Absent => Ok(()),
        MarkerRead::Present(marker) => match marker.identity() {
            None => Ok(()),
            Some(named) if Some(named) == request.expect => Ok(()),
            Some(_) => Err(mismatch(FIELD_MARKER)),
        },
        MarkerRead::Unreadable => Err(problem(SlotProblem::MarkerUnreadable)),
        MarkerRead::OtherNode => Err(problem(SlotProblem::MarkerOtherNode)),
    }
}

impl SlotStore {
    /// The slot's filesystem facts, or the refusal for a slot that cannot
    /// be examined.
    fn facts(&self, slot: &str) -> Result<SlotFacts, Refusal> {
        self.probe()
            .inspect(slot)
            .map_err(|_| problem(SlotProblem::Unreadable))
    }

    /// The bind sources of the slot's one-off containers.
    fn sources(&self, slot: &str) -> Result<(String, String), Refusal> {
        let config = self.config();
        match (config.slot_source(slot), config.report_source(slot)) {
            (Some(slot), Some(report)) => Ok((slot, report)),
            _ => Err(Refusal::not_found("no such slot")),
        }
    }

    /// One slot as `/v1/info` lists it.
    fn info(&self, slot: &str, node: &DidNostr) -> SlotInfo {
        let found = self.markers().read(slot, node);
        let facts = self.probe().inspect(slot);
        let marker_problem = match found {
            MarkerRead::Unreadable => Some(SlotProblem::MarkerUnreadable),
            MarkerRead::OtherNode => Some(SlotProblem::MarkerOtherNode),
            _ => None,
        };
        let recorded = found.marker().and_then(Marker::recorded);
        let problem = match &facts {
            Err(_) => Some(SlotProblem::Unreadable),
            Ok(facts) => facts.problem(recorded.as_ref()).or(marker_problem),
        };
        let named = found.identity();
        let usable_bytes = match (&found, &facts) {
            (MarkerRead::Present(marker), _) if named.is_some() => Some(marker.usable_bytes),
            (MarkerRead::Absent, Ok(facts)) if problem.is_none() => Some(facts.avail_bytes),
            _ => None,
        };
        let wipe_begun = found
            .marker()
            .is_some_and(|marker| marker.wipe_begun_at.is_some());
        SlotInfo {
            slot: slot.to_owned(),
            total_bytes: facts.map_or(0, |facts| facts.total_bytes),
            usable_bytes,
            marker: named,
            wiping: wipe_begun || self.activity(slot) == Some(Activity::Wipe),
            problem,
        }
    }
}

impl<B: RuntimeBackend, C: CgroupReader> Runner<B, C> {
    /// The slot store, when `slot` is one of the runner's slots.
    fn slot_store(&self, slot: &str) -> Result<&SlotStore, Refusal> {
        self.slots
            .as_ref()
            .filter(|store| store.config().has(slot))
            .ok_or(Refusal::not_found("no such slot"))
    }

    /// The slots as `/v1/info` lists them: none for a runner without
    /// slots.
    pub(crate) fn slot_infos(&self) -> Vec<SlotInfo> {
        self.slots.as_ref().map_or_else(Vec::new, |store| {
            store
                .config()
                .slots()
                .iter()
                .map(|slot| store.info(slot, &self.node))
                .collect()
        })
    }

    /// Verifies that `slot` is configured, not busy/wiping, carries a healthy
    /// marker matching `(owner, generation)` for this node with no wipe begun,
    /// and passes its filesystem probe.
    ///
    /// # Errors
    ///
    /// 400 `bad_request` if the slot is not configured; 409 `conflict` while a
    /// reserve or check is running; 409 `workspace_mismatch` for a missing,
    /// wrong or wiping marker, or a filesystem problem.
    pub(crate) fn check_owned_slot(
        &self,
        slot: &str,
        owner: DidNostr,
        generation: u64,
    ) -> Result<(String, SlotFacts), Refusal> {
        let store = self.slot_store(slot).map_err(|_| {
            Refusal::bad_request("workspace", "the slot is not in the runner's list")
        })?;
        match store.activity(slot) {
            Some(Activity::Wipe) => return Err(mismatch(FIELD_MARKER)),
            Some(Activity::Reserve | Activity::Check) => return Err(BUSY),
            None => {}
        }
        let marker = match store.markers().read(slot, &self.node) {
            MarkerRead::Present(marker) => marker,
            MarkerRead::Absent => return Err(mismatch(FIELD_MARKER)),
            MarkerRead::Unreadable => return Err(problem(SlotProblem::MarkerUnreadable)),
            MarkerRead::OtherNode => return Err(problem(SlotProblem::MarkerOtherNode)),
        };
        let wanted = SlotMarker { owner, generation };
        if marker.identity() != Some(wanted) || marker.wipe_begun_at.is_some() {
            return Err(mismatch(FIELD_MARKER));
        }
        let facts = store.facts(slot)?;
        if let Some(found) = facts.problem(marker.recorded().as_ref()) {
            return Err(problem(found));
        }
        let (source, _) = store.sources(slot)?;
        Ok((source, facts))
    }

    /// The workspace a create mounts and its bind source, once the slot
    /// has been shown to be the create's owner's. Call it under the
    /// owner's turn.
    ///
    /// # Errors
    ///
    /// 409 `workspace_mismatch` naming what disagrees: `marker` (no
    /// marker, another owner or generation, or a wipe begun or running),
    /// or a [`SlotProblem`]. 409 `conflict` while a reserve of the slot is
    /// running, which says nothing against the slot.
    pub(crate) fn workspace_for<'request>(
        &self,
        request: &'request CreateRequest,
    ) -> Result<Option<(&'request WorkspaceMount, String, SlotFacts)>, Refusal> {
        let Some(workspace) = &request.workspace else {
            return Ok(None);
        };
        let (source, facts) =
            self.check_owned_slot(workspace.slot.as_str(), request.owner, request.generation)?;
        Ok(Some((workspace, source, facts)))
    }

    /// Shows that the tenant daemon resolves `slot` to the filesystem the
    /// runner sees as `facts`, before a job mounts it. Call it under the
    /// owner's turn, with the facts [`workspace_for`](Self::workspace_for)
    /// accepted.
    ///
    /// The runner checks a slot through its own mount namespace and the
    /// daemon binds it through the daemon's. A reserve compares the two;
    /// this compares them again when that comparison no longer covers the
    /// runner's view: after the runner started (the record is kept in
    /// memory only) and after the runner's view of the slot changed. It
    /// runs one check container then, and none otherwise, so jobs are not
    /// each preceded by a container.
    ///
    /// What this cannot see: a change in the daemon's mount namespace
    /// alone, with the runner's view of the slot left exactly as it was.
    /// After mounting or unmounting slots on the host, restart the runner
    /// (and the tenant daemon) so the views are compared afresh.
    ///
    /// # Errors
    ///
    /// 409 `workspace_mismatch`, `field` `daemon_view_differs`, when the
    /// views differ, or `filesystem_changed` when the runner's view
    /// changed during the check. 409 `conflict` while the slot is busy.
    /// 502 `daemon_error` when the check container left no valid report.
    pub(crate) async fn confirm_daemon_view(
        &self,
        slot: &str,
        facts: &SlotFacts,
    ) -> Result<(), Refusal> {
        let store = self.slot_store(slot)?;
        if store.view_agreed(slot, facts) {
            return Ok(());
        }
        let Some(_busy) = store.begin(slot, Activity::Check) else {
            return Err(BUSY);
        };
        let report = self.checked(store, slot).await?;
        if !store.probe().daemon_view_agrees(facts, &report) {
            tracing::warn!(slot, "the tenant daemon's view of the slot differs");
            return Err(mismatch(FIELD_DAEMON_VIEW_DIFFERS));
        }
        // The runner's view the report was compared with must still be
        // the runner's view.
        let after = store.facts(slot)?;
        store.record_view_agreed(slot, facts);
        if !store.view_agreed(slot, &after) {
            return Err(problem(SlotProblem::FilesystemChanged));
        }
        Ok(())
    }

    /// Runs a check container on `slot` and returns its report.
    ///
    /// # Errors
    ///
    /// 409 `conflict` while a wipe container of the slot still runs; 502
    /// `daemon_error` when the check container did not finish in time (it
    /// is then killed and removed) or left no valid report.
    async fn checked(&self, store: &SlotStore, slot: &str) -> Result<CheckReport, Refusal> {
        // A wipe container can only be here if a wipe was cut off after
        // its marker was deleted; one still running is not disturbed.
        let wipe = slot_container_name(&self.node, SlotRole::Wipe, slot);
        if let Some(left) = self.own_oneoff(&wipe).await? {
            if left.state == ContainerState::Running {
                return Err(BUSY);
            }
            self.backend.remove(&left.id).await?;
        }
        let deadline = Instant::now() + store.timings().check_wait;
        let ended = self
            .run_oneoff(store, SlotRole::Check, slot, deadline)
            .await?;
        if matches!(ended, OneOff::TimedOut) {
            let check = slot_container_name(&self.node, SlotRole::Check, slot);
            tracing::warn!(slot, "the check container did not finish in time; killed");
            self.remove_oneoff(&check).await?;
            return Err(CHECK_FAILED);
        }
        let Some(Report::Check(report)) = ended.report() else {
            tracing::warn!(slot, "the check container left no valid report");
            return Err(CHECK_FAILED);
        };
        Ok(report)
    }

    /// `POST /v1/slots/{slot}/reserve`: checks an unmarked slot (mounted,
    /// ext4, owned by the job user, empty as a check container sees it
    /// with a root that carries no attribute, ACL, inode flag or mode a
    /// previous owner could have left, the same filesystem in the
    /// daemon's view, at least
    /// `min_usable_bytes` usable) and writes its marker for the owner and
    /// generation. For a slot whose marker already names them it checks
    /// the filesystem again and answers the marker's sizes.
    ///
    /// # Errors
    ///
    /// 404 `not_found` (no such slot); 409 `conflict` (the slot is busy);
    /// 409 `workspace_mismatch` with `field` `marker`, `not_empty`,
    /// `daemon_view_differs` or a [`SlotProblem`]; 409 `slot_too_small`;
    /// 502 `daemon_error` when the check container left no report; 503 or
    /// 502 for the daemon. No marker is written by a refused reserve.
    pub async fn reserve(&self, slot: &str, request: &ReserveRequest) -> Result<Reserved, Refusal> {
        let store = self.slot_store(slot)?;
        let Some(_busy) = store.begin(slot, Activity::Reserve) else {
            return Err(BUSY);
        };
        let wanted = SlotMarker {
            owner: request.owner,
            generation: request.generation,
        };
        match store.markers().read(slot, &self.node) {
            MarkerRead::Unreadable => Err(problem(SlotProblem::MarkerUnreadable)),
            MarkerRead::OtherNode => Err(problem(SlotProblem::MarkerOtherNode)),
            MarkerRead::Present(marker) => {
                if marker.identity() != Some(wanted) || marker.wipe_begun_at.is_some() {
                    return Err(mismatch(FIELD_MARKER));
                }
                let facts = store.facts(slot)?;
                if let Some(found) = facts.problem(marker.recorded().as_ref()) {
                    return Err(problem(found));
                }
                Ok(Reserved {
                    slot: slot.to_owned(),
                    total_bytes: marker.total_bytes,
                    usable_bytes: marker.usable_bytes,
                })
            }
            MarkerRead::Absent => self.reserve_unmarked(store, slot, request).await,
        }
    }

    async fn reserve_unmarked(
        &self,
        store: &SlotStore,
        slot: &str,
        request: &ReserveRequest,
    ) -> Result<Reserved, Refusal> {
        let before = store.facts(slot)?;
        if let Some(found) = before.problem(None) {
            return Err(problem(found));
        }
        let report = self.checked(store, slot).await?;
        if report.entries != Some(0) {
            return Err(mismatch(FIELD_NOT_EMPTY));
        }
        // The root's own inode is the one thing of a previous owner's a
        // wipe does not delete. Anything left on it is that owner's data
        // in a slot called free, so it is refused as entries are.
        if !report.root_is_clean() {
            tracing::warn!(
                slot,
                root_mode = report.root_mode,
                root_attributes = ?report.root_attributes,
                root_flags = ?report.root_flags,
                "the slot's root carries a previous owner's metadata"
            );
            return Err(mismatch(FIELD_NOT_EMPTY));
        }
        if !store.probe().daemon_view_agrees(&before, &report) {
            return Err(mismatch(FIELD_DAEMON_VIEW_DIFFERS));
        }
        // Read again after the check: the usable size of the slot shown
        // empty, and proof that it is still the filesystem that was
        // checked.
        let after = store.facts(slot)?;
        if let Some(found) = after.problem(None) {
            return Err(problem(found));
        }
        if after.total_bytes != before.total_bytes {
            return Err(problem(SlotProblem::SizeChanged));
        }
        if after.fsid != before.fsid {
            return Err(problem(SlotProblem::FilesystemChanged));
        }
        if after.mount_id == before.mount_id {
            // The comparison above covers the view a job will be checked
            // against, so the first create runs no second check.
            store.record_view_agreed(slot, &after);
        }
        if after.avail_bytes < request.min_usable_bytes {
            return Err(Refusal {
                status: 409,
                code: codes::SLOT_TOO_SMALL,
                message: "the slot's usable size is below the minimum asked for",
                field: None,
            });
        }
        let marker = Marker {
            version: MARKER_VERSION,
            node: self.node,
            slot: slot.to_owned(),
            owner: Some(request.owner),
            generation: Some(request.generation),
            total_bytes: after.total_bytes,
            usable_bytes: after.avail_bytes,
            assigned_at: unix_now(),
            wipe_begun_at: None,
            fsid: after.fsid,
        };
        store.markers().write(&marker).map_err(|err| {
            tracing::error!(slot, error = %err, "the marker could not be written");
            internal("the slot's marker could not be written")
        })?;
        tracing::info!(slot, generation = request.generation, "slot reserved");
        Ok(Reserved {
            slot: slot.to_owned(),
            total_bytes: marker.total_bytes,
            usable_bytes: marker.usable_bytes,
        })
    }

    /// `POST /v1/slots/{slot}/wipe`: deletes every entry of the slot from
    /// a one-off container and, once that container reports the slot
    /// emptied, deletes the marker.
    ///
    /// The marker records the wipe before the container starts, so a slot
    /// whose wipe did not finish is never reserved or mounted. A call made
    /// while an earlier call's wipe container still runs waits for it and
    /// then wipes again, which finds what the first left.
    ///
    /// # Errors
    ///
    /// 404 `not_found`; 409 `conflict` (the slot is busy, or its marker
    /// changed while the call was checked); 409 `workspace_mismatch`
    /// (`field` `marker` or a [`SlotProblem`]) when the marker is not the
    /// one expected or the slot is not the filesystem to wipe; 409
    /// `workspace_in_use` while a container of the marker's or the
    /// expected owner, or one mounting the slot, exists in any state; 409
    /// `workspace_wipe_incomplete` with the entry the wipe stopped at; 409
    /// `wipe_running` when the wait ran out; 500 `wipe_failed` when the
    /// container left no valid report, or reported emptying a filesystem
    /// that is not the one the runner sees at the slot; 503 or 502 for
    /// the daemon.
    pub async fn wipe(&self, slot: &str, request: &WipeRequest) -> Result<Wiped, SlotRefusal> {
        let store = self.slot_store(slot)?;
        if store.activity(slot).is_some() {
            return Err(BUSY.into());
        }
        let found = store.markers().read(slot, &self.node);
        check_wipe_marker(&found, request)?;

        let mut owners: Vec<DidNostr> = found
            .identity()
            .into_iter()
            .chain(request.expect)
            .map(|named| named.owner)
            .collect();
        owners.sort();
        owners.dedup();
        let _busy = {
            // In key order, so two wipes never wait on each other.
            let mut turns = Vec::with_capacity(owners.len());
            for owner in &owners {
                turns.push(self.owner_turn(*owner).await);
            }
            self.refuse_in_use(store, slot, &owners).await?;
            let busy = store.begin(slot, Activity::Wipe).ok_or(BUSY)?;
            // The checks above were made against `found`. A reserve or a
            // wipe that finished since may have changed the marker.
            if store.markers().read(slot, &self.node) != found {
                return Err(BUSY.into());
            }
            busy
        };

        let facts = store.facts(slot)?;
        // A wipe never binds the directory beneath an unmounted slot. One
        // aimed at an owner's data also requires the filesystem that
        // owner's marker recorded; a quarantined slot is wiped as it is.
        let recorded = if request.quarantined {
            None
        } else {
            found.marker().and_then(Marker::recorded)
        };
        if let Some(wrong) = facts.problem(recorded.as_ref()) {
            return Err(problem(wrong).into());
        }

        // Before the marker says a wipe began: both one-off names must be
        // free or the runner's own, or nothing could run.
        let wipe = slot_container_name(&self.node, SlotRole::Wipe, slot);
        let check = slot_container_name(&self.node, SlotRole::Check, slot);
        let earlier = self.own_oneoff(&wipe).await?;
        self.own_oneoff(&check).await?;

        self.record_wipe_begun(store, slot, &found, &facts)?;
        tracing::info!(slot, quarantined = request.quarantined, "wipe begun");

        let deadline = Instant::now() + store.timings().wipe_wait;
        // An earlier call's wipe container: wait while it runs.
        if earlier.is_some() && self.wait_exit(store, &wipe, deadline).await?.is_none() {
            return Err(WIPE_RUNNING.into());
        }
        // A check container left by a reserve that was cut off only reads.
        self.remove_oneoff(&check).await?;

        let ended = self
            .run_oneoff(store, SlotRole::Wipe, slot, deadline)
            .await?;
        if matches!(ended, OneOff::TimedOut) {
            return Err(WIPE_RUNNING.into());
        }
        let Some(Report::Wipe(report)) = ended.report() else {
            tracing::warn!(slot, "the wipe container left no valid report");
            return Err(WIPE_FAILED.into());
        };
        match report.outcome {
            WipeOutcome::Emptied => {
                // The marker goes only if what was emptied is the slot:
                // the filesystem the runner saw before the wipe (which a
                // wipe aimed at an owner required to be the marker's) and
                // sees now. Otherwise the daemon bound something else,
                // and the owner's data may still be in the slot.
                let now = store.facts(slot)?;
                let probe = store.probe();
                if !(probe.wipe_view_agrees(&facts, &report)
                    && probe.wipe_view_agrees(&now, &report))
                {
                    tracing::warn!(
                        slot,
                        "the wipe container emptied another filesystem than the slot's"
                    );
                    return Err(WIPE_ELSEWHERE.into());
                }
                store.markers().delete(slot).map_err(|err| {
                    tracing::error!(slot, error = %err, "the marker could not be deleted");
                    internal("the slot is empty but its marker could not be deleted")
                })?;
                tracing::info!(slot, entries_removed = report.entries_removed, "slot wiped");
                Ok(Wiped {
                    slot: slot.to_owned(),
                    entries_removed: report.entries_removed,
                })
            }
            WipeOutcome::Blocked => {
                // The entry's path is a tenant's file name: not logged.
                tracing::warn!(slot, "the wipe stopped at an entry it could not remove");
                Err(SlotRefusal {
                    refusal: Refusal::code(
                        ErrorCode::WORKSPACE_WIPE_INCOMPLETE,
                        "the wipe stopped at an entry it could not remove; the slot keeps its marker",
                    ),
                    // Written printable by the wipe; made so again here,
                    // whatever wrote the file.
                    blocked: report
                        .blocked
                        .into_iter()
                        .map(|entry| BlockedEntry {
                            path: printable(&entry.path),
                            reason: printable(&entry.reason),
                        })
                        .collect(),
                })
            }
        }
    }

    /// Records in the slot's marker that a wipe has begun, before any
    /// wipe container starts. A marker of this node keeps everything else
    /// it says, and the time of the first beginning; without one that can
    /// be read, a wipe-only marker replaces whatever is at the name.
    fn record_wipe_begun(
        &self,
        store: &SlotStore,
        slot: &str,
        found: &MarkerRead,
        facts: &SlotFacts,
    ) -> Result<(), Refusal> {
        let now = unix_now();
        let begun = match found.marker() {
            Some(marker) => Marker {
                wipe_begun_at: marker.wipe_begun_at.or(Some(now)),
                ..marker.clone()
            },
            None => Marker {
                version: MARKER_VERSION,
                node: self.node,
                slot: slot.to_owned(),
                owner: None,
                generation: None,
                total_bytes: facts.total_bytes,
                usable_bytes: 0,
                assigned_at: now,
                wipe_begun_at: Some(now),
                fsid: facts.fsid.clone(),
            },
        };
        if found.marker() == Some(&begun) {
            return Ok(());
        }
        store.markers().write(&begun).map_err(|err| {
            tracing::error!(slot, error = %err, "the marker could not be written");
            internal("the slot's marker could not be written")
        })
    }

    /// Refuses a wipe while a container of one of `owners` exists in any
    /// state, or any container is labelled with the slot or mounts it.
    /// The slot's own one-off containers do not count.
    async fn refuse_in_use(
        &self,
        store: &SlotStore,
        slot: &str,
        owners: &[DidNostr],
    ) -> Result<(), Refusal> {
        let (source, _) = store.sources(slot)?;
        let owners: Vec<String> = owners.iter().map(DidNostr::to_hex).collect();
        let own = [SlotRole::Wipe, SlotRole::Check]
            .map(|role| slot_container_name(&self.node, role, slot));
        let containers = self.backend.list(&self.node).await?;
        let in_use = containers
            .iter()
            .filter(|facts| self.ours(facts))
            .filter(|facts| !(facts.labels.contains_key(LABEL_ROLE) && own.contains(&facts.name)))
            .any(|facts| {
                let of_owner = facts
                    .labels
                    .get(LABEL_OWNER)
                    .is_some_and(|owner| owners.contains(owner));
                let labelled = facts.labels.get(LABEL_SLOT).map(String::as_str) == Some(slot);
                let mounts = facts
                    .profile
                    .mounts
                    .iter()
                    .chain(&facts.profile.effective_mounts)
                    .any(|mount| mount.source == source);
                of_owner || labelled || mounts
            });
        if in_use {
            return Err(Refusal::code(
                ErrorCode::WORKSPACE_IN_USE,
                "a container of the slot's owner, or one mounting the slot, exists",
            ));
        }
        Ok(())
    }

    /// The one-off container named `name`, if the daemon has one.
    ///
    /// # Errors
    ///
    /// 409 `conflict` when a container has the name and is not this
    /// runner's one-off container: the runner never removes it.
    async fn own_oneoff(&self, name: &str) -> Result<Option<ContainerFacts>, Refusal> {
        let Some(facts) = self.backend.inspect(name).await? else {
            return Ok(None);
        };
        if !self.ours(&facts) || !facts.labels.contains_key(LABEL_ROLE) {
            return Err(Refusal::conflict(
                "a container that is not this runner's has a one-off container's name",
            ));
        }
        Ok(Some(facts))
    }

    /// Removes the one-off container named `name`, killing it first if it
    /// runs. Nothing to remove is success.
    async fn remove_oneoff(&self, name: &str) -> Result<(), Refusal> {
        if let Some(facts) = self.own_oneoff(name).await? {
            if facts.state == ContainerState::Running {
                self.backend.kill(&facts.id).await?;
            }
            self.backend.remove(&facts.id).await?;
        }
        Ok(())
    }

    /// Waits until the container named `name` has exited or is gone:
    /// `Some(exit code)`. `None` when `deadline` passes first.
    async fn wait_exit(
        &self,
        store: &SlotStore,
        name: &str,
        deadline: Instant,
    ) -> Result<Option<Option<i64>>, Refusal> {
        loop {
            match self.backend.inspect(name).await? {
                None => return Ok(Some(None)),
                Some(facts) if facts.state == ContainerState::Exited => {
                    return Ok(Some(facts.exit_code))
                }
                Some(_) => {}
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            tokio::time::sleep(store.timings().poll).await;
        }
    }

    /// Runs one wipe or check container on `slot` and reads its report.
    ///
    /// Any container already holding the name is removed first: one-off
    /// containers are never reused. The report file is made fresh before
    /// the create, so the container can only write the file this run
    /// reads.
    async fn run_oneoff(
        &self,
        store: &SlotStore,
        role: SlotRole,
        slot: &str,
        deadline: Instant,
    ) -> Result<OneOff, Refusal> {
        let (slot_source, report_source) = store.sources(slot)?;
        let sources = OneOffSources {
            slot: &slot_source,
            report: &report_source,
        };
        let spec = oneoff_spec(&self.node, role, slot, store.wipe_image(), sources);
        self.remove_oneoff(&spec.name).await?;
        store.markers().prepare_report(slot).map_err(|err| {
            tracing::error!(slot, error = %err, "the report file could not be made");
            internal("the report file could not be made")
        })?;
        let handle = match self.backend.create(&spec).await {
            Ok(handle) => handle,
            Err(err) => {
                tracing::warn!(slot, role = role.as_str(), error = %err, "one-off create failed");
                self.discard_named(&spec.name).await;
                return Err(err.into());
            }
        };
        if let Err(err) = self.backend.start(&handle.id).await {
            tracing::warn!(slot, role = role.as_str(), error = %err, "one-off start failed");
            self.discard(&handle.id).await;
            return Err(err.into());
        }
        let Some(exit_code) = self.wait_exit(store, &spec.name, deadline).await? else {
            return Ok(OneOff::TimedOut);
        };
        let report = store.markers().take_report(slot);
        if let Err(err) = self.backend.remove(&handle.id).await {
            // It has exited and mounts nothing that runs; the next
            // one-off container of this name removes it.
            tracing::warn!(slot, role = role.as_str(), error = %err, "one-off remove failed");
        }
        Ok(OneOff::Finished { exit_code, report })
    }
}
