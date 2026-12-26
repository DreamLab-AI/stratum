use serde_json::Value;
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
    process::Command,
};

fn run(root: &Path, date: &str, ok: bool) -> Value {
    let output = root.join("reports");
    let result = Command::new(env!("CARGO_BIN_EXE_stratum-toprank"))
        .arg("watch")
        .arg(root.join("site"))
        .arg(&output)
        .args([
            "--nightly",
            "--origin",
            "https://example.org",
            "--agent",
            "Crawler",
            "--agent",
            "Other",
            "--always",
            "/",
            "--limit",
            "2",
            "--date",
            date,
        ])
        .output()
        .unwrap();
    assert_eq!(result.status.success(), ok, "{result:?}");
    if !ok {
        return Value::Null;
    }
    let path = output.join(format!("watch-{date}.json"));
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("reports")).unwrap();
    fs::set_permissions(root.join("reports"), fs::Permissions::from_mode(0o700)).unwrap();
    let site = root.join("site");
    fs::create_dir(&site).unwrap();
    fs::write(
        site.join("sitemap.xml"),
        r#"<urlset>
      <url><loc>https://example.org/</loc></url>
      <url><loc>https://example.org/a/</loc><lastmod>2031-01-01</lastmod></url>
      <url><loc>https://example.org/a/</loc></url>
      <url><loc>https://example.org/b/</loc></url>
      <url><loc>https://example.org.invalid/foreign/</loc></url>
    </urlset>"#,
    )
    .unwrap();
    fs::write(site.join("robots.txt"),"User-agent: *\nDisallow: /\nUser-agent: Crawler\nDisallow: /a*\nUser-agent: Crawler\nAllow: /a/$\nSitemap: https://example.org/sitemap.xml\n").unwrap();
    fs::write(
        site.join("llms.txt"),
        "# Example\n> Summary\n[Full](https://example.org.invalid/llms-full.txt)",
    )
    .unwrap();
    tmp
}

#[test]
fn rotation_missed_periods_and_access_rules() {
    let tmp = fixture();
    let root = tmp.path();
    let a = run(root, "2030-01-01", true);
    assert_eq!(a["roster"], serde_json::json!(["/", "/a/"]));
    let issues = a["findings"].as_array().unwrap();
    for check in [
        "sitemap-foreign-origin",
        "sitemap-duplicates",
        "sitemap-future",
        "llms-foreign-links",
        "llms-no-full",
        "page-missing",
    ] {
        assert!(issues.iter().any(|i| i["check"] == check), "{check}");
    }
    assert!(issues
        .iter()
        .any(|i| i["agent"] == "other" && i["page"] == "/a/"));
    assert!(!issues.iter().any(|i| i["agent"] == "crawler"));
    let b = run(root, "2030-01-04", true);
    assert_eq!(b["roster"], serde_json::json!(["/", "/b/"]));
    assert_eq!(b["missed_nights"], 2);
    assert!(b["not_in_previous_report"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["page"] == "/b/"));
    run(root, "2030-01-04", false);
    run(root, "2030-01-02", false);
    let c = run(root, "2030-01-05", true);
    assert_eq!(a["roster"], c["roster"]);
}

#[test]
fn unsafe_or_paused_runs_do_not_publish() {
    let tmp = fixture();
    let root = tmp.path();
    let reports = root.join("reports");
    let guard = fs::File::open(&reports).unwrap();
    guard.try_lock().unwrap();
    run(root, "2030-01-01", false);
    drop(guard);
    fs::write(reports.join("PAUSED"), "").unwrap();
    run(root, "2030-01-01", false);
    fs::remove_file(reports.join("PAUSED")).unwrap();
    symlink(&reports, root.join("site/a")).unwrap();
    run(root, "2030-01-01", false);
    fs::write(root.join("site/sitemap.xml"), "<!DOCTYPE urlset><urlset/>").unwrap();
    run(root, "2030-01-01", false);
    assert_eq!(fs::read_dir(reports).unwrap().count(), 0);
}

#[test]
fn real_page_parser() {
    let tmp = fixture();
    let root = tmp.path();
    fs::write(root.join("site/index.html"),r#"<html lang="en"><title>Test</title>
        <link rel="canonical" href="https://example.org.invalid/"><meta name="robots" content="noindex">
        <script type="application/ld+json">{</script><h1>One</h1><h1>Two</h1>"#).unwrap();
    let report = run(root, "2030-01-01", true);
    for check in [
        "page-noindex-meta",
        "h1-count",
        "canonical-mismatch",
        "structured-data",
    ] {
        assert!(
            report["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["page"] == "/" && i["check"] == check),
            "{check}"
        );
    }
}

#[test]
fn a_site_without_llms_txt_gets_one_low_finding() {
    let tmp = fixture();
    fs::remove_file(tmp.path().join("site/llms.txt")).unwrap();
    let report = run(tmp.path(), "2030-01-01", true);
    let found: Vec<_> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["check"].as_str().unwrap().starts_with("llms-"))
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["check"], "llms-missing");
    assert_eq!(found[0]["severity"], "low");
}

#[test]
fn case_does_not_move_readme_ahead_of_earlier_pages() {
    let tmp = fixture();
    fs::write(
        tmp.path().join("site/sitemap.xml"),
        r#"<urlset>
      <url><loc>https://example.org/README.md/</loc></url>
      <url><loc>https://example.org/objectives.md/</loc></url>
    </urlset>"#,
    )
    .unwrap();
    let report = run(tmp.path(), "2030-01-01", true);
    assert_eq!(
        report["roster"],
        serde_json::json!(["/", "/objectives.md/"])
    );
}
