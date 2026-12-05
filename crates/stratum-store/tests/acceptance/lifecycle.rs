//! Step 3a at the store level: suspension, resumption, archive, removal,
//! purge, re-admission, the quota flag, generation-bound operation IDs and
//! invitations, and capacity over every state (E3a.1, E3a.3, E3a.7, E3a.10,
//! E3a.17, E3a.18, E3a.20, E3a.21, E3a.25).

use std::sync::{Arc, Barrier};
use std::time::Duration;

use stratum_node_core::{
    DidNostr, EventId, InvitationId, MemberState, RemovalArchive, Sha256Digest, UnixTime,
};
use stratum_store::{
    action, Actor, Admission, ArchivePolicy, AuditEntry, Confirmation, Intake, InvitationError,
    InvitationState, Measurement, Member, MemberError, Mutation, NewArchive, NewInvitation,
    Outcome, PodData, PurgeBasis, PurgeError, PurgeProgress, PurgeStart, QuotaState, QuotaUpdate,
    RedeemError, Redemption, Removal, RemovalBasis, Store, StoredResponse, DEFAULT_REMOVAL_GRACE,
    MIN_PURGE_GRACE,
};

use crate::common::{admin, at, audit_len, bound, did, fixture, op, raw, Fixture};

const ORIGIN: &str = "https://stratum.example";
const DAY: u64 = 86_400;

/// A bound store with a clock and an event counter.
struct Node {
    _fx: Fixture,
    store: Store,
    /// Seconds after `T0`.
    clock: u64,
    events: u32,
    invitations: u8,
}

impl Node {
    fn new() -> Self {
        let fx = fixture();
        let (store, _) = bound(&fx.path);
        Self {
            _fx: fx,
            store,
            clock: 100,
            events: 0,
            invitations: 0,
        }
    }

    fn now(&self) -> UnixTime {
        at(self.clock)
    }

    fn tick(&mut self, secs: u64) {
        self.clock += secs;
    }

    fn event(&mut self) -> EventId {
        self.events += 1;
        let mut bytes = [0xee; 32];
        bytes[..4].copy_from_slice(&self.events.to_be_bytes());
        EventId::from_bytes(bytes)
    }

    fn admin_mutation(&mut self, operation: &str, body: &str) -> Mutation {
        let event = self.event();
        Mutation::new(event, admin(), self.now())
            .with_operation_id(op(operation))
            .with_request_sha256(Sha256Digest::of(body.as_bytes()))
    }

    fn issue(&mut self, subject: DidNostr, pod: PodData) -> Result<InvitationId, InvitationError> {
        self.invitations += 1;
        let id = InvitationId::from_bytes([self.invitations; 16]);
        let name = format!("issue-{}", self.invitations);
        let mutation = self.admin_mutation(&name, &name);
        let new = NewInvitation {
            id,
            subject,
            expires_at: at(self.clock + DAY),
            pod_data: pod,
            workspace: stratum_store::WorkspaceEvidence::Absent,
        };
        self.store
            .issue_invitation(&mutation, &new, |_| ok())
            .map(|_| id)
    }

    fn admission(id: InvitationId, subject: DidNostr, max: u32, pod: PodData) -> Admission {
        Admission {
            invitation: id,
            pod_url: format!("{ORIGIN}/pods/{}/", subject.to_hex()),
            operation_id: op(&format!("admission-{id}")),
            max_tenants: max,
            intake: Intake::Open,
            pod_data: pod,
            workspace: stratum_store::WorkspaceEvidence::Absent,
        }
    }

    fn redeem_with(
        &mut self,
        event: EventId,
        subject: DidNostr,
        id: InvitationId,
        pod: PodData,
    ) -> Result<Redemption, RedeemError> {
        let mutation = Mutation::new(event, subject, self.now())
            .with_request_sha256(Sha256Digest::of(id.as_bytes()));
        self.store
            .redeem(&mutation, &Self::admission(id, subject, 8, pod), |_| ok())
    }

    fn redeem(
        &mut self,
        subject: DidNostr,
        id: InvitationId,
        pod: PodData,
    ) -> Result<Redemption, RedeemError> {
        let event = self.event();
        self.redeem_with(event, subject, id, pod)
    }

    fn provision(&mut self, subject: DidNostr) {
        let member = self.member(subject);
        self.store
            .mark_provisioned(subject, member.operation_id(), self.now())
            .expect("provisioned");
    }

    fn confirm_with(
        &mut self,
        event: EventId,
        subject: DidNostr,
    ) -> Result<Confirmation, MemberError> {
        let member = self.member(subject);
        let mutation =
            Mutation::new(event, subject, self.now()).with_request_sha256(Sha256Digest::of(b"ok"));
        self.store
            .confirm_member(&mutation, member.operation_id(), |_| ok())
    }

    /// Admits `subject` and leaves it `provisioned`.
    fn provisioned(&mut self, subject: DidNostr) -> Member {
        let id = self.issue(subject, PodData::Absent).expect("issue");
        self.redeem(subject, id, PodData::Absent).expect("redeem");
        self.provision(subject);
        self.member(subject)
    }

    /// Admits `subject` and leaves it `active`.
    fn active(&mut self, subject: DidNostr) -> Member {
        self.provisioned(subject);
        let event = self.event();
        self.confirm_with(event, subject).expect("confirm");
        self.member(subject)
    }

    fn member(&self, subject: DidNostr) -> Member {
        self.store
            .member(subject)
            .expect("read")
            .expect("member exists")
    }

    fn suspend(
        &mut self,
        subject: DidNostr,
        operation: &str,
    ) -> Result<Outcome<Member>, MemberError> {
        let mutation = self.admin_mutation(operation, operation);
        self.store.suspend_member(&mutation, subject, |_| ok())
    }

    fn resume(
        &mut self,
        subject: DidNostr,
        operation: &str,
    ) -> Result<Outcome<Member>, MemberError> {
        let mutation = self.admin_mutation(operation, operation);
        self.store.resume_member(&mutation, subject, |_| ok())
    }

    fn archive(
        &mut self,
        subject: DidNostr,
        operation: &str,
        reference: u8,
    ) -> Result<Outcome<Member>, MemberError> {
        let member = self.member(subject);
        let mutation = self.admin_mutation(operation, operation);
        let archive = NewArchive {
            reference: EventId::from_bytes([reference; 32]),
            generation: member.generation(),
            suspension: member.suspension(),
        };
        self.store
            .record_archive(&mutation, subject, &archive, |_| ok())
    }

    fn remove(
        &mut self,
        subject: DidNostr,
        operation: &str,
        archive: ArchivePolicy,
        grace: Duration,
    ) -> Result<Outcome<Member>, MemberError> {
        let mutation = self.admin_mutation(operation, operation);
        self.store
            .remove_member(&mutation, subject, &Removal { archive, grace }, |_| ok())
    }

    fn cancel(
        &mut self,
        subject: DidNostr,
        operation: &str,
        grace: Duration,
    ) -> Result<Outcome<Member>, MemberError> {
        let mutation = self.admin_mutation(operation, operation);
        self.store
            .cancel_member(&mutation, subject, grace, |_| ok())
    }

    /// Suspends then removes `subject` with the archive waived.
    fn removed(&mut self, subject: DidNostr, grace: Duration) -> Member {
        let tag = &subject.to_hex()[..8];
        self.suspend(subject, &format!("s-{tag}")).expect("suspend");
        self.remove(subject, &format!("r-{tag}"), ArchivePolicy::Waived, grace)
            .expect("remove");
        self.member(subject)
    }

    fn last_audit(&self) -> AuditEntry {
        let tail = self.store.verify_audit().expect("chain");
        self.store
            .audit_entries(tail.sequence(), 1)
            .expect("entries")
            .pop()
            .expect("last record")
    }

    fn audit_actions(&self) -> Vec<String> {
        self.store
            .audit_entries(0, 10_000)
            .expect("entries")
            .iter()
            .map(|entry| entry.record().action().to_owned())
            .collect()
    }
}

fn ok() -> StoredResponse {
    StoredResponse::new(200, b"{}".to_vec())
}

fn tenant(byte: u8) -> DidNostr {
    did(byte)
}

fn detail(entry: &AuditEntry, key: &str) -> Option<String> {
    entry.record().detail().get(key).cloned()
}

fn fresh(outcome: Outcome<Member>) -> Member {
    match outcome {
        Outcome::Fresh { value, .. } => value,
        other => panic!("expected a fresh outcome, got {other:?}"),
    }
}

/// E3a.1: suspend moves `provisioned` and `active` to `suspended`, raises
/// the suspension number and audits actor, target, generation, suspension
/// and operation; every other source state is refused and changes nothing.
#[test]
fn e3a_1_suspend_from_every_state() {
    let mut node = Node::new();
    let provisioned = tenant(20);
    let active = tenant(21);
    node.provisioned(provisioned);
    node.active(active);

    for (subject, from) in [(provisioned, "provisioned"), (active, "active")] {
        node.tick(1);
        let member = fresh(
            node.suspend(subject, &format!("susp-{from}"))
                .expect("suspend"),
        );
        assert_eq!(member.state(), MemberState::Suspended, "{from}: suspended");
        assert_eq!(member.suspension(), 1, "{from}: first suspension");
        assert_eq!(
            member.suspended_from().map(MemberState::as_str),
            Some(from),
            "{from}: remembered"
        );
        assert_eq!(member.suspended_at(), Some(node.now()), "{from}: time");
        let entry = node.last_audit();
        assert_eq!(
            entry.record().action(),
            action::MEMBER_SUSPENDED,
            "{from}: action"
        );
        assert_eq!(
            entry.record().actor(),
            Actor::Principal(admin()),
            "{from}: actor"
        );
        assert_eq!(
            detail(&entry, "target"),
            Some(subject.to_string()),
            "{from}: target"
        );
        assert_eq!(
            detail(&entry, "generation").as_deref(),
            Some("1"),
            "{from}: generation"
        );
        assert_eq!(
            detail(&entry, "suspension").as_deref(),
            Some("1"),
            "{from}: suspension"
        );
        assert_eq!(
            detail(&entry, "operation_id"),
            Some(format!("susp-{from}")),
            "{from}: operation"
        );
        assert_eq!(
            detail(&entry, "from").as_deref(),
            Some(from),
            "{from}: prior state"
        );
        assert!(detail(&entry, "event_id").is_some(), "{from}: event");
    }

    // Refused from reserved, suspended, cancelled and removed.
    let reserved = tenant(22);
    let id = node.issue(reserved, PodData::Absent).expect("issue");
    node.redeem(reserved, id, PodData::Absent).expect("redeem");
    let cancelled = tenant(23);
    let id = node.issue(cancelled, PodData::Absent).expect("issue");
    node.redeem(cancelled, id, PodData::Absent).expect("redeem");
    node.cancel(cancelled, "cancel-23", Duration::ZERO)
        .expect("cancel");
    let removed = tenant(24);
    node.active(removed);
    node.removed(removed, Duration::ZERO);
    for (subject, from) in [
        (reserved, MemberState::Reserved),
        (provisioned, MemberState::Suspended),
        (cancelled, MemberState::Cancelled),
        (removed, MemberState::Removed),
    ] {
        let before = node.member(subject);
        let len = audit_len(&node.store);
        let refused = node.suspend(subject, &format!("refused-{from}"));
        assert_eq!(
            refused,
            Err(MemberError::InvalidTransition { from }),
            "{from}"
        );
        assert_eq!(node.member(subject), before, "{from}: unchanged");
        assert_eq!(audit_len(&node.store), len, "{from}: nothing audited");
    }
    assert_eq!(
        node.suspend(tenant(40), "nobody"),
        Err(MemberError::UnknownMember),
        "unknown member"
    );
}

/// E3a.7: resume returns each member to the state it remembered, discards
/// the archive claim, and keeps the suspension number, so the next
/// suspension gets the next number.
#[test]
fn e3a_7_resume_returns_to_the_remembered_state() {
    let mut node = Node::new();
    for (subject, expected) in [
        (tenant(20), MemberState::Provisioned),
        (tenant(21), MemberState::Active),
    ] {
        if expected == MemberState::Active {
            node.active(subject);
        } else {
            node.provisioned(subject);
        }
        let tag = &subject.to_hex()[..8];
        node.suspend(subject, &format!("s1-{tag}"))
            .expect("suspend");
        node.archive(subject, &format!("a1-{tag}"), 9)
            .expect("archive");
        assert!(
            node.member(subject).archive().is_some(),
            "{expected}: claim held"
        );
        let member = fresh(node.resume(subject, &format!("r1-{tag}")).expect("resume"));
        assert_eq!(member.state(), expected, "back to {expected}");
        assert_eq!(
            member.suspended_from(),
            None,
            "{expected}: nothing remembered"
        );
        assert_eq!(
            member.suspended_at(),
            None,
            "{expected}: no suspension time"
        );
        assert_eq!(member.archive(), None, "{expected}: claim discarded");
        assert_eq!(member.suspension(), 1, "{expected}: number kept");
        let entry = node.last_audit();
        assert_eq!(entry.record().action(), action::MEMBER_RESUMED, "action");
        assert_eq!(
            detail(&entry, "archive_discarded"),
            Some("09".repeat(32)),
            "{expected}: discarded claim audited"
        );
        assert_eq!(
            detail(&entry, "outcome"),
            Some(expected.to_string()),
            "outcome"
        );
        let again = fresh(
            node.suspend(subject, &format!("s2-{tag}"))
                .expect("suspend again"),
        );
        assert_eq!(again.suspension(), 2, "{expected}: second suspension");
    }
    for state_member in [tenant(20), tenant(21)] {
        node.resume(state_member, &format!("r2-{}", &state_member.to_hex()[..8]))
            .expect("resume");
    }
    assert!(
        matches!(
            node.resume(tenant(20), "r3"),
            Err(MemberError::InvalidTransition {
                from: MemberState::Provisioned
            })
        ),
        "resume is only from suspended"
    );
}

/// E3a.17: an archive counts only for the suspension it was taken in:
/// archive, resume, suspend, remove is refused; archive then remove in one
/// suspension is accepted; a waiver is recorded and audited.
#[test]
#[expect(clippy::too_many_lines, reason = "one scenario walked end to end")]
fn e3a_17_remove_requires_an_archive_of_this_suspension() {
    let mut node = Node::new();
    let b = tenant(20);
    node.active(b);
    node.suspend(b, "s1").expect("suspend");
    node.archive(b, "a1", 7).expect("archive");
    node.resume(b, "r1").expect("resume");
    node.suspend(b, "s2").expect("suspend again");
    let len = audit_len(&node.store);
    assert_eq!(
        node.remove(b, "rm1", ArchivePolicy::Required, DEFAULT_REMOVAL_GRACE),
        Err(MemberError::ArchiveRequired),
        "an archive of an earlier suspension does not count"
    );
    assert_eq!(audit_len(&node.store), len, "nothing audited");

    // An archive recorded against another suspension number is refused.
    let mutation = node.admin_mutation("a-stale", "a-stale");
    let stale = NewArchive {
        reference: EventId::from_bytes([8; 32]),
        generation: 1,
        suspension: 1,
    };
    assert_eq!(
        node.store.record_archive(&mutation, b, &stale, |_| ok()),
        Err(MemberError::ArchiveMismatch {
            generation: 1,
            suspension: 1
        }),
        "stale archive"
    );

    node.archive(b, "a2", 6).expect("archive this suspension");
    let entry = node.last_audit();
    assert_eq!(entry.record().action(), action::MEMBER_ARCHIVED, "archived");
    assert_eq!(
        detail(&entry, "archive"),
        Some("06".repeat(32)),
        "reference"
    );
    assert_eq!(
        detail(&entry, "suspension").as_deref(),
        Some("2"),
        "suspension"
    );
    node.tick(10);
    let removed = fresh(
        node.remove(
            b,
            "rm2",
            ArchivePolicy::Required,
            Duration::from_secs(5 * DAY),
        )
        .expect("remove"),
    );
    assert_eq!(removed.state(), MemberState::Removed, "removed");
    assert_eq!(
        removed.removal(),
        Some(RemovalBasis::Archive(EventId::from_bytes([6; 32]))),
        "basis"
    );
    assert_eq!(
        removed.removal().map(RemovalBasis::to_wire),
        Some(RemovalArchive::Archive(EventId::from_bytes([6; 32]))),
        "wire form"
    );
    assert_eq!(removed.removed_at(), Some(node.now()), "removal time");
    assert_eq!(
        removed.purge_not_before(),
        Some(at(node.clock + 5 * DAY)),
        "grace fixed at removal"
    );
    let entry = node.last_audit();
    assert_eq!(entry.record().action(), action::MEMBER_REMOVED, "action");
    assert_eq!(
        detail(&entry, "archive"),
        Some("06".repeat(32)),
        "archive audited"
    );

    // A waiver.
    let c = tenant(21);
    node.active(c);
    node.suspend(c, "s-c").expect("suspend");
    let waived = fresh(
        node.remove(c, "rm-c", ArchivePolicy::Waived, Duration::ZERO)
            .expect("remove"),
    );
    assert_eq!(
        waived.removal(),
        Some(RemovalBasis::Waived { by: admin() }),
        "waiver"
    );
    assert_eq!(
        waived.purge_not_before(),
        Some(at(node.clock + MIN_PURGE_GRACE.as_secs())),
        "the 120 s floor"
    );
    let entry = node.last_audit();
    assert_eq!(
        detail(&entry, "archive").as_deref(),
        Some("waived"),
        "waived"
    );
    assert_eq!(
        detail(&entry, "waived_by"),
        Some(admin().to_string()),
        "who waived"
    );

    // Remove only from suspended.
    let d = tenant(22);
    node.active(d);
    assert_eq!(
        node.remove(d, "rm-d", ArchivePolicy::Waived, Duration::ZERO),
        Err(MemberError::InvalidTransition {
            from: MemberState::Active
        }),
        "an active member is suspended first"
    );
}

/// E3a.17, E3a.20 (D30): removal and cancellation revoke every unredeemed
/// invitation for that key, and nobody else's.
#[test]
fn removal_and_cancellation_revoke_unredeemed_invitations() {
    let mut node = Node::new();
    let b = tenant(20);
    let bystander = tenant(30);
    node.active(b);
    let spare = node
        .issue(b, PodData::Absent)
        .expect("a spare invitation for b");
    let theirs = node
        .issue(bystander, PodData::Absent)
        .expect("someone else's");
    node.removed(b, Duration::ZERO);
    let at_now = node.now();
    let state = |node: &Node, id| {
        node.store
            .invitation(id)
            .expect("read")
            .expect("exists")
            .state(at_now)
    };
    assert_eq!(
        state(&node, spare),
        InvitationState::Revoked,
        "b's spare revoked"
    );
    assert_eq!(
        state(&node, theirs),
        InvitationState::Issued,
        "bystander's kept"
    );
    assert_eq!(
        detail(&node.last_audit(), "invitations_revoked"),
        Some(spare.to_string()),
        "listed in the removal record"
    );

    let c = tenant(21);
    let first = node.issue(c, PodData::Absent).expect("issue");
    let second = node.issue(c, PodData::Absent).expect("issue another");
    node.redeem(c, first, PodData::Absent).expect("redeem");
    node.tick(1);
    let cancelled = fresh(
        node.cancel(c, "cancel-c", Duration::from_secs(DAY))
            .expect("cancel"),
    );
    assert_eq!(
        cancelled.purge_not_before(),
        Some(at(node.clock + DAY)),
        "cancellation fixes the grace too"
    );
    assert_eq!(
        state(&node, second),
        InvitationState::Revoked,
        "c's other invitation revoked"
    );
    // D30: the revoked generation-1 invitation cannot admit generation 2.
    assert_eq!(
        node.redeem(c, second, PodData::Absent),
        Err(RedeemError::Revoked),
        "revoked"
    );
}

/// E3a.20: a generation-1 invitation that was somehow left issued still
/// cannot admit generation 2; the invitation records its generation.
#[test]
fn e3a_20_an_invitation_admits_only_its_generation() {
    let mut node = Node::new();
    let b = tenant(20);
    node.active(b);
    let old = node
        .issue(b, PodData::Absent)
        .expect("issued at generation 1");
    assert_eq!(
        node.store
            .invitation(old)
            .expect("read")
            .expect("exists")
            .generation(),
        1,
        "records generation 1"
    );
    node.removed(b, Duration::ZERO);
    // Undo the revocation directly, to show the generation check alone holds.
    raw(node.store.path())
        .execute(
            "UPDATE invitation SET state = 'issued', closed_at = NULL WHERE id = ?1",
            [&old.as_bytes()[..]],
        )
        .expect("un-revoke");
    assert_eq!(
        node.redeem(b, old, PodData::Absent),
        Err(RedeemError::WrongGeneration {
            invited: 1,
            expected: 2
        }),
        "generation 1 does not admit generation 2"
    );
    let new = node
        .issue(b, PodData::Absent)
        .expect("issue for generation 2");
    assert_eq!(
        node.store
            .invitation(new)
            .expect("read")
            .expect("exists")
            .generation(),
        2,
        "records generation 2"
    );
}

/// E3a.20: pod data present refuses issue and redemption for a returning
/// key; once absent, the key rejoins under the next generation with every
/// per-generation field cleared, and the audit records both generations.
#[test]
#[expect(clippy::too_many_lines, reason = "one scenario walked end to end")]
fn e3a_20_readmission_after_purge() {
    let mut node = Node::new();
    let b = tenant(20);
    node.active(b);
    node.store
        .record_measurement(
            b,
            &Measurement::new(1, 999, node.now(), Duration::from_millis(3)),
            QuotaState::Over,
        )
        .expect("measure");
    let removed = node.removed(b, Duration::ZERO);
    assert_eq!(removed.generation(), 1, "generation 1");

    let len = audit_len(&node.store);
    assert_eq!(
        node.issue(b, PodData::Present),
        Err(InvitationError::PodDataPresent),
        "issue refused while pod data exists"
    );
    assert_eq!(audit_len(&node.store), len, "refusal audits nothing");
    let id = node.issue(b, PodData::Absent).expect("issue once purged");
    // Data appeared between issue and redemption.
    assert_eq!(
        node.redeem(b, id, PodData::Present),
        Err(RedeemError::PodDataPresent),
        "redemption refused while pod data exists"
    );
    assert_eq!(
        node.store
            .invitation(id)
            .expect("read")
            .expect("exists")
            .state(node.now()),
        InvitationState::Issued,
        "the refusal consumed nothing"
    );
    node.tick(5);
    let Redemption::Admitted { member, .. } = node.redeem(b, id, PodData::Absent).expect("rejoin")
    else {
        panic!("admitted");
    };
    assert_eq!(member.state(), MemberState::Reserved, "reserved");
    assert_eq!(member.generation(), 2, "next generation");
    assert_eq!(member.suspension(), 0, "suspension number reset");
    assert_eq!(member.reserved_at(), node.now(), "new reservation time");
    assert_eq!(member.invitation(), id, "new invitation");
    assert_eq!(
        (
            member.provisioned_at(),
            member.activated_at(),
            member.removed_at(),
            member.purge_not_before(),
            member.removal(),
            member.archive(),
            member.measurement(),
            member.over_quota(),
            member.purge(),
        ),
        (
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            false,
            PurgeProgress::NotStarted
        ),
        "per-generation fields cleared"
    );
    let entry = node.last_audit();
    assert_eq!(
        entry.record().action(),
        action::MEMBER_RESERVED,
        "reserved record"
    );
    assert_eq!(
        detail(&entry, "generation").as_deref(),
        Some("2"),
        "new generation"
    );
    assert_eq!(
        detail(&entry, "previous_generation").as_deref(),
        Some("1"),
        "old generation"
    );
    assert_eq!(
        detail(&entry, "previous_state").as_deref(),
        Some("removed"),
        "old state"
    );

    // A cancelled key that never had pod data is admitted without a purge.
    let c = tenant(21);
    let first = node.issue(c, PodData::Absent).expect("issue");
    node.redeem(c, first, PodData::Absent).expect("redeem");
    node.cancel(c, "cancel-c", DEFAULT_REMOVAL_GRACE)
        .expect("cancel");
    let again = node.issue(c, PodData::Absent).expect("issue again");
    assert!(
        matches!(
            node.redeem(c, again, PodData::Absent),
            Ok(Redemption::Admitted { ref member, .. }) if member.generation() == 2
        ),
        "cancelled key rejoins under generation 2"
    );
}

/// E3a.20, E3a.25 (D31): an operation ID is bound to its action, its member,
/// the member's generation and the request body; any other reuse is a
/// conflict, and a resend returns the stored response.
#[test]
fn e3a_25_operation_ids_are_bound_to_action_member_generation_and_body() {
    let mut node = Node::new();
    let a = tenant(20);
    let b = tenant(21);
    node.active(a);
    node.active(b);

    let first = node.admin_mutation("op-1", "body");
    let stored = StoredResponse::new(200, b"{\"suspended\":1}".to_vec());
    let outcome = node
        .store
        .suspend_member(&first, a, |_| stored.clone())
        .expect("suspend");
    assert!(!outcome.is_replayed(), "fresh");

    // A re-signed resend: same operation, member, generation and body.
    let resend = node.admin_mutation("op-1", "body");
    let again = node
        .store
        .suspend_member(&resend, a, |_| unreachable!("a resend does not execute"))
        .expect("resend");
    assert_eq!(again, Outcome::Replayed(stored), "stored response returned");

    let other_member = node.admin_mutation("op-1", "body");
    assert!(
        matches!(
            node.store.suspend_member(&other_member, b, |_| ok()),
            Err(MemberError::OperationConflict(_))
        ),
        "another member"
    );
    let other_action = node.admin_mutation("op-1", "body");
    assert!(
        matches!(
            node.store.resume_member(&other_action, a, |_| ok()),
            Err(MemberError::OperationConflict(_))
        ),
        "another action"
    );
    let other_body = node.admin_mutation("op-1", "another body");
    assert!(
        matches!(
            node.store.suspend_member(&other_body, a, |_| ok()),
            Err(MemberError::OperationConflict(_))
        ),
        "another body"
    );

    // Another generation of the same key.
    node.remove(a, "rm-a", ArchivePolicy::Waived, Duration::ZERO)
        .expect("remove");
    let id = node.issue(a, PodData::Absent).expect("issue");
    node.redeem(a, id, PodData::Absent).expect("rejoin");
    node.provision(a);
    assert_eq!(node.member(a).generation(), 2, "generation 2");
    let old_operation = node.admin_mutation("op-1", "body");
    assert!(
        matches!(
            node.store.suspend_member(&old_operation, a, |_| ok()),
            Err(MemberError::OperationConflict(_))
        ),
        "an operation ID from generation 1 reused in generation 2"
    );
    assert_eq!(
        node.member(a).state(),
        MemberState::Provisioned,
        "nothing changed"
    );
}

/// E3a.3 (D07): `redeem` and `confirm` by a suspended key are refused before
/// any stored response is looked up, even for the exact original event.
#[test]
fn e3a_3_admission_routes_refuse_a_suspended_key_before_replay() {
    let mut node = Node::new();
    let b = tenant(20);
    let id = node.issue(b, PodData::Absent).expect("issue");
    let redeem_event = node.event();
    node.redeem_with(redeem_event, b, id, PodData::Absent)
        .expect("redeem");
    node.provision(b);
    let confirm_event = node.event();
    node.confirm_with(confirm_event, b).expect("confirm");

    // Before suspension, the same events replay their stored responses.
    assert!(
        matches!(
            node.redeem_with(redeem_event, b, id, PodData::Absent),
            Ok(Redemption::Replayed(_))
        ),
        "redeem replays"
    );
    assert!(
        matches!(
            node.confirm_with(confirm_event, b),
            Ok(Confirmation::Replayed(_))
        ),
        "confirm replays"
    );
    node.suspend(b, "s").expect("suspend");
    assert_eq!(
        node.redeem_with(redeem_event, b, id, PodData::Absent),
        Err(RedeemError::Suspended),
        "redeem refused before the stored response"
    );
    assert_eq!(
        node.confirm_with(confirm_event, b),
        Err(MemberError::Suspended),
        "confirm refused before the stored response"
    );
    let fresh_event = node.event();
    assert_eq!(
        node.confirm_with(fresh_event, b),
        Err(MemberError::Suspended),
        "a fresh confirm too"
    );
}

/// E3a.10: a suspended member holds its slot; a removed one does not; the
/// store's count agrees with `holds_slot` for every state.
#[test]
fn e3a_10_capacity_over_every_state() {
    let mut node = Node::new();
    // One member in each state.
    let reserved = tenant(20);
    let id = node.issue(reserved, PodData::Absent).expect("issue");
    node.redeem(reserved, id, PodData::Absent).expect("redeem");
    node.provisioned(tenant(21));
    node.active(tenant(22));
    let cancelled = tenant(23);
    let id = node.issue(cancelled, PodData::Absent).expect("issue");
    node.redeem(cancelled, id, PodData::Absent).expect("redeem");
    node.cancel(cancelled, "c", Duration::ZERO).expect("cancel");
    let suspended = tenant(24);
    node.active(suspended);
    node.suspend(suspended, "s").expect("suspend");
    let removed = tenant(25);
    node.active(removed);
    node.removed(removed, Duration::ZERO);

    let members = node.store.members().expect("members");
    let states: Vec<MemberState> = members.iter().map(Member::state).collect();
    for state in MemberState::ALL {
        assert!(states.contains(&state), "fixture has a {state} member");
    }
    let counted = members.iter().filter(|m| m.state().holds_slot()).count();
    assert_eq!(
        node.store.slots_used().expect("count"),
        u64::try_from(counted).expect("small"),
        "the SQL count and the Rust rule agree"
    );
    assert_eq!(counted, 4, "reserved, provisioned, active, suspended");

    // Full at 4: suspending does not free a slot; removing does.
    let newcomer = tenant(30);
    let invite = node.issue(newcomer, PodData::Absent).expect("issue");
    let full = |node: &mut Node| {
        let event = node.event();
        let mutation =
            Mutation::new(event, newcomer, node.now()).with_request_sha256(Sha256Digest::of(b"n"));
        node.store.redeem(
            &mutation,
            &Node::admission(invite, newcomer, 4, PodData::Absent),
            |_| ok(),
        )
    };
    node.suspend(tenant(22), "s-22").expect("suspend another");
    assert_eq!(
        full(&mut node),
        Err(RedeemError::CapacityExhausted { max: 4 }),
        "a suspension frees nothing"
    );
    node.remove(tenant(22), "rm-22", ArchivePolicy::Waived, Duration::ZERO)
        .expect("remove");
    assert!(
        matches!(full(&mut node), Ok(Redemption::Admitted { .. })),
        "a removal frees a slot"
    );
}

/// E3a.10 (D37): a re-admission and another redemption race for the last
/// slot from two handles; exactly one wins.
#[test]
fn e3a_10_readmission_races_another_redemption_for_the_last_slot() {
    for round in 0..30u8 {
        let mut node = Node::new();
        let returning = tenant(20);
        let newcomer = tenant(21);
        node.active(tenant(22));
        node.active(returning);
        node.removed(returning, Duration::ZERO);
        let back = node.issue(returning, PodData::Absent).expect("issue");
        let new = node.issue(newcomer, PodData::Absent).expect("issue");
        let path = node.store.path().to_path_buf();
        let now = node.now();
        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = [(returning, back, 0xa1u8), (newcomer, new, 0xa2u8)]
            .into_iter()
            .map(|(subject, id, tag)| {
                let barrier = Arc::clone(&barrier);
                let path = path.clone();
                std::thread::spawn(move || {
                    let mut store = Store::open(&path).expect("second handle");
                    let mutation = Mutation::new(EventId::from_bytes([tag; 32]), subject, now)
                        .with_request_sha256(Sha256Digest::of(&[tag]));
                    barrier.wait();
                    store.redeem(
                        &mutation,
                        &Node::admission(id, subject, 2, PodData::Absent),
                        |_| ok(),
                    )
                })
            })
            .collect();
        let results: Vec<Result<Redemption, RedeemError>> = handles
            .into_iter()
            .map(|h| h.join().expect("thread"))
            .collect();
        let admitted = results
            .iter()
            .filter(|r| matches!(r, Ok(Redemption::Admitted { .. })))
            .count();
        let refused = results
            .iter()
            .filter(|r| matches!(r, Err(RedeemError::CapacityExhausted { max: 2 })))
            .count();
        assert_eq!(
            (admitted, refused),
            (1, 1),
            "round {round}: one winner: {results:?}"
        );
        assert_eq!(
            node.store.slots_used().expect("count"),
            2,
            "round {round}: full"
        );
    }
}

/// E3a.18: purge is refused for any state but removed or cancelled, before
/// the grace, and with the clock behind the audit chain; it audits begun
/// and done, can be resumed, and names its basis.
#[test]
#[expect(clippy::too_many_lines, reason = "one scenario walked end to end")]
fn e3a_18_purge_rules_and_resumption() {
    let mut node = Node::new();
    let b = tenant(20);
    node.active(b);
    assert_eq!(
        node.store.begin_purge(b, node.now(), Actor::Operator),
        Err(PurgeError::NotPurgeable {
            state: MemberState::Active
        }),
        "active"
    );
    node.suspend(b, "s").expect("suspend");
    assert_eq!(
        node.store.begin_purge(b, node.now(), Actor::Operator),
        Err(PurgeError::NotPurgeable {
            state: MemberState::Suspended
        }),
        "suspended"
    );
    node.archive(b, "a", 4).expect("archive");
    node.remove(b, "rm", ArchivePolicy::Required, Duration::from_secs(DAY))
        .expect("remove");
    let not_before = node.member(b).purge_not_before().expect("set");
    let len = audit_len(&node.store);
    assert_eq!(
        node.store
            .begin_purge(b, at(node.clock + DAY - 1), Actor::Operator),
        Err(PurgeError::GraceNotElapsed { not_before }),
        "before the grace"
    );
    assert_eq!(
        node.store.begin_purge(b, at(1), Actor::Operator),
        Err(PurgeError::GraceNotElapsed { not_before }),
        "a clock far behind is refused by the grace first"
    );
    assert_eq!(audit_len(&node.store), len, "refusals audit nothing");

    // The clock behind the last audit record.
    let later = node.clock + 2 * DAY;
    node.store
        .append_audit(
            at(later),
            Actor::Operator,
            "test.marker",
            &stratum_store::AuditDetail::new(),
        )
        .expect("marker");
    assert!(
        matches!(
            node.store
                .begin_purge(b, at(node.clock + DAY + 1), Actor::Operator),
            Err(PurgeError::ClockBehindAudit { .. })
        ),
        "clock behind the audit chain"
    );

    let when = at(later + 1);
    let PurgeStart::Begun(ticket) = node
        .store
        .begin_purge(b, when, Actor::Operator)
        .expect("begin")
    else {
        panic!("begun");
    };
    assert_eq!(ticket.did(), b, "ticket key");
    assert_eq!(ticket.generation(), 1, "ticket generation");
    assert_eq!(
        ticket.basis(),
        PurgeBasis::Archive(EventId::from_bytes([4; 32])),
        "basis printed before deleting"
    );
    let entry = node.last_audit();
    assert_eq!(entry.record().action(), action::PURGE_BEGUN, "begun");
    assert_eq!(entry.record().actor(), Actor::Operator, "operator");
    assert_eq!(
        detail(&entry, "archive"),
        Some("04".repeat(32)),
        "archive named"
    );
    assert_eq!(
        node.member(b).purge(),
        PurgeProgress::Begun { at: when },
        "progress"
    );

    // Killed after begun: a second run resumes without a second record.
    let len = audit_len(&node.store);
    assert_eq!(
        node.store.begin_purge(b, at(later + 2), Actor::Operator),
        Ok(PurgeStart::Resumed(ticket)),
        "resumed"
    );
    assert_eq!(audit_len(&node.store), len, "no second purge.begun");
    assert_eq!(
        node.store
            .finish_purge(b, 2, at(later + 3), Actor::Operator),
        Err(PurgeError::GenerationMismatch),
        "wrong generation"
    );
    let done = node
        .store
        .finish_purge(b, 1, at(later + 3), Actor::Operator)
        .expect("done");
    assert_eq!(
        done.purge(),
        PurgeProgress::Done {
            begun_at: when,
            done_at: at(later + 3)
        },
        "done"
    );
    assert_eq!(
        node.last_audit().record().action(),
        action::PURGE_DONE,
        "audited"
    );
    let len = audit_len(&node.store);
    node.store
        .finish_purge(b, 1, at(later + 4), Actor::Operator)
        .expect("finishing twice is harmless");
    assert_eq!(audit_len(&node.store), len, "no second purge.done");

    // A waived removal and a cancellation name their basis too.
    let c = tenant(21);
    node.clock = later + 10;
    node.active(c);
    node.removed(c, Duration::ZERO);
    let d = tenant(22);
    let id = node.issue(d, PodData::Absent).expect("issue");
    node.redeem(d, id, PodData::Absent).expect("redeem");
    node.cancel(d, "c-d", Duration::ZERO).expect("cancel");
    let purge_at = at(node.clock + 120);
    assert_eq!(
        node.store.finish_purge(c, 1, purge_at, Actor::Operator),
        Err(PurgeError::NotBegun),
        "finish needs begin"
    );
    assert_eq!(
        node.store
            .begin_purge(c, purge_at, Actor::Operator)
            .expect("begin")
            .ticket()
            .basis(),
        PurgeBasis::Waived { by: admin() },
        "waived"
    );
    assert_eq!(
        node.store
            .begin_purge(d, purge_at, Actor::Operator)
            .expect("begin")
            .ticket()
            .basis(),
        PurgeBasis::Cancelled,
        "cancelled"
    );
}

/// E3a.21: a measurement for another generation, or an older one, changes
/// nothing; a change of the flag is audited and reported; the flag
/// survives a reopen.
#[test]
fn e3a_21_measurements_and_the_quota_flag() {
    let mut node = Node::new();
    let b = tenant(20);
    node.active(b);
    let measure = |node: &mut Node, generation, bytes, at_secs, quota| {
        node.store.record_measurement(
            b,
            &Measurement::new(generation, bytes, at(at_secs), Duration::from_millis(40)),
            quota,
        )
    };
    let t = node.clock;
    let len = audit_len(&node.store);
    let first = measure(&mut node, 1, 10, t + 1, QuotaState::Within).expect("measure");
    assert!(
        matches!(first, QuotaUpdate::Unchanged(_)),
        "within, unchanged: {first:?}"
    );
    assert_eq!(
        audit_len(&node.store),
        len,
        "an unchanged flag is not audited"
    );
    let stored = node.member(b).measurement().expect("stored");
    assert_eq!(
        (
            stored.generation(),
            stored.pod_bytes(),
            stored.measured_at(),
            stored.duration()
        ),
        (1, 10, at(t + 1), Duration::from_millis(40)),
        "measurement stored"
    );

    let over = measure(&mut node, 1, 500, t + 2, QuotaState::Over).expect("measure");
    assert!(
        matches!(over, QuotaUpdate::Changed(ref m) if m.over_quota()),
        "set: {over:?}"
    );
    let entry = node.last_audit();
    assert_eq!(
        entry.record().action(),
        action::MEMBER_QUOTA_CHANGED,
        "audited"
    );
    assert_eq!(entry.record().actor(), Actor::System, "system");
    assert_eq!(
        detail(&entry, "outcome").as_deref(),
        Some("over_quota"),
        "outcome"
    );
    assert_eq!(
        detail(&entry, "generation").as_deref(),
        Some("1"),
        "generation"
    );

    // Stale: another generation, or completed before the stored one.
    let before = node.member(b);
    let len = audit_len(&node.store);
    for stale in [
        measure(&mut node, 2, 0, t + 3, QuotaState::Within),
        measure(&mut node, 1, 0, t + 1, QuotaState::Within),
    ] {
        assert!(
            matches!(stale, Ok(QuotaUpdate::Stale(_))),
            "stale: {stale:?}"
        );
    }
    assert_eq!(node.member(b), before, "nothing written");
    assert_eq!(audit_len(&node.store), len, "nothing audited");

    // A restart keeps the flag.
    let path = node.store.path().to_path_buf();
    let reopened = Store::open(&path).expect("reopen");
    assert!(
        reopened
            .member(b)
            .expect("read")
            .expect("exists")
            .over_quota(),
        "kept"
    );

    let cleared = measure(&mut node, 1, 5, t + 4, QuotaState::Within).expect("measure");
    assert!(
        matches!(cleared, QuotaUpdate::Changed(ref m) if !m.over_quota()),
        "cleared"
    );
    assert_eq!(
        detail(&node.last_audit(), "outcome").as_deref(),
        Some("within_quota"),
        "clear audited"
    );
    assert_eq!(
        node.store.record_measurement(
            tenant(40),
            &Measurement::new(1, 0, at(t), Duration::ZERO),
            QuotaState::Within
        ),
        Err(MemberError::UnknownMember),
        "unknown member"
    );
}

/// E3a.19: provisioning acts on no suspended or removed member.
#[test]
fn e3a_19_provisioning_refuses_suspended_and_removed_members() {
    let mut node = Node::new();
    let suspended = tenant(20);
    let removed = tenant(21);
    node.active(suspended);
    node.suspend(suspended, "s").expect("suspend");
    node.active(removed);
    node.removed(removed, Duration::ZERO);
    for (subject, from) in [
        (suspended, MemberState::Suspended),
        (removed, MemberState::Removed),
    ] {
        let member = node.member(subject);
        assert_eq!(
            node.store
                .mark_provisioned(subject, member.operation_id(), node.now()),
            Err(MemberError::InvalidTransition { from }),
            "{from}: mark_provisioned"
        );
        assert_eq!(
            node.store.record_provision_failure(subject, "boom"),
            Err(MemberError::InvalidTransition { from }),
            "{from}: provision failure"
        );
        let mutation = node.admin_mutation(&format!("repair-{from}"), "repair");
        assert_eq!(
            node.store.repair_member(&mutation, subject, |_| ok()),
            Err(MemberError::InvalidTransition { from }),
            "{from}: repair"
        );
    }
}

/// E3a.1, D36: every membership audit record names the generation.
#[test]
fn every_membership_record_names_the_generation() {
    let mut node = Node::new();
    let b = tenant(20);
    node.active(b);
    let mutation = node.admin_mutation("repair", "repair");
    node.store
        .repair_member(&mutation, b, |_| ok())
        .expect("repair");
    node.suspend(b, "s").expect("suspend");
    node.archive(b, "a", 1).expect("archive");
    node.resume(b, "r").expect("resume");
    node.suspend(b, "s2").expect("suspend");
    node.remove(b, "rm", ArchivePolicy::Waived, Duration::ZERO)
        .expect("remove");
    let c = tenant(21);
    let id = node.issue(c, PodData::Absent).expect("issue");
    node.redeem(c, id, PodData::Absent).expect("redeem");
    node.cancel(c, "c", Duration::ZERO).expect("cancel");
    let entries = node.store.audit_entries(0, 10_000).expect("entries");
    // Review R53: every act, in order, with its actor, target, generation
    // and operation ID, not only the presence of a `generation` key.
    let seen = membership_acts(&entries);
    let expected = expected_membership_acts(b, c);
    assert_eq!(seen, expected, "every membership act and its fields");
    for entry in &entries {
        let name = entry.record().action();
        if name.starts_with("member.") || name.starts_with("invitation.") {
            assert_eq!(entry.record().generation(), Some(1), "{name}: decoded");
        }
    }
    assert!(
        node.audit_actions().len() > seen.len(),
        "other records exist too"
    );
}

/// One membership act as the audit shows it: action, actor, target,
/// generation (`"1"`, `"other"` or `"missing"`) and operation ID.
type Act = (String, Actor, String, &'static str, String);

/// The membership records in `entries`, in order, as [`Act`]s.
fn membership_acts(entries: &[AuditEntry]) -> Vec<Act> {
    entries
        .iter()
        .filter(|entry| {
            let name = entry.record().action();
            name.starts_with("member.") || name.starts_with("invitation.")
        })
        .map(|entry| {
            let record = entry.record();
            let field = |key: &str| record.detail().get(key).cloned().unwrap_or_default();
            let generation = match record.detail().get("generation").map(String::as_str) {
                Some("1") => "1",
                Some(_) => "other",
                None => "missing",
            };
            (
                record.action().to_owned(),
                record.actor(),
                field("target"),
                generation,
                field("operation_id"),
            )
        })
        .collect()
}

/// The acts `every_membership_record_names_the_generation` performs, for
/// members `b` and `c`.
fn expected_membership_acts(b: DidNostr, c: DidNostr) -> Vec<Act> {
    let admission = |id: u8| format!("admission-{}", InvitationId::from_bytes([id; 16]));
    let invitation = |id: u8| InvitationId::from_bytes([id; 16]).to_string();
    let a = Actor::Principal(admin());
    let by_admin = |name: &str, target: DidNostr, operation: &str| {
        (
            name.to_owned(),
            a,
            target.to_string(),
            "1",
            operation.to_owned(),
        )
    };
    vec![
        (
            action::INVITATION_ISSUED.to_owned(),
            a,
            invitation(1),
            "1",
            "issue-1".to_owned(),
        ),
        (
            action::MEMBER_RESERVED.to_owned(),
            Actor::Principal(b),
            b.to_string(),
            "1",
            admission(1),
        ),
        (
            action::MEMBER_PROVISIONED.to_owned(),
            Actor::System,
            b.to_string(),
            "1",
            admission(1),
        ),
        (
            action::MEMBER_ACTIVATED.to_owned(),
            Actor::Principal(b),
            b.to_string(),
            "1",
            admission(1),
        ),
        by_admin(action::MEMBER_REPAIRED, b, "repair"),
        by_admin(action::MEMBER_SUSPENDED, b, "s"),
        by_admin(action::MEMBER_ARCHIVED, b, "a"),
        by_admin(action::MEMBER_RESUMED, b, "r"),
        by_admin(action::MEMBER_SUSPENDED, b, "s2"),
        by_admin(action::MEMBER_REMOVED, b, "rm"),
        (
            action::INVITATION_ISSUED.to_owned(),
            a,
            invitation(2),
            "1",
            "issue-2".to_owned(),
        ),
        (
            action::MEMBER_RESERVED.to_owned(),
            Actor::Principal(c),
            c.to_string(),
            "1",
            admission(2),
        ),
        by_admin(action::MEMBER_CANCELLED, c, "c"),
    ]
}

/// Review R07 (E3a.20, E3a.25): an invitation's operation ID is bound to
/// the generation it admits. A resend within the generation is answered
/// from the stored response; the same operation ID and body once the key
/// has left and would be admitted under the next generation is a conflict,
/// not the first invitation's response.
#[test]
fn r07_an_invitation_operation_id_is_bound_to_its_generation() {
    let mut node = Node::new();
    let k = tenant(30);
    let issue = |node: &mut Node, id: u8| {
        let mutation = node.admin_mutation("invite-k", "invite-k");
        let new = NewInvitation {
            id: InvitationId::from_bytes([id; 16]),
            subject: k,
            expires_at: at(node.clock + DAY),
            pod_data: PodData::Absent,
            workspace: stratum_store::WorkspaceEvidence::Absent,
        };
        node.store
            .issue_invitation(&mutation, &new, |_| StoredResponse::new(200, vec![id]))
    };
    let first = issue(&mut node, 0x51).expect("issue");
    assert!(!first.is_replayed(), "fresh");
    assert_eq!(
        issue(&mut node, 0x52)
            .expect("resend")
            .into_response()
            .body(),
        [0x51],
        "a resend before redemption is the stored response"
    );
    node.redeem(k, InvitationId::from_bytes([0x51; 16]), PodData::Absent)
        .expect("redeem");
    assert_eq!(
        issue(&mut node, 0x53)
            .expect("resend")
            .into_response()
            .body(),
        [0x51],
        "a resend while generation 1 holds the key is the stored response"
    );
    node.cancel(k, "cancel-k", Duration::ZERO).expect("cancel");
    let audit_before = audit_len(&node.store);
    assert!(
        matches!(
            issue(&mut node, 0x54),
            Err(InvitationError::OperationConflict(_))
        ),
        "the generation 1 operation ID for generation 2 is a conflict"
    );
    assert_eq!(audit_len(&node.store), audit_before, "nothing written");
    assert_eq!(
        node.store
            .invitation(InvitationId::from_bytes([0x54; 16]))
            .expect("read"),
        None,
        "no invitation issued"
    );
    // A new operation ID issues the generation 2 invitation.
    let id = node.issue(k, PodData::Absent).expect("a new operation");
    assert_eq!(
        node.store
            .invitation(id)
            .expect("read")
            .expect("issued")
            .generation(),
        2,
        "admits generation 2"
    );
}

/// Review R26 (E3a.21): a measurement of 2^63 bytes or more still lands;
/// the stored size is clamped to the largest the column holds, the audit
/// record keeps the measured size, and the `over_quota` flag is set.
#[test]
fn r26_a_measurement_beyond_the_column_still_sets_the_flag() {
    let mut node = Node::new();
    let b = tenant(31);
    node.active(b);
    let update = node
        .store
        .record_measurement(
            b,
            &Measurement::new(1, u64::MAX, node.now(), Duration::from_millis(5)),
            QuotaState::Over,
        )
        .expect("recorded");
    let QuotaUpdate::Changed(member) = update else {
        panic!("flag changed: {update:?}");
    };
    assert!(member.over_quota(), "over quota");
    assert_eq!(
        member.measurement().map(|m| m.pod_bytes()),
        Some(i64::MAX.unsigned_abs()),
        "clamped in the column"
    );
    assert_eq!(
        detail(&node.last_audit(), "pod_bytes").as_deref(),
        Some(u64::MAX.to_string().as_str()),
        "the audit record keeps the measured size"
    );
}

/// The single-member read carries everything the member view shows.
#[test]
fn the_member_read_carries_the_view() {
    let mut node = Node::new();
    let b = tenant(20);
    node.active(b);
    node.store
        .record_measurement(
            b,
            &Measurement::new(1, 4096, node.now(), Duration::from_millis(12)),
            QuotaState::Within,
        )
        .expect("measure");
    node.tick(1);
    node.suspend(b, "s").expect("suspend");
    node.archive(b, "a", 2).expect("archive");
    let member = node.member(b);
    assert_eq!(member.state(), MemberState::Suspended, "state");
    assert_eq!(
        (member.generation(), member.suspension()),
        (1, 1),
        "numbers"
    );
    assert_eq!(member.suspended_at(), Some(node.now()), "suspended at");
    let claim = member.archive().expect("claim");
    assert_eq!(
        (
            claim.reference(),
            claim.generation(),
            claim.suspension(),
            claim.recorded_at()
        ),
        (EventId::from_bytes([2; 32]), 1, 1, node.now()),
        "archive claim"
    );
    let measurement = member.measurement().expect("measurement");
    assert_eq!(measurement.pod_bytes(), 4096, "bytes");
    assert_eq!(
        measurement.duration(),
        Duration::from_millis(12),
        "duration"
    );
    assert!(!member.over_quota(), "within");
}

/// The removal grace the store uses without a configured one is the
/// configuration's default.
#[test]
fn the_default_grace_is_the_configuration_default() {
    let doc = stratum_node_config::ConfigDocument::parse("schema_version = 1\n").expect("minimal");
    assert_eq!(
        DEFAULT_REMOVAL_GRACE,
        doc.config().removal_grace(),
        "store and config defaults agree"
    );
    assert_eq!(MIN_PURGE_GRACE, Duration::from_secs(120), "the floor");
}

/// E3a.25: a route that works before it calls the store (archive) can
/// answer a re-signed resend from the stored response first, even after
/// the member has moved on, and the lookup writes nothing.
#[test]
fn e3a_25_a_resend_is_answered_before_the_work() {
    let mut node = Node::new();
    let b = tenant(20);
    node.active(b);
    node.suspend(b, "s").expect("suspend");
    let stored = StoredResponse::new(200, b"{\"manifest\":\"m\"}".to_vec());
    let first = node.admin_mutation("archive-1", "archive body");
    let archive = NewArchive {
        reference: EventId::from_bytes([5; 32]),
        generation: 1,
        suspension: 1,
    };
    node.store
        .record_archive(&first, b, &archive, |_| stored.clone())
        .expect("archive");
    node.resume(b, "r").expect("resume");

    let replays = |node: &Node| -> i64 {
        raw(node.store.path())
            .query_row("SELECT count(*) FROM request", [], |row| row.get(0))
            .expect("count")
    };
    let before = replays(&node);
    let resend = node.admin_mutation("archive-1", "archive body");
    assert_eq!(
        node.store
            .member_operation_response(&resend, b, action::MEMBER_ARCHIVED)
            .expect("lookup"),
        Some(stored.clone()),
        "a re-signed resend gets the stored response although b was resumed"
    );
    assert_eq!(
        node.store
            .member_operation_response(&first, b, action::MEMBER_ARCHIVED)
            .expect("lookup"),
        Some(stored),
        "the original event too"
    );
    assert_eq!(replays(&node), before, "the lookup writes nothing");

    let other_body = node.admin_mutation("archive-1", "another body");
    assert!(
        matches!(
            node.store
                .member_operation_response(&other_body, b, action::MEMBER_ARCHIVED),
            Err(MemberError::OperationConflict(_))
        ),
        "another body"
    );
    let other_action = node.admin_mutation("archive-1", "archive body");
    assert!(
        matches!(
            node.store
                .member_operation_response(&other_action, b, action::MEMBER_REMOVED),
            Err(MemberError::OperationConflict(_))
        ),
        "another action"
    );
    let unused = node.admin_mutation("archive-2", "archive body");
    assert_eq!(
        node.store
            .member_operation_response(&unused, b, action::MEMBER_ARCHIVED)
            .expect("lookup"),
        None,
        "an unused operation ID"
    );

    // Another generation of the key: the same operation is a conflict.
    node.suspend(b, "s2").expect("suspend");
    node.remove(b, "rm", ArchivePolicy::Waived, Duration::ZERO)
        .expect("remove");
    let id = node.issue(b, PodData::Absent).expect("issue");
    node.redeem(b, id, PodData::Absent).expect("rejoin");
    let later = node.admin_mutation("archive-1", "archive body");
    assert!(
        matches!(
            node.store
                .member_operation_response(&later, b, action::MEMBER_ARCHIVED),
            Err(MemberError::OperationConflict(_))
        ),
        "another generation"
    );
}
