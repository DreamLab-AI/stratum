//! Bounded local crawl of one static build. Never request a URL from the network.
use super::*;
use chrono::{DateTime, NaiveDate};
use regex::Regex;
use rustix::fs::{open, openat, Mode, OFlags};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use url::Url;

#[derive(clap::Args)]
pub struct Options {
    build: PathBuf,
    /// Fresh JSON path, or a dedicated private directory with --nightly.
    output: PathBuf,
    #[arg(long)]
    origin: String,
    /// UTC audit day. Defaults to today.
    #[arg(long)]
    date: Option<NaiveDate>,
    /// Lock the report directory and rotate from the latest complete report.
    #[arg(long, conflicts_with = "previous")]
    nightly: bool,
    #[arg(long)]
    previous: Option<PathBuf>,
    /// Root-relative HTML paths to inspect on every run.
    #[arg(long)]
    always: Vec<String>,
    /// Crawler product tokens whose access should be checked.
    #[arg(long, required = true)]
    agent: Vec<String>,
    #[arg(long,default_value_t=30,value_parser=clap::value_parser!(u32).range(1..=100))]
    limit: u32,
    #[arg(long,default_value_t=1,value_parser=clap::value_parser!(u32).range(1..=50000))]
    min_urls: u32,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
struct Finding {
    check: String,
    page: String,
    severity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
}

#[derive(Deserialize)]
struct Prior {
    version: u32,
    origin: String,
    date: NaiveDate,
    last_audited: BTreeMap<String, NaiveDate>,
    findings: BTreeSet<Finding>,
}

type Issues = BTreeSet<Finding>;
fn flag(out: &mut Issues, page: &str, check: &str, severity: &str) {
    out.insert(Finding {
        check: check.into(),
        page: page.into(),
        severity: severity.into(),
        agent: None,
    });
}

// Open each component relative to the preceding directory, including the leaf.
// This also rejects symlinks that would resolve back inside the build.
fn read(root: &File, path: &str, max: u64) -> Result<Option<String>> {
    let mut parent = root.try_clone()?;
    let mut parts = path
        .strip_prefix('/')
        .context("expected absolute site path")?
        .split('/')
        .peekable();
    while let Some(part) = parts.next() {
        ensure!(!matches!(part, "" | "." | ".."), "invalid file component");
        let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        if parts.peek().is_some() {
            flags |= OFlags::DIRECTORY;
        }
        parent = match openat(&parent, part, flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
    }
    ensure!(parent.metadata()?.is_file(), "expected regular file");
    let mut text = String::new();
    parent.take(max + 1).read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= max, "oversized build input");
    Ok(Some(text))
}

fn local(url: &Url, base: &Url) -> bool {
    url.origin() == base.origin() && url.username().is_empty() && url.password().is_none()
}
pub(super) fn page_path(path: &str) -> bool {
    path.len() <= 2048
        && path.starts_with('/')
        && !path.contains("//")
        && !path.contains(['%', '?', '#', '\\'])
        && !path.split('/').any(|p| matches!(p, "." | ".."))
        && !path.chars().any(|c| c.is_control() || c.is_whitespace())
        && (path.ends_with('/')
            || path.ends_with(".html")
            || !path.rsplit('/').next().unwrap().contains('.'))
}

fn sitemap(text: &str, base: &Url, date: NaiveDate, out: &mut Issues) -> Result<BTreeSet<String>> {
    let mut pages = BTreeSet::new();
    let file = "/sitemap.xml";
    if !text.trim().is_empty() {
        let doc = roxmltree::Document::parse_with_options(
            text,
            roxmltree::ParsingOptions {
                nodes_limit: 500_000,
                ..Default::default()
            },
        )?;
        let root = doc.root_element();
        ensure!(root.tag_name().name() == "urlset", "expected a URL sitemap");
        for (i, row) in root
            .children()
            .filter(|n| n.tag_name().name() == "url")
            .enumerate()
        {
            ensure!(i < 50000, "sitemap too large");
            let field = |key: &str| {
                row.children()
                    .find(|n| n.tag_name().name() == key)
                    .and_then(|n| n.text())
                    .unwrap_or("")
                    .trim()
            };
            let Ok(url) = Url::parse(field("loc")) else {
                flag(out, file, "sitemap-invalid", "high");
                continue;
            };
            if url.scheme() == "http" {
                flag(out, file, "sitemap-http", "medium");
            }
            if !local(&url, base) {
                flag(out, file, "sitemap-foreign-origin", "medium");
                continue;
            }
            if url.query().is_some() || url.fragment().is_some() || !page_path(url.path()) {
                flag(out, file, "sitemap-unsupported-path", "low");
                continue;
            }
            if !pages.insert(url.path().to_owned()) {
                flag(out, file, "sitemap-duplicates", "medium");
            }
            let last = field("lastmod");
            if !last.is_empty() {
                match last
                    .parse::<NaiveDate>()
                    .or_else(|_| DateTime::parse_from_rfc3339(last).map(|dt| dt.date_naive()))
                {
                    Ok(d) if d > date => flag(out, file, "sitemap-future", "medium"),
                    Err(_) => flag(out, file, "sitemap-invalid-date", "low"),
                    _ => {}
                }
            }
        }
    }
    if pages.is_empty() {
        flag(out, file, "sitemap-empty", "high");
    }
    Ok(pages)
}

/// Check an `llms.txt` that the site chose to publish. A site without one
/// gets a single low finding: no search operator requires the file, and
/// Google states that Search does not use it.
fn llms(text: &str, base: &Url, out: &mut Issues) -> Result<()> {
    let file = "/llms.txt";
    if text.trim().is_empty() {
        flag(out, file, "llms-missing", "low");
        return Ok(());
    }
    if !text
        .lines()
        .next()
        .unwrap()
        .strip_prefix("# ")
        .is_some_and(|s| !s.trim().is_empty())
    {
        flag(out, file, "llms-title", "low");
    }
    if !text
        .lines()
        .any(|s| s.strip_prefix("> ").is_some_and(|s| !s.trim().is_empty()))
    {
        flag(out, file, "llms-summary", "low");
    }
    let mut any = false;
    let mut full = false;
    for cap in Regex::new(r"\]\((https?://[^)\s]+)\)")?.captures_iter(text) {
        let Ok(link) = Url::parse(&cap[1]) else {
            continue;
        };
        any = true;
        if !local(&link, base) {
            flag(out, file, "llms-foreign-links", "low");
        } else if link.path() == "/llms-full.txt" {
            full = true;
        }
    }
    if !any {
        flag(out, file, "llms-no-links", "low");
    }
    if !full {
        flag(out, file, "llms-no-full", "low");
    }
    Ok(())
}

#[derive(Default)]
struct Group {
    names: Vec<String>,
    rules: Vec<(Regex, usize, bool)>,
}
fn robots(
    text: &str,
    base: &Url,
    agents: &[String],
    pages: &[String],
    out: &mut Issues,
) -> Result<()> {
    let file = "/robots.txt";
    if text.trim().is_empty() {
        flag(out, file, "robots-missing", "high");
        return Ok(());
    }
    let mut groups = vec![Group::default()];
    let mut sitemap = false;
    let mut matching = false;
    let mut count = 0;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap();
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let key = key.trim().to_ascii_lowercase();
        let group = groups.last_mut().unwrap();
        match key.as_str() {
            "user-agent" => {
                if !group.rules.is_empty() {
                    groups.push(Group::default());
                }
                groups
                    .last_mut()
                    .unwrap()
                    .names
                    .push(value.to_ascii_lowercase());
            }
            "sitemap" => {
                sitemap = true;
                matching |= value == base.join("/sitemap.xml")?.as_str();
            }
            "allow" | "disallow" if !group.names.is_empty() => {
                count += 1;
                ensure!(
                    count <= 512 && value.len() <= 1024,
                    "robots policy too large"
                );
                let mut pattern = String::from("^");
                pattern.push_str(
                    &value
                        .trim_end_matches('$')
                        .split('*')
                        .map(regex::escape)
                        .collect::<Vec<_>>()
                        .join(".*"),
                );
                if value.ends_with('$') {
                    pattern.push('$');
                }
                group
                    .rules
                    .push((Regex::new(&pattern)?, value.len(), key == "allow"));
            }
            _ => {}
        }
    }
    if !sitemap {
        flag(out, file, "robots-no-sitemap", "medium");
    } else if !matching {
        flag(out, file, "robots-sitemap-mismatch", "low");
    }
    for agent in agents {
        let named = groups.iter().any(|g| g.names.contains(agent));
        let rules = groups
            .iter()
            .filter(|g| {
                g.names
                    .iter()
                    .any(|n| if named { n == agent } else { n == "*" })
            })
            .flat_map(|g| &g.rules)
            .collect::<Vec<_>>();
        for path in pages.iter().map(String::as_str).chain(["/", "/llms.txt"]) {
            let best = rules
                .iter()
                .filter(|(re, len, _)| *len > 0 && re.is_match(path))
                .max_by_key(|(_, len, allow)| (*len, *allow));
            if best.is_some_and(|r| !r.2) {
                out.insert(Finding {
                    check: "robots-agent-blocked".into(),
                    page: path.into(),
                    severity: "high".into(),
                    agent: Some(agent.clone()),
                });
            }
        }
    }
    Ok(())
}

fn page(root: &File, base: &Url, path: &str, out: &mut Issues) -> Result<Option<String>> {
    let Some((e, hash)) = inspect(root, path)? else {
        flag(out, path, "page-missing", "high");
        return Ok(None);
    };
    let expected = base.join(path)?;
    for (bad, check, severity) in [
        (e.noindex, "page-noindex-meta", "high"),
        (e.language.trim().is_empty(), "page-lang", "low"),
        (!e.viewport, "page-viewport", "low"),
        (e.title.is_empty(), "title-missing", "high"),
        (
            e.description.trim().is_empty(),
            "description-missing",
            "medium",
        ),
        (e.h1 != 1, "h1-count", "medium"),
        (e.canonical.is_empty(), "canonical-missing", "medium"),
        (
            !e.canonical.is_empty() && expected.join(&e.canonical).ok() != Some(expected),
            "canonical-mismatch",
            "medium",
        ),
        (!e.issues.is_empty(), "structured-data", "medium"),
    ] {
        if bad {
            flag(out, path, check, severity);
        }
    }
    Ok(Some(hash))
}

fn inspect(root: &File, path: &str) -> Result<Option<(crate::page::Report, String)>> {
    let html = if path.ends_with(".html") {
        path.to_owned()
    } else {
        format!("{}/index.html", path.trim_end_matches('/'))
    };
    let Some(data) = read(root, &html, 4 * 1024 * 1024)? else {
        return Ok(None);
    };
    let hash = format!("{:x}", Sha256::digest(data.as_bytes()));
    Ok(Some((crate::page::check(&data), hash)))
}

pub fn run(mut opt: Options) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let date = opt.date.unwrap_or_else(|| chrono::Utc::now().date_naive());
    if !opt.nightly {
        return audit(opt, date, None);
    }
    let dir = File::from(open(
        &opt.output,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW,
        Mode::empty(),
    )?);
    ensure!(
        dir.metadata()?.mode() & 0o777 == 0o700,
        "expected private 0700 report directory"
    );
    dir.try_lock()
        .context("another nightly watch owns this directory")?;
    ensure!(
        !opt.output.join("PAUSED").try_exists()?,
        "nightly watch paused"
    );
    let mut latest = None;
    for entry in std::fs::read_dir(&opt.output)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().context("invalid report name")?;
        if !name.starts_with("watch-") {
            continue;
        }
        let day = name
            .strip_prefix("watch-")
            .and_then(|n| n.strip_suffix(".json"))
            .context("unexpected watch file")?
            .parse::<NaiveDate>()?;
        ensure!(
            entry.file_type()?.is_file() && name == format!("watch-{day}.json") && day < date,
            "duplicate, future or invalid watch file"
        );
        latest = Some(latest.map_or(day, |d: NaiveDate| d.max(day)));
    }
    opt.previous = latest.map(|day| opt.output.join(format!("watch-{day}.json")));
    opt.output = opt.output.join(format!("watch-{date}.json"));
    audit(opt, date, latest)?;
    dir.sync_all()?;
    Ok(())
}

fn audit(opt: Options, date: NaiveDate, expected: Option<NaiveDate>) -> Result<()> {
    ensure!(!opt.output.try_exists()?, "choose a fresh report path");
    let base = Url::parse(&opt.origin)?;
    ensure!(
        base.scheme() == "https"
            && local(&base, &base)
            && base.path() == "/"
            && base.query().is_none()
            && base.fragment().is_none(),
        "expected HTTPS origin"
    );
    let origin = base.origin().ascii_serialization();
    ensure!(
        opt.agent.len() <= 16
            && opt.agent.iter().all(|s| !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))),
        "invalid agent list"
    );
    let agents = opt
        .agent
        .iter()
        .map(|a| a.to_ascii_lowercase())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let fixed = opt.always.into_iter().collect::<BTreeSet<_>>();
    ensure!(
        fixed.len() <= opt.limit as usize && fixed.iter().all(|p| page_path(p)),
        "invalid fixed roster or budget"
    );
    let prior = opt
        .previous
        .map(|p| -> Result<Prior> {
            let file = stratum_safe_io::open(p)?;
            ensure!(
                file.metadata()?.is_file() && file.metadata()?.len() <= 32 * 1024 * 1024,
                "invalid history file"
            );
            let prior: Prior = serde_json::from_reader(file)?;
            ensure!(
                prior.version == 1
                    && prior.origin == origin
                    && prior.date < date
                    && expected.is_none_or(|d| d == prior.date)
                    && prior.last_audited.values().all(|d| *d <= prior.date),
                "history must be older and for this origin"
            );
            Ok(prior)
        })
        .transpose()?;
    let root = File::from(open(
        &opt.build,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let mut issues = Issues::new();
    let pages = sitemap(
        &read(&root, "/sitemap.xml", 8 * 1024 * 1024)?.unwrap_or_default(),
        &base,
        date,
        &mut issues,
    )?;
    if pages.len() < opt.min_urls as usize {
        flag(&mut issues, "/sitemap.xml", "sitemap-small", "medium");
    }
    let mut history = prior
        .as_ref()
        .map(|p| p.last_audited.clone())
        .unwrap_or_default();
    history.retain(|p, _| pages.contains(p) || fixed.contains(p));
    let mut rest = pages.difference(&fixed).collect::<Vec<_>>();
    rest.sort_by_cached_key(|p| (history.get(*p), p.to_ascii_lowercase()));
    ensure!(
        rest.is_empty() || fixed.len() < opt.limit as usize,
        "leave room for rotating pages"
    );
    let roster = fixed
        .iter()
        .chain(rest)
        .take(opt.limit as usize)
        .cloned()
        .collect::<Vec<_>>();
    robots(
        &read(&root, "/robots.txt", 512 * 1024)?.unwrap_or_default(),
        &base,
        &agents,
        &roster,
        &mut issues,
    )?;
    llms(
        &read(&root, "/llms.txt", 1024 * 1024)?.unwrap_or_default(),
        &base,
        &mut issues,
    )?;
    let mut hashes = BTreeMap::new();
    for path in &roster {
        hashes.insert(path, page(&root, &base, path, &mut issues)?);
        history.insert(path.clone(), date);
    }
    let new = prior
        .as_ref()
        .map(|p| issues.difference(&p.findings).collect::<Vec<_>>());
    let report = json!({"version":1,"origin":origin,"date":date,"agents":agents,
        "missed_nights":prior.as_ref().map(|p|(date-p.date).num_days()-1),
        "sitemap_pages":pages.len(),"roster":roster,"last_audited":history,
        "page_sha256":hashes,"findings":issues,"not_in_previous_report":new});
    ensure!(
        serde_json::to_vec_pretty(&report)?.len() < 32 * 1024 * 1024,
        "watch report too large"
    );
    save(&opt.output, &report)
}
