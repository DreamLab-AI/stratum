//! Text forms of sizes, times and keys.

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

#[cfg(test)]
mod tests {
    use super::*;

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
