//! Step 3b-3 store: workspace slots (E3b.28, E3b.29 and the slot half of
//! E3b.30).
//!
//! A slot is held by one owner and generation, an owner holds one slot per
//! generation, and every transition is one guarded transaction with its
//! audit record. A transition whose guard fails changes no row of any
//! table, the replay table included, and writes no audit record
//! ([`Node::snapshot`] compares all of them, `workspace_slot` too).

use std::collections::BTreeSet;
use std::sync::{Arc, Barrier};
use std::time::Duration;

use rusqlite::types::Value;
use stratum_node_core::{DidNostr, InvitationId, MemberState, UnixTime};
use stratum_store::{
    action, Actor, Admission, ArchivePolicy, AuditRecord, Consented, ExpiryCause, InstallBounds,
    InstallationError, InstallationKey, InstallationState, Intake, InvitationError,
    InvitationState, JobError, JobResult, JobState, LeaseState, MarkerIdentity, Mutation,
    NewInstallation, NewInvitation, NewJob, Outcome, OwnerRecord, PodData, PurgeError, Quarantine,
    QuarantineCause, QuarantineSlot, RedeemError, Redemption, Released, Removal, ResultKind,
    SlotError, SlotSeen, SlotState, Store, StoredResponse, WipeFrom, WipeStart, WorkspaceEvidence,
    WorkspaceMode, WorkspaceSlot,
};

use crate::app_keys::admit_active_member;
use crate::catalogue::{
    claim, combine, consent_for, hex_id, offered, ok, records, resume, snapshot as tables, suspend,
    World, ORIGIN,
};
use crate::common::{admin, at, did, raw};

/// A slot's total size, as the runner would report it.
const TOTAL: u64 = 1_182_793_728;
/// A slot's usable size when empty.
const USABLE: u64 = 1_077_936_128;
/// The one application every installation here is of.
const APP: u32 = 1;

/// A slot with no marker, as the runner first reports it.
fn unmarked(slot: &str) -> SlotSeen<'_> {
    SlotSeen {
        slot,
        marker: None,
        any_marker: false,
        total_bytes: TOTAL,
        usable_bytes: Some(USABLE),
    }
}

fn marker(owner: DidNostr, generation: u64) -> MarkerIdentity {
    MarkerIdentity { owner, generation }
}

fn fresh<T>(outcome: Outcome<T>) -> T {
    let Outcome::Fresh { value, .. } = outcome else {
        panic!("the operation must execute, not replay");
    };
    value
}

/// A store with a bound administrator, a clock that only moves forward and
/// the helpers the slot tests share.
struct Node {
    world: World,
    clock: u64,
    invitations: u8,
}

impl Node {
    /// A node whose store has recorded each of `slots` as `free`.
    fn new(slots: &[&str]) -> Self {
        let mut node = Self {
            world: World::new(),
            clock: 2_000,
            invitations: 200,
        };
        for slot in slots {
            node.see(&unmarked(slot));
        }
        node
    }

    fn tick(&mut self) -> UnixTime {
        self.clock += 10;
        at(self.clock)
    }

    fn see(&mut self, seen: &SlotSeen<'_>) -> WorkspaceSlot {
        let now = self.tick();
        self.world
            .store
            .record_slot_seen(seen, now)
            .expect("record")
            .expect("a slot seen for the first time")
    }

    /// An `active` member, admitted on first use.
    fn member(&mut self, tag: u8) -> DidNostr {
        let owner = did(tag);
        if self.world.store.member(owner).expect("read").is_none() {
            admit_active_member(&mut self.world.store, owner, tag);
        }
        owner
    }

    fn generation(&self, owner: DidNostr) -> u64 {
        self.world
            .store
            .member(owner)
            .expect("read")
            .expect("member")
            .generation()
    }

    fn state(&self, owner: DidNostr) -> MemberState {
        self.world
            .store
            .member(owner)
            .expect("read")
            .expect("member")
            .state()
    }

    /// A `pending_consent` installation with its key attached.
    fn install(&mut self, owner: DidNostr, id: u8, mode: WorkspaceMode) -> String {
        let application = hex_id(APP);
        if self
            .world
            .store
            .application(&application)
            .expect("read")
            .is_none()
        {
            self.world.approve(&application);
        }
        let installation = hex_id(u32::from(id));
        let now = self.tick();
        let mutation = self
            .world
            .mutation(owner, &format!("install-{id}"), &installation, now);
        self.world
            .store
            .create_installation(
                &mutation,
                &NewInstallation {
                    id: installation.clone(),
                    application,
                    schedule_secs: 300,
                    workspace_mode: mode,
                    calendar: None,
                },
                &InstallBounds::UNBOUNDED,
                ok,
            )
            .expect("create installation");
        let pk = did(id.wrapping_add(100));
        let now = self.tick();
        self.world
            .store
            .attach_installation_key(
                &installation,
                &InstallationKey {
                    pk,
                    origin: ORIGIN.to_owned(),
                },
                &offered(pk),
                now,
            )
            .expect("attach key");
        installation
    }

    fn consent_mutation(&mut self, owner: DidNostr, installation: &str) -> Mutation {
        let now = self.tick();
        self.world
            .mutation(owner, &format!("consent-{installation}"), installation, now)
    }

    fn consent(
        &mut self,
        owner: DidNostr,
        installation: &str,
        slots: &[&str],
    ) -> Result<Outcome<Consented>, InstallationError> {
        let grants = self
            .world
            .store
            .grant_records(installation)
            .expect("grants");
        let mutation = self.consent_mutation(owner, installation);
        self.world.store.consent_installation(
            &mutation,
            installation,
            &consent_for(&grants),
            slots,
            combine,
            |_| stratum_store::EgressOffer::none(),
            ok,
        )
    }

    /// A member with a consented write installation; returns the slot the
    /// consent reserved or reused.
    fn reserved(&mut self, tag: u8, id: u8, slots: &[&str]) -> (DidNostr, WorkspaceSlot) {
        let owner = self.member(tag);
        let installation = self.install(owner, id, WorkspaceMode::Write);
        let consented = fresh(self.consent(owner, &installation, slots).expect("consent"));
        let slot = consented
            .slot
            .expect("a workspace installation gets a slot");
        (owner, slot)
    }

    /// A member whose slot is `assigned`.
    fn assigned(&mut self, tag: u8, id: u8, slot: &str) -> DidNostr {
        let (owner, held) = self.reserved(tag, id, &[slot]);
        assert_eq!(held.slot(), slot, "the only candidate");
        let generation = self.generation(owner);
        let now = self.tick();
        self.world
            .store
            .assign_slot(slot, owner, generation, TOTAL, USABLE, now)
            .expect("assign");
        owner
    }

    fn slot(&self, name: &str) -> WorkspaceSlot {
        self.world
            .store
            .workspace_slot(name)
            .expect("read")
            .expect("slot row")
    }

    /// The administrator's signed request for `operation`.
    fn admin(&mut self, operation: &str) -> Mutation {
        let now = self.tick();
        self.world.mutation(admin(), operation, operation, now)
    }

    /// An administrator's request for a wipe, as the member route sends it:
    /// bound to the member a [`WipeFrom::WipePending`] names.
    fn admin_about(&mut self, operation: &str, from: WipeFrom) -> Mutation {
        let mutation = self.admin(operation);
        match from {
            WipeFrom::WipePending { owner } => mutation.within_member(owner),
            _ => mutation,
        }
    }

    /// Suspends and removes a member, waiving the archive.
    fn remove(&mut self, owner: DidNostr, tag: &str) {
        let now = self.tick();
        suspend(&mut self.world, owner, &format!("suspend-{tag}"), now);
        let mutation = self.admin(&format!("remove-{tag}"));
        self.world
            .store
            .remove_member(
                &mutation,
                owner,
                &Removal {
                    archive: ArchivePolicy::Waived,
                    grace: Duration::from_secs(120),
                },
                ok,
            )
            .expect("remove");
    }

    /// Purges a removed member's pod data, once the grace has passed.
    fn purge(&mut self, owner: DidNostr) {
        self.clock += 200;
        let now = self.tick();
        let ticket = self
            .world
            .store
            .begin_purge(owner, now, Actor::Operator)
            .expect("begin purge")
            .ticket();
        let now = self.tick();
        self.world
            .store
            .finish_purge(owner, ticket.generation(), now, Actor::Operator)
            .expect("finish purge");
    }

    /// Quarantines a slot from the row as it is now.
    fn quarantine(
        &mut self,
        slot: &str,
        quarantine: Quarantine,
        owner_record: OwnerRecord,
    ) -> Result<WorkspaceSlot, SlotError> {
        let row = self.slot(slot);
        let now = self.tick();
        self.world.store.quarantine_slot(
            &QuarantineSlot {
                slot,
                from: row.state(),
                owner: row.owner().zip(row.generation()),
                quarantine,
                owner_record,
            },
            Actor::System,
            now,
        )
    }

    /// Runs a whole wipe: intent, then the result.
    fn wipe(&mut self, slot: &str, from: WipeFrom, operation: &str) -> WorkspaceSlot {
        let begin = self.admin_about(operation, from);
        let started = self
            .world
            .store
            .begin_wipe(&begin, slot, from)
            .expect("begin wipe");
        assert!(
            matches!(started, WipeStart::Started(_)),
            "the wipe starts: {started:?}"
        );
        let finish = self.admin_about(operation, from);
        fresh(
            self.world
                .store
                .finish_wipe(&finish, slot, 7, ok)
                .expect("finish wipe"),
        )
    }

    /// The administrator's release of `owner`'s slot.
    #[expect(
        clippy::panic_in_result_fn,
        reason = "a replay where rows are expected is a failure of the test, not an outcome"
    )]
    fn release(
        &mut self,
        owner: DidNostr,
        operation: &str,
        reason: Option<&str>,
    ) -> Result<Vec<WorkspaceSlot>, SlotError> {
        let mutation = self.admin(operation).within_member(owner);
        match self
            .world
            .store
            .release_workspace(&mutation, owner, reason)?
        {
            Released::Slots(rows) => Ok(rows),
            other => panic!("a replay where rows were expected: {other:?}"),
        }
    }

    /// The member's whole row, as the table holds it.
    fn member_row(&self, owner: DidNostr) -> Vec<String> {
        let conn = raw(self.world.store.path());
        let mut stmt = conn
            .prepare("SELECT * FROM member WHERE did = ?1")
            .expect("prepare");
        let columns = stmt.column_count();
        stmt.query_row([owner.to_string()], |row| {
            (0..columns)
                .map(|index| row.get::<_, Value>(index).map(|value| format!("{value:?}")))
                .collect::<Result<Vec<_>, _>>()
        })
        .expect("the member row")
    }

    fn issue(
        &mut self,
        subject: DidNostr,
        workspace: WorkspaceEvidence,
    ) -> Result<InvitationId, InvitationError> {
        self.invitations += 1;
        let id = InvitationId::from_bytes([self.invitations; 16]);
        let mutation = self.admin(&format!("invite-{}", self.invitations));
        let new = NewInvitation {
            id,
            subject,
            expires_at: at(self.clock + 86_400),
            pod_data: PodData::Absent,
            workspace,
        };
        self.world
            .store
            .issue_invitation(&mutation, &new, ok)
            .map(|_| id)
    }

    fn redeem(
        &mut self,
        signer: DidNostr,
        invitation: InvitationId,
        workspace: WorkspaceEvidence,
    ) -> Result<Redemption, RedeemError> {
        self.redeem_with(signer, invitation, PodData::Absent, workspace)
    }

    fn redeem_with(
        &mut self,
        signer: DidNostr,
        invitation: InvitationId,
        pod_data: PodData,
        workspace: WorkspaceEvidence,
    ) -> Result<Redemption, RedeemError> {
        let now = self.tick();
        let mutation = self.world.mutation(signer, "redeem", "redeem", now);
        let admission = Admission {
            invitation,
            pod_url: format!("{ORIGIN}/pods/{}/", signer.to_hex()),
            operation_id: crate::common::op(&format!("admission-{invitation}")),
            max_tenants: 16,
            intake: Intake::Open,
            pod_data,
            workspace,
        };
        self.world.store.redeem(&mutation, &admission, ok)
    }

    /// Every row of every table a slot transition may touch.
    fn snapshot(&self) -> Vec<String> {
        let path = self.world.store.path();
        let mut out = tables(path);
        let conn = raw(path);
        let mut stmt = conn
            .prepare("SELECT * FROM workspace_slot ORDER BY slot")
            .expect("prepare dump");
        let columns = stmt.column_count();
        let rows = stmt
            .query_map([], |row| {
                (0..columns)
                    .map(|index| row.get::<_, Value>(index).map(|value| format!("{value:?}")))
                    .collect::<Result<Vec<_>, _>>()
            })
            .expect("dump")
            .collect::<Result<Vec<_>, _>>()
            .expect("rows");
        out.extend(
            rows.into_iter()
                .map(|row| format!("workspace_slot: {}", row.join(" | "))),
        );
        out
    }

    fn unchanged(&self, before: &[String], what: &str) {
        assert_eq!(self.snapshot(), before, "{what} changed the store");
    }

    /// The `workspace.*` records, in order.
    fn workspace_records(&self) -> Vec<AuditRecord> {
        self.world
            .store
            .audit_entries(0, 100_000)
            .expect("audit entries")
            .into_iter()
            .map(|entry| entry.record().clone())
            .filter(|record| record.action().starts_with("workspace."))
            .collect()
    }
}

/// Rewrites one slot row directly: the states a restored store can hold
/// that the methods here would not produce in this order.
fn force(
    node: &Node,
    slot: &str,
    state: &str,
    owner: Option<(DidNostr, u64)>,
    reason: Option<&str>,
) {
    let changed = raw(node.world.store.path())
        .execute(
            "UPDATE workspace_slot SET state = ?2, owner = ?3, generation = ?4, \
             quarantine_reason = ?5, wipe_begun_at = NULL WHERE slot = ?1",
            rusqlite::params![
                slot,
                state,
                owner.map(|(did, _)| did.to_string()),
                owner.map(|(_, generation)| i64::try_from(generation).expect("small")),
                reason
            ],
        )
        .expect("force a slot row");
    assert_eq!(changed, 1, "the slot row exists");
}

/// E3b.28: two owners consenting at once, from two handles, never share a
/// slot. With two free slots each gets its own; with one, exactly one
/// consent commits and the other is refused with nothing committed.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "sets up the race and checks the winner and the loser"
)]
fn e3b_28_two_owners_consenting_at_once_never_share_a_slot() {
    for round in 0..24u8 {
        let two_slots = round % 2 == 0;
        let recorded: &[&str] = if two_slots {
            &["slot0", "slot1"]
        } else {
            &["slot0"]
        };
        let mut node = Node::new(recorded);
        let entrants: Vec<_> = [(20u8, 2u8), (21, 3)]
            .into_iter()
            .map(|(tag, id)| {
                let owner = node.member(tag);
                let installation = node.install(owner, id, WorkspaceMode::Write);
                let grants = node
                    .world
                    .store
                    .grant_records(&installation)
                    .expect("grants");
                let mutation = node.consent_mutation(owner, &installation);
                (owner, installation, grants, mutation)
            })
            .collect();
        let path = node.world.store.path().to_path_buf();
        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = entrants
            .into_iter()
            .map(|(owner, installation, grants, mutation)| {
                let barrier = Arc::clone(&barrier);
                let path = path.clone();
                std::thread::spawn(move || {
                    let mut store = Store::open(&path).expect("second handle");
                    barrier.wait();
                    let outcome = store.consent_installation(
                        &mutation,
                        &installation,
                        &consent_for(&grants),
                        &["slot0", "slot1"],
                        combine,
                        |_| stratum_store::EgressOffer::none(),
                        ok,
                    );
                    (owner, installation, outcome)
                })
            })
            .collect();
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().expect("thread"))
            .collect();

        let mut held = BTreeSet::new();
        let mut winners = 0;
        for (owner, installation, outcome) in &results {
            let row = node.world.store.workspace_slot_of(*owner, 1).expect("read");
            let installed = node
                .world
                .store
                .installation(installation)
                .expect("read")
                .expect("row")
                .state();
            match outcome {
                Ok(outcome) => {
                    let Outcome::Fresh { value, .. } = outcome else {
                        panic!("round {round}: a first consent is fresh");
                    };
                    let slot = value.slot.clone().expect("a slot");
                    assert_eq!(slot.state(), SlotState::Reserved, "round {round}: reserved");
                    assert_eq!(slot.owner(), Some(*owner), "round {round}: its owner");
                    assert_eq!(row.as_ref(), Some(&slot), "round {round}: the stored row");
                    assert_eq!(installed, InstallationState::Active, "round {round}");
                    assert!(
                        held.insert(slot.slot().to_owned()),
                        "round {round}: {} was given twice",
                        slot.slot()
                    );
                    winners += 1;
                }
                Err(error) => {
                    assert_eq!(
                        *error,
                        InstallationError::WorkspaceUnavailable,
                        "round {round}: the only refusal is no free slot"
                    );
                    assert_eq!(row, None, "round {round}: the loser holds nothing");
                    assert_eq!(
                        installed,
                        InstallationState::PendingConsent,
                        "round {round}: the loser's consent was not recorded"
                    );
                }
            }
        }
        assert_eq!(
            winners,
            recorded.len(),
            "round {round}: one consent per free slot: {results:?}"
        );
        assert_eq!(
            node.workspace_records()
                .iter()
                .filter(|record| record.action() == action::WORKSPACE_RESERVED)
                .count(),
            winners,
            "round {round}: one reservation record per winner"
        );
    }
}

/// E3b.28: a consent that cannot reserve a slot is `workspace_unavailable`
/// and commits nothing: no consent, no grant change, no key change, no
/// audit record, no stored response.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "tries every way a consent can find no slot"
)]
fn e3b_28_consent_with_no_free_slot_is_workspace_unavailable_and_commits_nothing() {
    let mut node = Node::new(&[]);
    let a = node.member(20);
    let installation = node.install(a, 2, WorkspaceMode::Write);

    let before = node.snapshot();
    assert_eq!(
        node.consent(a, &installation, &["slot0"]).err(),
        Some(InstallationError::WorkspaceUnavailable),
        "the store holds no slot"
    );
    node.unchanged(&before, "a consent with no slot rows");

    node.see(&unmarked("slot0"));
    node.see(&unmarked("slot1"));
    let before = node.snapshot();
    for (candidates, why) in [
        (&[][..], "no candidate"),
        (&["slot7"][..], "a candidate the store does not hold"),
    ] {
        assert_eq!(
            node.consent(a, &installation, candidates).err(),
            Some(InstallationError::WorkspaceUnavailable),
            "{why}"
        );
        node.unchanged(&before, why);
    }

    // The only candidate is another owner's.
    let b = node.assigned(21, 3, "slot0");
    let before = node.snapshot();
    assert_eq!(
        node.consent(a, &installation, &["slot0"]).err(),
        Some(InstallationError::WorkspaceUnavailable),
        "slot0 is assigned to another owner"
    );
    node.unchanged(&before, "a consent whose only candidate is taken");
    assert_eq!(
        node.slot("slot0").owner(),
        Some(b),
        "still the other owner's"
    );
    assert_eq!(
        node.world
            .store
            .installation(&installation)
            .expect("read")
            .expect("row")
            .state(),
        InstallationState::PendingConsent,
        "the refused consent can be sent again"
    );

    // The owner's own slot in this generation is quarantined or awaits a
    // wipe: no second slot is taken while it is unresolved.
    for (state, reason) in [
        (
            "quarantined",
            Some(r#"{"v":1,"cause":"not_mounted","marker":null}"#),
        ),
        ("wipe_pending", None),
    ] {
        force(&node, "slot1", state, Some((a, 1)), reason);
        let before = node.snapshot();
        assert_eq!(
            node.consent(a, &installation, &["slot1", "slot7"]).err(),
            Some(InstallationError::WorkspaceUnavailable),
            "the owner's slot is {state}"
        );
        node.unchanged(&before, "a consent while the owner's slot is unresolved");
    }
    force(&node, "slot1", "free", None, None);

    // With a free candidate the same consent commits, and a resend replays
    // without reserving again.
    let grants = node
        .world
        .store
        .grant_records(&installation)
        .expect("grants");
    let mutation = node.consent_mutation(a, &installation);
    let consented = fresh(
        node.world
            .store
            .consent_installation(
                &mutation,
                &installation,
                &consent_for(&grants),
                &["slot0", "slot1"],
                combine,
                |_| stratum_store::EgressOffer::none(),
                ok,
            )
            .expect("consent"),
    );
    let slot = consented.slot.expect("slot");
    assert_eq!(
        (slot.slot(), slot.state(), slot.owner(), slot.generation()),
        ("slot1", SlotState::Reserved, Some(a), Some(1)),
        "the first free candidate"
    );
    let before = node.snapshot();
    let again = node
        .world
        .store
        .consent_installation(
            &mutation,
            &installation,
            &consent_for(&grants),
            &["slot0", "slot1"],
            combine,
            |_| stratum_store::EgressOffer::none(),
            |_| unreachable!("a resend does not execute"),
        )
        .expect("resend");
    assert!(again.is_replayed(), "the resend replays");
    node.unchanged(&before, "a replayed consent");
}

/// E3b.28: an owner has one slot per generation. A second installation
/// with a workspace reuses the slot the owner holds, reserved or assigned,
/// and takes no other; an installation without a workspace takes none.
#[test]
fn e3b_28_consent_reuses_the_owners_slot_in_the_same_generation() {
    let mut node = Node::new(&["slot0", "slot1", "slot2"]);
    let (a, first) = node.reserved(20, 2, &["slot0", "slot1", "slot2"]);
    assert_eq!(first.slot(), "slot0", "the first free slot by name");

    let second = node.install(a, 3, WorkspaceMode::Read);
    let reused = fresh(
        node.consent(a, &second, &["slot1", "slot2"])
            .expect("consent"),
    )
    .slot
    .expect("slot");
    assert_eq!(reused, first, "the reserved slot is reused, unchanged");

    let now = node.tick();
    let assigned = node
        .world
        .store
        .assign_slot("slot0", a, 1, TOTAL, USABLE, now)
        .expect("assign");
    let third = node.install(a, 4, WorkspaceMode::Write);
    let reused = fresh(
        node.consent(a, &third, &["slot1", "slot2"])
            .expect("consent"),
    )
    .slot
    .expect("slot");
    assert_eq!(reused, assigned, "the assigned slot is reused, unchanged");

    let plain = node.install(a, 5, WorkspaceMode::None);
    let consented = fresh(
        node.consent(a, &plain, &["slot1", "slot2"])
            .expect("consent"),
    );
    assert_eq!(consented.slot, None, "no workspace asked for, none given");

    for free in ["slot1", "slot2"] {
        assert_eq!(node.slot(free).state(), SlotState::Free, "{free} untouched");
    }
    assert_eq!(
        node.world
            .store
            .workspace_slots_naming(a)
            .expect("read")
            .len(),
        1,
        "one slot names the owner"
    );
    assert_eq!(
        records(&node.world.store, action::WORKSPACE_RESERVED).len(),
        1,
        "one reservation for three workspace consents"
    );
}

/// E3b.28: only the reservation's own owner and generation can be
/// assigned the slot, and a repeat records the transition once.
#[test]
fn e3b_28_assign_needs_that_owners_reservation() {
    let mut node = Node::new(&["slot0", "slot1"]);
    let (a, _) = node.reserved(20, 2, &["slot0"]);
    let b = node.member(21);

    let before = node.snapshot();
    let now = node.tick();
    for (slot, owner, generation, expected, why) in [
        ("slot9", a, 1, SlotError::UnknownSlot, "an unknown slot"),
        (
            "slot1",
            a,
            1,
            SlotError::InvalidTransition {
                from: SlotState::Free,
            },
            "a free slot",
        ),
        ("slot0", b, 1, SlotError::OwnerMismatch, "another owner"),
        (
            "slot0",
            a,
            2,
            SlotError::OwnerMismatch,
            "another generation",
        ),
    ] {
        assert_eq!(
            node.world
                .store
                .assign_slot(slot, owner, generation, TOTAL, USABLE, now),
            Err(expected),
            "{why}"
        );
        node.unchanged(&before, why);
    }

    let assigned = node
        .world
        .store
        .assign_slot("slot0", a, 1, TOTAL, USABLE, now)
        .expect("assign");
    assert_eq!(
        (
            assigned.state(),
            assigned.owner(),
            assigned.generation(),
            assigned.total_bytes(),
            assigned.usable_bytes()
        ),
        (
            SlotState::Assigned,
            Some(a),
            Some(1),
            Some(TOTAL),
            Some(USABLE)
        ),
        "assigned with the measured sizes"
    );

    let before = node.snapshot();
    let later = node.tick();
    assert_eq!(
        node.world
            .store
            .assign_slot("slot0", a, 1, TOTAL + 1, USABLE + 1, later),
        Ok(assigned),
        "a repeat returns the row as it is"
    );
    assert_eq!(
        node.world
            .store
            .assign_slot("slot0", b, 1, TOTAL, USABLE, later),
        Err(SlotError::OwnerMismatch),
        "an assigned slot is not another owner's"
    );
    node.unchanged(&before, "a repeated or mismatched assign");
    assert_eq!(
        records(&node.world.store, action::WORKSPACE_ASSIGNED).len(),
        1,
        "the transition is recorded once"
    );
}

/// E3b.28: suspension, resumption and removal leave the slot assigned to
/// the same owner and generation; nobody else can be given it.
#[test]
fn e3b_28_suspension_and_removal_keep_the_slot_assigned() {
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    let assigned = node.slot("slot0");
    let b = node.member(21);
    let other = node.install(b, 3, WorkspaceMode::Write);

    let now = node.tick();
    suspend(&mut node.world, a, "suspend-a-first", now);
    assert_eq!(node.slot("slot0"), assigned, "suspension changes nothing");
    let now = node.tick();
    resume(&mut node.world, a, "resume-a-first", now);
    assert_eq!(node.slot("slot0"), assigned, "resumption changes nothing");

    node.remove(a, "a");
    assert_eq!(node.state(a), MemberState::Removed, "removed");
    assert_eq!(node.slot("slot0"), assigned, "removal changes nothing");

    node.clock += 200;
    let now = node.tick();
    node.world
        .store
        .begin_purge(a, now, Actor::Operator)
        .expect("begin purge");
    assert_eq!(
        node.slot("slot0"),
        assigned,
        "a purge that has only begun changes nothing"
    );

    let before = node.snapshot();
    assert_eq!(
        node.consent(b, &other, &["slot0"]).err(),
        Some(InstallationError::WorkspaceUnavailable),
        "the removed owner's slot is not free"
    );
    node.unchanged(&before, "a consent for a slot a removed owner holds");
    assert!(
        node.workspace_records()
            .iter()
            .all(|record| record.action() == action::WORKSPACE_RECORDED
                || record.action() == action::WORKSPACE_RESERVED
                || record.action() == action::WORKSPACE_ASSIGNED),
        "no slot transition was recorded for suspension or removal"
    );
}

/// E3b.28: a quarantine keeps the owner and generation in the row only
/// from `assigned` and only when asked (a filesystem fault under a
/// matching marker); every other quarantine clears them and keeps what the
/// marker named in the reason. The guard is the row as the caller read it.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "walks every quarantine source and both owner records"
)]
fn e3b_28_quarantine_keeps_the_owner_only_for_a_filesystem_fault_of_an_assigned_slot() {
    let mut node = Node::new(&["slot0", "slot1", "slot2", "slot3"]);
    let a = node.assigned(20, 2, "slot0");
    let b = node.assigned(21, 3, "slot1");
    let (c, _) = node.reserved(22, 4, &["slot2"]);
    let stranger = did(60);
    let fault = Quarantine {
        cause: QuarantineCause::NotMounted,
        marker: Some(marker(a, 1)),
    };

    // Keeping the owner is refused from every state but assigned.
    let before = node.snapshot();
    for (slot, from) in [("slot3", SlotState::Free), ("slot2", SlotState::Reserved)] {
        assert_eq!(
            node.quarantine(slot, fault, OwnerRecord::Keep),
            Err(SlotError::InvalidTransition { from }),
            "keep from {from}"
        );
    }
    // The guard: the state and the owner pair the caller read.
    let now = node.tick();
    for (request, expected, why) in [
        (
            QuarantineSlot {
                slot: "slot9",
                from: SlotState::Assigned,
                owner: Some((a, 1)),
                quarantine: fault,
                owner_record: OwnerRecord::Clear,
            },
            SlotError::UnknownSlot,
            "an unknown slot",
        ),
        (
            QuarantineSlot {
                slot: "slot0",
                from: SlotState::Reserved,
                owner: Some((a, 1)),
                quarantine: fault,
                owner_record: OwnerRecord::Clear,
            },
            SlotError::InvalidTransition {
                from: SlotState::Assigned,
            },
            "a stale state",
        ),
        (
            QuarantineSlot {
                slot: "slot0",
                from: SlotState::Assigned,
                owner: Some((b, 1)),
                quarantine: fault,
                owner_record: OwnerRecord::Clear,
            },
            SlotError::OwnerMismatch,
            "another owner",
        ),
        (
            QuarantineSlot {
                slot: "slot0",
                from: SlotState::Assigned,
                owner: Some((a, 2)),
                quarantine: fault,
                owner_record: OwnerRecord::Keep,
            },
            SlotError::OwnerMismatch,
            "another generation",
        ),
        (
            QuarantineSlot {
                slot: "slot0",
                from: SlotState::Assigned,
                owner: None,
                quarantine: fault,
                owner_record: OwnerRecord::Clear,
            },
            SlotError::OwnerMismatch,
            "no owner read",
        ),
    ] {
        assert_eq!(
            node.world
                .store
                .quarantine_slot(&request, Actor::System, now),
            Err(expected),
            "{why}"
        );
    }
    node.unchanged(&before, "a refused quarantine");

    // A filesystem fault under a matching marker: the owner stays.
    let kept = node
        .quarantine("slot0", fault, OwnerRecord::Keep)
        .expect("quarantine");
    assert_eq!(
        (
            kept.state(),
            kept.owner(),
            kept.generation(),
            kept.quarantine()
        ),
        (SlotState::Quarantined, Some(a), Some(1), Some(fault)),
        "the owner is kept"
    );
    assert_eq!(
        (kept.total_bytes(), kept.usable_bytes()),
        (Some(TOTAL), Some(USABLE)),
        "the sizes stay"
    );
    assert_eq!(
        node.world.store.workspace_slot_of(a, 1).expect("read"),
        Some(kept),
        "the owner still holds it"
    );
    let before = node.snapshot();
    let now = node.tick();
    assert_eq!(
        node.world.store.reserve_slot(a, 1, &["slot3"], now),
        Err(SlotError::InvalidTransition {
            from: SlotState::Quarantined
        }),
        "no replacement while the owner's data is held"
    );
    node.unchanged(&before, "a reservation beside a kept quarantine");

    // A marker naming someone else: the owner is cleared, the marker's
    // identity is kept, and the owner can be given another slot.
    let mismatch = Quarantine {
        cause: QuarantineCause::MarkerMismatch,
        marker: Some(marker(stranger, 4)),
    };
    let cleared = node
        .quarantine("slot1", mismatch, OwnerRecord::Clear)
        .expect("quarantine");
    assert_eq!(
        (
            cleared.state(),
            cleared.owner(),
            cleared.generation(),
            cleared.quarantine()
        ),
        (SlotState::Quarantined, None, None, Some(mismatch)),
        "the owner is cleared and the marker kept"
    );
    assert_eq!(
        node.world.store.workspace_slot_of(b, 1).expect("read"),
        None,
        "the owner holds no slot now"
    );
    assert_eq!(
        node.world
            .store
            .workspace_slots_naming(stranger)
            .expect("read"),
        vec![cleared],
        "the key the marker names is found, though the store has no such member"
    );
    let now = node.tick();
    let replacement = node
        .world
        .store
        .reserve_slot(b, 1, &["slot3"], now)
        .expect("reserve")
        .expect("a free candidate");
    assert_eq!(
        (replacement.slot(), replacement.owner()),
        ("slot3", Some(b)),
        "a replacement is reserved"
    );

    // A reserved slot whose check failed: cleared, no marker.
    let not_empty = Quarantine {
        cause: QuarantineCause::NotEmpty,
        marker: None,
    };
    let cleared = node
        .quarantine("slot2", not_empty, OwnerRecord::Clear)
        .expect("quarantine");
    assert_eq!(
        (cleared.owner(), cleared.quarantine()),
        (None, Some(not_empty)),
        "a reserved slot is quarantined without an owner"
    );
    assert_eq!(
        node.world.store.workspace_slot_of(c, 1).expect("read"),
        None,
        "its owner holds nothing"
    );

    let audited: Vec<(String, String, String)> =
        records(&node.world.store, action::WORKSPACE_QUARANTINED)
            .iter()
            .map(|record| {
                (
                    record.detail()["target"].clone(),
                    record.detail()["cause"].clone(),
                    record.detail()["owner_kept"].clone(),
                )
            })
            .collect();
    assert_eq!(
        audited,
        [
            ("slot0", "not_mounted", "true"),
            ("slot1", "marker_mismatch", "false"),
            ("slot2", "not_empty", "false"),
        ]
        .map(|(slot, cause, kept)| (slot.to_owned(), cause.to_owned(), kept.to_owned())),
        "one record per quarantine"
    );
}

/// E3b.28: a slot the runner reports is recorded once: `free` with its
/// sizes, or `quarantined` when it already holds a marker of any kind.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "each kind of first report, then the repeats"
)]
fn e3b_28_a_slot_first_seen_is_recorded_once_free_or_quarantined_with_its_marker() {
    let mut node = Node::new(&[]);
    let stranger = did(60);

    let free = node.see(&unmarked("slot0"));
    assert_eq!(
        (
            free.state(),
            free.owner(),
            free.total_bytes(),
            free.usable_bytes(),
            free.quarantine()
        ),
        (SlotState::Free, None, Some(TOTAL), Some(USABLE), None),
        "an unmarked slot is free"
    );

    let named = node.see(&SlotSeen {
        slot: "slot1",
        marker: Some(marker(stranger, 3)),
        any_marker: true,
        total_bytes: TOTAL,
        usable_bytes: Some(USABLE),
    });
    assert_eq!(
        (named.state(), named.owner(), named.quarantine()),
        (
            SlotState::Quarantined,
            None,
            Some(Quarantine {
                cause: QuarantineCause::MarkerUnrecorded,
                marker: Some(marker(stranger, 3)),
            })
        ),
        "a marked slot is quarantined with the marker's identity, not its owner"
    );

    // A marker that names no one (unreadable, wipe-only, another node's).
    let unnamed = node.see(&SlotSeen {
        slot: "slot2",
        marker: None,
        any_marker: true,
        total_bytes: 0,
        usable_bytes: None,
    });
    assert_eq!(
        (
            unnamed.state(),
            unnamed.quarantine(),
            unnamed.usable_bytes()
        ),
        (
            SlotState::Quarantined,
            Some(Quarantine {
                cause: QuarantineCause::MarkerUnrecorded,
                marker: None,
            }),
            None
        ),
        "any marker quarantines"
    );

    let before = node.snapshot();
    let now = node.tick();
    assert_eq!(
        node.world.store.record_slot_seen(
            &SlotSeen {
                slot: "slot0",
                marker: Some(marker(stranger, 3)),
                any_marker: true,
                total_bytes: 1,
                usable_bytes: None,
            },
            now
        ),
        Ok(None),
        "a slot the store holds is not recorded again"
    );
    for name in ["", "slot", "slot1234", "../slot1", "slot1/x", "work"] {
        assert_eq!(
            node.world.store.record_slot_seen(&unmarked(name), now),
            Err(SlotError::InvalidSlot),
            "{name:?} is not a slot name"
        );
    }
    node.unchanged(&before, "a repeated or malformed report");

    assert_eq!(
        node.world
            .store
            .workspace_slots()
            .expect("list")
            .iter()
            .map(WorkspaceSlot::slot)
            .collect::<Vec<_>>(),
        ["slot0", "slot1", "slot2"],
        "listed by name"
    );
    assert_eq!(
        node.workspace_records()
            .iter()
            .map(AuditRecord::action)
            .collect::<Vec<_>>(),
        [
            action::WORKSPACE_RECORDED,
            action::WORKSPACE_RECORDED,
            action::WORKSPACE_QUARANTINED,
            action::WORKSPACE_RECORDED,
            action::WORKSPACE_QUARANTINED,
        ],
        "recorded, then quarantined when marked"
    );
}

/// E3b.28: the reconcile reserves only for an owner who has an active
/// installation with a workspace in that generation and holds no slot.
#[test]
fn e3b_28_the_reconcile_reserves_only_for_an_owner_with_an_active_workspace_installation() {
    let mut node = Node::new(&["slot0", "slot1"]);
    let a = node.assigned(20, 2, "slot0");
    let plain = node.member(21);
    let plain_installation = node.install(plain, 3, WorkspaceMode::None);
    node.consent(plain, &plain_installation, &[])
        .expect("consent without a workspace");
    let waiting = node.member(22);
    node.install(waiting, 4, WorkspaceMode::Write);

    let before = node.snapshot();
    let now = node.tick();
    for (owner, generation, expected, why) in [
        (did(60), 1, SlotError::OwnerMismatch, "not a member"),
        (
            plain,
            1,
            SlotError::OwnerMismatch,
            "no workspace installation",
        ),
        (
            waiting,
            1,
            SlotError::OwnerMismatch,
            "no consented installation",
        ),
        (a, 2, SlotError::OwnerMismatch, "another generation"),
        (
            a,
            1,
            SlotError::InvalidTransition {
                from: SlotState::Assigned,
            },
            "already holds a slot",
        ),
    ] {
        assert_eq!(
            node.world
                .store
                .reserve_slot(owner, generation, &["slot1"], now),
            Err(expected),
            "{why}"
        );
    }
    node.unchanged(&before, "a refused reservation");

    // The slot is lost (its marker is gone): the owner has an installation
    // and no slot, so the reconcile reserves the next one.
    node.quarantine(
        "slot0",
        Quarantine {
            cause: QuarantineCause::MarkerMissing,
            marker: None,
        },
        OwnerRecord::Clear,
    )
    .expect("quarantine");
    let before = node.snapshot();
    let now = node.tick();
    for candidates in [&[][..], &["slot0"][..], &["slot8"][..]] {
        assert_eq!(
            node.world.store.reserve_slot(a, 1, candidates, now),
            Ok(None),
            "no free candidate among {candidates:?}"
        );
    }
    node.unchanged(&before, "a reservation with no free candidate");

    // A suspended owner keeps the claim to a slot.
    let now = node.tick();
    suspend(&mut node.world, a, "suspend-a", now);
    let now = node.tick();
    let reserved = node
        .world
        .store
        .reserve_slot(a, 1, &["slot0", "slot1"], now)
        .expect("reserve")
        .expect("slot1 is free");
    assert_eq!(
        (
            reserved.slot(),
            reserved.state(),
            reserved.owner(),
            reserved.generation()
        ),
        ("slot1", SlotState::Reserved, Some(a), Some(1)),
        "reserved for the owner and generation"
    );
    let record = records(&node.world.store, action::WORKSPACE_RESERVED)
        .pop()
        .expect("record");
    assert_eq!(record.actor(), Actor::System, "the reconcile is the system");
    assert_eq!(record.detail()["target"], "slot1", "target");
    assert_eq!(record.detail()["generation"], "1", "generation");
}

/// E3b.28: the administrator reinstates a quarantined slot only for the
/// identity the row kept or its quarantine recorded, only for a member who
/// holds that generation and no other slot, and never once a wipe began.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "walks every reinstate guard, then both identities"
)]
fn e3b_28_reinstate_needs_the_matching_marker_and_a_membership_in_that_generation() {
    let mut node = Node::new(&["slot0", "slot1", "slot2", "slot3"]);
    let a = node.assigned(20, 2, "slot0");
    let b = node.assigned(21, 3, "slot1");
    let c = node.assigned(22, 4, "slot2");
    let stranger = did(60);
    node.quarantine(
        "slot0",
        Quarantine {
            cause: QuarantineCause::NotMounted,
            marker: Some(marker(a, 1)),
        },
        OwnerRecord::Keep,
    )
    .expect("quarantine");

    let before = node.snapshot();
    let mutation = node.admin("reinstate-0");
    let by_member = {
        let now = node.tick();
        node.world.mutation(a, "reinstate-self", "x", now)
    };
    let reinstate = |node: &mut Node, mutation: &Mutation, slot: &str, seen: MarkerIdentity| {
        node.world
            .store
            .reinstate_slot(mutation, slot, seen, TOTAL + 4096, ok)
    };
    assert_eq!(
        reinstate(&mut node, &by_member, "slot0", marker(a, 1)).err(),
        Some(SlotError::NotAdministrator),
        "only the administrator"
    );
    for (slot, seen, expected, why) in [
        ("slot9", marker(a, 1), SlotError::UnknownSlot, "unknown"),
        (
            "slot1",
            marker(b, 1),
            SlotError::InvalidTransition {
                from: SlotState::Assigned,
            },
            "not quarantined",
        ),
        (
            "slot3",
            marker(a, 1),
            SlotError::InvalidTransition {
                from: SlotState::Free,
            },
            "a free slot",
        ),
        (
            "slot0",
            marker(b, 1),
            SlotError::OwnerMismatch,
            "another owner's marker",
        ),
        (
            "slot0",
            marker(a, 2),
            SlotError::OwnerMismatch,
            "another generation's marker",
        ),
    ] {
        assert_eq!(
            reinstate(&mut node, &mutation, slot, seen).err(),
            Some(expected),
            "{why}"
        );
    }
    node.unchanged(&before, "a refused reinstate");

    // The kept owner's slot comes back, with the size seen now.
    let back = fresh(reinstate(&mut node, &mutation, "slot0", marker(a, 1)).expect("reinstate"));
    assert_eq!(
        (
            back.state(),
            back.owner(),
            back.generation(),
            back.total_bytes(),
            back.usable_bytes(),
            back.quarantine()
        ),
        (
            SlotState::Assigned,
            Some(a),
            Some(1),
            Some(TOTAL + 4096),
            Some(USABLE),
            None
        ),
        "assigned again to the same owner and generation"
    );
    let before = node.snapshot();
    let resend = node.admin("reinstate-0");
    let replayed = node
        .world
        .store
        .reinstate_slot(&resend, "slot0", marker(a, 1), TOTAL, |_| {
            unreachable!("a resend does not execute")
        })
        .expect("resend");
    assert!(replayed.is_replayed(), "the resend replays");
    let record = records(&node.world.store, action::WORKSPACE_REINSTATED)
        .pop()
        .expect("record");
    assert_eq!(record.actor(), Actor::Principal(admin()), "actor");
    assert_eq!(record.detail()["operation_id"], "reinstate-0", "operation");
    assert_eq!(record.detail()["generation"], "1", "generation");
    assert_eq!(record.detail()["cause"], "not_mounted", "what it was");
    let elsewhere = node.admin("reinstate-0");
    assert_eq!(
        reinstate(&mut node, &elsewhere, "slot1", marker(b, 1)).err(),
        Some(SlotError::OperationConflict(
            stratum_store::OperationConflictError
        )),
        "an operation ID is bound to its slot"
    );
    // The replay recorded the resend's event; nothing else changed.
    assert_eq!(
        node.snapshot().len(),
        before.len() + 1,
        "one replay row and nothing more"
    );

    // An owner cleared at quarantine: the recorded marker is the identity.
    for (slot, owner) in [("slot1", b), ("slot2", c)] {
        node.quarantine(
            slot,
            Quarantine {
                cause: QuarantineCause::MarkerUnreadable,
                marker: Some(marker(owner, 1)),
            },
            OwnerRecord::Clear,
        )
        .expect("quarantine");
    }
    // The store gives B no other slot while slot1's quarantine names B's
    // generation. A restored store can still hold one (reserved before the
    // quarantine was recorded), so the row is written directly. C was
    // removed.
    let before = node.snapshot();
    let now = node.tick();
    assert_eq!(
        node.world.store.reserve_slot(b, 1, &["slot3"], now),
        Err(SlotError::InvalidTransition {
            from: SlotState::Quarantined
        }),
        "no replacement beside a quarantine that names the pair"
    );
    node.unchanged(&before, "a reservation beside a naming quarantine");
    force(&node, "slot3", "reserved", Some((b, 1)), None);
    node.remove(c, "c");
    // A slot whose quarantine names no member of this store.
    node.see(&SlotSeen {
        slot: "slot4",
        marker: Some(marker(stranger, 1)),
        any_marker: true,
        total_bytes: TOTAL,
        usable_bytes: Some(USABLE),
    });
    let before = node.snapshot();
    let mutation = node.admin("reinstate-1");
    for (slot, seen, why) in [
        ("slot1", marker(a, 1), "not the recorded marker"),
        ("slot1", marker(b, 1), "the owner holds another slot"),
        ("slot2", marker(c, 1), "the owner was removed"),
        ("slot4", marker(stranger, 1), "the store has no such member"),
    ] {
        assert_eq!(
            reinstate(&mut node, &mutation, slot, seen).err(),
            Some(SlotError::OwnerMismatch),
            "{why}"
        );
    }
    node.unchanged(&before, "a refused reinstate by marker");

    // Once B's other slot is quarantined away, the recorded marker
    // reinstates slot1.
    node.quarantine(
        "slot3",
        Quarantine {
            cause: QuarantineCause::NotEmpty,
            marker: None,
        },
        OwnerRecord::Clear,
    )
    .expect("quarantine");
    let back = fresh(reinstate(&mut node, &mutation, "slot1", marker(b, 1)).expect("reinstate"));
    assert_eq!(
        (back.state(), back.owner(), back.generation()),
        (SlotState::Assigned, Some(b), Some(1)),
        "assigned to the owner the marker names"
    );

    // A wipe that has begun cannot be undone by a reinstate.
    node.quarantine(
        "slot0",
        Quarantine {
            cause: QuarantineCause::SizeChanged,
            marker: Some(marker(a, 1)),
        },
        OwnerRecord::Keep,
    )
    .expect("quarantine");
    let begin = node.admin("wipe-0");
    node.world
        .store
        .begin_wipe(&begin, "slot0", WipeFrom::Quarantined)
        .expect("begin wipe");
    let before = node.snapshot();
    let mutation = node.admin("reinstate-2");
    assert_eq!(
        reinstate(&mut node, &mutation, "slot0", marker(a, 1)).err(),
        Some(SlotError::InvalidTransition {
            from: SlotState::Quarantined
        }),
        "a half-wiped slot is never given back"
    );
    node.unchanged(&before, "a reinstate after a wipe began");
}

/// A request that names no member (the quarantined-slot wipe route) is held
/// to no generation: a finished wipe sent again with a fresh signature for a
/// slot that was quarantined again is still answered from the store, as the
/// operation ID's idempotence has always promised.
#[test]
fn e3b_29_a_finished_quarantine_wipe_resent_after_a_new_quarantine_is_answered_from_the_store() {
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    node.quarantine(
        "slot0",
        Quarantine {
            cause: QuarantineCause::SizeChanged,
            marker: Some(marker(a, 1)),
        },
        OwnerRecord::Keep,
    )
    .expect("quarantine");
    node.wipe("slot0", WipeFrom::Quarantined, "wipe-q");
    assert_eq!(node.slot("slot0").state(), SlotState::Free, "wiped");
    node.quarantine(
        "slot0",
        Quarantine {
            cause: QuarantineCause::SizeChanged,
            marker: Some(marker(a, 1)),
        },
        OwnerRecord::Clear,
    )
    .expect("quarantined again");
    assert_eq!(node.slot("slot0").state(), SlotState::Quarantined);
    let resend = node.admin("wipe-q");
    assert!(
        matches!(
            node.world
                .store
                .begin_wipe(&resend, "slot0", WipeFrom::Quarantined),
            Ok(WipeStart::Replayed(_))
        ),
        "the finished operation is answered, as before"
    );
}

/// E3b.28: a pending job whose owner has no slot to mount is failed once,
/// visibly, with its own outcome, and takes no lease.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the failure, its guards and the outcome's rules"
)]
fn e3b_28_a_pending_job_without_a_slot_is_failed_workspace_unavailable() {
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    let installation = hex_id(2);
    for (job, period) in [(10, 1), (11, 2)] {
        let now = node.tick();
        node.world
            .store
            .create_job(
                &NewJob {
                    id: hex_id(job),
                    installation: installation.clone(),
                    period,
                },
                1,
                Actor::System,
                now,
            )
            .expect("job");
    }
    let now = node.tick();
    node.world
        .store
        .claim_lease(&hex_id(11), &claim(hex_id(51), now))
        .expect("claim");

    let before = node.snapshot();
    let now = node.tick();
    assert_eq!(
        node.world
            .store
            .fail_job_workspace_unavailable(&hex_id(99), now),
        Err(JobError::UnknownJob),
        "an unknown job"
    );
    assert_eq!(
        node.world
            .store
            .fail_job_workspace_unavailable(&hex_id(11), now),
        Err(JobError::JobNotPending {
            state: JobState::Running
        }),
        "a job holding a lease"
    );
    node.unchanged(&before, "a refused failure");

    let failed = node
        .world
        .store
        .fail_job_workspace_unavailable(&hex_id(10), now)
        .expect("fail");
    assert_eq!(
        (
            failed.state(),
            failed.outcome(),
            failed.attempts(),
            failed.next_eligible_at()
        ),
        (
            JobState::Failed,
            Some(ResultKind::WorkspaceUnavailable),
            0,
            None
        ),
        "failed without an attempt"
    );
    assert!(
        node.world
            .store
            .leases_of_job(&hex_id(10))
            .expect("leases")
            .is_empty(),
        "no lease was taken"
    );
    let record = records(&node.world.store, action::JOB_FAILED)
        .pop()
        .expect("record");
    assert_eq!(record.actor(), Actor::System, "actor");
    assert_eq!(record.detail()["target"], hex_id(10), "target");
    assert_eq!(record.detail()["owner"], a.to_string(), "owner");
    assert_eq!(record.detail()["generation"], "1", "generation");
    assert_eq!(record.detail()["reason"], "workspace_unavailable", "reason");

    let before = node.snapshot();
    let later = node.tick();
    assert_eq!(
        node.world
            .store
            .fail_job_workspace_unavailable(&hex_id(10), later),
        Err(JobError::JobNotPending {
            state: JobState::Failed
        }),
        "failed once"
    );
    node.unchanged(&before, "a second failure");

    // The outcome is the controller's own: a job cannot report it.
    assert!(
        ResultKind::ALL.contains(&ResultKind::WorkspaceUnavailable)
            && !ResultKind::REPORTED.contains(&ResultKind::WorkspaceUnavailable)
            && !ResultKind::WorkspaceUnavailable.is_reported(),
        "recorded by the controller only"
    );
    assert_eq!(
        ResultKind::WorkspaceUnavailable.job_state(),
        JobState::Failed,
        "a failure"
    );
    let now = node.tick();
    node.world
        .store
        .start_lease(&hex_id(51), "stratum-job", now)
        .expect("start");
    let before = node.snapshot();
    assert_eq!(
        node.world.store.record_result(
            &hex_id(51),
            &JobResult {
                outcome: ResultKind::WorkspaceUnavailable,
                resource: None,
                sha256: None,
                length: None,
            },
            [7; 32],
            now,
            &[],
            |_| b"{}".to_vec(),
        ),
        Err(JobError::InvalidResult),
        "a job reporting the controller's outcome is refused"
    );
    node.unchanged(&before, "a reported workspace_unavailable");
}

/// E3b.28: a create the runner refused for its workspace expires the
/// claimed lease without counting the attempt and fails the job at once,
/// in one transaction; it is never requeued against the same slot.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the expiry, both records and its guards"
)]
fn e3b_28_a_lease_refused_for_its_workspace_expires_uncounted_and_fails_the_job() {
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    let installation = hex_id(2);
    for (job, period) in [(10, 1), (11, 2)] {
        let now = node.tick();
        node.world
            .store
            .create_job(
                &NewJob {
                    id: hex_id(job),
                    installation: installation.clone(),
                    period,
                },
                1,
                Actor::System,
                now,
            )
            .expect("job");
    }
    let now = node.tick();
    node.world
        .store
        .claim_lease(&hex_id(10), &claim(hex_id(50), now))
        .expect("claim");

    let now = node.tick();
    let failed = node
        .world
        .store
        .expire_lease(&hex_id(50), ExpiryCause::WorkspaceRefused, now)
        .expect("expire");
    assert_eq!(
        (
            failed.state(),
            failed.outcome(),
            failed.attempts(),
            failed.next_eligible_at()
        ),
        (
            JobState::Failed,
            Some(ResultKind::WorkspaceUnavailable),
            0,
            None
        ),
        "failed with attempts left, none counted"
    );
    assert_eq!(
        node.world
            .store
            .lease(&hex_id(50))
            .expect("read")
            .expect("lease")
            .state(),
        LeaseState::Expired,
        "the lease expired"
    );
    let expired = records(&node.world.store, action::LEASE_EXPIRED)
        .pop()
        .expect("lease record");
    assert_eq!(expired.detail()["cause"], "workspace_refused", "cause");
    assert_eq!(expired.detail()["counted"], "false", "not counted");
    assert_eq!(expired.detail()["generation"], "1", "generation");
    let job_failed = records(&node.world.store, action::JOB_FAILED)
        .pop()
        .expect("job record");
    assert_eq!(job_failed.detail()["target"], hex_id(10), "target");
    assert_eq!(job_failed.detail()["owner"], a.to_string(), "owner");
    assert_eq!(
        job_failed.detail()["reason"],
        "workspace_unavailable",
        "reason"
    );
    assert_eq!(job_failed.detail()["attempts"], "0", "attempts");

    // Not current any more, and never from a started lease.
    let now = node.tick();
    node.world
        .store
        .claim_lease(&hex_id(11), &claim(hex_id(51), now))
        .expect("claim");
    let now = node.tick();
    node.world
        .store
        .start_lease(&hex_id(51), "stratum-job", now)
        .expect("start");
    let before = node.snapshot();
    let now = node.tick();
    for (lease, state) in [(50, LeaseState::Expired), (51, LeaseState::Started)] {
        assert_eq!(
            node.world
                .store
                .expire_lease(&hex_id(lease), ExpiryCause::WorkspaceRefused, now),
            Err(JobError::LeaseNotCurrent { state }),
            "a {state} lease"
        );
    }
    assert_eq!(
        node.world
            .store
            .claim_lease(&hex_id(10), &claim(hex_id(52), now)),
        Err(JobError::JobNotPending {
            state: JobState::Failed
        }),
        "the failed job is not claimed again"
    );
    node.unchanged(&before, "a refused expiry or claim");
}

/// E3b.29: purge moves the purged generation's slot to `wipe_pending`,
/// reserved or assigned, in the purge's own transaction, on the first
/// call and on a repeat; nobody else's slot moves.
#[test]
fn e3b_29_purge_moves_the_slot_to_wipe_pending() {
    let mut node = Node::new(&["slot0", "slot1", "slot2"]);
    let a = node.assigned(20, 2, "slot0");
    let (b, _) = node.reserved(21, 3, &["slot1"]);
    let c = node.assigned(22, 4, "slot2");
    let untouched = node.slot("slot2");
    node.remove(a, "a");
    node.remove(b, "b");

    // A purge for another generation is refused and moves nothing.
    node.clock += 200;
    let now = node.tick();
    node.world
        .store
        .begin_purge(a, now, Actor::Operator)
        .expect("begin purge");
    let before = node.snapshot();
    let now = node.tick();
    assert_eq!(
        node.world.store.finish_purge(a, 2, now, Actor::Operator),
        Err(PurgeError::GenerationMismatch),
        "another generation"
    );
    node.unchanged(&before, "a purge for another generation");

    node.world
        .store
        .finish_purge(a, 1, now, Actor::Operator)
        .expect("finish purge");
    let pending = node.slot("slot0");
    assert_eq!(
        (
            pending.state(),
            pending.owner(),
            pending.generation(),
            pending.wipe_begun_at()
        ),
        (SlotState::WipePending, Some(a), Some(1), None),
        "the assigned slot awaits its wipe, still naming its owner"
    );
    assert_eq!(
        node.slot("slot1").state(),
        SlotState::Reserved,
        "another removed owner's slot waits for that owner's purge"
    );
    assert_eq!(
        node.slot("slot2"),
        untouched,
        "a member's slot is untouched"
    );

    node.purge(b);
    let pending = node.slot("slot1");
    assert_eq!(
        (pending.state(), pending.owner(), pending.generation()),
        (SlotState::WipePending, Some(b), Some(1)),
        "a reserved slot awaits a wipe too: a marker may have been written"
    );
    assert_eq!(node.slot("slot2"), untouched, "still untouched");
    assert_eq!(node.state(c), MemberState::Active, "and its owner active");

    let audited = records(&node.world.store, action::WORKSPACE_WIPE_PENDING);
    assert_eq!(audited.len(), 2, "one record per slot moved");
    for (record, (slot, owner, from)) in audited
        .iter()
        .zip([("slot0", a, "assigned"), ("slot1", b, "reserved")])
    {
        assert_eq!(record.actor(), Actor::Operator, "the purge's actor");
        assert_eq!(record.detail()["target"], slot, "target");
        assert_eq!(record.detail()["owner"], owner.to_string(), "owner");
        assert_eq!(record.detail()["generation"], "1", "generation");
        assert_eq!(record.detail()["from"], from, "from");
        assert_eq!(record.detail()["outcome"], "wipe_pending", "outcome");
    }

    // A repeat of a finished purge still moves a slot found assigned (a
    // store whose purge finished before slots were recorded), and writes
    // no second `purge.done`.
    force(&node, "slot0", "assigned", Some((a, 1)), None);
    let done_before = records(&node.world.store, action::PURGE_DONE).len();
    let now = node.tick();
    node.world
        .store
        .finish_purge(a, 1, now, Actor::Operator)
        .expect("repeat");
    assert_eq!(
        node.slot("slot0").state(),
        SlotState::WipePending,
        "moved on the repeat"
    );
    assert_eq!(
        records(&node.world.store, action::PURGE_DONE).len(),
        done_before,
        "the purge is recorded done once"
    );
    assert_eq!(
        records(&node.world.store, action::WORKSPACE_WIPE_PENDING).len(),
        3,
        "the repeat's move is recorded"
    );
    let before = node.snapshot();
    let now = node.tick();
    node.world
        .store
        .finish_purge(a, 1, now, Actor::Operator)
        .expect("repeat again");
    node.unchanged(&before, "a repeat with nothing left to move");
}

/// E3b.29: a wipe is recorded only for a slot that is `wipe_pending` for
/// the owner named, or `quarantined` with the option; never for a free,
/// reserved or assigned slot, and never by anyone but the administrator.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "tries both wipe sources against every state"
)]
fn e3b_29_wipe_is_refused_unless_wipe_pending_or_quarantined_with_the_option() {
    let mut node = Node::new(&["slot0", "slot1", "slot2", "slot3", "slot4"]);
    let a = node.assigned(20, 2, "slot0");
    let b = node.assigned(21, 3, "slot1");
    let (c, _) = node.reserved(22, 4, &["slot2"]);
    let d = node.assigned(23, 5, "slot3");
    node.remove(a, "a");
    node.purge(a);
    node.quarantine(
        "slot3",
        Quarantine {
            cause: QuarantineCause::NotMounted,
            marker: Some(marker(d, 1)),
        },
        OwnerRecord::Keep,
    )
    .expect("quarantine");
    // slot0 wipe_pending (a), slot1 assigned (b), slot2 reserved (c),
    // slot3 quarantined (d kept), slot4 free.

    let before = node.snapshot();
    let mutation = node.admin("wipe-refused");
    let refusals = [
        ("slot9", WipeFrom::Quarantined, SlotError::UnknownSlot),
        (
            "slot4",
            WipeFrom::Quarantined,
            SlotError::InvalidTransition {
                from: SlotState::Free,
            },
        ),
        (
            "slot2",
            WipeFrom::WipePending { owner: c },
            SlotError::InvalidTransition {
                from: SlotState::Reserved,
            },
        ),
        (
            "slot2",
            WipeFrom::Quarantined,
            SlotError::InvalidTransition {
                from: SlotState::Reserved,
            },
        ),
        (
            "slot1",
            WipeFrom::WipePending { owner: b },
            SlotError::InvalidTransition {
                from: SlotState::Assigned,
            },
        ),
        (
            "slot1",
            WipeFrom::Quarantined,
            SlotError::InvalidTransition {
                from: SlotState::Assigned,
            },
        ),
        // Awaiting a wipe, but the option is for quarantined slots only.
        (
            "slot0",
            WipeFrom::Quarantined,
            SlotError::InvalidTransition {
                from: SlotState::WipePending,
            },
        ),
        // Awaiting a wipe of another owner's data.
        (
            "slot0",
            WipeFrom::WipePending { owner: b },
            SlotError::OwnerMismatch,
        ),
        // Quarantined: its kept owner's wipe needs the option.
        (
            "slot3",
            WipeFrom::WipePending { owner: d },
            SlotError::InvalidTransition {
                from: SlotState::Quarantined,
            },
        ),
    ];
    for (slot, from, expected) in refusals {
        assert_eq!(
            node.world.store.begin_wipe(&mutation, slot, from),
            Err(expected.clone()),
            "begin {slot} from {from:?}"
        );
    }
    let by_member = {
        let now = node.tick();
        node.world.mutation(b, "wipe-by-member", "x", now)
    };
    assert_eq!(
        node.world
            .store
            .begin_wipe(&by_member, "slot0", WipeFrom::WipePending { owner: a }),
        Err(SlotError::NotAdministrator),
        "only the administrator begins a wipe"
    );
    // Nothing is finished that was not begun, whatever the state.
    for (slot, from) in [
        ("slot0", SlotState::WipePending),
        ("slot1", SlotState::Assigned),
        ("slot2", SlotState::Reserved),
        ("slot3", SlotState::Quarantined),
        ("slot4", SlotState::Free),
    ] {
        assert_eq!(
            node.world.store.finish_wipe(&mutation, slot, 1, ok).err(),
            Some(SlotError::InvalidTransition { from }),
            "finish {slot} with no wipe begun"
        );
    }
    assert_eq!(
        node.world
            .store
            .finish_wipe(&mutation, "slot9", 1, ok)
            .err(),
        Some(SlotError::UnknownSlot),
        "finish an unknown slot"
    );
    node.unchanged(&before, "a refused wipe");

    // The two accepted sources.
    let begun = node
        .world
        .store
        .begin_wipe(&mutation, "slot0", WipeFrom::WipePending { owner: a })
        .expect("wipe pending");
    let WipeStart::Started(row) = begun else {
        panic!("the wipe starts");
    };
    assert_eq!(
        (row.state(), row.owner(), row.wipe_begun_at()),
        (SlotState::WipePending, Some(a), Some(mutation.now())),
        "begun, still naming its owner"
    );
    let option = node.admin("wipe-quarantined");
    let begun = node
        .world
        .store
        .begin_wipe(&option, "slot3", WipeFrom::Quarantined)
        .expect("quarantined with the option");
    let WipeStart::Started(row) = begun else {
        panic!("the wipe starts");
    };
    assert_eq!(
        (row.state(), row.owner(), row.wipe_begun_at()),
        (SlotState::Quarantined, Some(d), Some(option.now())),
        "begun, still quarantined"
    );
    assert_eq!(
        by_member.actor(),
        b,
        "the member's request stays refused at the finish"
    );
    let before = node.snapshot();
    assert_eq!(
        node.world
            .store
            .finish_wipe(&by_member, "slot0", 1, ok)
            .err(),
        Some(SlotError::NotAdministrator),
        "only the administrator finishes a wipe"
    );
    node.unchanged(&before, "a member's finish");
}

/// E3b.29: a finished wipe frees the slot and clears everything it held;
/// a wipe that is retried is recorded begun once; a resend of the finished
/// operation gets the stored answer and wipes nothing.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one wipe from intent to replay, then a quarantined one"
)]
fn e3b_29_a_finished_wipe_frees_the_slot_and_answers_a_replay() {
    let mut node = Node::new(&["slot0", "slot1"]);
    let a = node.assigned(20, 2, "slot0");
    node.remove(a, "a");
    node.purge(a);

    // Intent, then a retry of the same operation before it finished (the
    // runner was unreachable, or answered in use): one record, one start.
    let first = node.admin("wipe-a");
    let WipeStart::Started(begun) = node
        .world
        .store
        .begin_wipe(&first, "slot0", WipeFrom::WipePending { owner: a })
        .expect("begin wipe")
    else {
        panic!("the wipe starts");
    };
    let before = node.snapshot();
    let retry = node.admin("wipe-a");
    assert_eq!(
        node.world
            .store
            .begin_wipe(&retry, "slot0", WipeFrom::WipePending { owner: a }),
        Ok(WipeStart::Started(begun.clone())),
        "the retry finds the wipe begun"
    );
    let other_operation = node.admin("wipe-a-again");
    assert_eq!(
        node.world.store.begin_wipe(
            &other_operation,
            "slot0",
            WipeFrom::WipePending { owner: a }
        ),
        Ok(WipeStart::Started(begun)),
        "so does another operation"
    );
    node.unchanged(&before, "beginning a wipe that has begun");
    let begun_records = records(&node.world.store, action::WORKSPACE_WIPE_BEGUN);
    assert_eq!(begun_records.len(), 1, "begun once");
    assert_eq!(
        begun_records[0].actor(),
        Actor::Principal(admin()),
        "by the administrator"
    );
    assert_eq!(
        begun_records[0].detail()["operation_id"],
        "wipe-a",
        "operation"
    );
    assert_eq!(begun_records[0].detail()["target"], "slot0", "target");
    assert_eq!(begun_records[0].detail()["owner"], a.to_string(), "owner");
    assert_eq!(begun_records[0].detail()["generation"], "1", "generation");

    // A half-wiped slot is never reserved or assigned.
    let b = node.member(21);
    let waiting = node.install(b, 3, WorkspaceMode::Write);
    let before = node.snapshot();
    assert_eq!(
        node.consent(b, &waiting, &["slot0"]).err(),
        Some(InstallationError::WorkspaceUnavailable),
        "not reserved while the wipe runs"
    );
    let now = node.tick();
    assert_eq!(
        node.world
            .store
            .assign_slot("slot0", a, 1, TOTAL, USABLE, now),
        Err(SlotError::InvalidTransition {
            from: SlotState::WipePending
        }),
        "not assigned while the wipe runs"
    );
    node.unchanged(&before, "using a half-wiped slot");

    // The finish.
    let finish = node.admin("wipe-a");
    let outcome = node
        .world
        .store
        .finish_wipe(&finish, "slot0", 1234, |slot| {
            StoredResponse::new(
                200,
                format!("{{\"slot\":\"{}\",\"entries_removed\":1234}}", slot.slot()).into_bytes(),
            )
        })
        .expect("finish");
    let stored = outcome.response().clone();
    let freed = fresh(outcome);
    assert_eq!(
        (
            freed.state(),
            freed.owner(),
            freed.generation(),
            freed.total_bytes(),
            freed.usable_bytes(),
            freed.wipe_begun_at(),
            freed.quarantine()
        ),
        (SlotState::Free, None, None, None, None, None, None),
        "free, holding nothing of its last owner"
    );
    assert_eq!(
        node.world.store.workspace_slots_naming(a).expect("read"),
        Vec::new(),
        "nothing names the owner"
    );
    let done = records(&node.world.store, action::WORKSPACE_WIPE_DONE)
        .pop()
        .expect("record");
    assert_eq!(done.actor(), Actor::Principal(admin()), "actor");
    assert_eq!(done.detail()["operation_id"], "wipe-a", "operation");
    assert_eq!(done.detail()["owner"], a.to_string(), "whose data it was");
    assert_eq!(done.detail()["generation"], "1", "generation");
    assert_eq!(done.detail()["entries_removed"], "1234", "the count");
    assert_eq!(done.detail()["outcome"], "free", "outcome");

    // Resends of the finished operation: the stored answer, and nothing
    // to wipe, though the slot is free (or another owner's) now.
    let (_, taken) = {
        let consented = fresh(node.consent(b, &waiting, &["slot0"]).expect("consent"));
        (b, consented.slot.expect("slot"))
    };
    assert_eq!(taken.slot(), "slot0", "the freed slot is reserved again");
    let resend = node.admin("wipe-a");
    assert_eq!(
        node.world
            .store
            .begin_wipe(&resend, "slot0", WipeFrom::WipePending { owner: a }),
        Ok(WipeStart::Replayed(stored.clone())),
        "a resend of the finished wipe begins nothing"
    );
    let resend = node.admin("wipe-a");
    let replayed = node
        .world
        .store
        .finish_wipe(&resend, "slot0", 9, |_| {
            unreachable!("a resend does not execute")
        })
        .expect("resend");
    assert!(replayed.is_replayed(), "replayed");
    assert_eq!(replayed.response(), &stored, "byte for byte");
    assert_eq!(
        node.slot("slot0"),
        taken,
        "the new owner's reservation is untouched by the resends"
    );
    let elsewhere = node.admin("wipe-a");
    assert_eq!(
        node.world
            .store
            .begin_wipe(&elsewhere, "slot1", WipeFrom::Quarantined),
        Err(SlotError::OperationConflict(
            stratum_store::OperationConflictError
        )),
        "the operation ID is bound to its slot"
    );
    assert_eq!(
        records(&node.world.store, action::WORKSPACE_WIPE_DONE).len(),
        1,
        "done once"
    );

    // A quarantined slot that names no owner: wiped with the option, and
    // a quarantine during the wipe (the runner refused the marker) keeps
    // the wipe begun.
    let stranger = did(60);
    let now = node.tick();
    node.world
        .store
        .assign_slot("slot0", b, 1, TOTAL, USABLE, now)
        .expect("assign");
    node.quarantine(
        "slot0",
        Quarantine {
            cause: QuarantineCause::MarkerMissing,
            marker: None,
        },
        OwnerRecord::Clear,
    )
    .expect("quarantine");
    let intent = node.admin("wipe-q");
    node.world
        .store
        .begin_wipe(&intent, "slot0", WipeFrom::Quarantined)
        .expect("begin wipe");
    let again = node
        .quarantine(
            "slot0",
            Quarantine {
                cause: QuarantineCause::MarkerMismatch,
                marker: Some(marker(stranger, 2)),
            },
            OwnerRecord::Clear,
        )
        .expect("quarantine again");
    assert_eq!(
        (
            again.state(),
            again.wipe_begun_at(),
            again.quarantine().map(|q| q.cause)
        ),
        (
            SlotState::Quarantined,
            Some(intent.now()),
            Some(QuarantineCause::MarkerMismatch)
        ),
        "still half-wiped, with the new reason"
    );
    let finish = node.admin("wipe-q");
    let freed = fresh(
        node.world
            .store
            .finish_wipe(&finish, "slot0", 0, ok)
            .expect("finish"),
    );
    assert_eq!(
        (freed.state(), freed.quarantine()),
        (SlotState::Free, None),
        "freed"
    );
    let done = records(&node.world.store, action::WORKSPACE_WIPE_DONE)
        .pop()
        .expect("record");
    assert_eq!(done.detail()["from"], "quarantined", "from");
    assert_eq!(
        done.detail()["marker_owner"],
        stranger.to_string(),
        "whose marker it held"
    );
    assert!(
        !done.detail().contains_key("owner"),
        "the row named no owner"
    );
}

/// E3b.29: a key is not admitted again while a slot row or a marker names
/// it: at issue and again at redemption, for each blocking state, an
/// unfinished wipe, a quarantine's marker and the runner's evidence. A
/// refusal writes nothing and consumes nothing.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "each blocking state, at issue and at redemption"
)]
fn e3b_29_readmission_is_workspace_present_at_issue_and_redemption() {
    use WorkspaceEvidence::{Absent, Present};

    let mut node = Node::new(&["slot0", "slot1"]);
    let a = node.assigned(20, 2, "slot0");
    let (b, _) = node.reserved(21, 3, &["slot1"]);
    let member = node.member(24);
    node.remove(a, "a");
    node.remove(b, "b");

    let refused_at_issue = |node: &mut Node, subject: DidNostr, evidence, why: &str| {
        let before = node.snapshot();
        assert_eq!(
            node.issue(subject, evidence),
            Err(InvitationError::WorkspacePresent),
            "issue: {why}"
        );
        node.unchanged(&before, why);
    };

    // Issue, for each state a departed key's slot can be in.
    refused_at_issue(&mut node, a, Absent, "an assigned slot");
    refused_at_issue(&mut node, b, Absent, "a reserved slot");
    node.purge(a);
    refused_at_issue(&mut node, a, Absent, "a slot awaiting its wipe");
    let begin = node.admin("wipe-a");
    node.world
        .store
        .begin_wipe(&begin, "slot0", WipeFrom::WipePending { owner: a })
        .expect("begin wipe");
    refused_at_issue(&mut node, a, Absent, "an unfinished wipe");
    // The runner refused the wipe for its marker: the owner column is
    // cleared and only the quarantine's marker names the key.
    let cleared = node
        .quarantine(
            "slot0",
            Quarantine {
                cause: QuarantineCause::MarkerMismatch,
                marker: Some(marker(a, 1)),
            },
            OwnerRecord::Clear,
        )
        .expect("quarantine");
    assert_eq!(cleared.owner(), None, "no owner column names the key");
    refused_at_issue(&mut node, a, Absent, "a quarantine's marker");
    let finish = node.admin("wipe-a");
    node.world
        .store
        .finish_wipe(&finish, "slot0", 3, ok)
        .expect("finish wipe");
    // No row names the key now; a marker the runner still shows does.
    refused_at_issue(&mut node, a, Present, "the runner's evidence");
    let invited = node.issue(a, Absent).expect("issue once wiped");
    assert_eq!(
        node.world
            .store
            .invitation(invited)
            .expect("read")
            .expect("invitation")
            .generation(),
        2,
        "the invitation admits the next generation"
    );

    // Redemption: the same refusals, whatever generation the row names.
    let refused_at_redemption = |node: &mut Node, evidence, why: &str| {
        let before = node.snapshot();
        assert_eq!(
            node.redeem(a, invited, evidence),
            Err(RedeemError::WorkspacePresent),
            "redeem: {why}"
        );
        node.unchanged(&before, why);
        let now = node.tick();
        assert_eq!(
            node.world
                .store
                .invitation(invited)
                .expect("read")
                .expect("invitation")
                .state(now),
            InvitationState::Issued,
            "the invitation is not consumed: {why}"
        );
        assert_eq!(node.state(a), MemberState::Removed, "not admitted: {why}");
    };
    let named = format!(
        "{{\"v\":1,\"cause\":\"marker_mismatch\",\"marker\":{{\"owner\":\"{}\",\"generation\":7}}}}",
        a.to_hex()
    );
    for (state, owner, reason, why) in [
        ("reserved", Some((a, 1)), None, "a reserved slot"),
        ("assigned", Some((a, 1)), None, "an assigned slot"),
        (
            "wipe_pending",
            Some((a, 1)),
            None,
            "a slot awaiting its wipe",
        ),
        (
            "quarantined",
            Some((a, 1)),
            Some(r#"{"v":1,"cause":"not_mounted","marker":null}"#),
            "a quarantined slot that kept its owner",
        ),
        (
            "quarantined",
            None,
            Some(named.as_str()),
            "a quarantine's marker, of a generation the store never held",
        ),
    ] {
        force(&node, "slot0", state, owner, reason);
        refused_at_redemption(&mut node, Absent, why);
    }
    force(&node, "slot0", "free", None, None);
    refused_at_redemption(&mut node, Present, "the runner's evidence");
    let admitted = node.redeem(a, invited, Absent).expect("redeem once clean");
    let Redemption::Admitted { member: back, .. } = admitted else {
        panic!("admitted: {admitted:?}");
    };
    assert_eq!(
        (back.state(), back.generation()),
        (MemberState::Reserved, 2),
        "admitted under the next generation"
    );
    assert_eq!(
        node.world.store.workspace_slot_of(a, 2).expect("read"),
        None,
        "the new generation starts with no slot"
    );

    // A reserved slot blocks until it is wiped too.
    node.purge(b);
    refused_at_issue(&mut node, b, Absent, "a reserved slot after its purge");
    node.wipe("slot1", WipeFrom::WipePending { owner: b }, "wipe-b");
    node.issue(b, Absent).expect("issue once wiped");

    // A quarantined slot that kept its owner blocks until wiped: purge
    // does not move it.
    let c = node.assigned(22, 4, "slot1");
    node.quarantine(
        "slot1",
        Quarantine {
            cause: QuarantineCause::NotExt4,
            marker: Some(marker(c, 1)),
        },
        OwnerRecord::Keep,
    )
    .expect("quarantine");
    node.remove(c, "c");
    node.purge(c);
    assert_eq!(
        node.slot("slot1").state(),
        SlotState::Quarantined,
        "purge leaves a quarantined slot quarantined"
    );
    refused_at_issue(
        &mut node,
        c,
        Absent,
        "a quarantined slot that kept its owner",
    );
    node.wipe("slot1", WipeFrom::Quarantined, "wipe-c");
    node.issue(c, Absent).expect("issue once wiped");

    // A key the store does not hold (a restored store): a marker the
    // runner shows, or one a quarantine recorded, refuses it too.
    let stranger = did(60);
    refused_at_issue(&mut node, stranger, Present, "evidence for an unknown key");
    let invited = node.issue(stranger, Absent).expect("issue");
    node.see(&SlotSeen {
        slot: "slot2",
        marker: Some(marker(stranger, 5)),
        any_marker: true,
        total_bytes: TOTAL,
        usable_bytes: Some(USABLE),
    });
    refused_at_issue(
        &mut node,
        stranger,
        Absent,
        "a marker recorded for an unknown key",
    );
    let before = node.snapshot();
    assert_eq!(
        node.redeem(stranger, invited, Absent),
        Err(RedeemError::WorkspacePresent),
        "a new key named by a quarantined slot is not admitted"
    );
    node.unchanged(&before, "a refused first admission");
    assert_eq!(
        node.world.store.member(stranger).expect("read"),
        None,
        "no membership was created"
    );
    node.wipe("slot2", WipeFrom::Quarantined, "wipe-stranger");
    assert!(
        matches!(
            node.redeem(stranger, invited, Absent),
            Ok(Redemption::Admitted { .. })
        ),
        "admitted once the slot is wiped"
    );

    // An invitation that admits no new generation is not refused: the
    // member holds its membership, and its slot is its own.
    node.issue(member, Present)
        .expect("an invitation for a key that holds a membership");
}

/// E3b.28, review finding F2: while a quarantined slot names an owner's
/// exact generation, by the pair it kept or in its reason, no other slot
/// is reserved for that pair, at consent or by the reconcile. A second
/// slot would make reinstating the first impossible, and no route leaves
/// that state without wiping the owner's data. The reinstate stays
/// possible, and a wipe lifts the block.
#[test]
fn e3b_28_f2_no_slot_is_reserved_while_a_quarantine_names_the_owners_generation() {
    let mut node = Node::new(&["slot0", "slot1", "slot2"]);
    let a = node.assigned(20, 2, "slot0");
    let other = node.member(21);
    // Restore case: the slot is quarantined with its owner cleared, and
    // its reason names A in the generation A holds.
    node.quarantine(
        "slot0",
        Quarantine {
            cause: QuarantineCause::MarkerOnFreeSlot,
            marker: Some(marker(a, 1)),
        },
        OwnerRecord::Clear,
    )
    .expect("quarantine");
    assert_eq!(
        node.world.store.workspace_slot_of(a, 1).expect("read"),
        None,
        "no row holds the pair"
    );

    // The reconcile's reservation and a consent are both refused, and
    // neither writes anything.
    let before = node.snapshot();
    let now = node.tick();
    assert_eq!(
        node.world
            .store
            .reserve_slot(a, 1, &["slot1", "slot2"], now),
        Err(SlotError::InvalidTransition {
            from: SlotState::Quarantined
        }),
        "the reconcile reserves nothing"
    );
    let second = node.install(a, 5, WorkspaceMode::Write);
    let before_consent = node.snapshot();
    assert!(
        matches!(
            node.consent(a, &second, &["slot1", "slot2"]),
            Err(InstallationError::WorkspaceUnavailable)
        ),
        "a consent reserves nothing"
    );
    node.unchanged(&before_consent, "a consent beside a naming quarantine");
    assert_ne!(
        before, before_consent,
        "only the new installation was added"
    );
    for slot in ["slot1", "slot2"] {
        assert_eq!(
            node.slot(slot).state(),
            SlotState::Free,
            "{slot} stays free"
        );
    }

    // The quarantine names A in generation 1 only: another owner, and a
    // reason naming another generation of A, block nobody else.
    let (_, held) = {
        let installation = node.install(other, 6, WorkspaceMode::Write);
        let consented = fresh(
            node.consent(other, &installation, &["slot1"])
                .expect("consent"),
        );
        (installation, consented.slot.expect("a slot"))
    };
    assert_eq!(held.slot(), "slot1", "another owner is reserved a slot");

    // The reinstate the block exists for: the marker is A's, A holds no
    // other slot, so the slot goes back to A.
    let mutation = node.admin("reinstate-f2");
    let back = fresh(
        node.world
            .store
            .reinstate_slot(&mutation, "slot0", marker(a, 1), TOTAL, ok)
            .expect("reinstate"),
    );
    assert_eq!(
        (back.state(), back.owner(), back.generation()),
        (SlotState::Assigned, Some(a), Some(1)),
        "reinstated to the owner the quarantine named"
    );

    // Quarantined again and wiped: the block is lifted and A is reserved
    // a fresh slot.
    node.quarantine(
        "slot0",
        Quarantine {
            cause: QuarantineCause::MarkerUnreadable,
            marker: Some(marker(a, 1)),
        },
        OwnerRecord::Clear,
    )
    .expect("quarantine");
    let now = node.tick();
    assert!(
        node.world
            .store
            .reserve_slot(a, 1, &["slot2"], now)
            .is_err(),
        "blocked again"
    );
    node.wipe("slot0", WipeFrom::Quarantined, "wipe-f2");
    let now = node.tick();
    let fresh_slot = node
        .world
        .store
        .reserve_slot(a, 1, &["slot2"], now)
        .expect("reserve")
        .expect("a free candidate");
    assert_eq!(
        fresh_slot.slot(),
        "slot2",
        "reserved once the slot is wiped"
    );
}

/// E3b.29, review finding F3: a slot quarantined with its owner cleared
/// because its marker could not be read keeps the former owner in its
/// reason. Purge moves only `reserved` and `assigned` rows, so the slot
/// stays quarantined, still names the key, and the key is not admitted
/// again, at issue or at redemption, until the slot is wiped.
#[test]
fn e3b_29_f3_a_key_named_only_by_a_cleared_quarantine_is_not_readmitted_after_its_purge() {
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    // What the controller records for an assigned slot whose marker the
    // runner cannot read: the owner cleared, the pair the row held kept.
    let quarantined = node
        .quarantine(
            "slot0",
            Quarantine {
                cause: QuarantineCause::MarkerUnreadable,
                marker: Some(marker(a, 1)),
            },
            OwnerRecord::Clear,
        )
        .expect("quarantine");
    assert_eq!(quarantined.owner(), None, "the owner column is cleared");

    node.remove(a, "a");
    node.purge(a);
    let after = node.slot("slot0");
    assert_eq!(
        (after.state(), after.owner(), after.quarantine()),
        (
            SlotState::Quarantined,
            None,
            Some(Quarantine {
                cause: QuarantineCause::MarkerUnreadable,
                marker: Some(marker(a, 1)),
            })
        ),
        "the purge leaves the quarantine and its identity as they were"
    );
    assert!(
        records(&node.world.store, action::WORKSPACE_WIPE_PENDING).is_empty(),
        "nothing was moved to wipe_pending"
    );
    assert_eq!(
        node.world.store.workspace_slots_naming(a).expect("read"),
        vec![after],
        "the purged key is still named by its old slot"
    );

    let before = node.snapshot();
    assert_eq!(
        node.issue(a, WorkspaceEvidence::Absent),
        Err(InvitationError::WorkspacePresent),
        "no invitation while the old slot is quarantined"
    );
    node.unchanged(&before, "a refused invitation");

    // An invitation issued before the quarantine existed is refused at
    // redemption too.
    let reason = raw(node.world.store.path())
        .query_row(
            "SELECT quarantine_reason FROM workspace_slot WHERE slot = 'slot0'",
            [],
            |row| row.get::<_, String>(0),
        )
        .expect("the stored reason");
    force(&node, "slot0", "free", None, None);
    let invited = node
        .issue(a, WorkspaceEvidence::Absent)
        .expect("issued while nothing named the key");
    force(&node, "slot0", "quarantined", None, Some(&reason));
    let before = node.snapshot();
    assert_eq!(
        node.redeem(a, invited, WorkspaceEvidence::Absent),
        Err(RedeemError::WorkspacePresent),
        "no admission while the old slot is quarantined"
    );
    node.unchanged(&before, "a refused redemption");
    assert_eq!(node.state(a), MemberState::Removed, "not admitted");

    node.wipe("slot0", WipeFrom::Quarantined, "wipe-f3");
    assert!(
        matches!(
            node.redeem(a, invited, WorkspaceEvidence::Absent),
            Ok(Redemption::Admitted { .. })
        ),
        "admitted once the slot is wiped"
    );
}

/// E3b.30, review finding F5: a quarantine an administrator's request led
/// to (a wipe the runner refused for the slot's marker) is recorded with
/// the administrator as actor and the request's operation ID and event ID.
/// Anyone else is refused and nothing is written. Purge is the operator's
/// offline command and has no operation ID, so its `workspace.wipe_pending`
/// record names the operator and none.
#[test]
fn e3b_30_f5_an_administrators_quarantine_is_recorded_with_its_operation() {
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    node.remove(a, "a");
    node.purge(a);
    let pending = records(&node.world.store, action::WORKSPACE_WIPE_PENDING);
    assert_eq!(pending.len(), 1, "one slot moved");
    assert_eq!(pending[0].actor(), Actor::Operator, "the purge's actor");
    assert_eq!(
        pending[0].detail().get("operation_id"),
        None,
        "a purge has no operation ID to record"
    );

    let begin = node.admin("wipe-f5");
    node.world
        .store
        .begin_wipe(&begin, "slot0", WipeFrom::WipePending { owner: a })
        .expect("begin wipe");
    let row = node.slot("slot0");
    let request = QuarantineSlot {
        slot: "slot0",
        from: row.state(),
        owner: row.owner().zip(row.generation()),
        quarantine: Quarantine {
            cause: QuarantineCause::MarkerUnreadable,
            marker: Some(marker(a, 1)),
        },
        owner_record: OwnerRecord::Clear,
    };

    // Not the administrator: refused, nothing written.
    let before = node.snapshot();
    let now = node.tick();
    let stranger = node.world.mutation(did(60), "wipe-f5", "wipe-f5", now);
    assert_eq!(
        node.world
            .store
            .quarantine_slot_by(&stranger, &request, now),
        Err(SlotError::NotAdministrator),
        "only the administrator's request quarantines this way"
    );
    node.unchanged(&before, "a refused quarantine");

    let refused = node.admin("wipe-f5");
    let now = node.tick();
    let quarantined = node
        .world
        .store
        .quarantine_slot_by(&refused, &request, now)
        .expect("quarantine");
    assert_eq!(
        (
            quarantined.state(),
            quarantined.owner(),
            quarantined.wipe_begun_at().is_some()
        ),
        (SlotState::Quarantined, None, true),
        "quarantined with its owner cleared and the wipe still begun"
    );
    let record = records(&node.world.store, action::WORKSPACE_QUARANTINED)
        .pop()
        .expect("the record");
    assert_eq!(record.actor(), Actor::Principal(admin()), "actor");
    let detail = record.detail();
    assert_eq!(detail["operation_id"], "wipe-f5", "the operation");
    assert_eq!(
        detail["event_id"],
        refused.event_id().to_string(),
        "the signed request"
    );
    assert_eq!(detail["target"], "slot0", "target");
    assert_eq!(detail["generation"], "1", "generation");
    assert_eq!(detail["owner"], a.to_string(), "the owner it held");
    assert_eq!(detail["cause"], "marker_unreadable", "cause");
    assert_eq!(detail["owner_kept"], "false", "cleared");

    // Nothing was stored under the operation ID: the same request still
    // runs the wipe.
    let again = node.admin("wipe-f5");
    assert!(
        matches!(
            node.world
                .store
                .begin_wipe(&again, "slot0", WipeFrom::Quarantined),
            Ok(WipeStart::Started(_))
        ),
        "the operation is not finished"
    );
    node.world.store.verify_audit().expect("the chain verifies");
}

/// What one `workspace.*` record must name: its action, actor and slot,
/// then the generation and the operation where the transition has one.
type Expected<'a> = (&'a str, &'a str, &'a str, Option<&'a str>, Option<&'a str>);

/// E3b.30 (slot transitions): every transition writes one record naming
/// its actor, the slot, the generation when there is one and, for the
/// member's and the administrator's acts, the operation; no record holds
/// anything but identifiers, sizes and counts; the chain verifies.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "walks every slot transition in order and checks each record"
)]
fn e3b_28_every_slot_transition_is_audited_and_a_failed_guard_writes_nothing() {
    let mut node = Node::new(&[]);
    let stranger = did(60);
    node.see(&unmarked("slot0"));
    node.see(&SlotSeen {
        slot: "slot1",
        marker: Some(marker(stranger, 3)),
        any_marker: true,
        total_bytes: TOTAL,
        usable_bytes: Some(USABLE),
    });
    let a = node.assigned(20, 2, "slot0");
    node.quarantine(
        "slot0",
        Quarantine {
            cause: QuarantineCause::NotMounted,
            marker: Some(marker(a, 1)),
        },
        OwnerRecord::Keep,
    )
    .expect("quarantine");
    let reinstate = node.admin("reinstate-0");
    node.world
        .store
        .reinstate_slot(&reinstate, "slot0", marker(a, 1), TOTAL, ok)
        .expect("reinstate");
    node.remove(a, "a");
    node.purge(a);
    node.wipe("slot0", WipeFrom::WipePending { owner: a }, "wipe-0");
    node.wipe("slot1", WipeFrom::Quarantined, "wipe-1");

    // Every guard that fails, in one place: none of these writes a record
    // (each is checked against a full dump in the tests above).
    let length = node
        .world
        .store
        .audit_entries(0, 100_000)
        .expect("audit")
        .len();
    let before = node.snapshot();
    let now = node.tick();
    let mutation = node.admin("refused");
    assert!(
        node.world
            .store
            .record_slot_seen(&unmarked("slot0"), now)
            .expect("seen")
            .is_none(),
        "already recorded"
    );
    assert!(
        node.world
            .store
            .assign_slot("slot0", a, 1, TOTAL, USABLE, now)
            .is_err(),
        "assign a free slot"
    );
    assert!(
        node.world
            .store
            .reserve_slot(a, 1, &["slot0"], now)
            .is_err(),
        "reserve for a removed owner"
    );
    assert!(
        node.world
            .store
            .quarantine_slot(
                &QuarantineSlot {
                    slot: "slot0",
                    from: SlotState::Assigned,
                    owner: Some((a, 1)),
                    quarantine: Quarantine {
                        cause: QuarantineCause::SlotMissing,
                        marker: None,
                    },
                    owner_record: OwnerRecord::Keep,
                },
                Actor::System,
                now
            )
            .is_err(),
        "quarantine from a stale read"
    );
    assert!(
        node.world
            .store
            .begin_wipe(&mutation, "slot0", WipeFrom::Quarantined)
            .is_err(),
        "wipe a free slot"
    );
    assert!(
        node.world
            .store
            .finish_wipe(&mutation, "slot0", 1, ok)
            .is_err(),
        "finish a wipe that never began"
    );
    assert!(
        node.world
            .store
            .reinstate_slot(&mutation, "slot0", marker(a, 1), TOTAL, ok)
            .is_err(),
        "reinstate a free slot"
    );
    node.unchanged(&before, "the failed guards");
    assert_eq!(
        node.world
            .store
            .audit_entries(0, 100_000)
            .expect("audit")
            .len(),
        length,
        "no record for a failed guard"
    );

    let system = Actor::System.to_string();
    let administrator = admin().to_string();
    let owner = a.to_string();
    let operator = Actor::Operator.to_string();
    // (action, actor, slot, generation, operation)
    let expected: [Expected<'_>; 12] = [
        (action::WORKSPACE_RECORDED, &system, "slot0", None, None),
        (action::WORKSPACE_RECORDED, &system, "slot1", None, None),
        (action::WORKSPACE_QUARANTINED, &system, "slot1", None, None),
        (
            action::WORKSPACE_RESERVED,
            &owner,
            "slot0",
            Some("1"),
            Some("consent-00000000000000000000000000000002"),
        ),
        (
            action::WORKSPACE_ASSIGNED,
            &system,
            "slot0",
            Some("1"),
            None,
        ),
        (
            action::WORKSPACE_QUARANTINED,
            &system,
            "slot0",
            Some("1"),
            None,
        ),
        (
            action::WORKSPACE_REINSTATED,
            &administrator,
            "slot0",
            Some("1"),
            Some("reinstate-0"),
        ),
        (
            action::WORKSPACE_WIPE_PENDING,
            &operator,
            "slot0",
            Some("1"),
            None,
        ),
        (
            action::WORKSPACE_WIPE_BEGUN,
            &administrator,
            "slot0",
            Some("1"),
            Some("wipe-0"),
        ),
        (
            action::WORKSPACE_WIPE_DONE,
            &administrator,
            "slot0",
            Some("1"),
            Some("wipe-0"),
        ),
        (
            action::WORKSPACE_WIPE_BEGUN,
            &administrator,
            "slot1",
            None,
            Some("wipe-1"),
        ),
        (
            action::WORKSPACE_WIPE_DONE,
            &administrator,
            "slot1",
            None,
            Some("wipe-1"),
        ),
    ];
    let written = node.workspace_records();
    assert_eq!(
        written.len(),
        expected.len(),
        "one record per transition: {:?}",
        written.iter().map(AuditRecord::action).collect::<Vec<_>>()
    );
    let allowed = [
        "cause",
        "entries_removed",
        "event_id",
        "from",
        "generation",
        "installation",
        "marker_generation",
        "marker_owner",
        "operation_id",
        "outcome",
        "owner",
        "owner_kept",
        "target",
        "total_bytes",
        "usable_bytes",
    ];
    for (record, (name, actor, slot, generation, operation)) in written.iter().zip(expected) {
        let detail = record.detail();
        assert_eq!(record.action(), name, "action");
        assert_eq!(record.actor().to_string(), actor, "{name}: actor");
        assert_eq!(detail["target"], slot, "{name}: target");
        assert_eq!(
            detail.get("generation").map(String::as_str),
            generation,
            "{name}: generation"
        );
        assert_eq!(
            detail.get("operation_id").map(String::as_str),
            operation,
            "{name}: operation"
        );
        for (key, value) in detail {
            assert!(
                allowed.contains(&key.as_str()),
                "{name}: unexpected detail key {key}"
            );
            assert!(
                !value.contains('/') && !value.contains(char::is_whitespace),
                "{name}: {key} holds free text: {value:?}"
            );
        }
    }
    // The marker's identity is recorded with the quarantine and the wipe
    // of a slot that names no owner.
    let quarantined = &written[2];
    assert_eq!(quarantined.detail()["cause"], "marker_unrecorded", "cause");
    assert_eq!(
        quarantined.detail()["marker_owner"],
        stranger.to_string(),
        "the marker's owner"
    );
    assert_eq!(
        quarantined.detail()["marker_generation"],
        "3",
        "its generation"
    );
    assert_eq!(written[5].detail()["owner_kept"], "true", "kept");
    assert_eq!(written[11].detail()["entries_removed"], "7", "count");

    // A release adds the member's state, the purge time and, when the
    // administrator gives one, a reason: the one free-text field of a
    // workspace record. Every other value stays an identifier or a count.
    let b = node.assigned(21, 3, "slot0");
    node.remove(b, "b");
    node.release(b, "release-b", Some("a throwaway member, tidied up"))
        .expect("release");
    let released = records(&node.world.store, action::WORKSPACE_RELEASED);
    assert_eq!(released.len(), 1, "one release record");
    assert_eq!(released[0].actor().to_string(), administrator, "actor");
    for (key, value) in released[0].detail() {
        match key.as_str() {
            "reason" => assert_eq!(value, "a throwaway member, tidied up", "the reason"),
            "member_state" | "purge_not_before" => {
                assert!(
                    !value.contains('/') && !value.contains(char::is_whitespace),
                    "{key} holds free text: {value:?}"
                );
            }
            other => {
                assert!(allowed.contains(&other), "unexpected detail key {other}");
                assert!(
                    !value.contains('/') && !value.contains(char::is_whitespace),
                    "{other} holds free text: {value:?}"
                );
            }
        }
    }

    node.world.store.verify_audit().expect("the chain verifies");
}

/// E3b.38: the administrator releases the `assigned` slot of a removed
/// member before the grace ends; the slot awaits its wipe, one
/// `workspace.released` record says who, when and why, and the wipe frees
/// it through the ordinary path.
#[test]
fn e3b_38_release_moves_a_removed_members_assigned_slot_to_wipe_pending_and_audits_it() {
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    node.remove(a, "a");
    let not_before = node
        .world
        .store
        .member(a)
        .expect("read")
        .expect("member")
        .purge_not_before()
        .expect("a removed member has a purge time");
    assert_eq!(node.slot("slot0").state(), SlotState::Assigned, "kept");

    let released = node
        .release(a, "release-a", Some("throwaway member"))
        .expect("release");
    assert_eq!(released.len(), 1, "one slot");
    let row = &released[0];
    assert_eq!(
        (
            row.slot(),
            row.state(),
            row.owner(),
            row.generation(),
            row.wipe_begun_at()
        ),
        ("slot0", SlotState::WipePending, Some(a), Some(1), None),
        "wipe_pending, still naming its owner, no wipe begun"
    );
    assert_eq!(
        node.slot("slot0"),
        *row,
        "the store holds what was returned"
    );

    let audited = records(&node.world.store, action::WORKSPACE_RELEASED);
    assert_eq!(audited.len(), 1, "one record");
    let record = &audited[0];
    assert_eq!(record.action(), "workspace.released", "the action name");
    assert_eq!(
        record.actor(),
        Actor::Principal(admin()),
        "the administrator"
    );
    let detail = record.detail();
    assert_eq!(detail["target"], "slot0", "target");
    assert_eq!(detail["owner"], a.to_string(), "owner");
    assert_eq!(detail["generation"], "1", "generation");
    assert_eq!(detail["from"], "assigned", "from");
    assert_eq!(detail["outcome"], "wipe_pending", "outcome");
    assert_eq!(detail["member_state"], "removed", "the member's state");
    assert_eq!(
        detail["purge_not_before"],
        not_before.as_secs().to_string(),
        "the purge time that was still ahead"
    );
    assert_eq!(detail["operation_id"], "release-a", "operation");
    assert!(detail.contains_key("event_id"), "event");
    assert_eq!(detail["reason"], "throwaway member", "reason");
    assert!(
        records(&node.world.store, action::WORKSPACE_WIPE_PENDING).is_empty(),
        "no purge record: a purge did not run"
    );

    let freed = node.wipe("slot0", WipeFrom::WipePending { owner: a }, "wipe-a");
    assert_eq!(freed.state(), SlotState::Free, "the wipe frees it");
    assert_eq!(freed.owner(), None, "and clears the owner");
    node.world.store.verify_audit().expect("the chain verifies");
}

/// E3b.38: a `reserved` slot goes too, and a release without a reason
/// records none.
#[test]
fn e3b_38_release_moves_a_reserved_slot_too() {
    let mut node = Node::new(&["slot0"]);
    let (a, held) = node.reserved(20, 2, &["slot0"]);
    assert_eq!(held.state(), SlotState::Reserved, "reserved");
    node.remove(a, "a");
    let released = node.release(a, "release-a", None).expect("release");
    assert_eq!(released.len(), 1, "one slot");
    assert_eq!(released[0].state(), SlotState::WipePending, "wipe_pending");
    let audited = records(&node.world.store, action::WORKSPACE_RELEASED);
    assert_eq!(audited[0].detail()["from"], "reserved", "from");
    assert!(
        !audited[0].detail().contains_key("reason"),
        "no reason was given"
    );
}

/// E3b.38: a cancelled member's slot row, which only a restored store can
/// hold, is released like a removed member's.
#[test]
fn e3b_38_release_applies_to_a_cancelled_member() {
    let mut node = Node::new(&["slot0"]);
    let subject = did(30);
    let invitation = node
        .issue(subject, WorkspaceEvidence::Absent)
        .expect("issue");
    node.redeem(subject, invitation, WorkspaceEvidence::Absent)
        .expect("redeem");
    let mutation = node.admin("cancel-30");
    node.world
        .store
        .cancel_member(&mutation, subject, Duration::from_secs(120), ok)
        .expect("cancel");
    assert_eq!(node.state(subject), MemberState::Cancelled, "cancelled");
    assert_eq!(
        node.release(subject, "release-none", None)
            .expect("release"),
        Vec::new(),
        "a cancelled member holds no slot: nothing to move"
    );
    force(&node, "slot0", "reserved", Some((subject, 1)), None);
    let released = node.release(subject, "release-30", None).expect("release");
    assert_eq!(released.len(), 1, "the row a restored store holds");
    assert_eq!(released[0].state(), SlotState::WipePending, "wipe_pending");
    assert_eq!(
        records(&node.world.store, action::WORKSPACE_RELEASED)[0].detail()["member_state"],
        "cancelled",
        "the member's state"
    );
}

/// E3b.38: an `active`, `provisioned` or `suspended` member's slot is never
/// released, a key with no membership is refused, a bad reason is refused,
/// and each refusal writes nothing.
#[test]
fn e3b_38_release_is_refused_for_active_and_suspended_members_and_writes_nothing() {
    use WorkspaceEvidence::Absent;
    let mut node = Node::new(&["slot0", "slot1", "slot2"]);
    let active = node.assigned(20, 2, "slot0");
    let suspended = node.assigned(21, 3, "slot1");
    let now = node.tick();
    suspend(&mut node.world, suspended, "suspend-21", now);
    assert_eq!(node.state(suspended), MemberState::Suspended, "suspended");
    // Admitted and provisioned, not yet confirmed.
    let provisioned = did(23);
    let invited = node.issue(provisioned, Absent).expect("issue");
    node.redeem_with(provisioned, invited, PodData::Absent, Absent)
        .expect("redeem");
    let now = node.tick();
    node.world
        .store
        .mark_provisioned(
            provisioned,
            &crate::common::op(&format!("admission-{invited}")),
            now,
        )
        .expect("provisioned");
    assert_eq!(
        node.state(provisioned),
        MemberState::Provisioned,
        "provisioned"
    );

    let before = node.snapshot();
    for (owner, why) in [
        (active, "active"),
        (suspended, "suspended"),
        (provisioned, "provisioned"),
    ] {
        assert_eq!(
            node.release(owner, &format!("release-{why}"), None),
            Err(SlotError::MemberNotDeparted),
            "{why}"
        );
        node.unchanged(&before, why);
    }
    assert_eq!(
        node.release(did(99), "release-stranger", None),
        Err(SlotError::OwnerMismatch),
        "no membership"
    );
    node.unchanged(&before, "a key with no membership");

    let gone = node.assigned(22, 4, "slot2");
    node.remove(gone, "g");
    let before = node.snapshot();
    let too_long = "x".repeat(201);
    for bad in ["", "two\nlines", "bell\u{7}", too_long.as_str()] {
        assert_eq!(
            node.release(gone, "release-bad", Some(bad)),
            Err(SlotError::InvalidReason),
            "reason {bad:?}"
        );
        node.unchanged(&before, "an invalid reason");
    }
    assert!(
        records(&node.world.store, action::WORKSPACE_RELEASED).is_empty(),
        "no record"
    );
    assert_eq!(node.slot("slot0").state(), SlotState::Assigned, "active's");
}

/// E3b.38: only the bound administrator releases. The store knows no
/// other role, so every other key, the member's own included, is refused
/// and nothing is written. (A steward's key at the route is the
/// controller's `e3b_38_release_route_refuses_a_steward`.)
#[test]
fn e3b_38_release_by_a_non_administrator_is_refused_and_writes_nothing() {
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    node.remove(a, "a");
    let before = node.snapshot();
    for (signer, why) in [(did(60), "another key"), (a, "the member itself")] {
        let now = node.tick();
        let mutation = node.world.mutation(signer, "release-x", "release-x", now);
        assert_eq!(
            node.world.store.release_workspace(&mutation, a, None),
            Err(SlotError::NotAdministrator),
            "{why}"
        );
        node.unchanged(&before, why);
    }
    assert_eq!(node.slot("slot0").state(), SlotState::Assigned, "kept");
}

/// E3b.38: a second release, with the same or another operation ID, finds
/// the slot already waiting, returns it and writes nothing.
#[test]
fn e3b_38_release_twice_writes_one_record() {
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    node.remove(a, "a");
    let first = node.release(a, "release-a", None).expect("release");
    let before = node.snapshot();
    let again = node.release(a, "release-a", None).expect("same operation");
    assert_eq!(again, first, "the same row comes back");
    let other = node
        .release(a, "release-b", None)
        .expect("another operation");
    assert_eq!(other, first, "and for another operation");
    node.unchanged(&before, "a repeat");
    assert_eq!(
        records(&node.world.store, action::WORKSPACE_RELEASED).len(),
        1,
        "one record"
    );
    // After a wipe has begun, the release still names the slot, so a
    // crashed request finds it.
    let begin = node.admin("wipe-a");
    node.world
        .store
        .begin_wipe(&begin, "slot0", WipeFrom::WipePending { owner: a })
        .expect("begin");
    let resumed = node.release(a, "release-c", None).expect("release");
    assert_eq!(resumed.len(), 1, "still returned");
    assert!(resumed[0].wipe_begun_at().is_some(), "with its wipe begun");
    assert_eq!(
        records(&node.world.store, action::WORKSPACE_RELEASED).len(),
        1,
        "still one record"
    );
}

/// E3b.38: a quarantined slot keeps its own path: release neither moves
/// nor returns it.
#[test]
fn e3b_38_release_leaves_a_quarantined_slot_alone() {
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    node.quarantine(
        "slot0",
        Quarantine {
            cause: QuarantineCause::NotMounted,
            marker: Some(marker(a, 1)),
        },
        OwnerRecord::Keep,
    )
    .expect("quarantine");
    node.remove(a, "a");
    let before = node.snapshot();
    assert_eq!(
        node.release(a, "release-a", None).expect("release"),
        Vec::new(),
        "nothing to release"
    );
    node.unchanged(&before, "a release over a quarantined slot");
    assert_eq!(node.slot("slot0").state(), SlotState::Quarantined, "kept");
}

/// E3b.38: the member row, with its pod fields and `purge_not_before`, is
/// the same after a release as before.
#[test]
fn e3b_38_release_leaves_member_row_pod_fields_and_purge_not_before_unchanged() {
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    node.remove(a, "a");
    let before = node.member_row(a);
    node.release(a, "release-a", Some("tidy")).expect("release");
    assert_eq!(node.member_row(a), before, "the member row");
    node.wipe("slot0", WipeFrom::WipePending { owner: a }, "wipe-a");
    assert_eq!(node.member_row(a), before, "and after the wipe");
    assert!(
        records(&node.world.store, action::PURGE_BEGUN).is_empty(),
        "no purge began"
    );
}

/// E3b.38: a purge after a release and wipe moves no slot, even one the
/// freed slot has since gone to.
#[test]
fn e3b_38_purge_after_release_and_wipe_moves_no_slot_even_when_reassigned() {
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    node.remove(a, "a");
    node.release(a, "release-a", None).expect("release");
    node.wipe("slot0", WipeFrom::WipePending { owner: a }, "wipe-a");
    let b = node.assigned(21, 3, "slot0");
    assert_eq!(node.slot("slot0").owner(), Some(b), "the freed slot is B's");

    node.purge(a);
    let held = node.slot("slot0");
    assert_eq!(
        (held.state(), held.owner()),
        (SlotState::Assigned, Some(b)),
        "B's slot is untouched by A's purge"
    );
    assert!(
        records(&node.world.store, action::WORKSPACE_WIPE_PENDING).is_empty(),
        "the purge moved nothing"
    );

    // A purge after only a release, before any wipe: the slot already
    // waits, so the purge moves and records nothing more.
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    node.remove(a, "a");
    node.release(a, "release-a", None).expect("release");
    let waiting = node.slot("slot0");
    node.purge(a);
    assert_eq!(node.slot("slot0").state(), SlotState::WipePending, "waits");
    assert_eq!(node.slot("slot0").owner(), waiting.owner(), "same owner");
    assert!(
        records(&node.world.store, action::WORKSPACE_WIPE_PENDING).is_empty(),
        "the purge recorded no move"
    );
}

/// E3b.38: a release does not open the door to re-admission. While the pod
/// data stands the key is refused; before the wipe it is refused for the
/// workspace; once wiped and the pod data gone it is admitted.
#[test]
fn e3b_38_readmission_is_still_refused_while_pod_data_is_present_after_release() {
    use WorkspaceEvidence::Absent;

    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    node.remove(a, "a");
    node.release(a, "release-a", None).expect("release");

    let before = node.snapshot();
    assert_eq!(
        node.issue(a, Absent),
        Err(InvitationError::WorkspacePresent),
        "before the wipe"
    );
    node.unchanged(&before, "an invitation before the wipe");

    node.wipe("slot0", WipeFrom::WipePending { owner: a }, "wipe-a");
    let invited = node.issue(a, Absent).expect("issue once wiped");
    let before = node.snapshot();
    assert_eq!(
        node.redeem_with(a, invited, PodData::Present, Absent),
        Err(RedeemError::PodDataPresent),
        "the pod data is still there: the grace holds it"
    );
    node.unchanged(&before, "a redemption over pod data");
    assert_eq!(node.state(a), MemberState::Removed, "not admitted");
    let admitted = node
        .redeem_with(a, invited, PodData::Absent, Absent)
        .expect("redeem once the pod data is gone");
    let Redemption::Admitted { member: back, .. } = admitted else {
        panic!("admitted: {admitted:?}");
    };
    assert_eq!(back.generation(), 2, "the next generation");
}

/// E3b.38: an operation ID that finished a different request is refused
/// before anything moves: the slot, the audit trail and the member are
/// as they were. The same release sent again is not a conflict.
#[test]
fn e3b_38_release_with_a_foreign_operation_id_is_refused_before_anything_moves() {
    let mut node = Node::new(&["slot0", "slot1"]);
    let a = node.assigned(20, 2, "slot0");
    let b = node.assigned(21, 3, "slot1");
    node.remove(a, "a");
    node.remove(b, "b");
    // B's slot is released and wiped under "shared"; the wipe stores it.
    node.release(b, "shared", None).expect("release B");
    node.wipe("slot1", WipeFrom::WipePending { owner: b }, "shared");

    let before = node.snapshot();
    assert_eq!(
        node.release(a, "shared", None),
        Err(SlotError::OperationConflict(
            stratum_store::OperationConflictError
        )),
        "an ID that finished another request"
    );
    node.unchanged(&before, "a release under a foreign operation ID");
    assert_eq!(node.slot("slot0").state(), SlotState::Assigned, "A's slot");
    assert_eq!(
        records(&node.world.store, action::WORKSPACE_RELEASED).len(),
        1,
        "only B's release is recorded"
    );
}

/// Finding 7: an operation ID that finished a wipe of one member's slot is
/// a conflict, not a replay, for another member's request with the same
/// body against the same slot, on `wipe-workspace` and on
/// `release-workspace`; the true retry of the first member still gets its
/// stored answer. Nothing moves and nothing is written on the conflict.
#[test]
fn e3b_29_an_operation_id_finished_for_one_members_slot_is_a_conflict_for_the_next_member() {
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    node.remove(a, "a");
    node.release(a, "shared", None).expect("release A");
    node.wipe("slot0", WipeFrom::WipePending { owner: a }, "shared");
    assert_eq!(node.slot("slot0").state(), SlotState::Free, "A's wipe done");

    // The true retry: the same member, the same slot, a new signing.
    let retry = node.admin("shared").within_member(a);
    assert!(
        matches!(
            node.world
                .store
                .begin_wipe(&retry, "slot0", WipeFrom::WipePending { owner: a }),
            Ok(WipeStart::Replayed(_))
        ),
        "A's retry is answered from the stored wipe"
    );

    // B takes the slot and is removed.
    let b = node.assigned(21, 3, "slot0");
    node.remove(b, "b");
    let before = node.snapshot();
    assert_eq!(
        node.release(b, "shared", None),
        Err(SlotError::OperationConflict(
            stratum_store::OperationConflictError
        )),
        "release: the ID finished A's wipe"
    );
    node.unchanged(&before, "a release under A's finished operation ID");
    assert_eq!(node.slot("slot0").state(), SlotState::Assigned, "B's slot");

    node.release(b, "release-b", None).expect("release B");
    let before = node.snapshot();
    let begin = node.admin("shared").within_member(b);
    assert_eq!(
        node.world
            .store
            .begin_wipe(&begin, "slot0", WipeFrom::WipePending { owner: b }),
        Err(SlotError::OperationConflict(
            stratum_store::OperationConflictError
        )),
        "wipe-workspace: the ID finished A's wipe, so B's slot is not wiped"
    );
    node.unchanged(&before, "a wipe under A's finished operation ID");
    assert_eq!(
        node.slot("slot0").state(),
        SlotState::WipePending,
        "B's data is still waiting for its wipe"
    );
}

/// Finding 7 (alpha.22 external review): an operation ID that finished a wipe
/// of a member's slot in one membership generation is a conflict, not a
/// replay, for a freshly signed request of the same member in a later
/// generation that names the same slot, on `release-workspace` and on
/// `wipe-workspace`: the later generation's data must not be left in place
/// behind the old answer. The old exact event, and a retry once the member
/// holds no slot to move, still get the stored answer.
#[test]
fn e3b_29_an_operation_id_finished_in_an_earlier_generation_is_a_conflict_for_the_same_member() {
    use WorkspaceEvidence::Absent;
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    node.remove(a, "a");
    node.release(a, "again", None).expect("release A");
    // The wipe that finishes under "again", kept so its exact event can be
    // sent again later.
    let begin = node.admin_about("again", WipeFrom::WipePending { owner: a });
    node.world
        .store
        .begin_wipe(&begin, "slot0", WipeFrom::WipePending { owner: a })
        .expect("begin wipe");
    let finish = node.admin_about("again", WipeFrom::WipePending { owner: a });
    fresh(
        node.world
            .store
            .finish_wipe(&finish, "slot0", 7, ok)
            .expect("finish wipe"),
    );
    let invited = node.issue(a, Absent).expect("issue once wiped");
    node.redeem_with(a, invited, PodData::Absent, Absent)
        .expect("admitted again");
    let now = node.tick();
    let admission = crate::common::op(&format!("admission-{invited}"));
    node.world
        .store
        .mark_provisioned(a, &admission, now)
        .expect("provisioned");
    let now = node.tick();
    let confirm = node.world.mutation(a, "confirm-again", "ok", now);
    node.world
        .store
        .confirm_member(&confirm, &admission, ok)
        .expect("confirmed");
    assert_eq!(node.state(a), MemberState::Active, "admitted again");

    // Generation 1's retry, once the member is back and active: the release
    // refuses (nothing to move), and the route then asks the wipe, whose slot
    // is free: the stored answer is returned.
    let retry = node.admin("again").within_member(a);
    assert_eq!(
        node.world.store.release_workspace(&retry, a, None),
        Err(SlotError::MemberNotDeparted),
        "an active member has nothing to release"
    );
    assert!(
        matches!(
            node.world
                .store
                .begin_wipe(&retry, "slot0", WipeFrom::WipePending { owner: a }),
            Ok(WipeStart::Replayed(_))
        ),
        "a finished operation is answered while no wipe waits on the slot"
    );

    let a = node.assigned(20, 5, "slot0");
    assert_eq!(node.generation(a), 2, "admitted again");
    node.remove(a, "a2");
    let before = node.snapshot();
    let reuse = node.admin("again").within_member(a);
    assert_eq!(
        node.world.store.release_workspace(&reuse, a, None),
        Err(SlotError::OperationConflict(
            stratum_store::OperationConflictError
        )),
        "release: the ID finished generation 1's wipe"
    );
    node.unchanged(
        &before,
        "a release under an earlier generation's operation ID",
    );
    assert_eq!(node.slot("slot0").state(), SlotState::Assigned, "not moved");

    // Under a new ID the release goes through, and the old ID is a conflict
    // for the wipe as well: generation 2's data is not left behind.
    node.release(a, "release-a2", None)
        .expect("release A, new ID");
    let before = node.snapshot();
    let wipe = node.admin("again").within_member(a);
    assert_eq!(
        node.world
            .store
            .begin_wipe(&wipe, "slot0", WipeFrom::WipePending { owner: a }),
        Err(SlotError::OperationConflict(
            stratum_store::OperationConflictError
        )),
        "wipe-workspace: the ID finished generation 1's wipe"
    );
    node.unchanged(&before, "a wipe under an earlier generation's operation ID");
    assert_eq!(
        node.slot("slot0").state(),
        SlotState::WipePending,
        "generation 2's data still waits for its wipe"
    );

    // The exact event that finished generation 1's wipe still gets its
    // stored answer, whatever the slot holds now.
    assert!(
        matches!(
            node.world
                .store
                .begin_wipe(&finish, "slot0", WipeFrom::WipePending { owner: a }),
            Ok(WipeStart::Replayed(_))
        ),
        "the old exact event is answered from the store"
    );
}

/// Finding 7, the gap the first fix left: while the member's later generation
/// holds its slot as `assigned` (not yet departed, so no wipe waits on it), a
/// `wipe-workspace` resent under the earlier generation's finished operation
/// ID, from a fresh event, is a conflict. It is not answered with the old
/// "wiped", and its event is not recorded against that answer, so a later
/// resend of that event cannot skip the later generation's wipe.
#[test]
fn e3b_29_an_old_operation_id_is_a_conflict_while_the_members_new_slot_is_assigned() {
    use WorkspaceEvidence::Absent;
    let mut node = Node::new(&["slot0"]);
    let a = node.assigned(20, 2, "slot0");
    node.remove(a, "a");
    node.release(a, "again", None).expect("release A");
    let begin = node.admin_about("again", WipeFrom::WipePending { owner: a });
    node.world
        .store
        .begin_wipe(&begin, "slot0", WipeFrom::WipePending { owner: a })
        .expect("begin wipe");
    let finish = node.admin_about("again", WipeFrom::WipePending { owner: a });
    fresh(
        node.world
            .store
            .finish_wipe(&finish, "slot0", 7, ok)
            .expect("finish wipe"),
    );
    let invited = node.issue(a, Absent).expect("issue once wiped");
    node.redeem_with(a, invited, PodData::Absent, Absent)
        .expect("admitted again");
    let now = node.tick();
    let admission = crate::common::op(&format!("admission-{invited}"));
    node.world
        .store
        .mark_provisioned(a, &admission, now)
        .expect("provisioned");
    let now = node.tick();
    let confirm = node.world.mutation(a, "confirm-again", "ok", now);
    node.world
        .store
        .confirm_member(&confirm, &admission, ok)
        .expect("confirmed");
    let a = node.assigned(20, 5, "slot0");
    assert_eq!(node.generation(a), 2, "admitted again");
    assert_eq!(node.slot("slot0").state(), SlotState::Assigned);

    let before = node.snapshot();
    let resent = node.admin("again").within_member(a);
    assert_eq!(
        node.world
            .store
            .begin_wipe(&resent, "slot0", WipeFrom::WipePending { owner: a }),
        Err(SlotError::OperationConflict(
            stratum_store::OperationConflictError
        )),
        "the ID finished generation 1's wipe; generation 2 holds the slot"
    );
    node.unchanged(
        &before,
        "a wipe under an earlier generation's ID while the slot is assigned",
    );
    assert_eq!(node.slot("slot0").state(), SlotState::Assigned, "not moved");

    // Once generation 2 is removed and its slot waits, the same event is
    // still a conflict: nothing was recorded for it, so it cannot be
    // answered from the old wipe.
    node.remove(a, "a2");
    assert_eq!(
        node.world
            .store
            .begin_wipe(&resent, "slot0", WipeFrom::WipePending { owner: a }),
        Err(SlotError::OperationConflict(
            stratum_store::OperationConflictError
        )),
        "the refused event was not recorded against the old answer"
    );
}
