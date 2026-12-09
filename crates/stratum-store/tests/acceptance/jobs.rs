//! Step 3b-2 store: jobs and leases (E3b.18, E3b.19, E3b.20, E3b.30
//! store half, contract "Restore").
//!
//! The controller drives the clock; these tests pass every time in. A
//! transition whose guard fails changes nothing in any table and writes no
//! audit record ([`snapshot`]).

use stratum_node_core::{DidNostr, UnixTime};
use stratum_store::{
    action, Actor, ExpiryCause, JobCreate, JobError, JobResult, JobState, LeaseState, NewJob,
    Outcome, ResultKind, ResultOutcome, Store, MAX_ATTEMPTS, MAX_RESULT_RESOURCE_BYTES,
};

use crate::catalogue::{
    assert_unchanged, claim, hex_id, ok, records, resume, snapshot, suspend, World,
};
use crate::common::{admin, at, did, raw};

const OWNER: u8 = 20;
const INSTALLATION: u32 = 2;

/// A world with one `active` installation of one approved application.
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

fn generation(store: &Store) -> u64 {
    store
        .member(did(OWNER))
        .expect("read")
        .expect("member")
        .generation()
}

fn new_job(id: u32, period: u64) -> NewJob {
    NewJob {
        id: hex_id(id),
        installation: hex_id(INSTALLATION),
        period,
    }
}

fn create(world: &mut World, id: u32, period: u64, now: UnixTime) -> JobCreate {
    let generation = generation(&world.store);
    world
        .store
        .create_job(&new_job(id, period), generation, Actor::System, now)
        .expect("create job")
}

/// A second `active` installation of the same owner and application.
///
/// Since Step 4f an installation never holds two current leases (SJ18), so
/// a test that needs two leases current at once puts the second job here.
/// The Step 3b tests that did so within one installation were moved to it:
/// what they check (the lease guards, the restore expiry, the outcome of a
/// revoked attempt) does not depend on the two jobs sharing an
/// installation.
const SECOND_INSTALLATION: u32 = 3;

fn second_installation(world: &mut World) {
    world.active_installation(
        did(OWNER),
        OWNER,
        &hex_id(1),
        &hex_id(SECOND_INSTALLATION),
        did(41),
    );
}

/// Creates job `id` for `period` of the second installation.
fn created_on_second(world: &mut World, id: u32, period: u64, now: UnixTime) {
    let generation = generation(&world.store);
    let made = world
        .store
        .create_job(
            &NewJob {
                id: hex_id(id),
                installation: hex_id(SECOND_INSTALLATION),
                period,
            },
            generation,
            Actor::System,
            now,
        )
        .expect("create job");
    assert!(
        matches!(made, JobCreate::Created(_)),
        "job {id} must be created"
    );
}

fn created(world: &mut World, id: u32, period: u64, now: UnixTime) {
    assert!(
        matches!(create(world, id, period, now), JobCreate::Created(_)),
        "job {id} must be created"
    );
}

/// The containers the fixture's manifest would grant with write access.
const WRITABLE: &[&str] = &["reports/"];

/// A resource in the owner's pod, inside the writable container.
fn in_reports(name: &str) -> String {
    format!("/pods/{}/reports/{name}", did(OWNER).to_hex())
}

fn created_result() -> JobResult {
    JobResult {
        outcome: ResultKind::Created,
        resource: Some(in_reports("x-1.json")),
        sha256: Some([3; 32]),
        length: Some(42),
    }
}

fn ack(job: &stratum_store::Job) -> Vec<u8> {
    format!("{{\"job\":\"{}\",\"state\":\"{}\"}}", job.id(), job.state()).into_bytes()
}

/// Claims and starts the next attempt of job `job` with lease `lease`.
fn launch(world: &mut World, job: u32, lease: u32, now: UnixTime) -> String {
    let claimed = world
        .store
        .claim_lease(&hex_id(job), &claim(hex_id(lease), now))
        .expect("claim");
    world
        .store
        .start_lease(claimed.id(), "stratum-node-lease", now)
        .expect("start");
    claimed.id().to_owned()
}

/// E3b.20: one job per (installation, period); a second create or `run`
/// for the period returns the existing job and writes nothing. (What the
/// scheduler does with earlier ended periods is Step 4f's, in
/// `schedules::sj40_…`: they are counted in one record, not skipped one
/// row each.)
#[test]
fn e3b_20_one_job_per_period() {
    let mut world = world();
    created(&mut world, 10, 5, at(200));
    let before = snapshot(world.store.path());
    let JobCreate::Existing(existing) = create(&mut world, 11, 5, at(201)) else {
        panic!("existing");
    };
    assert_eq!(existing.id(), hex_id(10));
    assert_unchanged(&world, &before, "a second create for one period");

    // The member's run for the same period returns the same job.
    let run = world.mutation(did(OWNER), "run-5", "5", at(202));
    let Outcome::Fresh { value, .. } = world
        .store
        .run_installation(&run, &new_job(12, 5), ok)
        .expect("run")
    else {
        panic!("fresh");
    };
    assert!(matches!(value, JobCreate::Existing(ref job) if job.id() == hex_id(10)));
    assert_eq!(records(&world.store, action::JOB_CREATED).len(), 1);
    let replay = world
        .store
        .run_installation(&run, &new_job(13, 6), ok)
        .expect("replay");
    assert!(replay.is_replayed());
    assert!(world.store.job(&hex_id(13)).expect("read").is_none());

    // Only the owner runs.
    let before = snapshot(world.store.path());
    let by_admin = world.mutation(admin(), "run-admin", "a", at(203));
    assert_eq!(
        world.store.run_installation(&by_admin, &new_job(14, 9), ok),
        Err(JobError::NotOwner)
    );
    assert_eq!(
        world.store.create_job(
            &new_job(15, 9),
            generation(&world.store) + 1,
            Actor::System,
            at(203)
        ),
        Err(JobError::GenerationMismatch)
    );
    assert_unchanged(&world, &before, "a refused run or create");
}

/// E3b.19 and E3b.30: each claim guard refuses with nothing written; the
/// claim reads member, installation, key, application and the
/// concurrency count in one transaction.
#[test]
fn e3b_19_claim_guards_write_nothing() {
    let mut world = world();
    second_installation(&mut world);
    created(&mut world, 10, 1, at(200));
    created_on_second(&mut world, 11, 2, at(200));

    let before = snapshot(world.store.path());
    let mut full = claim(hex_id(50), at(210));
    full.max_current = 0;
    assert_eq!(
        world.store.claim_lease(&hex_id(10), &full),
        Err(JobError::AtCapacity { current: 0 })
    );
    let mut past = claim(hex_id(50), at(210));
    past.deadline = at(210);
    assert_eq!(
        world.store.claim_lease(&hex_id(10), &past),
        Err(JobError::InvalidDeadline)
    );
    assert_eq!(
        world
            .store
            .claim_lease(&hex_id(10), &claim("NOT-HEX".to_owned(), at(210))),
        Err(JobError::InvalidId)
    );
    assert_eq!(
        world
            .store
            .claim_lease(&hex_id(99), &claim(hex_id(50), at(210))),
        Err(JobError::UnknownJob)
    );
    assert_unchanged(&world, &before, "a refused claim");

    let lease = world
        .store
        .claim_lease(&hex_id(10), &claim(hex_id(50), at(210)))
        .expect("claim");
    assert_eq!(lease.attempt(), 1);
    assert_eq!(lease.state(), LeaseState::Claimed);
    let claimed = records(&world.store, action::LEASE_CLAIMED).remove(0);
    assert_eq!(claimed.detail()["target"], hex_id(50));
    assert_eq!(
        claimed.detail()["generation"],
        generation(&world.store).to_string()
    );
    assert_eq!(claimed.actor(), Actor::System);

    let before = snapshot(world.store.path());
    assert_eq!(
        world
            .store
            .claim_lease(&hex_id(10), &claim(hex_id(51), at(211))),
        Err(JobError::JobNotPending {
            state: JobState::Running
        })
    );
    assert_eq!(
        world
            .store
            .claim_lease(&hex_id(11), &claim(hex_id(50), at(211))),
        Err(JobError::LeaseExists)
    );
    let mut one = claim(hex_id(51), at(211));
    one.max_current = 1;
    assert_eq!(
        world.store.claim_lease(&hex_id(11), &one),
        Err(JobError::AtCapacity { current: 1 })
    );
    assert_unchanged(&world, &before, "a refused second claim");

    // A suspended owner: nothing can be claimed.
    suspend(&mut world, did(OWNER), "suspend-1", at(220));
    resume(&mut world, did(OWNER), "resume-1", at(221));
    created(&mut world, 12, 3, at(222));
    suspend(&mut world, did(OWNER), "suspend-2", at(223));
    let before = snapshot(world.store.path());
    assert_eq!(
        world
            .store
            .claim_lease(&hex_id(12), &claim(hex_id(52), at(224))),
        Err(JobError::JobNotPending {
            state: JobState::Cancelled
        })
    );
    assert_unchanged(&world, &before, "a claim for a suspended owner");
}

/// E3b.19: a job whose key is disabled, or whose application is disabled,
/// is not claimed.
#[test]
fn e3b_19_claim_refuses_disabled_key_and_application() {
    let mut world = world();
    created(&mut world, 10, 1, at(200));
    let generation = generation(&world.store);
    world
        .store
        .disable_app_key(
            Actor::System,
            did(40),
            generation,
            stratum_store::KeyDisableReason::Restore,
            Some("restore-op"),
            at(205),
        )
        .expect("disable key");
    assert!(
        world
            .store
            .eligible_jobs(at(210), 10, 4)
            .expect("eligible")
            .is_empty(),
        "must be empty"
    );
    let before = snapshot(world.store.path());
    assert_eq!(
        world
            .store
            .claim_lease(&hex_id(10), &claim(hex_id(50), at(210))),
        Err(JobError::KeyNotEnabled)
    );
    assert_unchanged(&world, &before, "a claim with the key disabled");

    let mut world = World::new();
    world.active_installation(
        did(OWNER),
        OWNER,
        &hex_id(1),
        &hex_id(INSTALLATION),
        did(40),
    );
    // The application is disabled through a raw write so that the claim's
    // own check is what refuses (the store's disable would also cancel the
    // job first).
    created(&mut world, 10, 1, at(200));
    crate::common::raw(world.store.path())
        .execute("UPDATE application SET state = 'disabled'", [])
        .expect("raw disable");
    let before = snapshot(world.store.path());
    assert_eq!(
        world
            .store
            .claim_lease(&hex_id(10), &claim(hex_id(50), at(210))),
        Err(JobError::ApplicationDisabled)
    );
    assert_unchanged(&world, &before, "a claim with the application disabled");
}

/// E3b.19: three attempts at most; the next is eligible 30 s, then 120 s,
/// after the previous lease ended; an attempt counts at start; an exit
/// without a result requeues or fails in the same transaction.
#[test]
fn e3b_19_three_attempts_with_backoff() {
    let mut world = world();
    created(&mut world, 10, 1, at(200));

    let first = launch(&mut world, 10, 50, at(210));
    let job = world
        .store
        .end_lease_without_result(&first, Some(1), at(220))
        .expect("end 1");
    assert_eq!(job.state(), JobState::Pending);
    assert_eq!(job.attempts(), 1);
    assert_eq!(job.next_eligible_at(), Some(at(250)));
    assert_eq!(job.exit_code(), Some(1));
    assert!(
        world
            .store
            .eligible_jobs(at(249), 10, 4)
            .expect("eligible")
            .is_empty(),
        "must be empty"
    );

    let before = snapshot(world.store.path());
    assert_eq!(
        world
            .store
            .claim_lease(&hex_id(10), &claim(hex_id(51), at(249))),
        Err(JobError::NotYetEligible { at: at(250) })
    );
    assert_unchanged(&world, &before, "a claim before the retry delay");
    assert_eq!(
        world
            .store
            .eligible_jobs(at(250), 10, 4)
            .expect("eligible")
            .len(),
        1
    );

    let second = launch(&mut world, 10, 51, at(250));
    assert_eq!(
        world
            .store
            .lease(&second)
            .expect("read")
            .expect("lease")
            .attempt(),
        2
    );
    let job = world
        .store
        .end_lease_without_result(&second, Some(2), at(260))
        .expect("end 2");
    assert_eq!(
        job.next_eligible_at(),
        Some(at(380)),
        "120 s after the second"
    );

    let third = launch(&mut world, 10, 52, at(380));
    let job = world
        .store
        .end_lease_without_result(&third, None, at(390))
        .expect("end 3");
    assert_eq!(job.state(), JobState::Failed);
    assert_eq!(job.attempts(), MAX_ATTEMPTS);
    assert_eq!(records(&world.store, action::LEASE_ENDED).len(), 3);
    let failed = records(&world.store, action::JOB_FAILED);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].detail()["reason"], "attempts_exhausted");

    let before = snapshot(world.store.path());
    assert_eq!(
        world
            .store
            .claim_lease(&hex_id(10), &claim(hex_id(53), at(500))),
        Err(JobError::JobNotPending {
            state: JobState::Failed
        })
    );
    // Late callbacks for an ended lease change nothing.
    assert_eq!(
        world.store.start_lease(&third, "late", at(501)),
        Err(JobError::LeaseNotCurrent {
            state: LeaseState::Ended
        })
    );
    assert_eq!(
        world
            .store
            .end_lease_without_result(&third, Some(9), at(501)),
        Err(JobError::LeaseNotCurrent {
            state: LeaseState::Ended
        })
    );
    assert_eq!(
        world
            .store
            .expire_lease(&third, ExpiryCause::Deadline, at(5000)),
        Err(JobError::LeaseNotCurrent {
            state: LeaseState::Ended
        })
    );
    assert_unchanged(&world, &before, "a late callback");
}

/// E3b.19: expiry moves the job to `pending` or `failed` in the same
/// transaction; a deadline expiry is refused before the deadline; a lost
/// claim counts only when the runner lists a start, and never twice.
#[test]
fn e3b_19_expiry_and_lost_claims() {
    let mut world = world();
    created(&mut world, 10, 1, at(200));
    let lease = world
        .store
        .claim_lease(&hex_id(10), &claim(hex_id(50), at(210)))
        .expect("claim");

    let before = snapshot(world.store.path());
    assert_eq!(
        world
            .store
            .expire_lease(lease.id(), ExpiryCause::Deadline, at(809)),
        Err(JobError::DeadlineNotReached { deadline: at(810) })
    );
    assert_unchanged(&world, &before, "an expiry before the deadline");
    assert!(
        world
            .store
            .leases_past_deadline(at(809))
            .expect("past")
            .is_empty(),
        "must be empty"
    );
    assert_eq!(
        world
            .store
            .leases_past_deadline(at(810))
            .expect("past")
            .len(),
        1
    );

    // A lost claim the runner never started: not counted.
    let job = world
        .store
        .expire_lease(
            lease.id(),
            ExpiryCause::ClaimLost {
                container_started: false,
            },
            at(300),
        )
        .expect("expire");
    assert_eq!(job.state(), JobState::Pending);
    assert_eq!(job.attempts(), 0);
    assert_eq!(job.next_eligible_at(), Some(at(330)));
    let expired = records(&world.store, action::LEASE_EXPIRED).remove(0);
    assert_eq!(expired.detail()["counted"], "false");
    assert_eq!(expired.detail()["cause"], "claim_lost");

    // A lost claim the runner lists started: counted, once.
    let lease = world
        .store
        .claim_lease(&hex_id(10), &claim(hex_id(51), at(330)))
        .expect("claim");
    assert_eq!(lease.attempt(), 1);
    let job = world
        .store
        .expire_lease(
            lease.id(),
            ExpiryCause::ClaimLost {
                container_started: true,
            },
            at(340),
        )
        .expect("expire");
    assert_eq!(job.attempts(), 1);
    let before = snapshot(world.store.path());
    assert_eq!(
        world.store.expire_lease(
            lease.id(),
            ExpiryCause::ClaimLost {
                container_started: true
            },
            at(341)
        ),
        Err(JobError::LeaseNotCurrent {
            state: LeaseState::Expired
        })
    );
    assert_unchanged(&world, &before, "a second recovery of one claim");

    // A started lease is not a lost claim, and expires at its deadline.
    let started = launch(&mut world, 10, 52, at(370));
    let before = snapshot(world.store.path());
    assert_eq!(
        world.store.expire_lease(
            &started,
            ExpiryCause::ClaimLost {
                container_started: true
            },
            at(371)
        ),
        Err(JobError::LeaseNotCurrent {
            state: LeaseState::Started
        })
    );
    assert_unchanged(&world, &before, "a lost-claim expiry of a started lease");
    let job = world
        .store
        .expire_lease(&started, ExpiryCause::Deadline, at(970))
        .expect("deadline");
    assert_eq!(job.state(), JobState::Pending);
    assert_eq!(job.attempts(), 2);
    assert_eq!(job.next_eligible_at(), Some(at(1090)));
}

/// E3b.19: a container that exited before its lease was recorded
/// `started` (a job finished within milliseconds, so the runner answered
/// the create with it already exited) is a lost claim that counts, and the
/// exit code the runner read is stored in the same transaction as the
/// job's return to `pending`. An expiry with no code leaves the earlier
/// attempt's code.
#[test]
fn e3b_19_a_lost_claim_keeps_the_exit_code_the_runner_read() {
    let mut world = world();
    created(&mut world, 10, 1, at(200));
    let lease = world
        .store
        .claim_lease(&hex_id(10), &claim(hex_id(50), at(210)))
        .expect("claim");
    let job = world
        .store
        .expire_lease_with_exit_code(
            lease.id(),
            ExpiryCause::ClaimLost {
                container_started: true,
            },
            Some(0),
            at(211),
        )
        .expect("expire");
    assert_eq!(job.state(), JobState::Pending);
    assert_eq!(job.attempts(), 1);
    assert_eq!(
        job.exit_code(),
        Some(0),
        "the code is stored with the expiry"
    );
    assert_eq!(job.next_eligible_at(), Some(at(241)));
    let expired = records(&world.store, action::LEASE_EXPIRED).remove(0);
    assert_eq!(expired.detail()["counted"], "true");
    assert_eq!(expired.detail()["exit_code"], "0");

    // The second attempt is lost with no code read: the first one's stays.
    let lease = world
        .store
        .claim_lease(&hex_id(10), &claim(hex_id(51), at(250)))
        .expect("claim");
    let job = world
        .store
        .expire_lease(
            lease.id(),
            ExpiryCause::ClaimLost {
                container_started: true,
            },
            at(251),
        )
        .expect("expire");
    assert_eq!(job.attempts(), 2);
    assert_eq!(job.exit_code(), Some(0));
    let expired = records(&world.store, action::LEASE_EXPIRED).remove(1);
    assert!(
        !expired.detail().contains_key("exit_code"),
        "no code was read: {:?}",
        expired.detail()
    );
}

/// E3b.18 (store half): an identical resubmission returns the stored
/// acknowledgement and writes nothing, a different body is a conflict,
/// a result for a lease that is not current is refused: exactly one
/// `job.succeeded`.
#[test]
fn e3b_18_one_result_one_job_succeeded() {
    let mut world = world();
    created(&mut world, 10, 1, at(200));
    let lease = launch(&mut world, 10, 50, at(210));

    let before = snapshot(world.store.path());
    let mut inconsistent = created_result();
    inconsistent.length = None;
    assert_eq!(
        world
            .store
            .record_result(&lease, &inconsistent, [1; 32], at(220), WRITABLE, ack),
        Err(JobError::InvalidResult)
    );
    assert_eq!(
        world.store.record_result(
            &hex_id(99),
            &created_result(),
            [1; 32],
            at(220),
            WRITABLE,
            ack
        ),
        Err(JobError::UnknownLease)
    );
    assert_unchanged(&world, &before, "an invalid result");

    let ResultOutcome::Recorded { job, ack: stored } = world
        .store
        .record_result(&lease, &created_result(), [1; 32], at(220), WRITABLE, ack)
        .expect("record")
    else {
        panic!("recorded");
    };
    assert_eq!(job.state(), JobState::Succeeded);
    assert_eq!(job.outcome(), Some(ResultKind::Created));
    assert_eq!(job.result_resource(), Some(in_reports("x-1.json").as_str()));
    assert_eq!(job.result_sha256(), Some([3; 32]));
    assert_eq!(job.result_length(), Some(42));
    let ended = world.store.lease(&lease).expect("read").expect("lease");
    assert_eq!(ended.state(), LeaseState::Ended);
    assert_eq!(ended.result_body_sha256(), Some([1; 32]));

    let before = snapshot(world.store.path());
    for _ in 0..3 {
        assert_eq!(
            world
                .store
                .record_result(
                    &lease,
                    &created_result(),
                    [1; 32],
                    at(230),
                    WRITABLE,
                    |_| { panic!("an identical resubmission must not build a new answer") }
                )
                .expect("identical"),
            ResultOutcome::Identical(stored.clone())
        );
    }
    let mut other = created_result();
    other.outcome = ResultKind::Existing;
    assert_eq!(
        world
            .store
            .record_result(&lease, &other, [2; 32], at(231), WRITABLE, ack)
            .expect("conflict"),
        ResultOutcome::Conflict
    );
    assert_unchanged(&world, &before, "a resubmitted result");
    let succeeded = records(&world.store, action::JOB_SUCCEEDED);
    assert_eq!(succeeded.len(), 1, "exactly one job.succeeded");
    assert_eq!(succeeded[0].detail()["lease"], lease);
    assert_eq!(succeeded[0].detail()["period"], "1");
    assert_eq!(succeeded[0].detail()["sha256"], "03".repeat(32));

    // A result for a lease that is not current and has none: refused.
    created(&mut world, 11, 2, at(300));
    let revoked = launch(&mut world, 11, 51, at(310));
    suspend(&mut world, did(OWNER), "suspend-1", at(320));
    let before = snapshot(world.store.path());
    assert_eq!(
        world
            .store
            .record_result(&revoked, &created_result(), [4; 32], at(321), WRITABLE, ack)
            .expect("refused"),
        ResultOutcome::Conflict
    );
    assert_unchanged(&world, &before, "a result after revocation");
    assert_eq!(
        world
            .store
            .job(&hex_id(11))
            .expect("read")
            .expect("job")
            .state(),
        JobState::Cancelled
    );
}

#[test]
fn a_fresh_result_at_or_after_the_deadline_is_refused() {
    let mut world = world();
    created(&mut world, 10, 1, at(200));
    let lease = launch(&mut world, 10, 50, at(210));
    let ResultOutcome::Recorded { ack: stored, .. } = world
        .store
        .record_result(&lease, &created_result(), [1; 32], at(220), WRITABLE, ack)
        .expect("recorded")
    else {
        panic!("expected Recorded");
    };

    // A fresh result arriving at or after the lease deadline is refused even
    // before the expiry pass runs, while an identical resubmission of an
    // already-recorded result still replays after the deadline.
    created(&mut world, 12, 3, at(400));
    let expired_lease = launch(&mut world, 12, 52, at(410));
    let deadline = world
        .store
        .lease(&expired_lease)
        .expect("read")
        .expect("lease")
        .deadline();
    let before_expired = snapshot(world.store.path());
    assert_eq!(
        world
            .store
            .record_result(
                &expired_lease,
                &created_result(),
                [5; 32],
                deadline,
                WRITABLE,
                ack
            )
            .expect("refused at deadline"),
        ResultOutcome::Conflict
    );
    assert_unchanged(&world, &before_expired, "a fresh result at the deadline");
    assert_eq!(
        world
            .store
            .record_result(
                &lease,
                &created_result(),
                [1; 32],
                at(10_000),
                WRITABLE,
                |_| { panic!("identical replay after deadline must return stored ack") }
            )
            .expect("identical replay after deadline"),
        ResultOutcome::Identical(stored)
    );
}

/// A `created` result naming `resource`.
fn naming(resource: &str) -> JobResult {
    JobResult {
        resource: Some(resource.to_owned()),
        ..created_result()
    }
}

/// E3b.18, hostile job: the `resource` a job reports is text it chose. It
/// is stored and audited only when it is a pod path of at most 1024 bytes
/// naming a resource in the lease owner's pod, inside a container the
/// lease's grant allows writing. Anything else is refused as a bad result
/// and nothing of it reaches any table or the audit log.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of every refused resource, then the accepted ones"
)]
fn e3b_18_a_result_whose_resource_is_outside_the_leases_write_grant_is_refused_and_stores_nothing()
{
    let mut world = world();
    created(&mut world, 10, 1, at(200));
    let lease = launch(&mut world, 10, 50, at(210));
    let owner = did(OWNER).to_hex();
    let other = did(77).to_hex();
    let too_long = in_reports(&"x".repeat(MAX_RESULT_RESOURCE_BYTES));
    assert!(too_long.len() > MAX_RESULT_RESOURCE_BYTES, "over the bound");

    let before = snapshot(world.store.path());
    // (resource, the write containers the manifest names, why)
    let refused: [(String, &[&str], &str); 14] = [
        (too_long, WRITABLE, "longer than 1024 bytes"),
        ("reports/x-1.json".to_owned(), WRITABLE, "not a pod path"),
        (String::new(), WRITABLE, "empty"),
        (
            format!("/pods/{other}/reports/x-1.json"),
            WRITABLE,
            "another member's pod",
        ),
        (
            format!("/pods/{owner}/reports/"),
            WRITABLE,
            "a container, not a resource",
        ),
        (
            format!("/pods/{owner}/reports/x-1.json.acl"),
            WRITABLE,
            "an access-control resource",
        ),
        (
            format!("/pods/{owner}/reports/../profile/card"),
            WRITABLE,
            "a dot segment",
        ),
        (
            format!("/pods/{owner}/reports/a b.json"),
            WRITABLE,
            "a forbidden character",
        ),
        (
            format!("/pods/{owner}/reports/line\nbreak"),
            WRITABLE,
            "a control character",
        ),
        (
            format!("/pods/{owner}/x-1.json"),
            WRITABLE,
            "the pod root, outside every container",
        ),
        (
            format!("/pods/{owner}/reports-input/x-1.json"),
            WRITABLE,
            "a granted container the manifest gives no write access",
        ),
        (
            format!("/pods/{owner}/private/x-1.json"),
            &["private/", "reports/"],
            "a container the installation was never granted",
        ),
        (
            format!("/pods/{owner}/reportsx/x-1.json"),
            WRITABLE,
            "a sibling whose name begins like the container's",
        ),
        (
            format!("/pods/{owner}/reports/x-1.json"),
            &[],
            "no container is writable",
        ),
    ];
    for (resource, writable, why) in &refused {
        assert_eq!(
            world.store.record_result(
                &lease,
                &naming(resource),
                [1; 32],
                at(220),
                writable,
                |_| panic!("a refused result is never acknowledged")
            ),
            Err(JobError::InvalidResult),
            "{why}"
        );
        assert_unchanged(&world, &before, why);
    }
    let audit: Vec<String> = world
        .store
        .audit_entries(0, 100_000)
        .expect("audit")
        .iter()
        .flat_map(|entry| {
            entry
                .record()
                .detail()
                .values()
                .cloned()
                .collect::<Vec<_>>()
        })
        .collect();
    for needle in [other.as_str(), "private/", "reportsx", "break"] {
        assert!(
            audit.iter().all(|value| !value.contains(needle)),
            "the audit holds {needle:?}"
        );
    }

    // The bound is inclusive, and a nested resource is inside its
    // container: both are recorded as reported.
    let prefix = in_reports("");
    let longest = in_reports(&format!(
        "2026/{}",
        "y".repeat(MAX_RESULT_RESOURCE_BYTES - prefix.len() - "2026/".len())
    ));
    assert_eq!(
        longest.len(),
        MAX_RESULT_RESOURCE_BYTES,
        "exactly the bound"
    );
    let ResultOutcome::Recorded { job, .. } = world
        .store
        .record_result(&lease, &naming(&longest), [1; 32], at(220), WRITABLE, ack)
        .expect("record")
    else {
        panic!("recorded");
    };
    assert_eq!(job.result_resource(), Some(longest.as_str()), "as reported");
    let succeeded = records(&world.store, action::JOB_SUCCEEDED);
    assert_eq!(succeeded.len(), 1, "one job.succeeded");
    assert_eq!(succeeded[0].detail()["resource"], longest, "audited");
}

/// Hostile job, second half: the decision is made from a read, so a
/// repeated result, a result for a lease that is not `started` and a
/// refused result are answered while another connection holds the write
/// lock. Before, each waited for the lock and failed busy after ten
/// seconds, so a job repeating its result could hold up every writer.
#[test]
fn e3b_18_a_repeated_or_stale_result_takes_no_write_lock() {
    let mut world = world();
    created(&mut world, 10, 1, at(200));
    let ended = launch(&mut world, 10, 50, at(210));
    let ResultOutcome::Recorded { ack: stored, .. } = world
        .store
        .record_result(&ended, &created_result(), [1; 32], at(220), WRITABLE, ack)
        .expect("recorded")
    else {
        panic!("recorded");
    };
    // A second job whose lease is claimed and never started.
    created(&mut world, 11, 2, at(300));
    let claimed = world
        .store
        .claim_lease(&hex_id(11), &claim(hex_id(51), at(310)))
        .expect("claim")
        .id()
        .to_owned();

    let writer = raw(world.store.path());
    writer
        .execute_batch("BEGIN IMMEDIATE")
        .expect("another connection takes the write lock");
    let before = snapshot(world.store.path());
    let began = std::time::Instant::now();
    assert_eq!(
        world
            .store
            .record_result(
                &ended,
                &created_result(),
                [1; 32],
                at(320),
                WRITABLE,
                |_| { panic!("a repeat is answered from the store") }
            )
            .expect("the identical result"),
        ResultOutcome::Identical(stored),
        "the stored acknowledgement"
    );
    assert_eq!(
        world
            .store
            .record_result(&ended, &created_result(), [2; 32], at(320), WRITABLE, ack)
            .expect("another body"),
        ResultOutcome::Conflict,
        "a different body for a lease with a result"
    );
    assert_eq!(
        world
            .store
            .record_result(&claimed, &created_result(), [3; 32], at(320), WRITABLE, ack)
            .expect("a lease that is not started"),
        ResultOutcome::Conflict,
        "a lease that is not started"
    );
    assert_eq!(
        world.store.record_result(
            &claimed,
            &naming("reports/x-1.json"),
            [3; 32],
            at(320),
            WRITABLE,
            ack
        ),
        Err(JobError::InvalidResult),
        "a refused result"
    );
    assert_eq!(
        world.store.record_result(
            &hex_id(99),
            &created_result(),
            [3; 32],
            at(320),
            WRITABLE,
            ack
        ),
        Err(JobError::UnknownLease),
        "an unknown lease"
    );
    let waited = began.elapsed();
    assert!(
        waited < std::time::Duration::from_secs(5),
        "none of these waits for the write lock (busy timeout 10 s): took {waited:?}"
    );
    writer.execute_batch("ROLLBACK").expect("release");
    assert_unchanged(&world, &before, "results that record nothing");
}

/// E3b.19: a 507 (`insufficient_storage`) fails the job at once, and a
/// `conflict` result records the job `conflict`.
#[test]
fn e3b_19_insufficient_storage_fails_at_once() {
    let mut world = world();
    created(&mut world, 10, 1, at(200));
    let lease = launch(&mut world, 10, 50, at(210));
    let full = JobResult {
        outcome: ResultKind::InsufficientStorage,
        resource: None,
        sha256: None,
        length: None,
    };
    let ResultOutcome::Recorded { job, .. } = world
        .store
        .record_result(&lease, &full, [5; 32], at(220), WRITABLE, ack)
        .expect("record")
    else {
        panic!("recorded");
    };
    assert_eq!(job.state(), JobState::Failed);
    assert_eq!(job.attempts(), 1, "no further attempt");
    let failed = records(&world.store, action::JOB_FAILED);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].detail()["reason"], "insufficient_storage");
    assert_eq!(records(&world.store, action::LEASE_ENDED).len(), 1);

    created(&mut world, 11, 2, at(300));
    let lease = launch(&mut world, 11, 51, at(310));
    let mut conflict = created_result();
    conflict.outcome = ResultKind::Conflict;
    let ResultOutcome::Recorded { job, .. } = world
        .store
        .record_result(&lease, &conflict, [6; 32], at(320), WRITABLE, ack)
        .expect("record")
    else {
        panic!("recorded");
    };
    assert_eq!(job.state(), JobState::Conflict);
    assert_eq!(records(&world.store, action::JOB_CONFLICT).len(), 1);
}

/// Contract "Restore": the restored store's current leases are expired
/// with their jobs returned to `pending` or `failed` by the attempt
/// count, each record by `operator` naming the restore; a second run
/// writes nothing.
#[test]
fn e3b_18_restore_expires_current_leases() {
    let mut world = world();
    second_installation(&mut world);
    created(&mut world, 10, 1, at(200));
    created_on_second(&mut world, 11, 2, at(200));
    let started = launch(&mut world, 10, 50, at(210));
    let claimed = world
        .store
        .claim_lease(&hex_id(11), &claim(hex_id(51), at(211)))
        .expect("claim");

    let expired = world
        .store
        .expire_leases_after_restore(at(300), "restore-7")
        .expect("expire");
    assert_eq!(
        expired
            .iter()
            .map(|lease| lease.lease.as_str())
            .collect::<Vec<_>>(),
        [started.as_str(), claimed.id()]
    );
    for lease in [started.as_str(), claimed.id()] {
        assert_eq!(
            world
                .store
                .lease(lease)
                .expect("read")
                .expect("lease")
                .state(),
            LeaseState::Expired
        );
    }
    let job = world.store.job(&hex_id(10)).expect("read").expect("job");
    assert_eq!((job.state(), job.attempts()), (JobState::Pending, 1));
    let job = world.store.job(&hex_id(11)).expect("read").expect("job");
    assert_eq!((job.state(), job.attempts()), (JobState::Pending, 0));
    let records = records(&world.store, action::LEASE_EXPIRED);
    assert_eq!(records.len(), 2);
    assert!(records
        .iter()
        .all(|record| record.actor() == Actor::Operator
            && record.detail()["operation_id"] == "restore-7"
            && record.detail()["cause"] == "restore"));
    assert!(
        world.store.current_leases().expect("current").is_empty(),
        "must be empty"
    );

    let before = snapshot(world.store.path());
    assert!(
        world
            .store
            .expire_leases_after_restore(at(301), "restore-7")
            .expect("again")
            .is_empty(),
        "must be empty"
    );
    assert_unchanged(&world, &before, "a second restore expiry");
}

/// Plan Q13: the lease view lists current leases and leases that ended
/// within the window, with the key and manifest joined in; revoked and
/// expired leases leave it at once.
#[test]
fn e3b_12_lease_view_lists_current_and_recently_ended() {
    let mut world = world();
    created(&mut world, 10, 1, at(200));
    created(&mut world, 11, 2, at(200));
    created(&mut world, 12, 3, at(200));
    let ended = launch(&mut world, 10, 50, at(210));
    world
        .store
        .record_result(&ended, &created_result(), [1; 32], at(220), WRITABLE, ack)
        .expect("result");
    let expired = launch(&mut world, 11, 51, at(230));
    world
        .store
        .end_lease_without_result(&expired, Some(137), at(231))
        .expect("end");
    let current = world
        .store
        .claim_lease(&hex_id(12), &claim(hex_id(52), at(240)))
        .expect("claim");

    let view = world.store.lease_view(at(221)).expect("view");
    let ids: Vec<&str> = view.iter().map(|entry| entry.lease.id()).collect();
    assert_eq!(
        ids,
        [expired.as_str(), current.id()],
        "ended before 221 is gone"
    );
    let entry = &view[1];
    assert_eq!(entry.app_pk, did(40));
    assert_eq!(entry.application, hex_id(1));
    assert!(entry.manifest_json.contains("max_body_bytes"));
    assert_eq!(entry.lease.secret_sha256(), [7; 32]);

    let view = world.store.lease_view(at(200)).expect("view");
    assert_eq!(view.len(), 3);
    suspend(&mut world, did(OWNER), "suspend-1", at(250));
    let view = world.store.lease_view(at(200)).expect("view");
    assert_eq!(view.len(), 2, "the revoked lease left the view");
    assert!(view
        .iter()
        .all(|entry| entry.lease.state() == LeaseState::Ended));
}

/// E3b.30: no audit record holds the lease secret's hash (and so none
/// holds anything derived from the secret), and the result body hash and
/// the result body are never audited.
#[test]
fn e3b_30_audit_holds_no_secret_or_body() {
    let mut world = world();
    created(&mut world, 10, 1, at(200));
    let mut args = claim(hex_id(50), at(210));
    args.secret_sha256 = [0x5e; 32];
    let lease = world.store.claim_lease(&hex_id(10), &args).expect("claim");
    world
        .store
        .start_lease(lease.id(), "stratum-x", at(211))
        .expect("start");
    world
        .store
        .record_result(
            lease.id(),
            &created_result(),
            [0xbd; 32],
            at(220),
            WRITABLE,
            |_| b"{\"body\":\"secret-ack\"}".to_vec(),
        )
        .expect("result");
    for entry in world.store.audit_entries(0, 100_000).expect("audit") {
        let text = String::from_utf8_lossy(entry.bytes()).into_owned();
        assert!(!text.contains(&"5e".repeat(32)), "secret hash in {text}");
        assert!(!text.contains(&"bd".repeat(32)), "body hash in {text}");
        assert!(!text.contains("secret-ack"), "acknowledgement in {text}");
    }
}

/// E3b.20 and E3b.30: `run` on an installation that is no longer `active`
/// is refused, and so is a create; both write nothing.
#[test]
fn e3b_20_run_needs_an_active_installation() {
    let mut world = world();
    let generation = generation(&world.store);
    let withdraw = world.mutation(did(OWNER), "withdraw-1", "w", at(210));
    world
        .store
        .withdraw_installation(&withdraw, &hex_id(INSTALLATION), ok)
        .expect("withdraw");
    let before = snapshot(world.store.path());
    let run = world.mutation(did(OWNER), "run-1", "1", at(211));
    assert_eq!(
        world.store.run_installation(&run, &new_job(13, 1), ok),
        Err(JobError::InstallationNotActive {
            state: stratum_store::InstallationState::Withdrawn
        })
    );
    assert_eq!(
        world
            .store
            .create_job(&new_job(14, 1), generation, Actor::System, at(211)),
        Err(JobError::InstallationNotActive {
            state: stratum_store::InstallationState::Withdrawn
        })
    );
    assert_unchanged(&world, &before, "a run on a withdrawn installation");
}

/// The scheduler's reads: active scheduled installations only.
#[test]
fn e3b_20_scheduled_installations() {
    let mut world = world();
    let scheduled = world.store.scheduled_installations().expect("scheduled");
    assert_eq!(scheduled.len(), 1);
    assert_eq!(scheduled[0].activated_at(), Some(at(120)));
    suspend(&mut world, did(OWNER), "suspend-1", at(200));
    assert!(
        world
            .store
            .scheduled_installations()
            .expect("scheduled")
            .is_empty(),
        "must be empty"
    );
    resume(&mut world, did(OWNER), "resume-1", at(201));
    assert_eq!(
        world
            .store
            .scheduled_installations()
            .expect("scheduled")
            .len(),
        1
    );
    let owner: DidNostr = did(OWNER);
    assert_eq!(
        world
            .store
            .installations_of(owner, generation(&world.store))
            .expect("mine")
            .len(),
        1
    );
}

/// E3b.15 (store half): limits not applied fail the attempt
/// `limits_not_applied`. The attempt counts, the job's outcome and the
/// `lease.expired` record name it, the next attempt clears it, and the
/// last attempt leaves the job `failed` with it. A job can never report it.
#[test]
fn e3b_15_limits_not_applied_fails_the_attempt_with_its_own_outcome() {
    let mut world = world();
    created(&mut world, 10, 1, at(200));
    let lease = world
        .store
        .claim_lease(&hex_id(10), &claim(hex_id(50), at(210)))
        .expect("claim");
    let job = world
        .store
        .expire_lease(lease.id(), ExpiryCause::LimitsNotApplied, at(215))
        .expect("expire");
    assert_eq!(job.state(), JobState::Pending);
    assert_eq!(job.attempts(), 1, "the attempt counts");
    assert_eq!(job.outcome(), Some(ResultKind::LimitsNotApplied));
    assert_eq!(job.next_eligible_at(), Some(at(245)));
    let expired = records(&world.store, action::LEASE_EXPIRED).remove(0);
    assert_eq!(expired.detail()["cause"], "limits_not_applied");
    assert_eq!(expired.detail()["counted"], "true");

    // A started lease is past the limits check: refused, nothing written.
    let started = launch(&mut world, 10, 51, at(250));
    let before = snapshot(world.store.path());
    assert_eq!(
        world
            .store
            .expire_lease(&started, ExpiryCause::LimitsNotApplied, at(251)),
        Err(JobError::LeaseNotCurrent {
            state: LeaseState::Started
        })
    );
    assert_unchanged(&world, &before, "a limits expiry of a started lease");

    // A job cannot report the controller's outcome.
    let mut reported = created_result();
    reported.outcome = ResultKind::LimitsNotApplied;
    reported.resource = None;
    reported.sha256 = None;
    reported.length = None;
    assert_eq!(
        world
            .store
            .record_result(&started, &reported, [7; 32], at(252), WRITABLE, ack),
        Err(JobError::InvalidResult)
    );
    assert_unchanged(&world, &before, "a reported limits_not_applied");

    // The next attempt's exit names no outcome: the earlier one is cleared.
    let job = world
        .store
        .end_lease_without_result(&started, Some(1), at(260))
        .expect("end");
    assert_eq!(job.attempts(), 2);
    assert_eq!(job.outcome(), None, "the outcome names the last attempt");

    // The last attempt fails the job with the outcome.
    let lease = world
        .store
        .claim_lease(&hex_id(10), &claim(hex_id(52), at(400)))
        .expect("claim");
    let job = world
        .store
        .expire_lease(lease.id(), ExpiryCause::LimitsNotApplied, at(401))
        .expect("expire");
    assert_eq!(job.state(), JobState::Failed);
    assert_eq!(job.attempts(), MAX_ATTEMPTS);
    assert_eq!(job.outcome(), Some(ResultKind::LimitsNotApplied));
    assert_eq!(records(&world.store, action::JOB_FAILED).len(), 1);
    let reread = world.store.job(&hex_id(10)).expect("read").expect("job");
    assert_eq!(reread.outcome(), Some(ResultKind::LimitsNotApplied));

    // A job revoked while running names no outcome: its last attempt was
    // cancelled, not refused for its limits. A pending job keeps the
    // outcome of its last attempt.
    second_installation(&mut world);
    created(&mut world, 11, 2, at(500));
    created_on_second(&mut world, 12, 3, at(500));
    let lease = world
        .store
        .claim_lease(&hex_id(11), &claim(hex_id(53), at(501)))
        .expect("claim");
    world
        .store
        .expire_lease(lease.id(), ExpiryCause::LimitsNotApplied, at(502))
        .expect("expire");
    let _running = world
        .store
        .claim_lease(&hex_id(11), &claim(hex_id(54), at(600)))
        .expect("claim");
    let lease = world
        .store
        .claim_lease(&hex_id(12), &claim(hex_id(55), at(601)))
        .expect("claim");
    world
        .store
        .expire_lease(lease.id(), ExpiryCause::LimitsNotApplied, at(602))
        .expect("expire");
    suspend(&mut world, did(OWNER), "suspend-limits", at(610));
    let revoked = world.store.job(&hex_id(11)).expect("read").expect("job");
    assert_eq!(revoked.state(), JobState::Cancelled);
    assert_eq!(revoked.outcome(), None, "the running attempt was cancelled");
    let pending = world.store.job(&hex_id(12)).expect("read").expect("job");
    assert_eq!(pending.state(), JobState::Cancelled);
    assert_eq!(
        pending.outcome(),
        Some(ResultKind::LimitsNotApplied),
        "a pending job's last attempt stands"
    );
}

/// Contract "Containers and limits": a pending job whose manifest asks
/// for a limit above a lowered ceiling is failed at launch with outcome
/// `limit_above_ceiling` and `job.failed`; any other job state is refused
/// and nothing is written.
#[test]
fn a_pending_job_above_a_lowered_ceiling_fails_with_its_cause() {
    let mut world = world();
    created(&mut world, 10, 1, at(200));
    let job = world
        .store
        .fail_job_above_ceiling(&hex_id(10), at(210))
        .expect("fail");
    assert_eq!(job.state(), JobState::Failed);
    assert_eq!(job.outcome(), Some(ResultKind::LimitAboveCeiling));
    assert_eq!(job.next_eligible_at(), None);
    assert_eq!(job.attempts(), 0);
    let failed = records(&world.store, action::JOB_FAILED);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].detail()["reason"], "limit_above_ceiling");
    assert_eq!(failed[0].detail()["target"], hex_id(10));
    assert!(
        world
            .store
            .eligible_jobs(at(10_000), 10, 4)
            .expect("eligible")
            .is_empty(),
        "a failed job is never claimed"
    );

    let before = snapshot(world.store.path());
    assert_eq!(
        world.store.fail_job_above_ceiling(&hex_id(10), at(211)),
        Err(JobError::JobNotPending {
            state: JobState::Failed
        })
    );
    assert_unchanged(&world, &before, "a failed job is not failed again");
    created(&mut world, 11, 2, at(300));
    let _running = world
        .store
        .claim_lease(&hex_id(11), &claim(hex_id(51), at(301)))
        .expect("claim");
    let before_running = snapshot(world.store.path());
    assert_eq!(
        world.store.fail_job_above_ceiling(&hex_id(11), at(302)),
        Err(JobError::JobNotPending {
            state: JobState::Running
        })
    );
    assert_unchanged(&world, &before_running, "a running job is not failed");
    assert_eq!(
        world.store.fail_job_above_ceiling(&hex_id(99), at(303)),
        Err(JobError::UnknownJob)
    );
}
