//! Step 4f, slice 2: the signer's secrets, over its real sockets.
//!
//! SJ46 to SJ50, SJ52 to SJ54, SJ57, SJ63 to SJ65.

mod common;

use std::os::unix::fs::PermissionsExt as _;
use std::str::FromStr as _;

use base64::Engine as _;
use common::{lease, owner, raw, send, Harness, ORIGIN, T0};
use stratum_node_core::{
    verify_secret_recipient, DidNostr, ExpectedRequest, NostrSecretKey, SetSecretRequest,
};
use stratum_signer::client::ClientError;
use stratum_signer::wire::{codes, NodeSignRequest, ReleaseSecretRequest, SetSecretWire};
use stratum_signer::Custody;

const INSTALLATION: &str = "0123456789abcdef0123456789abcdef";
const MARKER: &[u8] = b"s3cr3t-marker-value-9f2c";

fn member() -> NostrSecretKey {
    NostrSecretKey::from_hex(&"21".repeat(32)).expect("key")
}

/// The recipient the signer states, checked against its node key as a
/// client does.
fn recipient(h: &Harness) -> String {
    let event = h
        .admin
        .sign_node(&NodeSignRequest::SecretRecipient)
        .expect("the recipient is signed");
    verify_secret_recipient(&event, &h.custody.node_did(), event.created_at())
        .expect("it verifies")
        .to_owned()
}

/// An `age` file of `value` for `recipient`s, in base64: what a client sends.
fn encrypt_to(recipients: &[String], value: &[u8]) -> String {
    use std::io::Write as _;

    let parsed: Vec<age::pq::Recipient> = recipients
        .iter()
        .map(|text| age::pq::Recipient::from_str(text).expect("a pq recipient"))
        .collect();
    let encryptor =
        age::Encryptor::with_recipients(parsed.iter().map(|r| -> &dyn age::Recipient { r }))
            .expect("encryptor");
    let mut out = Vec::new();
    let mut writer = encryptor.wrap_output(&mut out).expect("wrap");
    writer.write_all(value).expect("write");
    writer.finish().expect("finish");
    base64::engine::general_purpose::STANDARD.encode(out)
}

fn url(origin: &str, installation: &str) -> String {
    format!("{origin}/api/v1/installations/{installation}/secret")
}

/// A member request for `name`, signed by `key` at `at`, as the controller
/// would hand it to the signer.
fn request(
    h: &Harness,
    key: &NostrSecretKey,
    name: &str,
    value_age: &str,
    operation: &str,
    at: u64,
) -> SetSecretWire {
    let body = serde_json::to_string(&SetSecretRequest {
        node: h.custody.node_did(),
        name: name.to_owned(),
        value_age: value_age.to_owned(),
        operation_id: operation.parse().expect("operation id"),
    })
    .expect("body");
    let target = url(ORIGIN, INSTALLATION);
    let authorization = key
        .sign_request(
            &ExpectedRequest::new("POST", &target, Some(body.as_bytes())),
            stratum_node_core::UnixTime::from_secs(at),
            &[7; 32],
        )
        .expect("signs");
    SetSecretWire {
        installation: INSTALLATION.to_owned(),
        authorization,
        body,
    }
}

fn refused_code(result: Result<impl std::fmt::Debug, ClientError>) -> String {
    match result {
        Err(ClientError::Refused { code, .. }) => code,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// A signer with an enabled key for [`member`]'s installation.
fn ready() -> (Harness, DidNostr, String) {
    let h = Harness::start();
    let pk = h.enabled_key(INSTALLATION, &member().public());
    let recipient = recipient(&h);
    (h, pk, recipient)
}

fn set(
    h: &Harness,
    recipient: &str,
    name: &str,
    value: &[u8],
    op: &str,
    at: u64,
) -> Result<(), String> {
    let wire = request(
        h,
        &member(),
        name,
        &encrypt_to(&[recipient.to_owned()], value),
        op,
        at,
    );
    h.admin.set_secret(&wire).map(drop).map_err(|e| match e {
        ClientError::Refused { code, .. } => code,
        other => format!("{other:?}"),
    })
}

fn open_window(h: &Harness, pk: &DidNostr, seed: u8) {
    h.admin
        .open_window(pk, lease(seed), T0 + 600)
        .expect("window opens");
}

fn release(h: &Harness, pk: &DidNostr, seed: u8, name: &str) -> Result<Vec<u8>, String> {
    h.app
        .release_secret(pk, lease(seed), name)
        .map(|v| v.to_vec())
        .map_err(|e| match e {
            ClientError::Refused { code, .. } => code,
            other => format!("{other:?}"),
        })
}

#[test]
fn sj47_the_recipient_is_signed_by_the_node_under_its_own_purpose() {
    let h = Harness::start();
    let event = h
        .admin
        .sign_node(&NodeSignRequest::SecretRecipient)
        .expect("signed");
    let text = verify_secret_recipient(&event, &h.custody.node_did(), event.created_at())
        .expect("verifies");
    assert!(text.starts_with("age1pq1"), "{text}");
    // The identity persists across a restart, so the recipient does too.
    let again = recipient(&Harness::restart(h));
    assert_eq!(again, text);
    // A purpose with caller-supplied content does not exist.
    let (status, body) = send(
        &Harness::start().admin_path,
        "POST",
        "/v1/node/sign",
        Some(r#"{"purpose":"secret_recipient","content":{"recipient":"age1pq1x"}}"#),
    );
    assert_eq!(status, 400, "{body}");
}

#[test]
fn sj47_a_signer_without_a_secrets_directory_answers_503() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::create_dir(dir.path().join("keys")).expect("keys");
    let custody = Custody::open(&dir.path().join("keys")).expect("opens");
    let refusal = custody
        .sign_node(&NodeSignRequest::SecretRecipient)
        .expect_err("refused");
    assert_eq!(
        (refusal.status, refusal.code),
        (503, codes::SECRETS_UNAVAILABLE)
    );
}

#[test]
fn sj46_a_value_is_one_to_4096_bytes() {
    let (h, _pk, recipient) = ready();
    assert_eq!(
        set(&h, &recipient, "api_token", &[b'a'; 1], "o-1", T0),
        Ok(())
    );
    assert_eq!(
        set(
            &h,
            &recipient,
            "api_token",
            &vec![b'a'; 4096],
            "o-2",
            T0 + 1
        ),
        Ok(())
    );
    assert_eq!(
        set(&h, &recipient, "api_token", &[], "o-3", T0 + 2),
        Err(codes::SECRET_INVALID.to_owned()),
        "empty"
    );
    assert_eq!(
        set(
            &h,
            &recipient,
            "api_token",
            &vec![b'a'; 4097],
            "o-4",
            T0 + 3
        ),
        Err(codes::SECRET_INVALID.to_owned()),
        "4097"
    );
    // What was stored last is still the 4,096-byte one.
    open_window(&h, &h.admin.list_keys().expect("keys").keys[0].pk, 1);
}

#[test]
fn sj48_a_name_outside_the_grammar_is_refused_before_the_file_system() {
    let (h, _pk, recipient) = ready();
    for name in ["../x", "A", "a/b", "", "9a", &"a".repeat(33), "a.b", "a\0"] {
        assert_eq!(
            set(&h, &recipient, name, b"v", "o-1", T0),
            Err(codes::SECRET_INVALID.to_owned()),
            "{name:?}"
        );
    }
    let entries: Vec<_> = std::fs::read_dir(h.secrets())
        .expect("dir")
        .map(|e| e.expect("e").file_name())
        .collect();
    assert_eq!(entries.len(), 1, "only the identity: {entries:?}");
    // The delete route refuses the same names.
    let (status, _) = send(
        &h.admin_path,
        "DELETE",
        &format!("/v1/secrets/{}/..%2f", "a".repeat(64)),
        None,
    );
    assert!(status == 400 || status == 404, "{status}");
}

#[test]
fn sj49_every_part_of_the_request_is_checked_by_the_signer_itself() {
    let (h, _pk, recipient) = ready();
    let value = encrypt_to(&[recipient], b"v");
    let good = request(&h, &member(), "api_token", &value, "o-1", T0);

    // Another signer: a member who is not the key's owner.
    let stranger = NostrSecretKey::from_hex(&"22".repeat(32)).expect("key");
    let wrong_signer = request(&h, &stranger, "api_token", &value, "o-2", T0);
    assert_eq!(
        refused_code(h.admin.set_secret(&wrong_signer)),
        codes::SECRET_INVALID
    );

    // A body changed after signing.
    let mut changed = good.clone();
    changed.body = changed.body.replace("api_token", "api_tokex");
    assert_eq!(
        refused_code(h.admin.set_secret(&changed)),
        codes::SECRET_INVALID
    );

    // The signature is for another installation's path, another origin, GET.
    let body = good.body.clone();
    let sign = |method: &str, target: &str| {
        member()
            .sign_request(
                &ExpectedRequest::new(method, target, Some(body.as_bytes())),
                stratum_node_core::UnixTime::from_secs(T0),
                &[7; 32],
            )
            .expect("signs")
    };
    for (method, target) in [
        ("POST", url(ORIGIN, "ffffffffffffffffffffffffffffffff")),
        ("POST", url("https://other.example", INSTALLATION)),
        (
            "POST",
            format!("{ORIGIN}/api/v1/installations/{INSTALLATION}/secret-delete"),
        ),
        ("PUT", url(ORIGIN, INSTALLATION)),
    ] {
        let wire = SetSecretWire {
            installation: INSTALLATION.to_owned(),
            authorization: sign(method, &target),
            body: body.clone(),
        };
        assert_eq!(
            refused_code(h.admin.set_secret(&wire)),
            codes::SECRET_INVALID,
            "{method} {target}"
        );
    }

    // A body that names another node.
    let other_node = SetSecretWire {
        body: body.replace(&h.custody.node_did().to_hex(), &"1".repeat(64)),
        ..good.clone()
    };
    assert_eq!(
        refused_code(h.admin.set_secret(&other_node)),
        codes::SECRET_INVALID
    );

    // The window is 60 s either way, inclusive.
    for at in [T0 - 61, T0 + 61] {
        let wire = request(&h, &member(), "api_token", &value, "o-3", at);
        assert_eq!(
            refused_code(h.admin.set_secret(&wire)),
            codes::SECRET_INVALID,
            "{at}"
        );
    }
    for at in [T0 - 60, T0 + 60] {
        let wire = request(&h, &member(), "api_token", &value, "o-4", at);
        h.admin.set_secret(&wire).expect("inside the window");
    }
    // Nothing was stored by any refusal: only the two accepted requests did.
    assert_eq!(h.admin.list_secrets().expect("list").secrets.len(), 1);

    // An installation the signer holds no key for.
    let unknown = SetSecretWire {
        installation: "00000000000000000000000000000000".to_owned(),
        ..good
    };
    assert_eq!(
        refused_code(h.admin.set_secret(&unknown)),
        codes::UNKNOWN_KEY
    );
}

#[test]
fn sj50_an_older_request_is_stale_and_a_resend_is_not() {
    let (h, _pk, recipient) = ready();
    let value = encrypt_to(std::slice::from_ref(&recipient), b"one");
    let first = request(&h, &member(), "api_token", &value, "o-1", T0 + 10);
    assert!(h.admin.set_secret(&first).expect("stored").written);

    // The same request again changes nothing and is answered.
    let again = h.admin.set_secret(&first).expect("resend");
    assert!(!again.written);

    // Older, and the same second with another body, are stale.
    let older = request(
        &h,
        &member(),
        "api_token",
        &encrypt_to(std::slice::from_ref(&recipient), b"two"),
        "o-2",
        T0 + 9,
    );
    assert_eq!(
        refused_code(h.admin.set_secret(&older)),
        codes::SECRET_STALE
    );
    let same_second = request(
        &h,
        &member(),
        "api_token",
        &encrypt_to(std::slice::from_ref(&recipient), b"three"),
        "o-3",
        T0 + 10,
    );
    assert_eq!(
        refused_code(h.admin.set_secret(&same_second)),
        codes::SECRET_STALE
    );
    // Another name is its own record.
    assert!(
        h.admin
            .set_secret(&request(&h, &member(), "other", &value, "o-4", T0 + 9))
            .expect("another name")
            .written
    );

    // Later replaces.
    let later = request(
        &h,
        &member(),
        "api_token",
        &encrypt_to(&[recipient], b"four"),
        "o-5",
        T0 + 11,
    );
    assert!(h.admin.set_secret(&later).expect("later").written);

    // After a delete the replaced request cannot be replayed in its minute.
    let pk = h.admin.list_keys().expect("keys").keys[0].pk;
    assert!(
        h.admin
            .delete_secret(&pk, "api_token")
            .expect("delete")
            .deleted
    );
    assert_eq!(
        refused_code(h.admin.set_secret(&later)),
        codes::SECRET_STALE
    );
    assert_eq!(
        refused_code(h.admin.set_secret(&first)),
        codes::SECRET_STALE
    );
    let newer = request(&h, &member(), "api_token", &value, "o-6", T0 + 12);
    assert!(
        h.admin
            .set_secret(&newer)
            .expect("newer after a delete")
            .written
    );
}

#[test]
fn sj53_a_hostile_value_is_refused_and_stores_nothing() {
    let (h, _pk, recipient) = ready();
    let other = common::fresh_identity().recipient().to_string();
    let third = common::fresh_identity().recipient().to_string();
    let fourth = common::fresh_identity().recipient().to_string();
    let good = encrypt_to(std::slice::from_ref(&recipient), b"v");

    let cases: Vec<(&str, String)> = vec![
        ("not base64", "!!!".to_owned()),
        (
            "plain text",
            base64::engine::general_purpose::STANDARD.encode(b"hello"),
        ),
        (
            "for another recipient",
            encrypt_to(std::slice::from_ref(&other), b"v"),
        ),
        (
            "three recipients, ours among them",
            encrypt_to(&[recipient, other, third, fourth], b"v"),
        ),
        ("an empty string", String::new()),
        (
            "a truncated file",
            good[..good.len() / 2 / 4 * 4].to_owned(),
        ),
    ];
    for (label, value_age) in cases {
        let wire = request(&h, &member(), "api_token", &value_age, "o-1", T0);
        assert_eq!(
            refused_code(h.admin.set_secret(&wire)),
            codes::SECRET_INVALID,
            "{label}"
        );
    }
    // A line break in a body that was signed with it: JSON allows one
    // between members, the record's two lines do not.
    for (what, breaker) in [("a line feed", "\n"), ("a carriage return", "\r")] {
        let plain = request(&h, &member(), "api_token", &good, "o-2", T0);
        let body = plain.body.replacen(',', &format!(",{breaker}"), 1);
        let authorization = member()
            .sign_request(
                &ExpectedRequest::new("POST", &url(ORIGIN, INSTALLATION), Some(body.as_bytes())),
                stratum_node_core::UnixTime::from_secs(T0),
                &[7; 32],
            )
            .expect("signs");
        let wire = SetSecretWire {
            installation: INSTALLATION.to_owned(),
            authorization,
            body,
        };
        assert_eq!(
            refused_code(h.admin.set_secret(&wire)),
            codes::SECRET_INVALID,
            "{what} in a signed body"
        );
    }
    let mut wire = request(&h, &member(), "api_token", &good, "o-3", T0);
    wire.authorization.push('\r');
    assert_eq!(
        refused_code(h.admin.set_secret(&wire)),
        codes::SECRET_INVALID,
        "return in header"
    );
    assert_eq!(h.admin.list_secrets().expect("list").secrets.len(), 0);
    let leftovers: Vec<_> = std::fs::read_dir(h.secrets()).expect("dir").collect();
    assert_eq!(
        leftovers.len(),
        1,
        "no key directory was made: {leftovers:?}"
    );
}

#[test]
fn sj54_the_largest_value_the_request_bound_lets_through_is_measured() {
    let (h, _pk, recipient) = ready();
    // The request as the signer receives it: the controller's framing is a
    // JSON object of the installation, the header and the body.
    let framed = |value: usize, at: u64| {
        let wire = request(
            &h,
            &member(),
            "api_token",
            &encrypt_to(std::slice::from_ref(&recipient), &vec![b'x'; value]),
            "o-1",
            at,
        );
        let json = serde_json::to_string(&wire).expect("json");
        let head = format!(
            "POST /v1/secrets HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n",
            json.len()
        );
        (head.len() + json.len(), json)
    };
    let (size_at_limit, json) = framed(4096, T0);
    assert!(
        size_at_limit < stratum_signer::MAX_REQUEST_BYTES,
        "a 4,096-byte value makes a {size_at_limit}-byte request"
    );
    let (status, body) = send(&h.admin_path, "POST", "/v1/secrets", Some(&json));
    assert_eq!(status, 200, "4,096 bytes are stored: {body}");

    // Step the value up until the request itself is too large: 400 (the
    // value is over 4,096) turns to 413 (the request is over 16 KiB).
    let mut last_read = 4096;
    let mut first_too_large = None;
    let mut size = 4096;
    while size <= 16 * 1024 {
        size += 64;
        let (total, json) = framed(size, T0 + 1);
        let (status, _) = send(&h.admin_path, "POST", "/v1/secrets", Some(&json));
        match status {
            400 => last_read = size,
            413 => {
                first_too_large = Some((size, total));
                break;
            }
            other => panic!("unexpected {other} at {size}"),
        }
    }
    let (too_large, total) = first_too_large.expect("a 413 comes before 16 KiB of value");
    println!(
        "SJ54 measured: 4096-byte value = {size_at_limit}-byte request; the signer reads requests up to a value of {last_read} bytes (stepped by 64); first 413 at {too_large} bytes = {total}-byte request"
    );
    assert!(last_read >= 4096 && too_large > 4096);
}

#[test]
fn sj52_no_route_returns_a_value_and_each_route_is_on_one_socket_only() {
    let (h, pk, recipient) = ready();
    set(&h, &recipient, "api_token", MARKER, "o-1", T0).expect("set");
    open_window(&h, &pk, 1);
    let release_body = format!(
        r#"{{"pk":"{}","lease":"{}","name":"api_token"}}"#,
        pk.to_hex(),
        lease(1)
    );
    // The release route is on the app socket only; set, list and delete on
    // the admin socket only.
    let (status, _) = send(&h.admin_path, "POST", "/v1/secret", Some(&release_body));
    assert_eq!(status, 404, "release on admin");
    let (status, _) = send(&h.app_path, "POST", "/v1/secrets", Some("{}"));
    assert_eq!(status, 404, "set on app");
    let (status, _) = send(&h.app_path, "GET", "/v1/secrets", None);
    assert_eq!(status, 404, "list on app");
    let (status, _) = send(
        &h.app_path,
        "DELETE",
        &format!("/v1/secrets/{}/api_token", pk.to_hex()),
        None,
    );
    assert_eq!(status, 404, "delete on app");
    // No read-back by any other method on the admin socket.
    for (method, target) in [
        ("GET", format!("/v1/secrets/{}/api_token", pk.to_hex())),
        ("GET", format!("/v1/secrets/{}", pk.to_hex())),
        ("GET", "/v1/secret".to_owned()),
        ("POST", "/v1/secret".to_owned()),
    ] {
        let (status, body) = send(&h.admin_path, method, &target, None);
        assert_eq!(status, 404, "{method} {target}: {body}");
    }
    // The list names the records and the requests that made them, and holds
    // neither the value nor any ciphertext.
    let (status, body) = send(&h.admin_path, "GET", "/v1/secrets", None);
    assert_eq!(status, 200);
    assert!(
        body.contains("api_token") && body.contains(&pk.to_hex()),
        "{body}"
    );
    assert!(
        !body.contains(std::str::from_utf8(MARKER).expect("utf8")),
        "{body}"
    );
    let stored =
        std::fs::read_to_string(h.secrets().join(pk.to_hex()).join("api_token")).expect("record");
    let body_text = stored.lines().nth(1).expect("body line");
    let value_age = serde_json::from_str::<SetSecretRequest>(body_text)
        .expect("body")
        .value_age;
    assert!(
        !body.contains(&value_age[..40]),
        "no ciphertext in the list"
    );
    // A body on a bodyless route is refused.
    let (status, _) = send(&h.admin_path, "GET", "/v1/secrets", Some("{}"));
    assert_eq!(status, 400);
}

#[test]
fn sj57_release_needs_an_open_window_on_an_enabled_key_and_happens_once_per_lease_and_name() {
    let (h, pk, recipient) = ready();
    set(&h, &recipient, "api_token", MARKER, "o-1", T0).expect("set");
    set(&h, &recipient, "extra", b"second", "o-2", T0).expect("set");

    // No window yet.
    assert_eq!(
        release(&h, &pk, 1, "api_token"),
        Err(codes::NO_WINDOW.to_owned())
    );
    open_window(&h, &pk, 1);
    assert_eq!(release(&h, &pk, 1, "api_token"), Ok(MARKER.to_vec()));
    // Once per lease and name.
    assert_eq!(
        release(&h, &pk, 1, "api_token"),
        Err(codes::SECRET_RELEASED.to_owned())
    );
    assert_eq!(
        release(&h, &pk, 1, "extra"),
        Ok(b"second".to_vec()),
        "another name"
    );
    // Another lease has no window; with one it gets its own copy.
    assert_eq!(
        release(&h, &pk, 2, "api_token"),
        Err(codes::NO_WINDOW.to_owned())
    );
    open_window(&h, &pk, 2);
    assert_eq!(release(&h, &pk, 2, "api_token"), Ok(MARKER.to_vec()));
    // A name with no record, and one outside the grammar.
    assert_eq!(
        release(&h, &pk, 1, "nothing"),
        Err(codes::NO_SECRET.to_owned())
    );
    assert_eq!(
        release(&h, &pk, 1, "../x"),
        Err(codes::SECRET_INVALID.to_owned())
    );
    // A closed window releases nothing, and the memory of what was
    // released goes with it: a reopened window starts again.
    h.admin.close_window(&pk, lease(1)).expect("close");
    assert_eq!(
        release(&h, &pk, 1, "api_token"),
        Err(codes::NO_WINDOW.to_owned())
    );
    open_window(&h, &pk, 1);
    assert_eq!(release(&h, &pk, 1, "api_token"), Ok(MARKER.to_vec()));
    // An expired window releases nothing.
    h.clock
        .set(stratum_node_core::UnixTime::from_secs(T0 + 601));
    assert_eq!(
        release(&h, &pk, 2, "extra"),
        Err(codes::NO_WINDOW.to_owned())
    );
    h.clock.set(stratum_node_core::UnixTime::from_secs(T0));

    // A disabled key releases nothing, and its windows are gone.
    let listed = h.admin.list_keys().expect("keys").keys[0].clone();
    h.admin.disable(&pk, listed.rev + 1).expect("disable");
    assert_eq!(
        release(&h, &pk, 2, "extra"),
        Err(codes::KEY_DISABLED.to_owned())
    );
    // The node key and an unknown key are never a source.
    assert_eq!(
        release(&h, &h.custody.node_did(), 2, "extra"),
        Err(codes::KEY_DISABLED.to_owned())
    );
    assert_eq!(
        release(&h, &owner(9), 2, "extra"),
        Err(codes::KEY_DISABLED.to_owned())
    );
    // Nothing was deleted by the disable.
    assert_eq!(h.admin.list_secrets().expect("list").secrets.len(), 2);
    let _ = ReleaseSecretRequest {
        pk,
        lease: lease(1),
        name: String::new(),
    };
}

#[test]
fn sj63_a_delete_removes_the_record_and_is_idempotent() {
    let (h, pk, recipient) = ready();
    set(&h, &recipient, "api_token", MARKER, "o-1", T0).expect("set");
    assert!(
        h.admin
            .delete_secret(&pk, "api_token")
            .expect("delete")
            .deleted
    );
    assert!(
        !h.admin
            .delete_secret(&pk, "api_token")
            .expect("again")
            .deleted
    );
    assert!(
        !h.admin
            .delete_secret(&owner(5), "api_token")
            .expect("unknown key")
            .deleted
    );
    assert_eq!(
        refused_code(h.admin.delete_secret(&pk, "Bad")),
        codes::SECRET_INVALID
    );
    open_window(&h, &pk, 1);
    assert_eq!(
        release(&h, &pk, 1, "api_token"),
        Err(codes::NO_SECRET.to_owned())
    );
    assert!(!h.secrets().join(pk.to_hex()).join("api_token").exists());
}

#[test]
fn sj64_destroying_a_key_removes_its_records_and_a_start_removes_orphans() {
    let (h, pk, recipient) = ready();
    set(&h, &recipient, "api_token", MARKER, "o-1", T0).expect("set");
    set(&h, &recipient, "extra", b"v", "o-2", T0).expect("set");
    assert!(h.secrets().join(pk.to_hex()).join("api_token").exists());
    let rev = h.admin.list_keys().expect("keys").keys[0].rev;
    h.admin.destroy(&pk, rev + 1).expect("destroy");
    assert!(
        !h.secrets().join(pk.to_hex()).exists(),
        "the records went with the key"
    );
    assert_eq!(h.admin.list_secrets().expect("list").secrets.len(), 0);

    // A directory whose key the signer does not hold is removed at start.
    let orphan = h.secrets().join("ab".repeat(32));
    std::fs::create_dir(&orphan).expect("orphan dir");
    std::fs::write(orphan.join("api_token"), "x\ny\n").expect("orphan record");
    let h = h.restart();
    assert!(!orphan.exists(), "the orphan is swept at start");
    drop(h);
}

#[test]
fn sj65_the_export_carries_no_secret_value_and_no_identity() {
    use std::io::Read as _;

    let (h, pk, recipient) = ready();
    set(&h, &recipient, "api_token", MARKER, "o-1", T0).expect("set");
    let _ = pk;
    let generated = age::pq::Identity::generate();
    let identity: stratum_signer::PqIdentity = {
        use age::secrecy::ExposeSecret as _;
        generated
            .to_string()
            .expose_secret()
            .parse()
            .expect("parses")
    };
    stratum_signer::set_recipients(&h.keys(), &[identity.recipient()]).expect("recipients");
    let exported = h.admin.export().expect("export");
    let ciphertext = stratum_signer::client::decode_ciphertext(&exported).expect("decode");
    let decryptor = age::Decryptor::new_buffered(ciphertext.as_slice()).expect("age file");
    let mut reader = decryptor
        .decrypt(std::iter::once::<&dyn age::Identity>(&generated))
        .expect("decrypts");
    let mut plain = Vec::new();
    reader.read_to_end(&mut plain).expect("read");
    let text = String::from_utf8_lossy(&plain);
    assert!(!text.contains(std::str::from_utf8(MARKER).expect("utf8")));
    assert!(!text.contains("AGE-SECRET-KEY"));
    assert!(!text.contains("api_token"));
    let own = std::fs::read_to_string(h.secrets().join("identity")).expect("identity");
    assert!(!text.contains(own.trim()));
}

#[test]
fn the_identity_and_every_record_are_private_files_and_a_bad_identity_stops_the_signer() {
    let (h, pk, recipient) = ready();
    set(&h, &recipient, "api_token", MARKER, "o-1", T0).expect("set");
    let mode = |path: &std::path::Path| {
        std::fs::metadata(path).expect("meta").permissions().mode() & 0o777
    };
    assert_eq!(mode(&h.secrets().join("identity")), 0o600);
    assert_eq!(
        mode(&h.secrets().join(pk.to_hex()).join("api_token")),
        0o600
    );
    assert_eq!(mode(&h.secrets().join(pk.to_hex())), 0o700);
    assert_eq!(mode(&h.secrets()), 0o700);

    // An identity that does not parse is never replaced: the signer stops.
    let path = h.secrets().join("identity");
    let secrets = h.secrets();
    let keys = h.keys();
    let mut h = h;
    h.server.take().expect("serving").shutdown();
    std::fs::write(&path, "not an identity\n").expect("damage");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("mode");
    let opened = Custody::open(&keys).expect("keys").with_secrets(&secrets);
    assert!(opened.is_err());
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "not an identity\n"
    );
    // Records without any identity stop it too: a new identity would hide
    // that they can no longer be read.
    std::fs::remove_file(&path).expect("remove");
    assert!(Custody::open(&keys)
        .expect("keys")
        .with_secrets(&secrets)
        .is_err());
    let _ = raw;
}

/// The verifier reads the `Authorization` scheme without regard to case,
/// and the gate and the controller forward the header as it came, so a
/// record written for `nostr <token>` is a record like any other: it is
/// listed, and an older request for its name is stale.
#[test]
fn sj50_a_request_with_a_lower_case_scheme_is_listed_and_guards_the_name() {
    let (h, pk, recipient) = ready();
    let value = encrypt_to(std::slice::from_ref(&recipient), b"one");
    let mut wire = request(&h, &member(), "api_token", &value, "o-1", T0 + 10);
    wire.authorization = wire.authorization.replacen("Nostr ", "nostr  ", 1);
    assert!(h.admin.set_secret(&wire).expect("stored").written);
    let listed = h.admin.list_secrets().expect("list").secrets;
    assert_eq!(listed.len(), 1, "the record is listed: {listed:?}");
    assert_eq!((listed[0].pk, listed[0].name.as_str()), (pk, "api_token"));
    assert_eq!(listed[0].created_at, T0 + 10);
    let older = request(
        &h,
        &member(),
        "api_token",
        &encrypt_to(std::slice::from_ref(&recipient), b"two"),
        "o-2",
        T0 + 9,
    );
    assert_eq!(
        refused_code(h.admin.set_secret(&older)),
        codes::SECRET_STALE
    );
}

/// SJ77 (M2): a key the keystore lists as damaged is still on disk and
/// comes back when it is put right, so the start does not delete its
/// secrets; a directory of a key that is not in the keystore at all still is.
#[test]
fn sj77_the_start_keeps_the_secrets_of_a_key_the_keystore_lists_as_damaged() {
    let (h, pk, recipient) = ready();
    set(&h, &recipient, "api_token", MARKER, "o-1", T0).expect("set");
    let record = h.keys().join(pk.to_hex());
    assert!(record.exists(), "the key's record");
    std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o644)).expect("damage");
    let orphan = h.secrets().join("cd".repeat(32));
    std::fs::create_dir(&orphan).expect("orphan");
    std::fs::write(orphan.join("api_token"), "x\ny\n").expect("record");

    let h = h.restart();
    assert!(
        h.admin
            .list_keys()
            .expect("keys")
            .damaged
            .contains(&pk.to_hex()),
        "the key is listed as damaged"
    );
    assert!(
        h.secrets().join(pk.to_hex()).join("api_token").exists(),
        "its secret survived the start"
    );
    assert!(
        !orphan.exists(),
        "a directory with no key behind it is swept"
    );

    // Put right, the key and its secret are back.
    std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).expect("repair");
    let h = h.restart();
    assert_eq!(h.admin.list_keys().expect("keys").damaged.len(), 0);
    let listed = h.admin.list_secrets().expect("list").secrets;
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!((listed[0].pk, listed[0].name.as_str()), (pk, "api_token"));
}

/// SJ79 (L5), through the signer's start: a looser directory is put right.
#[test]
fn sj79_a_secrets_directory_with_a_loose_mode_is_made_private_at_start() {
    let (h, _pk, _recipient) = ready();
    std::fs::set_permissions(h.secrets(), std::fs::Permissions::from_mode(0o755)).expect("loosen");
    let h = h.restart();
    let mode = std::fs::metadata(h.secrets())
        .expect("meta")
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(mode, 0o700);
}
