//! Step 5b, vault sync: end-to-end scenarios against the real binaries, the
//! real gate and the real pod server. The rows are VS1 to VS23 in
//! `docs/expectations/step-5.md`.

use crate::support::Stack;

/// The content type the vault writes.
const OCTET: &str = "application/octet-stream";

/// VS4 (the first proof): the real pod server, through the real gate,
/// enforces the conditions the vault relies on. A stale `If-Match` on `PUT`
/// and on `DELETE` is 412 and leaves the resource unchanged, `If-None-Match:
/// *` on an existing resource is 412, and a `PUT` to a path whose
/// containers do not exist creates them and answers with an entity tag.
#[test]
fn vs4_the_real_pod_enforces_conditional_writes_through_the_gate() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    let target = a.pod("vault/main/blobs/0123");

    // Create with If-None-Match: * under containers that do not exist yet.
    let created = stack.signed_as_with(
        &a,
        "PUT",
        &target,
        Some((b"one", OCTET)),
        &[("If-None-Match", "*")],
    );
    assert_eq!(created.status, 201, "{}", created.text());
    let etag = created
        .header("etag")
        .expect("PUT answers an ETag")
        .to_owned();

    // A second create-only write is refused and changes nothing.
    let again = stack.signed_as_with(
        &a,
        "PUT",
        &target,
        Some((b"two", OCTET)),
        &[("If-None-Match", "*")],
    );
    assert_eq!(again.status, 412, "{}", again.text());

    // A stale If-Match on PUT is refused and changes nothing.
    let stale = "\"stale-etag\"";
    let put = stack.signed_as_with(
        &a,
        "PUT",
        &target,
        Some((b"three", OCTET)),
        &[("If-Match", stale)],
    );
    assert_eq!(put.status, 412, "{}", put.text());

    // A stale If-Match on DELETE is refused and changes nothing.
    let delete = stack.signed_as_with(&a, "DELETE", &target, None, &[("If-Match", stale)]);
    assert_eq!(delete.status, 412, "{}", delete.text());

    let read = stack.signed_as(&a, "GET", &target, None);
    assert_eq!(read.status, 200);
    assert_eq!(read.body, b"one", "the resource is unchanged");
    assert_eq!(read.header("etag"), Some(etag.as_str()), "same tag");

    // The right tag is accepted: update, then delete.
    let updated = stack.signed_as_with(
        &a,
        "PUT",
        &target,
        Some((b"four", OCTET)),
        &[("If-Match", &etag)],
    );
    assert!(
        (200..300).contains(&updated.status),
        "{} {}",
        updated.status,
        updated.text()
    );
    let new_tag = updated
        .header("etag")
        .expect("update answers an ETag")
        .to_owned();
    assert_ne!(new_tag, etag, "a new body has a new tag");
    let gone = stack.signed_as_with(&a, "DELETE", &target, None, &[("If-Match", &new_tag)]);
    assert!((200..300).contains(&gone.status), "{}", gone.text());
    assert_eq!(stack.signed_as(&a, "GET", &target, None).status, 404);
}

// ---------------------------------------------------------------------------
// The client against the real node: `stratum vault …` signed by real keys,
// through the real gate, to the real pod server.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::support::binaries::binaries;
use crate::support::stack::Run;
use crate::support::{path_str, write_file, Tenant, Upstream, ORIGIN};

/// Exit status of `vault …` when something needs a look.
const ATTENTION: i32 = 69;

/// Exit status of `precondition_failed`.
const PRECONDITION: i32 = 31;

/// A new empty folder, standing for one device's copy of a vault.
fn device(stack: &Stack, name: &str) -> PathBuf {
    let dir = stack.dirs.work.join(name);
    std::fs::create_dir_all(&dir).expect("device folder");
    dir
}

fn put_note(dir: &Path, rel: &str, bytes: &[u8]) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("folders");
    write_file(&path, bytes);
}

fn vault(stack: &Stack, who: &Tenant, command: &str, dir: &Path) -> Run {
    stack.tenant(who, &["vault", command, path_str(dir)])
}

/// Every file under `dir` outside the state folder, by relative path.
fn notes(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).expect("read dir") {
            let entry = entry.expect("entry");
            let path = entry.path();
            if entry.file_name() == ".stratum-vault" {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path.strip_prefix(root).expect("under root");
                out.insert(
                    rel.to_str().expect("utf-8").to_owned(),
                    std::fs::read(&path).expect("read"),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// VS1, VS13: two members with the same note names see only their own; each
/// member's key reads and writes only their own vault.
#[test]
fn vs1_vs13_two_members_with_the_same_note_names_see_only_their_own() {
    let stack = Stack::fresh(&[]);
    let (a, b) = (stack.new_tenant("a"), stack.new_tenant("b"));
    stack.admit(&a);
    stack.admit(&b);
    let (a1, b1) = (device(&stack, "a1"), device(&stack, "b1"));
    for (dir, who) in [(&a1, "A"), (&b1, "B")] {
        put_note(dir, "Daily/Today.md", format!("{who}'s daily").as_bytes());
        put_note(dir, "Ideas.md", format!("{who}'s ideas").as_bytes());
    }
    vault(&stack, &a, "push", &a1).ok();
    vault(&stack, &b, "push", &b1).ok();

    let (a2, b2) = (device(&stack, "a2"), device(&stack, "b2"));
    vault(&stack, &a, "pull", &a2).ok();
    vault(&stack, &b, "pull", &b2).ok();
    assert_eq!(notes(&a2), notes(&a1));
    assert_eq!(notes(&b2), notes(&b1));
    assert_eq!(notes(&a2)["Ideas.md"], b"A's ideas");
    assert_eq!(notes(&b2)["Ideas.md"], b"B's ideas");

    // The member's key reads nothing of the other's vault through the pod
    // commands either.
    let manifest = format!("/pods/{}/vault/main/manifest.json", a.pk);
    let run = stack.tenant(&b, &["pod", "get", &manifest]);
    assert_eq!(run.code, 12, "{run}");
}

/// VS14: another member's key cannot write the vault: the pod's own access
/// control refuses a manifest or a blob written by anyone else, and the
/// owner's revision is unchanged.
#[test]
fn vs14_another_members_key_cannot_write_the_vault() {
    let stack = Stack::fresh(&[]);
    let (a, b) = (stack.new_tenant("a"), stack.new_tenant("b"));
    stack.admit(&a);
    stack.admit(&b);
    let a1 = device(&stack, "a1");
    put_note(&a1, "Ideas.md", b"A's ideas");
    vault(&stack, &a, "push", &a1).ok();
    let manifest_path = a.pod("vault/main/manifest.json");
    let before = stack.signed_as(&a, "GET", &manifest_path, None);
    assert_eq!(before.status, 200);

    let evil =
        b"{\"format\":\"stratum-vault-manifest/1\",\"vault\":\"main\",\"revision\":9,\"files\":[]}";
    let blob = a.pod(&format!("vault/main/blobs/{}", "0".repeat(64)));
    for (method, target, body, extra) in [
        (
            "PUT",
            manifest_path.as_str(),
            Some(&evil[..]),
            vec![("If-None-Match", "*")],
        ),
        ("PUT", manifest_path.as_str(), Some(&evil[..]), vec![]),
        (
            "PUT",
            blob.as_str(),
            Some(&b"x"[..]),
            vec![("If-None-Match", "*")],
        ),
        ("DELETE", manifest_path.as_str(), None, vec![]),
    ] {
        let response =
            stack.signed_as_with(&b, method, target, body.map(|bytes| (bytes, OCTET)), &extra);
        assert!(
            matches!(response.status, 401 | 403 | 404),
            "{method} {target}: {} {}",
            response.status,
            response.text()
        );
    }
    let after = stack.signed_as(&a, "GET", &manifest_path, None);
    assert_eq!(after.body, before.body, "the owner's manifest is unchanged");
    assert_eq!(after.header("etag"), before.header("etag"));
    let a2 = device(&stack, "a2");
    vault(&stack, &a, "pull", &a2).ok();
    assert_eq!(notes(&a2), notes(&a1));
}

/// VS3: real names reach another device unchanged, through the real pod.
#[test]
fn vs3_awkward_names_reach_a_second_folder_unchanged() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    let (d1, d2) = (device(&stack, "d1"), device(&stack, "d2"));
    let long = format!("{}.md", "n".repeat(250));
    let deep = format!("{}/leaf.md", ["deep"; 12].join("/"));
    let names = [
        "Daily/2026-12-14 Café.md",
        "100% done #1.md",
        "UPPER lower.MD",
        "x.acl",
        "x.meta",
        ".hidden",
        "日本語/ノート.md",
        long.as_str(),
        deep.as_str(),
    ];
    for (i, name) in names.iter().enumerate() {
        put_note(&d1, name, format!("body {i}").as_bytes());
    }
    vault(&stack, &a, "push", &d1).ok();
    vault(&stack, &a, "pull", &d2).ok();
    assert_eq!(notes(&d1), notes(&d2));
    assert_eq!(notes(&d2).len(), names.len());
    // The pod holds names it accepts: the container lists only hex blobs and
    // the manifest.
    let listing = stack.tenant(&a, &["pod", "ls", "vault/main/blobs/"]).ok();
    for line in listing.stdout.lines().filter(|l| l.contains("/blobs/")) {
        let leaf = line.rsplit('/').next().expect("leaf");
        assert_eq!(leaf.len(), 64, "{line}");
    }
}

/// VS8: a second device that is behind is refused by the client before any
/// write (the pod's own refusal of a stale `If-Match` is VS4's first test),
/// and publishes nothing.
#[test]
fn vs8_a_push_from_a_device_that_is_behind_is_refused_by_the_client() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    let (d1, d2) = (device(&stack, "d1"), device(&stack, "d2"));
    put_note(&d1, "n.md", b"one");
    vault(&stack, &a, "push", &d1).ok();
    vault(&stack, &a, "pull", &d2).ok();
    put_note(&d1, "n.md", b"two");
    vault(&stack, &a, "push", &d1).ok();
    put_note(&d2, "n.md", b"three");
    let refused = vault(&stack, &a, "push", &d2);
    assert_eq!(refused.code, PRECONDITION, "{refused}");
    let d3 = device(&stack, "d3");
    vault(&stack, &a, "pull", &d3).ok();
    assert_eq!(
        notes(&d3)["n.md"],
        b"two",
        "d2's refused push published nothing"
    );
}

/// VS9: an offline conflict keeps both versions, in both places.
#[test]
fn vs9_an_offline_conflict_keeps_both_versions_in_both_places() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    let (d1, d2) = (device(&stack, "d1"), device(&stack, "d2"));
    put_note(&d1, "Plan.md", b"base");
    vault(&stack, &a, "push", &d1).ok();
    vault(&stack, &a, "pull", &d2).ok();
    put_note(&d1, "Plan.md", b"edited on d1");
    put_note(&d2, "Plan.md", b"edited on d2");
    vault(&stack, &a, "push", &d1).ok();
    let pull = vault(&stack, &a, "pull", &d2);
    assert_eq!(pull.code, ATTENTION, "{pull}");
    assert!(pull.stderr.contains("CONFLICT Plan.md"), "{pull}");
    let local = notes(&d2);
    assert_eq!(local["Plan.md"], b"edited on d1");
    let saved: Vec<_> = local.keys().filter(|k| k.contains(".conflict-")).collect();
    assert_eq!(saved.len(), 1, "{local:?}");
    assert_eq!(local[saved[0].as_str()], b"edited on d2");
    vault(&stack, &a, "push", &d2).ok();
    vault(&stack, &a, "pull", &d1).ok();
    assert_eq!(notes(&d1), notes(&d2));
    assert_eq!(
        notes(&d1).len(),
        2,
        "both versions are on both devices and in the pod"
    );
}

/// VS12: a delete and a rename made offline survive a reconnect.
#[test]
fn vs12_a_delete_and_a_rename_survive_a_reconnect() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    let (d1, d2) = (device(&stack, "d1"), device(&stack, "d2"));
    for n in ["delete me.md", "rename me.md", "b edits me.md", "stay.md"] {
        put_note(&d1, n, n.as_bytes());
    }
    vault(&stack, &a, "push", &d1).ok();
    vault(&stack, &a, "pull", &d2).ok();
    // d1, offline.
    std::fs::remove_file(d1.join("delete me.md")).expect("rm");
    std::fs::rename(d1.join("rename me.md"), d1.join("Renamed note.md")).expect("mv");
    // d2 edits a third and pushes meanwhile.
    put_note(&d2, "b edits me.md", b"edited on d2");
    vault(&stack, &a, "push", &d2).ok();
    // d1 reconnects.
    vault(&stack, &a, "sync", &d1).ok();
    vault(&stack, &a, "sync", &d2).ok();
    let want: Vec<_> = ["Renamed note.md", "b edits me.md", "stay.md"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    assert_eq!(notes(&d1).keys().cloned().collect::<Vec<_>>(), want);
    assert_eq!(notes(&d1), notes(&d2));
    assert_eq!(notes(&d1)["b edits me.md"], b"edited on d2");
}

/// VS21: a note deleted from the vault leaves the pod, and the current
/// revision stays readable by a fresh device.
#[test]
fn vs21_a_deleted_note_leaves_the_pod_and_the_current_revision_stays_readable() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    let (d1, d2) = (device(&stack, "d1"), device(&stack, "d2"));
    put_note(&d1, "secret.md", b"to be deleted");
    put_note(&d1, "keep.md", b"keep");
    vault(&stack, &a, "push", &d1).ok();
    let digest = stratum_node_core::Sha256Digest::of(b"to be deleted").to_hex();
    let blob = a.pod(&format!("vault/main/blobs/{digest}"));
    assert_eq!(stack.signed_as(&a, "GET", &blob, None).status, 200);
    std::fs::remove_file(d1.join("secret.md")).expect("rm");
    vault(&stack, &a, "push", &d1).ok();
    assert_eq!(
        stack.signed_as(&a, "GET", &blob, None).status,
        404,
        "the deleted note's bytes are gone from the pod"
    );
    vault(&stack, &a, "pull", &d2).ok();
    assert_eq!(notes(&d2).keys().collect::<Vec<_>>(), ["keep.md"]);
}

/// VS6: a push killed before the manifest is written leaves the last
/// complete revision in the pod, and running it again finishes the job.
#[test]
fn vs6_a_push_killed_before_the_manifest_leaves_the_last_revision() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    let (d1, d2) = (device(&stack, "d1"), device(&stack, "d2"));
    put_note(&d1, "first.md", b"revision one");
    vault(&stack, &a, "push", &d1).ok();
    // Many new notes: the client paces its requests, so the push takes long
    // enough to be cut part way.
    for i in 0..120 {
        put_note(
            &d1,
            &format!("bulk/note {i:03}.md"),
            format!("note {i}").as_bytes(),
        );
    }
    let connect = stack.gate().to_string();
    let mut child = Command::new(&binaries().stratum)
        .args([
            "--key-file",
            path_str(&a.key),
            "vault",
            "push",
            path_str(&d1),
            "--origin",
            ORIGIN,
            "--connect",
            &connect,
        ])
        .env_remove("STRATUM_URL")
        .env_remove("STRATUM_KEY_FILE")
        .spawn()
        .expect("spawn");
    std::thread::sleep(Duration::from_secs(4));
    assert!(child.try_wait().expect("wait").is_none(), "still running");
    child.kill().expect("kill");
    child.wait().expect("reap");

    // A reader sees revision one, complete.
    vault(&stack, &a, "pull", &d2).ok();
    assert_eq!(notes(&d2).keys().collect::<Vec<_>>(), ["first.md"]);
    // The push is resumable.
    vault(&stack, &a, "push", &d1).ok();
    let d3 = device(&stack, "d3");
    vault(&stack, &a, "pull", &d3).ok();
    assert_eq!(notes(&d3), notes(&d1));
    assert_eq!(notes(&d3).len(), 121);
}

/// VS4: every `PUT` the client sends the pod, as the pod sees it after the
/// gate, carries `If-None-Match: *` or `If-Match`, and every `DELETE` carries
/// `If-Match`. A recording proxy sits between the gate and the real pod.
#[test]
fn vs4_every_write_the_client_sends_carries_a_precondition() {
    let stack = Stack::fresh_with(Upstream::Recorded, &[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    let d1 = device(&stack, "d1");
    let mark = stack.recorder().upstream_bytes();
    put_note(&d1, "a.md", b"first version");
    put_note(&d1, "b.md", b"second note");
    vault(&stack, &a, "push", &d1).ok();
    put_note(&d1, "a.md", b"first version, edited");
    std::fs::remove_file(d1.join("b.md")).expect("rm");
    vault(&stack, &a, "push", &d1).ok();
    let sent = stack.recorder().upstream_since(mark);

    // A request body runs straight into the next request on the recording, so
    // each write is found by its request line and read to the end of its head.
    let mut writes: Vec<(String, Vec<String>)> = Vec::new();
    let starts: Vec<usize> = ["PUT /pods/", "DELETE /pods/"]
        .iter()
        .flat_map(|prefix| sent.match_indices(prefix).map(|(at, _)| at))
        .collect();
    for at in starts {
        let rest = &sent[at..];
        let head = rest.split("\r\n\r\n").next().expect("head");
        let mut lines = head.split("\r\n");
        let request = lines.next().expect("request line").to_owned();
        writes.push((request, lines.map(str::to_ascii_lowercase).collect()));
    }
    let puts: Vec<_> = writes
        .iter()
        .filter(|(l, _)| l.starts_with("PUT "))
        .collect();
    let deletes: Vec<_> = writes
        .iter()
        .filter(|(l, _)| l.starts_with("DELETE "))
        .collect();
    assert!(
        puts.len() >= 5,
        "two blobs, a manifest, a blob, a manifest: {puts:?}"
    );
    assert!(!deletes.is_empty(), "the superseded blobs were deleted");
    for (line, headers) in &puts {
        let conditional = headers
            .iter()
            .any(|h| h == "if-none-match: *" || h.starts_with("if-match: "));
        assert!(conditional, "an unconditional write: {line} {headers:?}");
    }
    for (line, headers) in &deletes {
        assert!(
            headers.iter().any(|h| h.starts_with("if-match: ")),
            "an unconditional delete: {line} {headers:?}"
        );
    }
    let manifest_puts: Vec<_> = puts
        .iter()
        .filter(|(l, _)| l.contains("/manifest.json"))
        .collect();
    assert_eq!(manifest_puts.len(), 2);
    assert!(manifest_puts[0].1.iter().any(|h| h == "if-none-match: *"));
    assert!(manifest_puts[1]
        .1
        .iter()
        .any(|h| h.starts_with("if-match: ")));
}

/// VS26: a blob that is gone from the pod makes `pull` refuse the revision
/// and change nothing; `vault repair` from a device that holds the bytes
/// writes it again, through the real pod.
#[test]
fn vs26_a_missing_blob_is_reported_and_repaired() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    let (d1, d2) = (device(&stack, "d1"), device(&stack, "d2"));
    put_note(&d1, "one.md", b"first note");
    put_note(&d1, "two.md", b"second note");
    vault(&stack, &a, "push", &d1).ok();
    let digest = stratum_node_core::Sha256Digest::of(b"second note").to_hex();
    let blob = format!("vault/main/blobs/{digest}");
    stack.tenant(&a, &["pod", "rm", &blob, "--yes"]).ok();

    let pull = vault(&stack, &a, "pull", &d2);
    assert_ne!(pull.code, 0, "{pull}");
    assert!(pull.stderr.contains("incomplete"), "{pull}");
    assert!(pull.stderr.contains("vault repair"), "{pull}");
    assert!(notes(&d2).is_empty(), "nothing was applied");

    // A device without the bytes cannot repair it.
    let none = vault(&stack, &a, "repair", &d2);
    assert_eq!(none.code, ATTENTION, "{none}");
    let fixed = vault(&stack, &a, "repair", &d1);
    assert_eq!(fixed.code, 0, "{fixed}");
    vault(&stack, &a, "pull", &d2).ok();
    assert_eq!(notes(&d2), notes(&d1));
}
