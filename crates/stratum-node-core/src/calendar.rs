//! Calendar schedules support one UTC minute or recurring five-field cron
//! in UTC or an IANA time zone. A single occurrence uses
//! `once YYYY-MM-DDTHH:MMZ` and has no following occurrence.
//!
//! A recurring [`CalendarSchedule`] is the text `minute hour day-of-month month
//! day-of-week`. Each field is `*`, a number, a list `a,b`, a range `a-b`,
//! or a step `*/n` or `a-b/n`. Day of week is 0 to 6 with Sunday 0. An
//! **occurrence** is a whole minute of the schedule's zone that every field
//! matches, and is stored and compared as the UTC minute it falls in.
//!
//! The zone is `UTC` unless a name from the bundled IANA database is given
//! (`Europe/London`). Where clocks change, an occurrence in the hour that
//! does not exist runs once at the change, and one in the hour that happens
//! twice runs once, at the earlier instant (see the `zone` rules in
//! [`CalendarSchedule`]).
//!
//! The form is narrower than cron on purpose. Names, `@` macros, a sixth
//! field, `L`, `W`, `#`, `?` and 7 for Sunday are refused, and so is a
//! schedule that restricts both day-of-month and day-of-week: cron runs
//! such a line when *either* matches, which surprises people, so one of the
//! two must be `*`. A schedule with no possible date (30 February) is
//! refused too. Each refusal has its own [`CalendarRule`].
//!
//! A calendar job's period is its occurrence in whole minutes since the
//! Unix epoch ([`CalendarSchedule::period_of`]), which is unique per
//! installation without an anchor and survives a change of schedule.
//!
//! Nothing here reads a clock: the controller owns it and passes the time.
//! Times after the year 9999 ([`MAX_CALENDAR_TIME`]) have no occurrence.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::id::UnixTime;
use crate::zone::Zone;

/// The name of UTC, the zone a schedule reads in when none is given.
pub const CALENDAR_TZ_UTC: &str = "UTC";

/// The longest schedule text, in bytes.
pub const MAX_CALENDAR_TEXT_BYTES: usize = 256;

/// The smallest gap between two occurrences any node accepts, in seconds.
/// A manifest's `schedule.min_interval_secs` and the node's
/// `limits.job_min_interval_secs` can only raise it.
pub const MIN_CALENDAR_GAP_SECS: u64 = 300;

/// How old an occurrence may be and still run under [`MissedPolicy::Skip`],
/// in seconds; also how long such a job may wait for its first lease before
/// it is recorded `skipped` with the outcome `late`.
pub const MISSED_GRACE_SECS: u64 = 300;

/// The most passed-over occurrences a `schedule.missed` record counts; past
/// it the record says `more`.
pub const MISSED_COUNT_CAP: u64 = 1_000;

/// The last second a schedule is evaluated for: 9999-12-31T23:59:59Z.
pub const MAX_CALENDAR_TIME: UnixTime = UnixTime::from_secs(253_402_300_799);

/// Days in the 400-year Gregorian cycle, after which dates and weekdays
/// repeat exactly.
const CYCLE_DAYS: u64 = 146_097;

/// The most days a search walks. The longest wait between two matching
/// days is from 29 February 2096 to 29 February 2104, 2 922 days.
const SEARCH_DAYS: u64 = 3_000;

const MINUTES_PER_DAY: u64 = 1_440;

/// The most local times a search in a zone walks past before it gives up:
/// far more than a repeated hour of the busiest schedule holds.
const WALK_STEPS: usize = 10_000;

/// One of the five fields of a schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CalendarField {
    /// The first field, 0 to 59.
    Minute,
    /// The second field, 0 to 23.
    Hour,
    /// The third field, 1 to 31.
    DayOfMonth,
    /// The fourth field, 1 to 12.
    Month,
    /// The fifth field, 0 to 6, Sunday 0.
    DayOfWeek,
}

impl CalendarField {
    const ALL: [Self; 5] = [
        Self::Minute,
        Self::Hour,
        Self::DayOfMonth,
        Self::Month,
        Self::DayOfWeek,
    ];

    /// Returns the field's name as the documentation writes it, such as
    /// `day-of-month`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Minute => "minute",
            Self::Hour => "hour",
            Self::DayOfMonth => "day-of-month",
            Self::Month => "month",
            Self::DayOfWeek => "day-of-week",
        }
    }

    /// The smallest and largest value the field takes.
    const fn bounds(self) -> (u64, u64) {
        match self {
            Self::Minute => (0, 59),
            Self::Hour => (0, 23),
            Self::DayOfMonth => (1, 31),
            Self::Month => (1, 12),
            Self::DayOfWeek => (0, 6),
        }
    }
}

impl fmt::Display for CalendarField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The rule a schedule text broke.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CalendarRule {
    /// The text is longer than [`MAX_CALENDAR_TEXT_BYTES`].
    TooLong,
    /// An `@` macro such as `@daily`.
    Macro,
    /// A single occurrence needs a valid date and a whole UTC minute.
    Once,
    /// Not exactly five fields.
    FieldCount,
    /// A month or weekday name such as `JAN` or `mon`.
    Name,
    /// `L` (last day).
    LastDay,
    /// `W` (nearest weekday).
    NearestWeekday,
    /// `#` (nth weekday of the month).
    NthWeekday,
    /// `?` (no specific value).
    QuestionMark,
    /// 7 for Sunday; Sunday is 0.
    SundaySeven,
    /// A value outside its field's range, or a step larger than the field.
    OutOfRange,
    /// A step of 0.
    ZeroStep,
    /// A range whose first value is above its last.
    ReversedRange,
    /// Both day-of-month and day-of-week restricted; one must be `*`.
    BothDays,
    /// No date ever matches, such as 30 February.
    NoPossibleDate,
    /// A time zone other than `UTC`.
    TimeZone,
    /// Anything else that is not the grammar: an empty item, a stray
    /// character, a step on a single number.
    Syntax,
}

impl CalendarRule {
    /// Returns a short, stable name for the rule, such as `both_days`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TooLong => "too_long",
            Self::Macro => "macro",
            Self::Once => "once",
            Self::FieldCount => "field_count",
            Self::Name => "name",
            Self::LastDay => "last_day",
            Self::NearestWeekday => "nearest_weekday",
            Self::NthWeekday => "nth_weekday",
            Self::QuestionMark => "question_mark",
            Self::SundaySeven => "sunday_seven",
            Self::OutOfRange => "out_of_range",
            Self::ZeroStep => "zero_step",
            Self::ReversedRange => "reversed_range",
            Self::BothDays => "both_days",
            Self::NoPossibleDate => "no_possible_date",
            Self::TimeZone => "time_zone",
            Self::Syntax => "syntax",
        }
    }

    /// Returns one sentence a client can print for the rule.
    pub const fn explain(self) -> &'static str {
        match self {
            Self::TooLong => "the schedule is longer than 256 bytes",
            Self::Macro => "@ macros are not accepted; write the five fields",
            Self::Once => "use once YYYY-MM-DDTHH:MMZ with a valid date and UTC zone",
            Self::FieldCount => {
                "a schedule has exactly five fields: minute hour day-of-month month day-of-week"
            }
            Self::Name => "month and weekday names are not accepted; write numbers",
            Self::LastDay => "L (last day) is not accepted",
            Self::NearestWeekday => "W (nearest weekday) is not accepted",
            Self::NthWeekday => "# (nth weekday) is not accepted",
            Self::QuestionMark => "? is not accepted; write *",
            Self::SundaySeven => "Sunday is 0, not 7",
            Self::OutOfRange => "a value is outside its field's range",
            Self::ZeroStep => "a step of 0 never advances",
            Self::ReversedRange => "a range must run from its lower value to its higher",
            Self::BothDays => {
                "day-of-month and day-of-week cannot both be restricted; one of them must be *"
            }
            Self::NoPossibleDate => "no date ever matches this schedule",
            Self::TimeZone => "the time zone is not UTC or an IANA zone name this node knows",
            Self::Syntax => {
                "each field is *, a number, a list a,b, a range a-b, or a step */n or a-b/n"
            }
        }
    }
}

impl fmt::Display for CalendarRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A schedule refusal: the rule, and the field when one field broke it.
///
/// The message never echoes the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CalendarError {
    rule: CalendarRule,
    field: Option<CalendarField>,
}

impl CalendarError {
    const fn of(rule: CalendarRule) -> Self {
        Self { rule, field: None }
    }

    const fn at(rule: CalendarRule, field: CalendarField) -> Self {
        Self {
            rule,
            field: Some(field),
        }
    }

    /// Returns the rule broken.
    pub const fn rule(&self) -> CalendarRule {
        self.rule
    }

    /// Returns the field that broke it; `None` when the rule concerns the
    /// whole text or the time zone.
    pub const fn field(&self) -> Option<CalendarField> {
        self.field
    }
}

impl fmt::Display for CalendarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.field {
            Some(field) => write!(
                f,
                "calendar schedule refused at {field} ({}): {}",
                self.rule,
                self.rule.explain()
            ),
            None => write!(
                f,
                "calendar schedule refused ({}): {}",
                self.rule,
                self.rule.explain()
            ),
        }
    }
}

impl std::error::Error for CalendarError {}

/// What becomes of occurrences that passed while no job could be made: the
/// controller was down, the owner suspended, or an earlier job still ran.
///
/// At most the latest missed occurrence ever runs; the others are counted
/// in one `schedule.missed` audit record.
///
/// # Examples
///
/// ```
/// use stratum_node_core::MissedPolicy;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// assert_eq!(MissedPolicy::default(), MissedPolicy::RunLatest);
/// assert_eq!(serde_json::to_string(&MissedPolicy::Skip)?, r#""skip""#);
/// assert_eq!("run_latest".parse::<MissedPolicy>()?, MissedPolicy::RunLatest);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MissedPolicy {
    /// Run once, for the latest missed occurrence, however late.
    #[default]
    RunLatest,
    /// Run the latest missed occurrence only if it is at most
    /// [`MISSED_GRACE_SECS`] old; otherwise run nothing.
    Skip,
}

impl MissedPolicy {
    /// Returns the stored and wire name, `run_latest` or `skip`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RunLatest => "run_latest",
            Self::Skip => "skip",
        }
    }
}

impl fmt::Display for MissedPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A missed-run policy name that is neither `run_latest` nor `skip`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("missed-run policy must be run_latest or skip")]
pub struct ParseMissedPolicyError;

impl FromStr for MissedPolicy {
    type Err = ParseMissedPolicyError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "run_latest" => Ok(Self::RunLatest),
            "skip" => Ok(Self::Skip),
            _ => Err(ParseMissedPolicyError),
        }
    }
}

/// The smallest gap between two occurrences of a schedule, and what set it
/// (see [`CalendarSchedule::min_gap_from`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MinGap {
    /// The smallest distance between two occurrences, in seconds.
    pub secs: u64,
    /// The clock change the smallest gap straddles, when the clock change
    /// makes it smaller than the five fields alone say; `None` when the
    /// fields set it.
    pub clock_change: Option<UnixTime>,
}

/// The occurrences of a schedule in a span of time, as
/// [`CalendarSchedule::occurrences_between`] counts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Occurrences {
    /// The earliest occurrence in the span.
    pub first: UnixTime,
    /// The latest occurrence in the span.
    pub last: UnixTime,
    /// How many occurrences the span holds, counted up to the cap given.
    pub count: u64,
    /// `true` when the span holds more occurrences than `count`.
    pub more: bool,
}

/// A single UTC minute or a recurring calendar with five cron fields and a zone.
///
/// On the wire it is `{"cron":"30 6 * * 1-5","tz":"UTC"}`; `tz` absent
/// reads as `UTC`, and deserialising validates as [`parse`](Self::parse)
/// does. The text is kept as given with its whitespace collapsed to single
/// spaces, and two schedules are equal when those texts are.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{CalendarRule, CalendarSchedule, UnixTime};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// // 06:30 UTC, Monday to Friday.
/// let weekdays: CalendarSchedule = "30 6 * * 1-5".parse()?;
/// assert_eq!(weekdays.to_string(), "30 6 * * 1-5");
///
/// // Friday 2 January 1970 at 06:30 is 109 800 s after the epoch.
/// let friday = UnixTime::from_secs(109_800);
/// assert_eq!(weekdays.latest_at_or_before(UnixTime::from_secs(110_000)), Some(friday));
/// // The next one is Monday 5 January: the weekend has none.
/// assert_eq!(weekdays.next_after(friday), Some(UnixTime::from_secs(369_000)));
/// assert_eq!(weekdays.min_gap_secs(), 86_400);
/// assert_eq!(CalendarSchedule::period_of(friday), 1_830);
///
/// // Every five minutes is the tightest schedule any node accepts.
/// assert_eq!("*/5 * * * *".parse::<CalendarSchedule>()?.min_gap_secs(), 300);
///
/// let err = "0 0 1 * 1".parse::<CalendarSchedule>().unwrap_err();
/// assert_eq!(err.rule(), CalendarRule::BothDays);
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "CalendarWire", into = "CalendarWire")]
pub struct CalendarSchedule {
    text: String,
    /// One bit per matching value, bit `v` for value `v`, in field order.
    masks: [u64; 5],
    once: Option<UnixTime>,
    zone: Zone,
}

impl PartialEq for CalendarSchedule {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text && self.zone.name() == other.zone.name()
    }
}

impl Eq for CalendarSchedule {}

impl std::hash::Hash for CalendarSchedule {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.text.hash(state);
        self.zone.name().hash(state);
    }
}

/// The wire form of a [`CalendarSchedule`].
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CalendarWire {
    cron: String,
    #[serde(default = "utc")]
    tz: String,
}

fn utc() -> String {
    CALENDAR_TZ_UTC.to_owned()
}

impl TryFrom<CalendarWire> for CalendarSchedule {
    type Error = CalendarError;

    fn try_from(wire: CalendarWire) -> Result<Self, Self::Error> {
        Self::parse(&wire.cron, &wire.tz)
    }
}

impl From<CalendarSchedule> for CalendarWire {
    fn from(schedule: CalendarSchedule) -> Self {
        Self {
            cron: schedule.text,
            tz: schedule.zone.name().to_owned(),
        }
    }
}

impl fmt::Debug for CalendarSchedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CalendarSchedule({})", self.text)
    }
}

impl fmt::Display for CalendarSchedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl FromStr for CalendarSchedule {
    type Err = CalendarError;

    /// Parses a one-off minute or five recurring fields in UTC.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text, CALENDAR_TZ_UTC)
    }
}

// Search the same Gregorian conversion used by the display code. Matching
// the complete fixed-width text rejects impossible dates and noncanonical times.
fn single_minute(value: &str) -> Option<UnixTime> {
    if value.len() != 17 || !value.is_ascii() || &value[10..11] != "T" || !value.ends_with('Z') {
        return None;
    }
    let target = format!("{} {} UTC", &value[..10], &value[11..16]);
    let mut low = 0;
    let mut high = MAX_CALENDAR_TIME.as_secs() / 60 + 1;
    while low < high {
        let mid = low + (high - low) / 2;
        let instant = UnixTime::from_secs(mid * 60);
        match calendar_time_text(instant).cmp(&target) {
            std::cmp::Ordering::Equal => return Some(instant),
            std::cmp::Ordering::Less => low = mid + 1,
            std::cmp::Ordering::Greater => high = mid,
        }
    }
    None
}

impl CalendarSchedule {
    /// The sole UTC occurrence, or `None` for a recurring schedule.
    pub fn single_occurrence(&self) -> Option<UnixTime> {
        self.once
    }

    /// Parses a single UTC minute or a recurring schedule with its time zone.
    ///
    /// # Errors
    ///
    /// A [`CalendarError`] naming the first rule broken: the time zone,
    /// then the text as a whole, then each field in order, then the rules
    /// across fields ([`CalendarRule::BothDays`],
    /// [`CalendarRule::NoPossibleDate`]).
    pub fn parse(cron: &str, tz: &str) -> Result<Self, CalendarError> {
        let Some(zone) = Zone::parse(tz) else {
            return Err(CalendarError::of(CalendarRule::TimeZone));
        };
        if cron.len() > MAX_CALENDAR_TEXT_BYTES {
            return Err(CalendarError::of(CalendarRule::TooLong));
        }
        let fields: Vec<&str> = cron.split_ascii_whitespace().collect();
        if fields.first() == Some(&"once") {
            let ["once", date] = fields.as_slice() else {
                return Err(CalendarError::of(CalendarRule::Once));
            };
            let instant = single_minute(date)
                .filter(|_| tz == CALENDAR_TZ_UTC)
                .ok_or_else(|| CalendarError::of(CalendarRule::Once))?;
            return Ok(Self {
                text: fields.join(" "),
                once: Some(instant),
                masks: [0; 5],
                zone,
            });
        }
        if fields.first().is_some_and(|first| first.starts_with('@')) {
            return Err(CalendarError::of(CalendarRule::Macro));
        }
        if fields.len() != CalendarField::ALL.len() {
            return Err(CalendarError::of(CalendarRule::FieldCount));
        }
        let mut masks = [0_u64; 5];
        for ((mask, field), text) in masks.iter_mut().zip(CalendarField::ALL).zip(&fields) {
            *mask = parse_field(text, field)?;
        }
        let [_, _, days, months, _] = masks;
        if fields[2] != "*" && fields[4] != "*" {
            return Err(CalendarError::of(CalendarRule::BothDays));
        }
        let possible = (1..=12).any(|month| {
            months & (1 << month) != 0
                && (1..=longest_month(month)).any(|day| days & (1 << day) != 0)
        });
        if !possible {
            return Err(CalendarError::of(CalendarRule::NoPossibleDate));
        }
        Ok(Self {
            text: fields.join(" "),
            masks,
            once: None,
            zone,
        })
    }

    /// Returns the schedule text with single spaces between fields.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Returns the name of the time zone the fields are read in: `UTC` or
    /// an IANA name from the bundled database.
    pub fn tz(&self) -> &str {
        self.zone.name()
    }

    /// Returns the period number of the occurrence at `occurrence`: whole
    /// minutes since the Unix epoch.
    pub const fn period_of(occurrence: UnixTime) -> u64 {
        occurrence.as_secs() / 60
    }

    /// Returns the time a calendar period number stands for: the start of
    /// that minute, or `None` when it does not fit.
    pub const fn period_time(period: u64) -> Option<UnixTime> {
        match period.checked_mul(60) {
            Some(secs) => Some(UnixTime::from_secs(secs)),
            None => None,
        }
    }

    /// Returns the latest occurrence at or before `time`, or `None` when
    /// there is none since the epoch or `time` is after
    /// [`MAX_CALENDAR_TIME`].
    pub fn latest_at_or_before(&self, time: UnixTime) -> Option<UnixTime> {
        if time > MAX_CALENDAR_TIME {
            return None;
        }
        if let Some(once) = self.once {
            return (once <= time).then_some(once);
        }
        if self.zone.is_utc() {
            return self.local_latest(time);
        }
        let now = i64::try_from(time.as_secs()).ok()?;
        let ceiling = self.zone.local_ceiling(now)?;
        let mut local = self.local_latest(UnixTime::from_secs(u64::try_from(ceiling).ok()?))?;
        // The instant of a local time never falls as the local time rises, so
        // the first one at or before `time` going down is the latest.
        for _ in 0..WALK_STEPS {
            let at = self.zone.utc_of(i64::try_from(local.as_secs()).ok()?)?;
            if at <= now {
                return u64::try_from(at).ok().map(UnixTime::from_secs);
            }
            local = self.local_latest(UnixTime::from_secs(local.as_secs().checked_sub(60)?))?;
        }
        None
    }

    /// [`latest_at_or_before`](Self::latest_at_or_before) on the zone's own
    /// clock: `time` and the answer are wall-clock readings counted from
    /// 1970-01-01T00:00 as if that clock were UTC.
    fn local_latest(&self, time: UnixTime) -> Option<UnixTime> {
        if time > MAX_CALENDAR_TIME {
            return None;
        }
        let minute = time.as_secs() / 60;
        let mut day = minute / MINUTES_PER_DAY;
        let mut limit = minute % MINUTES_PER_DAY;
        for _ in 0..SEARCH_DAYS {
            if self.day_matches(day) {
                if let Some(slot) = self.last_slot(limit) {
                    return Some(at(day, slot));
                }
            }
            day = day.checked_sub(1)?;
            limit = MINUTES_PER_DAY - 1;
        }
        None
    }

    /// Returns the earliest occurrence strictly after `time`, or `None`
    /// when it would fall after [`MAX_CALENDAR_TIME`].
    pub fn next_after(&self, time: UnixTime) -> Option<UnixTime> {
        if time >= MAX_CALENDAR_TIME {
            return None;
        }
        if let Some(once) = self.once {
            return (once > time).then_some(once);
        }
        if self.zone.is_utc() {
            return self.local_next(time);
        }
        let now = i64::try_from(time.as_secs()).ok()?;
        let clock = self.zone.local_of(now)?.max(0);
        // The first local time after the minute the clock reads now. The
        // occurrence in that minute itself maps to `time` or earlier, so it
        // is never the answer, except where the clock reads before its own
        // epoch (west of UTC, in the first hours of 1970): then the epoch's
        // own minute is the first candidate.
        let from = u64::try_from(clock).ok()? / 60 * 60;
        let mut local = if from == 0 && self.local_latest(UnixTime::from_secs(0)).is_some() {
            UnixTime::from_secs(0)
        } else {
            self.local_next(UnixTime::from_secs(from))?
        };
        for _ in 0..WALK_STEPS {
            let at = self.zone.utc_of(i64::try_from(local.as_secs()).ok()?)?;
            if at > now {
                let found = UnixTime::from_secs(u64::try_from(at).ok()?);
                return (found <= MAX_CALENDAR_TIME).then_some(found);
            }
            local = self.local_next(local)?;
        }
        None
    }

    /// [`next_after`](Self::next_after) on the zone's own clock.
    fn local_next(&self, time: UnixTime) -> Option<UnixTime> {
        if time >= MAX_CALENDAR_TIME {
            return None;
        }
        let minute = time.as_secs() / 60 + 1;
        let first_day = minute / MINUTES_PER_DAY;
        for day in first_day..first_day + SEARCH_DAYS {
            let from = if day == first_day {
                minute % MINUTES_PER_DAY
            } else {
                0
            };
            if !self.day_matches(day) {
                continue;
            }
            if let Some(slot) = self.first_slot(from) {
                let found = at(day, slot);
                return (found <= MAX_CALENDAR_TIME).then_some(found);
            }
        }
        None
    }

    /// Counts the occurrences after `after` and at or before `until`, up to
    /// `cap`. `None` when the span holds none.
    pub fn occurrences_between(
        &self,
        after: UnixTime,
        until: UnixTime,
        cap: u64,
    ) -> Option<Occurrences> {
        let last = self.latest_at_or_before(until)?;
        if last <= after {
            return None;
        }
        let first = self.next_after(after)?;
        let mut reached = first;
        let mut count = 1;
        while reached < last && count < cap {
            reached = self.next_after(reached)?;
            count += 1;
        }
        Some(Occurrences {
            first,
            last,
            count,
            more: reached < last,
        })
    }

    /// Returns `u64::MAX` for a single occurrence. Otherwise returns
    /// the smallest distance between two occurrences on the fields
    /// alone, in seconds, midnight and month ends included: what a node
    /// compares with its floor on a clock that never changes.
    /// `*/5 * * * *` gives 300 and `59,0 * * * *` gives 60.
    ///
    /// In a zone with clock changes this is **not** the whole answer: a
    /// clock set forward can bring two occurrences closer than the fields
    /// say. Use [`min_gap_from`](Self::min_gap_from) for the floor check; for
    /// UTC the two agree.
    pub fn min_gap_secs(&self) -> u64 {
        self.local_min_gap_secs()
    }

    /// The smallest distance between two occurrences after `now`, in
    /// seconds, counting the clock changes the zone makes from `now` until
    /// 2100: [`min_gap_secs`](Self::min_gap_secs) for UTC.
    ///
    /// `0,58 1,3 * * *` in New York is 3 480 s apart on the fields and 120 s
    /// apart on the night the clocks go forward; `0 9 * * 0` in London is
    /// 604 800 s apart on the fields and 601 200 s across the change in
    /// March. Changes before `now` cannot bring two future occurrences
    /// closer, so they are not read: the answer depends on `now`, and a
    /// caller that wants a deterministic answer passes the time it was
    /// given.
    ///
    /// The cost is a few occurrence searches per change (at most 208 changes
    /// from 2026 to 2100, in Hebron and Gaza), independent of how often the
    /// schedule fires; sparse schedules cost more per search, because each
    /// scans day by day (see the contract for measured figures).
    pub fn min_gap_from(&self, now: UnixTime) -> MinGap {
        self.min_gap_between(now, crate::zone::GAP_SCAN_UNTIL)
    }

    /// [`min_gap_from`](Self::min_gap_from) with the answer only in seconds.
    pub fn min_gap_secs_from(&self, now: UnixTime) -> u64 {
        self.min_gap_from(now).secs
    }

    /// The smallest gap after `now` over the changes in `now..until`.
    ///
    /// Only a pair of consecutive occurrences that straddles a change can be
    /// closer than the fields say, so for each change `c` it looks at the
    /// latest occurrence before `c`, `p`, the one after it, `n`, and the next,
    /// `n2`: `(p, n)` crosses the change (a time in a skipped hour collapses
    /// into `c`, or the wall clock jumps), and `(n, n2)` is the pair after a
    /// collapse into `c`. Pairs whose first occurrence is not after `now`
    /// never both run and are left out.
    fn min_gap_between(&self, now: UnixTime, until: i64) -> MinGap {
        let fields = self.local_min_gap_secs();
        let mut found = MinGap {
            secs: fields,
            clock_change: None,
        };
        let Ok(from) = i64::try_from(now.as_secs()) else {
            return found;
        };
        for change in self.zone.changes_between(from, until) {
            let Some(gap) = self.gap_across(change, now) else {
                continue;
            };
            if gap < found.secs {
                found = MinGap {
                    secs: gap,
                    clock_change: u64::try_from(change).ok().map(UnixTime::from_secs),
                };
            }
        }
        found
    }

    /// The smaller of the two gaps `(p, n)` and `(n, n2)` around `change`,
    /// leaving out pairs that begin at or before `now`.
    fn gap_across(&self, change: i64, now: UnixTime) -> Option<u64> {
        let before = u64::try_from(change.checked_sub(1)?).ok()?;
        let p = self.latest_at_or_before(UnixTime::from_secs(before))?;
        let n = self.next_after(p)?;
        let mut smallest = None;
        if p > now {
            smallest = Some(n.as_secs() - p.as_secs());
        }
        if n > now {
            // A failed lookup after `n` leaves the gap already found.
            if let Some(n2) = self.next_after(n) {
                let gap = n2.as_secs() - n.as_secs();
                smallest = Some(smallest.map_or(gap, |held: u64| held.min(gap)));
            }
        }
        smallest
    }

    /// The smallest gap the five fields give on a clock without changes.
    fn local_min_gap_secs(&self) -> u64 {
        if self.once.is_some() {
            return u64::MAX;
        }
        let slots: Vec<u64> = (0..MINUTES_PER_DAY)
            .filter(|slot| self.slot_matches(*slot))
            .collect();
        let within_day = slots.windows(2).map(|pair| pair[1] - pair[0]).min();
        let (Some(first), Some(last)) = (slots.first(), slots.last()) else {
            return u64::MAX;
        };
        // The smallest number of days between two matching days, over one
        // whole Gregorian cycle and around its end.
        let mut earliest = None;
        let mut previous: Option<u64> = None;
        let mut days_apart = u64::MAX;
        for day in 0..CYCLE_DAYS {
            if !self.day_matches(day) {
                continue;
            }
            if let Some(before) = previous {
                days_apart = days_apart.min(day - before);
                if days_apart == 1 {
                    break;
                }
            }
            earliest.get_or_insert(day);
            previous = Some(day);
        }
        if let (Some(earliest), Some(latest)) = (earliest, previous) {
            days_apart = days_apart.min(earliest + CYCLE_DAYS - latest);
        }
        let across_days = days_apart
            .saturating_mul(MINUTES_PER_DAY)
            .saturating_sub(*last)
            .saturating_add(*first);
        within_day
            .map_or(across_days, |gap| gap.min(across_days))
            .saturating_mul(60)
    }

    fn mask(&self, field: CalendarField) -> u64 {
        match field {
            CalendarField::Minute => self.masks[0],
            CalendarField::Hour => self.masks[1],
            CalendarField::DayOfMonth => self.masks[2],
            CalendarField::Month => self.masks[3],
            CalendarField::DayOfWeek => self.masks[4],
        }
    }

    /// Whether the day `day` days after the epoch matches the three date
    /// fields.
    fn day_matches(&self, day: u64) -> bool {
        let (_, month, day_of_month) = civil(day);
        // 1 January 1970 was a Thursday.
        let weekday = (day + 4) % 7;
        self.mask(CalendarField::Month) & (1 << month) != 0
            && self.mask(CalendarField::DayOfMonth) & (1 << day_of_month) != 0
            && self.mask(CalendarField::DayOfWeek) & (1 << weekday) != 0
    }

    /// Whether the minute `slot` of a day matches the two time fields.
    fn slot_matches(&self, slot: u64) -> bool {
        self.mask(CalendarField::Hour) & (1 << (slot / 60)) != 0
            && self.mask(CalendarField::Minute) & (1 << (slot % 60)) != 0
    }

    /// The latest matching minute of a day at or before `limit`.
    fn last_slot(&self, limit: u64) -> Option<u64> {
        let (hours, minutes) = (
            self.mask(CalendarField::Hour),
            self.mask(CalendarField::Minute),
        );
        let (hour, minute) = (limit / 60, limit % 60);
        if hours & (1 << hour) != 0 {
            if let Some(found) = highest_at_or_below(minutes, minute) {
                return Some(hour * 60 + found);
            }
        }
        let earlier = highest_at_or_below(hours, hour.checked_sub(1)?)?;
        Some(earlier * 60 + highest_at_or_below(minutes, 59)?)
    }

    /// The earliest matching minute of a day at or after `from`.
    fn first_slot(&self, from: u64) -> Option<u64> {
        let (hours, minutes) = (
            self.mask(CalendarField::Hour),
            self.mask(CalendarField::Minute),
        );
        let (hour, minute) = (from / 60, from % 60);
        if hours & (1 << hour) != 0 {
            if let Some(found) = lowest_at_or_above(minutes, minute) {
                return Some(hour * 60 + found);
            }
        }
        let later = lowest_at_or_above(hours, hour + 1)?;
        Some(later * 60 + lowest_at_or_above(minutes, 0)?)
    }
}

/// The time of minute `slot` on the day `day` days after the epoch.
const fn at(day: u64, slot: u64) -> UnixTime {
    UnixTime::from_secs((day * MINUTES_PER_DAY + slot) * 60)
}

/// The highest set bit of `mask` at or below bit `value` (at most 63).
fn highest_at_or_below(mask: u64, value: u64) -> Option<u64> {
    let kept = mask & (u64::MAX >> (63 - value.min(63)));
    (kept != 0).then(|| 63 - u64::from(kept.leading_zeros()))
}

/// The lowest set bit of `mask` at or above bit `value`.
fn lowest_at_or_above(mask: u64, value: u64) -> Option<u64> {
    if value > 63 {
        return None;
    }
    let kept = mask & (u64::MAX << value);
    (kept != 0).then(|| u64::from(kept.trailing_zeros()))
}

/// The most days `month` (1 to 12) ever has.
const fn longest_month(month: u64) -> u64 {
    match month {
        2 => 29,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The year, the month (1 to 12) and the day of the month (1 to 31) of the
/// day `day` days after 1 January 1970, in the proleptic Gregorian
/// calendar.
///
/// This is the `civil_from_days` arithmetic of Howard Hinnant's
/// `chrono`-compatible date algorithms, for days at or after the epoch,
/// where every intermediate is non-negative.
fn civil(day: u64) -> (u64, u64, u64) {
    let shifted = day + 719_468;
    let era = shifted / CYCLE_DAYS;
    let day_of_era = shifted % CYCLE_DAYS;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day_of_month = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day_of_month)
}

/// Writes a time as its UTC minute, `YYYY-MM-DD HH:MM UTC`: how a client
/// shows an occurrence of a [`CalendarSchedule`]. Seconds are dropped. A
/// time after [`MAX_CALENDAR_TIME`] is written as its number of seconds.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{calendar_time_text, UnixTime};
///
/// assert_eq!(calendar_time_text(UnixTime::from_secs(0)), "1970-01-01 00:00 UTC");
/// // 8 December 2026, 06:30:59.
/// assert_eq!(
///     calendar_time_text(UnixTime::from_secs(1_796_711_459)),
///     "2026-12-08 06:30 UTC",
/// );
/// ```
pub fn calendar_time_text(time: UnixTime) -> String {
    if time > MAX_CALENDAR_TIME {
        return format!("{} s after the epoch", time.as_secs());
    }
    let minute = time.as_secs() / 60;
    let (year, month, day) = civil(minute / MINUTES_PER_DAY);
    let slot = minute % MINUTES_PER_DAY;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        slot / 60,
        slot % 60
    )
}

/// Parses one field into its bit mask.
fn parse_field(text: &str, field: CalendarField) -> Result<u64, CalendarError> {
    let refuse = |rule| CalendarError::at(rule, field);
    if text.contains('?') {
        return Err(refuse(CalendarRule::QuestionMark));
    }
    if text.contains('#') {
        return Err(refuse(CalendarRule::NthWeekday));
    }
    let mut letters = 0_usize;
    let mut longest_word = 0_usize;
    for byte in text.bytes() {
        letters = if byte.is_ascii_alphabetic() {
            letters + 1
        } else {
            0
        };
        longest_word = longest_word.max(letters);
    }
    if longest_word >= 3 {
        return Err(refuse(CalendarRule::Name));
    }
    if text.bytes().any(|b| b.eq_ignore_ascii_case(&b'l')) {
        return Err(refuse(CalendarRule::LastDay));
    }
    if text.bytes().any(|b| b.eq_ignore_ascii_case(&b'w')) {
        return Err(refuse(CalendarRule::NearestWeekday));
    }
    if longest_word > 0 {
        return Err(refuse(CalendarRule::Name));
    }
    let mut mask = 0_u64;
    for item in text.split(',') {
        mask |= parse_item(item, field)?;
    }
    Ok(mask)
}

/// Parses one list item: `*`, `*/n`, `a`, `a-b` or `a-b/n`.
fn parse_item(item: &str, field: CalendarField) -> Result<u64, CalendarError> {
    let refuse = |rule| CalendarError::at(rule, field);
    let (low, high) = field.bounds();
    let (base, step) = match item.split_once('/') {
        Some((base, step)) => (base, Some(step)),
        None => (item, None),
    };
    let (first, last) = if base == "*" {
        (low, high)
    } else if let Some((first, last)) = base.split_once('-') {
        let (first, last) = (parse_value(first, field)?, parse_value(last, field)?);
        if first > last {
            return Err(refuse(CalendarRule::ReversedRange));
        }
        (first, last)
    } else {
        let value = parse_value(base, field)?;
        if step.is_some() {
            return Err(refuse(CalendarRule::Syntax));
        }
        (value, value)
    };
    let step = match step {
        None => 1,
        Some(text) => {
            let step = parse_number(text).ok_or(refuse(CalendarRule::Syntax))?;
            if step == 0 {
                return Err(refuse(CalendarRule::ZeroStep));
            }
            if step > high - low + 1 {
                return Err(refuse(CalendarRule::OutOfRange));
            }
            step
        }
    };
    let mut mask = 0_u64;
    let mut value = first;
    while value <= last {
        mask |= 1 << value;
        value += step;
    }
    Ok(mask)
}

/// Parses one value of `field`, within its bounds.
fn parse_value(text: &str, field: CalendarField) -> Result<u64, CalendarError> {
    let value = parse_number(text).ok_or(CalendarError::at(CalendarRule::Syntax, field))?;
    let (low, high) = field.bounds();
    if field == CalendarField::DayOfWeek && value == 7 {
        return Err(CalendarError::at(CalendarRule::SundaySeven, field));
    }
    if value < low || value > high {
        return Err(CalendarError::at(CalendarRule::OutOfRange, field));
    }
    Ok(value)
}

/// Parses one to four ASCII digits; anything else is `None`.
fn parse_number(text: &str) -> Option<u64> {
    if text.is_empty() || text.len() > 4 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates_agree_with_known_dates() {
        for (day, want) in [
            (0, (1970, 1, 1)),
            (58, (1970, 2, 28)),
            (59, (1970, 3, 1)),
            (789, (1972, 2, 29)),
            (11_016, (2000, 2, 29)),
            (20_088, (2024, 12, 31)),
            (20_089, (2025, 1, 1)),
            (47_541, (2100, 3, 1)),
            (2_932_896, (9999, 12, 31)),
        ] {
            assert_eq!(civil(day), want, "day {day}");
        }
    }

    #[test]
    fn time_text_is_the_utc_minute() {
        assert_eq!(
            calendar_time_text(MAX_CALENDAR_TIME),
            "9999-12-31 23:59 UTC",
            "the last minute"
        );
        assert_eq!(
            calendar_time_text(UnixTime::from_secs(951_782_400)),
            "2000-02-29 00:00 UTC",
            "a leap day"
        );
        assert_eq!(
            calendar_time_text(UnixTime::from_secs(u64::MAX)),
            format!("{} s after the epoch", u64::MAX),
            "past year 9999"
        );
    }

    #[test]
    fn bit_searches_find_the_nearest_set_bit() {
        let mask = (1 << 5) | (1 << 40);
        assert_eq!(highest_at_or_below(mask, 39), Some(5), "below 40");
        assert_eq!(highest_at_or_below(mask, 40), Some(40), "at 40");
        assert_eq!(highest_at_or_below(mask, 4), None, "below 5");
        assert_eq!(lowest_at_or_above(mask, 6), Some(40), "above 5");
        assert_eq!(lowest_at_or_above(mask, 41), None, "above 40");
        assert_eq!(lowest_at_or_above(mask, 64), None, "past the mask");
    }

    /// The smallest distance between consecutive occurrences after `now`,
    /// found by walking every one up to `until`: the exhaustive answer the
    /// straddling-pair search must equal. Test code only.
    fn exhaustive_min_gap(schedule: &CalendarSchedule, now: u64, until: u64) -> u64 {
        let mut smallest = schedule.min_gap_secs();
        let mut at = schedule.next_after(UnixTime::from_secs(now));
        while let Some(current) = at.filter(|c| c.as_secs() < until) {
            at = schedule.next_after(current);
            if let Some(next) = at {
                smallest = smallest.min(next.as_secs() - current.as_secs());
            }
        }
        smallest
    }

    const ZONES: [&str; 13] = [
        "Europe/London",
        "Europe/Dublin",
        "America/New_York",
        "Australia/Lord_Howe",
        "Pacific/Apia",
        "Antarctica/Casey",
        "Africa/Casablanca",
        "Asia/Hebron",
        "Asia/Gaza",
        "Antarctica/Troll",
        "Pacific/Chatham",
        "America/St_Johns",
        "America/Santiago",
    ];
    const NOW_2026: u64 = 1_767_225_600;
    const NOW_2000: u64 = 946_684_800;
    const UNTIL_2100: u64 = 4_102_444_800;

    #[test]
    fn the_search_over_changes_equals_the_exhaustive_walk_for_sparse_schedules() {
        for text in [
            "30 1 * * *",
            "0,58 1,3 * * *",
            "15 0,1,2,3 * * *",
            "0 9 * * 0",
            "0 9 */3 * *",
            "0 9 * * 1,4",
            "0 0 1 * *",
            "0 0 29 2 *",
            "59 23 * * *",
            "0 0 * * *",
        ] {
            for zone in ZONES {
                let schedule = CalendarSchedule::parse(text, zone).expect("parses");
                for now in [NOW_2026, NOW_2000] {
                    let fast = schedule
                        .min_gap_between(UnixTime::from_secs(now), crate::zone::GAP_SCAN_UNTIL)
                        .secs;
                    let slow = exhaustive_min_gap(&schedule, now, UNTIL_2100);
                    assert_eq!(fast, slow, "{text:?} in {zone} from {now}");
                }
            }
        }
    }

    #[test]
    fn the_search_over_changes_equals_the_exhaustive_walk_around_each_change() {
        // A dense schedule cannot be walked for a century in a debug build,
        // so each change in 2026 to 2029 is walked three days either side.
        for text in [
            "* * * * *",
            "*/5 * * * *",
            "*/7 2 * * *",
            "0,30 * * * *",
            "0,58 1,3 * * *",
        ] {
            for zone in ZONES {
                let schedule = CalendarSchedule::parse(text, zone).expect("parses");
                let changes = schedule.zone.changes_between(1_767_225_600, 1_861_920_000);
                for change in changes.into_iter().take(4) {
                    let now = u64::try_from(change).expect("positive") - 3 * 86_400;
                    let until = now + 6 * 86_400;
                    let fast = schedule
                        .min_gap_between(
                            UnixTime::from_secs(now),
                            i64::try_from(until).expect("fits"),
                        )
                        .secs;
                    let slow = exhaustive_min_gap(&schedule, now, until);
                    assert_eq!(fast, slow, "{text:?} in {zone} at {change}");
                }
            }
        }
    }

    #[test]
    fn the_search_over_changes_is_bounded_in_cost() {
        // The worst case: a schedule that fires every minute, in the zone
        // with the most changes. The walk this replaced took 1.7 to 2.6 s
        // in a release build; the bound is generous so a loaded machine and
        // a debug build do not make it flaky, and it is still far below a
        // walk (which takes minutes in a debug build).
        let started = std::time::Instant::now();
        for zone in ["Asia/Hebron", "America/New_York", "Australia/Lord_Howe"] {
            let schedule = CalendarSchedule::parse("* * * * *", zone).expect("parses");
            assert_eq!(
                schedule.min_gap_secs_from(UnixTime::from_secs(NOW_2000)),
                60
            );
            let schedule = CalendarSchedule::parse("0,58 1,3 * * *", zone).expect("parses");
            let _ = schedule.min_gap_secs_from(UnixTime::from_secs(NOW_2000));
        }
        let took = started.elapsed();
        assert!(took.as_secs() < 20, "six searches took {took:?}");
    }
}
