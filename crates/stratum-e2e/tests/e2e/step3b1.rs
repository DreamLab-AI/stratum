//! Step 3b-1 end-to-end scenarios against the real binaries (`stratum-signer`,
//! `stratumd`, `stratum-gate`, `stratum-pod-launch`/`solid-pod-rs-server`,
//! `stratum`):
//!
//! - E3b.3: `stratum-signer keymove` and `stratumd` refusal on legacy keystore
//!   material (`node-key` and `.node-key.tmp-*`).
//! - E3b.4 & E3b.30: backup/restore/verify-restore with two application keys
//!   and secret search across all service logs, offline outputs and audit log.
//! - E3b.8a & E3b.9: direct-signing harness (`AppClient` -> `stratum-gate`
//!   proxy listener -> real `solid-pod-rs-server`) verifying container grants,
//!   read-only refusal, outside-grant refusal, ACL refusal, cross-pod refusal
//!   even when the other member's ACL names the app key, and listener/role
//!   confinement.
//! - E3b.9: the Step 3a gate as built, compiled from this repository's
//!   history, refuses an application key listed in `app_keys` 403
//!   `not_member` and keeps serving members.
//! - E3b.11a: scaled gate rate limits against real `solid-pod-rs-server` with
//!   `SOLID_POD_NIP98_REPLAY_MAX_ENTRIES=1000`, counted per principal, failing
//!   on any unexpected outcome: 15 s in the default suite, the specified
//!   200 s as an ignored test. Beside it, the pod server's replay accounting
//!   as Stratum depends on it: members behind the gate are counted apart, a
//!   forwarding header nobody vouches for is ignored, a full share refuses
//!   without forgetting, and an event signed before a restart is refused.
//! - E3b.35a: stopping real `stratum-signer` degrades `/readyz` while
//!   `stratum-gate` keeps serving member pod traffic unaffected.

#![expect(clippy::too_many_lines, reason = "multi-step end-to-end scenarios")]

use std::collections::BTreeSet;
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use stratum_gate::{GateOptions, PodRateLimits};
use stratum_node_core::{DidNostr, NostrSecretKey, Sha256Digest, UnixTime};
use stratum_signer::client::{AdminClient, AppClient, ClientError};
use stratum_signer::wire::{CreateKeyRequest, LeaseId};
use stratum_store::{Actor, ConfirmedKeyState, KeyConfirmation, NewAppKey, Store};

use crate::support::binaries::binaries;
use crate::support::http;
use crate::support::offline::{only_backup, pq_identity, restore, stratumd};
use crate::support::process::{listens_on, Proc};
use crate::support::stack::{free_port, Dirs, Stack, Tenant};
use crate::support::step3a_gate::step3a_gate;
use crate::support::{
    eventually, now_secs, path_str, random_bytes, random_hex16, AUTHORITY, ORIGIN,
};

/// Test-only Step 3b-1 fixture helper: creates an application key via
/// `signer-admin.sock`, records and enables it in `stratum.db`, enables and
/// confirms it at the signer, then restarts `stratumd` so the live directory
/// publishes `app_keys` to `stratum-gate` with no controller backdoor route.
fn create_and_enable_app_key_via_fixture(
    stack: &mut Stack,
    installation: &str,
    owner: &Tenant,
) -> DidNostr {
    let owner_did: DidNostr = owner.did.parse().expect("owner did");
    let admin_client = AdminClient::new(stack.dirs.signer_admin_sock());
    let created = admin_client
        .create_key(&CreateKeyRequest {
            installation: installation.to_owned(),
            owner: owner_did,
            generation: 1,
            origin: ORIGIN.to_owned(),
        })
        .expect("create key on signer");

    stack.stop_controller();
    {
        let mut store = Store::open(stack.dirs.state.join("stratum.db")).expect("open store");
        let now = UnixTime::from_secs(now_secs());
        store
            .record_app_key(
                Actor::Principal(owner_did),
                &NewAppKey {
                    pk: created.pk,
                    installation_id: installation.to_owned(),
                    owner: owner_did,
                    generation: 1,
                    origin: ORIGIN.to_owned(),
                },
                None,
                now,
            )
            .expect("record app key in store");
        let enabled = store
            .enable_app_key(Actor::Principal(owner_did), created.pk, 1, None, now)
            .expect("enable app key in store");
        let resp = admin_client
            .enable(&created.pk, enabled.key_rev())
            .expect("enable key on signer");
        store
            .record_app_key_confirmation(
                created.pk,
                &KeyConfirmation {
                    state: ConfirmedKeyState::Enabled,
                    rev: resp.rev,
                    boot: resp.boot.to_hex(),
                },
            )
            .expect("record signer confirmation");
    }
    stack.start_controller();
    stack.wait_gate_ready();
    created.pk
}

/// Container ACL giving `owner` full control and `grantee` the listed modes.
fn container_acl(owner_did: &str, container_path: &str, grantee_did: &str, modes: &str) -> String {
    format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#> .\n\
         <#owner> a acl:Authorization ;\n\
           acl:agent <{owner_did}> ;\n\
           acl:accessTo <{container_path}> ;\n\
           acl:default <{container_path}> ;\n\
           acl:mode acl:Read, acl:Write, acl:Control .\n\
         <#app> a acl:Authorization ;\n\
           acl:agent <{grantee_did}> ;\n\
           acl:accessTo <{container_path}> ;\n\
           acl:default <{container_path}> ;\n\
           acl:mode {modes} .\n"
    )
}

/// Reads a v2 keystore secret key file (`keys/<pk_hex>`) as `NostrSecretKey`.
fn read_v2_secret(keys_dir: &Path, pk: &DidNostr) -> (NostrSecretKey, Vec<u8>) {
    let text = std::fs::read_to_string(keys_dir.join(pk.to_hex())).expect("read v2 key file");
    let hex_line = text.lines().nth(1).expect("secret hex line").trim();
    let raw = hex::decode(hex_line).expect("decode secret hex");
    let secret = NostrSecretKey::from_hex(hex_line).expect("parse secret");
    (secret, raw)
}

/// Every encoding of a 32-byte secret key that must never appear in logs or
/// audit records.
fn secret_encodings(raw: &[u8]) -> Vec<Vec<u8>> {
    let hex_lower = hex::encode(raw);
    vec![
        raw.to_vec(),
        hex_lower.clone().into_bytes(),
        hex_lower.to_uppercase().into_bytes(),
        base64::engine::general_purpose::STANDARD
            .encode(raw)
            .into_bytes(),
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(raw)
            .into_bytes(),
        base64::engine::general_purpose::STANDARD
            .encode(&hex_lower)
            .into_bytes(),
    ]
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// The children a JSON-LD container listing names with `ldp:contains`,
/// relative to `container` (the container's path, ending in `/`). The pod
/// server answers a container read in JSON-LD whatever `Accept` asks for.
fn contained(listing: &[u8], container: &str) -> BTreeSet<String> {
    let doc: serde_json::Value = serde_json::from_slice(listing).expect("JSON-LD listing");
    doc["ldp:contains"]
        .as_array()
        .expect("ldp:contains array")
        .iter()
        .map(|child| {
            let id = child["@id"].as_str().expect("child @id");
            id.strip_prefix(container).unwrap_or(id).to_owned()
        })
        .collect()
}

/// E3b.8a & E3b.9: direct-signing harness (`AppClient` -> `stratum-gate`
/// proxy listener -> real `solid-pod-rs-server`).
#[test]
fn e3b_8a_direct_signing_app_key_grants_and_gate_confinement() {
    let mut stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    let b = stack.new_tenant("b");
    stack.admit(&a);
    stack.admit(&b);

    let app_pk = create_and_enable_app_key_via_fixture(&mut stack, "inst-direct", &a);

    // Populate containers in A's pod and B's pod.
    stack.put(&a, "notes/item.txt", b"hello notes").ok();
    stack.put(&a, "reports/seed.txt", b"seed").ok();
    stack.put(&a, "private/secret.txt", b"top secret").ok();
    stack.put(&b, "shared/item.txt", b"b shared").ok();

    // A grants app_pk Read on notes/ and Read+Write on reports/.
    // In solid-pod-rs-server, the container ACL for `<dir>/` sits at `<dir>.acl`.
    let notes_acl = container_acl(&a.did, &a.pod("notes/"), &app_pk.to_string(), "acl:Read");
    let put_notes_acl = stack.signed_as(
        &a,
        "PUT",
        &a.pod("notes.acl"),
        Some((notes_acl.as_bytes(), "text/turtle")),
    );
    assert!(
        (200..300).contains(&put_notes_acl.status),
        "put notes.acl: {}",
        put_notes_acl.text()
    );

    let reports_acl = container_acl(
        &a.did,
        &a.pod("reports/"),
        &app_pk.to_string(),
        "acl:Read, acl:Write",
    );
    let put_reports_acl = stack.signed_as(
        &a,
        "PUT",
        &a.pod("reports.acl"),
        Some((reports_acl.as_bytes(), "text/turtle")),
    );
    assert!(
        (200..300).contains(&put_reports_acl.status),
        "put reports.acl: {}",
        put_reports_acl.text()
    );

    // B explicitly grants A's app key Read+Write on B's shared/ container!
    // The gate must still refuse A's app key from ever touching B's pod.
    let b_shared_acl = container_acl(
        &b.did,
        &b.pod("shared/"),
        &app_pk.to_string(),
        "acl:Read, acl:Write",
    );
    let put_b_acl = stack.signed_as(
        &b,
        "PUT",
        &b.pod("shared.acl"),
        Some((b_shared_acl.as_bytes(), "text/turtle")),
    );
    assert!(
        (200..300).contains(&put_b_acl.status),
        "put b shared.acl: {}",
        put_b_acl.text()
    );

    // Open a signing window for app_pk on the real signer.
    let lease: LeaseId = "0123456789abcdef0123456789abcdef".parse().expect("lease");
    let admin_client = AdminClient::new(stack.dirs.signer_admin_sock());
    admin_client
        .open_window(&app_pk, lease, now_secs() + 600)
        .expect("open window");

    let app_client = AppClient::new(stack.dirs.signer_app_sock());
    let send_app = |addr: SocketAddr,
                    method: &str,
                    target: &str,
                    body: Option<(&[u8], &str)>|
     -> http::Response {
        let url = format!("{ORIGIN}{target}");
        let digest = body.map(|(bytes, _)| Sha256Digest::of(bytes));
        let auth = app_client
            .sign(&app_pk, lease, method, &url, digest.as_ref())
            .expect("signer signs in-scope request");
        let mut headers = vec![("Authorization", auth.as_str())];
        if let Some((_, ct)) = body {
            headers.push(("Content-Type", ct));
        }
        let raw = http::request(method, target, AUTHORITY, &headers, body.map(|(b, _)| b));
        http::exchange(addr, &raw)
    };

    // Wait until gate's directory poll includes `app_keys` (proxy listener returns 200).
    let deadline = Instant::now() + Duration::from_secs(15);
    let notes_resp = loop {
        let resp = send_app(stack.proxy_gate(), "GET", &a.pod("notes/item.txt"), None);
        if resp.status == 200 {
            break resp;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for app GET notes/item.txt == 200: status={} body={}\ngate_log:\n{}",
            resp.status,
            resp.text(),
            stack.gate_log()
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(notes_resp.body, b"hello notes", "app reads granted notes/");

    // 1. Read-only container refuses write (403 from pod server).
    let write_notes = send_app(
        stack.proxy_gate(),
        "PUT",
        &a.pod("notes/item.txt"),
        Some((b"nope", "text/plain")),
    );
    assert_eq!(
        write_notes.status,
        403,
        "Read-only container refuses PUT: {}",
        write_notes.text()
    );

    // 2. Read+Write container allows PUT and GET read-back.
    let write_report = send_app(
        stack.proxy_gate(),
        "PUT",
        &a.pod("reports/out.txt"),
        Some((b"report-body", "text/plain")),
    );
    assert!(
        (200..300).contains(&write_report.status),
        "Read+Write container accepts PUT: {}",
        write_report.text()
    );
    let read_report = send_app(stack.proxy_gate(), "GET", &a.pod("reports/out.txt"), None);
    assert_eq!(read_report.status, 200, "read back written report");
    assert_eq!(read_report.body, b"report-body");

    // E3b.8a (review S37): the listing of a granted container names its
    // children and nothing else.
    let listing = {
        let target = a.pod("reports/");
        let auth = app_client
            .sign(&app_pk, lease, "GET", &format!("{ORIGIN}{target}"), None)
            .expect("signer signs the listing read");
        let raw = http::request(
            "GET",
            &target,
            AUTHORITY,
            &[
                ("Authorization", auth.as_str()),
                ("Accept", "application/ld+json"),
            ],
            None,
        );
        http::exchange(stack.proxy_gate(), &raw)
    };
    assert_eq!(listing.status, 200, "list reports/: {}", listing.text());
    let children = contained(&listing.body, &a.pod("reports/"));
    assert_eq!(
        children,
        BTreeSet::from(["out.txt".to_owned(), "seed.txt".to_owned()]),
        "the listing of reports/ names exactly its two children:\n{}",
        listing.text()
    );

    // E3b.8a (review S37): no grant to profile/ is offered. Every ACL that
    // could govern profile/ (the pod root's, the container's, the card's),
    // read by the owner, either does not exist or does not name the key;
    // and the key cannot write the card. The card is not asserted
    // unreadable: it is public.
    for acl in [
        a.root_acl(),
        a.pod("profile.acl"),
        a.pod("profile/card.jsonld.acl"),
    ] {
        let resp = stack.signed_as(&a, "GET", &acl, None);
        match resp.status {
            404 => {}
            200 => {
                let text = resp.text();
                assert!(
                    !text.contains(&app_pk.to_string()) && !text.contains(&app_pk.to_hex()),
                    "{acl} names the application key:\n{text}"
                );
            }
            other => panic!("owner reads {acl}: {other} {}", resp.text()),
        }
    }
    let write_card = send_app(
        stack.proxy_gate(),
        "PUT",
        &a.pod("profile/card.jsonld"),
        Some((b"{}", "application/ld+json")),
    );
    assert_eq!(
        write_card.status,
        403,
        "the key cannot write profile/card.jsonld: {}",
        write_card.text()
    );

    // 3. Outside grant (private/) and pod root refused 403 by pod server.
    let outside = send_app(
        stack.proxy_gate(),
        "GET",
        &a.pod("private/secret.txt"),
        None,
    );
    assert_eq!(outside.status, 403, "outside grant refused 403");
    let pod_root = send_app(stack.proxy_gate(), "GET", &a.pod(""), None);
    assert_eq!(pod_root.status, 403, "pod root refused 403");

    // 4. Signer itself refuses ACL paths (both `notes.acl` and `notes/.acl`)
    //    and B's pod (`outside_pod`).
    for acl_rel in ["notes.acl", "notes/.acl"] {
        let acl_err = app_client.sign(
            &app_pk,
            lease,
            "GET",
            &format!("{ORIGIN}{}", a.pod(acl_rel)),
            None,
        );
        assert!(
            matches!(acl_err, Err(ClientError::Refused { ref code, .. }) if code == stratum_signer::wire::codes::OUTSIDE_POD),
            "signer refuses ACL path {acl_rel}: {acl_err:?}"
        );
    }
    let other_pod_err = app_client.sign(
        &app_pk,
        lease,
        "GET",
        &format!("{ORIGIN}{}", b.pod("shared/item.txt")),
        None,
    );
    assert!(
        matches!(other_pod_err, Err(ClientError::Refused { ref code, .. }) if code == stratum_signer::wire::codes::OUTSIDE_POD),
        "signer refuses other member's pod: {other_pod_err:?}"
    );

    // 5. Independent gate enforcement: even with a directly signed request
    //    (simulating a compromised signer), the gate refuses ACL paths and
    //    B's pod (even though B's ACL named app_pk!) with 403 `app_forbidden`.
    let (app_secret, _) = read_v2_secret(&stack.dirs.keys, &app_pk);
    let direct_as_app = |addr: SocketAddr, target: &str| -> http::Response {
        let url = format!("{ORIGIN}{target}");
        let nonce = random_hex16();
        let auth = http::sign_with_tags(
            &app_secret,
            "GET",
            &url,
            None,
            now_secs(),
            &[["nonce", &nonce]],
        );
        let raw = http::request("GET", target, AUTHORITY, &[("Authorization", &auth)], None);
        http::exchange(addr, &raw)
    };

    for acl_rel in ["notes.acl", "notes/.acl"] {
        let gate_acl = direct_as_app(stack.proxy_gate(), &a.pod(acl_rel));
        assert_eq!(
            (gate_acl.status, gate_acl.code().as_deref()),
            (403, Some("app_forbidden")),
            "gate refuses ACL path {acl_rel} for app key: {}",
            gate_acl.text()
        );
    }
    let gate_other_pod = direct_as_app(stack.proxy_gate(), &b.pod("shared/item.txt"));
    assert_eq!(
        (gate_other_pod.status, gate_other_pod.code().as_deref()),
        (403, Some("app_forbidden")),
        "gate refuses B's pod even when B's ACL names app key: {}",
        gate_other_pod.text()
    );

    // 6. Role/listener confinement: app key on member listener -> 403 app_forbidden;
    //    member key on proxy listener -> 403 app_forbidden.
    let app_on_member = send_app(stack.gate(), "GET", &a.pod("notes/item.txt"), None);
    assert_eq!(
        (app_on_member.status, app_on_member.code().as_deref()),
        (403, Some("app_forbidden")),
        "app key refused on member listener: {}",
        app_on_member.text()
    );
    let member_on_proxy = http::exchange(
        stack.proxy_gate(),
        &a.signed_request("GET", &a.pod("notes/item.txt"), None),
    );
    assert_eq!(
        (member_on_proxy.status, member_on_proxy.code().as_deref()),
        (403, Some("app_forbidden")),
        "member key refused on proxy listener: {}",
        member_on_proxy.text()
    );
}

/// E3b.3: real `stratum-signer keymove` migrates v1 keystore to v2, is
/// idempotent, and real `stratumd serve` refuses to start while `node-key`
/// or `.node-key.tmp-*` exists in `state_dir`.
#[test]
fn e3b_3_keymove_and_legacy_refusal_real_binaries() {
    let dirs = Dirs::new();
    std::fs::create_dir(&dirs.state).expect("create state dir");
    let v1 = stratum_signer::NodeSigner::create_or_load(&dirs.state).expect("create v1 keystore");
    let expected_did = v1.node_did();
    assert!(dirs.state.join("node-key").is_file(), "v1 node-key exists");

    // 1. stratumd refuses while v1 node-key is in state_dir.
    let refused = stratumd(&[
        "serve",
        "--state-dir",
        path_str(&dirs.state),
        "--signer-admin-socket",
        path_str(&dirs.signer_admin_sock()),
        "--listen",
        "127.0.0.1:0",
    ])
    .refused();
    assert!(
        refused.text().contains("legacy key material"),
        "clear legacy refusal: {refused}"
    );

    // 2. Real `stratum-signer keymove` migrates v1 -> v2 and removes node-key.
    let keymove_out = Command::new(&binaries().signer)
        .args([
            "keymove",
            "--state",
            path_str(&dirs.state),
            "--keys",
            path_str(&dirs.keys),
        ])
        .output()
        .expect("run stratum-signer keymove");
    assert!(
        keymove_out.status.success(),
        "keymove failed: {}",
        String::from_utf8_lossy(&keymove_out.stderr)
    );
    assert!(!dirs.state.join("node-key").exists(), "v1 node-key removed");
    assert!(
        dirs.keys.join(expected_did.to_hex()).is_file(),
        "v2 node key written"
    );

    // 3. Running keymove a second time is idempotent.
    let again = Command::new(&binaries().signer)
        .args([
            "keymove",
            "--state",
            path_str(&dirs.state),
            "--keys",
            path_str(&dirs.keys),
        ])
        .output()
        .expect("run keymove again");
    assert!(
        again.status.success(),
        "second keymove idempotent: {}",
        String::from_utf8_lossy(&again.stderr)
    );

    // 4. Leftover `.node-key.tmp-*` still refuses stratumd start.
    let leftover = dirs.state.join(".node-key.tmp-deadbeef");
    std::fs::write(&leftover, b"partial").expect("write leftover tmp");
    let refused_tmp = stratumd(&[
        "serve",
        "--state-dir",
        path_str(&dirs.state),
        "--signer-admin-socket",
        path_str(&dirs.signer_admin_sock()),
        "--listen",
        "127.0.0.1:0",
    ])
    .refused();
    assert!(
        refused_tmp.text().contains("legacy key material"),
        "leftover tmp refused: {refused_tmp}"
    );
    std::fs::remove_file(&leftover).expect("remove leftover");

    // 5. Now real signer + controller start cleanly and keep the exact DID.
    let admin_key = dirs.work.join("admin.nsec");
    let mut stack = Stack::on(dirs, admin_key);
    stack.start_signer();
    stack.start_controller();
    assert_eq!(
        stack.node_did,
        expected_did.to_string(),
        "controller reports exact migrated node DID"
    );
    stack.stop_all();
}

/// E3b.35a: stopping real `stratum-signer` degrades `/readyz` while
/// `stratum-gate` continues serving member pod reads and writes unaffected.
#[test]
fn e3b_35a_signer_stop_degrades_readyz_but_gate_keeps_serving_members() {
    let mut stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    stack.put(&a, "doc.txt", b"before-stop").ok();

    let status_ok = stack.admin(&["--json", "status"]).ok().json();
    assert_eq!(status_ok["status"], "ready");
    assert_eq!(status_ok["signer"]["reachable"], true);
    let boot1 = status_ok["signer"]["boot"]
        .as_str()
        .expect("signer boot")
        .to_owned();
    assert_eq!(boot1, stack.signer_boot);

    // Stop the real signer process.
    stack.stop_signer();

    // Controller `/readyz` is degraded with signer unreachable.
    let status_deg = stack.admin(&["--json", "status"]);
    assert_ne!(status_deg.code, 0, "status exits non-zero when degraded");
    let deg_json = status_deg.json();
    assert_eq!(deg_json["status"], "degraded");
    assert_eq!(deg_json["signer"]["reachable"], false);
    assert!(deg_json["signer"]["boot"].is_null());

    // Gate keeps serving member pod reads and writes without the signer!
    assert_eq!(
        stack
            .get(&a, "doc.txt")
            .expect("member reads while signer down"),
        b"before-stop"
    );
    stack.put(&a, "doc2.txt", b"written-while-signer-down").ok();
    assert_eq!(
        stack
            .get(&a, "doc2.txt")
            .expect("member reads back write while signer down"),
        b"written-while-signer-down"
    );

    // Restart signer -> controller recovers to ready with a new boot id.
    stack.start_signer();
    // Awaited: while the key sync worker reconciles with the new signer
    // boot, readiness answers `degraded` once more instead of waiting.
    let deadline = Instant::now() + Duration::from_secs(10);
    let status_rec = loop {
        let run = stack.admin(&["--json", "status"]);
        if run.code == 0 || Instant::now() >= deadline {
            break run.ok().json();
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(status_rec["status"], "ready");
    assert_eq!(status_rec["signer"]["reachable"], true);
    let boot2 = status_rec["signer"]["boot"]
        .as_str()
        .expect("restarted boot")
        .to_owned();
    assert_ne!(boot1, boot2, "signer restart changes boot id");
}

/// Bounds the pod server's replay guard to 1,000 live event ids in all; the
/// guard lowers its per-address and per-network shares to 125 to fit.
const REPLAY_BOUND_1000: (&str, &str) = ("SOLID_POD_NIP98_REPLAY_MAX_ENTRIES", "1000");

/// Real `solid-pod-rs-server` launched directly, with replay guard settings
/// the shipped launcher never passes, for E3b.11a.
struct ScaledPod {
    child: Child,
    addr: SocketAddr,
    admin_key: String,
    /// Unix seconds just before the server was launched.
    launched_at: u64,
    _dir: tempfile::TempDir,
}

impl ScaledPod {
    /// Starts the server on a fresh port from [`free_port`]. Started means
    /// this child listens on that exact port (the server moves to a
    /// neighbouring one when its own is busy, review C30); a child that
    /// exits first, or never listens there, is tried again on a fresh port.
    fn start(settings: &[(&str, &str)]) -> Self {
        const ATTEMPTS: usize = 3;
        let mut failures = Vec::new();
        for attempt in 1..=ATTEMPTS {
            let dir = tempfile::tempdir().expect("pod temp dir");
            let logs = tempfile::tempdir().expect("pod log dir");
            let log = logs.path().join("pod.log");
            let log_file = std::fs::File::create(&log).expect("pod log");
            let port = free_port();
            let admin_key = "ab".repeat(32);
            // Before the clock is read: the first call builds the binaries.
            let pod_server = &binaries().pod_server;
            let launched_at = now_secs();
            let mut child = Command::new(pod_server)
                .env_clear()
                .env("JSS_HOST", "127.0.0.1")
                .env("JSS_PORT", port.to_string())
                .env("JSS_ROOT", dir.path())
                .env("JSS_BASE_URL", ORIGIN)
                .env("JSS_PUBLIC_BASE_URL", ORIGIN)
                .env("SOLID_ADMIN_KEY", &admin_key)
                .env("SOLID_ALLOWED_ORIGINS", ORIGIN)
                .env("RUST_LOG", "warn")
                .envs(settings.iter().copied())
                .stdin(Stdio::null())
                .stdout(log_file.try_clone().expect("pod log"))
                .stderr(log_file)
                .spawn()
                .expect("spawn solid-pod-rs-server");
            let deadline = Instant::now() + Duration::from_secs(30);
            let outcome = loop {
                if let Some(status) = child.try_wait().expect("pod server status") {
                    break format!("exited with {status}");
                }
                if listens_on(child.id(), port) {
                    return Self {
                        child,
                        addr: SocketAddr::from(([127, 0, 0, 1], port)),
                        admin_key,
                        launched_at,
                        _dir: dir,
                    };
                }
                if Instant::now() >= deadline {
                    break format!("did not listen on 127.0.0.1:{port} itself within 30 s");
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            let _ = child.kill();
            let _ = child.wait();
            failures.push(format!(
                "attempt {attempt}, port {port}: {outcome}; log:\n{}",
                std::fs::read_to_string(&log).unwrap_or_default()
            ));
        }
        panic!(
            "scaled pod did not start in {ATTEMPTS} attempts:\n{}",
            failures.join("\n")
        );
    }

    fn provision(&self, pk_hex: &str) {
        let path = format!("/_admin/provision/{pk_hex}");
        let req = http::request(
            "POST",
            &path,
            &self.addr.to_string(),
            &[("x-pod-admin-key", &self.admin_key)],
            None,
        );
        let resp = http::exchange(self.addr, &req);
        assert!(
            (200..300).contains(&resp.status),
            "provision {pk_hex}: {}",
            resp.text()
        );
    }
}

impl Drop for ScaledPod {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Minimal `gate.sock` stand-in serving a static directory: `members` as
/// active members and `app_keys` as (key, owner) pairs, in the shape the
/// controller sends (both lower-case hex). It records nothing, so several
/// gates may poll it in turn.
fn start_static_gate_sock(
    run_dir: &Path,
    members: &[String],
    app_keys: &[(String, String)],
) -> (
    Arc<std::sync::atomic::AtomicBool>,
    std::thread::JoinHandle<()>,
) {
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::UnixListener;

    let sock = run_dir.join("gate.sock");
    let listener = UnixListener::bind(&sock).expect("bind gate.sock");
    listener
        .set_nonblocking(true)
        .expect("set nonblocking gate.sock");
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let member_entries: Vec<serde_json::Value> = members
        .iter()
        .map(|pk| {
            serde_json::json!({
                "pk": pk,
                "state": "active",
                "over_quota": false
            })
        })
        .collect();
    let app_key_entries: Vec<serde_json::Value> = app_keys
        .iter()
        .map(|(pk, owner)| serde_json::json!({ "pk": pk, "owner": owner }))
        .collect();
    let payload = serde_json::json!({
        "epoch": "0123456789abcdef0123456789abcdef",
        "rev": 1,
        "lease_secs": 300,
        "canonical_origin": ORIGIN,
        "pod_writes": "open",
        "members": member_entries,
        "app_keys": app_key_entries,
        "limits": {
            "max_pod_body_bytes": 1_048_576,
            "admission_requests_per_minute": 60
        }
    })
    .to_string();

    let handle = std::thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });
    (stop, handle)
}

/// A request signed by `secret` now, with a fresh nonce.
fn signed_by(
    secret: &NostrSecretKey,
    method: &str,
    target: &str,
    body: Option<(&[u8], &str)>,
) -> Vec<u8> {
    let nonce = random_hex16();
    let auth = http::sign_with_tags(
        secret,
        method,
        &format!("{ORIGIN}{target}"),
        body.map(|(bytes, _)| bytes),
        now_secs(),
        &[["nonce", &nonce]],
    );
    let mut headers = vec![("Authorization", auth.as_str())];
    if let Some((_, content_type)) = body {
        headers.push(("Content-Type", content_type));
    }
    http::request(method, target, AUTHORITY, &headers, body.map(|(b, _)| b))
}

/// A fresh random secret key.
fn random_key() -> NostrSecretKey {
    NostrSecretKey::from_hex(&hex::encode(random_bytes(32))).expect("random key")
}

/// Starts a gate binary on the run directory and pod server given, with
/// `extra` flags, and waits until it accepts connections on `listen`.
fn spawn_gate(
    binary: &Path,
    listen: SocketAddr,
    extra: &[String],
    pod: SocketAddr,
    run_dir: &Path,
    logs: &Path,
) -> Proc {
    let mut command = Command::new(binary);
    command
        .arg("--listen")
        .arg(listen.to_string())
        .args(extra)
        .arg("--upstream")
        .arg(pod.to_string())
        .arg("--run-dir")
        .arg(run_dir)
        .env("RUST_LOG", "info");
    let mut gate = Proc::spawn("gate", command, logs);
    let deadline = Instant::now() + Duration::from_secs(30);
    while TcpStream::connect(listen).is_err() {
        assert!(
            gate.exited().is_none(),
            "gate exited at start:\n{}",
            gate.logs()
        );
        assert!(
            Instant::now() < deadline,
            "gate did not listen:\n{}",
            gate.logs()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    gate
}

/// E3b.9: the Step 3a gate as built (compiled from this repository's
/// history, see `support::step3a_gate`), given a directory that lists an
/// application key in `app_keys`, refuses that key's otherwise valid signed
/// pod request 403 `not_member`, exactly as it refuses a key listed nowhere,
/// and keeps serving the member before and after.
///
/// The same directory and the same request are first given to the current
/// gate, which forwards the request on its proxy listener: so the request
/// is valid, the directory's `app_keys` entry is well formed, and the Step
/// 3a gate's refusal comes from its parser ignoring the field.
#[test]
fn e3b_9_step3a_gate_as_built_refuses_app_key_not_member_and_keeps_serving_members() {
    let step3a = step3a_gate();
    let logs = tempfile::tempdir().expect("logs");

    // The Step 3a binary predates the proxy listener: it refuses the flag
    // and exits at once. A gate that knows the flag starts and keeps
    // running, so it is given ten seconds and then killed.
    let mut pinned = Proc::spawn(
        "step3a-pin",
        {
            let mut command = Command::new(step3a);
            command
                .args(["--proxy-listen", "127.0.0.1:0", "--upstream", "127.0.0.1:1"])
                .arg("--run-dir")
                .arg(logs.path());
            command
        },
        logs.path(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = pinned.exited() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    assert!(
        status.is_some_and(|s| !s.success())
            && pinned
                .logs()
                .contains("unexpected argument '--proxy-listen'"),
        "the Step 3a gate must refuse --proxy-listen; it {}:\n{}",
        if status.is_none() {
            "kept running"
        } else {
            "exited"
        },
        pinned.logs()
    );
    drop(pinned);

    let owner = random_key();
    let app = random_key();
    let stranger = random_key();
    let owner_pk = owner.public().to_hex();
    let app_pk = app.public().to_hex();
    let owner_did = format!("did:nostr:{owner_pk}");
    let app_did = format!("did:nostr:{app_pk}");

    let pod = ScaledPod::start(&[]);
    pod.provision(&owner_pk);
    let run_dir = tempfile::tempdir().expect("run dir");
    let (stop_sock, sock_thread) = start_static_gate_sock(
        run_dir.path(),
        std::slice::from_ref(&owner_pk),
        &[(app_pk, owner_pk.clone())],
    );
    let item = format!("/pods/{owner_pk}/notes/item.txt");
    let notes = format!("/pods/{owner_pk}/notes/");
    let notes_acl = format!("/pods/{owner_pk}/notes.acl");

    // The current gate: the owner writes a resource and grants the
    // application key Read on its container; the key reads it through the
    // proxy listener.
    let member = SocketAddr::from(([127, 0, 0, 1], free_port()));
    let proxy = SocketAddr::from(([127, 0, 0, 1], free_port()));
    let mut current = spawn_gate(
        &binaries().gate,
        member,
        &["--proxy-listen".to_owned(), proxy.to_string()],
        pod.addr,
        run_dir.path(),
        logs.path(),
    );
    eventually(
        "current gate admits the owner",
        Duration::from_secs(90),
        || {
            let resp = http::through_start_hold(|| {
                http::exchange(
                    member,
                    &signed_by(&owner, "PUT", &item, Some((b"hello notes", "text/plain"))),
                )
            });
            (200..300).contains(&resp.status).then_some(())
        },
    );
    let acl = container_acl(
        &owner_did,
        &format!("{ORIGIN}{notes}"),
        &app_did,
        "acl:Read",
    );
    let put_acl = http::exchange(
        member,
        &signed_by(
            &owner,
            "PUT",
            &notes_acl,
            Some((acl.as_bytes(), "text/turtle")),
        ),
    );
    assert!(
        (200..300).contains(&put_acl.status),
        "owner grants the key: {} {}",
        put_acl.status,
        put_acl.text()
    );
    let control = http::exchange(proxy, &signed_by(&app, "GET", &item, None));
    assert_eq!(
        (control.status, control.body.as_slice()),
        (200, b"hello notes".as_slice()),
        "the current gate forwards the key's request on its proxy listener: {}\n{}",
        control.text(),
        current.logs()
    );
    current.terminate();

    // The Step 3a gate on the same directory and pod server.
    let old_listen = SocketAddr::from(([127, 0, 0, 1], free_port()));
    let old = spawn_gate(
        step3a,
        old_listen,
        &[],
        pod.addr,
        run_dir.path(),
        logs.path(),
    );
    eventually(
        "Step 3a gate serves the owner",
        Duration::from_secs(15),
        || {
            let resp = http::exchange(old_listen, &signed_by(&owner, "GET", &item, None));
            (resp.status == 200).then_some(())
        },
    );
    let refused = http::exchange(old_listen, &signed_by(&app, "GET", &item, None));
    assert_eq!(
        (refused.status, refused.code().as_deref()),
        (403, Some("forbidden")),
        "the Step 3a gate refuses the application key: {}\n{}",
        refused.text(),
        old.logs()
    );
    assert!(
        refused.text().contains("requester is not an active member"),
        "decision not_member: {}",
        refused.text()
    );
    // Earlier refusals are unchanged: a key listed nowhere gets the same.
    let unlisted = http::exchange(old_listen, &signed_by(&stranger, "GET", &item, None));
    assert_eq!(
        (unlisted.status, unlisted.body.as_slice()),
        (refused.status, refused.body.as_slice()),
        "the application key is refused exactly as an unlisted key"
    );
    // And the member is still served, read and write.
    let read = http::exchange(old_listen, &signed_by(&owner, "GET", &item, None));
    assert_eq!(
        (read.status, read.body.as_slice()),
        (200, b"hello notes".as_slice())
    );
    let write = http::exchange(
        old_listen,
        &signed_by(&owner, "PUT", &item, Some((b"still served", "text/plain"))),
    );
    assert!(
        (200..300).contains(&write.status),
        "the Step 3a gate keeps serving member writes: {}",
        write.text()
    );
    let listing = http::exchange(old_listen, &signed_by(&owner, "GET", &notes, None));
    assert_eq!(listing.status, 200, "member lists the container");

    drop(old);
    stop_sock.store(true, Ordering::Relaxed);
    let _ = sock_thread.join();
}

/// What one principal saw in one E3b.11a load phase.
#[derive(Debug, Default)]
struct PrincipalOutcome {
    /// 200: forwarded and answered by the pod server.
    ok: usize,
    /// 429 from the gate with a valid `Retry-After`.
    limited: usize,
    /// 429 from the pod server itself, its replay guard holding its global
    /// bound or this principal's share.
    pod_full: usize,
    /// Anything else, described; the first few are kept, all are counted.
    unexpected: usize,
    examples: Vec<String>,
}

impl PrincipalOutcome {
    fn note_unexpected(&mut self, what: String) {
        self.unexpected += 1;
        if self.examples.len() < 5 {
            self.examples.push(what);
        }
    }
}

/// The scope of a 429 the pod server's replay guard answered (`key`,
/// `address`, `network`, `global` or `restart`), read from its JSON body and
/// checked to carry a usable `Retry-After`. `None` for any other response,
/// the gate's own 429 among them.
fn pod_refusal(resp: &http::Response) -> Option<String> {
    if resp.status != 429 {
        return None;
    }
    let body: serde_json::Value = serde_json::from_slice(&resp.body).ok()?;
    let scope = body["scope"].as_str()?.to_owned();
    let reason = if scope == "restart" {
        "nip98_event_predates_start"
    } else {
        "nip98_rate_limited"
    };
    assert_eq!(body["reason"], reason, "{}", resp.text());
    let secs = resp
        .header("Retry-After")
        .and_then(|value| value.parse::<u64>().ok());
    assert!(
        secs.is_some_and(|secs| (1..=122).contains(&secs)),
        "the pod server's 429 names a wait: {secs:?}"
    );
    Some(scope)
}

/// Classifies one response of the load; `None` is a request that got no
/// response at all, which is itself unexpected.
fn classify(outcome: &mut PrincipalOutcome, resp: Option<http::Response>) {
    let Some(resp) = resp else {
        outcome.note_unexpected("no response".to_owned());
        return;
    };
    if let Some(scope) = pod_refusal(&resp) {
        match scope.as_str() {
            "global" | "key" => outcome.pod_full += 1,
            _ => outcome.note_unexpected(format!("the pod server's 429, scope {scope}")),
        }
        return;
    }
    match resp.status {
        200 => outcome.ok += 1,
        429 if resp.code().as_deref() == Some("rate_limited") => {
            match resp.header("Retry-After").map(str::parse::<u64>) {
                Some(Ok(secs)) if secs >= 1 => outcome.limited += 1,
                other => outcome.note_unexpected(format!("429 with Retry-After {other:?}")),
            }
        }
        status => outcome.note_unexpected(format!("{status} {}", resp.text())),
    }
}

/// The shortest gap between two requests of one principal. Far above every
/// scaled limit (100 a second against 1), it bounds the sockets a 200 s run
/// opens; without it a phase could exhaust the loopback port range and
/// fail on that instead.
const LOAD_GAP: Duration = Duration::from_millis(10);

/// One E3b.11a load phase: a fresh pod server whose replay guard holds
/// 1,000 entries, a gate with `limits` (none: the limits removed), and the
/// six principals sending for `duration`. Returns each principal's outcome
/// and the measured length of the phase.
fn load_phase(
    keys: &[NostrSecretKey],
    limits: Option<PodRateLimits>,
    duration: Duration,
) -> (Vec<PrincipalOutcome>, Duration) {
    let pks: Vec<String> = keys.iter().map(|k| k.public().to_hex()).collect();
    let pod = ScaledPod::start(&[REPLAY_BOUND_1000]);
    for pk in &pks {
        pod.provision(pk);
    }
    let run_dir = tempfile::tempdir().expect("run dir");
    let (stop_sock, sock_thread) = start_static_gate_sock(run_dir.path(), &pks, &[]);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("rt");
    let options = GateOptions::new(pod.addr.to_string(), run_dir.path())
        .with_listen("127.0.0.1:0".parse().expect("addr"))
        .with_pod_rate_limits(limits);
    let gate = rt
        .block_on(stratum_gate::start(options))
        .expect("start gate");
    let gate_addr = gate.local_addr();

    // The gate has loaded the directory once a principal is served. This
    // takes a token from that principal's bucket and the node's, and spends
    // one replay entry; the bounds below allow for it.
    eventually(
        "gate loads static directory",
        Duration::from_secs(10),
        || {
            let target = format!("/pods/{}/", pks[0]);
            let resp = http::exchange(gate_addr, &signed_by(&keys[0], "GET", &target, None));
            (resp.status == 200).then_some(())
        },
    );

    let started = Instant::now();
    let deadline = started + duration;
    let outcomes = std::thread::scope(|s| {
        let handles: Vec<_> = keys
            .iter()
            .zip(&pks)
            .map(|(secret, pk)| {
                s.spawn(move || {
                    let target = format!("/pods/{pk}/");
                    let mut outcome = PrincipalOutcome::default();
                    while Instant::now() < deadline {
                        let sent = Instant::now();
                        let resp =
                            http::try_exchange(gate_addr, &signed_by(secret, "GET", &target, None));
                        classify(&mut outcome, resp);
                        if let Some(rest) = LOAD_GAP.checked_sub(sent.elapsed()) {
                            std::thread::sleep(rest);
                        }
                    }
                    outcome
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("load thread"))
            .collect::<Vec<_>>()
    });
    let elapsed = started.elapsed();

    rt.block_on(gate.shutdown());
    stop_sock.store(true, Ordering::Relaxed);
    let _ = sock_thread.join();
    (outcomes, elapsed)
}

/// One line per phase for the test output: (served, gate 429, pod 429,
/// other) for each principal.
fn summary(outcomes: &[PrincipalOutcome]) -> String {
    outcomes
        .iter()
        .map(|o| format!("({} {} {} {})", o.ok, o.limited, o.pod_full, o.unexpected))
        .collect::<Vec<_>>()
        .join(" ")
}

/// E3b.11a's end-to-end load, both phases in one run, each `duration` long.
///
/// Negative control: the limits removed, and the pod server's own 429 (its
/// replay guard full) appears for every principal, with none from the gate
/// and nothing else. With the scaled limits (per principal 1 a second,
/// burst 2; application keys 2, burst 2; the node 4, burst 4): no 429 from
/// the pod server, every principal refused 429 by the gate, no other
/// outcome, and what was forwarded within each bucket's bound for the
/// measured time (one more token for the bucket's refill falling inside the
/// last second).
#[expect(
    clippy::print_stderr,
    reason = "one line of counts per phase, the evidence a long run leaves"
)]
fn e3b_11a_load(duration: Duration) {
    let keys: Vec<NostrSecretKey> = (0..6).map(|_| random_key()).collect();

    let (negative, neg_elapsed) = load_phase(&keys, None, duration);
    let neg_ok: usize = negative.iter().map(|o| o.ok).sum();
    eprintln!(
        "E3b.11a negative control, {neg_elapsed:?}: {}",
        summary(&negative)
    );
    for (i, outcome) in negative.iter().enumerate() {
        assert_eq!(
            (outcome.limited, outcome.unexpected),
            (0, 0),
            "negative control, principal {i}: no 429 from the gate and no other outcome: {outcome:?}"
        );
        assert!(
            outcome.pod_full > 0,
            "negative control, principal {i}: the pod server's 429 appears: {outcome:?}"
        );
    }
    assert!(
        neg_ok >= 990,
        "negative control: about 1,000 requests served before the guard filled, {neg_ok} in {neg_elapsed:?}"
    );

    let scaled = PodRateLimits {
        per_principal_rate: 1,
        per_principal_burst: 2,
        app_keys_rate: 2,
        app_keys_burst: 2,
        node_rate: 4,
        node_burst: 4,
    };
    let (positive, elapsed) = load_phase(&keys, Some(scaled), duration);
    let secs = usize::try_from(elapsed.as_secs()).expect("secs") + 1;
    let total_ok: usize = positive.iter().map(|o| o.ok).sum();
    eprintln!("E3b.11a scaled limits, {elapsed:?}: {}", summary(&positive));
    for (i, outcome) in positive.iter().enumerate() {
        assert_eq!(
            (outcome.pod_full, outcome.unexpected),
            (0, 0),
            "scaled limits, principal {i}: no 429 from the pod server and no other outcome: {outcome:?}"
        );
        assert!(
            outcome.limited > 0,
            "scaled limits, principal {i}: refused 429: {outcome:?}"
        );
        assert!(
            outcome.ok <= 2 + secs,
            "scaled limits, principal {i}: at most 2 + 1·T forwarded in {elapsed:?}: {outcome:?}"
        );
    }
    assert!(
        total_ok <= 4 + 4 * secs,
        "scaled limits: the node forwards at most 4 + 4·T in {elapsed:?}: {total_ok}"
    );
    assert!(
        total_ok + 4 >= 4 * (secs - 1),
        "scaled limits: the node's allowance is used, so the load is above it: {total_ok} in {elapsed:?}"
    );
}

/// E3b.11a, short: both phases of [`e3b_11a_load`] for 15 s each.
///
/// This shows the limits hold and refuse, and that removing them fills the
/// guard, but not that the guard never fills with them in place: a replay
/// entry lives up to 121 s, so the guard reaches its steady state only after
/// that. The specified 200 s run is
/// [`e3b_11a_rate_limits_hold_for_the_specified_200_s`].
#[test]
fn e3b_11a_rate_limits_hold_under_short_scaled_load() {
    e3b_11a_load(Duration::from_secs(15));
}

/// E3b.11a as specified: six principals for 200 s, with the negative
/// control in the same run.
#[test]
#[ignore = "E3b.11a at the contract's length: two 200 s load phases, about seven minutes; run with --ignored"]
fn e3b_11a_rate_limits_hold_for_the_specified_200_s() {
    e3b_11a_load(Duration::from_secs(200));
}

/// A gate without its own limits in front of a pod server started with
/// `settings`, serving `keys` as members: what E3b.11a's partition tests
/// drive, so that every refusal seen is the pod server's.
struct UnlimitedGate {
    pod: ScaledPod,
    addr: SocketAddr,
    gate: Option<stratum_gate::GateHandle>,
    rt: tokio::runtime::Runtime,
    stop_sock: Arc<std::sync::atomic::AtomicBool>,
    sock_thread: Option<std::thread::JoinHandle<()>>,
    _run_dir: tempfile::TempDir,
}

impl UnlimitedGate {
    /// Starts both. Readiness is an unsigned request answered by the gate, so
    /// it spends no replay entry.
    fn start(settings: &[(&str, &str)], keys: &[NostrSecretKey]) -> Self {
        let pks: Vec<String> = keys.iter().map(|k| k.public().to_hex()).collect();
        let pod = ScaledPod::start(settings);
        for pk in &pks {
            pod.provision(pk);
        }
        let run_dir = tempfile::tempdir().expect("run dir");
        let (stop_sock, sock_thread) = start_static_gate_sock(run_dir.path(), &pks, &[]);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("rt");
        let options = GateOptions::new(pod.addr.to_string(), run_dir.path())
            .with_listen("127.0.0.1:0".parse().expect("addr"))
            .with_pod_rate_limits(None);
        let gate = rt
            .block_on(stratum_gate::start(options))
            .expect("start gate");
        let started = Self {
            addr: gate.local_addr(),
            pod,
            gate: Some(gate),
            rt,
            stop_sock,
            sock_thread: Some(sock_thread),
            _run_dir: run_dir,
        };
        // A stranger's signed read is 403 once the directory is loaded and
        // 503 before; the gate refuses either itself.
        let stranger = random_key();
        eventually(
            "gate loads static directory",
            Duration::from_secs(10),
            || {
                let target = format!("/pods/{}/", pks[0]);
                let resp =
                    http::exchange(started.addr, &signed_by(&stranger, "GET", &target, None));
                (resp.status == 403).then_some(())
            },
        );
        started
    }

    /// One signed read by `member` of its own pod, through the gate.
    fn read(&self, member: &NostrSecretKey) -> http::Response {
        let target = format!("/pods/{}/", member.public().to_hex());
        http::exchange(self.addr, &signed_by(member, "GET", &target, None))
    }

    /// Reads as `member` until the pod server's replay guard refuses, at
    /// most `limit` times: how many were served, and the refusal's scope.
    fn read_until_refused(&self, member: &NostrSecretKey, limit: usize) -> (usize, Option<String>) {
        for served in 0..limit {
            let resp = self.read(member);
            if let Some(scope) = pod_refusal(&resp) {
                return (served, Some(scope));
            }
            assert_eq!(resp.status, 200, "read {served}: {}", resp.text());
        }
        (limit, None)
    }
}

impl Drop for UnlimitedGate {
    fn drop(&mut self) {
        if let Some(gate) = self.gate.take() {
            self.rt.block_on(gate.shutdown());
        }
        self.stop_sock.store(true, Ordering::Relaxed);
        if let Some(thread) = self.sock_thread.take() {
            let _ = thread.join();
        }
    }
}

/// A signed read of `target` carrying a forged client address in both
/// forwarding headers.
fn signed_with_forged_address(secret: &NostrSecretKey, target: &str, forged: &str) -> Vec<u8> {
    let auth = http::sign_with_tags(
        secret,
        "GET",
        &format!("{ORIGIN}{target}"),
        None,
        now_secs(),
        &[["nonce", &random_hex16()]],
    );
    http::request(
        "GET",
        target,
        AUTHORITY,
        &[
            ("Authorization", &auth),
            ("X-Forwarded-For", forged),
            ("Forwarded", &format!("for={forged}")),
        ],
        None,
    )
}

/// Sends `request` to `addr` from the loopback address `from`, so the server
/// sees a peer that is not the gate's 127.0.0.1.
fn exchange_from(from: [u8; 4], addr: SocketAddr, request: &[u8]) -> http::Response {
    use std::io::Write as _;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let stream = rt.block_on(async {
        let socket = tokio::net::TcpSocket::new_v4().expect("socket");
        socket
            .bind(SocketAddr::from((from, 0)))
            .expect("bind the source address");
        socket.connect(addr).await.expect("connect")
    });
    let mut stream = stream.into_std().expect("std stream");
    stream.set_nonblocking(false).expect("blocking stream");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("read timeout");
    stream.write_all(request).expect("send");
    http::read_response(&mut stream, Vec::new()).expect("a response")
}

/// Shares small enough to fill in a test: 50 live ids a key, 60 an address.
/// The bound of 1,000 leaves 125 for a network.
const SMALL_SHARES: [(&str, &str); 3] = [
    REPLAY_BOUND_1000,
    ("SOLID_POD_NIP98_REPLAY_MAX_PER_KEY", "50"),
    ("SOLID_POD_NIP98_REPLAY_MAX_PER_ADDRESS", "60"),
];

/// `SMALL_SHARES` and `extra`.
fn small_shares_and(extra: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    SMALL_SHARES.iter().chain(extra).copied().collect()
}

/// E3b.11a: members behind the gate are counted apart, by signing key.
///
/// Every member reaches the pod server from the gate's one address. As the
/// launcher starts the server (no proxy setting at all), and equally with the
/// gate named in `JSS_NIP98_PROXY_PEERS`, one member's flood ends at its own
/// share, 429 scope `key`, and the others are served, together well past what
/// one address or network may hold. A full share forgets nothing: the first
/// event it admitted is still refused as a replay.
///
/// Control: with `JSS_NIP98_LOCAL_CLIENTS` on and the gate unnamed, the same
/// members collapse into the gate's one address share, and a member who has
/// sent little is refused for the others. That is why Stratum never sets it.
#[test]
fn e3b_11a_members_behind_the_gate_have_partitions_of_their_own() {
    for named in [None, Some(("JSS_NIP98_PROXY_PEERS", "127.0.0.1"))] {
        let members: Vec<NostrSecretKey> = (0..5).map(|_| random_key()).collect();
        let node = UnlimitedGate::start(&small_shares_and(named.as_slice()), &members);
        let flooder = &members[0];

        // The flooder's first event goes straight to the pod server: the
        // gate's own replay cache would answer the repeat before it.
        let target = format!("/pods/{}/", flooder.public().to_hex());
        let first = signed_by(flooder, "GET", &target, None);
        let admitted = http::exchange(node.pod.addr, &first);
        assert_eq!(admitted.status, 200, "{named:?}: {}", admitted.text());
        assert_eq!(
            node.read_until_refused(flooder, 200),
            (49, Some("key".to_owned())),
            "{named:?}: the flooder is stopped by its own share of 50"
        );
        let replayed = http::exchange(node.pod.addr, &first);
        assert_eq!(
            replayed.status,
            401,
            "{named:?}: a full share still knows the event it admitted first: {}",
            replayed.text()
        );

        // 160 more ids from the gate's address, where an address may hold 60
        // and a network 125.
        for (i, member) in members[1..].iter().enumerate() {
            assert_eq!(
                node.read_until_refused(member, 40),
                (40, None),
                "{named:?}: member {i} is served beside the flood"
            );
        }
        assert_eq!(
            pod_refusal(&node.read(flooder)).as_deref(),
            Some("key"),
            "{named:?}: the flooder is still refused"
        );
    }

    let members: Vec<NostrSecretKey> = (0..2).map(|_| random_key()).collect();
    let node = UnlimitedGate::start(
        &small_shares_and(&[("JSS_NIP98_LOCAL_CLIENTS", "true")]),
        &members,
    );
    assert_eq!(node.read_until_refused(&members[0], 40), (40, None));
    assert_eq!(
        node.read_until_refused(&members[1], 40),
        (20, Some("address".to_owned())),
        "control: an unnamed gate counted as a client is one shared address"
    );
}

/// E3b.11a: a client cannot choose the address it is counted under.
///
/// A peer that is not the gate (127.0.0.2, the gate being the named proxy
/// 127.0.0.1) sends events under fresh keys, each claiming another address in
/// `X-Forwarded-For` and `Forwarded`. The claims are ignored: it is refused
/// at its own address's share, and a member behind the gate is still served.
/// A member's own forged header, sent through the gate, changes nothing.
///
/// Control: with `JSS_TRUST_PROXY` on the same claims are believed and no
/// request is refused. That is why Stratum never sets it.
#[test]
fn e3b_11a_a_forged_forwarding_header_is_ignored() {
    let member = random_key();
    let pk = member.public().to_hex();
    let target = format!("/pods/{pk}/");
    // How many forged requests the pod server admitted, and the scope of
    // the refusal that ended them. Strangers' reads are 403 once admitted.
    let forge = |pod: SocketAddr| {
        for n in 0..80_u8 {
            let request =
                signed_with_forged_address(&random_key(), &target, &format!("198.51.100.{n}"));
            let resp = exchange_from([127, 0, 0, 2], pod, &request);
            if let Some(scope) = pod_refusal(&resp) {
                return (n, Some(scope));
            }
            assert_eq!(resp.status, 403, "forged request {n}: {}", resp.text());
        }
        (80, None)
    };
    let peers = [
        ("JSS_NIP98_PROXY_PEERS", "127.0.0.1"),
        ("JSS_NIP98_LOCAL_CLIENTS", "true"),
    ];

    let node = UnlimitedGate::start(&small_shares_and(&peers), std::slice::from_ref(&member));
    assert_eq!(
        forge(node.pod.addr),
        (60, Some("address".to_owned())),
        "the forger is counted under the address it connects from"
    );
    assert_eq!(node.read(&member).status, 200, "the member is unaffected");
    for n in 1..50 {
        let request = signed_with_forged_address(&member, &target, &format!("203.0.113.{n}"));
        let resp = http::exchange(node.addr, &request);
        assert_eq!(resp.status, 200, "member request {n}: {}", resp.text());
    }
    let request = signed_with_forged_address(&member, &target, "203.0.113.200");
    assert_eq!(
        pod_refusal(&http::exchange(node.addr, &request)).as_deref(),
        Some("key"),
        "a forged address buys the member nothing beyond its share"
    );
    drop(node);

    let trusting = ScaledPod::start(&small_shares_and(&[
        peers[0],
        peers[1],
        ("JSS_TRUST_PROXY", "true"),
    ]));
    trusting.provision(&pk);
    assert_eq!(
        forge(trusting.addr),
        (80, None),
        "control: a server that trusts forwarding headers believes every claim"
    );
}

/// E3b.11a: for its first minute the pod server refuses an event dated
/// before it started, 429 scope `restart` with `Retry-After`, because it no
/// longer knows whether that event was spent; a new signature is served.
#[test]
fn e3b_11a_an_event_signed_before_a_pod_restart_is_refused_for_a_minute() {
    let member = random_key();
    let pk = member.public().to_hex();
    let pod = ScaledPod::start(&[]);
    pod.provision(&pk);
    let target = format!("/pods/{pk}/");
    let dated = |created_at: u64| {
        let auth = http::sign(
            &member,
            "GET",
            &format!("{ORIGIN}{target}"),
            None,
            created_at,
        );
        http::exchange(
            pod.addr,
            &http::request("GET", &target, AUTHORITY, &[("Authorization", &auth)], None),
        )
    };
    let before = dated(pod.launched_at - 5);
    assert_eq!(
        pod_refusal(&before).as_deref(),
        Some("restart"),
        "{} {}",
        before.status,
        before.text()
    );
    let after = dated(now_secs());
    assert_eq!(after.status, 200, "{}", after.text());
}

/// E3b.4 & E3b.30: backup, restore and verify-restore with two application
/// keys through real binaries, plus secret search across every service log,
/// offline output and audit record.
#[test]
fn e3b_30_secret_search_across_real_binaries_and_audit_with_app_keys() {
    let (identity, recipient) = pq_identity();
    let recipients = format!("backup.age_recipients={recipient}");
    let mut stack = Stack::fresh(&[&recipients]);
    let a = stack.new_tenant("a");
    let b = stack.new_tenant("b");
    stack.admit(&a);
    stack.admit(&b);

    let key_a = create_and_enable_app_key_via_fixture(&mut stack, "inst-e2e-a", &a);
    let key_b = create_and_enable_app_key_via_fixture(&mut stack, "inst-e2e-b", &b);
    let node_did: DidNostr = stack.node_did.parse().expect("node did");

    // Read raw secret bytes from the signer's v2 keystore for secret search.
    let (_, node_raw) = read_v2_secret(&stack.dirs.keys, &node_did);
    let (_, alpha_raw) = read_v2_secret(&stack.dirs.keys, &key_a);
    let (_, beta_raw) = read_v2_secret(&stack.dirs.keys, &key_b);

    // Wait for the gate's 60s taint window so a real backup succeeds.
    stack.wait_gate_untainted();
    let backup_run = stack.admin(&["--json", "backup"]).ok();
    let backup_dir = only_backup(&stack.dirs.backups);

    // Collect every service log before stopping.
    let mut haystack = Vec::new();
    haystack.extend_from_slice(stack.logs().as_bytes());
    haystack.extend_from_slice(backup_run.text().as_bytes());

    let node_did_str = stack.node_did.clone();
    stack.stop_all();

    // Restore and verify-restore through the real binaries.
    let restored = restore(&backup_dir, &identity, &node_did_str);
    assert!(
        restored.verify.stdout.contains("installations 2"),
        "verify-restore reports both installations:\n{}",
        restored.verify
    );
    assert!(
        restored.verify.stdout.contains("installation inst-e2e-a")
            && restored.verify.stdout.contains("installation inst-e2e-b")
            && restored
                .verify
                .stdout
                .contains("state disabled reasons restore"),
        "verify-restore reports both keys disabled with reason restore:\n{}",
        restored.verify
    );
    haystack.extend_from_slice(restored.restore.text().as_bytes());
    haystack.extend_from_slice(restored.verify.text().as_bytes());

    // Add every audit record from the restored store to the search haystack.
    let store = Store::open_read_only(restored.dirs.state.join("stratum.db")).expect("open store");
    for entry in store.audit_entries(0, 10_000).expect("audit entries") {
        let rec = entry.record();
        haystack.extend_from_slice(rec.action().as_bytes());
        for (k, v) in rec.detail() {
            haystack.extend_from_slice(k.as_bytes());
            haystack.extend_from_slice(v.as_bytes());
        }
    }

    for (label, raw) in [
        ("node key", node_raw.as_slice()),
        ("app key A", alpha_raw.as_slice()),
        ("app key B", beta_raw.as_slice()),
    ] {
        for (idx, needle) in secret_encodings(raw).iter().enumerate() {
            assert!(
                !contains_bytes(&haystack, needle),
                "{label} secret encoding {idx} leaked into logs, outputs or audit records"
            );
        }
    }
}
