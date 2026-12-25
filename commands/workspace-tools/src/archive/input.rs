use super::*;
use regex::Regex;
use std::{io::Read, process::Command};

/// No configuration files, remote components, account cookies or direct egress.
fn dl(args: &[&str], url: &str, dir: &Path) -> Result<String> {
    let output = tempfile::tempfile()?;
    let result = Command::new("timeout")
        .args([
            "-k",
            "5s",
            "120s",
            "yt-dlp",
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-cache-dir",
            "--proxy",
            "http://127.0.0.1:8118",
            "--socket-timeout",
            "20",
            "--retries",
            "1",
            "--no-progress",
            "--no-colors",
        ])
        .args(args)
        .args(["--", url])
        .current_dir(dir)
        .stdout(output.try_clone()?)
        .status()
        .context("start timeout and yt-dlp")?;
    ensure!(result.success(), "yt-dlp failed ({result})");
    use std::io::Seek;
    let mut output = output;
    ensure!(
        output.metadata()?.len() <= 16 * 1024 * 1024,
        "yt-dlp output too large"
    );
    output.rewind()?;
    let mut text = String::new();
    output.read_to_string(&mut text)?;
    Ok(text)
}

pub fn channel(raw: &str) -> Result<String> {
    let pattern = Regex::new(
        r"^(?:@[a-zA-Z0-9._-]{1,100}|(?:channel|c|user)/[a-zA-Z0-9._-]{1,100})(?:/videos)?$",
    )?;
    let url = if raw.starts_with('@') {
        format!("https://www.youtube.com/{raw}")
    } else {
        raw.to_owned()
    };
    let u = network::public_url(&url).context("invalid channel URL")?;
    ensure!(
        matches!(u.domain(), Some("www.youtube.com" | "youtube.com")),
        "expected YouTube"
    );
    let path = u.path().trim_matches('/');
    if path == "playlist" {
        let list = u
            .query_pairs()
            .find(|(k, _)| k == "list")
            .context("missing list")?
            .1;
        ensure!(
            Regex::new("^[a-zA-Z0-9_-]{1,128}$")?.is_match(&list),
            "invalid list"
        );
        return Ok(format!("https://www.youtube.com/playlist?list={list}"));
    }
    ensure!(
        pattern.is_match(path),
        "expected channel, handle or playlist"
    );
    Ok(format!(
        "https://www.youtube.com/{}/videos",
        path.trim_end_matches("/videos")
    ))
}

pub fn ids(a: &Args) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    if let Some(input) = &a.import {
        for file in fs::read_dir(input)? {
            let name = file?.file_name();
            if let Some(id) = name.to_string_lossy().strip_suffix(".info.json") {
                ids.push(id.to_owned());
            }
        }
        ids.sort();
    } else {
        let url = channel(a.channel.as_deref().context("missing channel")?)?;
        let folder = tempfile::tempdir()?;
        ids = dl(
            &["--flat-playlist", "--print", "%(id)s"],
            &url,
            folder.path(),
        )?
        .lines()
        .map(str::to_owned)
        .collect();
    }
    ensure!(!ids.is_empty(), "no episodes listed");
    ensure!(ids.iter().all(|s| valid(s)), "invalid video ID");
    let mut seen = BTreeSet::new();
    ids.retain(|id| seen.insert(id.clone()));
    Ok(ids)
}
pub fn metadata(a: &Args, id: &str, dir: &Path) -> Result<Value> {
    let data = match &a.import {
        Some(input) => read(&input.join(format!("{id}.info.json")))?,
        None => dl(
            &["--no-playlist", "--dump-json", "--skip-download"],
            &watch(id),
            dir,
        )?,
    };
    let meta: Value = serde_json::from_str(&data)?;
    ensure!(meta["id"] == id, "unexpected video ID");
    Ok(meta)
}

pub fn captions(a: &Args, id: &str, dir: &Path) -> Result<String> {
    let folder = if let Some(input) = &a.import {
        input.as_path()
    } else {
        dl(
            &[
                "--no-playlist",
                "--skip-download",
                "--write-subs",
                "--write-auto-subs",
                "--sub-langs",
                &a.language,
                "--sub-format",
                "srt/vtt",
                "--convert-subs",
                "srt",
                "-o",
                "%(id)s.%(ext)s",
            ],
            &watch(id),
            dir,
        )?;
        dir
    };
    let raw = read(&folder.join(format!("{id}.{}.srt", a.language)))?;
    parse(&raw)
}

fn parse(raw: &str) -> Result<String> {
    let timing = Regex::new(r"^\d{2,}:\d\d:\d\d[,.]\d{3}\s+-->\s+\d{2,}:\d\d:\d\d[,.]\d{3}")?;
    let tags = Regex::new("<[^>]*>")?;
    let mut last_end = String::new();
    let mut previous = Vec::<String>::new();
    let mut words = Vec::new();
    for block in raw
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .split("\n\n")
        .filter(|b| !b.trim().is_empty())
    {
        let mut lines = block.trim().lines();
        let mut stamp = lines.next().unwrap_or_default();
        if stamp.parse::<usize>().is_ok() {
            stamp = lines.next().unwrap_or_default();
        }
        ensure!(timing.is_match(stamp), "invalid SRT timing");
        let mut fields = stamp.split_whitespace();
        let start = fields.next().unwrap().replace('.', ",");
        let end = fields.nth(1).unwrap().replace('.', ",");
        ensure!(start < end, "invalid cue interval");
        if start > last_end {
            previous.clear();
        }
        last_end = end;
        let text = lines.collect::<Vec<_>>().join(" ");
        let text = tags.replace_all(&text, "");
        let cue = html_escape::decode_html_entities(&text)
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let overlap = (1..=cue.len().min(previous.len()).min(128))
            .rev()
            .find(|&n| previous.ends_with(&cue[..n]))
            .unwrap_or(0);
        words.extend_from_slice(&cue[overlap..]);
        previous = cue;
    }
    ensure!(!words.is_empty(), "missing transcript");
    Ok(words
        .chunks(180)
        .map(|w| w.join(" "))
        .collect::<Vec<_>>()
        .join("\n\n"))
}

#[test]
fn rolling_captions() {
    assert_eq!(parse("1\r\n00:00:00,010 --> 00:00:01,100\r\n2026\r\n\r\n2\r\n00:00:01,100 --> 00:00:03,000\r\n2026 <i>news &amp; views</i>").unwrap(),"2026 news & views");
    assert_eq!(
        parse("00:00:00,000 --> 00:00:01,000\nAgain\n\n00:00:05,000 --> 00:00:06,000\nAgain")
            .unwrap(),
        "Again Again"
    );
    assert!(parse("empty").is_err());
}
#[test]
fn channel_restrictions() {
    assert_eq!(
        channel("@Test").unwrap(),
        "https://www.youtube.com/@Test/videos"
    );
    assert!(channel("https://www.youtube.com/playlist?list=PL_demo").is_ok());
    for raw in [
        "--exec",
        "https://evil.example/@test",
        "https://youtube.com/watch?v=abc",
        "@test/../bad",
    ] {
        assert!(channel(raw).is_err())
    }
}
