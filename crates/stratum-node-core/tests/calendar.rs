//! Step 4f, SJ1 to SJ4: the calendar schedule grammar, its refusals, and
//! the occurrence arithmetic, checked against a slow oracle that shares no
//! code with the crate.

use std::collections::BTreeSet;

use proptest::prelude::*;
use stratum_node_core::{
    CalendarField, CalendarRule, CalendarSchedule, MissedPolicy, UnixTime, MAX_CALENDAR_TIME,
    MISSED_COUNT_CAP,
};

fn parse(text: &str) -> CalendarSchedule {
    text.parse()
        .unwrap_or_else(|err| panic!("{text:?} must parse: {err}"))
}

fn rule(text: &str) -> CalendarRule {
    text.parse::<CalendarSchedule>()
        .expect_err("the schedule must be refused")
        .rule()
}

fn at(secs: u64) -> UnixTime {
    UnixTime::from_secs(secs)
}

/// Seconds since the epoch of a UTC date and time, by counting days.
fn utc(year: u64, month: u64, day: u64, hour: u64, minute: u64) -> u64 {
    let mut days = 0;
    for y in 1970..year {
        days += if leap(y) { 366 } else { 365 };
    }
    for m in 1..month {
        days += month_len(year, m);
    }
    days += day - 1;
    ((days * 24 + hour) * 60 + minute) * 60
}

fn leap(year: u64) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn month_len(year: u64, month: u64) -> u64 {
    match month {
        2 if leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

// ---------------------------------------------------------------- SJ1

#[test]
fn sj1_every_form_of_the_grammar_parses_and_its_text_round_trips() {
    for text in [
        "* * * * *",
        "0 0 * * *",
        "*/5 * * * *",
        "0,15,30,45 * * * *",
        "10-20 * * * *",
        "10-50/20 8-18/2 * * *",
        "30 6 * * 1-5",
        "0 0 1,15 * *",
        "0 0 29 2 *",
        "59 23 31 12 *",
        "0 12 * 1-6 0,6",
        "*/15 0-6,22-23 * * *",
    ] {
        let schedule = parse(text);
        assert_eq!(schedule.to_string(), text, "text of {text:?}");
        assert_eq!(schedule.as_str(), text, "as_str of {text:?}");
        assert_eq!(
            parse(&schedule.to_string()),
            schedule,
            "round trip of {text:?}"
        );
        assert_eq!(schedule.tz(), "UTC", "zone of {text:?}");
    }
}

#[test]
fn sj1_whitespace_is_collapsed_and_the_wire_form_round_trips() {
    let schedule = parse("  30\t6  *  * 1-5 ");
    assert_eq!(schedule.to_string(), "30 6 * * 1-5", "collapsed");
    let json = serde_json::to_string(&schedule).expect("serialise");
    assert_eq!(json, r#"{"cron":"30 6 * * 1-5","tz":"UTC"}"#, "wire form");
    let back: CalendarSchedule = serde_json::from_str(&json).expect("deserialise");
    assert_eq!(back, schedule, "wire round trip");
    let no_zone: CalendarSchedule =
        serde_json::from_str(r#"{"cron":"30 6 * * 1-5"}"#).expect("tz absent reads as UTC");
    assert_eq!(no_zone, schedule, "tz absent");
    assert!(
        serde_json::from_str::<CalendarSchedule>(r#"{"cron":"30 6 * * 1-5","zone":"UTC"}"#)
            .is_err(),
        "an unknown member is refused"
    );
    assert!(
        serde_json::from_str::<CalendarSchedule>(r#"{"cron":"30 6 * * mon"}"#).is_err(),
        "deserialising validates"
    );
}

#[test]
fn sj1_the_missed_policy_has_two_names_and_run_latest_is_the_default() {
    assert_eq!(MissedPolicy::default(), MissedPolicy::RunLatest, "default");
    for (policy, name) in [
        (MissedPolicy::RunLatest, "run_latest"),
        (MissedPolicy::Skip, "skip"),
    ] {
        assert_eq!(policy.as_str(), name, "name");
        assert_eq!(name.parse::<MissedPolicy>(), Ok(policy), "parse {name}");
        assert_eq!(
            serde_json::to_string(&policy).expect("serialise"),
            format!("\"{name}\""),
            "wire {name}"
        );
    }
    assert!("run-latest".parse::<MissedPolicy>().is_err(), "hyphen form");
}

// ---------------------------------------------------------------- SJ2

#[test]
fn sj2_each_refusal_has_its_own_rule() {
    for (text, want) in [
        ("0 0 * JAN *", CalendarRule::Name),
        ("0 0 * * mon", CalendarRule::Name),
        ("0 0 * * MON-FRI", CalendarRule::Name),
        ("0 0 * jul *", CalendarRule::Name),
        ("0 x * * *", CalendarRule::Name),
        ("@daily", CalendarRule::Macro),
        ("@every 5m", CalendarRule::Macro),
        ("@reboot * * * *", CalendarRule::Macro),
        ("0 0 * *", CalendarRule::FieldCount),
        ("0 0 0 * * *", CalendarRule::FieldCount),
        ("", CalendarRule::FieldCount),
        ("0 0 L * *", CalendarRule::LastDay),
        ("0 0 * * 5L", CalendarRule::LastDay),
        ("0 0 15W * *", CalendarRule::NearestWeekday),
        ("0 0 * * 1#2", CalendarRule::NthWeekday),
        ("0 0 ? * 1", CalendarRule::QuestionMark),
        ("0 0 * * 7", CalendarRule::SundaySeven),
        ("0 0 * * 0-7", CalendarRule::SundaySeven),
        ("60 * * * *", CalendarRule::OutOfRange),
        ("0 24 * * *", CalendarRule::OutOfRange),
        ("0 0 0 * *", CalendarRule::OutOfRange),
        ("0 0 32 * *", CalendarRule::OutOfRange),
        ("0 0 * 0 *", CalendarRule::OutOfRange),
        ("0 0 * 13 *", CalendarRule::OutOfRange),
        ("0 0 * * 8", CalendarRule::OutOfRange),
        ("*/61 * * * *", CalendarRule::OutOfRange),
        ("*/0 * * * *", CalendarRule::ZeroStep),
        ("0-30/0 * * * *", CalendarRule::ZeroStep),
        ("30-10 * * * *", CalendarRule::ReversedRange),
        ("0 0 * 12-1 *", CalendarRule::ReversedRange),
        ("0 0 1 * 1", CalendarRule::BothDays),
        ("0 0 */2 * 1-5", CalendarRule::BothDays),
        ("0 0 1-31 * 0-6", CalendarRule::BothDays),
        ("0 0 30 2 *", CalendarRule::NoPossibleDate),
        ("0 0 31 4,6,9,11 *", CalendarRule::NoPossibleDate),
        ("0 0 30,31 2 *", CalendarRule::NoPossibleDate),
        ("5/10 * * * *", CalendarRule::Syntax),
        ("1,,2 * * * *", CalendarRule::Syntax),
        ("1-2-3 * * * *", CalendarRule::Syntax),
        ("-5 * * * *", CalendarRule::Syntax),
        ("*/ * * * *", CalendarRule::Syntax),
        ("0.5 * * * *", CalendarRule::Syntax),
        ("+5 * * * *", CalendarRule::Syntax),
        ("** * * * *", CalendarRule::Syntax),
    ] {
        assert_eq!(rule(text), want, "rule for {text:?}");
    }
    let long = format!("{} * * * *", vec!["0"; 200].join(","));
    assert_eq!(rule(&long), CalendarRule::TooLong, "a text over 256 bytes");
}

#[test]
fn sj2_a_time_zone_the_database_does_not_list_is_refused_by_its_own_rule() {
    // Zones arrived in slice 4 (SJ200 to SJ207, `calendar_zones.rs`): what
    // is refused is anything that is not a canonical name of the database.
    for tz in ["Europe/Londn", "utc", "Z", "", "UTC+1"] {
        let err = CalendarSchedule::parse("0 6 * * *", tz).expect_err("zone refused");
        assert_eq!(err.rule(), CalendarRule::TimeZone, "zone {tz:?}");
        assert_eq!(err.field(), None, "the zone is no field");
    }
    assert!(CalendarSchedule::parse("0 6 * * *", "UTC").is_ok(), "UTC");
    assert!(
        serde_json::from_str::<CalendarSchedule>(r#"{"cron":"0 6 * * *","tz":"Europe/Londn"}"#)
            .is_err(),
        "the wire form refuses it too"
    );
}

#[test]
fn sj2_a_refusal_names_its_field_and_a_stable_rule_name_and_echoes_nothing() {
    let err = "0 0 * 13 *"
        .parse::<CalendarSchedule>()
        .expect_err("refused");
    assert_eq!(err.field(), Some(CalendarField::Month), "field");
    assert_eq!(err.rule().as_str(), "out_of_range", "rule name");
    assert!(err.to_string().contains("month"), "message names the field");
    let err = "0 0 * * secretname"
        .parse::<CalendarSchedule>()
        .expect_err("refused");
    assert!(!err.to_string().contains("secretname"), "no echo: {err}");
    let names: BTreeSet<&str> = [
        CalendarRule::TooLong,
        CalendarRule::Macro,
        CalendarRule::FieldCount,
        CalendarRule::Name,
        CalendarRule::LastDay,
        CalendarRule::NearestWeekday,
        CalendarRule::NthWeekday,
        CalendarRule::QuestionMark,
        CalendarRule::SundaySeven,
        CalendarRule::OutOfRange,
        CalendarRule::ZeroStep,
        CalendarRule::ReversedRange,
        CalendarRule::BothDays,
        CalendarRule::NoPossibleDate,
        CalendarRule::TimeZone,
        CalendarRule::Syntax,
    ]
    .into_iter()
    .map(CalendarRule::as_str)
    .collect();
    assert_eq!(names.len(), 16, "every rule has a distinct name");
}

// ---------------------------------------------------------------- SJ3

#[test]
fn sj3_occurrences_are_right_across_a_month_end() {
    let daily = parse("30 6 * * *");
    let jan31 = utc(2026, 1, 31, 6, 30);
    let feb1 = utc(2026, 2, 1, 6, 30);
    assert_eq!(daily.next_after(at(jan31)), Some(at(feb1)), "next");
    assert_eq!(
        daily.latest_at_or_before(at(feb1 - 1)),
        Some(at(jan31)),
        "latest"
    );
    assert_eq!(daily.latest_at_or_before(at(feb1)), Some(at(feb1)), "at it");
    assert_eq!(
        daily.latest_at_or_before(at(feb1 + 59)),
        Some(at(feb1)),
        "in its minute"
    );

    let thirty_first = parse("0 0 31 * *");
    assert_eq!(
        thirty_first.next_after(at(utc(2026, 1, 31, 0, 0))),
        Some(at(utc(2026, 3, 31, 0, 0))),
        "February has no 31st"
    );
    assert_eq!(
        thirty_first.latest_at_or_before(at(utc(2026, 5, 30, 12, 0))),
        Some(at(utc(2026, 3, 31, 0, 0))),
        "April has no 31st"
    );
}

#[test]
fn sj3_occurrences_are_right_on_29_february() {
    let leap_day = parse("0 12 29 2 *");
    assert_eq!(
        leap_day.next_after(at(utc(2025, 1, 1, 0, 0))),
        Some(at(utc(2028, 2, 29, 12, 0))),
        "the next leap day"
    );
    assert_eq!(
        leap_day.latest_at_or_before(at(utc(2027, 6, 1, 0, 0))),
        Some(at(utc(2024, 2, 29, 12, 0))),
        "the last leap day"
    );
    // 2100 is not a leap year: 2096 to 2104 is the longest wait there is.
    assert_eq!(
        leap_day.next_after(at(utc(2096, 2, 29, 12, 0))),
        Some(at(utc(2104, 2, 29, 12, 0))),
        "across 2100"
    );
    assert_eq!(
        leap_day.latest_at_or_before(at(utc(2104, 2, 29, 11, 59))),
        Some(at(utc(2096, 2, 29, 12, 0))),
        "back across 2100"
    );
    let daily = parse("0 0 * * *");
    assert_eq!(
        daily.next_after(at(utc(2028, 2, 28, 0, 0))),
        Some(at(utc(2028, 2, 29, 0, 0))),
        "a daily schedule runs on the leap day"
    );
    assert_eq!(
        daily.next_after(at(utc(2027, 2, 28, 0, 0))),
        Some(at(utc(2027, 3, 1, 0, 0))),
        "and skips it in a common year"
    );
}

#[test]
fn sj3_occurrences_are_right_across_a_year_end() {
    let hourly = parse("0 * * * *");
    let last = utc(2026, 12, 31, 23, 0);
    let first = utc(2027, 1, 1, 0, 0);
    assert_eq!(hourly.next_after(at(last)), Some(at(first)), "next");
    assert_eq!(
        hourly.latest_at_or_before(at(first - 1)),
        Some(at(last)),
        "latest"
    );
    let new_year = parse("0 0 1 1 *");
    assert_eq!(
        new_year.next_after(at(first)),
        Some(at(utc(2028, 1, 1, 0, 0))),
        "a year on"
    );
    assert_eq!(
        new_year.latest_at_or_before(at(utc(2027, 12, 31, 23, 59))),
        Some(at(first)),
        "a year back"
    );
}

#[test]
fn sj3_occurrences_are_right_for_a_weekday_only_schedule() {
    // 2026-12-04 is a Friday; 2026-12-07 the Monday after.
    let weekdays = parse("30 6 * * 1-5");
    let friday = utc(2026, 12, 4, 6, 30);
    let monday = utc(2026, 12, 7, 6, 30);
    assert_eq!(
        weekdays.next_after(at(friday)),
        Some(at(monday)),
        "over the weekend"
    );
    assert_eq!(
        weekdays.latest_at_or_before(at(utc(2026, 12, 6, 23, 59))),
        Some(at(friday)),
        "Sunday night looks back to Friday"
    );
    let sunday = parse("0 9 * * 0");
    assert_eq!(
        sunday.next_after(at(friday)),
        Some(at(utc(2026, 12, 6, 9, 0))),
        "Sunday is 0"
    );
}

#[test]
fn sj3_the_edges_of_time_have_no_occurrence() {
    let yearly = parse("0 0 1 6 *");
    assert_eq!(
        yearly.latest_at_or_before(at(0)),
        None,
        "nothing before June 1970"
    );
    assert_eq!(
        yearly.latest_at_or_before(at(utc(1970, 6, 1, 0, 0))),
        Some(at(utc(1970, 6, 1, 0, 0))),
        "the first one"
    );
    let every = parse("* * * * *");
    assert_eq!(
        every.latest_at_or_before(at(0)),
        Some(at(0)),
        "the epoch itself"
    );
    assert_eq!(every.next_after(MAX_CALENDAR_TIME), None, "past year 9999");
    assert_eq!(
        every.latest_at_or_before(at(u64::MAX)),
        None,
        "a time past year 9999"
    );
    assert_eq!(every.next_after(at(u64::MAX)), None, "no overflow");
}

#[test]
fn sj3_the_period_of_an_occurrence_is_its_minute_since_the_epoch() {
    let occurrence = at(utc(2026, 12, 8, 6, 30));
    let period = CalendarSchedule::period_of(occurrence);
    assert_eq!(period, occurrence.as_secs() / 60, "minutes");
    assert_eq!(
        CalendarSchedule::period_time(period),
        Some(occurrence),
        "and back"
    );
    assert_eq!(
        CalendarSchedule::period_time(u64::MAX),
        None,
        "does not fit"
    );
}

#[test]
fn sj14_occurrences_between_counts_to_the_cap_and_then_says_more() {
    let five = parse("*/5 * * * *");
    let start = utc(2026, 12, 8, 6, 0);
    assert_eq!(
        five.occurrences_between(at(start), at(start + 299), 10),
        None,
        "none yet"
    );
    let three = five
        .occurrences_between(at(start), at(start + 900), MISSED_COUNT_CAP)
        .expect("three");
    assert_eq!(
        (three.first, three.last, three.count, three.more),
        (at(start + 300), at(start + 900), 3, false),
        "three occurrences"
    );
    // A week at five minutes is 2 016 occurrences.
    let week = five
        .occurrences_between(at(start), at(start + 604_800), MISSED_COUNT_CAP)
        .expect("a week");
    assert_eq!(week.count, 1_000, "counted to the cap");
    assert!(week.more, "and marked more");
    assert_eq!(week.first, at(start + 300), "first");
    assert_eq!(week.last, at(start + 604_800), "last is the true last");
    let exact = five
        .occurrences_between(at(start), at(start + 300_000), MISSED_COUNT_CAP)
        .expect("exactly a thousand");
    assert_eq!((exact.count, exact.more), (1_000, false), "exactly the cap");
    assert_eq!(
        five.occurrences_between(at(start + 900), at(start), 10),
        None,
        "a span that runs backwards holds nothing"
    );
}

// ---------------------------------------------------------------- SJ4

#[test]
fn sj4_min_gap_is_the_smallest_distance_between_two_occurrences() {
    for (text, want) in [
        ("*/5 * * * *", 300),
        ("59,0 * * * *", 60),
        ("* * * * *", 60),
        ("0 * * * *", 3_600),
        ("30 6 * * *", 86_400),
        // 23:55 one day, 00:00 the next: midnight is included.
        ("55,0 23,0 * * *", 300),
        ("55 23 * * *", 86_400),
        ("0 0,23 * * *", 3_600),
        // Weekdays only: Monday to Tuesday is one day.
        ("30 6 * * 1-5", 86_400),
        // Monday and Wednesday: two days.
        ("0 6 * * 1,3", 2 * 86_400),
        // Weekly.
        ("0 6 * * 1", 7 * 86_400),
        // The 31st then the 1st: one day, across a month end.
        ("0 0 31,1 * *", 86_400),
        // 23:00 on the 31st and 01:00 on the 1st would be two hours apart,
        // but one schedule has one set of hours: 01:00 to 23:00 the same
        // day is the smallest.
        ("0 1,23 1,31 * *", 2 * 3_600),
        // Monthly on the 1st: February is the shortest month.
        ("0 0 1 * *", 28 * 86_400),
        // Yearly.
        ("0 0 1 1 *", 365 * 86_400),
        // Every leap day: four years with one leap day between.
        ("0 0 29 2 *", 1_461 * 86_400),
        // The 15th of June and of July.
        ("0 0 15 6,7 *", 30 * 86_400),
    ] {
        assert_eq!(parse(text).min_gap_secs(), want, "min gap of {text:?}");
    }
}

// ------------------------------------------------------- the properties

/// One generated field: its text and, worked out here, the values it
/// matches.
#[derive(Debug, Clone)]
struct Field {
    text: String,
    values: BTreeSet<u64>,
}

fn field(low: u64, high: u64) -> impl Strategy<Value = Field> {
    let all = move || (low..=high).collect::<BTreeSet<u64>>();
    prop_oneof![
        Just(Field {
            text: "*".to_owned(),
            values: all(),
        }),
        (1..=(high - low + 1)).prop_map(move |step| Field {
            text: format!("*/{step}"),
            values: (low..=high)
                .step_by(usize::try_from(step).expect("step"))
                .collect(),
        }),
        (low..=high).prop_map(|value| Field {
            text: value.to_string(),
            values: BTreeSet::from([value]),
        }),
        proptest::collection::btree_set(low..=high, 1..5).prop_map(|values| Field {
            text: values
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(","),
            values,
        }),
        (low..=high, low..=high, 1..=(high - low + 1)).prop_map(move |(a, b, step)| {
            let (first, last) = (a.min(b), a.max(b));
            Field {
                text: format!("{first}-{last}/{step}"),
                values: (first..=last)
                    .step_by(usize::try_from(step).expect("step"))
                    .collect(),
            }
        }),
    ]
}

fn star(low: u64, high: u64) -> Field {
    Field {
        text: "*".to_owned(),
        values: (low..=high).collect(),
    }
}

/// A generated schedule: five fields, at most one of the two day fields
/// restricted.
#[derive(Debug, Clone)]
struct Spec {
    fields: [Field; 5],
}

impl Spec {
    fn text(&self) -> String {
        self.fields
            .iter()
            .map(|f| f.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The oracle: does the minute that holds `secs` match?
    fn matches(&self, secs: u64) -> bool {
        let minutes = secs / 60;
        let (minute, hours) = (minutes % 60, minutes / 60);
        let (hour, days) = (hours % 24, hours / 24);
        let weekday = (days + 4) % 7;
        let mut year = 1970;
        let mut left = days;
        loop {
            let len = if leap(year) { 366 } else { 365 };
            if left < len {
                break;
            }
            left -= len;
            year += 1;
        }
        let mut month = 1;
        while left >= month_len(year, month) {
            left -= month_len(year, month);
            month += 1;
        }
        let day = left + 1;
        self.fields[0].values.contains(&minute)
            && self.fields[1].values.contains(&hour)
            && self.fields[2].values.contains(&day)
            && self.fields[3].values.contains(&month)
            && self.fields[4].values.contains(&weekday)
    }
}

fn spec() -> impl Strategy<Value = Spec> {
    let days = prop_oneof![
        Just((star(1, 31), star(0, 6))),
        field(1, 31).prop_map(|dom| (dom, star(0, 6))),
        field(0, 6).prop_map(|dow| (star(1, 31), dow)),
    ];
    (field(0, 59), field(0, 23), days, field(1, 12)).prop_map(
        |(minute, hour, (dom, dow), month)| Spec {
            fields: [minute, hour, dom, month, dow],
        },
    )
}

/// A time between 2020 and 2040.
fn time() -> impl Strategy<Value = u64> {
    1_577_836_800_u64..2_208_988_800
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn sj3_latest_of_next_is_next_and_both_agree_with_the_oracle(spec in spec(), t in time()) {
        let Ok(schedule) = spec.text().parse::<CalendarSchedule>() else {
            // Only a both-days or impossible-date spec fails to parse.
            let rule = rule(&spec.text());
            prop_assert!(
                matches!(rule, CalendarRule::BothDays | CalendarRule::NoPossibleDate),
                "{} refused by {rule}", spec.text()
            );
            return Ok(());
        };
        let next = schedule.next_after(at(t)).expect("a next occurrence");
        prop_assert!(next.as_secs() > t, "next is strictly after");
        prop_assert_eq!(next.as_secs() % 60, 0, "next is a whole minute");
        prop_assert!(spec.matches(next.as_secs()), "the oracle agrees next matches");
        prop_assert_eq!(schedule.latest_at_or_before(next), Some(next), "latest(next) = next");
        prop_assert_eq!(
            schedule.latest_at_or_before(at(next.as_secs() + 59)),
            Some(next),
            "anywhere in its minute"
        );

        let latest = schedule.latest_at_or_before(at(t)).expect("an earlier occurrence");
        prop_assert!(latest.as_secs() <= t, "latest is at or before");
        prop_assert!(spec.matches(latest.as_secs()), "the oracle agrees latest matches");
        prop_assert_eq!(schedule.next_after(at(latest.as_secs().saturating_sub(1))), Some(latest), "next(latest - 1) = latest");
        if latest.as_secs() < t {
            prop_assert_eq!(schedule.next_after(latest), Some(next), "nothing lies between them");
        }

        // No minute strictly between the two matches, up to three days.
        let mut minute = latest.as_secs() + 60;
        let mut checked = 0;
        while minute < next.as_secs() && checked < 4_320 {
            prop_assert!(!spec.matches(minute), "the oracle finds {minute} between");
            minute += 60;
            checked += 1;
        }
    }

    #[test]
    fn sj4_min_gap_is_never_above_an_observed_gap_and_is_reached(spec in spec(), t in time()) {
        let Ok(schedule) = spec.text().parse::<CalendarSchedule>() else {
            return Ok(());
        };
        let min_gap = schedule.min_gap_secs();
        prop_assert!(min_gap >= 60, "at least a minute");
        prop_assert_eq!(min_gap % 60, 0, "whole minutes");
        let mut previous = schedule.next_after(at(t)).expect("an occurrence");
        let mut smallest = u64::MAX;
        for _ in 0..600 {
            let next = schedule.next_after(previous).expect("an occurrence");
            smallest = smallest.min(next.as_secs() - previous.as_secs());
            previous = next;
        }
        prop_assert!(smallest >= min_gap, "observed {smallest} below min gap {min_gap}");
        // With every day matching, two days of walking meet the smallest
        // gap, midnight included.
        let every_day = spec.fields[2..].iter().all(|f| f.text == "*");
        if every_day {
            prop_assert_eq!(smallest, min_gap, "the smallest gap is reached");
        }
    }

    #[test]
    fn sj3_occurrences_between_agrees_with_stepping(spec in spec(), t in time(), span in 0_u64..200_000) {
        let Ok(schedule) = spec.text().parse::<CalendarSchedule>() else {
            return Ok(());
        };
        let until = t + span;
        let mut stepped = Vec::new();
        let mut cursor = at(t);
        while let Some(next) = schedule.next_after(cursor) {
            if next.as_secs() > until {
                break;
            }
            stepped.push(next);
            cursor = next;
        }
        match schedule.occurrences_between(at(t), at(until), 50) {
            None => prop_assert!(stepped.is_empty(), "stepping found {}", stepped.len()),
            Some(found) => {
                prop_assert_eq!(Some(&found.first), stepped.first(), "first");
                prop_assert_eq!(Some(&found.last), stepped.last(), "last");
                let total = u64::try_from(stepped.len()).expect("count");
                prop_assert_eq!(found.count, total.min(50), "count");
                prop_assert_eq!(found.more, total > 50, "more");
            }
        }
    }
}

#[test]
fn once_utc_minute_is_exhausted_and_round_trips() {
    let due = utc(2028, 2, 29, 13, 7);
    let schedule = parse("once  2028-02-29T13:07Z");
    assert_eq!(schedule.as_str(), "once 2028-02-29T13:07Z");
    assert_eq!(schedule.single_occurrence(), Some(at(due)));
    assert_eq!(schedule.latest_at_or_before(at(due - 1)), None);
    assert_eq!(schedule.latest_at_or_before(at(due)), Some(at(due)));
    assert_eq!(schedule.next_after(at(due - 1)), Some(at(due)));
    assert_eq!(schedule.next_after(at(due)), None);
    assert_eq!(schedule.min_gap_secs_from(at(0)), u64::MAX);
    let span = schedule
        .occurrences_between(at(0), MAX_CALENDAR_TIME, 100)
        .expect("once");
    assert_eq!(
        (span.first, span.last, span.count, span.more),
        (at(due), at(due), 1, false)
    );
    assert_eq!(
        schedule.occurrences_between(at(due), MAX_CALENDAR_TIME, 100),
        None
    );
    let json = serde_json::to_string(&schedule).expect("wire");
    assert_eq!(
        serde_json::from_str::<CalendarSchedule>(&json).expect("parse"),
        schedule
    );
    assert_eq!(
        parse("once 1970-01-01T00:00Z").single_occurrence(),
        Some(at(0))
    );
    assert_eq!(
        parse("once 9999-12-31T23:59Z").single_occurrence(),
        Some(at(MAX_CALENDAR_TIME.as_secs() - 59))
    );
}
#[test]
fn once_refuses_inexact_or_ambiguous_dates() {
    for text in [
        "once",
        "once 2026-02-29T11:00Z",
        "once 2100-02-29T00:00Z",
        "once 2027-01-01T24:00Z",
        "once 2027-01-01T00:60Z",
        "once 2027-01-01T00:00:30Z",
        "once 2027-01-01T00:00+00:00",
        "once 2027-01-01T00:00Z extra",
        "once 1969-12-31T23:59Z",
        "once 2027-01-λT00:00Z",
    ] {
        assert_eq!(rule(text), CalendarRule::Once, "{text}");
    }
    assert!(CalendarSchedule::parse("once 2027-01-01T00:00Z", "Europe/London").is_err());
}
