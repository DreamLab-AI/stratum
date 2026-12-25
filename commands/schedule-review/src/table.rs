//! Preview calendar candidates for a fingerprinted table without interpreting commands.
use super::{calendar, CalendarSchedule, DateTime, Sha256, UnixTime, Utc};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use sha2::Digest;

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

// Supercronic also accepts seconds and extended fields. Decline ambiguity
// rather than silently shifting the command boundary by one token.
fn candidate(line: &str) -> Option<String> {
    let mut tokens = line.split_ascii_whitespace();
    let fields: Vec<_> = tokens.by_ref().take(5).collect();
    let command = tokens.next()?;
    if fields.len() != 5
        || fields.iter().any(|s| {
            s.len() > 64
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b"*/,-".contains(&b))
        })
        || !command.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '.')
        || ["sun", "mon", "tue", "wed", "thu", "fri", "sat"]
            .iter()
            .any(|day| command.to_ascii_lowercase().starts_with(day))
    {
        return None;
    }
    Some(fields.join(" "))
}

pub(super) fn review(bytes: &[u8], expected: &str, zone: &str, at: DateTime<Utc>) -> Result<Value> {
    ensure!(bytes.len() <= 8 * 1024 * 1024, "table exceeds 8 MiB");
    let digest = hash(bytes);
    ensure!(
        digest == expected,
        "schedule differs from reviewed snapshot"
    );
    let now = UnixTime::from_secs(at.timestamp().try_into()?);
    CalendarSchedule::parse("0 0 * * *", zone).context("invalid source zone")?;
    let mut entries = vec![];
    let mut override_zone = false;
    let mut continuation = false;
    let mut calendars = 0;
    for (index, raw) in bytes.split(|b| *b == b'\n').enumerate() {
        let part = raw.trim_ascii_start();
        let continued = continuation;
        continuation = raw.trim_ascii_end().ends_with(b"\\");
        if part.is_empty() || part.starts_with(b"#") {
            continue;
        }
        ensure!(entries.len() < 50000, "too many schedule lines");
        let mut row = json!({"line":index+1,"sha256":hash(raw),"timing_for_review":null});
        let line = std::str::from_utf8(part).context("invalid table encoding")?;
        let kind = if continued || continuation {
            "continuation"
        } else if line.starts_with('@') {
            "special"
        } else if let Some((name, _)) = line.split_once('=').filter(|(s, _)| {
            let name = s.trim();
            !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        }) {
            if matches!(name.trim(), "TZ" | "CRON_TZ") {
                override_zone = true;
            }
            "assignment"
        } else if override_zone {
            "zone_override"
        } else if let Some(expr) = candidate(line) {
            calendars += 1;
            ensure!(calendars <= 256, "too many calendar candidates");
            if let Some((timing, next)) = calendar(&expr, zone, now) {
                row["timing_for_review"] = timing;
                row["proposed_next_utc"] = json!(next);
                "compare_with_source"
            } else {
                "unsupported_or_too_frequent"
            }
        } else {
            "unrecognised"
        };
        row["review"] = json!(kind);
        entries.push(row);
    }
    let previews = entries
        .iter()
        .filter(|r| !r["timing_for_review"].is_null())
        .count();
    Ok(
        json!({"snapshot_sha256":digest,"source_zone":zone,"activation_utc":at,
        "lines":entries.len(),"calendar_previews":previews,"entries":entries}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    const SAMPLE:&[u8]=b"# private\nKEY=secret\n  15 2 * * * /private/job secret\r\n@reboot sensitive\n* * * * * job\n0 15 2 * * * tool\n0 15 2 * * MON job\nTZ=Europe/London\n15 2 * * * withheld\n";
    #[test]
    fn bound_private_and_conservative() {
        let at = "2030-01-01T00:02:00Z".parse().unwrap();
        assert!(review(SAMPLE, &hash(b"changed"), "UTC", at).is_err());
        let report = review(SAMPLE, &hash(SAMPLE), "UTC", at).unwrap();
        let rows = &report["entries"];
        assert_eq!(report["lines"], 8);
        assert_eq!(report["calendar_previews"], 1);
        assert_eq!(rows[1]["line"], 3);
        assert_eq!(
            rows[1]["sha256"],
            hash(b"  15 2 * * * /private/job secret\r")
        );
        assert_eq!(rows[1]["proposed_next_utc"], "2030-01-01T02:15:00Z");
        assert_eq!(rows[2]["review"], "special");
        assert_eq!(rows[3]["review"], "unsupported_or_too_frequent");
        assert_eq!(rows[7]["review"], "zone_override");
        for marker in [
            "private",
            "secret",
            "job",
            "sensitive",
            "KEY",
            "Europe",
            "withheld",
        ] {
            assert!(!report.to_string().contains(marker))
        }
    }
}
