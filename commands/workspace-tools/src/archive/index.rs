use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    episode: String,
    sha256: String,
    url: String,
}

async fn asset(folder: &Path, url: &str) -> Result<String> {
    let url = network::public_url(url).context("expected public HTTPS URL")?;
    let response = network::client(true)?
        .get(url)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("workspace proxy request failed"))?;
    let kind = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_owned();
    let bytes = network::read(response).await.map_err(anyhow::Error::msg)?;
    retain(folder, &kind, &bytes)
}

fn retain(folder: &Path, kind: &str, bytes: &[u8]) -> Result<String> {
    let ext = match kind {
        "application/pdf" if bytes.starts_with(b"%PDF-") => "pdf",
        "text/html" if !bytes.is_empty() => "html.txt",
        "text/plain" if !bytes.is_empty() => "txt",
        _ => anyhow::bail!("unsupported or empty asset"),
    };
    let name = format!("{}.{ext}", digest(bytes));
    let path = folder.join(&name);
    if path.try_exists()? {
        ensure!(
            path.symlink_metadata()?.is_file() && stratum_safe_io::read(&path)? == bytes,
            "asset mismatch"
        );
    } else {
        save(&path, bytes, false)?;
    }
    Ok(name)
}

pub async fn rebuild(a: &Args) -> Result<usize> {
    let root = &a.output_dir;
    let enrichment = root.join(".enrichment");
    directory(&enrichment)?;
    let mut state = BTreeMap::new();
    let mut unique = BTreeMap::<String, BTreeSet<String>>::new();
    let mut all = Vec::new();
    let mut index =
        String::from("# Archive sources\n\nExtracted mentions and links require verification.\n\n");
    let mut paths = fs::read_dir(root)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort();
    for path in paths {
        let Some(id) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".md"))
            .filter(|id| valid(id))
        else {
            continue;
        };
        let text = read(&path)?;
        let (header, body) = text
            .split_once("\n## Transcript\n")
            .context("episode lacks transcript section")?;
        let status = header
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("ingest-status:: "))
            .context("missing episode status")?;
        ensure!(
            header
                .lines()
                .any(|l| l == format!("- **YouTube**: {}", watch(id)))
                && !body.trim().is_empty(),
            "invalid episode {id}"
        );
        let hash = digest(text.as_bytes());
        state.insert(id.to_owned(), json!({"status":status,"sha256":hash}));
        index.push_str(&format!("## [{id}]({id}.md)\n\n"));
        let refs = header
            .split_once("\n## Links\n")
            .map_or("", |(_, links)| links);
        for url in links(refs)? {
            unique.entry(url).or_default().insert(id.to_owned());
        }
        let file = enrichment.join(format!("{id}.json"));
        let candidates = if a.enrich {
            let transcript = body.lines().map(str::trim).collect::<Vec<_>>().join(" ");
            let title = header
                .lines()
                .nth(1)
                .unwrap_or_default()
                .trim_start_matches("# ");
            let candidates = sources::extract_sources(&transcript, title);
            save(
                &file,
                &serde_json::to_vec_pretty(&json!({"sha256":hash,"candidates":candidates}))?,
                true,
            )?;
            candidates
        } else if file.try_exists()? {
            let data: Value = serde_json::from_str(&read(&file)?)?;
            if data["sha256"] == hash {
                data["candidates"].as_array().cloned().unwrap_or_default()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        for mention in candidates {
            let label = mention["source"].as_str().context("missing source")?;
            unique
                .entry(label.to_owned())
                .or_default()
                .insert(id.to_owned());
            index.push_str(&format!(
                "{}\n\n",
                literal(&format!(
                    "{label} — {}",
                    mention["context"].as_str().unwrap_or("")
                ))
            ));
            all.push(json!({"id":id,"candidate":mention}));
        }
    }
    save(
        &root.join(".ingest-state.json"),
        &serde_json::to_vec_pretty(&state)?,
        true,
    )?;
    for (file, data) in [
        ("all_sources.json", serde_json::to_vec_pretty(&all)?),
        ("unique_sources.json", serde_json::to_vec_pretty(&unique)?),
    ] {
        save(&enrichment.join(file), &data, true)?;
    }
    let records = enrichment.join("resolved_urls.json");
    let mut resolved: BTreeMap<String, BTreeMap<String, String>> = if records.try_exists()? {
        serde_json::from_str(&read(&records)?)?
    } else {
        BTreeMap::new()
    };
    if let Some(file) = &a.assets {
        let approvals: Vec<Approval> = serde_json::from_str(&read(file)?)?;
        ensure!(
            (1..=100).contains(&approvals.len()),
            "approve 1–100 records"
        );
        for row in &approvals {
            ensure!(
                state
                    .get(&row.episode)
                    .is_some_and(|v| v["sha256"] == row.sha256)
                    && network::public_url(&row.url).is_some(),
                "stale episode, invalid URL or missing approval"
            );
        }
        let assets = root.join("assets");
        directory(&assets)?;
        let mut fetched = BTreeMap::new();
        for row in approvals {
            let name = if let Some(name) = fetched.get(&row.url) {
                String::clone(name)
            } else {
                let name = asset(&assets, &row.url).await?;
                fetched.insert(row.url.clone(), name.clone());
                name
            };
            resolved
                .entry(row.episode)
                .or_default()
                .insert(row.url, name);
            save(&records, &serde_json::to_vec_pretty(&resolved)?, true)?;
        }
    }
    index.push_str("## Cross-episode index\n\n");
    for (label, ids) in unique {
        index.push_str(&format!("{}\n\n", literal(&label)));
        for id in ids {
            index.push_str(&format!("[{id}]({id}.md) "));
        }
        index.push_str("\n\n");
    }
    index.push_str("## Reviewed downloads\n\n");
    let safe = regex::Regex::new(r"^[0-9a-f]{64}\.(?:pdf|html\.txt|txt)$")?;
    for (id, files) in resolved {
        ensure!(valid(&id), "invalid asset ID");
        for (url, name) in files {
            ensure!(safe.is_match(&name), "invalid asset name");
            index.push_str(&format!(
                "[{id}]({id}.md) · [local copy](assets/{name})\n\n{}\n\n",
                literal(&url)
            ));
        }
    }
    save(&root.join("source-index.md"), index.as_bytes(), true)?;
    Ok(state.len())
}

#[test]
fn content_addressed_assets() {
    let d = tempfile::tempdir().unwrap();
    let name = retain(d.path(), "text/html", b"<script>").unwrap();
    assert!(name.ends_with(".html.txt"));
    assert_eq!(name, retain(d.path(), "text/html", b"<script>").unwrap());
    assert!(retain(d.path(), "application/pdf", b"not a pdf").is_err());
    assert!(retain(d.path(), "application/pdf", b"%PDF-1.4").is_ok());
}
