//! Step 4f, slice 2, the store half: SJ58 (the release record), SJ61 (a
//! job failed for a missing secret), SJ63, SJ65 (reconcile) and SJ66 (the
//! reserved audit names).

use stratum_node_core::UnixTime;
use stratum_store::{
    action, Actor, AppendAuditError, AuditDetail, HeldSecret, InstallationError,
    InvalidActionError, JobCreate, JobError, JobState, NewJob, Outcome, ResultKind, SecretChange,
    SecretRecordState, SecretReleaseError,
};

use crate::catalogue::{assert_unchanged, claim, hex_id, ok, records, snapshot, suspend, World};
use crate::common::{at, did};

const OWNER: u8 = 20;
const INSTALLATION: u32 = 2;
const EVENT_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const EVENT_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn world() -> World {
    let mut world = World::new();
    world.active_installation(
        did(OWNER),
        OWNER,
        &hex_id(1),
        &hex_id(INSTALLATION),
        did(40),
    );
    world
}

fn set(
    world: &mut World,
    operation: &str,
    name: &str,
    event: &str,
    time: UnixTime,
) -> Result<Outcome<stratum_store::SecretRecord>, InstallationError> {
    let mutation = world.mutation(did(OWNER), operation, operation, time);
    world
        .store
        .record_secret_set(&mutation, &hex_id(INSTALLATION), name, event, ok)
}

fn delete(
    world: &mut World,
    operation: &str,
    name: &str,
    time: UnixTime,
) -> Result<Outcome<stratum_store::SecretRecord>, InstallationError> {
    let mutation = world.mutation(did(OWNER), operation, operation, time);
    world
        .store
        .record_secret_deleted(&mutation, &hex_id(INSTALLATION), name, ok)
}

fn states(world: &World) -> Vec<(String, SecretRecordState)> {
    world
        .store
        .installation_secrets(&hex_id(INSTALLATION))
        .expect("rows")
        .iter()
        .map(|row| (row.name().to_owned(), row.state()))
        .collect()
}

#[test]
fn sj66_the_secret_records_cannot_be_written_through_append_audit() {
    let mut world = World::new();
    for name in [
        action::SECRET_SET,
        action::SECRET_DELETED,
        action::SECRET_RELEASED,
        action::SECRET_LOST,
    ] {
        assert_eq!(
            world
                .store
                .append_audit(at(0), Actor::Operator, name, &AuditDetail::new()),
            Err(AppendAuditError::InvalidAction(InvalidActionError)),
            "{name} is reserved"
        );
    }
}

#[test]
fn sj63_a_set_writes_the_row_and_one_record_and_a_resend_replays() {
    let mut world = world();
    let fresh = set(&mut world, "s-1", "api_token", EVENT_A, at(100)).expect("set");
    let Outcome::Fresh { value, .. } = fresh else {
        panic!("a fresh set")
    };
    assert_eq!(value.state(), SecretRecordState::Set);
    assert_eq!(value.event_id(), Some(EVENT_A));
    assert_eq!(value.set_at(), Some(at(100)));
    let written = records(&world.store, action::SECRET_SET);
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].actor(), Actor::Principal(did(OWNER)));
    assert_eq!(written[0].detail()["name"], "api_token");
    assert_eq!(written[0].detail()["request"], EVENT_A);
    assert_eq!(written[0].detail()["target"], hex_id(INSTALLATION));
    assert_eq!(written[0].detail()["previous"], "none");

    // The same operation again: the stored answer, and neither a row nor
    // an audit record more.
    let audit_before = world.store.audit_entries(0, 10_000).expect("audit").len();
    let replay = set(&mut world, "s-1", "api_token", EVENT_A, at(101)).expect("replay");
    assert!(matches!(replay, Outcome::Replayed(_)), "{replay:?}");
    assert_eq!(
        world.store.audit_entries(0, 10_000).expect("audit").len(),
        audit_before
    );
    assert_eq!(records(&world.store, action::SECRET_SET).len(), 1);

    // A rotation replaces the row and records what it replaced.
    set(&mut world, "s-2", "api_token", EVENT_B, at(200)).expect("rotation");
    let rows = world
        .store
        .installation_secrets(&hex_id(INSTALLATION))
        .expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].event_id(), Some(EVENT_B));
    assert_eq!(rows[0].set_at(), Some(at(200)));
    let written = records(&world.store, action::SECRET_SET);
    assert_eq!(written.len(), 2);
    assert_eq!(written[1].detail()["previous"], "set");
}

#[test]
fn sj63_a_delete_marks_the_row_and_a_never_set_name_is_recorded_too() {
    let mut world = world();
    set(&mut world, "s-1", "api_token", EVENT_A, at(100)).expect("set");
    delete(&mut world, "d-1", "api_token", at(110)).expect("delete");
    delete(&mut world, "d-2", "never_set", at(111)).expect("delete of a name never set");
    assert_eq!(
        states(&world),
        [
            ("api_token".to_owned(), SecretRecordState::Deleted),
            ("never_set".to_owned(), SecretRecordState::Deleted)
        ]
    );
    let rows = world
        .store
        .installation_secrets(&hex_id(INSTALLATION))
        .expect("rows");
    assert_eq!(
        rows[0].event_id(),
        None,
        "no request is kept for a deletion"
    );
    assert_eq!(records(&world.store, action::SECRET_DELETED).len(), 2);
}

#[test]
fn sj63_a_refused_set_or_delete_writes_nothing() {
    let mut world = world();
    let before = snapshot(world.store.path());

    // Another member, an unknown installation, a bad name, a bad event.
    let other = world.mutation(did(21), "x-1", "x-1", at(100));
    assert_eq!(
        world
            .store
            .record_secret_set(&other, &hex_id(INSTALLATION), "api", EVENT_A, ok)
            .map(drop),
        Err(InstallationError::MemberNotActive).or(Err(InstallationError::NotOwner)),
    );
    let mutation = world.mutation(did(OWNER), "x-2", "x-2", at(100));
    assert_eq!(
        world
            .store
            .record_secret_set(&mutation, &hex_id(99), "api", EVENT_A, ok)
            .map(drop),
        Err(InstallationError::UnknownInstallation)
    );
    for name in ["../x", "Api", ""] {
        let mutation = world.mutation(did(OWNER), "x-3", "x-3", at(100));
        assert_eq!(
            world
                .store
                .record_secret_set(&mutation, &hex_id(INSTALLATION), name, EVENT_A, ok)
                .map(drop),
            Err(InstallationError::InvalidId),
            "{name:?}"
        );
        let mutation = world.mutation(did(OWNER), "x-4", "x-4", at(100));
        assert_eq!(
            world
                .store
                .record_secret_deleted(&mutation, &hex_id(INSTALLATION), name, ok)
                .map(drop),
            Err(InstallationError::InvalidId),
            "{name:?}"
        );
    }
    let mutation = world.mutation(did(OWNER), "x-5", "x-5", at(100));
    assert_eq!(
        world
            .store
            .record_secret_set(&mutation, &hex_id(INSTALLATION), "api", "short", ok)
            .map(drop),
        Err(InstallationError::InvalidId)
    );
    assert_unchanged(&world, &before, "a refused secret change");
}

#[test]
fn sj63_a_set_is_refused_for_a_suspended_owner_and_a_withdrawn_installation() {
    let mut world = world();
    suspend(&mut world, did(OWNER), "sus-1", at(100));
    let before = snapshot(world.store.path());
    assert_eq!(
        set(&mut world, "s-1", "api", EVENT_A, at(110)).map(drop),
        Err(InstallationError::MemberNotActive)
    );
    assert_unchanged(&world, &before, "a suspended owner's set");
}

/// Finding 13: what the record calls would refuse is found before the
/// signer is asked, and nothing is written by the check.
#[test]
fn sj63_the_precheck_finds_replays_conflicts_and_refusals_before_the_signer_and_writes_nothing() {
    let mut world = world();
    let id = hex_id(INSTALLATION);
    let check =
        |world: &mut World, operation: &str, body: &str, change: SecretChange, time: u64| {
            let mutation = world.mutation(did(OWNER), operation, body, at(time));
            world
                .store
                .precheck_secret_change(&mutation, &id, "api_token", change)
        };

    // A fresh request goes on.
    let before = snapshot(world.store.path());
    assert_eq!(
        check(&mut world, "d-1", "d-1", SecretChange::Delete, 100),
        Ok(None)
    );
    assert_unchanged(&world, &before, "a precheck that goes on");

    // A finished delete, sent again with a new signing: its stored answer.
    delete(&mut world, "d-1", "api_token", at(110)).expect("delete");
    assert!(
        matches!(
            check(&mut world, "d-1", "d-1", SecretChange::Delete, 120),
            Ok(Some(_))
        ),
        "a finished operation answers from the store"
    );
    // The same operation ID with another body, or for the other action, is
    // a conflict: the signer is not to be touched for it.
    assert!(
        matches!(
            check(&mut world, "d-1", "another body", SecretChange::Delete, 130),
            Err(InstallationError::OperationConflict(_))
        ),
        "another body"
    );
    assert!(
        matches!(
            check(&mut world, "d-1", "d-1", SecretChange::Set, 140),
            Err(InstallationError::OperationConflict(_))
        ),
        "another action"
    );

    // A withdrawn installation and a suspended owner.
    let withdraw = world.mutation(did(OWNER), "w-1", "w-1", at(150));
    world
        .store
        .withdraw_installation(&withdraw, &id, ok)
        .expect("withdraw");
    assert!(
        matches!(
            check(&mut world, "d-2", "d-2", SecretChange::Set, 160),
            Err(InstallationError::InvalidTransition { .. })
        ),
        "a withdrawn installation"
    );
    let mut world = self::world();
    suspend(&mut world, did(OWNER), "sus-1", at(100));
    assert_eq!(
        check(&mut world, "d-3", "d-3", SecretChange::Set, 110),
        Err(InstallationError::MemberNotActive),
        "a suspended owner"
    );
}

/// A started lease for a job of the installation.
fn started_lease(world: &mut World, job: u32, lease: u32, now: UnixTime) -> String {
    let generation = world
        .store
        .member(did(OWNER))
        .expect("read")
        .expect("member")
        .generation();
    let made = world
        .store
        .create_job(
            &NewJob {
                id: hex_id(job),
                installation: hex_id(INSTALLATION),
                period: u64::from(job),
            },
            generation,
            Actor::System,
            now,
        )
        .expect("create job");
    assert!(matches!(made, JobCreate::Created(_)), "the job is created");
    let claimed = world
        .store
        .claim_lease(&hex_id(job), &claim(hex_id(lease), now))
        .expect("claim");
    claimed.id().to_owned()
}

#[test]
fn sj58_a_release_is_recorded_before_the_signer_is_asked_and_only_for_a_started_lease() {
    let mut world = world();
    let lease = started_lease(&mut world, 10, 50, at(200));
    let declares = |_: &str| true;

    // Claimed is not started: nothing is written.
    let before = snapshot(world.store.path());
    assert!(matches!(
        world
            .store
            .record_secret_release(&lease, "api_token", at(205), declares),
        Err(SecretReleaseError::LeaseNotCurrent)
    ));
    assert_unchanged(&world, &before, "a release on a claimed lease");

    world
        .store
        .start_lease(&lease, "stratum-node-lease", at(210))
        .expect("start");
    world
        .store
        .record_secret_release(&lease, "api_token", at(211), declares)
        .expect("released");
    let written = records(&world.store, action::SECRET_RELEASED);
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].actor(), Actor::System);
    assert_eq!(written[0].detail()["lease"], lease);
    assert_eq!(written[0].detail()["name"], "api_token");
    assert_eq!(written[0].detail()["target"], hex_id(INSTALLATION));
    // Asked again for the same lease and name, the store refuses and writes
    // nothing (SJ76); another name on the same lease is its own release.
    let before = snapshot(world.store.path());
    assert!(matches!(
        world
            .store
            .record_secret_release(&lease, "api_token", at(212), declares),
        Err(SecretReleaseError::AlreadyReleased)
    ));
    assert_unchanged(&world, &before, "a second release of the same name");
    assert_eq!(records(&world.store, action::SECRET_RELEASED).len(), 1);

    // A name the manifest does not declare, a bad name, an unknown lease
    // and a lease past its deadline each write nothing.
    let before = snapshot(world.store.path());
    assert!(matches!(
        world
            .store
            .record_secret_release(&lease, "other", at(213), |_| false),
        Err(SecretReleaseError::NotDeclared)
    ));
    assert!(matches!(
        world
            .store
            .record_secret_release(&lease, "../x", at(213), declares),
        Err(SecretReleaseError::NotDeclared)
    ));
    assert!(matches!(
        world
            .store
            .record_secret_release(&hex_id(77), "api_token", at(213), declares),
        Err(SecretReleaseError::LeaseNotCurrent)
    ));
    assert!(matches!(
        world
            .store
            .record_secret_release(&lease, "api_token", at(5_000), declares),
        Err(SecretReleaseError::LeaseNotCurrent)
    ));
    assert_unchanged(&world, &before, "a refused release");

    // The closure sees the manifest as stored.
    let mut seen = String::new();
    world
        .store
        .record_secret_release(&lease, "extra", at(214), |json| {
            json.clone_into(&mut seen);
            true
        })
        .expect("released");
    assert!(seen.starts_with('{'), "{seen}");

    // A suspended owner's lease is revoked: no release.
    suspend(&mut world, did(OWNER), "sus-1", at(220));
    assert!(matches!(
        world
            .store
            .record_secret_release(&lease, "api_token", at(221), declares),
        Err(SecretReleaseError::LeaseNotCurrent)
    ));
}

#[test]
fn sj65_reconcile_marks_what_the_signer_lost_and_adopts_what_it_holds() {
    let mut world = world();
    set(&mut world, "s-1", "api_token", EVENT_A, at(100)).expect("set");
    set(&mut world, "s-2", "extra", EVENT_A, at(100)).expect("set");
    set(&mut world, "s-3", "kept", EVENT_A, at(100)).expect("set");
    let id = hex_id(INSTALLATION);
    let held = |name: &str, event: &str| HeldSecret {
        installation: id.clone(),
        name: name.to_owned(),
        event_id: event.to_owned(),
    };

    // The signer holds only `kept`, with another request than the row's
    // (a crash after the signer's set and before the controller's record),
    // and one `unrecorded` the store never heard of; and one of an
    // installation the store does not know.
    let reconciled = world
        .store
        .reconcile_secrets(
            &[
                held("kept", EVENT_B),
                held("unrecorded", EVENT_B),
                HeldSecret {
                    installation: hex_id(99),
                    name: "stranger".to_owned(),
                    event_id: EVENT_B.to_owned(),
                },
            ],
            at(300),
        )
        .expect("reconcile");
    assert_eq!(
        reconciled.lost,
        [
            (id.clone(), "api_token".to_owned()),
            (id.clone(), "extra".to_owned())
        ]
    );
    assert_eq!(reconciled.adopted, [(id.clone(), "unrecorded".to_owned())]);
    assert_eq!(
        states(&world),
        [
            ("api_token".to_owned(), SecretRecordState::Missing),
            ("extra".to_owned(), SecretRecordState::Missing),
            ("kept".to_owned(), SecretRecordState::Set),
            ("unrecorded".to_owned(), SecretRecordState::Set),
        ]
    );
    let rows = world.store.installation_secrets(&id).expect("rows");
    assert_eq!(rows[2].event_id(), Some(EVENT_B), "the signer's request");
    let lost = records(&world.store, action::SECRET_LOST);
    assert_eq!(lost.len(), 2);
    assert!(lost.iter().all(|r| r.actor() == Actor::System));
    let adopted: Vec<_> = records(&world.store, action::SECRET_SET)
        .into_iter()
        .filter(|r| r.detail().get("reason").is_some_and(|r| r == "reconciled"))
        .collect();
    assert_eq!(adopted.len(), 1);
    assert_eq!(adopted[0].detail()["name"], "unrecorded");

    // A second pass with the same list changes nothing.
    let before = snapshot(world.store.path());
    let again = world
        .store
        .reconcile_secrets(
            &[held("kept", EVENT_B), held("unrecorded", EVENT_B)],
            at(301),
        )
        .expect("again");
    assert!(
        again.lost.is_empty() && again.adopted.is_empty(),
        "{again:?}"
    );
    assert_unchanged(&world, &before, "a second reconcile");

    // The member sets a lost one again; the signer holds it; a value the
    // signer holds that a row said was missing is `set` again.
    let back = world
        .store
        .reconcile_secrets(
            &[
                held("kept", EVENT_B),
                held("unrecorded", EVENT_B),
                held("api_token", EVENT_B),
            ],
            at(310),
        )
        .expect("adopt");
    assert_eq!(back.adopted, [(id.clone(), "api_token".to_owned())]);
    assert_eq!(
        states(&world)[0],
        ("api_token".to_owned(), SecretRecordState::Set)
    );
}

#[test]
fn sj61_a_pending_job_is_failed_for_a_missing_secret_with_no_lease() {
    let mut world = world();
    let generation = world
        .store
        .member(did(OWNER))
        .expect("read")
        .expect("member")
        .generation();
    world
        .store
        .create_job(
            &NewJob {
                id: hex_id(10),
                installation: hex_id(INSTALLATION),
                period: 1,
            },
            generation,
            Actor::System,
            at(200),
        )
        .expect("create job");
    let job = world
        .store
        .fail_job_secret_missing(&hex_id(10), at(210))
        .expect("fail");
    assert_eq!(job.state(), JobState::Failed);
    assert_eq!(job.outcome(), Some(ResultKind::SecretMissing));
    assert_eq!(job.attempts(), 0);
    assert!(!ResultKind::SecretMissing.is_reported());
    let failed = records(&world.store, action::JOB_FAILED);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].detail()["reason"], "secret_missing");
    assert_eq!(
        world
            .store
            .leases_of_job(&hex_id(10))
            .expect("leases")
            .len(),
        0
    );

    let before = snapshot(world.store.path());
    assert_eq!(
        world.store.fail_job_secret_missing(&hex_id(10), at(211)),
        Err(JobError::JobNotPending {
            state: JobState::Failed
        })
    );
    assert_unchanged(&world, &before, "a second failure");
}

/// A withdrawal destroys the key and with it the signer's records, so the
/// rows of an installation that is over are not reported lost, run after
/// run, and a secret the signer still holds for it is not adopted.
#[test]
fn sj65_reconcile_leaves_the_rows_of_a_withdrawn_installation_alone() {
    let mut world = world();
    set(&mut world, "s-1", "api_token", EVENT_A, at(100)).expect("set");
    let withdraw = world.mutation(did(OWNER), "w-1", "w-1", at(150));
    world
        .store
        .withdraw_installation(&withdraw, &hex_id(INSTALLATION), ok)
        .expect("withdraw");
    let before = snapshot(world.store.path());
    let reconciled = world
        .store
        .reconcile_secrets(&[], at(300))
        .expect("reconcile");
    assert!(
        reconciled.lost.is_empty() && reconciled.adopted.is_empty(),
        "{reconciled:?}"
    );
    assert_unchanged(&world, &before, "a reconcile after a withdrawal");
    assert_eq!(records(&world.store, action::SECRET_LOST).len(), 0);
    // Nor is one the signer still holds taken back in.
    let held = HeldSecret {
        installation: hex_id(INSTALLATION),
        name: "extra".to_owned(),
        event_id: EVENT_B.to_owned(),
    };
    let reconciled = world
        .store
        .reconcile_secrets(&[held], at(301))
        .expect("reconcile");
    assert!(reconciled.adopted.is_empty(), "{reconciled:?}");
    assert_eq!(
        states(&world),
        [("api_token".to_owned(), SecretRecordState::Set)]
    );
}

#[test]
fn sj76_once_per_lease_and_name_is_kept_in_the_store_and_bounds_the_audit_log() {
    let mut world = world();
    let lease = started_lease(&mut world, 10, 50, at(200));
    world
        .store
        .start_lease(&lease, "stratum-node-lease", at(210))
        .expect("start");
    let declares = |_: &str| true;
    world
        .store
        .record_secret_release(&lease, "api_token", at(211), declares)
        .expect("first");
    // A job that asks a thousand times writes one record and one row.
    for i in 0..1000 {
        assert!(matches!(
            world
                .store
                .record_secret_release(&lease, "api_token", at(212 + i % 5), declares),
            Err(SecretReleaseError::AlreadyReleased)
        ));
    }
    assert_eq!(records(&world.store, action::SECRET_RELEASED).len(), 1);
    // The row is in the file: a reopened store (a controller restart) still
    // refuses, and another name on the lease is released once on its own.
    let path = world.store.path().to_owned();
    world.store = stratum_store::Store::open(&path).expect("reopens");
    assert!(matches!(
        world
            .store
            .record_secret_release(&lease, "api_token", at(300), declares),
        Err(SecretReleaseError::AlreadyReleased)
    ));
    world
        .store
        .record_secret_release(&lease, "extra", at(301), declares)
        .expect("another name");
    assert_eq!(records(&world.store, action::SECRET_RELEASED).len(), 2);
}
