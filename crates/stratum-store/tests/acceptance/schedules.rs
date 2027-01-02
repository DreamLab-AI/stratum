//! Step 4f, slice 1: calendar schedules and fair limits, at the store
//! (`docs/expectations/step-4f.md`, prefix SJ).
//!
//! Every test here drives the store's own transitions against a real
//! SQLite file. Times: the world's helpers consent an installation at
//! `at(120)`, and the five-minute marks after it are `mark(1)`, `mark(2)`,
//! and so on (`at(400)`, `at(700)`, …).

use stratum_node_core::{CalendarSchedule, DidNostr, MissedPolicy, UnixTime};
use stratum_store::{
    action, Actor, CalendarPass, ClaimArgs, ExpiryCause, InstallBounds, Installation,
    InstallationError, InstallationKey, InstallationState, IntervalPass, Job, JobCreate, JobError,
    JobResult, JobState, Lease, MissedReason, NewCalendar, NewInstallation, NewJob, Outcome,
    Removal, ResultKind, ScheduleBounds, ScheduleChange, Store, WorkspaceMode,
    CLOCK_STEP_SLACK_SECS, SCHEDULE_CHANGES_PER_HOUR, SCHEDULE_CHANGE_WINDOW_SECS,
};

use crate::app_keys::admit_active_member;
use crate::catalogue::{
    assert_unchanged, claim, hex_id, offered, ok, records, resume, snapshot, suspend, World, ORIGIN,
};
use crate::common::{admin, at, back_to_schema_10, back_to_schema_9, did, raw};

const FIVE: &str = "*/5 * * * *";
const APP: u32 = 1;

/// The `k`-th five-minute mark after the consent at `at(120)`.
fn mark(k: u64) -> UnixTime {
    at(100 + 300 * k)
}

fn before(time: UnixTime, secs: u64) -> UnixTime {
    UnixTime::from_secs(time.as_secs() - secs)
}

fn period(time: UnixTime) -> u64 {
    CalendarSchedule::period_of(time)
}

fn calendar(cron: &str, missed: MissedPolicy) -> NewCalendar {
    NewCalendar {
        schedule: cron.parse().expect("schedule"),
        missed,
    }
}

fn new_installation(id: u32, schedule_secs: u64, calendar: Option<NewCalendar>) -> NewInstallation {
    NewInstallation {
        id: hex_id(id),
        application: hex_id(APP),
        schedule_secs,
        workspace_mode: WorkspaceMode::None,
        calendar,
    }
}

/// Admits `owner` (once) and approves the application (once).
fn prepare(world: &mut World, owner: DidNostr, tag: u8) {
    if world.store.member(owner).expect("member").is_none() {
        admit_active_member(&mut world.store, owner, tag);
    }
    if world
        .store
        .application(&hex_id(APP))
        .expect("app")
        .is_none()
    {
        world.approve(&hex_id(APP));
    }
}

/// An `active` installation `id` of `owner` with key `pk`: on the calendar
/// given, or on `schedule_secs` when there is none. Consent is at `at(120)`.
fn install(
    world: &mut World,
    owner: DidNostr,
    id: u32,
    pk: DidNostr,
    schedule_secs: u64,
    calendar: Option<NewCalendar>,
) {
    let name = hex_id(id);
    let mutation = world.mutation(owner, &format!("install-{id}"), &name, at(110));
    world
        .store
        .create_installation(
            &mutation,
            &new_installation(id, schedule_secs, calendar),
            &InstallBounds::UNBOUNDED,
            ok,
        )
        .expect("create installation");
    world
        .store
        .attach_installation_key(
            &name,
            &InstallationKey {
                pk,
                origin: ORIGIN.to_owned(),
            },
            &offered(pk),
            at(111),
        )
        .expect("attach key");
    world.consent(owner, &name);
}

const OWNER: u8 = 20;
const INST: u32 = 2;

/// One member with one `active` five-minute calendar installation.
fn world_with(missed: MissedPolicy) -> World {
    world_on(FIVE, missed)
}

/// Every fifteen minutes: the `j`-th occurrence after consent is
/// [`quarter`]`(j)`. Sparse enough for an occurrence to be more than 300 s
/// old before the next one.
const QUARTER: &str = "*/15 * * * *";

/// The `j`-th quarter-hour mark after the consent at `at(120)`.
fn quarter(j: u64) -> UnixTime {
    mark(3 * j)
}

/// `secs` after `time`.
fn after(time: UnixTime, secs: u64) -> UnixTime {
    UnixTime::from_secs(time.as_secs() + secs)
}

/// One member with one `active` calendar installation on `cron`.
fn world_on(cron: &str, missed: MissedPolicy) -> World {
    let mut world = World::new();
    prepare(&mut world, did(OWNER), OWNER);
    install(
        &mut world,
        did(OWNER),
        INST,
        did(40),
        0,
        Some(calendar(cron, missed)),
    );
    world
}

fn installation(world: &World, id: u32) -> Installation {
    world
        .store
        .installation(&hex_id(id))
        .expect("read")
        .expect("installation")
}

fn jobs(world: &World, id: u32) -> Vec<Job> {
    let mut jobs = world.store.jobs_of(&hex_id(id)).expect("jobs");
    jobs.reverse();
    jobs
}

fn consider(world: &mut World, id: u32, job: u32, now: UnixTime) -> CalendarPass {
    world
        .store
        .consider_calendar(&hex_id(id), &hex_id(job), now)
        .expect("consider")
}

/// The job a pass made, which it must have.
fn made(pass: CalendarPass) -> Job {
    match pass {
        CalendarPass::Moved { job: Some(job), .. } => *job,
        other => panic!("a job must be made, got {other:?}"),
    }
}

fn args(lease: u32, now: UnixTime, node: u64, member: u64) -> ClaimArgs {
    let mut args = claim(hex_id(lease), now);
    args.max_current = node;
    args.max_current_per_member = member;
    args
}

/// Claims, starts and ends job `job` with a `created` result.
fn run_to_success(world: &mut World, owner: DidNostr, job: &str, lease: u32, now: UnixTime) {
    let claimed = world
        .store
        .claim_lease(job, &claim(hex_id(lease), now))
        .expect("claim");
    world
        .store
        .start_lease(claimed.id(), "stratum-job", now)
        .expect("start");
    let result = JobResult {
        outcome: ResultKind::Created,
        resource: Some(format!("/pods/{}/reports/r-{lease}.json", owner.to_hex())),
        sha256: Some([3; 32]),
        length: Some(42),
    };
    world
        .store
        .record_result(claimed.id(), &result, [9; 32], now, &["reports/"], |_| {
            b"{}".to_vec()
        })
        .expect("result");
}

fn missed_records(world: &World) -> Vec<std::collections::BTreeMap<String, String>> {
    records(&world.store, action::SCHEDULE_MISSED)
        .iter()
        .map(|record| record.detail().clone().into_iter().collect())
        .collect()
}

#[test]
fn the_marks_are_occurrences_of_the_five_minute_schedule() {
    let five: CalendarSchedule = FIVE.parse().expect("schedule");
    assert_eq!(five.next_after(at(120)), Some(mark(1)), "first mark");
    assert_eq!(five.next_after(mark(1)), Some(mark(2)), "second mark");
    let quarterly: CalendarSchedule = QUARTER.parse().expect("schedule");
    assert_eq!(
        quarterly.next_after(at(120)),
        Some(quarter(1)),
        "first quarter"
    );
    assert_eq!(
        quarterly.next_after(quarter(1)),
        Some(quarter(2)),
        "second quarter"
    );
}

// ------------------------------------------------- installing and changing

/// SJ6 (store): a calendar install stores the text, `schedule_secs` 0 and
/// the policy; an interval beside a calendar writes nothing.
#[test]
fn sj6_a_calendar_install_stores_the_text_the_policy_and_no_interval() {
    let mut world = World::new();
    let owner = did(OWNER);
    prepare(&mut world, owner, OWNER);

    let before = snapshot(world.store.path());
    let both = world.mutation(owner, "both", "b", at(110));
    assert_eq!(
        world.store.create_installation(
            &both,
            &new_installation(INST, 300, Some(calendar(FIVE, MissedPolicy::RunLatest))),
            &InstallBounds::UNBOUNDED,
            ok,
        ),
        Err(InstallationError::InvalidSchedule),
        "an interval beside a calendar"
    );
    assert_unchanged(&world, &before, "a refused install");

    install(
        &mut world,
        owner,
        INST,
        did(40),
        0,
        Some(calendar("30  6 * * 1-5", MissedPolicy::Skip)),
    );
    let stored = installation(&world, INST);
    assert_eq!(stored.calendar(), Some("30 6 * * 1-5"), "text, collapsed");
    assert_eq!(stored.schedule_secs(), 0, "no interval");
    assert_eq!(stored.missed(), MissedPolicy::Skip, "policy");
    assert!(!stored.schedule_paused(), "not paused");
    assert_eq!(stored.schedule_rev(), 1, "revision 1");
    assert_eq!(
        stored.schedule_cursor(),
        Some(at(120)),
        "the cursor starts at consent"
    );
    assert_eq!(
        stored.calendar_schedule().expect("parses"),
        Some("30 6 * * 1-5".parse().expect("schedule")),
        "parsed"
    );
    let created = records(&world.store, action::INSTALLATION_CREATED).remove(0);
    assert_eq!(
        created.detail()["schedule_cron"],
        "30 6 * * 1-5",
        "audit text"
    );
    assert_eq!(created.detail()["schedule_tz"], "UTC", "audit zone");
    assert_eq!(created.detail()["schedule_missed"], "skip", "audit policy");
    assert_eq!(created.detail()["schedule_secs"], "0", "audit interval");

    // An interval installation has no calendar and the default policy.
    install(&mut world, owner, 3, did(41), 300, None);
    let interval = installation(&world, 3);
    assert_eq!(interval.calendar(), None, "no calendar");
    assert_eq!(interval.schedule_secs(), 300, "interval kept");
    assert_eq!(interval.missed(), MissedPolicy::RunLatest, "default policy");
    assert_eq!(interval.schedule_cursor(), None, "no cursor");
    assert_eq!(
        world
            .store
            .calendar_installations()
            .expect("calendar")
            .iter()
            .map(Installation::id)
            .collect::<Vec<_>>(),
        [hex_id(INST)],
        "only the calendar installation is listed for the calendar pass"
    );
    assert_eq!(
        world
            .store
            .scheduled_installations()
            .expect("interval")
            .iter()
            .map(Installation::id)
            .collect::<Vec<_>>(),
        [hex_id(3)],
        "and only the interval one for the interval pass"
    );
    world.store.verify_audit().expect("audit chain valid");
}

/// SJ7 (store): a schedule whose smallest gap is below the floor is
/// refused; raising the floor later changes no existing installation.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "walks every refusal of the floor, then the cases it lets through"
)]
fn sj7_a_schedule_below_the_floor_is_refused_and_a_raised_floor_is_not_retroactive() {
    let mut world = World::new();
    let owner = did(OWNER);
    prepare(&mut world, owner, OWNER);
    let hourly = InstallBounds {
        max_per_member: 16,
        schedule: ScheduleBounds {
            min_gap_secs: 3_600,
            skip_only: false,
        },
    };

    let before = snapshot(world.store.path());
    for (n, new) in [
        new_installation(INST, 0, Some(calendar(FIVE, MissedPolicy::RunLatest))),
        new_installation(INST, 0, Some(calendar("0,30 * * * *", MissedPolicy::Skip))),
        // 23:30 then 00:00: thirty minutes, across midnight.
        new_installation(
            INST,
            0,
            Some(calendar("30,0 23,0 * * *", MissedPolicy::Skip)),
        ),
        new_installation(INST, 1_800, None),
    ]
    .into_iter()
    .enumerate()
    {
        let mutation = world.mutation(owner, &format!("fast-{n}"), "f", at(110));
        let refused = world
            .store
            .create_installation(&mutation, &new, &hourly, ok);
        assert!(
            matches!(
                refused,
                Err(InstallationError::ScheduleTooFrequent {
                    floor_secs: 3_600,
                    ..
                })
            ),
            "case {n}: {refused:?}"
        );
    }
    // The fixed 300 s floor holds whatever the caller passes.
    let minute = world.mutation(owner, "minute", "m", at(110));
    assert_eq!(
        world.store.create_installation(
            &minute,
            &new_installation(
                INST,
                0,
                Some(calendar("* * * * *", MissedPolicy::RunLatest))
            ),
            &InstallBounds::UNBOUNDED,
            ok,
        ),
        Err(InstallationError::ScheduleTooFrequent {
            gap_secs: 60,
            floor_secs: 300,
            zone: "UTC".to_owned(),
            clock_change: None,
        }),
        "every minute is below the fixed floor"
    );
    assert_unchanged(&world, &before, "a refused install");

    // At the floor exactly: accepted.
    let on_floor = world.mutation(owner, "hourly", "h", at(110));
    world
        .store
        .create_installation(
            &on_floor,
            &new_installation(
                INST,
                0,
                Some(calendar("0 * * * *", MissedPolicy::RunLatest)),
            ),
            &hourly,
            ok,
        )
        .expect("an hourly schedule meets an hourly floor");

    // A five-minute installation made under the old floor keeps running
    // after the floor is raised: nothing re-checks it.
    install(
        &mut world,
        owner,
        3,
        did(41),
        0,
        Some(calendar(FIVE, MissedPolicy::RunLatest)),
    );
    let job = made(consider(&mut world, 3, 10, mark(1)));
    assert_eq!(job.period(), period(mark(1)), "still scheduled");
    // But changing it is checked against the floor in force.
    let before = snapshot(world.store.path());
    let change = world.mutation(owner, "change", "c", mark(1));
    assert!(
        matches!(
            world.store.change_installation_schedule(
                &change,
                &hex_id(3),
                &ScheduleChange::Set {
                    schedule: "*/10 * * * *".parse().expect("schedule"),
                    missed: None,
                },
                &hourly.schedule,
                ok,
            ),
            Err(InstallationError::ScheduleTooFrequent { gap_secs: 600, .. })
        ),
        "a change is checked"
    );
    assert_unchanged(&world, &before, "a refused change");
}

/// SJ8 (store): `skip` is always accepted; where the manifest says `skip`,
/// `run_latest` and an interval are `schedule_fixed`.
#[test]
fn sj8_skip_is_always_accepted_and_a_manifest_that_says_skip_fixes_the_policy() {
    let mut world = World::new();
    let owner = did(OWNER);
    prepare(&mut world, owner, OWNER);
    let skip_only = InstallBounds {
        max_per_member: 16,
        schedule: ScheduleBounds {
            min_gap_secs: 300,
            skip_only: true,
        },
    };

    let before = snapshot(world.store.path());
    let late = world.mutation(owner, "late", "l", at(110));
    assert_eq!(
        world.store.create_installation(
            &late,
            &new_installation(INST, 0, Some(calendar(FIVE, MissedPolicy::RunLatest))),
            &skip_only,
            ok,
        ),
        Err(InstallationError::ScheduleFixed),
        "run_latest where the manifest says skip"
    );
    let interval = world.mutation(owner, "interval", "i", at(110));
    assert_eq!(
        world.store.create_installation(
            &interval,
            &new_installation(INST, 300, None),
            &skip_only,
            ok,
        ),
        Err(InstallationError::ScheduleFixed),
        "an interval always runs late"
    );
    assert_unchanged(&world, &before, "a refused install");

    let skip = world.mutation(owner, "skip", "s", at(110));
    world
        .store
        .create_installation(
            &skip,
            &new_installation(INST, 0, Some(calendar(FIVE, MissedPolicy::Skip))),
            &skip_only,
            ok,
        )
        .expect("skip is accepted where the manifest says skip");
    let manual = world.mutation(owner, "manual", "m", at(110));
    world
        .store
        .create_installation(&manual, &new_installation(3, 0, None), &skip_only, ok)
        .expect("a manual installation has no schedule to run late");
    let free = world.mutation(owner, "free", "f", at(110));
    world
        .store
        .create_installation(
            &free,
            &new_installation(4, 0, Some(calendar(FIVE, MissedPolicy::Skip))),
            &InstallBounds::UNBOUNDED,
            ok,
        )
        .expect("skip is accepted where the manifest says nothing");

    // A change may not move to run_latest either.
    let before = snapshot(world.store.path());
    let change = world.mutation(owner, "to-late", "t", at(130));
    assert_eq!(
        world.store.change_installation_schedule(
            &change,
            &hex_id(INST),
            &ScheduleChange::Set {
                schedule: FIVE.parse().expect("schedule"),
                missed: Some(MissedPolicy::RunLatest),
            },
            &skip_only.schedule,
            ok,
        ),
        Err(InstallationError::ScheduleFixed),
        "a change to run_latest"
    );
    assert_unchanged(&world, &before, "a refused change");
}

/// SJ9 (store): the owner sets, pauses and resumes; each raises the
/// revision, sets the cursor and writes one record. Other signers, a
/// suspended owner and an interval installation are refused with nothing
/// written; a resend replays.
#[test]
#[expect(clippy::too_many_lines, reason = "walks every guard of one route")]
fn sj9_the_owner_sets_pauses_and_resumes_and_every_change_is_recorded() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let owner = did(OWNER);
    install(&mut world, owner, 3, did(41), 300, None);
    install(&mut world, owner, 4, did(42), 0, None);
    let stranger = did(21);
    admit_active_member(&mut world.store, stranger, 21);
    let bounds = ScheduleBounds::NONE;
    let set = |text: &str| ScheduleChange::Set {
        schedule: text.parse().expect("schedule"),
        missed: None,
    };

    let before = snapshot(world.store.path());
    let other = world.mutation(stranger, "other", "o", at(200));
    assert_eq!(
        world.store.change_installation_schedule(
            &other,
            &hex_id(INST),
            &ScheduleChange::Pause,
            &bounds,
            ok
        ),
        Err(InstallationError::NotOwner),
        "another member"
    );
    let by_admin = world.mutation(admin(), "admin", "a", at(200));
    assert_eq!(
        world.store.change_installation_schedule(
            &by_admin,
            &hex_id(INST),
            &ScheduleChange::Pause,
            &bounds,
            ok
        ),
        Err(InstallationError::NotOwner),
        "the administrator"
    );
    let unknown = world.mutation(owner, "unknown", "u", at(200));
    assert_eq!(
        world.store.change_installation_schedule(
            &unknown,
            &hex_id(99),
            &ScheduleChange::Pause,
            &bounds,
            ok
        ),
        Err(InstallationError::UnknownInstallation),
        "no such installation"
    );
    for (id, what) in [
        (3, "an interval installation"),
        (4, "a manual installation"),
    ] {
        for (n, change) in [
            set("0 * * * *"),
            ScheduleChange::Pause,
            ScheduleChange::Resume,
        ]
        .into_iter()
        .enumerate()
        {
            let fixed = world.mutation(owner, &format!("fixed-{id}-{n}"), "x", at(200));
            assert_eq!(
                world
                    .store
                    .change_installation_schedule(&fixed, &hex_id(id), &change, &bounds, ok),
                Err(InstallationError::ScheduleFixed),
                "{what}, change {n}"
            );
        }
    }
    assert_unchanged(&world, &before, "a refused change");

    // Set: new text, revision 2, cursor at the request's time.
    let change = world.mutation(owner, "set-1", "s1", at(210));
    let Outcome::Fresh { value, .. } = world
        .store
        .change_installation_schedule(&change, &hex_id(INST), &set("0 * * * *"), &bounds, ok)
        .expect("set")
    else {
        panic!("fresh");
    };
    assert_eq!(value.calendar(), Some("0 * * * *"), "new text");
    assert_eq!(value.schedule_rev(), 2, "revision raised");
    assert_eq!(
        value.schedule_cursor(),
        Some(at(210)),
        "cursor at the request"
    );
    assert_eq!(value.missed(), MissedPolicy::RunLatest, "policy kept");
    assert!(!value.schedule_paused(), "not paused");

    // The same request again answers the stored response and writes nothing.
    let before = snapshot(world.store.path());
    let resend = world.mutation(owner, "set-1", "s1", at(215));
    let replay = world
        .store
        .change_installation_schedule(&resend, &hex_id(INST), &set("0 * * * *"), &bounds, ok)
        .expect("replay");
    assert!(replay.is_replayed(), "a resend replays");
    assert_eq!(
        installation(&world, INST).schedule_rev(),
        2,
        "and raises nothing"
    );
    // Only the replay table's own record of the new event may differ.
    let after = snapshot(world.store.path());
    let touched: Vec<&String> = after.iter().filter(|row| !before.contains(row)).collect();
    assert!(
        touched.iter().all(|row| row.starts_with("request: ")),
        "a replay touches nothing but the replay table: {touched:?}"
    );

    // Set with a policy, pause, resume.
    let change = world.mutation(owner, "set-2", "s2", at(220));
    world
        .store
        .change_installation_schedule(
            &change,
            &hex_id(INST),
            &ScheduleChange::Set {
                schedule: FIVE.parse().expect("schedule"),
                missed: Some(MissedPolicy::Skip),
            },
            &bounds,
            ok,
        )
        .expect("set with a policy");
    let pause = world.mutation(owner, "pause-1", "p1", at(230));
    let Outcome::Fresh { value, .. } = world
        .store
        .change_installation_schedule(&pause, &hex_id(INST), &ScheduleChange::Pause, &bounds, ok)
        .expect("pause")
    else {
        panic!("fresh");
    };
    assert!(value.schedule_paused(), "paused");
    assert_eq!(value.schedule_rev(), 4, "revision 4");
    assert_eq!(
        value.schedule_cursor(),
        Some(at(230)),
        "cursor at the pause"
    );
    let go = world.mutation(owner, "resume-1", "r1", at(240));
    let Outcome::Fresh { value, .. } = world
        .store
        .change_installation_schedule(&go, &hex_id(INST), &ScheduleChange::Resume, &bounds, ok)
        .expect("resume")
    else {
        panic!("fresh");
    };
    assert!(!value.schedule_paused(), "resumed");
    assert_eq!(value.schedule_rev(), 5, "revision 5");
    assert_eq!(
        value.schedule_cursor(),
        Some(at(240)),
        "cursor at the resume"
    );
    assert_eq!(value.missed(), MissedPolicy::Skip, "policy as set");

    let changes = records(&world.store, action::INSTALLATION_SCHEDULE_CHANGED);
    assert_eq!(
        changes.len(),
        4,
        "one record per change, none for the replay"
    );
    let shown: Vec<_> = changes
        .iter()
        .map(|record| {
            let d = record.detail();
            (
                d["change"].as_str(),
                d["old_cron"].as_str(),
                d["new_cron"].as_str(),
                d["missed"].as_str(),
                d["paused"].as_str(),
                d["rev"].as_str(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("set", FIVE, "0 * * * *", "run_latest", "false", "2"),
            ("set", "0 * * * *", FIVE, "skip", "false", "3"),
            ("pause", FIVE, FIVE, "skip", "true", "4"),
            ("resume", FIVE, FIVE, "skip", "false", "5"),
        ],
        "old and new text, policy, paused, revision"
    );
    for record in &changes {
        assert_eq!(
            record.actor(),
            Actor::Principal(owner),
            "actor is the owner"
        );
        assert_eq!(record.detail()["target"], hex_id(INST), "target");
        assert!(record.detail().contains_key("operation_id"), "operation ID");
    }

    // A suspended owner cannot change a schedule.
    suspend(&mut world, owner, "suspend-1", at(250));
    let before = snapshot(world.store.path());
    let suspended = world.mutation(owner, "pause-2", "p2", at(251));
    assert_eq!(
        world.store.change_installation_schedule(
            &suspended,
            &hex_id(INST),
            &ScheduleChange::Pause,
            &bounds,
            ok
        ),
        Err(InstallationError::MemberNotActive),
        "a suspended owner"
    );
    assert_unchanged(&world, &before, "a suspended owner's change");
    world.store.verify_audit().expect("audit chain valid");
}

/// SJ10 (store): the installation that would pass the limit is refused
/// with nothing written; withdrawn and removed ones do not count; a member
/// above a lowered limit keeps theirs.
#[test]
fn sj10_the_installation_past_the_limit_is_refused_and_ended_ones_do_not_count() {
    let mut world = World::new();
    let owner = did(OWNER);
    prepare(&mut world, owner, OWNER);
    let limit = |max_per_member| InstallBounds {
        max_per_member,
        schedule: ScheduleBounds::NONE,
    };
    let create = |world: &mut World, id: u32, bounds: &InstallBounds| {
        let mutation = world.mutation(owner, &format!("create-{id}"), "c", at(110));
        world
            .store
            .create_installation(&mutation, &new_installation(id, 0, None), bounds, ok)
            .map(|_| ())
    };

    // Sixteen fit: `pending_consent` ones count.
    for id in 10..26 {
        create(&mut world, id, &limit(16)).expect("within the limit");
    }
    let before = snapshot(world.store.path());
    assert_eq!(
        create(&mut world, 26, &limit(16)),
        Err(InstallationError::MemberLimit {
            held: 16,
            limit: 16
        }),
        "the 17th"
    );
    assert_unchanged(&world, &before, "the 17th installation");

    // Another member is not affected by this one's count.
    let second = did(21);
    prepare(&mut world, second, 21);
    let theirs = world.mutation(second, "theirs", "t", at(110));
    world
        .store
        .create_installation(&theirs, &new_installation(60, 0, None), &limit(16), ok)
        .expect("another member has their own count");

    // A withdrawn installation frees its place.
    let withdraw = world.mutation(owner, "withdraw-10", "w", at(130));
    world
        .store
        .withdraw_installation(&withdraw, &hex_id(10), ok)
        .expect("withdraw");
    create(&mut world, 26, &limit(16)).expect("a withdrawn one does not count");
    assert_eq!(
        create(&mut world, 27, &limit(16)),
        Err(InstallationError::MemberLimit {
            held: 16,
            limit: 16
        }),
        "full again"
    );

    // Lowering the limit takes nothing away and lets nothing in.
    let before = snapshot(world.store.path());
    assert_eq!(
        create(&mut world, 27, &limit(4)),
        Err(InstallationError::MemberLimit { held: 16, limit: 4 }),
        "above a lowered limit: cannot add"
    );
    assert_unchanged(&world, &before, "a create above a lowered limit");
    let held = world
        .store
        .installations()
        .expect("all")
        .iter()
        .filter(|i| i.owner() == owner && i.state() == InstallationState::PendingConsent)
        .count();
    assert_eq!(held, 16, "and keeps what they have");

    // Removed installations do not count for the member's next generation.
    suspend(&mut world, owner, "suspend-rm", at(140));
    let remove = world.mutation(admin(), "remove-1", "r", at(141));
    world
        .store
        .remove_member(
            &remove,
            owner,
            &Removal {
                archive: stratum_store::ArchivePolicy::Waived,
                grace: std::time::Duration::from_secs(120),
            },
            |_| ok(&()),
        )
        .expect("remove");
    let removed = world
        .store
        .installations()
        .expect("all")
        .iter()
        .filter(|i| i.owner() == owner && i.state() == InstallationState::Removed)
        .count();
    assert_eq!(removed, 16, "all removed with the member");
}

// ------------------------------------------------------------ the scheduler

/// SJ12 (store): when an occurrence passes, one job is made with period
/// equal to the occurrence in minutes since the epoch and `scheduled_for`
/// set.
#[test]
fn sj12_an_occurrence_makes_one_job_with_its_minute_as_the_period() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let before = snapshot(world.store.path());
    assert_eq!(
        consider(&mut world, INST, 10, at(399)),
        CalendarPass::Idle,
        "a second before the mark"
    );
    assert_unchanged(&world, &before, "an idle pass");

    let pass = consider(&mut world, INST, 10, mark(1));
    let CalendarPass::Moved {
        job: Some(job),
        missed: None,
    } = pass
    else {
        panic!("one job and no missed record, got {pass:?}");
    };
    assert_eq!(job.id(), hex_id(10), "the identifier given");
    assert_eq!(job.period(), period(mark(1)), "period is the minute");
    assert_eq!(
        job.period() * 60,
        mark(1).as_secs(),
        "exactly the occurrence"
    );
    assert_eq!(job.scheduled_for(), Some(mark(1)), "scheduled_for");
    assert_eq!(job.state(), JobState::Pending, "pending");
    assert_eq!(
        installation(&world, INST).schedule_cursor(),
        Some(mark(1)),
        "cursor"
    );
    let created = records(&world.store, action::JOB_CREATED).remove(0);
    assert_eq!(created.actor(), Actor::System, "made by the scheduler");
    assert_eq!(
        created.detail()["scheduled_for"],
        mark(1).as_secs().to_string(),
        "job.created carries scheduled_for"
    );
    assert_eq!(
        created.detail()["period"],
        job.period().to_string(),
        "period"
    );
    assert!(missed_records(&world).is_empty(), "nothing was passed over");
}

/// SJ13 (store): an occurrence never yields two jobs: not on a second pass,
/// not across a restart, not with the clock set back past it.
#[test]
fn sj13_an_occurrence_never_yields_two_jobs() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let job = made(consider(&mut world, INST, 10, mark(1)));
    run_to_success(&mut world, did(OWNER), job.id(), 50, at(410));

    let before = snapshot(world.store.path());
    assert_eq!(
        consider(&mut world, INST, 11, at(411)),
        CalendarPass::Idle,
        "a second pass in the same period"
    );
    // A restart: the cursor is in the file, not in memory.
    let path = world.store.path().to_owned();
    world.store = Store::open(&path).expect("reopen");
    assert_eq!(
        consider(&mut world, INST, 11, at(420)),
        CalendarPass::Idle,
        "after a restart"
    );
    // The clock set back before the occurrence, then forward over it again.
    assert_eq!(
        consider(&mut world, INST, 11, at(300)),
        CalendarPass::Idle,
        "the clock set back"
    );
    assert_eq!(
        consider(&mut world, INST, 11, mark(1)),
        CalendarPass::Idle,
        "and forward to the same occurrence"
    );
    assert_unchanged(&world, &before, "a repeated pass");
    assert_eq!(jobs(&world, INST).len(), 1, "one job");

    // Even with the cursor lost, the job key refuses a second job for the
    // occurrence: a member's `run` in that minute made one already.
    let mut world = world_with(MissedPolicy::RunLatest);
    let run = world.mutation(did(OWNER), "run-1", "r", mark(1));
    world
        .store
        .run_installation(
            &run,
            &NewJob {
                id: hex_id(20),
                installation: hex_id(INST),
                period: period(mark(1)),
            },
            ok,
        )
        .expect("run");
    run_to_success(&mut world, did(OWNER), &hex_id(20), 51, at(401));
    assert_eq!(
        consider(&mut world, INST, 21, at(402)),
        CalendarPass::Moved {
            job: None,
            missed: None
        },
        "the occurrence already has a job: the cursor moves and nothing is made"
    );
    assert_eq!(jobs(&world, INST).len(), 1, "still one job");
}

/// SJ14 (store): several occurrences passed under `run_latest`: one job,
/// for the latest, one record, and no row for a passed-over occurrence.
#[test]
fn sj14_run_latest_makes_one_job_for_the_latest_and_one_record_for_the_rest() {
    let mut world = world_with(MissedPolicy::RunLatest);
    // The controller was down across marks 1 to 4.
    let pass = consider(&mut world, INST, 10, at(1_310));
    let CalendarPass::Moved {
        job: Some(job),
        missed: Some(missed),
    } = pass
    else {
        panic!("a job and a record, got {pass:?}");
    };
    assert_eq!(job.scheduled_for(), Some(mark(4)), "the latest occurrence");
    assert_eq!(job.period(), period(mark(4)), "its period");
    assert_eq!(
        (missed.first, missed.last, missed.count, missed.more),
        (mark(1), mark(3), 3, false),
        "the three before it"
    );
    assert_eq!(missed.reason, MissedReason::Downtime, "reason");
    assert_eq!(jobs(&world, INST).len(), 1, "no row per missed occurrence");
    assert_eq!(
        installation(&world, INST).schedule_cursor(),
        Some(mark(4)),
        "cursor"
    );

    let written = missed_records(&world);
    assert_eq!(written.len(), 1, "one schedule.missed record");
    let record = &written[0];
    assert_eq!(record["target"], hex_id(INST), "installation");
    assert_eq!(record["first"], mark(1).as_secs().to_string(), "first");
    assert_eq!(record["last"], mark(3).as_secs().to_string(), "last");
    assert_eq!(record["count"], "3", "count");
    assert_eq!(record["reason"], "downtime", "reason");
    assert_eq!(record["policy"], "run_latest", "policy");
    assert!(!record.contains_key("more"), "not capped");
    assert!(
        records(&world.store, action::JOB_SKIPPED).is_empty(),
        "no skipped job either"
    );
    world.store.verify_audit().expect("audit chain valid");
}

/// SJ14 (store): over 1,000 passed-over occurrences the count is 1,000 with
/// `more`.
#[test]
fn sj14_over_a_thousand_missed_occurrences_are_counted_to_the_cap_and_marked_more() {
    let mut world = world_with(MissedPolicy::RunLatest);
    // A week of downtime at five minutes: 2,016 occurrences.
    let pass = consider(&mut world, INST, 10, mark(2_016));
    let CalendarPass::Moved {
        job: Some(job),
        missed: Some(missed),
    } = pass
    else {
        panic!("a job and a record, got {pass:?}");
    };
    assert_eq!(job.scheduled_for(), Some(mark(2_016)), "the latest");
    assert_eq!(
        (missed.first, missed.last, missed.count, missed.more),
        (mark(1), mark(2_015), 1_000, true),
        "counted to the cap"
    );
    let written = missed_records(&world);
    assert_eq!(written.len(), 1, "still one record");
    assert_eq!(written[0]["count"], "1000", "count");
    assert_eq!(written[0]["more"], "true", "more");
    assert_eq!(jobs(&world, INST).len(), 1, "and one job row");
}

/// SJ14 (store): the cap is exact. A thousand passed-over occurrences are
/// counted as a thousand, not marked `more`; one further is.
#[test]
fn sj14_exactly_a_thousand_missed_occurrences_are_not_marked_more() {
    // run_latest: 1,001 occurrences, of which the latest runs.
    let mut world = world_with(MissedPolicy::RunLatest);
    let pass = consider(&mut world, INST, 10, mark(1_001));
    let CalendarPass::Moved {
        missed: Some(missed),
        ..
    } = pass
    else {
        panic!("a record, got {pass:?}");
    };
    assert_eq!(
        (missed.last, missed.count, missed.more),
        (mark(1_000), 1_000, false),
        "exactly a thousand before the one that runs"
    );
    assert!(
        !missed_records(&world)[0].contains_key("more"),
        "the record is not marked more"
    );

    // One more than that is marked.
    let mut world = world_with(MissedPolicy::RunLatest);
    let pass = consider(&mut world, INST, 10, mark(1_002));
    let CalendarPass::Moved {
        missed: Some(missed),
        ..
    } = pass
    else {
        panic!("a record, got {pass:?}");
    };
    assert_eq!(
        (missed.last, missed.count, missed.more),
        (mark(1_001), 1_000, true),
        "a thousand and one before the one that runs"
    );

    // skip, with the latest stale: every occurrence is passed over.
    for (quarters, more) in [(1_000, false), (1_001, true)] {
        let mut world = world_on(QUARTER, MissedPolicy::Skip);
        let pass = consider(&mut world, INST, 10, after(quarter(quarters), 301));
        let CalendarPass::Moved {
            job: None,
            missed: Some(missed),
        } = pass
        else {
            panic!("no job and a record, got {pass:?}");
        };
        assert_eq!(
            (missed.last, missed.count, missed.more),
            (quarter(quarters), 1_000, more),
            "{quarters} stale occurrences"
        );
    }
}

/// SJ15 (store): under `skip`, a latest occurrence more than 300 s old makes
/// no job; the cursor still moves and the record is written. A fresh one
/// runs.
#[test]
fn sj15_skip_runs_nothing_stale_but_still_moves_the_cursor_and_records() {
    let mut world = world_on(QUARTER, MissedPolicy::Skip);
    // Two occurrences passed; the latest is 301 s old.
    let pass = consider(&mut world, INST, 10, after(quarter(2), 301));
    let CalendarPass::Moved {
        job: None,
        missed: Some(missed),
    } = pass
    else {
        panic!("no job and a record, got {pass:?}");
    };
    assert_eq!(
        (missed.first, missed.last, missed.count, missed.reason),
        (quarter(1), quarter(2), 2, MissedReason::Downtime),
        "both passed over"
    );
    assert!(jobs(&world, INST).is_empty(), "no job");
    assert_eq!(
        installation(&world, INST).schedule_cursor(),
        Some(quarter(2)),
        "cursor moved"
    );
    assert_eq!(
        missed_records(&world)[0]["policy"],
        "skip",
        "policy in the record"
    );

    // Two more passed and the latest is exactly 300 s old: it runs, and the
    // one before it is recorded.
    let pass = consider(&mut world, INST, 11, after(quarter(4), 300));
    let CalendarPass::Moved {
        job: Some(job),
        missed: Some(missed),
    } = pass
    else {
        panic!("a job and a record, got {pass:?}");
    };
    assert_eq!(
        job.scheduled_for(),
        Some(quarter(4)),
        "at the edge of the grace"
    );
    assert_eq!(
        (missed.first, missed.last, missed.count),
        (quarter(3), quarter(3), 1),
        "the one before it"
    );
    assert_eq!(missed_records(&world).len(), 2, "two records in all");

    // A single stale occurrence: no job, and a record of one.
    run_to_success(&mut world, did(OWNER), job.id(), 50, after(quarter(4), 300));
    let pass = consider(&mut world, INST, 12, after(quarter(5), 301));
    let CalendarPass::Moved {
        job: None,
        missed: Some(missed),
    } = pass
    else {
        panic!("no job and a record, got {pass:?}");
    };
    assert_eq!(
        (missed.first, missed.last, missed.count),
        (quarter(5), quarter(5), 1),
        "the stale one alone"
    );
}

/// SJ16 (store): under `skip`, a job not claimed within 300 s of
/// `scheduled_for` becomes `skipped` with outcome `late` and never gets a
/// lease.
#[test]
fn sj16_a_skip_job_not_claimed_in_time_is_skipped_late_without_a_lease() {
    let mut world = world_with(MissedPolicy::Skip);
    let job = made(consider(&mut world, INST, 10, mark(1)));

    let before = snapshot(world.store.path());
    let on_time = UnixTime::from_secs(mark(1).as_secs() + 300);
    assert!(
        world
            .store
            .skip_late_jobs(on_time)
            .expect("skip")
            .is_empty(),
        "300 s is still in time"
    );
    assert_unchanged(&world, &before, "a pass with nothing late");

    let late = UnixTime::from_secs(mark(1).as_secs() + 301);
    assert_eq!(
        world.store.claim_lease(job.id(), &claim(hex_id(50), late)),
        Err(JobError::TooLate),
        "the claim refuses it in its own transaction"
    );
    assert_unchanged(&world, &before, "a refused late claim");

    let skipped = world.store.skip_late_jobs(late).expect("skip");
    assert_eq!(skipped.len(), 1, "one job skipped");
    assert_eq!(skipped[0].state(), JobState::Skipped, "skipped");
    assert_eq!(skipped[0].outcome(), Some(ResultKind::Late), "outcome late");
    assert!(
        world
            .store
            .leases_of_job(job.id())
            .expect("leases")
            .is_empty(),
        "no lease"
    );
    let record = records(&world.store, action::JOB_SKIPPED).remove(0);
    assert_eq!(
        record.detail()["outcome"],
        "late",
        "job.skipped names the outcome"
    );
    assert_eq!(record.detail()["target"], job.id(), "the job");
    assert_eq!(record.actor(), Actor::System, "actor");
    assert_eq!(
        world.store.claim_lease(job.id(), &claim(hex_id(50), late)),
        Err(JobError::JobNotPending {
            state: JobState::Skipped
        }),
        "and it is never claimed"
    );
    assert!(
        world.store.skip_late_jobs(late).expect("again").is_empty(),
        "a second pass skips nothing"
    );

    // A job that was claimed in time and waits for a retry is left alone,
    // and so is a late job of a run_latest installation.
    let mut world = world_with(MissedPolicy::Skip);
    install(
        &mut world,
        did(OWNER),
        3,
        did(41),
        0,
        Some(calendar(FIVE, MissedPolicy::RunLatest)),
    );
    let claimed = made(consider(&mut world, INST, 10, mark(1)));
    let patient = made(consider(&mut world, 3, 11, mark(1)));
    let lease = world
        .store
        .claim_lease(claimed.id(), &claim(hex_id(50), at(410)))
        .expect("claimed in time");
    world
        .store
        .start_lease(lease.id(), "stratum-job", at(411))
        .expect("start");
    world
        .store
        .end_lease_without_result(lease.id(), Some(1), at(420))
        .expect("exit without a result");
    assert!(
        world
            .store
            .skip_late_jobs(at(5_000))
            .expect("skip")
            .is_empty(),
        "a retry and a run_latest job are not late"
    );
    for id in [claimed.id(), patient.id()] {
        assert_eq!(
            world.store.job(id).expect("read").expect("job").state(),
            JobState::Pending,
            "still pending"
        );
    }
}

/// SJ17 (store): while a job of the installation is `pending` or `running`
/// no further job is made and the cursor does not move; when it ends the
/// missed-run rule applies with the reason `overlap`.
#[test]
fn sj17_occurrences_wait_behind_a_job_in_progress_and_are_recorded_as_overlap() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let job = made(consider(&mut world, INST, 10, mark(1)));

    // Pending: marks 2 and 3 pass.
    let before = snapshot(world.store.path());
    assert_eq!(
        consider(&mut world, INST, 11, mark(2)),
        CalendarPass::Waiting,
        "while pending"
    );
    assert_unchanged(&world, &before, "a waiting pass");

    // Running: still waiting.
    let mut long = claim(hex_id(50), mark(2));
    long.deadline = mark(9);
    let lease = world.store.claim_lease(job.id(), &long).expect("claim");
    world
        .store
        .start_lease(lease.id(), "stratum-job", mark(2))
        .expect("start");
    let before = snapshot(world.store.path());
    assert_eq!(
        consider(&mut world, INST, 11, mark(3)),
        CalendarPass::Waiting,
        "while running"
    );
    assert_unchanged(&world, &before, "a waiting pass");
    assert_eq!(
        installation(&world, INST).schedule_cursor(),
        Some(mark(1)),
        "cursor held"
    );

    // It ends after mark 4; the next pass runs mark 4 and records 2 and 3.
    let ended = UnixTime::from_secs(mark(4).as_secs() + 5);
    let result = JobResult {
        outcome: ResultKind::Created,
        resource: Some(format!("/pods/{}/reports/r.json", did(OWNER).to_hex())),
        sha256: Some([3; 32]),
        length: Some(1),
    };
    world
        .store
        .record_result(lease.id(), &result, [9; 32], ended, &["reports/"], |_| {
            b"{}".to_vec()
        })
        .expect("result");
    let pass = consider(&mut world, INST, 11, ended);
    let CalendarPass::Moved {
        job: Some(next),
        missed: Some(missed),
    } = pass
    else {
        panic!("a job and a record, got {pass:?}");
    };
    assert_eq!(next.scheduled_for(), Some(mark(4)), "the latest");
    assert_eq!(
        (missed.first, missed.last, missed.count, missed.reason),
        (mark(2), mark(3), 2, MissedReason::Overlap),
        "the two that fell while the job ran"
    );
    assert_eq!(
        missed_records(&world)[0]["reason"],
        "overlap",
        "in the record"
    );
    assert_eq!(jobs(&world, INST).len(), 2, "two jobs in all");
}

/// SJ18 (store): an installation never has two current leases, whatever
/// made the jobs; the claim refuses in its own transaction.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "sets up three kinds of installation and walks each claim"
)]
fn sj18_an_installation_never_has_two_current_leases() {
    let mut world = World::new();
    let owner = did(OWNER);
    prepare(&mut world, owner, OWNER);
    // Three installations: calendar, interval and manual.
    install(
        &mut world,
        owner,
        2,
        did(40),
        0,
        Some(calendar(FIVE, MissedPolicy::RunLatest)),
    );
    install(&mut world, owner, 3, did(41), 300, None);
    install(&mut world, owner, 4, did(42), 0, None);
    let generation = installation(&world, 3).generation();

    // Two jobs each. The scheduler and `run` no longer make a second job
    // of an installation while one is in progress, but a store written
    // before this step may hold one, so the second of each is made by the
    // bare transition.
    let scheduled = made(consider(&mut world, 2, 10, mark(1)));
    for (job, inst, per) in [(11, 3, 1), (12, 3, 2), (13, 4, 1), (14, 4, 2)] {
        if inst == 3 || per == 2 {
            world
                .store
                .create_job(
                    &NewJob {
                        id: hex_id(job),
                        installation: hex_id(inst),
                        period: per,
                    },
                    generation,
                    Actor::System,
                    mark(1),
                )
                .expect("interval job");
        } else {
            let run = world.mutation(owner, &format!("run-{job}"), "r", mark(1));
            world
                .store
                .run_installation(
                    &run,
                    &NewJob {
                        id: hex_id(job),
                        installation: hex_id(inst),
                        period: per,
                    },
                    ok,
                )
                .expect("manual job");
        }
    }
    let roomy = |lease| args(lease, mark(1), 64, 64);
    for (lease, job) in [
        (50, scheduled.id().to_owned()),
        (51, hex_id(11)),
        (52, hex_id(13)),
    ] {
        world
            .store
            .claim_lease(&job, &roomy(lease))
            .expect("the first job of each installation is claimed");
    }
    let before = snapshot(world.store.path());
    for (lease, job) in [(53, hex_id(12)), (54, hex_id(14))] {
        assert_eq!(
            world.store.claim_lease(&job, &roomy(lease)),
            Err(JobError::InstallationBusy),
            "a second lease of one installation"
        );
    }
    // A `run` for another period of the calendar installation is refused
    // outright while its job is in progress (SJ25).
    let run = world.mutation(owner, "run-busy", "r", mark(1));
    assert_eq!(
        world.store.run_installation(
            &run,
            &NewJob {
                id: hex_id(15),
                installation: hex_id(2),
                period: 7,
            },
            ok,
        ),
        Err(JobError::InstallationBusy),
        "run while a calendar job is in progress"
    );
    // And so is one on the interval and on the manual installation.
    for inst in [3, 4] {
        let run = world.mutation(owner, &format!("run-busy-{inst}"), "r", mark(1));
        assert_eq!(
            world.store.run_installation(
                &run,
                &NewJob {
                    id: hex_id(15),
                    installation: hex_id(inst),
                    period: 7,
                },
                ok,
            ),
            Err(JobError::InstallationBusy),
            "run while a job of installation {inst} is in progress"
        );
    }
    assert_unchanged(&world, &before, "a refused claim or run");
    assert_eq!(
        world.store.current_lease_count().expect("count"),
        3,
        "one each"
    );

    // The eligible list leaves the busy installations out.
    assert!(
        world
            .store
            .eligible_jobs(mark(1), 10, 64)
            .expect("eligible")
            .is_empty(),
        "nothing is offered for an installation with a current lease"
    );

    // When the first lease ends the second job is claimed.
    world
        .store
        .expire_lease(
            &hex_id(51),
            stratum_store::ExpiryCause::ClaimLost {
                container_started: false,
            },
            mark(1),
        )
        .expect("the first lease stops being current");
    // Job 11 went back to pending with a retry delay; job 12 is eligible now.
    assert_eq!(
        world
            .store
            .eligible_jobs(mark(1), 10, 64)
            .expect("eligible")
            .iter()
            .map(Job::id)
            .collect::<Vec<_>>(),
        [hex_id(12)],
        "the installation's next job"
    );
    world
        .store
        .claim_lease(&hex_id(12), &roomy(55))
        .expect("claimed once the installation is free");
}

/// SJ19 (store): a member holds at most the per-member number of current
/// leases, counted in the claim transaction beside the node's count.
#[test]
fn sj19_a_member_holds_at_most_the_per_member_number_of_current_leases() {
    let mut world = World::new();
    let owner = did(OWNER);
    prepare(&mut world, owner, OWNER);
    for (inst, pk) in [(2, 40), (3, 41), (4, 42)] {
        install(&mut world, owner, inst, did(pk), 0, None);
        let run = world.mutation(owner, &format!("run-{inst}"), "r", at(200));
        world
            .store
            .run_installation(
                &run,
                &NewJob {
                    id: hex_id(10 + inst),
                    installation: hex_id(inst),
                    period: 1,
                },
                ok,
            )
            .expect("run");
    }
    // The default: two per member, four on the node.
    world
        .store
        .claim_lease(&hex_id(12), &args(50, at(210), 4, 2))
        .expect("first");
    world
        .store
        .claim_lease(&hex_id(13), &args(51, at(210), 4, 2))
        .expect("second");
    let before = snapshot(world.store.path());
    assert_eq!(
        world
            .store
            .claim_lease(&hex_id(14), &args(52, at(210), 4, 2)),
        Err(JobError::MemberAtCapacity { current: 2 }),
        "the third of one member"
    );
    // The node's count is checked first.
    assert_eq!(
        world
            .store
            .claim_lease(&hex_id(14), &args(52, at(210), 2, 2)),
        Err(JobError::AtCapacity { current: 2 }),
        "the node's count comes first"
    );
    assert_unchanged(&world, &before, "a refused claim");
    assert_eq!(
        world.store.current_lease_count_of(owner).expect("count"),
        2,
        "two held"
    );
    assert!(
        world
            .store
            .eligible_jobs(at(210), 10, 2)
            .expect("eligible")
            .is_empty(),
        "a member at the cap is offered nothing"
    );

    // Another member is not held back by this one.
    let second = did(21);
    prepare(&mut world, second, 21);
    install(&mut world, second, 5, did(43), 0, None);
    let run = world.mutation(second, "run-5", "r", at(211));
    world
        .store
        .run_installation(
            &run,
            &NewJob {
                id: hex_id(15),
                installation: hex_id(5),
                period: 1,
            },
            ok,
        )
        .expect("run");
    assert_eq!(
        world
            .store
            .eligible_jobs(at(211), 10, 2)
            .expect("eligible")
            .iter()
            .map(Job::id)
            .collect::<Vec<_>>(),
        [hex_id(15)],
        "only the other member's job is offered"
    );
    world
        .store
        .claim_lease(&hex_id(15), &args(53, at(211), 4, 2))
        .expect("another member's job is claimed");
    // Raising the cap lets the third through.
    world
        .store
        .claim_lease(&hex_id(14), &args(52, at(212), 4, 3))
        .expect("a raised cap takes effect at the next claim");
}

/// SJ20 (store): with eligible jobs of two members, the member with fewer
/// current leases comes first, whichever job is older, and one member's
/// second job waits behind every other member's first.
#[test]
fn sj20_the_member_with_fewer_current_leases_is_claimed_for_first() {
    let mut world = World::new();
    let (alice, bob) = (did(20), did(21));
    prepare(&mut world, alice, 20);
    prepare(&mut world, bob, 21);
    // Alice: three installations; Bob: one.
    for (inst, pk) in [(2, 40), (3, 41), (4, 42)] {
        install(&mut world, alice, inst, did(pk), 0, None);
    }
    install(&mut world, bob, 5, did(43), 0, None);
    let run = |world: &mut World, owner: DidNostr, inst: u32, job: u32, time: UnixTime| {
        let mutation = world.mutation(owner, &format!("run-{job}"), "r", time);
        world
            .store
            .run_installation(
                &mutation,
                &NewJob {
                    id: hex_id(job),
                    installation: hex_id(inst),
                    period: 1,
                },
                ok,
            )
            .expect("run");
    };
    // Alice's jobs are all older than Bob's.
    run(&mut world, alice, 2, 12, at(200));
    run(&mut world, alice, 3, 13, at(201));
    run(&mut world, alice, 4, 14, at(202));
    run(&mut world, bob, 5, 15, at(210));
    let order = |world: &World| -> Vec<String> {
        world
            .store
            .eligible_jobs(at(220), 10, 8)
            .expect("eligible")
            .iter()
            .map(|job| job.id().to_owned())
            .collect()
    };
    assert_eq!(
        order(&world),
        [hex_id(12), hex_id(15), hex_id(13), hex_id(14)],
        "each member's first job, oldest first, before anyone's second"
    );

    // Alice holds a lease: Bob, with none, is first although his job is the
    // youngest.
    world
        .store
        .claim_lease(&hex_id(12), &args(50, at(220), 8, 8))
        .expect("claim");
    assert_eq!(
        order(&world),
        [hex_id(15), hex_id(13), hex_id(14)],
        "the member with fewer current leases first, whichever job is older"
    );
    // With one slot free, a limit of one row gives exactly Bob's job.
    assert_eq!(
        world
            .store
            .eligible_jobs(at(220), 1, 8)
            .expect("eligible")
            .iter()
            .map(Job::id)
            .collect::<Vec<_>>(),
        [hex_id(15)],
        "the one slot goes to the member with fewer leases"
    );
    // Level again once Bob holds one too: oldest first.
    world
        .store
        .claim_lease(&hex_id(15), &args(51, at(221), 8, 8))
        .expect("claim");
    assert_eq!(
        order(&world),
        [hex_id(13), hex_id(14)],
        "level: oldest first"
    );
}

/// SJ21 (store): while the owner is suspended no occurrence is considered;
/// the resume applies the missed-run rule once, in its own transaction,
/// reason `suspended`: the record, and the job for the latest when the
/// policy lets it run.
#[test]
fn sj21_a_suspension_is_caught_up_once_with_the_reason_suspended() {
    for policy in [MissedPolicy::RunLatest, MissedPolicy::Skip] {
        let mut world = world_on(QUARTER, policy);
        let owner = did(OWNER);
        suspend(&mut world, owner, "suspend-1", at(390));
        let before = snapshot(world.store.path());
        assert!(
            world
                .store
                .calendar_installations()
                .expect("calendar")
                .is_empty(),
            "a suspended owner's installation is not listed"
        );
        assert_eq!(
            consider(&mut world, INST, 10, quarter(2)),
            CalendarPass::Idle,
            "{policy}: no occurrence is considered"
        );
        assert_unchanged(&world, &before, "a pass during suspension");

        // Resumed 301 s after the third occurrence.
        let resumed = after(quarter(3), 301);
        resume(&mut world, owner, "resume-1", resumed);
        let written = missed_records(&world);
        assert_eq!(written.len(), 1, "{policy}: one record, at the resume");
        assert_eq!(written[0]["reason"], "suspended", "reason");
        assert_eq!(
            written[0]["first"],
            quarter(1).as_secs().to_string(),
            "first"
        );
        assert_eq!(
            installation(&world, INST).schedule_cursor(),
            Some(quarter(3)),
            "{policy}: the cursor is on the latest occurrence"
        );

        if policy == MissedPolicy::RunLatest {
            assert_eq!(written[0]["count"], "2", "the two before the latest");
            assert_eq!(written[0]["last"], quarter(2).as_secs().to_string(), "last");
            let made = jobs(&world, INST);
            assert_eq!(made.len(), 1, "the resume made the one catch-up job");
            assert_eq!(made[0].scheduled_for(), Some(quarter(3)), "the latest");
            assert_eq!(made[0].state(), JobState::Pending, "pending");
            assert_eq!(made[0].period(), period(quarter(3)), "its minute");
            let created = records(&world.store, action::JOB_CREATED);
            assert_eq!(created.len(), 1, "one job.created");
            assert_eq!(created[0].actor(), Actor::System, "by the node");
        } else {
            assert_eq!(written[0]["count"], "3", "all three: the latest is stale");
            assert_eq!(written[0]["last"], quarter(3).as_secs().to_string(), "last");
            assert!(jobs(&world, INST).is_empty(), "no job");
        }
        // The scheduler's next pass finds nothing left to decide.
        let before = snapshot(world.store.path());
        assert_eq!(
            consider(&mut world, INST, 11, resumed),
            CalendarPass::Idle,
            "{policy}: nothing since the cursor"
        );
        assert_unchanged(&world, &before, "the pass after a resume");
        assert_eq!(
            missed_records(&world)
                .iter()
                .filter(|record| record["reason"] == "suspended")
                .count(),
            1,
            "{policy}: applied once"
        );
        world.store.verify_audit().expect("audit chain valid");
    }
}

/// SJ21 (store), review B3: under `skip` a latest occurrence that is
/// still fresh at the resume gets its job there and then. A scheduler
/// pass that comes more than 300 s later finds nothing left to decide
/// and writes no second `schedule.missed` for that occurrence.
#[test]
fn sj21_a_pass_that_comes_late_after_a_resume_writes_no_second_record() {
    let mut world = world_on(QUARTER, MissedPolicy::Skip);
    let owner = did(OWNER);
    suspend(&mut world, owner, "suspend-1", at(390));
    // Resumed 100 s after the second occurrence: it is fresh.
    let resumed = after(quarter(2), 100);
    resume(&mut world, owner, "resume-1", resumed);
    let written = missed_records(&world);
    assert_eq!(written.len(), 1, "one record at the resume");
    assert_eq!(written[0]["count"], "1", "the first occurrence alone");
    assert_eq!(written[0]["last"], quarter(1).as_secs().to_string(), "last");
    let made = jobs(&world, INST);
    assert_eq!(made.len(), 1, "the fresh occurrence's job");
    assert_eq!(made[0].scheduled_for(), Some(quarter(2)), "the latest");

    // The scheduler's first pass comes 500 s after that occurrence.
    let before = snapshot(world.store.path());
    assert_eq!(
        consider(&mut world, INST, 10, after(quarter(2), 500)),
        CalendarPass::Idle,
        "nothing since the cursor"
    );
    assert_unchanged(&world, &before, "a late pass after a resume");
    assert_eq!(missed_records(&world).len(), 1, "no second record");

    // A second resume in the same minute draws the same identifier and
    // makes no second job: the occurrence already has one.
    suspend(&mut world, owner, "suspend-2", after(quarter(2), 510));
    resume(&mut world, owner, "resume-2", after(quarter(2), 520));
    assert_eq!(jobs(&world, INST).len(), 1, "still one job");
    world.store.verify_audit().expect("audit chain valid");
}

/// SJ21 (store): a suspension that no occurrence fell in writes no record.
#[test]
fn sj21_a_suspension_with_no_occurrence_writes_no_record() {
    let mut world = world_with(MissedPolicy::RunLatest);
    suspend(&mut world, did(OWNER), "suspend-1", at(200));
    resume(&mut world, did(OWNER), "resume-1", at(300));
    assert!(missed_records(&world).is_empty(), "nothing fell");
    let job = made(consider(&mut world, INST, 10, mark(1)));
    assert_eq!(
        job.scheduled_for(),
        Some(mark(1)),
        "the schedule carries on"
    );
}

/// SJ22 (store): while the installation's key is disabled after a restore
/// no calendar job is made; the owner's resume sets the cursor to that
/// moment, records the reason `key_disabled`, and nothing earlier runs.
#[test]
fn sj22_a_disabled_key_makes_no_calendar_job_and_resume_starts_from_now() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let owner = did(OWNER);
    world
        .store
        .mark_all_app_keys_restored_with_operation(at(300), "restore-1")
        .expect("restore");
    let before = snapshot(world.store.path());
    assert!(
        world
            .store
            .calendar_installations()
            .expect("calendar")
            .is_empty(),
        "not listed while the key is disabled"
    );
    assert_eq!(
        consider(&mut world, INST, 10, mark(3)),
        CalendarPass::Idle,
        "no calendar job while the key is disabled"
    );
    assert_unchanged(&world, &before, "a pass with the key disabled");

    let resumed = UnixTime::from_secs(mark(3).as_secs() + 10);
    let mutation = world.mutation(owner, "resume-inst", "r", resumed);
    let Outcome::Fresh { value, .. } = world
        .store
        .resume_installation_after_restore(&mutation, &hex_id(INST), ok)
        .expect("resume")
    else {
        panic!("fresh");
    };
    assert_eq!(
        value.installation.schedule_cursor(),
        Some(resumed),
        "the cursor is the moment of the resume"
    );
    let written = missed_records(&world);
    assert_eq!(written.len(), 1, "one record");
    assert_eq!(written[0]["reason"], "key_disabled", "reason");
    assert_eq!(written[0]["count"], "3", "marks 1 to 3");
    assert_eq!(written[0]["first"], mark(1).as_secs().to_string(), "first");
    assert_eq!(written[0]["last"], mark(3).as_secs().to_string(), "last");

    // Nothing earlier runs, even under run_latest.
    assert_eq!(
        consider(&mut world, INST, 10, resumed),
        CalendarPass::Idle,
        "nothing stale runs"
    );
    assert!(
        jobs(&world, INST).is_empty(),
        "no job for an earlier occurrence"
    );
    let job = made(consider(&mut world, INST, 10, mark(4)));
    assert_eq!(
        job.scheduled_for(),
        Some(mark(4)),
        "the next occurrence runs"
    );
    assert_eq!(missed_records(&world).len(), 1, "and no further record");
}

/// Issue #46 (S2): the owner's resume after a restore raises the durable
/// floor to the moment of the resume, as the other boundary transitions do.
#[test]
fn issue_46_resume_after_a_restore_raises_the_floor() {
    let mut world = world_with(MissedPolicy::RunLatest);
    world
        .store
        .mark_all_app_keys_restored_with_operation(at(300), "restore-1")
        .expect("restore");
    let resumed = UnixTime::from_secs(mark(3).as_secs() + 10);
    let mutation = world.mutation(did(OWNER), "resume-inst-46", "r", resumed);
    world
        .store
        .resume_installation_after_restore(&mutation, &hex_id(INST), ok)
        .expect("resume");
    assert_eq!(
        installation(&world, INST).schedule_floor(),
        Some(resumed),
        "the resume raises the floor to its own time"
    );
}

/// SJ23 (store): a withdrawn or removed installation, and one whose
/// application is disabled, has no further occurrence; one whose
/// application is merely withdrawn continues.
#[test]
fn sj23_ended_installations_have_no_further_occurrence_and_a_withdrawn_application_continues() {
    // Withdrawn by its owner.
    let mut world = world_with(MissedPolicy::RunLatest);
    let withdraw = world.mutation(did(OWNER), "withdraw", "w", at(300));
    world
        .store
        .withdraw_installation(&withdraw, &hex_id(INST), ok)
        .expect("withdraw");
    let before = snapshot(world.store.path());
    assert_eq!(
        consider(&mut world, INST, 10, mark(2)),
        CalendarPass::Idle,
        "withdrawn"
    );
    assert!(
        world
            .store
            .calendar_installations()
            .expect("list")
            .is_empty(),
        "not listed"
    );
    assert_unchanged(&world, &before, "a pass over a withdrawn installation");

    // Removed with its member.
    let mut world = world_with(MissedPolicy::RunLatest);
    suspend(&mut world, did(OWNER), "suspend", at(300));
    let remove = world.mutation(admin(), "remove", "r", at(301));
    world
        .store
        .remove_member(
            &remove,
            did(OWNER),
            &Removal {
                archive: stratum_store::ArchivePolicy::Waived,
                grace: std::time::Duration::from_secs(120),
            },
            |_| ok(&()),
        )
        .expect("remove");
    let before = snapshot(world.store.path());
    assert_eq!(
        consider(&mut world, INST, 10, mark(2)),
        CalendarPass::Idle,
        "removed"
    );
    assert_unchanged(&world, &before, "a pass over a removed installation");

    // Application disabled: terminal.
    let mut world = world_with(MissedPolicy::RunLatest);
    let disable = world.mutation(admin(), "disable", "d", at(300));
    world
        .store
        .disable_application(&disable, &hex_id(APP), |_| ok(&()))
        .expect("disable");
    let before = snapshot(world.store.path());
    assert_eq!(
        consider(&mut world, INST, 10, mark(2)),
        CalendarPass::Idle,
        "disabled"
    );
    assert!(
        world
            .store
            .calendar_installations()
            .expect("list")
            .is_empty(),
        "not listed"
    );
    assert_unchanged(&world, &before, "a pass over a disabled application");

    // Application withdrawn: existing installations keep their schedules.
    let mut world = world_with(MissedPolicy::RunLatest);
    let withdraw = world.mutation(admin(), "withdraw-app", "w", at(300));
    world
        .store
        .withdraw_application(&withdraw, &hex_id(APP), |_| ok(&()))
        .expect("withdraw application");
    let job = made(consider(&mut world, INST, 10, mark(1)));
    assert_eq!(job.scheduled_for(), Some(mark(1)), "it continues");
    assert_eq!(
        world.store.calendar_installations().expect("list").len(),
        1,
        "listed"
    );
}

/// SJ24 (store): a paused schedule makes no job; `run` still works;
/// resuming runs nothing that fell during the pause.
#[test]
fn sj24_a_paused_schedule_makes_no_job_and_resuming_runs_nothing_from_the_pause() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let owner = did(OWNER);
    let pause = world.mutation(owner, "pause", "p", at(300));
    world
        .store
        .change_installation_schedule(
            &pause,
            &hex_id(INST),
            &ScheduleChange::Pause,
            &ScheduleBounds::NONE,
            ok,
        )
        .expect("pause");
    let before = snapshot(world.store.path());
    assert_eq!(
        consider(&mut world, INST, 10, mark(3)),
        CalendarPass::Idle,
        "paused"
    );
    assert!(
        world
            .store
            .calendar_installations()
            .expect("list")
            .is_empty(),
        "not listed"
    );
    assert_unchanged(&world, &before, "a pass over a paused schedule");

    // A manual run still works while paused.
    let run = world.mutation(owner, "run-paused", "r", mark(3));
    let Outcome::Fresh {
        value: JobCreate::Created(manual),
        ..
    } = world
        .store
        .run_installation(
            &run,
            &NewJob {
                id: hex_id(20),
                installation: hex_id(INST),
                period: period(at(1_015)),
            },
            ok,
        )
        .expect("run while paused")
    else {
        panic!("a new job");
    };
    assert_eq!(
        manual.scheduled_for(),
        None,
        "a manual run has no scheduled_for"
    );
    run_to_success(&mut world, owner, manual.id(), 50, mark(3));

    // Resumed after mark 4: marks 1 to 4 fell during the pause; none runs.
    let resumed = UnixTime::from_secs(mark(4).as_secs() + 30);
    let go = world.mutation(owner, "resume", "g", resumed);
    world
        .store
        .change_installation_schedule(
            &go,
            &hex_id(INST),
            &ScheduleChange::Resume,
            &ScheduleBounds::NONE,
            ok,
        )
        .expect("resume");
    assert_eq!(
        consider(&mut world, INST, 11, resumed),
        CalendarPass::Idle,
        "nothing stale"
    );
    assert!(
        missed_records(&world).is_empty(),
        "a pause is not a missed run"
    );
    let job = made(consider(&mut world, INST, 11, mark(5)));
    assert_eq!(
        job.scheduled_for(),
        Some(mark(5)),
        "the next occurrence after the resume"
    );
    assert_eq!(
        jobs(&world, INST).len(),
        2,
        "the manual run and the one after the resume"
    );
}

/// SJ25 (store): `run` in the minute of a scheduled occurrence returns that
/// job; while a job is `pending` or `running` another period is refused.
#[test]
fn sj25_run_returns_the_occurrences_job_and_is_refused_while_a_job_is_in_progress() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let owner = did(OWNER);
    let scheduled = made(consider(&mut world, INST, 10, mark(1)));
    let run = |world: &mut World, op: &str, job: u32, period: u64, time: UnixTime| {
        let mutation = world.mutation(owner, op, op, time);
        world.store.run_installation(
            &mutation,
            &NewJob {
                id: hex_id(job),
                installation: hex_id(INST),
                period,
            },
            ok,
        )
    };
    // In the occurrence's minute: the scheduled job, and nothing written
    // but the stored response.
    let same = run(&mut world, "run-same", 20, period(mark(1)), at(430)).expect("run");
    let Outcome::Fresh {
        value: JobCreate::Existing(job),
        ..
    } = same
    else {
        panic!("the existing job");
    };
    assert_eq!(job.id(), scheduled.id(), "the occurrence's job");
    assert_eq!(jobs(&world, INST).len(), 1, "no second job");

    // Another minute while that job is pending: refused, nothing written.
    let before = snapshot(world.store.path());
    assert_eq!(
        run(&mut world, "run-busy", 21, period(at(460)), at(460)).map(|_| ()),
        Err(JobError::InstallationBusy),
        "while a job is pending"
    );
    assert_unchanged(&world, &before, "a refused run");

    // Once it has ended, a run for the current minute is a new job.
    run_to_success(&mut world, owner, scheduled.id(), 50, at(470));
    let next = run(&mut world, "run-next", 22, period(at(520)), at(520)).expect("run");
    assert!(
        matches!(
            next,
            Outcome::Fresh {
                value: JobCreate::Created(_),
                ..
            }
        ),
        "a new job once the installation is free"
    );
}

// ------------------------------------------------ review fixes (slice 1)

const INTERVAL: u32 = 3;
const MANUAL: u32 = 4;

/// One member with an `active` interval installation on 300 s. Consent is
/// at `at(120)`, so the anchor is `at(100)` and period `n` ends at
/// `mark(n + 1)`.
fn interval_world() -> World {
    let mut world = World::new();
    prepare(&mut world, did(OWNER), OWNER);
    install(&mut world, did(OWNER), INTERVAL, did(41), 300, None);
    world
}

fn consider_interval(world: &mut World, job: u32, now: UnixTime) -> IntervalPass {
    world
        .store
        .consider_interval(&hex_id(INTERVAL), &hex_id(job), now)
        .expect("consider interval")
}

/// The job an interval pass made, with what else it reports.
fn made_interval(pass: IntervalPass) -> (Job, Option<stratum_store::MissedRun>, bool) {
    match pass {
        IntervalPass::Made {
            job,
            missed,
            clock_stepped,
        } => (*job, missed, clock_stepped),
        other => panic!("a job must be made, got {other:?}"),
    }
}

fn run_manual(
    world: &mut World,
    installation: u32,
    operation: &str,
    job: u32,
    period: u64,
    now: UnixTime,
) -> Result<Outcome<JobCreate>, JobError> {
    let mutation = world.mutation(did(OWNER), operation, &period.to_string(), now);
    world.store.run_installation(
        &mutation,
        &NewJob {
            id: hex_id(job),
            installation: hex_id(installation),
            period,
        },
        ok,
    )
}

/// SJ40 (store), review A1: while a job of an interval installation is
/// `pending` or `running` no further job is made, however many periods
/// end; when it ends the latest ended period runs and the others are
/// counted in one `schedule.missed`, with no row each.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one installation followed through a long run, an overlap and a downtime"
)]
fn sj40_an_interval_makes_no_job_behind_one_in_progress_and_counts_what_it_passed_over() {
    let mut world = interval_world();
    let owner = did(OWNER);
    let before = snapshot(world.store.path());
    assert_eq!(
        consider_interval(&mut world, 10, at(399)),
        IntervalPass::Idle,
        "no period has ended"
    );
    assert_unchanged(&world, &before, "a pass with nothing due");

    let (first, missed, stepped) = made_interval(consider_interval(&mut world, 10, mark(1)));
    assert_eq!(first.period(), 0, "period 0 ended at the first mark");
    assert_eq!(
        first.scheduled_for(),
        None,
        "an interval job has no occurrence"
    );
    assert_eq!((missed, stepped), (None, false), "nothing passed over");

    // The job waits, then runs, across three more periods: no job is made
    // and nothing is written.
    let before = snapshot(world.store.path());
    for now in [mark(2), mark(3)] {
        assert_eq!(
            consider_interval(&mut world, 11, now),
            IntervalPass::Waiting,
            "behind a pending job"
        );
    }
    assert_unchanged(&world, &before, "passes behind a pending job");
    let lease = world
        .store
        .claim_lease(first.id(), &claim(hex_id(50), mark(3)))
        .expect("claim");
    world
        .store
        .start_lease(lease.id(), "stratum-job", mark(3))
        .expect("start");
    let before = snapshot(world.store.path());
    assert_eq!(
        consider_interval(&mut world, 11, mark(4)),
        IntervalPass::Waiting,
        "behind a running job"
    );
    assert_unchanged(&world, &before, "a pass behind a running job");
    assert_eq!(jobs(&world, INTERVAL).len(), 1, "one job, not a queue");

    // It ends after the fourth mark: period 3 runs, periods 1 and 2 are
    // counted once.
    let ended = after(mark(4), 10);
    world
        .store
        .record_result(
            lease.id(),
            &JobResult {
                outcome: ResultKind::Created,
                resource: Some(format!("/pods/{}/reports/r.json", owner.to_hex())),
                sha256: Some([3; 32]),
                length: Some(42),
            },
            [9; 32],
            ended,
            &["reports/"],
            |_| b"{}".to_vec(),
        )
        .expect("result");
    let (next, missed, stepped) = made_interval(consider_interval(&mut world, 11, after(ended, 1)));
    assert_eq!(next.period(), 3, "the latest ended period");
    assert!(!stepped, "no clock step");
    let missed = missed.expect("periods were passed over");
    assert_eq!(
        (missed.first, missed.last, missed.count, missed.more),
        (mark(2), mark(3), 2, false),
        "periods 1 and 2, by the time each ended"
    );
    assert_eq!(
        missed.reason,
        MissedReason::Overlap,
        "a job was in progress"
    );
    let written = missed_records(&world);
    assert_eq!(written.len(), 1, "one record");
    assert_eq!(written[0]["first_period"], "1", "first period");
    assert_eq!(written[0]["last_period"], "2", "last period");
    assert_eq!(written[0]["count"], "2", "count");
    assert_eq!(written[0]["reason"], "overlap", "reason");
    assert_eq!(written[0]["target"], hex_id(INTERVAL), "the installation");
    let all = jobs(&world, INTERVAL);
    assert_eq!(
        all.iter().map(Job::period).collect::<Vec<_>>(),
        [0, 3],
        "no row for a passed-over period"
    );
    assert!(
        records(&world.store, action::JOB_SKIPPED).is_empty(),
        "and no job.skipped"
    );
    assert_eq!(
        consider_interval(&mut world, 12, after(ended, 2)),
        IntervalPass::Idle,
        "nothing further has ended"
    );

    // After downtime with no job in progress the reason is `downtime`.
    run_to_success(&mut world, owner, next.id(), 51, after(ended, 20));
    let (late, missed, _) = made_interval(consider_interval(&mut world, 12, mark(8)));
    assert_eq!(late.period(), 7, "the latest ended period");
    let missed = missed.expect("periods 4 to 6");
    assert_eq!(
        (missed.first, missed.last, missed.count, missed.reason),
        (mark(5), mark(7), 3, MissedReason::Downtime),
        "three periods, nothing was running"
    );
    // A passed-over period has no row, so its owner may still run it.
    run_to_success(&mut world, owner, late.id(), 52, after(mark(8), 5));
    let by_hand = run_manual(&mut world, INTERVAL, "run-5", 13, 5, after(mark(8), 6)).expect("run");
    assert!(
        matches!(
            by_hand,
            Outcome::Fresh {
                value: JobCreate::Created(_),
                ..
            }
        ),
        "a passed-over period can be run by hand"
    );
    world.store.verify_audit().expect("audit chain valid");
}

/// SJ41 (store), review A1: a member's `run` is refused while a job of
/// the installation is `pending` or `running`, on a manual and on an
/// interval installation as on a calendar one; the job of the period
/// named is still returned.
#[test]
fn sj41_run_is_refused_while_a_job_is_in_progress_on_every_kind_of_installation() {
    let mut world = interval_world();
    let owner = did(OWNER);
    install(&mut world, owner, MANUAL, did(42), 0, None);
    for installation in [INTERVAL, MANUAL] {
        let tag = format!("{installation}");
        let first = run_manual(
            &mut world,
            installation,
            &format!("run-a-{tag}"),
            20 + installation,
            1,
            at(200),
        )
        .expect("the first run");
        let Outcome::Fresh {
            value: JobCreate::Created(job),
            ..
        } = first
        else {
            panic!("a new job");
        };
        let before = snapshot(world.store.path());
        assert_eq!(
            run_manual(
                &mut world,
                installation,
                &format!("run-b-{tag}"),
                30 + installation,
                2,
                at(201)
            )
            .map(|_| ()),
            Err(JobError::InstallationBusy),
            "installation {installation}: a second run while the first is pending"
        );
        assert_unchanged(&world, &before, "a refused run");
        let same = run_manual(
            &mut world,
            installation,
            &format!("run-c-{tag}"),
            40 + installation,
            1,
            at(202),
        )
        .expect("the period that has a job");
        assert!(
            matches!(same, Outcome::Fresh { value: JobCreate::Existing(ref found), .. }
                if found.id() == job.id()),
            "the existing job is returned"
        );
        run_to_success(&mut world, owner, job.id(), 50 + installation, at(210));
        let next = run_manual(
            &mut world,
            installation,
            &format!("run-d-{tag}"),
            60 + installation,
            2,
            at(211),
        )
        .expect("a run once the installation is free");
        assert!(
            matches!(
                next,
                Outcome::Fresh {
                    value: JobCreate::Created(_),
                    ..
                }
            ),
            "a new job once the first has ended"
        );
    }
    assert_eq!(jobs(&world, MANUAL).len(), 2, "two jobs, one at a time");
}

/// SJ42 (store), review B0b: a cursor more than 300 s after the node's
/// time, as a clock stepped forward and back leaves it, is set to the
/// node's time with one record, and the schedule runs on; a smaller
/// difference is left alone.
#[test]
fn sj42_a_cursor_left_ahead_by_a_stepped_clock_is_set_back_and_recorded() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let owner = did(OWNER);
    // The clock jumps a day ahead: the latest occurrence there runs.
    let ahead = after(mark(1), 86_400);
    let early = made(consider(&mut world, INST, 10, ahead));
    assert_eq!(
        early.scheduled_for(),
        Some(ahead),
        "the latest under that clock"
    );
    run_to_success(&mut world, owner, early.id(), 50, ahead);
    assert_eq!(
        installation(&world, INST).schedule_cursor(),
        Some(ahead),
        "the cursor is a day ahead"
    );

    // The clock is corrected. Without the reset the schedule would be idle
    // for a day.
    let reset = consider(&mut world, INST, 11, mark(2));
    assert_eq!(
        reset,
        CalendarPass::Reset {
            from: ahead,
            to: mark(2)
        },
        "the cursor is set back"
    );
    assert_eq!(
        installation(&world, INST).schedule_cursor(),
        Some(mark(2)),
        "to the node's time"
    );
    let resets = records(&world.store, action::SCHEDULE_CURSOR_RESET);
    assert_eq!(resets.len(), 1, "one record");
    assert_eq!(resets[0].actor(), Actor::System, "by the node");
    assert_eq!(
        resets[0].detail()["from"],
        ahead.as_secs().to_string(),
        "from"
    );
    assert_eq!(
        resets[0].detail()["to"],
        mark(2).as_secs().to_string(),
        "to"
    );
    assert_eq!(
        resets[0].detail()["target"],
        hex_id(INST),
        "the installation"
    );
    assert_eq!(jobs(&world, INST).len(), 1, "the reset makes no job");

    // The schedule runs on from its next occurrence.
    let before = snapshot(world.store.path());
    assert_eq!(
        consider(&mut world, INST, 11, after(mark(2), 60)),
        CalendarPass::Idle,
        "nothing until the next occurrence"
    );
    assert_unchanged(&world, &before, "a pass after the reset");
    let next = made(consider(&mut world, INST, 11, mark(3)));
    assert_eq!(
        next.scheduled_for(),
        Some(mark(3)),
        "the next occurrence runs"
    );
    run_to_success(&mut world, owner, next.id(), 51, mark(3));

    // When the day ahead comes round, its occurrence has its job already.
    let again = consider(&mut world, INST, 12, ahead);
    let CalendarPass::Moved { job: None, .. } = again else {
        panic!("the occurrence that already ran gets no second job, got {again:?}");
    };

    // A clock set back by no more than the slack leaves the cursor: the
    // schedule is idle until the clock catches up.
    let before = snapshot(world.store.path());
    let back = UnixTime::from_secs(ahead.as_secs() - CLOCK_STEP_SLACK_SECS);
    assert_eq!(
        consider(&mut world, INST, 13, back),
        CalendarPass::Idle,
        "within the slack"
    );
    assert_unchanged(&world, &before, "a small step back");
    world.store.verify_audit().expect("audit chain valid");
}

/// Issue #46: a durable per-installation `schedule_floor` prevents a backward
/// clock step from re-opening occurrences that fell while paused or before
/// consent, while still allowing a forward-stepped cursor to reset down to
/// `max(now, floor)` (SJ42).
#[test]
fn issue_46_backward_clock_step_never_reopens_paused_or_pre_consent_occurrences() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let owner = did(OWNER);
    // Consent happened at mark(0), so schedule_floor starts at mark(0).
    let inst = installation(&world, INST);
    assert_eq!(inst.schedule_floor(), inst.activated_at());

    // Pause across mark(1) and mark(2), then resume at mark(3) (15 min later).
    let pause_at = after(mark(0), 60);
    let pause_m = world.mutation(owner, "pause-46", "p", pause_at);
    world
        .store
        .change_installation_schedule(
            &pause_m,
            &hex_id(INST),
            &ScheduleChange::Pause,
            &ScheduleBounds::NONE,
            ok,
        )
        .expect("pause");
    let resume_at = after(mark(3), 10);
    let resume_m = world.mutation(owner, "resume-46", "r", resume_at);
    world
        .store
        .change_installation_schedule(
            &resume_m,
            &hex_id(INST),
            &ScheduleChange::Resume,
            &ScheduleBounds::NONE,
            ok,
        )
        .expect("resume");
    assert_eq!(
        installation(&world, INST).schedule_floor(),
        Some(resume_at),
        "resume raises the durable floor"
    );

    // Step the clock back 10 minutes into the paused window (past CLOCK_STEP_SLACK_SECS):
    // cursor must NOT reset below schedule_floor, so mark(1)..=mark(3) are never re-opened.
    let stepped_back = after(mark(1), 30);
    assert_eq!(
        consider(&mut world, INST, 20, stepped_back),
        CalendarPass::Held {
            until: before(resume_at, CLOCK_STEP_SLACK_SECS)
        },
        "clock step below floor holds the schedule and does not reset the cursor"
    );
    assert_eq!(
        consider(&mut world, INST, 20, stepped_back),
        CalendarPass::Idle,
        "the hold is recorded once"
    );
    assert_eq!(records(&world.store, action::SCHEDULE_CURSOR_HELD).len(), 1);
    assert_eq!(
        installation(&world, INST).schedule_cursor(),
        Some(resume_at),
        "cursor stays at floor"
    );
    assert!(jobs(&world, INST).is_empty(), "no paused occurrence ran");

    // Even if the clock later jumps forward to mark(10) and then steps back to
    // before resume_at, the reset clamps at schedule_floor (resume_at), not now.
    let jumped = mark(10);
    let j = made(consider(&mut world, INST, 21, jumped));
    run_to_success(&mut world, owner, j.id(), 60, jumped);
    let reset = consider(&mut world, INST, 22, stepped_back);
    assert_eq!(
        reset,
        CalendarPass::Reset {
            from: jumped,
            to: resume_at,
        },
        "reset clamps at schedule_floor"
    );
    assert_eq!(
        installation(&world, INST).schedule_cursor(),
        Some(resume_at),
        "cursor clamped at floor"
    );
    world.store.verify_audit().expect("audit chain valid");
}

/// SJ42 (store), review B0b: an interval job whose period has not ended,
/// made while the clock was ahead, does not stall the schedule until its
/// time arrives; when it does arrive that job is the period's job.
#[test]
fn sj42_an_interval_job_for_a_period_to_come_does_not_stall_the_schedule() {
    let mut world = interval_world();
    let owner = did(OWNER);
    // A day ahead, period 288 has ended: 288 periods and the one before.
    let ahead = after(mark(1), 86_400);
    let (early, _, _) = made_interval(consider_interval(&mut world, 10, ahead));
    assert_eq!(
        early.period(),
        288,
        "the latest ended period under that clock"
    );
    run_to_success(&mut world, owner, early.id(), 50, ahead);

    // The clock is corrected to the second mark: period 1 has ended and
    // has no job, and the job for period 288 is not where the schedule
    // has got to.
    let (next, missed, stepped) = made_interval(consider_interval(&mut world, 11, mark(2)));
    assert_eq!(next.period(), 1, "the latest period that really ended");
    assert!(stepped, "the pass says a job lies ahead of the clock");
    assert_eq!(
        missed.map(|missed| (missed.first, missed.count)),
        Some((mark(1), 1)),
        "period 0 is counted"
    );
    run_to_success(&mut world, owner, next.id(), 51, mark(2));
    let (third, _, _) = made_interval(consider_interval(&mut world, 12, mark(3)));
    assert_eq!(third.period(), 2, "and the schedule carries on");
    run_to_success(&mut world, owner, third.id(), 52, mark(3));

    // When period 288 really ends it already has its job.
    let before = snapshot(world.store.path());
    assert_eq!(
        consider_interval(&mut world, 13, ahead),
        IntervalPass::Idle,
        "no second job for the period made early"
    );
    assert_unchanged(&world, &before, "the period made early comes round");

    // A member's `run` for a period to come does not stall it either.
    let far = run_manual(&mut world, INTERVAL, "run-far", 14, 5_000, after(ahead, 1)).expect("run");
    let Outcome::Fresh {
        value: JobCreate::Created(far),
        ..
    } = far
    else {
        panic!("a new job");
    };
    run_to_success(&mut world, owner, far.id(), 53, after(ahead, 2));
    let (after_far, _, stepped) =
        made_interval(consider_interval(&mut world, 15, after(ahead, 300)));
    assert_eq!(after_far.period(), 289, "the next period still runs");
    assert!(stepped, "and the pass says a job lies ahead");
}

/// SJ43 (store), review A4 and B1: a pass with nothing due takes no write
/// lock. Another connection holds the write lock throughout; a pass that
/// asked for it would wait ten seconds and fail.
#[test]
fn sj43_a_pass_with_nothing_due_takes_no_write_lock() {
    let mut world = world_with(MissedPolicy::Skip);
    let owner = did(OWNER);
    install(&mut world, owner, INTERVAL, did(41), 300, None);
    // One job in progress on each, so the passes below answer `Waiting`.
    let calendar_job = made(consider(&mut world, INST, 10, mark(1)));
    made_interval(consider_interval(&mut world, 11, mark(1)));
    for (job, lease) in [(calendar_job.id().to_owned(), 50), (hex_id(11), 51)] {
        world
            .store
            .claim_lease(&job, &args(lease, mark(1), 8, 8))
            .expect("claim");
    }

    let writer = raw(world.store.path());
    writer
        .execute_batch("BEGIN IMMEDIATE")
        .expect("another connection takes the write lock");
    let started = std::time::Instant::now();
    // Nothing since the cursor, nothing ended since the last period.
    assert_eq!(
        consider(&mut world, INST, 12, after(mark(1), 30)),
        CalendarPass::Idle,
        "calendar, nothing due"
    );
    assert_eq!(
        consider_interval(&mut world, 13, after(mark(1), 30)),
        IntervalPass::Idle,
        "interval, nothing due"
    );
    // Something due, behind a job in progress.
    assert_eq!(
        consider(&mut world, INST, 12, mark(2)),
        CalendarPass::Waiting,
        "calendar, waiting"
    );
    assert_eq!(
        consider_interval(&mut world, 13, mark(2)),
        IntervalPass::Waiting,
        "interval, waiting"
    );
    // No late job: the calendar job was claimed in time.
    assert!(
        world
            .store
            .skip_late_jobs(after(mark(1), 2_000))
            .expect("late jobs")
            .is_empty(),
        "no late job"
    );
    // The scheduler's reads.
    world.store.calendar_installations().expect("calendar list");
    world
        .store
        .scheduled_installations()
        .expect("interval list");
    world.store.eligible_jobs(mark(2), 16, 2).expect("eligible");
    world.store.current_lease_count().expect("count");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "none of them waited for the lock"
    );
    writer.execute_batch("ROLLBACK").expect("release");
}

/// SJ44 (store), review B2: an installation's schedule takes ten changes
/// in the hour that begins with the first; the next is refused and writes
/// nothing, and the hour after takes ten more.
#[test]
fn sj44_an_installations_schedule_takes_ten_changes_an_hour() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let owner = did(OWNER);
    install(
        &mut world,
        owner,
        5,
        did(43),
        0,
        Some(calendar(FIVE, MissedPolicy::RunLatest)),
    );
    let change = |world: &mut World, n: u64, id: u32, time: UnixTime| {
        let action = if n.is_multiple_of(2) {
            ScheduleChange::Pause
        } else {
            ScheduleChange::Resume
        };
        let mutation = world.mutation(owner, &format!("change-{id}-{n}"), "c", time);
        world
            .store
            .change_installation_schedule(
                &mutation,
                &hex_id(id),
                &action,
                &ScheduleBounds::NONE,
                ok,
            )
            .map(|_| ())
    };
    let first = at(1_000);
    for n in 0..SCHEDULE_CHANGES_PER_HOUR {
        change(&mut world, n, INST, after(first, n * 60)).expect("within the limit");
    }
    let before = snapshot(world.store.path());
    let window_end = after(first, SCHEDULE_CHANGE_WINDOW_SECS);
    assert_eq!(
        change(&mut world, 100, INST, after(first, 3_599)),
        Err(InstallationError::ScheduleChangedTooOften {
            retry_at: window_end
        }),
        "the eleventh within the hour"
    );
    assert_unchanged(&world, &before, "a refused change");
    assert_eq!(
        installation(&world, INST).schedule_rev(),
        1 + SCHEDULE_CHANGES_PER_HOUR,
        "ten changes took effect"
    );
    // The limit is per installation.
    change(&mut world, 0, 5, after(first, 3_599)).expect("another installation's own count");
    // A new hour begins with the next change.
    for n in 0..SCHEDULE_CHANGES_PER_HOUR {
        change(&mut world, 200 + n, INST, after(window_end, n)).expect("the next hour");
    }
    assert_eq!(
        change(&mut world, 300, INST, after(window_end, 60))
            .map_err(|err| matches!(err, InstallationError::ScheduleChangedTooOften { .. })),
        Err(true),
        "and it has its own limit"
    );
    assert_eq!(
        records(&world.store, action::INSTALLATION_SCHEDULE_CHANGED).len(),
        21,
        "one record for each change that took effect"
    );
    world.store.verify_audit().expect("audit chain valid");
}

/// SJ18 (store), review B0a: the leases a claim waits on are the job's
/// own and the latest lease of its installation, whichever job that was
/// for; a current lease among them means nothing is claimed.
#[test]
fn sj18_a_claim_waits_on_the_latest_lease_of_its_installation() {
    let mut world = interval_world();
    let generation = installation(&world, INTERVAL).generation();
    let ids = |leases: Vec<Lease>| {
        leases
            .iter()
            .map(|lease| lease.id().to_owned())
            .collect::<Vec<_>>()
    };
    // Two pending jobs of one installation, as a store written before this
    // step may hold.
    for (job, period) in [(10, 1), (11, 2)] {
        world
            .store
            .create_job(
                &NewJob {
                    id: hex_id(job),
                    installation: hex_id(INTERVAL),
                    period,
                },
                generation,
                Actor::System,
                at(200),
            )
            .expect("job");
    }
    assert!(
        world
            .store
            .leases_before_claim(&hex_id(11))
            .expect("leases")
            .is_empty(),
        "no lease yet"
    );
    world
        .store
        .claim_lease(&hex_id(10), &args(50, at(200), 8, 8))
        .expect("claim the first job");
    assert_eq!(
        ids(world
            .store
            .leases_before_claim(&hex_id(11))
            .expect("leases")),
        [hex_id(50)],
        "the other job's lease, current"
    );
    // It expires; the first job goes back to `pending` with a delay, so
    // the second job is the one eligible. Its claim must wait for lease 50
    // to be settled, though it has no lease of its own.
    world
        .store
        .expire_lease(&hex_id(50), ExpiryCause::Deadline, at(900))
        .expect("expire");
    assert_eq!(
        world
            .store
            .eligible_jobs(at(900), 8, 8)
            .expect("eligible")
            .iter()
            .map(Job::id)
            .collect::<Vec<_>>(),
        [hex_id(11)],
        "the second job is next"
    );
    let waited = world
        .store
        .leases_before_claim(&hex_id(11))
        .expect("leases");
    assert_eq!(
        ids(waited.clone()),
        [hex_id(50)],
        "the expired lease of job 10"
    );
    assert_eq!(
        waited[0].state(),
        stratum_store::LeaseState::Expired,
        "no longer current, so the claim's own guards let it through"
    );
    // Once the second job has had its lease, the first job's next attempt
    // waits on its own lease and on that one.
    world
        .store
        .claim_lease(&hex_id(11), &args(51, at(901), 8, 8))
        .expect("claim the second job");
    world
        .store
        .expire_lease(&hex_id(51), ExpiryCause::Deadline, at(1_600))
        .expect("expire");
    assert_eq!(
        ids(world
            .store
            .leases_before_claim(&hex_id(10))
            .expect("leases")),
        [hex_id(50), hex_id(51)],
        "its own lease, then the installation's latest"
    );
    assert_eq!(
        ids(world
            .store
            .leases_before_claim(&hex_id(11))
            .expect("leases")),
        [hex_id(51)],
        "the latest is its own: listed once"
    );
}

/// SJ27: the three audit names of schedules are reserved. A record of a
/// missed run, a schedule change or a cursor reset is written only by the
/// transition it records, never through `append_audit`.
#[test]
fn sj27_the_schedule_records_cannot_be_written_through_append_audit() {
    let mut world = World::new();
    for name in [
        action::INSTALLATION_SCHEDULE_CHANGED,
        action::SCHEDULE_MISSED,
        action::SCHEDULE_CURSOR_RESET,
        action::SCHEDULE_CURSOR_HELD,
    ] {
        assert_eq!(
            world.store.append_audit(
                at(0),
                Actor::Operator,
                name,
                &stratum_store::AuditDetail::new()
            ),
            Err(stratum_store::AppendAuditError::InvalidAction(
                stratum_store::InvalidActionError
            )),
            "{name} is reserved"
        );
    }
}

// ------------------------------------------------------------ time zones

/// A calendar schedule read in `zone`.
fn zoned_calendar(cron: &str, zone: &str, missed: MissedPolicy) -> NewCalendar {
    NewCalendar {
        schedule: CalendarSchedule::parse(cron, zone).expect("schedule"),
        missed,
    }
}

/// SJ209 (store): the zone is stored with the schedule, comes back with it,
/// is what the calendar pass reads the fields in, and a change of zone is a
/// change of schedule that the audit records with the old and the new.
#[test]
fn sj209_the_zone_is_stored_read_by_the_pass_and_changed_with_the_schedule() {
    let mut world = World::new();
    let owner = did(OWNER);
    prepare(&mut world, owner, OWNER);
    install(
        &mut world,
        owner,
        INST,
        did(40),
        0,
        Some(zoned_calendar(
            "30 6 * * *",
            "Asia/Kolkata",
            MissedPolicy::RunLatest,
        )),
    );
    let stored = installation(&world, INST);
    assert_eq!(stored.tz(), "Asia/Kolkata", "the zone is stored");
    let parsed = stored.calendar_schedule().expect("parses").expect("some");
    assert_eq!(parsed.tz(), "Asia/Kolkata", "and read back with the text");
    let created = records(&world.store, action::INSTALLATION_CREATED).remove(0);
    assert_eq!(
        created.detail()["schedule_tz"],
        "Asia/Kolkata",
        "audit zone"
    );

    // 06:30 in Kolkata (UTC+05:30, all year) is 01:00Z.
    let first = parsed.next_after(at(120)).expect("an occurrence");
    assert_eq!(first.as_secs() % 86_400, 3_600, "01:00Z, not 06:30Z");
    let job = made(consider(&mut world, INST, 10, first));
    assert_eq!(job.scheduled_for(), Some(first), "the zone's wall clock");
    assert_eq!(job.period(), period(first), "the period is the UTC minute");

    // A change of zone alone is a change of schedule.
    let bounds = ScheduleBounds::NONE;
    let change = world.mutation(owner, "zone-1", "z1", after(first, 400));
    let Outcome::Fresh { value, .. } = world
        .store
        .change_installation_schedule(
            &change,
            &hex_id(INST),
            &ScheduleChange::Set {
                schedule: CalendarSchedule::parse("30 6 * * *", "Europe/London").expect("zone"),
                missed: None,
            },
            &bounds,
            ok,
        )
        .expect("set")
    else {
        panic!("fresh");
    };
    assert_eq!(value.tz(), "Europe/London", "the new zone");
    assert_eq!(
        value.calendar(),
        Some("30 6 * * *"),
        "the text is unchanged"
    );
    assert_eq!(value.schedule_rev(), 2, "revision raised");
    let changed = records(&world.store, action::INSTALLATION_SCHEDULE_CHANGED).remove(0);
    assert_eq!(changed.detail()["old_tz"], "Asia/Kolkata");
    assert_eq!(changed.detail()["new_tz"], "Europe/London");

    // Pause and resume keep the zone.
    for (name, tag, change) in [
        ("pause", "p1", ScheduleChange::Pause),
        ("resume", "r1", ScheduleChange::Resume),
    ] {
        let mutation = world.mutation(owner, name, tag, after(first, 500));
        world
            .store
            .change_installation_schedule(&mutation, &hex_id(INST), &change, &bounds, ok)
            .expect(name);
        assert_eq!(installation(&world, INST).tz(), "Europe/London", "{name}");
    }

    // An installation without a calendar has the default zone.
    install(&mut world, owner, 3, did(41), 300, None);
    assert_eq!(installation(&world, 3).tz(), "UTC", "an interval");
    world.store.verify_audit().expect("audit chain valid");
}

/// SJ215 (store): a schedule that is too frequent only on the night the
/// clocks change is refused with the zone and the change named, from the
/// time of the request, on both routes, and nothing is written.
#[test]
fn sj215_a_refusal_for_a_clock_change_names_the_zone_and_the_change() {
    const NOW_2026: u64 = 1_767_225_600; // 2026-01-01T00:00:00Z
    const NY_FORWARD: u64 = 1_772_953_200; // 2026-03-08T07:00Z
    let mut world = World::new();
    let owner = did(OWNER);
    prepare(&mut world, owner, OWNER);
    let tight = |zone: &str| zoned_calendar("0,58 1,3 * * *", zone, MissedPolicy::RunLatest);
    let want = |found: Result<_, InstallationError>| match found {
        Err(InstallationError::ScheduleTooFrequent {
            gap_secs: 120,
            floor_secs: 300,
            zone,
            clock_change,
        }) => {
            assert_eq!(zone, "America/New_York");
            assert_eq!(
                clock_change,
                Some(stratum_node_core::UnixTime::from_secs(NY_FORWARD))
            );
        }
        other => panic!("{other:?}"),
    };
    let before = snapshot(world.store.path());
    let create = world.mutation(
        owner,
        "tight",
        "t",
        stratum_node_core::UnixTime::from_secs(NOW_2026),
    );
    want(world.store.create_installation(
        &create,
        &new_installation(INST, 0, Some(tight("America/New_York"))),
        &InstallBounds::UNBOUNDED,
        ok,
    ));
    assert_unchanged(&world, &before, "a refused install");

    // The same fields in a zone that does not change are accepted, and so is
    // a change of schedule to them; the change to New York is refused.
    install(
        &mut world,
        owner,
        INST,
        did(40),
        0,
        Some(tight("Asia/Kolkata")),
    );
    let before = snapshot(world.store.path());
    let set = world.mutation(
        owner,
        "tight-set",
        "ts",
        stratum_node_core::UnixTime::from_secs(NOW_2026 + 60),
    );
    want(world.store.change_installation_schedule(
        &set,
        &hex_id(INST),
        &ScheduleChange::Set {
            schedule:
                CalendarSchedule::parse("0,58 1,3 * * *", "America/New_York").expect("schedule"),
            missed: None,
        },
        &ScheduleBounds::NONE,
        ok,
    ));
    assert_unchanged(&world, &before, "a refused change");

    // Where the fields alone are already below the floor (an hour: 58
    // minutes apart every day), the clock change is not the reason and is
    // not named.
    let hourly = InstallBounds {
        max_per_member: 10,
        schedule: ScheduleBounds {
            min_gap_secs: 3_600,
            skip_only: false,
        },
    };
    let create = world.mutation(
        owner,
        "tight-hourly",
        "th",
        stratum_node_core::UnixTime::from_secs(NOW_2026),
    );
    match world.store.create_installation(
        &create,
        &new_installation(INST + 1, 0, Some(tight("America/New_York"))),
        &hourly,
        ok,
    ) {
        Err(InstallationError::ScheduleTooFrequent {
            gap_secs: 120,
            floor_secs: 3_600,
            clock_change: None,
            ..
        }) => {}
        other => panic!("{other:?}"),
    }
}

/// A create request by `owner` for `(id, application, tag)` on `calendar`.
fn create(
    world: &mut World,
    owner: DidNostr,
    (id, application, tag): (u32, u32, &str),
    calendar: NewCalendar,
) -> (stratum_store::Mutation, NewInstallation) {
    let mutation = world.mutation(
        owner,
        &format!("create-{tag}"),
        tag,
        stratum_node_core::UnixTime::from_secs(1_767_225_600),
    );
    let mut new = new_installation(id, 0, Some(calendar));
    new.application = hex_id(application);
    (mutation, new)
}

/// SJ218 (store): the gap search is the dearest check, so it runs after
/// every cheap refusal. A schedule that would fail the gap (120 s on the
/// night New York's clocks go forward, against a floor of 300 s) is refused
/// with the cheap error when the installation is unknown, belongs to another
/// member or has a fixed schedule, and when a create would be refused for
/// its application, its id or the member's limit.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "walks every cheap refusal of two routes"
)]
fn sj218_the_gap_search_runs_after_the_cheap_refusals() {
    const NOW_2026: u64 = 1_767_225_600; // 2026-01-01T00:00:00Z
    let now = stratum_node_core::UnixTime::from_secs(NOW_2026);
    let mut world = World::new();
    let owner = did(OWNER);
    prepare(&mut world, owner, OWNER);
    let stranger = did(21);
    admit_active_member(&mut world.store, stranger, 21);
    install(
        &mut world,
        owner,
        INST,
        did(40),
        0,
        Some(zoned_calendar(
            "0 9 * * *",
            "Asia/Kolkata",
            MissedPolicy::RunLatest,
        )),
    );
    install(&mut world, owner, 3, did(41), 300, None);
    let tight = || {
        zoned_calendar(
            "0,58 1,3 * * *",
            "America/New_York",
            MissedPolicy::RunLatest,
        )
    };
    let bounds = ScheduleBounds {
        min_gap_secs: 300,
        skip_only: false,
    };
    let set = || ScheduleChange::Set {
        schedule: tight().schedule,
        missed: None,
    };

    // Control: where nothing cheap refuses, the same schedule does fail the
    // gap, so the cheap errors below are the order and not an accident.
    let control = world.mutation(owner, "control", "c0", now);
    assert!(
        matches!(
            world
                .store
                .change_installation_schedule(&control, &hex_id(INST), &set(), &bounds, ok),
            Err(InstallationError::ScheduleTooFrequent { gap_secs: 120, .. })
        ),
        "the schedule fails the gap on its own"
    );

    let before = snapshot(world.store.path());
    for (who, id, tag, want, what) in [
        (
            owner,
            99,
            "c1",
            InstallationError::UnknownInstallation,
            "an unknown installation",
        ),
        (
            stranger,
            INST,
            "c2",
            InstallationError::NotOwner,
            "another member's installation",
        ),
        (
            owner,
            3,
            "c3",
            InstallationError::ScheduleFixed,
            "an interval installation",
        ),
    ] {
        let mutation = world.mutation(who, &format!("cheap-{tag}"), tag, now);
        assert_eq!(
            world
                .store
                .change_installation_schedule(&mutation, &hex_id(id), &set(), &bounds, ok),
            Err(want),
            "{what}"
        );
    }

    // The same on create: an existing id, an unknown application and the
    // member's limit are refused before the search.
    let (mutation, new) = create(&mut world, owner, (INST, APP, "d1"), tight());
    assert_eq!(
        world
            .store
            .create_installation(&mutation, &new, &InstallBounds::UNBOUNDED, ok)
            .map(|_| ()),
        Err(InstallationError::AlreadyExists),
        "an existing id"
    );
    let (mutation, new) = create(&mut world, owner, (7, APP + 50, "d2"), tight());
    assert_eq!(
        world
            .store
            .create_installation(&mutation, &new, &InstallBounds::UNBOUNDED, ok)
            .map(|_| ()),
        Err(InstallationError::UnknownApplication),
        "an unknown application"
    );
    let (mutation, new) = create(&mut world, owner, (8, APP, "d3"), tight());
    let full = InstallBounds {
        max_per_member: 2,
        schedule: bounds,
    };
    assert_eq!(
        world
            .store
            .create_installation(&mutation, &new, &full, ok)
            .map(|_| ()),
        Err(InstallationError::MemberLimit { held: 2, limit: 2 }),
        "the member's limit"
    );
    assert_unchanged(&world, &before, "refused requests");

    // The hourly limit is a read too: an owner who has used it up is refused
    // for that, not for the gap, so the search is not paid for.
    for n in 0..SCHEDULE_CHANGES_PER_HOUR {
        let change = if n % 2 == 0 {
            ScheduleChange::Pause
        } else {
            ScheduleChange::Resume
        };
        let mutation = world.mutation(
            owner,
            &format!("use-{n}"),
            "u",
            stratum_node_core::UnixTime::from_secs(NOW_2026 + 10 + n),
        );
        world
            .store
            .change_installation_schedule(&mutation, &hex_id(INST), &change, &bounds, ok)
            .expect("within the limit");
    }
    let over = world.mutation(
        owner,
        "over",
        "o",
        stratum_node_core::UnixTime::from_secs(NOW_2026 + 100),
    );
    assert!(
        matches!(
            world
                .store
                .change_installation_schedule(&over, &hex_id(INST), &set(), &bounds, ok),
            Err(InstallationError::ScheduleChangedTooOften { .. })
        ),
        "the limit, not the gap"
    );
}

/// Every `installation` column of every row except `schedule_floor`, as
/// SQLite stores it (`quote` shows type and value, so a cursor that changed
/// from an integer to text would show).
fn installation_rows_without_floor(path: &std::path::Path) -> Vec<String> {
    let conn = raw(path);
    let columns: Vec<String> = conn
        .prepare(
            "SELECT name FROM pragma_table_info('installation') WHERE name NOT IN ('schedule_floor', 'schedule_hold_noted')",
        )
        .expect("prepare")
        .query_map([], |row| row.get(0))
        .expect("columns")
        .collect::<Result<_, _>>()
        .expect("collect");
    let quoted: Vec<String> = columns.iter().map(|c| format!("quote({c})")).collect();
    let sql = format!(
        "SELECT {} FROM installation ORDER BY rowid",
        quoted.join(" || '|' || ")
    );
    let mut stmt = conn.prepare(&sql).expect("prepare rows");
    let rows = stmt
        .query_map([], |row| row.get(0))
        .expect("rows")
        .collect::<Result<_, _>>()
        .expect("collect rows");
    rows
}

fn schema_version_of(path: &std::path::Path) -> i64 {
    raw(path)
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .expect("version")
}

fn migrated_records(store: &Store) -> Vec<(String, String)> {
    store
        .audit_entries(0, 10_000)
        .expect("entries")
        .into_iter()
        .map(|e| e.record().clone())
        .filter(|r| r.action() == action::STORE_MIGRATED)
        .map(|r| (r.detail()["from"].clone(), r.detail()["to"].clone()))
        .collect()
}

/// Issue #46, schema 10 to 11 on a node with an armed calendar
/// installation: one step, the cursor untouched byte for byte, the floor
/// the activation time, the next occurrence as before, and nothing again on
/// a second open.
#[test]
fn issue_46_a_schema_10_store_with_an_armed_calendar_migrates_and_keeps_firing() {
    let world = world_with(MissedPolicy::RunLatest);
    let path = world.store.path().to_path_buf();
    let consent = installation(&world, INST).activated_at().expect("consent");
    back_to_schema_10(&raw(&path));
    assert_eq!(schema_version_of(&path), 10);
    let before = installation_rows_without_floor(&path);
    assert!(
        before[0].contains(&format!("{}", consent.as_secs())),
        "the cursor is set before the migration"
    );
    let records_before = {
        let store = Store::open_read_only(&path).expect("read-only");
        store.audit_entries(0, 10_000).expect("entries").len()
    };
    assert_eq!(schema_version_of(&path), 10, "read-only did not migrate");

    let mut store = Store::open(&path).expect("migrates");
    assert_eq!(store.schema_version(), 12);
    assert_eq!(schema_version_of(&path), 12);
    assert_eq!(
        installation_rows_without_floor(&path),
        before,
        "every column, the cursor included, is as it was"
    );
    let floor: Option<i64> = raw(&path)
        .query_row("SELECT schedule_floor FROM installation", [], |r| r.get(0))
        .expect("floor");
    assert_eq!(floor, Some(i64::try_from(consent.as_secs()).expect("fits")));
    let migrated = migrated_records(&store);
    assert_eq!(
        migrated.last(),
        Some(&("10".to_owned(), "12".to_owned())),
        "one record, from 10 to the current version"
    );
    assert_eq!(
        store.audit_entries(0, 10_000).expect("entries").len(),
        records_before + 1,
        "and no other record"
    );

    // The next occurrence still makes its job, as it would have before.
    let job = made(
        store
            .consider_calendar(&hex_id(INST), &hex_id(20), mark(1))
            .expect("consider"),
    );
    assert_eq!(job.scheduled_for(), Some(mark(1)));
    store.verify_audit().expect("chain");

    // A second open is a no-op.
    drop(store);
    let mut again = Store::open(&path).expect("reopens");
    assert_eq!(
        again
            .consider_calendar(&hex_id(INST), &hex_id(21), mark(1))
            .expect("repeat pass"),
        CalendarPass::Idle
    );
    assert_eq!(again.jobs_of(&hex_id(INST)).expect("jobs").len(), 1);
    assert_eq!(migrated_records(&again).len(), migrated.len());
    assert_eq!(schema_version_of(&path), 12);
}

/// Issue #46: the schema 10 step runs only from version 10. A current
/// file reopens without a second `ALTER` (which would fail on the
/// duplicate column) and without a record; a version 9 file takes the
/// earlier step first and is recorded as from 9; a newer file is refused
/// and left as it was.
#[test]
fn issue_46_the_schema_11_step_runs_only_from_version_10() {
    let world = world_with(MissedPolicy::RunLatest);
    let path = world.store.path().to_path_buf();
    let records_now = migrated_records(&Store::open(&path).expect("open")).len();
    let reopened = Store::open(&path).expect("a current file reopens");
    assert_eq!(migrated_records(&reopened).len(), records_now);
    drop(reopened);

    back_to_schema_9(&raw(&path));
    let from_9 = Store::open(&path).expect("migrates from 9");
    assert_eq!(from_9.schema_version(), 12);
    assert_eq!(
        migrated_records(&from_9).last(),
        Some(&("9".to_owned(), "12".to_owned())),
        "recorded from 9, not from 10"
    );
    drop(from_9);

    raw(&path)
        .execute(
            "UPDATE meta SET value = 13 WHERE key = 'schema_version'",
            [],
        )
        .expect("newer");
    let rows = installation_rows_without_floor(&path);
    assert!(Store::open(&path).is_err(), "a newer file is refused");
    assert_eq!(schema_version_of(&path), 13, "and not changed");
    assert_eq!(installation_rows_without_floor(&path), rows);
}

/// Issue #46, S1: a floor raised while the clock was stepped forward holds
/// the schedule until real time reaches it. The hold is recorded once, no
/// job is made during it, nothing before the floor is re-opened, and the
/// first occurrence after the floor fires.
#[test]
fn issue_46_a_floor_raised_during_a_forward_step_holds_the_schedule_and_is_recorded_once() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let owner = did(OWNER);
    // The clock is stepped far forward; the owner pauses and resumes there.
    let ahead = mark(10);
    for (key, change) in [
        ("pause-s1", ScheduleChange::Pause),
        ("resume-s1", ScheduleChange::Resume),
    ] {
        let m = world.mutation(owner, key, key, after(ahead, 60));
        world
            .store
            .change_installation_schedule(&m, &hex_id(INST), &change, &ScheduleBounds::NONE, ok)
            .expect("change");
    }
    let held = after(ahead, 60);
    assert_eq!(installation(&world, INST).schedule_floor(), Some(held));
    assert_eq!(installation(&world, INST).schedule_cursor(), Some(held));

    // The clock is corrected to mark(1): held, once, and recorded.
    assert_eq!(
        consider(&mut world, INST, 30, mark(1)),
        CalendarPass::Held {
            until: before(held, CLOCK_STEP_SLACK_SECS)
        },
        "not a silent idle"
    );
    let holds = records(&world.store, action::SCHEDULE_CURSOR_HELD);
    assert_eq!(holds.len(), 1, "one record");
    assert_eq!(holds[0].actor(), Actor::System);
    let ends = before(held, CLOCK_STEP_SLACK_SECS);
    assert_eq!(holds[0].detail()["until"], ends.as_secs().to_string());
    assert_eq!(holds[0].detail()["floor"], held.as_secs().to_string());
    assert_eq!(holds[0].detail()["cursor"], held.as_secs().to_string());
    assert_eq!(installation(&world, INST).schedule_held_until(), Some(ends));
    assert_eq!(holds[0].detail()["now"], mark(1).as_secs().to_string());

    // Every later pass in the hold is idle, writes nothing more and makes
    // no job; nothing before the floor is re-opened.
    for (job, now) in [(31, mark(2)), (32, mark(5)), (33, mark(9))] {
        assert_eq!(consider(&mut world, INST, job, now), CalendarPass::Idle);
    }
    assert_eq!(records(&world.store, action::SCHEDULE_CURSOR_HELD).len(), 1);
    assert_eq!(
        records(&world.store, action::SCHEDULE_CURSOR_RESET).len(),
        0,
        "a hold is not a reset"
    );
    assert!(jobs(&world, INST).is_empty(), "no job during the hold");
    assert_eq!(installation(&world, INST).schedule_floor(), Some(held));
    assert_eq!(installation(&world, INST).schedule_cursor(), Some(held));

    // The hold ends with nothing to run: its note is cleared, no record.
    let ended = after(ends, 10);
    assert_eq!(consider(&mut world, INST, 35, ended), CalendarPass::Idle);
    assert_eq!(installation(&world, INST).schedule_held_until(), None);
    assert_eq!(records(&world.store, action::SCHEDULE_CURSOR_HELD).len(), 1);

    // Real time reaches the floor: the first occurrence after it fires.
    let job = made(consider(&mut world, INST, 34, mark(11)));
    assert_eq!(job.scheduled_for(), Some(mark(11)));
    assert_eq!(jobs(&world, INST).len(), 1);
    world.store.verify_audit().expect("audit chain valid");
}

/// Issue #46, N6: the store is closed and reopened in the middle of a hold.
/// The note that ends the hold is in the file, so the reopened store writes
/// no second record, makes no job, and the hold ends where it did before.
#[test]
fn issue_46_reopening_the_store_in_the_middle_of_a_hold_adds_no_second_record() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let owner = did(OWNER);
    let ahead = mark(10);
    for (key, change) in [
        ("pause-n6", ScheduleChange::Pause),
        ("resume-n6", ScheduleChange::Resume),
    ] {
        let m = world.mutation(owner, key, key, after(ahead, 60));
        world
            .store
            .change_installation_schedule(&m, &hex_id(INST), &change, &ScheduleBounds::NONE, ok)
            .expect("change");
    }
    let held = after(ahead, 60);
    let ends = before(held, CLOCK_STEP_SLACK_SECS);
    assert_eq!(
        consider(&mut world, INST, 30, mark(1)),
        CalendarPass::Held { until: ends }
    );
    assert_eq!(records(&world.store, action::SCHEDULE_CURSOR_HELD).len(), 1);

    // A restart in the middle of the hold.
    let path = world.store.path().to_owned();
    world.store = Store::open(&path).expect("reopen");
    assert_eq!(
        installation(&world, INST).schedule_held_until(),
        Some(ends),
        "the note is in the file"
    );
    for (job, now) in [(31, mark(2)), (32, mark(5))] {
        assert_eq!(
            consider(&mut world, INST, job, now),
            CalendarPass::Idle,
            "idle after the restart, not a second hold"
        );
    }
    assert_eq!(
        records(&world.store, action::SCHEDULE_CURSOR_HELD).len(),
        1,
        "exactly one hold record across the reopen"
    );
    assert!(jobs(&world, INST).is_empty(), "no job during the hold");
    assert_eq!(installation(&world, INST).schedule_floor(), Some(held));

    // Real time reaches the floor: the occurrence fires, as without a restart.
    let job = made(consider(&mut world, INST, 34, mark(11)));
    assert_eq!(job.scheduled_for(), Some(mark(11)));
    world.store.verify_audit().expect("audit chain valid");
}

/// An owner change at `now` on the test installation.
fn change_at(world: &mut World, key: &str, change: &ScheduleChange, now: UnixTime) {
    let m = world.mutation(did(OWNER), key, key, now);
    world
        .store
        .change_installation_schedule(&m, &hex_id(INST), change, &ScheduleBounds::NONE, ok)
        .expect("change");
}

/// Issue #46, S1: any schedule change by the owner ends a hold on the next
/// tick, and replaces a floor more than the tolerance ahead of the clock
/// with the time of the change, recording the old one. A change made with a
/// sane floor adds no `replaced_floor`.
#[test]
fn issue_46_a_schedule_change_ends_a_hold_and_replaces_a_far_floor() {
    for (round, changes) in [
        vec![ScheduleChange::Resume],
        vec![ScheduleChange::Pause, ScheduleChange::Resume],
    ]
    .into_iter()
    .enumerate()
    {
        let mut world = world_with(MissedPolicy::RunLatest);
        // The clock is stepped far forward; the owner pauses and resumes there.
        let held = after(mark(10), 60);
        change_at(&mut world, "pause-a", &ScheduleChange::Pause, held);
        change_at(&mut world, "resume-a", &ScheduleChange::Resume, held);
        let changed = records(&world.store, action::INSTALLATION_SCHEDULE_CHANGED);
        assert!(
            changed
                .iter()
                .all(|record| !record.detail().contains_key("replaced_floor")),
            "a floor not ahead of the clock is not replaced"
        );
        // The clock is corrected: held.
        assert_eq!(
            consider(&mut world, INST, 40, mark(1)),
            CalendarPass::Held {
                until: before(held, CLOCK_STEP_SLACK_SECS)
            },
            "round {round}"
        );
        // Nothing but a change ends it: a pass at mark(2) is still idle.
        assert_eq!(consider(&mut world, INST, 41, mark(2)), CalendarPass::Idle);

        // The owner changes the schedule at real time.
        let changed_at = mark(2);
        for (index, change) in changes.iter().enumerate() {
            change_at(
                &mut world,
                &format!("end-{round}-{index}"),
                change,
                changed_at,
            );
        }
        let found = installation(&world, INST);
        assert_eq!(
            found.schedule_floor(),
            Some(changed_at),
            "far floor replaced"
        );
        assert_eq!(found.schedule_cursor(), Some(changed_at));
        assert_eq!(found.schedule_held_until(), None, "the note is cleared");
        let changed = records(&world.store, action::INSTALLATION_SCHEDULE_CHANGED);
        let replaced: Vec<_> = changed
            .iter()
            .filter(|record| record.detail().contains_key("replaced_floor"))
            .collect();
        assert_eq!(replaced.len(), 1, "once, by the first change at real time");
        assert_eq!(
            replaced[0].detail()["replaced_floor"],
            held.as_secs().to_string()
        );

        // The next tick runs the schedule from now: no second hold record.
        let job = made(consider(&mut world, INST, 42, mark(3)));
        assert_eq!(job.scheduled_for(), Some(mark(3)));
        assert_eq!(records(&world.store, action::SCHEDULE_CURSOR_HELD).len(), 1);
        assert_eq!(
            records(&world.store, action::SCHEDULE_CURSOR_RESET).len(),
            0
        );
        world.store.verify_audit().expect("audit chain valid");
    }
}

/// Issue #46, S2: a reset to a floor that is itself more than the tolerance
/// ahead of the clock is followed by one hold record, and by no second
/// record in that episode.
#[test]
fn issue_46_a_reset_to_a_far_floor_is_followed_by_one_hold_record() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let owner = did(OWNER);
    change_at(
        &mut world,
        "pause-b",
        &ScheduleChange::Pause,
        after(mark(0), 60),
    );
    let resume_at = after(mark(3), 10);
    change_at(&mut world, "resume-b", &ScheduleChange::Resume, resume_at);
    // The clock jumps forward and a job runs; then it is set back.
    let jumped = mark(10);
    let job = made(consider(&mut world, INST, 50, jumped));
    run_to_success(&mut world, owner, job.id(), 60, jumped);
    let stepped_back = after(mark(1), 30);
    assert_eq!(
        consider(&mut world, INST, 51, stepped_back),
        CalendarPass::Reset {
            from: jumped,
            to: resume_at,
        },
        "the reset goes to the floor, which is more than 300 s ahead"
    );
    assert_eq!(
        records(&world.store, action::SCHEDULE_CURSOR_RESET).len(),
        1
    );
    assert_eq!(records(&world.store, action::SCHEDULE_CURSOR_HELD).len(), 0);
    // Then one hold record, and nothing more in the episode.
    assert_eq!(
        consider(&mut world, INST, 52, stepped_back),
        CalendarPass::Held {
            until: before(resume_at, CLOCK_STEP_SLACK_SECS)
        }
    );
    assert_eq!(
        consider(&mut world, INST, 53, stepped_back),
        CalendarPass::Idle
    );
    assert_eq!(
        consider(&mut world, INST, 54, after(stepped_back, 60)),
        CalendarPass::Idle
    );
    assert_eq!(
        records(&world.store, action::SCHEDULE_CURSOR_RESET).len(),
        1
    );
    assert_eq!(records(&world.store, action::SCHEDULE_CURSOR_HELD).len(), 1);
    assert_eq!(jobs(&world, INST).len(), 1, "only the job made at the jump");
    world.store.verify_audit().expect("audit chain valid");
}

#[test]
fn a_pending_job_does_not_merge_two_separate_clock_holds() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let cursor = installation(&world, INST).activated_at().expect("active");
    run_manual(&mut world, INST, "manual", 14, period(cursor), cursor).expect("run");
    let back = before(cursor, CLOCK_STEP_SLACK_SECS + 1);
    let held = CalendarPass::Held {
        until: before(cursor, CLOCK_STEP_SLACK_SECS),
    };
    assert_eq!(consider(&mut world, INST, 20, back), held);
    assert_eq!(
        consider(&mut world, INST, 21, mark(1)),
        CalendarPass::Waiting
    );
    assert_eq!(installation(&world, INST).schedule_held_until(), None);
    assert_eq!(consider(&mut world, INST, 22, back), held);
    assert_eq!(records(&world.store, action::SCHEDULE_CURSOR_HELD).len(), 2);
    assert_eq!(jobs(&world, INST).len(), 1);
    world.store.verify_audit().expect("valid audit");
}

#[test]
fn single_calendar_occurrence_survives_downtime_without_repeating() {
    const ONCE: &str = "once 2023-11-14T22:20Z";
    let mut world = world_on(ONCE, MissedPolicy::RunLatest);
    assert_eq!(consider(&mut world, INST, 10, at(399)), CalendarPass::Idle);
    let job = made(consider(&mut world, INST, 11, at(900)));
    assert_eq!(job.scheduled_for(), Some(mark(1)));
    assert_eq!(job.period(), period(mark(1)));
    assert_eq!(consider(&mut world, INST, 12, at(900)), CalendarPass::Idle);
    assert_eq!(
        consider(&mut world, INST, 13, at(366 * 86400)),
        CalendarPass::Idle
    );
    assert_eq!(jobs(&world, INST).len(), 1);

    let mut stale = world_on(ONCE, MissedPolicy::Skip);
    let CalendarPass::Moved {
        job: None,
        missed: Some(record),
    } = consider(&mut stale, INST, 10, at(701))
    else {
        panic!("expected one skipped occurrence")
    };
    assert_eq!(record.count, 1);
    assert_eq!(
        consider(&mut stale, INST, 11, at(86400)),
        CalendarPass::Idle
    );
    assert_eq!(jobs(&stale, INST), Vec::<Job>::new());
    assert_eq!(missed_records(&stale).len(), 1);
}

#[test]
fn past_once_is_refused_on_install_and_set_without_mutation() {
    let mut world = world_with(MissedPolicy::RunLatest);
    let owner = did(OWNER);
    let past = "once 2023-11-14T22:15Z";
    let before = snapshot(world.store.path());
    let create = world.mutation(owner, "past-install", "install", at(130));
    let new = new_installation(88, 0, Some(calendar(past, MissedPolicy::Skip)));
    assert_eq!(
        world
            .store
            .create_installation(&create, &new, &InstallBounds::UNBOUNDED, ok),
        Err(InstallationError::InvalidSchedule)
    );
    let change = world.mutation(owner, "past-set", "change", at(130));
    let set = ScheduleChange::Set {
        schedule: past.parse().expect("valid minute"),
        missed: None,
    };
    assert_eq!(
        world.store.change_installation_schedule(
            &change,
            &hex_id(INST),
            &set,
            &InstallBounds::UNBOUNDED.schedule,
            ok
        ),
        Err(InstallationError::InvalidSchedule)
    );
    assert_unchanged(&world, &before, "past one-off");
}
