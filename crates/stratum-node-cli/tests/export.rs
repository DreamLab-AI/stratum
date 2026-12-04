//! E2.21 for the client: `stratum export` against a stand-in gate, including
//! listings that name a foreign pod, another origin, a dot segment and a
//! redirect, and entries that vanish or change during the walk.

mod gate_support;
mod support;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read as _;
use std::path::Path;

use gate_support::{StandInGate, ORIGIN};
use serde_json::{json, Value as Json};
use stratum_node_cli::exit;
use stratum_node_core::{DidNostr, MemberState, Sha256Digest};
use support::{key, Fixture, Run, NODE_SECRET_HEX, OPERATOR_SECRET_HEX, OTHER_SECRET_HEX};

fn tenant() -> DidNostr {
    key(OPERATOR_SECRET_HEX).public()
}

fn run(fx: &Fixture, gate: &StandInGate, args: &[&str]) -> Run {
    let env = gate.env();
    let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    fx.run_env("http://127.0.0.1:9", args, &pairs)
}

/// A gate with an active tenant whose pod holds two files, a nested
/// container, an ACL on that container and one on a resource; and a second
/// tenant with a file of their own.
fn populated() -> (StandInGate, String) {
    let gate = StandInGate::start(key(NODE_SECRET_HEX).public());
    gate.add_member(tenant(), MemberState::Active);
    let other = key(OTHER_SECRET_HEX).public();
    gate.add_member(other, MemberState::Active);
    let pk = tenant().to_hex();
    gate.put(&format!("/pods/{pk}/a.txt"), "text/plain", b"alpha\n");
    gate.put(
        &format!("/pods/{pk}/docs/b.bin"),
        "application/octet-stream",
        &[0, 1, 2, 255],
    );
    gate.put(
        &format!("/pods/{pk}/docs/deep/c.md"),
        "text/markdown",
        b"# c\n",
    );
    gate.put(
        &format!("/pods/{pk}/docs.acl"),
        "text/turtle",
        b"# docs acl\n",
    );
    gate.put(
        &format!("/pods/{pk}/a.txt.acl"),
        "text/turtle",
        b"# a acl\n",
    );
    gate.put(
        &format!("/pods/{}/secret.txt", other.to_hex()),
        "text/plain",
        b"B's bytes",
    );
    (gate, pk)
}

/// Unpacks a `.tar.zst` into path → bytes (directories map to `None`).
fn unpack(path: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    let file = fs::File::open(path).expect("open archive");
    let decoder = zstd::stream::read::Decoder::new(file).expect("zstd");
    let mut archive = tar::Archive::new(decoder);
    let mut out = BTreeMap::new();
    for entry in archive.entries().expect("entries") {
        let mut entry = entry.expect("entry");
        let name = entry.path().expect("path").to_string_lossy().into_owned();
        if entry.header().entry_type().is_dir() {
            out.insert(name, None);
        } else {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).expect("read entry");
            out.insert(name, Some(bytes));
        }
    }
    out
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one export checked end to end: archive, manifest, requests and leftovers"
)]
fn export_holds_the_callers_bytes_and_unpacks_to_them() {
    let fx = Fixture::new();
    let (gate, pk) = populated();
    let archive = fx.path("pod.tar.zst");
    let run = run(
        &fx,
        &gate,
        &["export", "-o", archive.to_str().expect("utf8")],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(gate.violations().is_empty(), "{:?}", gate.violations());

    let files = unpack(&archive);
    let file = |p: &str| files.get(&format!("pods/{pk}{p}")).cloned().flatten();
    assert_eq!(file("/a.txt"), Some(b"alpha\n".to_vec()));
    assert_eq!(file("/docs/b.bin"), Some(vec![0, 1, 2, 255]));
    assert_eq!(file("/docs/deep/c.md"), Some(b"# c\n".to_vec()));
    assert_eq!(file("/docs.acl"), Some(b"# docs acl\n".to_vec()));
    assert_eq!(file("/a.txt.acl"), Some(b"# a acl\n".to_vec()));
    assert!(
        files
            .get(&format!("pods/{pk}.acl"))
            .cloned()
            .flatten()
            .is_some(),
        "root ACL"
    );
    assert!(
        files.contains_key(&format!("pods/{pk}/docs/deep/")),
        "containers are directories"
    );
    let other = key(OTHER_SECRET_HEX).public().to_hex();
    assert!(
        files.keys().all(|name| !name.contains(&other)),
        "none of B's entries"
    );
    assert!(
        files.values().flatten().all(|bytes| bytes != b"B's bytes"),
        "none of B's bytes"
    );

    let manifest_path = fx.path("pod.tar.zst.manifest.json");
    let manifest: Json =
        serde_json::from_slice(&fs::read(&manifest_path).expect("manifest")).expect("json");
    assert_eq!(manifest["format"], "stratum-pod-export");
    assert_eq!(manifest["format_version"], 1);
    assert_eq!(manifest["origin"], ORIGIN);
    assert_eq!(manifest["owner"], json!(tenant()));
    let archive_bytes = fs::read(&archive).expect("archive");
    assert_eq!(
        manifest["archive"]["sha256"],
        Sha256Digest::of(&archive_bytes).to_hex()
    );
    assert_eq!(manifest["archive"]["size"], archive_bytes.len());
    assert_eq!(manifest["archive"]["name"], "pod.tar.zst");
    let entries: HashMap<String, Json> = manifest["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|e| (e["path"].as_str().expect("path").to_owned(), e.clone()))
        .collect();
    let a = &entries[&format!("/pods/{pk}/a.txt")];
    assert_eq!(a["size"], 6);
    assert_eq!(a["sha256"], Sha256Digest::of(b"alpha\n").to_hex());
    assert_eq!(a["content_type"], "text/plain");
    assert_eq!(a["kind"], "resource");
    assert_eq!(a["archive_path"], format!("pods/{pk}/a.txt"));
    assert_eq!(entries[&format!("/pods/{pk}/docs/")]["kind"], "container");
    let mut acls: Vec<String> = manifest["acls"]
        .as_array()
        .expect("acls")
        .iter()
        .map(|v| v.as_str().expect("acl").to_owned())
        .collect();
    acls.sort();
    let mut want = vec![
        format!("/pods/{pk}.acl"),
        format!("/pods/{pk}/a.txt.acl"),
        format!("/pods/{pk}/docs.acl"),
    ];
    want.sort();
    assert_eq!(acls, want);
    for empty in ["changed", "vanished", "skipped"] {
        assert_eq!(manifest[empty], json!([]), "{empty}");
    }
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &fs::metadata(&archive).expect("meta").permissions(),
    );
    assert_eq!(mode & 0o777, 0o600, "the archive is private");

    // Each GET is sent once, except the listings asked for again to detect
    // change; the ACL beside a.txt is not fetched a second time although
    // the listing names it too.
    let requests = gate.take();
    let mut gets: HashMap<String, usize> = HashMap::new();
    for r in requests.iter().filter(|r| r.method == "GET") {
        *gets.entry(r.target.clone()).or_default() += 1;
    }
    for (target, count) in &gets {
        let limit = if target.ends_with('/') { 2 } else { 1 };
        assert!(*count <= limit, "{target} fetched {count} times");
    }
    assert!(
        gets.contains_key(&format!("/pods/{pk}/docs/deep/c.md.acl")),
        "ACL asked for beside c.md"
    );
    assert!(requests.iter().all(|r| r.signer == Some(tenant())));
    let ids: std::collections::BTreeSet<&String> = requests
        .iter()
        .filter_map(|r| r.event_id.as_ref())
        .collect();
    assert_eq!(ids.len(), requests.len(), "a fresh event for every request");
    for leftover in fs::read_dir(fx.dir.path()).expect("dir") {
        let name = leftover
            .expect("entry")
            .file_name()
            .to_string_lossy()
            .into_owned();
        assert!(!name.starts_with('.'), "temporary file left behind: {name}");
    }
}

#[test]
fn export_json_report() {
    let fx = Fixture::new();
    let (gate, pk) = populated();
    let archive = fx.path("pod.tar.zst");
    let run = run(
        &fx,
        &gate,
        &["--json", "export", "-o", archive.to_str().expect("utf8")],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let value = run.json();
    assert_eq!(value["archive"], archive.to_str().expect("utf8"));
    assert!(value["manifest"]
        .as_str()
        .expect("manifest")
        .ends_with(".manifest.json"));
    assert_eq!(
        value["archive_sha256"],
        Sha256Digest::of(&fs::read(&archive).expect("archive")).to_hex()
    );
    assert!(value["entries"].as_u64().expect("entries") >= 9);
    assert!(value["acls"]
        .as_array()
        .expect("acls")
        .contains(&json!(format!("/pods/{pk}.acl"))));
    assert_eq!(value["skipped"], json!([]));
}

#[test]
fn hostile_listings_are_not_followed() {
    let fx = Fixture::new();
    let (gate, pk) = populated();
    let other = key(OTHER_SECRET_HEX).public().to_hex();
    let redirect = format!("/pods/{pk}/docs/moved.txt");
    gate.put(&redirect, "text/plain", b"moved");
    gate.with(|st| {
        st.redirects.insert(redirect.clone());
        st.extra_children.insert(
            format!("/pods/{pk}/docs/"),
            vec![
                json!({"@id": format!("/pods/{other}/secret.txt"), "@type": ["ldp:Resource"]}),
                json!({"@id": format!("https://evil.example/pods/{pk}/docs/x.txt")}),
                json!({"@id": format!("/pods/{pk}/docs/../../{other}/secret.txt")}),
                json!({"@id": format!("/pods/{pk}/a.txt")}),
                json!({"@id": "//evil.example/x"}),
            ],
        );
    });
    let archive = fx.path("pod.tar.zst");
    let run = run(
        &fx,
        &gate,
        &["--json", "export", "-o", archive.to_str().expect("utf8")],
    );
    assert_eq!(
        run.code,
        i32::from(exit::EXPORT_INCOMPLETE),
        "stderr: {}",
        run.stderr
    );
    assert!(archive.exists(), "the archive is still written");
    let value = run.json();
    let skipped = value["skipped"].as_array().expect("skipped");
    let reasons: Vec<String> = skipped
        .iter()
        .map(|s| s["reason"].as_str().expect("reason").to_owned())
        .collect();
    assert_eq!(skipped.len(), 6, "{reasons:?}");
    assert!(
        reasons.iter().any(|r| r.contains("another pod")),
        "{reasons:?}"
    );
    assert!(
        reasons.iter().any(|r| r.contains("canonical origin")),
        "{reasons:?}"
    );
    assert!(reasons.iter().any(|r| r.contains(". or ..")), "{reasons:?}");
    assert!(
        reasons.iter().any(|r| r.contains("not under")),
        "{reasons:?}"
    );
    assert!(
        reasons.iter().any(|r| r.contains("another authority")),
        "{reasons:?}"
    );
    assert!(
        reasons.iter().any(|r| r.contains("redirect")),
        "{reasons:?}"
    );
    let requests = gate.take();
    assert!(
        requests
            .iter()
            .all(|r| !r.target.contains(&other) && !r.target.contains("..")),
        "nothing outside the caller's pod was requested"
    );
    assert!(gate.violations().is_empty(), "{:?}", gate.violations());
    let files = unpack(&archive);
    assert!(
        files
            .keys()
            .all(|n| !n.contains(&other) && !n.contains("moved")),
        "{files:?}"
    );
    let manifest: Json =
        serde_json::from_slice(&fs::read(fx.path("pod.tar.zst.manifest.json")).expect("manifest"))
            .expect("json");
    assert_eq!(manifest["skipped"].as_array().expect("skipped").len(), 6);
}

#[test]
fn entries_that_vanish_or_change_during_the_walk_are_reported() {
    let fx = Fixture::new();
    let (gate, pk) = populated();
    gate.with(|st| {
        st.vanish_on_get.insert(format!("/pods/{pk}/docs/b.bin"));
        st.change_after_get.insert(format!("/pods/{pk}/a.txt"));
    });
    let archive = fx.path("pod.tar.zst");
    let run = run(
        &fx,
        &gate,
        &["export", "-o", archive.to_str().expect("utf8")],
    );
    assert_eq!(
        run.code,
        i32::from(exit::EXPORT_INCOMPLETE),
        "stderr: {}",
        run.stderr
    );
    assert!(
        run.stdout
            .contains(&format!("vanished: /pods/{pk}/docs/b.bin")),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains(&format!("changed: /pods/{pk}/a.txt")),
        "{}",
        run.stdout
    );
    assert!(
        run.stderr.contains("the manifest lists them"),
        "{}",
        run.stderr
    );
    let manifest: Json =
        serde_json::from_slice(&fs::read(fx.path("pod.tar.zst.manifest.json")).expect("manifest"))
            .expect("json");
    assert!(manifest["vanished"]
        .as_array()
        .expect("vanished")
        .contains(&json!(format!("/pods/{pk}/docs/b.bin"))));
    let changed: Vec<&str> = manifest["changed"]
        .as_array()
        .expect("changed")
        .iter()
        .map(|c| c["path"].as_str().expect("path"))
        .collect();
    assert!(
        changed.contains(&format!("/pods/{pk}/a.txt").as_str()),
        "{changed:?}"
    );
    assert!(
        changed.contains(&format!("/pods/{pk}/docs/").as_str()),
        "the listing changed: {changed:?}"
    );
}

#[test]
fn an_existing_archive_is_replaced_only_with_force() {
    let fx = Fixture::new();
    let (gate, _pk) = populated();
    let archive = fx.path("pod.tar.zst");
    fs::write(&archive, b"keep me").expect("write");
    let refused = run(
        &fx,
        &gate,
        &["export", "-o", archive.to_str().expect("utf8")],
    );
    assert_eq!(
        refused.code,
        i32::from(exit::FAILURE),
        "stderr: {}",
        refused.stderr
    );
    assert!(
        refused.stderr.contains("pass --force"),
        "{}",
        refused.stderr
    );
    assert_eq!(fs::read(&archive).expect("read"), b"keep me");
    assert!(gate.take().is_empty(), "nothing was sent");

    fs::remove_file(&archive).expect("remove");
    fs::write(fx.path("pod.tar.zst.manifest.json"), b"old").expect("write");
    let refused = run(
        &fx,
        &gate,
        &["export", "-o", archive.to_str().expect("utf8")],
    );
    assert_eq!(
        refused.code,
        i32::from(exit::FAILURE),
        "an existing manifest is kept too"
    );

    let forced = run(
        &fx,
        &gate,
        &["export", "-o", archive.to_str().expect("utf8"), "--force"],
    );
    assert_eq!(forced.code, 0, "stderr: {}", forced.stderr);
    assert!(!unpack(&archive).is_empty());
    assert_ne!(
        fs::read(fx.path("pod.tar.zst.manifest.json")).expect("manifest"),
        b"old"
    );
}

#[test]
fn a_failed_walk_leaves_nothing_behind() {
    let fx = Fixture::new();
    let (gate, pk) = populated();
    gate.force(
        "GET",
        &format!("/pods/{pk}/docs/"),
        503,
        &json!({"error": {"code": "gate_unavailable", "message": "lease expired"}}).to_string(),
    );
    let archive = fx.path("pod.tar.zst");
    let run = run(
        &fx,
        &gate,
        &["export", "-o", archive.to_str().expect("utf8")],
    );
    assert_eq!(
        run.code,
        i32::from(exit::GATE_UNAVAILABLE),
        "stderr: {}",
        run.stderr
    );
    let names: Vec<String> = fs::read_dir(fx.dir.path())
        .expect("dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names.iter().all(|n| !n.contains("pod.tar.zst")),
        "no archive, manifest or temporary file: {names:?}"
    );
}

#[test]
fn export_retries_a_busy_gate_with_fresh_signatures() {
    let fx = Fixture::new();
    let (gate, pk) = populated();
    gate.with(|st| st.busy_next = 2);
    let archive = fx.path("pod.tar.zst");
    let run = run(
        &fx,
        &gate,
        &["export", "-o", archive.to_str().expect("utf8")],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert_eq!(
        run.stderr.matches("the gate is busy (503)").count(),
        2,
        "{}",
        run.stderr
    );
    let files = unpack(&archive);
    assert_eq!(
        files.get(&format!("pods/{pk}/a.txt")).cloned().flatten(),
        Some(b"alpha\n".to_vec())
    );
    assert!(
        gate.violations().is_empty(),
        "no event reused: {:?}",
        gate.violations()
    );
}
