//! Text forms of sizes, times, keys and schedules.

use stratum_node_core::{MissedPolicy, ScheduleView};

/// Writes a byte count with a binary unit: `0 B`, `1.5 KiB`, `50 MiB`.
///
/// # Examples
///
/// ```
/// use stratum_web_core::bytes;
///
/// assert_eq!(bytes(0), "0 B");
/// assert_eq!(bytes(1536), "1.5 KiB");
/// assert_eq!(bytes(50 * 1024 * 1024), "50 MiB");
/// ```
pub fn bytes(count: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if count < 1024 {
        return format!("{count} B");
    }
    let mut unit = 0;
    let mut whole = count;
    // Tenths of the unit, kept as an integer so that no float is involved.
    let mut tenths = 0;
    while whole >= 1024 && unit < UNITS.len() {
        tenths = (whole % 1024) * 10 / 1024;
        whole /= 1024;
        unit += 1;
    }
    let name = UNITS[unit - 1];
    if tenths == 0 || whole >= 100 {
        format!("{whole} {name}")
    } else {
        format!("{whole}.{tenths} {name}")
    }
}

/// Writes Unix seconds as a UTC date and time: `2026-12-08 15:04 UTC`.
///
/// # Examples
///
/// ```
/// use stratum_web_core::utc;
///
/// assert_eq!(utc(0), "1970-01-01 00:00 UTC");
/// assert_eq!(utc(1_700_000_000), "2023-11-14 22:13 UTC");
/// ```
pub fn utc(secs: u64) -> String {
    let days = secs / 86_400;
    let rest = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3600,
        rest % 3600 / 60
    )
}

/// Converts days since 1970-01-01 to a proleptic Gregorian date.
///
/// The standard era-based conversion: years are counted from 1 March, so
/// that the leap day is the last day of a year, in 400-year eras of
/// 146 097 days.
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

/// Shortens a 64-digit key to its first and last eight digits.
///
/// # Examples
///
/// ```
/// use stratum_web_core::short_key;
///
/// let key = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
/// assert_eq!(short_key(key), "79be667e…16f81798");
/// assert_eq!(short_key("short"), "short");
/// ```
pub fn short_key(hex: &str) -> String {
    if hex.len() <= 20 || !hex.is_ascii() {
        return hex.to_owned();
    }
    format!("{}…{}", &hex[..8], &hex[hex.len() - 8..])
}

/// Writes an installation's schedule: `manual only`, `every 5 minutes`,
/// `every 2 hours`, `every 1 day`.
///
/// # Examples
///
/// ```
/// use stratum_web_core::schedule;
///
/// assert_eq!(schedule(0), "manual only");
/// assert_eq!(schedule(300), "every 5 minutes");
/// assert_eq!(schedule(3600), "every 1 hour");
/// assert_eq!(schedule(90), "every 90 seconds");
/// ```
pub fn schedule(secs: u64) -> String {
    let (count, unit) = match secs {
        0 => return "manual only".to_owned(),
        s if s % 86_400 == 0 => (s / 86_400, "day"),
        s if s % 3600 == 0 => (s / 3600, "hour"),
        s if s % 60 == 0 => (s / 60, "minute"),
        s => (s, "second"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("every {count} {unit}{plural}")
}

/// Writes the schedule of an installation as its view gives it: a calendar
/// schedule's own text where it has one (Step 4f), read in the zone the
/// node names, with what the member should know beside it; otherwise the
/// interval, as [`schedule`] writes it.
///
/// The five fields are shown as the member wrote them, never reworded: a
/// paraphrase of a cron line that was wrong would mislead more than the
/// line itself.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{MissedPolicy, ScheduleView};
/// use stratum_web_core::installation_schedule;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let weekdays = ScheduleView::new(&"30 6 * * 1-5".parse()?, MissedPolicy::RunLatest);
/// assert_eq!(installation_schedule(0, Some(&weekdays)), "30 6 * * 1-5 (UTC)");
/// let paused = ScheduleView { paused: true, missed: MissedPolicy::Skip, ..weekdays };
/// assert_eq!(
///     installation_schedule(0, Some(&paused)),
///     "30 6 * * 1-5 (UTC), never run late, paused",
/// );
/// assert_eq!(installation_schedule(3600, None), "every 1 hour");
/// assert_eq!(installation_schedule(0, None), "manual only");
/// # Ok(())
/// # }
/// ```
pub fn installation_schedule(schedule_secs: u64, calendar: Option<&ScheduleView>) -> String {
    let Some(calendar) = calendar else {
        return schedule(schedule_secs);
    };
    let mut text = format!("{} ({})", calendar.cron, calendar.tz);
    if calendar.missed == MissedPolicy::Skip {
        text.push_str(", never run late");
    }
    if calendar.paused {
        text.push_str(", paused");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SJ34: the front page shows a calendar schedule's text where it
    /// showed an interval.
    #[test]
    fn sj34_a_calendar_schedule_is_shown_as_its_own_text_where_an_interval_was() {
        let view = |cron: &str, missed, paused| ScheduleView {
            cron: cron.to_owned(),
            tz: "UTC".to_owned(),
            missed,
            paused,
            rev: 1,
            not_before: None,
        };
        for (calendar, text) in [
            (
                view("*/5 * * * *", MissedPolicy::RunLatest, false),
                "*/5 * * * * (UTC)",
            ),
            (
                view("30 6 * * 1-5", MissedPolicy::Skip, false),
                "30 6 * * 1-5 (UTC), never run late",
            ),
            (
                view("0 0 1 * *", MissedPolicy::RunLatest, true),
                "0 0 1 * * (UTC), paused",
            ),
            (
                view("0 0 1 * *", MissedPolicy::Skip, true),
                "0 0 1 * * (UTC), never run late, paused",
            ),
        ] {
            // The interval beside a calendar is always 0 and is not shown.
            assert_eq!(
                installation_schedule(0, Some(&calendar)),
                text,
                "{calendar:?}"
            );
        }
        // A zone a newer node accepts is shown as the node names it.
        let zoned = ScheduleView {
            tz: "Europe/London".to_owned(),
            ..view("30 6 * * *", MissedPolicy::RunLatest, false)
        };
        assert_eq!(
            installation_schedule(0, Some(&zoned)),
            "30 6 * * * (Europe/London)",
            "the zone the node names"
        );
        // Without a calendar the interval is shown exactly as before.
        for secs in [0, 300, 3600, 86_400, 90] {
            assert_eq!(
                installation_schedule(secs, None),
                schedule(secs),
                "{secs} s"
            );
        }
    }

    /// SJ34: a view as the controller serialises it, with and without a
    /// calendar schedule, gives the text the page shows.
    #[test]
    fn sj34_the_text_comes_from_the_installation_view_as_the_node_sends_it() {
        let view = |extra: serde_json::Value| -> stratum_node_core::InstallationView {
            let mut body = serde_json::json!({
                "installation": "01".repeat(16),
                "application": "07".repeat(16),
                "owner": format!("did:nostr:{}", "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"),
                "state": "active",
                "generation": 1,
                "schedule_secs": 0,
                "workspace": "none",
                "app_did": null,
                "created_at": 1_700_000_000,
                "activated_at": 1_700_000_100,
                "withdrawn_at": null,
                "key_reasons": [],
                "grant": "consented",
                "cleanup_pending": [],
                "enforcement": null,
                "jobs": {"pending": 0, "running": 0, "succeeded": 0, "failed": 0, "cancelled": 0, "conflict": 0, "skipped": 0},
            });
            if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
                for (name, value) in extra {
                    body.insert(name.clone(), value.clone());
                }
            }
            serde_json::from_value(body).expect("an installation view")
        };
        let calendar = view(serde_json::json!({
            "schedule": {"cron": "30 6 * * 1-5", "tz": "UTC", "missed": "run_latest", "paused": false, "rev": 3},
        }));
        assert_eq!(
            installation_schedule(calendar.schedule_secs, calendar.schedule.as_ref()),
            "30 6 * * 1-5 (UTC)",
            "a calendar installation"
        );
        let interval = view(serde_json::json!({"schedule_secs": 300}));
        assert_eq!(
            installation_schedule(interval.schedule_secs, interval.schedule.as_ref()),
            "every 5 minutes",
            "an interval installation, as an alpha.12 node sends it"
        );
    }

    #[test]
    fn sizes_round_down_to_one_decimal() {
        for (count, text) in [
            (1023, "1023 B"),
            (1024, "1 KiB"),
            (1024 * 1024 - 1, "1023 KiB"),
            (3 * 512 * 1024, "1.5 MiB"),
            (1024 * 1024, "1 MiB"),
            (150 * 1024 * 1024 + 1, "150 MiB"),
            (5 * 1024 * 1024 * 1024 / 2, "2.5 GiB"),
            (u64::MAX, "16777215 TiB"),
        ] {
            assert_eq!(bytes(count), text, "{count}");
        }
    }

    #[test]
    fn dates_cross_leap_days_and_centuries_correctly() {
        for (secs, text) in [
            (951_782_400, "2000-02-29 00:00 UTC"),
            (951_868_799, "2000-02-29 23:59 UTC"),
            (951_868_800, "2000-03-01 00:00 UTC"),
            (1_709_164_800, "2024-02-29 00:00 UTC"),
            (4_107_542_400, "2100-03-01 00:00 UTC"),
            (1_796_742_240, "2026-12-08 15:04 UTC"),
        ] {
            assert_eq!(utc(secs), text, "{secs}");
        }
    }
}
