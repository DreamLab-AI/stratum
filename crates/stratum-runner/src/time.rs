//! Reading the daemon's RFC 3339 timestamps (`State.StartedAt`) as Unix
//! seconds.

use stratum_node_core::UnixTime;

/// Days from 1970-01-01 to the civil date `year-month-day` (proleptic
/// Gregorian), after Howard Hinnant's `days_from_civil`.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn digits(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Parses `YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM)` to whole Unix seconds.
/// Returns `None` for malformed text and for any time before 1970, which
/// includes the daemon's "never started" value `0001-01-01T00:00:00Z`.
///
/// # Examples
///
/// ```
/// use stratum_runner::time::parse_rfc3339;
///
/// assert_eq!(parse_rfc3339("1970-01-02T00:00:01.5Z").map(|t| t.as_secs()), Some(86_401));
/// assert_eq!(parse_rfc3339("2026-12-05T10:00:00+01:00").map(|t| t.as_secs()), Some(1_796_461_200));
/// assert_eq!(parse_rfc3339("0001-01-01T00:00:00Z"), None);
/// ```
pub fn parse_rfc3339(text: &str) -> Option<UnixTime> {
    let (date, rest) = text.split_once(['T', 't'])?;
    let mut date_parts = date.split('-');
    let year = digits(date_parts.next()?)?;
    let month = digits(date_parts.next()?)?;
    let day = digits(date_parts.next()?)?;
    if date_parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (clock, offset_secs) = if let Some(clock) = rest.strip_suffix(['Z', 'z']) {
        (clock, 0)
    } else {
        let at = rest.rfind(['+', '-'])?;
        let (clock, offset) = rest.split_at(at);
        let sign = if offset.starts_with('-') { -1 } else { 1 };
        let (hours, minutes) = offset[1..].split_once(':')?;
        (
            clock,
            sign * (digits(hours)? * 3600 + digits(minutes)? * 60),
        )
    };
    let clock = clock.split_once('.').map_or(clock, |(whole, _)| whole);
    let mut clock_parts = clock.split(':');
    let hour = digits(clock_parts.next()?)?;
    let minute = digits(clock_parts.next()?)?;
    let second = digits(clock_parts.next()?)?;
    if clock_parts.next().is_some() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let secs = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second
        - offset_secs;
    u64::try_from(secs).ok().map(UnixTime::from_secs)
}
