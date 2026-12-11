//! Step 4f slice 4, time zones: SJ200 to SJ207. Every expected instant was
//! computed with Python's `zoneinfo` from the system database, not with the
//! crate under test.

use stratum_node_core::{CalendarRule, CalendarSchedule, UnixTime};

fn t(secs: u64) -> UnixTime {
    UnixTime::from_secs(secs)
}

fn zoned(cron: &str, zone: &str) -> CalendarSchedule {
    CalendarSchedule::parse(cron, zone).unwrap_or_else(|e| panic!("{cron:?} in {zone}: {e}"))
}

/// Every occurrence from `from` to `until`, by `next_after`.
fn walk(schedule: &CalendarSchedule, from: u64, until: u64) -> Vec<u64> {
    let mut found = Vec::new();
    let mut at = t(from);
    while let Some(next) = schedule.next_after(at) {
        if next.as_secs() > until {
            break;
        }
        found.push(next.as_secs());
        at = next;
    }
    found
}

const NY_CHANGE_FORWARD: u64 = 1_772_953_200; // 2026-03-08T07:00Z
const NY_CHANGE_BACK: u64 = 1_793_512_800; // 2026-11-01T06:00Z
const NY_MARCH_7: u64 = 1_772_841_600; // 2026-03-07T00:00Z
const NY_MARCH_10: u64 = 1_773_100_800; // 2026-03-10T00:00Z
const NY_NOV_1: u64 = 1_793_491_200; // 2026-11-01T00:00Z

#[test]
fn sj200_a_zone_is_a_canonical_name_of_the_bundled_database_and_nothing_else() {
    for good in [
        "UTC",
        "Europe/London",
        "America/New_York",
        "Asia/Kolkata",
        "Pacific/Apia",
        "Australia/Lord_Howe",
    ] {
        let schedule = zoned("30 6 * * *", good);
        assert_eq!(schedule.tz(), good);
    }
    for bad in [
        "",
        "europe/london",
        "Europe/Nowhere",
        "posix/Europe/London",
        "right/UTC",
        "localtime",
        "Europe/London\n",
        "../../etc/localtime",
        "UTC+1",
    ] {
        let err = CalendarSchedule::parse("30 6 * * *", bad).unwrap_err();
        assert_eq!(err.rule(), CalendarRule::TimeZone, "zone {bad:?}");
    }
    // The zone is checked first, before the text.
    let err = CalendarSchedule::parse("not a schedule", "Europe/Nowhere").unwrap_err();
    assert_eq!(err.rule(), CalendarRule::TimeZone);
}

#[test]
fn sj200_the_zone_is_on_the_wire_in_equality_and_in_the_hash() {
    let london = zoned("30 6 * * 1-5", "Europe/London");
    let json = serde_json::to_string(&london).expect("serialises");
    assert_eq!(json, r#"{"cron":"30 6 * * 1-5","tz":"Europe/London"}"#);
    let back: CalendarSchedule = serde_json::from_str(&json).expect("round trip");
    assert_eq!(back, london);
    assert_eq!(back.tz(), "Europe/London");
    // `tz` absent still reads as UTC.
    let utc: CalendarSchedule = serde_json::from_str(r#"{"cron":"30 6 * * 1-5"}"#).expect("utc");
    assert_eq!(utc.tz(), "UTC");
    assert_ne!(
        utc, london,
        "the same fields in another zone are another schedule"
    );
    assert!(serde_json::from_str::<CalendarSchedule>(
        r#"{"cron":"30 6 * * 1-5","tz":"Europe/Nowhere"}"#
    )
    .is_err());
    let mut set = std::collections::HashSet::new();
    set.insert(utc);
    set.insert(london.clone());
    set.insert(london);
    assert_eq!(set.len(), 2);
}

#[test]
fn sj201_a_schedule_follows_the_wall_clock_through_summer_time() {
    let london = zoned("30 6 * * *", "Europe/London");
    // 1 July 2026, 06:30 BST is 05:30Z; 8 December, 06:30 GMT is 06:30Z.
    assert_eq!(london.next_after(t(1_782_870_000)), Some(t(1_782_883_800)));
    assert_eq!(
        london.latest_at_or_before(t(1_782_883_800)),
        Some(t(1_782_883_800))
    );
    assert_eq!(
        london.latest_at_or_before(t(1_782_883_799)),
        Some(t(1_782_883_800 - 86_400))
    );
    assert_eq!(london.next_after(t(1_796_680_000)), Some(t(1_796_711_400)));
    // Kolkata is UTC+05:30 all year: 06:30 there is 01:00Z.
    let kolkata = zoned("30 6 * * *", "Asia/Kolkata");
    assert_eq!(kolkata.next_after(t(1_796_688_000)), Some(t(1_796_691_600)));
    // The day of the week is the zone's: 00:30 Monday in Kolkata is still
    // Sunday in UTC.
    let monday = zoned("30 0 * * 1", "Asia/Kolkata");
    let next = monday
        .next_after(t(1_796_688_000))
        .expect("a Monday")
        .as_secs();
    assert_eq!(
        next % 86_400,
        19 * 3_600,
        "00:30 +05:30 is 19:00Z the day before"
    );
}

#[test]
fn sj202_a_time_that_does_not_exist_runs_once_at_the_change() {
    let schedule = zoned("30 2 * * *", "America/New_York");
    // 2026-03-08: 02:30 does not exist; it runs at the change, 07:00Z.
    let found = walk(&schedule, NY_MARCH_7, NY_MARCH_10);
    assert_eq!(
        found,
        vec![
            1_772_868_600, // 7 March 02:30 EST is 07:30Z
            NY_CHANGE_FORWARD,
            1_773_037_800, // 9 March 02:30 EDT is 06:30Z
        ],
    );
    // Every local time in the skipped hour collapses into the one instant.
    let every_ten = zoned("*/10 2 * * *", "America/New_York");
    let night: Vec<u64> = walk(
        &every_ten,
        NY_CHANGE_FORWARD - 3_600,
        NY_CHANGE_FORWARD + 7_200,
    );
    assert_eq!(
        night,
        vec![NY_CHANGE_FORWARD],
        "one run at the change, none after it"
    );
    // The occurrence at the change is found from either side.
    assert_eq!(
        schedule.latest_at_or_before(t(NY_CHANGE_FORWARD)),
        Some(t(NY_CHANGE_FORWARD))
    );
    assert_eq!(
        schedule.latest_at_or_before(t(NY_CHANGE_FORWARD - 1)),
        Some(t(NY_CHANGE_FORWARD - 86_400 + 1_800))
    );
}

#[test]
fn sj203_a_time_that_happens_twice_runs_once_at_the_earlier_instant() {
    let schedule = zoned("30 1 * * *", "America/New_York");
    // 2026-11-01: 01:30 happens at 05:30Z (EDT) and 06:30Z (EST); only the
    // first is an occurrence.
    let found = walk(&schedule, NY_NOV_1, NY_NOV_1 + 2 * 86_400);
    assert_eq!(found[0], NY_CHANGE_BACK - 1_800);
    assert_eq!(found[1], 1_793_601_000, "the next day, 01:30 EST is 06:30Z");
    assert_eq!(found.len(), 2);
    // A schedule every half hour has no occurrence in the repeated hour.
    let half = zoned("*/30 * * * *", "America/New_York");
    let night = walk(&half, NY_CHANGE_BACK - 7_200, NY_CHANGE_BACK + 7_200);
    assert!(
        night
            .iter()
            .all(|at| *at <= NY_CHANGE_BACK - 1_800 || *at >= NY_CHANGE_BACK + 3_600),
        "nothing between 05:30Z and 07:00Z: {night:?}"
    );
    assert!(night.contains(&(NY_CHANGE_BACK - 1_800)) && night.contains(&(NY_CHANGE_BACK + 3_600)));
}

#[test]
fn sj204_next_after_and_latest_at_or_before_agree_minute_by_minute() {
    let cases = [
        ("America/New_York", "*/10 * * * *", NY_CHANGE_FORWARD),
        ("America/New_York", "30 2 * * *", NY_CHANGE_FORWARD),
        ("America/New_York", "0,30 1,2,3 * * *", NY_CHANGE_FORWARD),
        ("America/New_York", "*/10 * * * *", NY_CHANGE_BACK),
        ("America/New_York", "30 1 * * *", NY_CHANGE_BACK),
        ("America/New_York", "0,30 0-3 * * *", NY_CHANGE_BACK),
        ("Europe/London", "*/15 * * * *", 1_774_746_000), // 2026-03-29T01:00Z
        ("Australia/Lord_Howe", "*/20 * * * *", 1_791_041_400),
        ("Pacific/Apia", "0 */6 * * *", 1_325_239_200),
    ];
    for (zone, cron, around) in cases {
        let schedule = zoned(cron, zone);
        let from = around - 6 * 3_600;
        let until = around + 6 * 3_600;
        let sequence = walk(&schedule, from - 1, until);
        assert!(!sequence.is_empty(), "{zone} {cron}");
        assert!(
            sequence.windows(2).all(|pair| pair[0] < pair[1]),
            "{zone} {cron} increases"
        );
        assert!(
            sequence.iter().all(|at| at % 60 == 0),
            "{zone} {cron}: occurrences are whole minutes"
        );
        let mut index = 0;
        let mut last_before_window = schedule.latest_at_or_before(t(from - 1));
        for now in (from..=until).step_by(60) {
            while index < sequence.len() && sequence[index] <= now {
                last_before_window = Some(t(sequence[index]));
                index += 1;
            }
            assert_eq!(
                schedule.latest_at_or_before(t(now)),
                last_before_window,
                "{zone} {cron} at {now}"
            );
        }
        // Counting agrees with walking.
        let counted = schedule
            .occurrences_between(t(from - 1), t(until), 10_000)
            .expect("some");
        assert_eq!(
            counted.count,
            u64::try_from(sequence.len()).expect("a count"),
            "{zone} {cron}"
        );
        assert_eq!(counted.first.as_secs(), sequence[0]);
        assert_eq!(counted.last.as_secs(), *sequence.last().expect("some"));
    }
}

#[test]
fn sj205_period_numbers_are_unique_across_a_clock_change() {
    // The period key is the UTC minute, so two occurrences must never share
    // one, even in the hour the clocks jump over or repeat.
    for (zone, cron) in [
        ("America/New_York", "* * * * *"),
        ("America/New_York", "0,30 0-4 * * *"),
        ("Europe/London", "*/5 0-3 * * *"),
        ("Pacific/Apia", "0 * * * *"),
    ] {
        let schedule = zoned(cron, zone);
        for around in [
            NY_CHANGE_FORWARD,
            NY_CHANGE_BACK,
            1_774_746_000,
            1_325_239_200,
        ] {
            let periods: Vec<u64> = walk(&schedule, around - 4 * 3_600, around + 4 * 3_600)
                .into_iter()
                .map(|at| CalendarSchedule::period_of(t(at)))
                .collect();
            let mut sorted = periods.clone();
            sorted.dedup();
            assert_eq!(sorted, periods, "{zone} {cron} around {around}");
        }
    }
}

/// 2026-01-01T00:00:00Z: the request time the gap tests pass in, so that
/// the answer does not depend on the day they run.
const NOW_2026: u64 = 1_767_225_600;

#[test]
fn sj206_the_smallest_gap_covers_the_night_the_clocks_change() {
    let gap = |cron: &str, zone: &str| zoned(cron, zone).min_gap_secs_from(t(NOW_2026));
    // On the fields alone `0,58 1,3 * * *` is 58 minutes apart or more.
    let tight = zoned("0,58 1,3 * * *", "America/New_York");
    assert_eq!(tight.min_gap_secs(), 58 * 60, "the fields alone");
    // 01:58 EST, then 03:00 EDT, two minutes later: the hour between
    // vanishes. The search over the changes finds it, and says where.
    let found = tight.min_gap_from(t(NOW_2026));
    assert_eq!(found.secs, 120);
    // The first change after 2026-01-01 is the one that sets it.
    assert_eq!(found.clock_change, Some(t(NY_CHANGE_FORWARD)));
    // The same fields in UTC, which never changes, are as the fields say.
    assert_eq!(gap("0,58 1,3 * * *", "UTC"), 58 * 60);
    assert_eq!(
        zoned("0,58 1,3 * * *", "UTC")
            .min_gap_from(t(NOW_2026))
            .clock_change,
        None
    );
    // A schedule far from a change is unaffected.
    assert_eq!(gap("*/5 * * * *", "America/New_York"), 300);
    assert_eq!(gap("30 6 * * *", "Europe/London"), 86_400 - 3_600);
    assert_eq!(gap("30 6 * * *", "Asia/Kolkata"), 86_400);
}

#[test]
fn sj212_a_weekly_schedule_loses_the_hour_across_a_change() {
    // Sunday 09:00 GMT to the next Sunday 09:00 BST is a week less an hour.
    // The fields say 604 800; a window of two days around the change missed
    // the pair, because only one occurrence fell inside it.
    let weekly = zoned("0 9 * * 0", "Europe/London");
    assert_eq!(weekly.min_gap_secs(), 604_800);
    assert_eq!(weekly.min_gap_secs_from(t(NOW_2026)), 601_200);
    // Where the clock goes back the week is an hour longer, so it is the
    // March change that sets the answer, and the answer names a March change.
    let change = weekly
        .min_gap_from(t(NOW_2026))
        .clock_change
        .expect("a change");
    assert!(change.as_secs() > NOW_2026);
    // Lord Howe's change is 30 minutes.
    assert_eq!(
        zoned("0 9 * * 0", "Australia/Lord_Howe").min_gap_secs_from(t(NOW_2026)),
        604_800 - 1_800
    );
    assert_eq!(
        zoned("0 9 * * 0", "America/New_York").min_gap_secs_from(t(NOW_2026)),
        601_200
    );
}

#[test]
fn sj213_the_clock_changes_that_ended_before_the_request_do_not_count() {
    // Hebron and St John's had changes at instants that are not on a
    // five-minute mark (00:01 local, in 2000 to 2011), which put two
    // `*/5` occurrences 60 s apart on those nights. Nothing from before
    // the request can run, so it is not held against a schedule made now.
    for zone in ["Asia/Hebron", "Asia/Gaza", "America/St_Johns"] {
        let schedule = zoned("*/5 * * * *", zone);
        assert_eq!(schedule.min_gap_secs_from(t(NOW_2026)), 300, "{zone}");
        // From 2000 the same schedule really was closer at one change.
        assert_eq!(schedule.min_gap_secs_from(t(946_684_800)), 60, "{zone}");
    }
}

#[test]
fn sj214_a_pair_of_which_the_first_has_passed_is_not_counted() {
    // `0,58 1,3 * * *` in New York puts 06:58Z and 07:00Z, 120 s apart, on
    // either side of the change at 2026-03-08T07:00Z.
    let schedule = zoned("0,58 1,3 * * *", "America/New_York");
    let before = schedule.min_gap_from(t(NY_CHANGE_FORWARD - 121));
    assert_eq!(
        (before.secs, before.clock_change),
        (120, Some(t(NY_CHANGE_FORWARD)))
    );
    // Asked at the first of the two, only the second can run: this year's
    // night no longer counts, and the next year's does.
    let at = schedule.min_gap_from(t(NY_CHANGE_FORWARD - 120));
    assert_eq!(at.secs, 120);
    assert!(at.clock_change.expect("a change") > t(NY_CHANGE_FORWARD));
}

#[test]
fn sj207_a_skipped_day_and_a_half_hour_change_are_handled() {
    // Samoa skipped 30 December 2011: the clocks went from 24:00 on the 29th
    // to 00:00 on the 31st, at 2011-12-30T10:00Z. A job at noon on the 30th
    // does not exist and runs at the change.
    let apia = zoned("0 12 30 12 *", "Pacific/Apia");
    assert_eq!(apia.next_after(t(1_325_200_000)), Some(t(1_325_239_200)));
    // Lord Howe changes by thirty minutes; the schedule still never repeats
    // or goes backwards (checked in SJ204) and lands on whole minutes.
    let howe = zoned("15 3 * * *", "Australia/Lord_Howe");
    let a = howe.next_after(t(1_791_000_000)).expect("next");
    let b = howe.next_after(a).expect("then");
    assert!(b > a && b.as_secs() - a.as_secs() <= 86_400 + 1_800);
}

/// SJ207 (the epoch's edge): west of UTC the clock reads before its own
/// epoch for the first hours of 1970, and the epoch's own local minute is an
/// occurrence there, five hours after the instant `0` in New York.
#[test]
fn sj207_the_first_local_minute_of_1970_is_an_occurrence_west_of_utc() {
    let midnight = zoned("0 0 1 1 *", "America/New_York");
    // 1970-01-01T00:00 EST is 05:00Z.
    assert_eq!(midnight.next_after(t(3_600)), Some(t(18_000)));
    assert_eq!(midnight.next_after(t(0)), Some(t(18_000)));
    assert_eq!(midnight.latest_at_or_before(t(18_000)), Some(t(18_000)));
    assert_eq!(midnight.latest_at_or_before(t(17_999)), None);
    // East of UTC the same local minute is before the epoch: not generated.
    let east = zoned("0 0 1 1 *", "Asia/Kolkata");
    assert!(east
        .next_after(t(0))
        .is_some_and(|at| at.as_secs() > 86_400));
}

#[test]
fn sj217_a_request_exactly_at_a_clock_change_does_not_count_the_collapse_into_it() {
    // Samoa skipped 30 December 2011 at 2011-12-30T10:00Z, and has had no
    // change since 2021. `0 1 30,31 12 *` has 01:00 on the 30th in the
    // skipped day, so it runs at the change, and 01:00 on the 31st is 3 600 s
    // later; on the fields the two are a day apart.
    const CHANGE: u64 = 1_325_239_200;
    let schedule = zoned("0 1 30,31 12 *", "Pacific/Apia");
    // One second before the change the collapsed occurrence is still to
    // come, so the pair (change, 01:00 on the 31st) can run.
    let before = schedule.min_gap_from(t(CHANGE - 1));
    assert_eq!(
        (before.secs, before.clock_change),
        (3_600, Some(t(CHANGE))),
        "asked just before"
    );
    // Asked at the change itself, occurrences run strictly after `now`, so
    // the collapsed one has gone and only the day on the fields remains
    // (`n > now`, not `n >= now`).
    let at = schedule.min_gap_from(t(CHANGE));
    assert_eq!(
        (at.secs, at.clock_change),
        (86_400, None),
        "asked at the change"
    );
}
