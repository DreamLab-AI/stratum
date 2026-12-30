//! Episode files are authoritative. Indexes can be rebuilt after interruption.
mod index;
mod input;
mod sources;

use crate::network;
use anyhow::{ensure, Context, Result};
use clap::Parser;
use jiff::{civil::Date, tz::Offset, Span, Timestamp};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use stratum_safe_io::{errln, outln};

#[derive(Parser)]
#[command(about = "Archive captioned episodes or rebuild a member's source index")]
struct Args {
    /// YouTube channel, @handle or playlist. Uses the workspace proxy.
    #[arg(conflicts_with_all=["import","reindex"])]
    channel: Option<String>,
    /// Offline folder containing ID.info.json and ID.LANGUAGE.srt pairs.
    #[arg(long, conflicts_with = "reindex")]
    import: Option<PathBuf>,
    /// Rebuild derived files without listing or downloading episodes.
    #[arg(long)]
    reindex: bool,
    #[arg(long, default_value = "transcripts")]
    output_dir: PathBuf,
    #[arg(long, default_value = "en")]
    language: String,
    #[arg(long, default_value_t = 6)]
    months: u32,
    #[arg(long,value_parser=date)]
    date_start: Option<Date>,
    #[arg(long,value_parser=date)]
    date_end: Option<Date>,
    /// Limit new attempts per run. Already archived IDs do not consume this budget.
    #[arg(long)]
    max_episodes: Option<usize>,
    /// Stop after N consecutive old videos on newest-first channels. Zero scans all.
    #[arg(long, default_value_t = 0)]
    old_streak: usize,
    /// Extract unverified source candidates from transcript text locally.
    #[arg(long)]
    enrich: bool,
    /// Reviewed JSON list of episode, digest and source URL records.
    #[arg(long, requires = "reindex")]
    assets: Option<PathBuf>,
}
fn valid(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}
fn watch(id: &str) -> String {
    format!("https://www.youtube.com/watch?v={id}")
}
fn date(raw: &str) -> Result<Date> {
    ensure!(
        raw.len() == 8 && raw.bytes().all(|c| c.is_ascii_digit()),
        "expected YYYYMMDD"
    );
    let day = Date::new(raw[..4].parse()?, raw[4..6].parse()?, raw[6..].parse()?);
    day.ok().context("input is out of range")
}
fn directory(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    ensure!(path.symlink_metadata()?.is_dir(), "expected real directory");
    Ok(())
}
fn read(path: &Path) -> Result<String> {
    let meta = path
        .symlink_metadata()
        .with_context(|| format!("missing {}", path.display()))?;
    ensure!(
        meta.is_file() && meta.len() <= 16 * 1024 * 1024,
        "expected regular file up to 16 MiB"
    );
    Ok(stratum_safe_io::read_to_string(path)?)
}
fn save(path: &Path, data: &[u8], replace: bool) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("missing parent")?)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    if replace {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    Ok(())
}
fn literal(text: &str) -> String {
    text.lines()
        .map(|line| format!("    {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}
fn links(notes: &str) -> Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    for token in regex::Regex::new(r#"https?://[^\s<>"']+"#)?.find_iter(notes) {
        let raw = token.as_str().trim_end_matches(['.', ',', ';']);
        if let Ok(u) = reqwest::Url::parse(raw) {
            if matches!(u.domain(), Some("www.youtube.com" | "youtube.com"))
                && u.path() == "/redirect"
            {
                if let Some((_, url)) = u.query_pairs().find(|(k, _)| k == "q") {
                    if let Some(u) = network::public_url(&url) {
                        found.insert(u.to_string());
                    }
                    continue;
                }
            }
            found.insert(u.to_string());
        }
    }
    Ok(found)
}

enum Outcome {
    Old,
    Newer,
    Archived,
}
fn archive(a: &Args, id: &str, start: Date, end: Date) -> Result<Outcome> {
    let temp = tempfile::tempdir()?;
    let m = input::metadata(a, id, temp.path())?;
    let published = date(m["upload_date"].as_str().context("missing date")?)?;
    if published < start {
        return Ok(Outcome::Old);
    }
    if published > end {
        return Ok(Outcome::Newer);
    }
    let title = m["title"]
        .as_str()
        .context("missing title")?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let title = html_escape::encode_text(&title).replace('[', "&#91;");
    let notes = m["description"].as_str().unwrap_or_default();
    let duration = m["duration_string"]
        .as_str()
        .map(|s| s.split_whitespace().collect::<String>())
        .filter(|s| s.chars().all(|c| c.is_ascii_digit() || c == ':'))
        .unwrap_or_else(|| "unknown".into());
    let transcript = input::captions(a, id, temp.path())?;
    let urls = links(notes)?.into_iter().collect::<Vec<_>>().join("\n");
    let md=format!("ingest-status:: downloaded\n# {title}\n\n- **Date**: {published}\n- **Duration**: {duration}\n- **YouTube**: {}\n- **Language**: {}\n- [Source index](source-index.md)\n\n## Show Notes\n\n{}\n\n## Links\n\n{}\n\n## Transcript\n\n{}\n",watch(id),a.language,literal(notes),literal(&urls),literal(&transcript));
    ensure!(md.len() <= 16 * 1024 * 1024, "episode too large");
    save(&a.output_dir.join(format!("{id}.md")), md.as_bytes(), false)?;
    Ok(Outcome::Archived)
}

/// The day that many months earlier, or the last of a shorter month.
fn months_before(end: Date, months: u32) -> Result<Date> {
    let start = Span::new()
        .try_months(months)
        .and_then(|months| end.checked_sub(months));
    start.ok().context("invalid month range")
}

pub async fn run() -> Result<()> {
    let a = Args::parse();
    ensure!(
        a.channel.is_some() || a.import.is_some() || a.reindex,
        "provide a channel, --import or --reindex"
    );
    ensure!(
        regex::Regex::new("^[a-zA-Z0-9-]{1,24}$")?.is_match(&a.language),
        "invalid language"
    );
    ensure!(
        a.old_streak == 0 || a.channel.is_some(),
        "old-streak requires newest-first channel"
    );
    let end = a
        .date_end
        .unwrap_or_else(|| Offset::UTC.to_datetime(Timestamp::now()).date());
    let start = match a.date_start {
        Some(day) => day,
        None => months_before(end, a.months)?,
    };
    ensure!(
        start <= end && a.max_episodes != Some(0),
        "invalid archive range or limit"
    );
    directory(&a.output_dir)?;
    let lock = stratum_safe_io::open_dir(&a.output_dir)?;
    lock.try_lock().context("archive is busy")?;
    let marker = a.output_dir.join(".stratum-transcripts");
    if marker.try_exists()? {
        ensure!(read(&marker)? == "1\n", "unsupported archive");
    } else {
        ensure!(
            !a.reindex && fs::read_dir(&a.output_dir)?.next().is_none(),
            "choose an empty directory or an existing Stratum archive"
        );
        save(&marker, b"1\n", false)?;
    }
    let mut failed = 0;
    let mut written = 0;
    if !a.reindex {
        let mut old = 0;
        for id in input::ids(&a)? {
            if a.max_episodes.is_some_and(|max| written + failed >= max) {
                break;
            }
            if a.output_dir.join(format!("{id}.md")).try_exists()? {
                old = 0;
                continue;
            }
            match archive(&a, &id, start, end) {
                Ok(Outcome::Old) => {
                    old += 1;
                    if a.old_streak != 0 && old >= a.old_streak {
                        break;
                    }
                    continue;
                }
                Ok(Outcome::Newer) => (),
                Ok(Outcome::Archived) => written += 1,
                Err(e) => {
                    failed += 1;
                    errln!("{id}: {e:#}");
                }
            }
            old = 0;
        }
    }
    let count = index::rebuild(&a).await?;
    outln!(
        "{}",
        json!({"written":written,"failed":failed,"archived":count})
    )?;
    ensure!(failed == 0, "retry failed episodes with the same command");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The expected values in the two tables are what `chrono` 0.4.45 gave.
    #[test]
    fn days_and_months_as_before() {
        for (text, expected) in [
            ("20240229", "2024-02-29"),
            ("00000101", "0000-01-01"),
            ("99991231", "9999-12-31"),
            ("20230229", "input is out of range"),
            ("20241301", "input is out of range"),
            ("20240100", "input is out of range"),
            ("2024-1-1", "expected YYYYMMDD"),
            ("240101", "expected YYYYMMDD"),
        ] {
            let read = date(text).map_or_else(|e| format!("{e:#}"), |day| day.to_string());
            assert_eq!(read, expected, "{text}");
        }
        for (end, months, expected) in [
            ("20240331", 1, "2024-02-29"),
            ("20230331", 1, "2023-02-28"),
            ("20240831", 6, "2024-02-29"),
            ("20240229", 12, "2023-02-28"),
            ("20240115", 0, "2024-01-15"),
        ] {
            let start = months_before(date(end).unwrap(), months).unwrap();
            assert_eq!(start.to_string(), expected, "{end} {months}");
        }
        // Before the first year that jiff counts. chrono took the first two.
        for months in [200_000, 3_000_000, u32::MAX] {
            let error = months_before(date("20240115").unwrap(), months).unwrap_err();
            assert_eq!(error.to_string(), "invalid month range", "{months}");
        }
    }
}
