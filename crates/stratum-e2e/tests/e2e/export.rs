//! Scenario 4: owner export against the real gate and pod server (E2.21),
//! including the profile card and ACL `join` writes since Step 3a.

use std::collections::BTreeMap;
use std::io::Read as _;

use sha2::{Digest as _, Sha256};
use stratum_node_core::{profile_acl, profile_card, DidNostr};

use crate::support::{path_str, random_bytes, random_hex16, Stack, Tenant};

/// An ACL giving `owner` full control of `target`, inherited below it when
/// `target` is a container.
fn owner_acl(owner: &Tenant, target: &str, comment: &str) -> Vec<u8> {
    let default = if target.ends_with('/') {
        format!("acl:default <{target}> ;\n")
    } else {
        String::new()
    };
    format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#> .\n\
         # {comment}\n\
         <#owner> a acl:Authorization ;\n\
         acl:agent <{}> ;\n\
         acl:accessTo <{target}> ;\n\
         {default}\
         acl:mode acl:Read, acl:Write, acl:Control .\n",
        owner.did
    )
    .into_bytes()
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// The files and directories in a `.tar.zst` archive.
fn unpack(archive: &[u8]) -> (BTreeMap<String, Vec<u8>>, Vec<String>) {
    let decoder = zstd::stream::read::Decoder::new(archive).expect("zstd");
    let mut tar = tar::Archive::new(decoder);
    let mut files = BTreeMap::new();
    let mut dirs = Vec::new();
    for entry in tar.entries().expect("tar entries") {
        let mut entry = entry.expect("tar entry");
        let path = entry
            .path()
            .expect("entry path")
            .to_string_lossy()
            .into_owned();
        match entry.header().entry_type() {
            tar::EntryType::Directory => dirs.push(path),
            tar::EntryType::Regular => {
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).expect("entry bytes");
                assert!(
                    files.insert(path.clone(), bytes).is_none(),
                    "{path} appears once"
                );
            }
            other => panic!("{path}: unexpected entry type {other:?}"),
        }
    }
    (files, dirs)
}

/// A stores a nested tree with an ACL on a container and one on a
/// resource, B stores other data, and A's export holds every byte A wrote,
/// the ACLs, manifest hashes that match, and nothing of B's.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario, read top to bottom: write, export, check every byte"
)]
fn export_holds_the_owners_bytes_and_nothing_else() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    let b = stack.new_tenant("b");
    stack.admit(&a);
    stack.admit(&b);

    let written: Vec<(String, Vec<u8>)> = vec![
        ("notes/a.txt".to_owned(), b"first note\n".to_vec()),
        ("notes/deep/b.bin".to_owned(), random_bytes(200 * 1024)),
        ("notes/deep/tilde~name.txt".to_owned(), b"tilde\n".to_vec()),
        ("c.md".to_owned(), b"# top level\n".to_vec()),
    ];
    for (path, bytes) in &written {
        stack.put(&a, path, bytes).ok();
    }
    let container_acl = owner_acl(&a, &a.pod("notes/"), "container ACL");
    let resource_acl = owner_acl(&a, &a.pod("notes/a.txt"), "resource ACL");
    for (target, acl) in [("notes/", &container_acl), ("notes/a.txt", &resource_acl)] {
        let file = stack.dirs.work.join(format!("acl-{}", random_hex16()));
        std::fs::write(&file, acl).expect("write acl");
        stack
            .tenant(&a, &["pod", "acl", "put", target, path_str(&file)])
            .ok();
    }
    let marker = format!("B-MARKER-{}", random_hex16());
    stack.put(&b, "secret.txt", marker.as_bytes()).ok();
    stack.put(&b, "notes/a.txt", marker.as_bytes()).ok();

    // How the real pod server lists ACL children: a listing names the ACL
    // files beside its children (`notes.acl` in the root, `a.txt.acl` in
    // `notes/`) as plain children.
    let root_listing = stack.tenant(&a, &["pod", "ls"]).ok();
    let notes_listing = stack.tenant(&a, &["pod", "ls", "notes/"]).ok();
    let root_listed: Vec<&str> = root_listing.stdout.lines().collect();
    let notes_listed: Vec<&str> = notes_listing.stdout.lines().collect();
    for (listed, path, run) in [
        (&root_listed, a.pod("notes/"), &root_listing),
        (&root_listed, a.pod("notes.acl"), &root_listing),
        (&root_listed, a.pod(".acl"), &root_listing),
        (&notes_listed, a.pod("notes/a.txt"), &notes_listing),
        (&notes_listed, a.pod("notes/a.txt.acl"), &notes_listing),
        (&notes_listed, a.pod("notes/deep/"), &notes_listing),
    ] {
        assert!(listed.contains(&path.as_str()), "{path} listed: {run}");
    }

    let archive_path = stack.dirs.work.join("a.tar.zst");
    let run = stack
        .tenant(&a, &["--json", "export", "-o", path_str(&archive_path)])
        .ok();
    let report = run.json();
    let manifest_path = stack.dirs.work.join("a.tar.zst.manifest.json");
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&manifest_path).expect("manifest beside the archive"),
    )
    .expect("manifest JSON");
    let archive = std::fs::read(&archive_path).expect("archive");

    // The manifest names the archive by size and hash.
    assert_eq!(
        manifest["archive"]["sha256"],
        sha256_hex(&archive),
        "{manifest}"
    );
    assert_eq!(manifest["archive"]["size"], archive.len(), "{manifest}");
    assert_eq!(manifest["owner"], a.did.as_str(), "{manifest}");
    for list in ["changed", "skipped"] {
        assert_eq!(manifest[list], serde_json::json!([]), "{list}: {manifest}");
    }

    let (files, dirs) = unpack(&archive);
    let root = format!("pods/{}", a.pk);
    let mut expected: BTreeMap<String, Vec<u8>> = written
        .iter()
        .map(|(path, bytes)| (format!("{root}/{path}"), bytes.clone()))
        .collect();
    // A container's ACL sits beside it (`notes.acl`): the pod server's
    // default layout, and the path `PodPath::acl_path` gives.
    expected.insert(format!("{root}/notes.acl"), container_acl);
    expected.insert(format!("{root}/notes/a.txt.acl"), resource_acl);
    // The two ACLs provisioning wrote, compared with the files on disk.
    for acl in [format!("{root}.acl"), format!("{root}/.acl")] {
        let disk = std::fs::read(stack.dirs.pods.join(&acl)).expect("ACL on disk");
        expected.insert(acl, disk);
    }
    // The profile card and its ACL, which `join` wrote (Step 3a, E3a.11):
    // exactly the standard document and ACL, as stored on disk.
    let owner: DidNostr = a.did.parse().expect("DID");
    for (path, standard) in [
        (format!("{root}/profile/card.jsonld"), profile_card(&owner)),
        (
            format!("{root}/profile/card.jsonld.acl"),
            profile_acl(&owner),
        ),
    ] {
        let disk = std::fs::read(stack.dirs.pods.join(&path)).expect("profile file on disk");
        assert_eq!(
            disk,
            standard.as_bytes(),
            "{path} on disk is the standard text"
        );
        expected.insert(path, disk);
    }
    assert_eq!(
        files.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>(),
        "the archive holds exactly A's files; report {report}"
    );
    for (path, bytes) in &expected {
        assert!(files[path] == *bytes, "{path} unpacks to the bytes written");
    }
    for dir in ["", "notes/", "notes/deep/", "profile/"] {
        let want = format!("{root}/{dir}");
        assert!(
            dirs.iter()
                .any(|d| d == &want || *d == want.trim_end_matches('/')),
            "directory {want} in {dirs:?}"
        );
    }

    // Every manifest entry's size and hash match the archive's bytes.
    let entries = manifest["entries"].as_array().expect("entries");
    let mut hashed = 0;
    for entry in entries {
        let path = entry["archive_path"].as_str().expect("archive_path");
        if let Some(sha) = entry["sha256"].as_str() {
            let bytes = files
                .get(path)
                .unwrap_or_else(|| panic!("{path} is in the archive"));
            assert_eq!(sha, sha256_hex(bytes), "{path}");
            assert_eq!(entry["size"], bytes.len(), "{path}");
            hashed += 1;
        }
    }
    assert_eq!(hashed, files.len(), "every file has a manifest entry");

    let acls: Vec<&str> = manifest["acls"]
        .as_array()
        .expect("acls")
        .iter()
        .map(|acl| acl.as_str().expect("acl path"))
        .collect();
    for acl in [
        a.root_acl(),
        a.pod(".acl"),
        a.pod("notes.acl"),
        a.pod("notes/a.txt.acl"),
        a.pod("profile/card.jsonld.acl"),
    ] {
        assert!(acls.contains(&acl.as_str()), "{acl} recorded in {acls:?}");
    }

    // The manifest records the content type the pod server answers with.
    // For an ACL written as Turtle that is `application/ld+json`: the pod
    // server labels every `.acl` so, whatever its bytes (recorded, not
    // ours to change).
    // The export just read the whole pod as this member, so this read can
    // meet the member's own rate limit (10 a second): wait it out, since
    // the limit is not what this test is about.
    let mut raw = stack.signed(&a, "GET", &a.root_acl(), None);
    for _ in 0..20 {
        if raw.status != 429 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        raw = stack.signed(&a, "GET", &a.root_acl(), None);
    }
    assert_eq!(raw.status, 200, "{}", raw.text());
    let root_entry = entries
        .iter()
        .find(|entry| entry["path"] == a.root_acl().as_str())
        .expect("root ACL entry");
    assert_eq!(
        root_entry["content_type"].as_str(),
        raw.header("content-type"),
        "{root_entry}"
    );
    assert_eq!(root_entry["content_type"], "application/ld+json");
    assert!(raw.body.starts_with(b"@prefix acl:"), "Turtle bytes");
    // The card is recorded as the JSON-LD the client stored it as, the one
    // content type the gate serves unsigned.
    let card_entry = entries
        .iter()
        .find(|entry| entry["path"] == a.pod("profile/card.jsonld").as_str())
        .unwrap_or_else(|| panic!("profile card entry in {manifest}"));
    assert_eq!(
        card_entry["content_type"], "application/ld+json",
        "{card_entry}"
    );

    // Nothing of B's: no path, no byte.
    let manifest_text = String::from_utf8(std::fs::read(&manifest_path).expect("manifest"))
        .expect("UTF-8 manifest");
    assert!(!manifest_text.contains(&b.pk), "no B path in the manifest");
    for (path, bytes) in &files {
        assert!(!path.contains(&b.pk), "{path} is not B's");
        assert!(
            !bytes
                .windows(marker.len())
                .any(|window| window == marker.as_bytes()),
            "{path} holds none of B's bytes"
        );
    }
}
