//! Signed tenant requests through the real controller and disposable sidecars.
use crate::common::{admin, op, send_unix, tenant_a, tenant_b, Req, Start};
use crate::slots::{
    approved, consent, image, install, installed_on, manifest, real_now, slot, slot_node,
    tenant_post, wait_for,
};
use crate::support::{pods_with_work, WorkNode};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixListener;
use stratum_controller::ManualClock;
use stratum_work_wire::proxy::EXCHANGE_PATH;

const PATH: &str = "/api/v1/sessions/voice";

fn approve(work: &WorkNode, byte: u8, tool: &str) -> String {
    work.runner.add_image(image(byte), Vec::new());
    let mut package = manifest(&image(byte), "none");
    package["profile"] = json!("sidecar");
    package["tools"] = json!([tool]);
    let body =
        json!({"node":work.node.did.to_string(),"operation_id":op("approve"),"manifest":package});
    let result = work.node.admin_post(
        &admin(),
        "/api/v1/applications",
        body.to_string().as_bytes(),
    );
    assert_eq!(result.status, 200, "{}", result.text());
    result.json()["application"]
        .as_str()
        .expect("application")
        .to_owned()
}

fn setup(path: std::path::PathBuf) -> (WorkNode, [String; 2]) {
    setup_with(path, None)
}

/// As [`setup`], with the controller given `attestation` as its
/// `--provider-attestation-key` file when there is one.
fn setup_with(
    path: std::path::PathBuf,
    attestation: Option<std::path::PathBuf>,
) -> (WorkNode, [String; 2]) {
    let work = slot_node(vec![slot("slot0")]);
    let job = approved(&work, 0x55, "write");
    installed_on(&work.node, &tenant_a(), &job, "write", "slot0");
    let speech = approve(&work, 0x56, "shared_speech");
    let asr = approve(&work, 0x57, "shared_transcribe");
    let pins = format!("1:{speech}:{asr}").parse().expect("operator pins");
    let WorkNode {
        node,
        runner,
        pod,
        volume,
    } = work;
    node.stop();
    let pods = pods_with_work(&volume, pod.upstream());
    let mut start = Start::new(&volume, &pod);
    start.clock = ManualClock::new(real_now());
    let node = start
        .tune(move |o| {
            let o = o
                .with_pods(pods)
                .with_provider_socket(path)
                .with_session_voice(pins);
            match attestation {
                Some(key) => o.with_provider_attestation_key(key),
                None => o,
            }
        })
        .run();
    (
        WorkNode {
            node,
            runner,
            pod,
            volume,
        },
        [speech, asr],
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Pause {
    Worker,
    Broker,
    After,
}

fn invoke(
    pause: Pause,
    work: &WorkNode,
    app: &str,
    tool: &str,
    body: &Value,
    listener: &UnixListener,
) -> Value {
    invoke_frame(pause, work, app, tool, body, listener).0
}

/// As [`invoke`], also returning the frame the broker received (null when
/// none was sent).
fn invoke_frame(
    pause: Pause,
    work: &WorkNode,
    app: &str,
    tool: &str,
    body: &Value,
    listener: &UnixListener,
) -> (Value, Value) {
    let node = &work.node;
    let request = node.tenant_req(&tenant_a(), "POST", PATH, Some(body.to_string().as_bytes()));
    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("proxy");
    let created = install(node, &tenant_a(), app, "none");
    assert_eq!(
        consent(node, &tenant_a(), &created).status,
        200,
        "consent is active"
    );
    let mut lease = None;
    wait_for("sidecar lease", || {
        proxy.poll(0).expect("hold");
        lease = node
            .store()
            .current_leases_of(tenant_a().public())
            .expect("leases")
            .into_iter()
            .find(|l| {
                l.installation_id() == created.id && l.state() == stratum_store::LeaseState::Started
            });
        lease.is_some()
    });
    let lease = lease.expect("lease");
    let exchange = |reply: Value| {
        let b = json!({"lease":lease.id(),"exchange":{"reply":reply}}).to_string();
        send_unix(
            &work.proxy_socket(),
            &Req::post(EXCHANGE_PATH, b.as_bytes()),
        )
    };
    assert_eq!(exchange(Value::Null).status, 200, "worker poll");
    let (output, sent) = std::thread::scope(|scope| {
        let result = scope.spawn(|| node.tenant(&request));
        let mut call = Value::Null;
        wait_for("sidecar command", || {
            call = exchange(Value::Null).json();
            !call.is_null()
        });
        assert_eq!(call["tool"], tool, "fixed tool");
        check_arguments(&call, tool);
        if pause == Pause::Worker {
            check_paused(work, &created.id, body);
        }
        let reply = json!({"id":call["id"],"failed":false,"output":{"dispatch":true}});
        let status = exchange(reply).status;
        if pause == Pause::Worker {
            let refused = result.join().expect("request");
            assert_eq!(refused.status, 409, "paused before dispatch");
            assert!(listener.accept().is_err(), "no broker dispatch after pause");
            return (Value::Null, Value::Null);
        }
        assert_eq!(status, 200, "veto cleared");
        let mut peer = None;
        wait_for("broker connection", || {
            peer = listener.accept().ok();
            peer.is_some()
        });
        let (mut socket, _) = peer.expect("socket");
        let mut input = Vec::new();
        socket.read_to_end(&mut input).expect("read");
        let frame: Value = serde_json::from_slice(&input).expect("broker request");
        check_frame(&frame, &call, app, &created.id);
        let output = broker(&frame);
        if pause == Pause::Broker {
            check_paused(work, &created.id, body);
        }
        let response = json!({"dispatch":frame["dispatch"],"output":output});
        socket
            .write_all(response.to_string().as_bytes())
            .expect("response");
        drop(socket);
        let answer = result.join().expect("request");
        if pause == Pause::Broker {
            assert_eq!(answer.status, 409, "paused during dispatch");
            assert!(
                !answer
                    .text()
                    .contains(output["data"].as_str().expect("audio")),
                "no released audio"
            );
            return (Value::Null, frame);
        }
        assert_eq!(answer.status, 200, "accepted voice response");
        assert_eq!(
            answer.header("cache-control"),
            Some("no-store"),
            "never cache private speech"
        );
        assert_eq!(answer.json(), output, "only provider output");
        (output, frame)
    });
    assert_eq!(node.tenant(&request).status, 409, "refuse replay");
    if pause == Pause::After {
        check_paused(work, &created.id, body);
    }
    (output, sent)
}

fn check_arguments(call: &Value, tool: &str) {
    let q = &call["arguments"]["stratum_provider"];
    assert_eq!(q["data_class"], "private", "private data only");
    if tool == "shared_speech" {
        assert_eq!(q["voice"], "jarvis", "explicit Jarvis alias");
    } else {
        assert!(q.get("voice").is_none(), "no transcription selector");
    }
}

fn check_paused(work: &WorkNode, id: &str, body: &Value) {
    let node = &work.node;
    let stop = format!("/api/v1/installations/{id}/service");
    assert_eq!(
        tenant_post(
            node,
            &tenant_a(),
            &stop,
            &json!({"operation_id":op("stop"),"running":false})
        )
        .status,
        200,
        "stop service"
    );
    assert_eq!(
        tenant_post(node, &tenant_a(), PATH, body).status,
        409,
        "paused tool refused"
    );
}

fn broker(frame: &Value) -> Value {
    if frame["tool"] == "shared_speech" {
        let wav=b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\xc0\x5d\0\0\x80\xbb\0\0\x02\0\x10\0data\x02\0\0\0\0\0";
        json!({"mimeType":"audio/wav","data":STANDARD.encode(wav)})
    } else {
        json!({"text":"Test response"})
    }
}

fn clip(_audio: &Value) -> String {
    let mut b = vec![0; 28];
    b[..4].copy_from_slice(b"OggS");
    b.extend_from_slice(b"OpusHead\x01\x01");
    STANDARD.encode(b)
}

#[test]
fn signed_voice_requires_workspace_live_consent_and_fresh_signature() {
    let tmp = tempfile::tempdir_in("/tmp").expect("private test");
    let path = tmp.path().join("test.sock");
    let listener = UnixListener::bind(&path).expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let (work, [speech, asr]) = setup(path);
    let node = &work.node;
    let tts =
        json!({"op":"speak","voice":"jarvis","text":"Please open the project on the laptop."});
    assert_eq!(
        tenant_post(node, &tenant_b(), PATH, &tts).status,
        403,
        "no assigned slot"
    );
    assert_eq!(
        tenant_post(node, &tenant_a(), PATH, &tts).status,
        409,
        "no installation"
    );
    let mut bad = tts.clone();
    bad["url"] = json!("https://example.invalid");
    assert_eq!(
        tenant_post(node, &tenant_a(), PATH, &bad).status,
        400,
        "arbitrary URL rejected"
    );
    let audio = invoke(
        Pause::After,
        &work,
        &speech,
        "shared_speech",
        &tts,
        &listener,
    );
    let stt = json!({"op":"transcribe","data":clip(&audio)});
    let transcript = invoke(
        Pause::After,
        &work,
        &asr,
        "shared_transcribe",
        &stt,
        &listener,
    );
    assert!(transcript["text"].is_string(), "editable text only");
    assert!(listener.accept().is_err(), "no extra dispatch");
    for name in ["stratum.db", "stratum.db-wal"] {
        let path = work.volume.state.join(name);
        if name.ends_with("-wal") && !path.exists() {
            continue;
        }
        let bytes = std::fs::read(path).expect("test state");
        let state = String::from_utf8_lossy(&bytes);
        for secret in [
            &tts["text"],
            &stt["data"],
            &audio["data"],
            &transcript["text"],
        ] {
            assert!(
                !state.contains(secret.as_str().expect("test content")),
                "voice content in persistent state"
            );
        }
    }
}

#[test]
fn attach_advertises_voice_only_to_a_member_with_both_ready_tools() {
    let tmp = tempfile::tempdir_in("/tmp").expect("private test");
    let path = tmp.path().join("provider.sock");
    let _listener = UnixListener::bind(&path).expect("test broker");
    let (work, apps) = setup(path);
    let node = &work.node;
    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("proxy");
    let advertised = || {
        node.clock.advance(1);
        let response = tenant_post(
            node,
            &tenant_a(),
            "/api/v1/sessions/attach",
            &json!({"session":"main"}),
        );
        assert_eq!(
            response.status, 200,
            "voice availability must not block attach"
        );
        response.json().get("voice").cloned()
    };
    assert_eq!(advertised(), None, "no sidecars");
    let mut installed = Vec::new();
    for app in apps {
        let item = install(node, &tenant_a(), &app, "none");
        assert_eq!(consent(node, &tenant_a(), &item).status, 200, "consent");
        installed.push(item.id);
        wait_for("all declared sidecars live", || {
            proxy.poll(0).expect("hold");
            let leases = node
                .store()
                .current_leases_of(tenant_a().public())
                .expect("leases");
            installed.iter().all(|id| {
                let Some(lease) = leases.iter().find(|l| {
                    l.installation_id() == id && l.state() == stratum_store::LeaseState::Started
                }) else {
                    return false;
                };
                let body = json!({"lease":lease.id(),"exchange":{"reply":null}}).to_string();
                send_unix(
                    &work.proxy_socket(),
                    &Req::post(EXCHANGE_PATH, body.as_bytes()),
                )
                .status
                    == 200
            })
        });
        assert_eq!(
            advertised(),
            (installed.len() == 2).then_some(json!(true)),
            "both tools required"
        );
    }
    let path = format!("/api/v1/installations/{}/service", installed[0]);
    assert_eq!(
        tenant_post(
            node,
            &tenant_a(),
            &path,
            &json!({"operation_id":op("pause"),"running":false})
        )
        .status,
        200,
        "pause"
    );
    assert_eq!(advertised(), None, "withdraw readiness on pause");
}

fn check_frame(frame: &Value, call: &Value, app: &str, id: &str) {
    assert_eq!(
        frame["request"], call["arguments"],
        "signed arguments preserved"
    );
    assert_eq!(frame["dispatch"], call["id"], "the worker's dispatch id");
    assert_eq!(frame["application"], app, "pinned application");
    assert_eq!(frame["installation"], id, "current installation");
    assert_eq!(
        frame["owner"],
        tenant_a().public().to_hex(),
        "owner from signature"
    );
}

#[test]
fn pause_blocks_pending_dispatch_and_pending_audio() {
    for pause in [Pause::Worker, Pause::Broker] {
        let tmp = tempfile::tempdir_in("/tmp").expect("private test");
        let path = tmp.path().join("test.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let (work, [speech, _]) = setup(path);
        let tts = json!({"op":"speak","voice":"jarvis","text":"Ready."});
        let output = invoke(pause, &work, &speech, "shared_speech", &tts, &listener);
        assert!(output.is_null(), "paused call returned output");
    }
}

/// The controller's attestation key, for the attested voice test.
const ATTESTATION_KEY: &str = "4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b";

/// Speech and transcription frames go through the same builder as other
/// provider frames; with `--provider-attestation-key` each carries the
/// controller's attestation of exactly its owner, generation, dispatch,
/// tool and operation, and no call binding (the input is text or audio,
/// not JSON). Without the key, the frame carries no attestation (the other
/// tests here).
#[test]
fn voice_frames_carry_the_controllers_attestation_when_a_key_is_given() {
    use std::os::unix::fs::PermissionsExt as _;
    use stratum_node_core::{NostrSecretKey, UnixTime};
    use stratum_work_wire::attest;

    let tmp = tempfile::tempdir_in("/tmp").expect("private test");
    let path = tmp.path().join("test.sock");
    let key_file = tmp.path().join("attestation.key");
    std::fs::write(&key_file, ATTESTATION_KEY).expect("key");
    std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).expect("mode");
    let controller = NostrSecretKey::from_hex(ATTESTATION_KEY)
        .expect("key")
        .public();
    let listener = UnixListener::bind(&path).expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let (work, [speech, asr]) = setup_with(path, Some(key_file));
    let tts = json!({"op":"speak","voice":"jarvis","text":"Ready when you are."});
    let (audio, frame) = invoke_frame(
        Pause::After,
        &work,
        &speech,
        "shared_speech",
        &tts,
        &listener,
    );
    let stt = json!({"op":"transcribe","data":clip(&audio)});
    let (_, heard) = invoke_frame(
        Pause::After,
        &work,
        &asr,
        "shared_transcribe",
        &stt,
        &listener,
    );
    for (frame, tool, op) in [
        (&frame, "shared_speech", None),
        (&heard, "shared_transcribe", Some("audio/ogg")),
    ] {
        let json = frame["attestation"].as_str().expect("an attestation");
        let at = attest::verify(json, &controller, UnixTime::from_secs(real_now()))
            .expect("signed by the controller's key, and fresh");
        assert_eq!(at.actor, tenant_a().public().to_hex(), "{tool}: owner");
        assert_eq!(Some(at.generation), frame["generation"].as_u64(), "{tool}");
        assert_eq!(
            Some(at.dispatch.as_str()),
            frame["dispatch"].as_str(),
            "{tool}"
        );
        assert_eq!(at.tool, tool);
        assert_eq!(at.op.as_deref(), op, "{tool}: operation");
        assert_eq!(at.call, None, "{tool}: text or audio input is not bound");
        // Nothing but the attestation was added to the frame.
        let mut keys: Vec<&str> = frame
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "application",
                "attestation",
                "dispatch",
                "generation",
                "installation",
                "lease",
                "owner",
                "request",
                "tool"
            ],
            "{tool}"
        );
        let other = NostrSecretKey::from_hex(&"4c".repeat(32))
            .expect("key")
            .public();
        assert!(
            attest::verify(json, &other, UnixTime::from_secs(real_now())).is_err(),
            "{tool}: not another key's"
        );
    }
}
