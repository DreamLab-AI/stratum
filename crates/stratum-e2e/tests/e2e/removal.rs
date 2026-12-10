//! Step 3a: archive, removal, purge and re-admission against the real
//! binaries (E3a.16, E3a.17, E3a.18, E3a.19, E3a.20).

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use stratum_node_core::{profile_card, DidNostr};

use crate::support::offline::{
    identity_file, pod_entries, pod_files, pod_hash, pq_identity, purge, stratumd,
};
use crate::support::{
    eventually, exit, now_secs, path_str, random_bytes, wait_for_purge, write_file, Stack, Tenant,
    GRACE_ZERO,
};

/// Every regular file in a decrypted `.tar.zst` archive, by path.
fn unpack(plain: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let decoder = zstd::stream::read::Decoder::new(plain).expect("zstd");
    let mut tar = tar::Archive::new(decoder);
    let mut files = BTreeMap::new();
    for entry in tar.entries().expect("tar entries") {
        let mut entry = entry.expect("tar entry");
        let path = entry
            .path()
            .expect("entry path")
            .to_string_lossy()
            .into_owned();
        match entry.header().entry_type() {
            tar::EntryType::Directory => {}
            tar::EntryType::Regular => {
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).expect("entry bytes");
                assert!(files.insert(path.clone(), bytes).is_none(), "{path} once");
            }
            other => panic!("{path}: unexpected entry type {other:?}"),
        }
    }
    files
}

/// Decrypts `ciphertext` with the post-quantum `identity`.
fn decrypt(ciphertext: &[u8], identity: &str) -> Vec<u8> {
    let identity: age::pq::Identity = identity.parse().expect("age identity");
    let decryptor = age::Decryptor::new_buffered(ciphertext).expect("age header");
    let mut reader = decryptor
        .decrypt(std::iter::once::<&dyn age::Identity>(&identity))
        .expect("decrypt the archive");
    let mut plain = Vec::new();
    reader.read_to_end(&mut plain).expect("whole stream");
    plain
}

/// The regular files of `pk`'s pod on disk, by path relative to the pod
/// data root.
fn files_on_disk(pods: &Path, pk: &str) -> BTreeMap<String, Vec<u8>> {
    pod_files(pods, pk)
        .into_iter()
        .filter(|(path, _)| !path.ends_with('/'))
        .collect()
}

/// How long after the `archive` command returns a held write may still be
/// answered: the gate's next directory answer reopens writes.
const REOPEN_SLACK: Duration = Duration::from_secs(2);

/// What one write of the loop got.
#[derive(Debug, Clone)]
struct Outcome {
    status: u16,
    retry_after: bool,
    at: Instant,
}

/// E3a.16: an archive is refused until the member is suspended; once the
/// suspension is enforced it pauses writes (another tenant's write is held
/// with 503 and `Retry-After`), writes one directory whose decrypted tar
/// holds exactly the bytes the tenant wrote, and `verify-archive` accepts
/// it.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario, read top to bottom: write, archive under traffic, unpack, verify"
)]
fn e3a_16_archive_holds_exactly_what_the_tenant_wrote() {
    let (identity, recipient) = pq_identity();
    let recipients = format!("backup.age_recipients={recipient}");
    let stack = Stack::fresh(&[&recipients]);
    let a = stack.new_tenant("a");
    let b = stack.new_tenant("b");
    stack.admit(&a);
    stack.admit(&b);
    let mut written: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    written.insert("notes/n.txt".to_owned(), b"a note\n".to_vec());
    written.insert("deep/x/y.bin".to_owned(), random_bytes(100 * 1024));
    // Incompressible bulk, so the pause lasts long enough to meet A's loop.
    for n in 0..3 {
        written.insert(format!("bulk/{n}.bin"), random_bytes(12 * 1024 * 1024));
    }
    for (path, bytes) in &written {
        stack.put(&b, path, bytes).ok();
    }
    stack.put(&a, "a.txt", b"A's").ok();

    let early = stack
        .member_action("archive", &b.did, &[])
        .code(exit::CONFLICT);
    assert!(early.text().contains("conflict"), "{early}");

    stack.suspend(&b.did);
    stack.wait_gate_untainted();
    let stop = AtomicBool::new(false);
    let log: Mutex<Vec<Outcome>> = Mutex::new(Vec::new());
    let (run, begun, ended) = thread::scope(|scope| {
        let looper = scope.spawn(|| {
            let mut n = 0u32;
            while !stop.load(Ordering::Relaxed) {
                n += 1;
                let body = format!("write {n}");
                let response = stack.signed_as(
                    &a,
                    "PUT",
                    &a.pod(&format!("loop/{n}.txt")),
                    Some((body.as_bytes(), "text/plain")),
                );
                log.lock().expect("log").push(Outcome {
                    status: response.status,
                    retry_after: response.header("retry-after").is_some(),
                    at: Instant::now(),
                });
                // Under the gate's ten requests a second for one member:
                // a held write answers at once, and an unpaced loop then
                // meets 429 on a fast machine.
                thread::sleep(Duration::from_millis(125));
            }
        });
        thread::sleep(Duration::from_millis(300));
        let begun = Instant::now();
        let run = stack.member_action("archive", &b.did, &[]);
        let ended = Instant::now();
        let after = Instant::now();
        eventually(
            "A's writes to succeed again",
            Duration::from_secs(30),
            || {
                let log = log.lock().expect("log");
                (log.iter()
                    .filter(|o| o.at > after && o.status == 201)
                    .count()
                    >= 3)
                    .then_some(())
            },
        );
        stop.store(true, Ordering::Relaxed);
        looper.join().expect("write loop");
        (run, begun, ended)
    });
    let run = run.ok();
    let outcomes = log.lock().expect("log").clone();
    assert!(
        outcomes.iter().any(|o| o.status == 503),
        "A's write loop met the pause: archive took {:?}, {} writes",
        ended - begun,
        outcomes.len()
    );
    for outcome in &outcomes {
        assert!(
            outcome.status == 201 || outcome.status == 503,
            "A's write is created or held: {outcome:?}"
        );
        if outcome.status == 503 {
            assert!(outcome.retry_after, "Retry-After: {outcome:?}");
            // Held only while the archive runs. An answer is stamped when
            // it is received, and the gate learns that writes are open
            // again by long poll after the controller resumes them, so a
            // held write may be logged just after the client returned.
            assert!(
                outcome.at >= begun && outcome.at <= ended + REOPEN_SLACK,
                "held outside the archive: {} ms after it began, archive took {} ms",
                (outcome.at - begun).as_millis(),
                (ended - begun).as_millis()
            );
        }
    }

    let report = run.json();
    let directory = Path::new(report["directory"].as_str().expect("directory")).to_owned();
    let mut listing: Vec<String> = std::fs::read_dir(&directory)
        .expect("archive directory")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    listing.sort();
    assert_eq!(listing, ["manifest.json", "pod.tar.zst.age"], "{run}");

    let ciphertext = std::fs::read(directory.join("pod.tar.zst.age")).expect("ciphertext");
    let files = unpack(&decrypt(&ciphertext, &identity));
    let on_disk = files_on_disk(&stack.dirs.pods, &b.pk);
    assert_eq!(
        files.keys().collect::<Vec<_>>(),
        on_disk.keys().collect::<Vec<_>>(),
        "the archive holds exactly B's pod data"
    );
    for (path, bytes) in &on_disk {
        assert!(files[path] == *bytes, "{path} unpacks to the bytes on disk");
    }
    for (path, bytes) in &written {
        let key = format!("pods/{}/{path}", b.pk);
        assert!(
            files.get(&key).is_some_and(|got| got == bytes),
            "{key} unpacks to the bytes B wrote"
        );
    }
    assert!(
        files.keys().all(|path| !path.contains(&a.pk)),
        "nothing of A's"
    );
    let unpacked: usize = files.values().map(Vec::len).sum();
    assert_eq!(report["bytes"], unpacked, "{run}");

    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(directory.join("manifest.json")).expect("manifest"))
            .expect("manifest event");
    let content: serde_json::Value =
        serde_json::from_str(manifest["content"].as_str().expect("content")).expect("content");
    assert_eq!(content["member"], b.did.as_str(), "{content}");
    assert_eq!(content["generation"], 1, "{content}");
    assert_eq!(content["entries"], report["entries"], "{content}");
    assert_eq!(content["bytes"], report["bytes"], "{content}");
    assert_eq!(content["archive"]["size"], ciphertext.len(), "{content}");
    assert_eq!(
        manifest["id"], report["manifest"],
        "the reference is the event"
    );

    let identity_path = identity_file(&stack.dirs.work, &identity);
    let verify = stratumd(&[
        "verify-archive",
        "--archive",
        path_str(&directory),
        "--identity-file",
        path_str(&identity_path),
        "--expect-node-did",
        &stack.node_did,
        "--member",
        &b.did,
    ])
    .ok();
    let other = stratumd(&[
        "verify-archive",
        "--archive",
        path_str(&directory),
        "--identity-file",
        path_str(&identity_path),
        "--expect-node-did",
        &stack.node_did,
        "--member",
        &a.did,
    ])
    .refused();
    assert!(!other.text().is_empty(), "{verify}\n{other}");
    assert_eq!(stack.show(&b.did)["archive"], report["manifest"]);
}

/// E3a.17: `remove` is refused from `active` and, with an archive required,
/// without one taken during this suspension (archive, resume, write,
/// suspend, remove is refused). A waiver is recorded; an archive is cited.
/// A removed key is 403 as requester, 404 as owner, frees its slot and
/// keeps its data on disk.
#[test]
fn e3a_17_remove_needs_an_archive_or_a_waiver() {
    let (_identity, recipient) = pq_identity();
    let recipients = format!("backup.age_recipients={recipient}");
    let stack = Stack::fresh(&[&recipients, "membership.max_tenants=3"]);
    let a = stack.new_tenant("a");
    let b = stack.new_tenant("b");
    let c = stack.new_tenant("c");
    stack.admit(&a);
    stack.admit(&b);
    stack.admit(&c);
    stack.put(&b, "b.txt", b"B's").ok();
    stack.put(&c, "c.txt", b"C's").ok();

    let active = stack
        .member_action("remove", &b.did, &[])
        .code(exit::CONFLICT);
    assert!(active.text().contains("conflict"), "{active}");

    // A suspended member still holds a slot.
    stack.suspend(&b.did);
    let d = stack.new_tenant("d");
    let invitation_d = stack.invite(&d);
    let full = stack.join(&d, &invitation_d, &[]).code(23);
    assert!(full.text().contains("capacity_exhausted"), "{full}");

    let needs = stack
        .member_action("remove", &b.did, &[])
        .code(exit::ARCHIVE_REQUIRED);
    assert!(needs.text().contains("archive_required"), "{needs}");

    // An archive from an earlier suspension does not count.
    stack.wait_gate_untainted();
    let archived = stack.member_action("archive", &b.did, &[]).ok();
    let first_archive = archived.json()["manifest"].clone();
    assert_eq!(stack.resume(&b.did), "active");
    stack
        .put(&b, "after-archive.txt", b"written after the archive")
        .ok();
    stack.suspend(&b.did);
    let stale = stack
        .member_action("remove", &b.did, &[])
        .code(exit::ARCHIVE_REQUIRED);
    assert!(stale.text().contains("archive_required"), "{stale}");
    assert!(
        stack.show(&b.did)["archive"].is_null(),
        "the claim was discarded"
    );

    let waived = stack
        .member_action("remove", &b.did, &["--no-archive"])
        .ok();
    let json = waived.json();
    assert_eq!(json["state"], "removed", "{waived}");
    assert_eq!(json["archive"], "waived", "{waived}");
    assert_eq!(json["archive_waived"], true, "{waived}");
    assert!(
        json["grants_notice"]
            .as_str()
            .is_some_and(|n| !n.is_empty()),
        "the grants notice is printed: {waived}"
    );
    let purge_not_before = json["purge_not_before"].as_u64().expect("purge_not_before");
    assert!(
        purge_not_before >= now_secs() + 100,
        "at least the 120 s floor: {waived}"
    );
    let view = stack.show(&b.did);
    assert_eq!(view["state"], "removed", "{view}");
    assert_eq!(view["purge_not_before"], purge_not_before, "{view}");
    assert_ne!(view["archive"], first_archive, "{view}");

    // C: suspended, archived in this suspension, removed citing it.
    stack.suspend(&c.did);
    let archived = stack.member_action("archive", &c.did, &[]).ok();
    let reference = archived.json()["manifest"].clone();
    let cited = stack.member_action("remove", &c.did, &[]).ok();
    assert_eq!(cited.json()["archive"], reference, "{cited}");
    assert_eq!(cited.json()["archive_waived"], false, "{cited}");

    // A removed key: 403 as requester, 404 as owner, slot freed, data kept.
    let as_requester = stack.signed_as(&b, "GET", &b.pod("b.txt"), None);
    assert_eq!(as_requester.status, 403, "{}", as_requester.text());
    assert_eq!(as_requester.code().as_deref(), Some("forbidden"));
    let as_owner = stack.signed_as(&a, "GET", &b.pod("b.txt"), None);
    assert_eq!(as_owner.status, 404, "{}", as_owner.text());
    let stranger = stack.new_tenant("stranger");
    let never = stack.signed_as(&a, "GET", &stranger.pod("b.txt"), None);
    assert_eq!(
        as_owner.headers, never.headers,
        "the same 404 as a stranger's pod"
    );
    assert_eq!(as_owner.body, never.body);
    assert_eq!(stack.members()["used"], 1, "{}", stack.members());
    let run = stack.join(&d, &invitation_d, &[]).ok();
    assert_eq!(run.json()["state"], "active", "{run}");
    for tenant in [&b, &c] {
        assert!(
            stack
                .dirs
                .pods
                .join(format!("pods/{}/{}.txt", tenant.pk, tenant.name))
                .exists(),
            "{}'s data stays on disk",
            tenant.name
        );
    }
}

/// The generation `member show` reports for `tenant`.
fn generation(stack: &Stack, tenant: &Tenant) -> u64 {
    stack.show(&tenant.did)["generation"]
        .as_u64()
        .expect("generation")
}

/// Joins a departed `tenant` again with `invitation` through the real
/// client, which redeems it: the tenant ends `active`.
fn rejoin(stack: &Stack, tenant: &Tenant, invitation: &str) {
    let run = stack.join(tenant, invitation, &[]).ok();
    let json = run.json();
    assert_eq!(json["state"], "active", "{run}");
    assert_eq!(json["redeemed"], true, "the client redeemed: {run}");
}

/// Asserts that redeeming `invitation` as `tenant` is refused 403
/// `invitation_refused`.
#[track_caller]
fn assert_refused_invitation(stack: &Stack, tenant: &Tenant, invitation: &str, what: &str) {
    let response = stack.redeem_raw(tenant, invitation);
    assert_eq!(response.status, 403, "{what}: {}", response.text());
    assert_eq!(
        response.code().as_deref(),
        Some("invitation_refused"),
        "{what}"
    );
}

/// E3a.18 and E3a.20 on one node, so the 120 s grace is waited out once.
///
/// E3a.18: purge is refused while `serve` holds the state lock, for an
/// active member and inside the grace; after the grace it prints the
/// waiver first and deletes exactly Z's pod data, the sibling files
/// included, leaving A's pod and a prefix-neighbouring name untouched.
/// E3a.19: Z's data is intact after the grace until purge runs.
///
/// E3a.17 and E3a.20: an invitation issued for Z while suspended is
/// revoked by the removal; neither it nor the invitation Z first joined
/// with admits Z after purge, while a new one does.
///
/// E3a.20: an invitation for Z is 409 `pod_data_present` before purge;
/// after it Z joins under generation 2 through the real client with an
/// empty pod and the standard profile; a generation 1 operation ID is 409
/// in generation 2; a cancelled key that never had pod data is admitted
/// again without a purge, and is refused at redemption (exit 36) while pod
/// data appears for it.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario, read top to bottom: remove, refusals, purge, readmission"
)]
fn e3a_18_e3a_20_purge_deletes_one_pod_and_the_key_is_readmitted() {
    let mut stack = Stack::fresh(&[GRACE_ZERO]);
    let a = stack.new_tenant("a");
    let z = stack.new_tenant("z");
    stack.admit(&a);
    let z_first = stack.invite(&z);
    let joined = stack.join(&z, &z_first, &[]).ok();
    assert_eq!(joined.json()["state"], "active", "{joined}");
    stack.put(&a, "a.txt", b"A's").ok();
    stack.put(&z, "z/one.txt", b"Z's").ok();
    stack.put(&z, "z/two.bin", &random_bytes(64 * 1024)).ok();
    // A name that shares Z's key as a prefix but is not Z's pod data.
    let decoy = stack.dirs.pods.join(format!("pods/{}0.acl", z.pk));
    write_file(&decoy, b"not Z's");
    let z_entries = pod_entries(&stack.dirs.pods, &z.pk);
    assert!(
        z_entries.contains(&z.pk) && z_entries.contains(&format!("{}.acl", z.pk)),
        "Z's pod is a directory and its sibling files: {z_entries:?}"
    );
    let a_hash = pod_hash(&stack.dirs.pods, &a.pk);
    let suspension = stack.suspend(&z.did);
    let generation_1_operation = suspension["operation_id"]
        .as_str()
        .expect("operation_id")
        .to_owned();
    // E3a.17: an invitation issued while Z is suspended is still unredeemed
    // when Z is removed.
    let z_unredeemed = stack.invite(&z);
    assert_eq!(stack.invitation_state(&z_unredeemed), "issued");
    let removed = stack
        .member_action("remove", &z.did, &["--no-archive"])
        .ok();
    let purge_not_before = removed.json()["purge_not_before"]
        .as_u64()
        .expect("purge_not_before");

    assert_eq!(
        stack.invitation_state(&z_unredeemed),
        "revoked",
        "removal revokes the key's unredeemed invitations"
    );
    assert_ne!(stack.invitation_state(&z_first), "issued");

    // E3a.20 at issue: Z's old pod data is still on disk.
    let present = stack
        .admin(&["--json", "invite", "create", &z.did])
        .code(exit::POD_DATA_PRESENT);
    assert!(present.text().contains("pod_data_present"), "{present}");

    // E3a.18 refusals.
    let locked = purge(&stack.dirs, &z.did).refused();
    assert!(locked.text().contains("lock"), "{locked}");
    stack.stop_all();
    let active = purge(&stack.dirs, &a.did).refused();
    assert!(!active.text().contains("deleted"), "{active}");
    let early = purge(&stack.dirs, &z.did).refused();
    assert!(!early.text().contains("deleted"), "{early}");
    assert_eq!(
        pod_entries(&stack.dirs.pods, &z.pk),
        z_entries,
        "nothing deleted yet"
    );

    wait_for_purge(purge_not_before);
    // E3a.19: nothing deleted Z's data when the grace ran out.
    assert_eq!(
        pod_entries(&stack.dirs.pods, &z.pk),
        z_entries,
        "intact after the grace"
    );
    let done = purge(&stack.dirs, &z.did).ok();
    let admin_did = stack.admin_did();
    let lines: Vec<&str> = done.stdout.lines().collect();
    let waiver = lines
        .iter()
        .position(|line| line.starts_with("rests on archive waived by"))
        .unwrap_or_else(|| panic!("the waiver is printed: {done}"));
    assert!(lines[waiver].contains(&admin_did), "who waived: {done}");
    let first_delete = lines
        .iter()
        .position(|line| line.starts_with("deleted "))
        .unwrap_or_else(|| panic!("deletions listed: {done}"));
    assert!(
        waiver < first_delete,
        "the waiver is printed before deleting: {done}"
    );
    for entry in &z_entries {
        assert!(
            lines.contains(&format!("deleted pods/{entry}").as_str()),
            "{entry} deleted: {done}"
        );
    }
    assert!(
        pod_entries(&stack.dirs.pods, &z.pk).is_empty(),
        "Z's pod data is gone"
    );
    assert_eq!(
        std::fs::read(&decoy).expect("decoy"),
        b"not Z's",
        "the neighbour stays"
    );
    assert_eq!(
        pod_hash(&stack.dirs.pods, &a.pk),
        a_hash,
        "A's pod is unchanged"
    );
    let audit = stratumd(&[
        "audit",
        "verify",
        "--state-dir",
        path_str(&stack.dirs.state),
    ])
    .ok();
    assert!(!audit.text().is_empty(), "{audit}");
    std::fs::remove_file(&decoy).expect("remove the decoy");

    // E3a.20: re-admission under generation 2 through the real client.
    stack.start_all();
    assert_eq!(stack.get(&a, "a.txt").expect("A reads"), b"A's");
    let invitation = stack.invite(&z);
    // With a generation 2 invitation outstanding, neither generation 1
    // invitation admits Z: the one revoked at removal, nor the one Z
    // first joined with.
    assert_refused_invitation(&stack, &z, &z_unredeemed, "the revoked invitation");
    assert_refused_invitation(&stack, &z, &z_first, "the invitation used in generation 1");
    let view = stack.show(&z.did);
    assert_eq!(view["state"], "removed", "{view}");
    assert_eq!(view["generation"], 1, "{view}");
    rejoin(&stack, &z, &invitation);
    assert_eq!(generation(&stack, &z), 2);
    for entry in ["z/one.txt", "z/two.bin"] {
        assert!(
            !stack
                .dirs
                .pods
                .join(format!("pods/{}/{entry}", z.pk))
                .exists(),
            "{entry} from generation 1 is not on disk"
        );
    }
    let served = stack.unsigned("GET", &z.pod("profile/card.jsonld"), &[]);
    assert_eq!(served.status, 200, "{}", served.text());
    assert_eq!(
        served.text(),
        profile_card(&z.did.parse::<DidNostr>().expect("DID")),
        "the new profile is the standard card"
    );
    let listing = stack.tenant(&z, &["pod", "ls"]).ok();
    assert!(
        !listing.stdout.contains("z/"),
        "the new pod holds nothing of the old: {listing}"
    );
    assert!(
        stack.get(&z, "z/one.txt").is_err(),
        "the old data is not served"
    );
    assert!(
        stack
            .dirs
            .pods
            .join(format!("pods/{}/profile/card.jsonld", z.pk))
            .exists(),
        "a new profile was written"
    );
    let reused = stack
        .member_action(
            "suspend",
            &z.did,
            &["--operation-id", &generation_1_operation],
        )
        .code(exit::CONFLICT);
    assert!(reused.text().contains("conflict"), "{reused}");
    assert_eq!(stack.show(&z.did)["state"], "active");

    // A cancelled key that never had pod data needs no purge.
    stack.stop_pod();
    let d = stack.new_tenant("d");
    let invitation_d = stack.invite(&d);
    stack
        .join(&d, &invitation_d, &["--wait-secs", "3"])
        .code(exit::TIMED_OUT);
    stack.member_action("cancel", &d.did, &[]).ok();
    stack.start_pod();
    stack.wait_ready();
    assert!(
        pod_entries(&stack.dirs.pods, &d.pk).is_empty(),
        "D never had pod data"
    );
    let again = stack.invite(&d);
    // Pod data appearing between issue and redemption is refused at
    // redemption.
    let planted = stack.dirs.pods.join(format!("pods/{}.meta.json", d.pk));
    write_file(&planted, b"{}");
    let at_redemption = stack.join(&d, &again, &[]).code(exit::POD_DATA_PRESENT);
    let error: serde_json::Value = serde_json::from_str(
        at_redemption
            .stderr
            .trim()
            .lines()
            .last()
            .unwrap_or_default(),
    )
    .unwrap_or_else(|err| panic!("a JSON error from {at_redemption}: {err}"));
    assert_eq!(error["error"]["code"], "pod_data_present", "{error}");
    assert!(
        error["error"]["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("stratumd purge --member")),
        "{error}"
    );
    let raw = stack.redeem_raw(&d, &again);
    assert_eq!(
        raw.status,
        409,
        "redemption with pod data present: {}",
        raw.text()
    );
    assert_eq!(raw.code().as_deref(), Some("pod_data_present"));
    std::fs::remove_file(&planted).expect("remove the planted file");
    rejoin(&stack, &d, &again);
    assert_eq!(generation(&stack, &d), 2);
}
