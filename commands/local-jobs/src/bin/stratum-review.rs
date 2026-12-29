//! Offline source review. Extract locations only and keep raw matches private.
use anyhow::{ensure, Context, Result};
use clap::Parser;
use serde_json::{json, Value};
use std::{path::PathBuf, process::ExitCode};
use stratum_local_jobs::{command, offline, run};
use stratum_safe_io::{errln, outln};

#[derive(Parser)]
struct Args {
    /// Dedicated, trusted source snapshot to inspect.
    source: PathBuf,
    /// Local reviewed Semgrep rules. No registry downloads.
    #[arg(long)]
    rules: PathBuf,
    /// Optional operator-provided Trivy cache for local dependency checks.
    #[arg(long)]
    cache: Option<PathBuf>,
}

fn array(v: &Value) -> Result<&Vec<Value>> {
    v.as_array().context("unexpected scanner report")
}
fn text(v: &Value) -> Result<&str> {
    v.as_str().context("missing scanner field")
}
fn review() -> Result<bool> {
    let args = Args::parse();
    let root = args.source.canonicalize()?;
    let rules = args.rules.canonicalize()?;
    ensure!(
        root.is_dir() && rules.is_file(),
        "expected directory and rules file"
    );
    let tmp = tempfile::tempdir()?;
    offline()?;
    let mut tools = Vec::new();
    let mut sg = command("semgrep", tmp.path())?;
    sg.args([
        "scan",
        "--no-rewrite-rule-ids",
        "--metrics",
        "off",
        "--disable-version-check",
        "--json",
        "--error",
        "--config",
    ])
    .arg(rules)
    .arg(&root);
    tools.push(("semgrep", sg));
    let mut gl = command("gitleaks", tmp.path())?;
    gl.args([
        "dir",
        "--redact",
        "--no-banner",
        "--report-format",
        "json",
        "--report-path",
        "-",
    ])
    .arg(&root);
    tools.push(("gitleaks", gl));
    let mut trivy = command("trivy", tmp.path())?;
    trivy.args([
        "fs",
        "--offline-scan",
        "--skip-db-update",
        "--skip-java-db-update",
        "--skip-check-update",
        "--skip-version-check",
        "--disable-telemetry",
        "--format",
        "json",
        "--exit-code",
        "1",
        "--scanners",
    ]);
    if let Some(cache) = &args.cache {
        trivy
            .arg("misconfig,vuln")
            .arg("--cache-dir")
            .arg(cache.canonicalize()?);
    } else {
        trivy.arg("misconfig");
    }
    trivy.arg(&root);
    tools.push(("trivy", trivy));

    let mut findings = Vec::new();
    let mut coverage = serde_json::Map::new();
    for (name, mut cmd) in tools {
        let (status, bytes) = run(&mut cmd, 180, 32 * 1024 * 1024)?;
        ensure!(matches!(status, 0 | 1), "{name} failed");
        let raw: Value = serde_json::from_slice(&bytes)
            .with_context(|| format!("{name} returned no usable report"))?;
        let before = findings.len();
        let mut record = |file: &Value, rule: &Value, line: &Value| -> Result<()> {
            let path = std::path::Path::new(text(file)?);
            let relative = path.strip_prefix(&root).unwrap_or(path);
            findings
                .push(json!({"tool":name,"file":relative,"rule":text(rule)?,"line":line.as_u64()}));
            Ok(())
        };
        match name {
            "semgrep" => {
                ensure!(
                    array(&raw["errors"])?.is_empty(),
                    "semgrep reported incomplete coverage"
                );
                let count = array(&raw["paths"]["scanned"])?.len();
                ensure!(count > 0, "no files matched the supplied rules");
                coverage.insert("semgrep_files".into(), json!(count));
                for row in array(&raw["results"])? {
                    record(&row["path"], &row["check_id"], &row["start"]["line"])?;
                }
            }
            "gitleaks" => {
                for row in array(&raw)? {
                    record(&row["File"], &row["RuleID"], &row["StartLine"])?;
                }
            }
            _ => {
                ensure!(raw["SchemaVersion"] == 2, "unsupported Trivy schema");
                let rows = raw.get("Results").map(array).transpose()?;
                let mut dependencies = 0;
                for target in rows.into_iter().flatten() {
                    if matches!(target["Class"].as_str(), Some("lang-pkgs" | "os-pkgs")) {
                        dependencies += 1;
                    }
                    if let Some(list) = target.get("Misconfigurations") {
                        for row in array(list)? {
                            record(
                                &target["Target"],
                                &row["ID"],
                                &row["CauseMetadata"]["StartLine"],
                            )?;
                        }
                    }
                    if let Some(list) = target.get("Vulnerabilities") {
                        for row in array(list)? {
                            record(&target["Target"], &row["VulnerabilityID"], &Value::Null)?;
                        }
                    }
                }
                ensure!(
                    args.cache.is_none() || dependencies > 0,
                    "no dependencies checked"
                );
                coverage.insert("trivy_dependency_targets".into(), json!(dependencies));
                coverage.insert(
                    "trivy_config_targets".into(),
                    json!(raw["Results"].as_array().map_or(0, Vec::len) - dependencies),
                );
            }
        }
        ensure!(
            (status == 1) == (findings.len() > before),
            "{name} status disagrees with report"
        );
    }
    outln!(
        "{}",
        serde_json::to_string_pretty(
            &json!({"coverage":coverage,"findings":findings,"history_checked":false})
        )?
    )?;
    Ok(!findings.is_empty())
}
fn main() -> ExitCode {
    match review() {
        Ok(flag) => ExitCode::from(flag as u8),
        Err(err) => {
            errln!("Incomplete review: {err:#}");
            ExitCode::from(2)
        }
    }
}
