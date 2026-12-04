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
//! - E3b.11a: scaled gate rate limits against real `solid-pod-rs-server` with
//!   `SOLID_POD_NIP98_REPLAY_MAX_SIZE=1000` (with negative control proving
//!   401 replay-cache exhaustion without limits, and zero 401s + 429s with
//!   scaled limits).
//! - E3b.33: `deploy/compose.yml` networks, mounts, ports and profiles check.
//! - E3b.35a: stopping real `stratum-signer` degrades `/readyz` while
//!   `stratum-gate` keeps serving member pod traffic unaffected.

#![expect(clippy::too_many_lines, reason = "multi-step end-to-end scenarios")]

use std::collections::BTreeMap;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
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
use crate::support::stack::{Dirs, Stack, Tenant};
use crate::support::{eventually, now_secs, path_str, random_hex16, AUTHORITY, ORIGIN};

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

    // 7. E3b.9 compatibility: a Step 3a gate (whose directory parser ignores
    //    `app_keys` and holds only `members`) continues serving members while
    //    refusing the application key with 403 `not_member`.
    let compat_run = tempfile::tempdir().expect("compat run dir");
    let (stop_sock, sock_thread) =
        start_static_gate_sock(compat_run.path(), std::slice::from_ref(&a.pk));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("rt");
    let compat_gate = rt
        .block_on(stratum_gate::start(
            GateOptions::new(stack.pod_addr().to_string(), compat_run.path())
                .with_listen("127.0.0.1:0".parse().expect("addr")),
        ))
        .expect("start step3a-compat gate");
    let compat_addr = compat_gate.local_addr();
    // Wait for compat gate to load the member directory; member A succeeds.
    eventually(
        "compat gate serves member A",
        Duration::from_secs(10),
        || {
            let resp = http::exchange(
                compat_addr,
                &a.signed_request("GET", &a.pod("notes/item.txt"), None),
            );
            (resp.status == 200).then_some(())
        },
    );
    // Application key is refused 403 `forbidden` ("not an active member" /
    // decision `not_member`) on the Step 3a-style gate.
    let app_on_old_gate = send_app(compat_addr, "GET", &a.pod("notes/item.txt"), None);
    assert_eq!(
        (app_on_old_gate.status, app_on_old_gate.code().as_deref()),
        (403, Some("forbidden")),
        "Step 3a gate refuses app key as forbidden/not_member: {}",
        app_on_old_gate.text()
    );
    assert!(
        app_on_old_gate.text().contains("not an active member"),
        "Step 3a gate refusal message names non-member: {}",
        app_on_old_gate.text()
    );
    rt.block_on(compat_gate.shutdown());
    stop_sock.store(true, Ordering::Relaxed);
    let _ = sock_thread.join();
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
    let status_rec = stack.admin(&["--json", "status"]).ok().json();
    assert_eq!(status_rec["status"], "ready");
    assert_eq!(status_rec["signer"]["reachable"], true);
    let boot2 = status_rec["signer"]["boot"]
        .as_str()
        .expect("restarted boot")
        .to_owned();
    assert_ne!(boot1, boot2, "signer restart changes boot id");
}

/// Real `solid-pod-rs-server` launched directly with a test-only
/// `SOLID_POD_NIP98_REPLAY_MAX_SIZE` for E3b.11a.
struct ScaledPod {
    child: Child,
    addr: SocketAddr,
    admin_key: String,
    _dir: tempfile::TempDir,
}

impl ScaledPod {
    fn start(replay_max_size: usize) -> Self {
        let dir = tempfile::tempdir().expect("pod temp dir");
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").expect("bind");
            l.local_addr().expect("addr").port()
        };
        let admin_key = "ab".repeat(32);
        let child = Command::new(&binaries().pod_server)
            .env_clear()
            .env("JSS_HOST", "127.0.0.1")
            .env("JSS_PORT", port.to_string())
            .env("JSS_ROOT", dir.path())
            .env("JSS_BASE_URL", ORIGIN)
            .env("JSS_PUBLIC_BASE_URL", ORIGIN)
            .env("SOLID_ADMIN_KEY", &admin_key)
            .env("SOLID_ALLOWED_ORIGINS", ORIGIN)
            .env("RUST_LOG", "warn")
            .env(
                "SOLID_POD_NIP98_REPLAY_MAX_SIZE",
                replay_max_size.to_string(),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn solid-pod-rs-server");
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let deadline = Instant::now() + Duration::from_secs(30);
        while TcpStream::connect(addr).is_err() {
            assert!(Instant::now() < deadline, "scaled pod did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        Self {
            child,
            addr,
            admin_key,
            _dir: dir,
        }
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

/// Minimal `gate.sock` stand-in serving a static active-member directory for
/// E3b.11a's scaled rate-limit & negative-control runs.
fn start_static_gate_sock(
    run_dir: &Path,
    members: &[String],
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
    let payload = serde_json::json!({
        "epoch": "0123456789abcdef0123456789abcdef",
        "rev": 1,
        "lease_secs": 300,
        "canonical_origin": ORIGIN,
        "pod_writes": "open",
        "members": member_entries,
        "app_keys": [],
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

/// E3b.11a: scaled gate rate limits (1/10th) against real `solid-pod-rs-server`
/// with `SOLID_POD_NIP98_REPLAY_MAX_SIZE=1000`, plus a negative control with
/// rate limits disabled proving the pod server returns 401 once the 1,000-entry
/// replay cache fills.
#[test]
fn e3b_11a_rate_limits_prevent_replay_cache_exhaustion_against_real_pod_server() {
    let keys: Vec<NostrSecretKey> = (1u8..=6)
        .map(|b| NostrSecretKey::from_hex(&format!("{b:02x}").repeat(32)).expect("key"))
        .collect();
    let pks: Vec<String> = keys.iter().map(|k| k.public().to_hex()).collect();

    let run_burst = |limits: Option<PodRateLimits>,
                     max_requests_per_thread: usize,
                     max_duration: Duration|
     -> (usize, usize, usize) {
        let pod = ScaledPod::start(1000);
        for pk in &pks {
            pod.provision(pk);
        }
        let run_dir = tempfile::tempdir().expect("run dir");
        let (stop_sock, sock_thread) = start_static_gate_sock(run_dir.path(), &pks);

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

        // Wait until gate loads the directory (first signed request succeeds).
        eventually(
            "gate loads static directory",
            Duration::from_secs(10),
            || {
                let target = format!("/pods/{}/", pks[0]);
                let nonce = random_hex16();
                let auth = http::sign_with_tags(
                    &keys[0],
                    "GET",
                    &format!("{ORIGIN}{target}"),
                    None,
                    now_secs(),
                    &[["nonce", &nonce]],
                );
                let req =
                    http::request("GET", &target, AUTHORITY, &[("Authorization", &auth)], None);
                let resp = http::exchange(gate_addr, &req);
                (resp.status == 200).then_some(())
            },
        );

        let ok_count = Arc::new(AtomicUsize::new(0));
        let rate_limited_count = Arc::new(AtomicUsize::new(0));
        let pod_401_count = Arc::new(AtomicUsize::new(0));
        let deadline = Instant::now() + max_duration;

        std::thread::scope(|s| {
            for (idx, secret) in keys.iter().enumerate() {
                let pk = pks[idx].clone();
                let ok = Arc::clone(&ok_count);
                let rl = Arc::clone(&rate_limited_count);
                let u401 = Arc::clone(&pod_401_count);
                s.spawn(move || {
                    let target = format!("/pods/{pk}/");
                    let url = format!("{ORIGIN}{target}");
                    for _ in 0..max_requests_per_thread {
                        if Instant::now() >= deadline {
                            break;
                        }
                        let nonce = random_hex16();
                        let auth = http::sign_with_tags(
                            secret,
                            "GET",
                            &url,
                            None,
                            now_secs(),
                            &[["nonce", &nonce]],
                        );
                        let req = http::request(
                            "GET",
                            &target,
                            AUTHORITY,
                            &[("Authorization", &auth)],
                            None,
                        );
                        if let Some(resp) = http::try_exchange(gate_addr, &req) {
                            match resp.status {
                                200 => {
                                    ok.fetch_add(1, Ordering::Relaxed);
                                }
                                429 => {
                                    rl.fetch_add(1, Ordering::Relaxed);
                                }
                                401 => {
                                    u401.fetch_add(1, Ordering::Relaxed);
                                }
                                _ => {}
                            }
                        }
                    }
                });
            }
        });

        rt.block_on(gate.shutdown());
        stop_sock.store(true, Ordering::Relaxed);
        let _ = sock_thread.join();
        (
            ok_count.load(Ordering::Relaxed),
            rate_limited_count.load(Ordering::Relaxed),
            pod_401_count.load(Ordering::Relaxed),
        )
    };

    // 1. Negative control: limits disabled -> 6 threads easily exceed 1,000
    //    requests and the real pod server returns 401 when its replay cache fills!
    let (neg_ok, neg_429, neg_401) = run_burst(None, 220, Duration::from_secs(20));
    assert_eq!(neg_429, 0, "no 429s when limits disabled");
    assert!(
        neg_ok >= 990 && neg_401 > 0,
        "negative control must hit pod replay-cache 401: ok={neg_ok} 401={neg_401}"
    );

    // 2. Positive test: 1/10th scaled limits (1/s burst 2 per principal,
    //    2/s burst 2 app keys, 4/s burst 4 node) -> zero 401s, many 429s,
    //    and accepted requests strictly bounded well below 1,000.
    let scaled = PodRateLimits {
        per_principal_rate: 1,
        per_principal_burst: 2,
        app_keys_rate: 2,
        app_keys_burst: 2,
        node_rate: 4,
        node_burst: 4,
    };
    let (pos_ok, pos_429, pos_401) = run_burst(Some(scaled), 120, Duration::from_secs(4));
    assert_eq!(
        pos_401, 0,
        "scaled rate limits must produce zero 401s from pod server: ok={pos_ok} 429={pos_429} 401={pos_401}"
    );
    assert!(
        pos_429 > 50,
        "excess load must receive 429 from gate: ok={pos_ok} 429={pos_429}"
    );
    assert!(
        pos_ok <= 30,
        "4 req/s + burst 4 over 4s stays strictly bounded: ok={pos_ok}"
    );
}

/// Minimal structured view of one service block in `deploy/compose.yml`.
#[derive(Debug, Default)]
struct ComposeService {
    network_mode: Option<String>,
    networks: Vec<String>,
    volumes: Vec<String>,
    ports: Vec<String>,
    profiles: Vec<String>,
    command: Vec<String>,
}

/// Parses the `services:` and `networks:` sections of `deploy/compose.yml`
/// (a fixed, clean YAML layout maintained in this repo).
fn parse_compose(text: &str) -> (BTreeMap<String, ComposeService>, BTreeMap<String, bool>) {
    let mut services: BTreeMap<String, ComposeService> = BTreeMap::new();
    let mut networks_internal: BTreeMap<String, bool> = BTreeMap::new();
    let mut section = "";
    let mut current_service: Option<String> = None;
    let mut current_field = "";
    let mut current_network: Option<String> = None;

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = raw_line.len() - raw_line.trim_start().len();
        if indent == 0 {
            current_service = None;
            current_network = None;
            current_field = "";
            if let Some(key) = trimmed.strip_suffix(':') {
                section = key;
            }
            continue;
        }
        if section == "services" {
            if indent == 2 {
                if let Some(name) = trimmed.strip_suffix(':') {
                    current_service = Some(name.to_owned());
                    services.entry(name.to_owned()).or_default();
                    current_field = "";
                }
            } else if indent == 4 {
                if let Some(ref svc_name) = current_service {
                    let svc = services.get_mut(svc_name).expect("svc");
                    if let Some((k, v)) = trimmed.split_once(':') {
                        let k = k.trim();
                        let v = v.trim();
                        if k == "network_mode" {
                            svc.network_mode = Some(v.to_owned());
                            current_field = "";
                        } else if v.is_empty() {
                            current_field = k;
                        } else {
                            current_field = "";
                        }
                    }
                }
            } else if indent >= 6 {
                if let Some(ref svc_name) = current_service {
                    let svc = services.get_mut(svc_name).expect("svc");
                    if let Some(item) = trimmed.strip_prefix("- ") {
                        let val = item.trim().trim_matches('"').to_owned();
                        match current_field {
                            "networks" => svc.networks.push(val),
                            "volumes" => svc.volumes.push(val),
                            "ports" => svc.ports.push(val),
                            "profiles" => svc.profiles.push(val),
                            "command" => svc.command.push(val),
                            _ => {}
                        }
                    }
                }
            }
        } else if section == "networks" {
            if indent == 2 {
                if let Some(name) = trimmed.strip_suffix(':') {
                    current_network = Some(name.to_owned());
                    networks_internal.entry(name.to_owned()).or_insert(false);
                }
            } else if indent == 4 && trimmed == "internal: true" {
                if let Some(ref net) = current_network {
                    networks_internal.insert(net.clone(), true);
                }
            }
        }
    }
    (services, networks_internal)
}

/// E3b.33: reads `deploy/compose.yml` and asserts the Step 3b-1 networks,
/// mounts, ports and profile-gating table.
#[test]
fn e3b_33_compose_networks_and_mounts_match_contract() {
    let compose_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../deploy/compose.yml");
    let text = std::fs::read_to_string(&compose_path).expect("read deploy/compose.yml");
    let (services, networks) = parse_compose(&text);

    // proxy-gate is internal.
    assert_eq!(
        networks.get("proxy-gate"),
        Some(&true),
        "proxy-gate must be an internal network"
    );

    // Signer and offline one-offs have network_mode: none and no networks/ports.
    for name in ["signer", "signer-recipients", "keymove", "restore", "purge"] {
        let svc = services
            .get(name)
            .unwrap_or_else(|| panic!("service {name} missing from compose.yml"));
        assert_eq!(
            svc.network_mode.as_deref(),
            Some("none"),
            "{name} must have network_mode: none"
        );
        assert!(svc.networks.is_empty(), "{name} must join no networks");
        assert!(svc.ports.is_empty(), "{name} must publish no ports");
    }

    // Profile-gated one-offs stay out of `docker compose up`.
    for name in ["signer-recipients", "keymove", "restore", "purge"] {
        let svc = &services[name];
        assert!(!svc.profiles.is_empty(), "{name} must be profile-gated");
    }

    // Running (non-profile) services mount rules:
    let running: Vec<(&String, &ComposeService)> = services
        .iter()
        .filter(|(_, svc)| svc.profiles.is_empty())
        .collect();
    let mounts_volume = |svc: &ComposeService, vol: &str| -> bool {
        svc.volumes
            .iter()
            .any(|v| v.starts_with(&format!("{vol}:")))
    };

    // Only signer (among always-on services) mounts `keys`.
    let keys_mounters: Vec<&str> = running
        .iter()
        .filter(|(_, svc)| mounts_volume(svc, "keys"))
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        keys_mounters,
        ["signer"],
        "only signer mounts keys among always-on services"
    );

    // Only signer (rw) and node (ro) mount `signer-admin`.
    let admin_mounters: Vec<&str> = running
        .iter()
        .filter(|(_, svc)| mounts_volume(svc, "signer-admin"))
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        admin_mounters,
        ["node", "signer"],
        "only node and signer mount signer-admin"
    );
    assert!(
        services["node"]
            .volumes
            .iter()
            .any(|v| v == "signer-admin:/run/signer-admin:ro"),
        "node mounts signer-admin read-only"
    );

    // Only signer mounts `signer-app` in 3b-1 (proxy joins in 3b-2).
    let app_mounters: Vec<&str> = running
        .iter()
        .filter(|(_, svc)| mounts_volume(svc, "signer-app"))
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        app_mounters,
        ["signer"],
        "only signer mounts signer-app in 3b-1"
    );

    // Gate joins gate-pod, gate-edge, proxy-gate, passes --proxy-listen,
    // mounts only run:ro, and publishes only 7461 on 127.0.0.1.
    let gate = &services["gate"];
    assert_eq!(
        gate.networks,
        ["gate-pod", "gate-edge", "proxy-gate"],
        "gate networks"
    );
    assert_eq!(
        gate.volumes,
        ["run:/var/lib/stratum-run:ro"],
        "gate mounts only run:ro"
    );
    assert_eq!(
        gate.ports.len(),
        1,
        "gate adds no new published port: {:?}",
        gate.ports
    );
    assert!(
        gate.ports[0].starts_with("127.0.0.1:") && gate.ports[0].ends_with(":7461"),
        "gate publishes only 7461 on loopback: {:?}",
        gate.ports
    );
    assert!(
        gate.command.iter().any(|c| c == "--proxy-listen"),
        "gate runs with --proxy-listen"
    );

    // Offline one-off mounts:
    assert!(mounts_volume(&services["keymove"], "state"));
    assert!(mounts_volume(&services["keymove"], "keys"));
    assert!(mounts_volume(&services["signer-recipients"], "keys"));
    assert!(!mounts_volume(&services["signer-recipients"], "state"));
    assert!(mounts_volume(&services["restore"], "keys"));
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
