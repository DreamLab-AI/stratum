//! Replay the earlier Agentbox scheduler's completion rule against the node calendar.
//! Assume punctual starts and a fixed elapsed runtime, without executing jobs.
use super::{as_utc, Timing};
use chrono::{DateTime, Datelike, Duration, TimeZone, Utc};
use chrono_tz::Tz;
use croner::parser::{CronParser, Seconds, Year};
use serde_json::{json, Value};
use stratum_node_core::{CalendarSchedule, Schedule, UnixTime};

pub const DAYS: i64 = 400;
pub const MAX_STEPS: usize = 250_000;

enum Pair {
    Daily(u32, u32, CalendarSchedule),
    Cron(Box<croner::Cron>, CalendarSchedule),
    Interval(Schedule),
}

impl Pair {
    fn new(source: &Timing, zone: &str, first: UnixTime) -> Option<Self> {
        match source {
            Timing::Daily { hour, minute } => Some(Self::Daily(
                *hour,
                *minute,
                CalendarSchedule::parse(&format!("{minute} {hour} * * *"), zone).ok()?,
            )),
            Timing::Cron { expr } => {
                let cron = CronParser::builder()
                    .seconds(Seconds::Disallowed)
                    .year(Year::Disallowed)
                    .sloppy_ranges(true)
                    .build()
                    .parse(expr)
                    .ok()?;
                Some(Self::Cron(
                    Box::new(cron),
                    CalendarSchedule::parse(expr, zone).ok()?,
                ))
            }
            Timing::Interval { minutes } => Some(Self::Interval(
                Schedule::new(minutes.checked_mul(60)?, first).ok()?,
            )),
            Timing::Once { .. } => None,
        }
    }

    fn source_next(&self, completed: DateTime<Tz>) -> Option<DateTime<Utc>> {
        let next = match self {
            // The old scheduler resolves today's wall time uniquely then adds 24 elapsed
            // hours if it has passed. This differs from tomorrow's wall time.
            Self::Daily(hour, minute, _) => {
                let today = completed
                    .timezone()
                    .with_ymd_and_hms(
                        completed.year(),
                        completed.month(),
                        completed.day(),
                        *hour,
                        *minute,
                        0,
                    )
                    .single()?;
                if today <= completed {
                    today.checked_add_signed(Duration::days(1))?
                } else {
                    today
                }
            }
            Self::Cron(cron, _) => cron.find_next_occurrence(&completed, false).ok()?,
            Self::Interval(schedule) => completed.checked_add_signed(Duration::seconds(
                schedule.interval_secs()?.try_into().ok()?,
            ))?,
        };
        Some(next.with_timezone(&Utc))
    }

    fn node_next(&self, due: DateTime<Utc>, index: u64) -> Option<DateTime<Utc>> {
        match self {
            Self::Daily(_, _, calendar) | Self::Cron(_, calendar) => {
                as_utc(calendar.next_after(UnixTime::from_secs(due.timestamp().try_into().ok()?))?)
            }
            Self::Interval(schedule) => as_utc(schedule.period_bounds(index)?.1),
        }
    }
}

pub fn compare(
    timing: &Timing,
    zone: &str,
    first: DateTime<Utc>,
    runtime: Duration,
    remaining: &mut usize,
    holds: &mut Vec<&'static str>,
) -> Value {
    if matches!(timing, Timing::Once { .. }) {
        return json!({"matched":1,"status":"single"});
    }
    let pair = u64::try_from(first.timestamp())
        .ok()
        .and_then(|t| Pair::new(timing, zone, UnixTime::from_secs(t)));
    let (Some(pair), Ok(tz), Some(end)) = (
        pair,
        zone.parse::<Tz>(),
        first.checked_add_signed(Duration::days(DAYS)),
    ) else {
        holds.push("forecast_unavailable");
        return json!({"matched":1,"status":"unavailable"});
    };
    let mut due = first;
    let mut matched = 1;
    loop {
        if *remaining == 0 {
            holds.push("forecast_budget_exhausted");
            return json!({"matched":matched,"status":"incomplete","last_match_utc":due});
        }
        *remaining -= 1;
        let source = due
            .checked_add_signed(runtime)
            .and_then(|t| pair.source_next(t.with_timezone(&tz)));
        let node = pair.node_next(due, matched - 1);
        if let (Some(a), Some(b)) = (source, node) {
            if a > end && b > end {
                return json!({"matched":matched,"status":"aligned","through_utc":end});
            }
            if a == b && a > due {
                due = a;
                matched += 1;
                continue;
            }
        }
        let status = if source.is_none() || node.is_none() {
            holds.push("forecast_unavailable");
            "unavailable"
        } else {
            holds.push("future_occurrence_changed");
            "diverged"
        };
        return json!({"matched":matched,"status":status,"last_match_utc":due,
            "source_next_utc":source,"proposed_next_utc":node});
    }
}
