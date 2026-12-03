//! Secret bytes never appear in `Debug` or `Display` output of any secret
//! type or error, including on error paths (E1.12).

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use age::secrecy::ExposeSecret as _;
use base64::Engine as _;
use stratum_node_core::{NostrSecretKey, UnixTime};
use stratum_signer::{import_encrypted, NodeSigner, PqIdentity, KEYSTORE_FILE_NAME};

/// Every text encoding of `bytes` an output must not contain.
fn forbidden(bytes: &[u8]) -> Vec<String> {
    let hex_lower = hex::encode(bytes);
    let mut out = vec![
        hex_lower.clone(),
        hex_lower.to_uppercase(),
        base64::engine::general_purpose::STANDARD.encode(bytes),
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(bytes),
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes),
        format!("{bytes:?}"),
    ];
    if let Ok(nsec) =
        bech32::encode::<bech32::Bech32>(bech32::Hrp::parse("nsec").expect("hrp"), bytes)
    {
        out.push(nsec[5..nsec.len() - 6].to_owned());
        out.push(nsec);
    }
    out.extend(
        hex_lower
            .as_bytes()
            .windows(16)
            .map(|w| String::from_utf8(w.to_vec()).expect("ascii")),
    );
    out
}

fn assert_clean(label: &str, output: &str, secret: &[u8]) {
    for needle in forbidden(secret) {
        assert!(
            !output.contains(&needle),
            "{label} leaks {needle:?}: {output}"
        );
    }
}

fn key_bytes(dir: &Path) -> Vec<u8> {
    let content = fs::read_to_string(dir.join(KEYSTORE_FILE_NAME)).expect("read keystore");
    hex::decode(content.lines().nth(1).expect("hex line")).expect("hex")
}

/// The secret scalar inside an `AGE-SECRET-KEY-PQ-1…` string.
fn identity_bytes(identity: &str) -> Vec<u8> {
    let (_, bytes) = bech32::decode(identity).expect("bech32 identity");
    bytes
}

#[test]
fn node_signer_debug_is_redacted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(dir.path()).expect("create");
    let secret = key_bytes(dir.path());
    let debug = format!("{signer:?}");
    assert_clean("NodeSigner debug", &debug, &secret);
    assert_clean(
        "NodeSigner alternate debug",
        &format!("{signer:#?}"),
        &secret,
    );
    assert!(
        debug.contains(&signer.node_did().to_string()),
        "debug shows the DID: {debug}"
    );
}

#[test]
fn staged_key_and_identity_debug_are_redacted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(dir.path()).expect("create");
    let secret = key_bytes(dir.path());

    let generated = age::pq::Identity::generate();
    let identity_text = generated.to_string();
    let identity_text = identity_text.expose_secret();
    let identity: PqIdentity = identity_text.parse().expect("parse identity");
    let identity_secret = identity_bytes(identity_text);

    let identity_debug = format!("{identity:?} {identity:#?}");
    assert_clean("PqIdentity debug", &identity_debug, &identity_secret);
    assert!(
        !identity_debug.contains(identity_text),
        "identity string absent"
    );

    let ciphertext = signer
        .export_encrypted(&[identity.recipient()])
        .expect("export");
    let staged = import_encrypted(&ciphertext, &identity).expect("import");
    assert_clean(
        "StagedKey debug",
        &format!("{staged:?} {staged:#?}"),
        &secret,
    );
}

#[test]
fn error_paths_do_not_leak_key_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(dir.path()).expect("create");
    let did = signer.node_did();
    let secret = key_bytes(dir.path());
    let mut outputs = Vec::new();

    let other = NostrSecretKey::from_hex(&"0b".repeat(32))
        .expect("valid")
        .public();
    let err = NodeSigner::load_expecting(dir.path(), &other).expect_err("mismatch");
    outputs.push(format!("{err} {err:?}"));

    let err = signer
        .sign_restore_proof(&secret[..4], UnixTime::from_secs(1))
        .expect_err("short challenge");
    outputs.push(format!("{err} {err:?}"));

    let err = signer
        .sign_backup_manifest("\u{1}", UnixTime::from_secs(1))
        .expect_err("control char");
    outputs.push(format!("{err} {err:?}"));

    let err = signer.export_encrypted(&[]).expect_err("no recipients");
    outputs.push(format!("{err} {err:?}"));

    let path = dir.path().join(KEYSTORE_FILE_NAME);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
    let err = NodeSigner::load_expecting(dir.path(), &did).expect_err("wide mode");
    outputs.push(format!("{err} {err:?}"));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod back");

    // A keystore whose key is valid hex but in the wrong case.
    let content = fs::read_to_string(&path).expect("read");
    fs::write(
        &path,
        content.to_uppercase().replace(
            "STRATUM-KEYSTORE V1 SECP256K1-BIP340",
            "stratum-keystore v1 secp256k1-bip340",
        ),
    )
    .expect("rewrite");
    let err = NodeSigner::load_expecting(dir.path(), &did).expect_err("uppercase hex");
    outputs.push(format!("{err} {err:?}"));

    let identity: PqIdentity = age::pq::Identity::generate()
        .to_string()
        .expose_secret()
        .parse()
        .expect("identity");
    let ciphertext = signer
        .export_encrypted(&[identity.recipient()])
        .expect("export");
    let wrong: PqIdentity = age::pq::Identity::generate()
        .to_string()
        .expose_secret()
        .parse()
        .expect("identity");
    let err = import_encrypted(&ciphertext, &wrong).expect_err("wrong identity");
    outputs.push(format!("{err} {err:?}"));

    for output in &outputs {
        assert_clean("error output", output, &secret);
    }
}

#[test]
fn identity_parse_errors_do_not_echo_input() {
    let generated = age::pq::Identity::generate();
    let text = generated.to_string();
    let text = text.expose_secret();
    let secret = identity_bytes(text);
    let near_misses = [
        format!("{}q", &text[..text.len() - 1]),
        text.to_lowercase().replacen("pq-1", "pq-2", 1),
        text.replacen("AGE-SECRET-KEY-PQ-1", "AGE-SECRET-KEY-1", 1),
    ];
    for input in &near_misses {
        let err = input.parse::<PqIdentity>().expect_err("near miss refused");
        let output = format!("{err} {err:?}");
        assert_clean("identity parse error", &output, &secret);
        assert!(!output.contains(input.as_str()), "error echoes its input");
    }
}
