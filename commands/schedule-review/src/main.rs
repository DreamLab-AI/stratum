//! Compare a private job export of the earlier Agentbox scheduler to Stratum's
//! activation and period rules.
//! No subprocess, credentials, prompts, network access or activation authority.
mod forecast;
mod table;

use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Timelike, Utc};
use clap::Parser;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs::File, io::Read, path::PathBuf};
use stratum_node_core::{CalendarSchedule, Schedule, UnixTime};
use stratum_safe_io::outln;

#[derive(Parser)]
struct Args {
    /// Check a frozen Supercronic table against a transfer-inventory SHA-256.
    #[arg(long, conflicts_with_all=["job","runtime_secs"])]
    supercronic_sha256: Option<String>,
    /// Frozen copy of jobs.json or of a supervised crontab.
    snapshot: PathBuf,
    /// Source IANA zone for daily and cron schedules.
    #[arg(long)]
    zone: String,
    /// Proposed activation time with an explicit offset.
    #[arg(long)]
    at: DateTime<Utc>,
    /// Assumed elapsed seconds from each punctual start to source completion.
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(i64).range(0..=86400))]
    runtime_secs: i64,
    /// Review only this ID while hashing and validating the complete snapshot.
    #[arg(long)]
    job: Option<String>,
}
#[derive(Deserialize)]
struct Export {
    jobs: Vec<Job>,
}
#[derive(Deserialize)]
struct Job {
    id: String,
    enabled: bool,
    state: String,
    schedule: Timing,
    repeat: Repeat,
    next_run_at: Option<String>,
    last_run_at: Option<String>,
    last_status: Option<String>,
}
#[derive(Deserialize)]
struct Repeat {
    times: Option<u64>,
    completed: u64,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Timing {
    Daily { hour: u32, minute: u32 },
    Cron { expr: String },
    Interval { minutes: u64 },
    Once { run_at: String },
}
fn time(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}
fn as_utc(t: UnixTime) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(t.as_secs().try_into().ok()?, 0)
}
fn calendar(text: &str, zone: &str, now: UnixTime) -> Option<(Value, DateTime<Utc>)> {
    let schedule = CalendarSchedule::parse(text, zone).ok()?;
    // The parser also reads one-off dates, which are not a recurring schedule.
    if schedule.single_occurrence().is_some() || schedule.min_gap_secs_from(now) < 300 {
        return None;
    }
    Some((
        json!({"calendar":schedule.as_str(),"tz":schedule.tz()}),
        as_utc(schedule.next_after(now)?)?,
    ))
}
fn target(source: &Timing, zone: &str, now: UnixTime) -> Option<(Value, DateTime<Utc>)> {
    match source {
        Timing::Daily { hour, minute } => calendar(&format!("{minute} {hour} * * *"), zone, now),
        Timing::Cron { expr } => calendar(expr, zone, now),
        Timing::Interval { minutes } => {
            let seconds = minutes.checked_mul(60)?;
            let schedule = Schedule::new(seconds, now).ok()?;
            Some((
                json!({"schedule_secs":seconds}),
                as_utc(schedule.period_bounds(0)?.1)?,
            ))
        }
        Timing::Once { run_at } => {
            let due = time(run_at)?;
            if due.second() != 0
                || due.nanosecond() != 0
                || due <= as_utc(now)?
                || due.timestamp() > 253_402_300_799
            {
                return None;
            }
            let text = due.format("once %Y-%m-%dT%H:%MZ").to_string();
            let once = CalendarSchedule::parse(&text, "UTC").ok()?;
            if as_utc(once.single_occurrence()?)? != due {
                return None;
            }
            Some((json!({"calendar":once.as_str(),"tz":once.tz()}), due))
        }
    }
}
/// Control characters, line and paragraph separators, and the invisible
/// format characters that can reorder or hide text on a terminal: the
/// bidirectional controls, zero-width and deprecated format characters,
/// interlinear annotation marks and tag characters. Variation selectors
/// pass, so ordinary emoji do.
fn unprintable(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
                | '\u{E0000}'..='\u{E007F}'
        )
}

fn review(
    bytes: &[u8],
    zone: &str,
    at: DateTime<Utc>,
    runtime_secs: i64,
    selected: Option<&str>,
) -> Result<Value> {
    // serde_json quotes the offending value in its messages. A snapshot holds
    // prompts and commands, so report only where the fault is.
    let source: Export = serde_json::from_slice(bytes).map_err(|e| {
        anyhow::anyhow!(
            "invalid snapshot ({:?}) at line {} column {}",
            e.classify(),
            e.line(),
            e.column()
        )
    })?;
    ensure!(source.jobs.len() <= 4096, "too many records");
    CalendarSchedule::parse("0 0 * * *", zone).context("invalid source zone")?;
    let now = UnixTime::from_secs(at.timestamp().try_into()?);
    let mut remaining = forecast::MAX_STEPS;
    let mut seen = HashSet::new();
    let mut rows = vec![];
    for job in source.jobs {
        ensure!(
            !job.id.is_empty()
                && job.id.len() <= 128
                && !job.id.chars().any(unprintable)
                && seen.insert(job.id.clone()),
            "invalid or duplicate id"
        );
        if selected.is_some_and(|id| id != job.id) {
            continue;
        }
        let mut flags = vec![];
        if !job.enabled || job.state != "scheduled" {
            flags.push("retain_inactive_or_unknown");
        }
        let next = job.next_run_at.as_deref().and_then(time);
        let last = job.last_run_at.as_deref().and_then(time);
        if next.is_none() {
            flags.push("missing_or_ambiguous_next");
        }
        if next.is_some_and(|n| n <= at) {
            flags.push("reconcile_due_occurrence");
        }
        if job.last_run_at.is_some() != last.is_some()
            || last.is_some_and(|l| l > at || Some(l) >= next)
            || (job.repeat.completed > 0 && last.is_none())
            || last.is_some() != job.last_status.is_some()
            || job.last_status.as_deref().is_some_and(|s| s != "ok")
        {
            flags.push("reconcile_history");
        }
        match job.repeat.times {
            Some(n) if n <= job.repeat.completed => flags.push("exhausted"),
            Some(1) if matches!(job.schedule, Timing::Once { .. }) => {}
            Some(_) => flags.push("finite_repeat_requires_review"),
            None if matches!(job.schedule, Timing::Once { .. }) => flags.push("check_once_limit"),
            None => {}
        }
        let proposed = target(&job.schedule, zone, now);
        let first = proposed.as_ref().map(|(_, t)| *t);
        if proposed.is_none() {
            flags.push("no_exact_supported_schedule");
        } else if first != next {
            flags.push("next_occurrence_changed");
        }
        let projection = first.filter(|_| flags.is_empty()).map(|due| {
            forecast::compare(
                &job.schedule,
                zone,
                due,
                chrono::Duration::seconds(runtime_secs),
                &mut remaining,
                &mut flags,
            )
        });
        let candidate = proposed
            .filter(|_| flags.is_empty())
            .map(|(value, _)| value);
        rows.push(json!({"id":job.id,"completed":job.repeat.completed,"last_utc":last,"source_next_utc":next,
            "proposed_next_utc":first,"forecast":projection,"timing_for_review":candidate,"holds":flags}));
    }
    ensure!(selected.is_none() || rows.len() == 1, "job not found");
    Ok(
        json!({"selected_job":selected,"snapshot_records":seen.len(),"snapshot_sha256":format!("{:x}",Sha256::digest(bytes)),"activation_utc":at,"source_zone":zone,
        "forecast_days":forecast::DAYS,"runtime_secs":runtime_secs,"records":rows.len(),"held":rows.iter().filter(|r|r["timing_for_review"].is_null()).count(),"jobs":rows}),
    )
}
fn main() -> Result<()> {
    let args = Args::parse();
    let file = File::from(rustix::fs::open(
        &args.snapshot,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK,
        rustix::fs::Mode::empty(),
    )?);
    ensure!(file.metadata()?.is_file(), "regular snapshot required");
    let mut bytes = vec![];
    file.take(16 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 16 * 1024 * 1024, "snapshot too large");
    if let Some(digest) = args.supercronic_sha256 {
        let report = table::review(&bytes, &digest, &args.zone, args.at)?;
        outln!("{}", serde_json::to_string_pretty(&report)?)?;
        return Ok(());
    }
    outln!(
        "{}",
        serde_json::to_string_pretty(&review(
            &bytes,
            &args.zone,
            args.at,
            args.runtime_secs,
            args.job.as_deref()
        )?)?
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const RAW: &str = include_str!("../../../skills/scheduling/scheduled-jobs/examples/jobs.json");
    fn demo() -> Value {
        serde_json::from_str(RAW).unwrap()
    }
    #[test]
    fn an_id_with_invisible_format_characters_is_refused() {
        for id in [
            "a\u{202E}b",
            "a\u{200B}",
            "\u{2066}a",
            "a\u{061C}b",
            "a\u{2028}b",
            "a\u{E0041}b",
            "\u{FEFF}a",
            "a\nb",
        ] {
            let mut v = demo();
            v["jobs"][0]["id"] = id.into();
            assert!(check(&v).is_err(), "{id:?}");
        }
        for id in [
            "\u{62C}\u{62F}\u{648}\u{644}",
            "\u{65E5}\u{7A0B}",
            "a\u{2764}\u{FE0F}",
        ] {
            let mut v = demo();
            v["jobs"][0]["id"] = id.into();
            assert!(check(&v).is_ok(), "{id:?}");
        }
    }
    #[test]
    fn a_malformed_snapshot_is_refused_without_quoting_it() {
        for body in [
            r#"{"jobs":[{"id":"a","schedule":"run /opt/private --token=SECRET daily"}]}"#,
            r#"{"jobs":[{"id":"a","schedule":{"kind":"SECRET prompt"}}]}"#,
            r#"{"jobs":"SECRET"}"#,
        ] {
            let at = time("2030-01-01T00:02:00Z").unwrap();
            let error = format!(
                "{:#}",
                review(body.as_bytes(), "UTC", at, 0, None).unwrap_err()
            );
            assert!(error.starts_with("invalid snapshot"), "{error}");
            assert!(
                !error.contains("SECRET") && !error.contains("private"),
                "{error}"
            );
        }
    }
    fn check(v: &Value) -> Result<Value> {
        review(
            &serde_json::to_vec(v)?,
            "UTC",
            time("2030-01-01T00:02:00Z").unwrap(),
            0,
            None,
        )
    }
    #[test]
    fn explicit_dates_and_anchor() {
        let v = check(&demo()).unwrap();
        assert_eq!(v["held"], 1);
        let rows = &v["jobs"];
        assert_eq!(rows[0]["timing_for_review"]["calendar"], "0 1 * * *");
        assert_eq!(
            rows[1]["timing_for_review"]["calendar"],
            "once 2030-01-01T02:00Z"
        );
        assert_eq!(rows[2]["holds"][0], "next_occurrence_changed");
        assert_eq!(rows[2]["proposed_next_utc"], "2030-01-01T00:30:00Z");
        assert_eq!(rows[3]["timing_for_review"]["calendar"], "0 9 * * 1-5");
    }
    #[test]
    fn one_off_date_is_not_a_recurring_expression() {
        let now = UnixTime::from_secs(1_893_456_120);
        let expr = "once 2030-01-01T02:00Z".to_string();
        assert!(CalendarSchedule::parse(&expr, "UTC").is_ok());
        assert!(target(&Timing::Cron { expr }, "UTC", now).is_none());
        let run_at = "2030-01-01T03:00:00+01:00".to_string();
        let (timing, due) = target(&Timing::Once { run_at }, "UTC", now).unwrap();
        assert_eq!(timing["calendar"], "once 2030-01-01T02:00Z");
        assert_eq!(Some(due), time("2030-01-01T02:00:00Z"));
    }
    #[test]
    fn fail_closed_on_history_or_state() {
        let mut v = demo();
        v["jobs"][0]["enabled"] = json!(false);
        v["jobs"][1]["repeat"]["completed"] = json!(1);
        v["jobs"][2]["repeat"]["times"] = json!(5);
        v["jobs"][3]["last_status"] = json!("error");
        assert_eq!(check(&v).unwrap()["held"], 4);
        v["jobs"][2]["id"] = json!("roster");
        assert!(check(&v).is_err());
    }
    #[test]
    fn no_rounding_or_leakage() {
        let mut v = demo();
        v["jobs"][0]["prompt"] = json!("confidential");
        v["jobs"][0]["next_run_at"] = json!("2030-01-01T01:00:00");
        v["jobs"][1]["schedule"]["run_at"] = json!("2030-01-01T02:00:01Z");
        v["jobs"][3]["schedule"]["expr"] = json!("* * * * *");
        let out = check(&v).unwrap();
        assert_eq!(out["held"], 4);
        assert!(!out.to_string().contains("confidential"));
    }

    fn london(timing: Value, first: &str, runtime: i64) -> Value {
        let mut export = demo();
        export["jobs"].as_array_mut().unwrap().truncate(1);
        export["jobs"][0]["schedule"] = timing;
        export["jobs"][0]["next_run_at"] = json!(first);
        let activation = time(first).unwrap() - chrono::Duration::seconds(10);
        review(
            &serde_json::to_vec(&export).unwrap(),
            "Europe/London",
            activation,
            runtime,
            None,
        )
        .unwrap()["jobs"][0]
            .clone()
    }

    #[test]
    fn daily_follows_elapsed_day_across_both_clock_changes() {
        // Reference outputs from the old scheduler's next-run rule, as it stood
        // when Stratum replaced it.
        for (first, legacy, node) in [
            (
                "2026-03-28T09:00:00Z",
                "2026-03-29T09:00:00Z",
                "2026-03-29T08:00:00Z",
            ),
            (
                "2026-10-24T08:00:00Z",
                "2026-10-25T08:00:00Z",
                "2026-10-25T09:00:00Z",
            ),
        ] {
            let row = london(json!({"kind":"daily","hour":9,"minute":0}), first, 0);
            assert_eq!(row["holds"], json!(["future_occurrence_changed"]));
            assert!(row["timing_for_review"].is_null());
            assert_eq!(row["forecast"]["matched"], 1);
            assert_eq!(row["forecast"]["source_next_utc"], legacy);
            assert_eq!(row["forecast"]["proposed_next_utc"], node);
        }
    }
    #[test]
    fn ambiguous_source_completion_cannot_be_promoted() {
        let row = london(
            json!({"kind":"daily","hour":1,"minute":30}),
            "2026-10-25T00:30:00Z",
            0,
        );
        assert_eq!(row["holds"], json!(["forecast_unavailable"]));
        assert!(row["forecast"]["source_next_utc"].is_null());
        assert!(row["timing_for_review"].is_null());
    }
    #[test]
    fn cron_matches_across_clock_changes_but_long_runs_can_skip_ticks() {
        let cron = json!({"kind":"cron","expr":"0 9 * * *"});
        let row = london(cron.clone(), "2026-03-28T09:00:00Z", 90);
        assert_eq!(row["forecast"]["status"], "aligned");
        assert_eq!(row["forecast"]["matched"], 401);
        let row = london(cron, "2026-03-28T09:00:00Z", 86400);
        assert_eq!(row["holds"], json!(["future_occurrence_changed"]));
    }
    #[test]
    fn successful_interval_completion_changes_next_deadline() {
        let interval = json!({"kind":"interval","minutes":30});
        let row = london(interval.clone(), "2026-03-28T09:00:00Z", 90);
        assert_eq!(row["forecast"]["source_next_utc"], "2026-03-28T09:31:30Z");
        assert_eq!(row["forecast"]["proposed_next_utc"], "2026-03-28T09:30:00Z");
        assert_eq!(row["holds"], json!(["future_occurrence_changed"]));
        let zero = london(interval, "2026-03-28T09:00:00Z", 0);
        assert_eq!(zero["forecast"]["matched"], 19201);
    }
    #[test]
    fn bounded_review_does_not_claim_unchecked_dates() {
        let mut budget = 2;
        let mut holds = vec![];
        let result = forecast::compare(
            &Timing::Interval { minutes: 5 },
            "UTC",
            time("2030-01-01T00:00:00Z").unwrap(),
            chrono::Duration::zero(),
            &mut budget,
            &mut holds,
        );
        assert_eq!(budget, 0);
        assert_eq!(result["status"], "incomplete");
        assert_eq!(result["matched"], 3);
        assert_eq!(holds, ["forecast_budget_exhausted"]);
    }

    #[test]
    fn single_job_retains_snapshot_identity_and_rejects_ambiguous_ids() {
        let at = time("2030-01-01T00:02:00Z").unwrap();
        let all = review(RAW.as_bytes(), "UTC", at, 0, None).unwrap();
        let one = review(RAW.as_bytes(), "UTC", at, 0, Some("roster")).unwrap();
        assert_eq!(one["snapshot_sha256"], all["snapshot_sha256"]);
        assert_eq!(one["snapshot_records"], 4);
        assert_eq!(one["records"], 1);
        assert_eq!(one["jobs"][0], all["jobs"][0]);
        assert!(review(RAW.as_bytes(), "UTC", at, 0, Some("absent")).is_err());
        let mut duplicate = demo();
        duplicate["jobs"][2]["id"] = json!("report");
        assert!(review(
            &serde_json::to_vec(&duplicate).unwrap(),
            "UTC",
            at,
            0,
            Some("roster")
        )
        .is_err());
    }
}
