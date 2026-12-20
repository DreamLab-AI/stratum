//! NIP-44 v2 encryption and decryption (`secp256k1` ECDH + HKDF-SHA256 +
//! `ChaCha20` + HMAC-SHA256) used for NIP-59 gift-wrapped federation messages
//! inside `stratum-signer`.
//!
//! Every primitive comes from a maintained `RustCrypto` crate (`k256` ECDH,
//! `hkdf`, `chacha20`, `hmac`, `sha2`, `subtle`); this module only composes
//! them in the order NIP-44 v2 specifies, and its tests run every section of
//! the official `nip44.vectors.json` (`tests/vectors/`). It is not a protocol
//! of Stratum's own.
//!
//! A maintained NIP-44 crate was considered on 20 December 2026 and not
//! adopted, because none passes the official vectors with the properties the
//! signer needs:
//! - `nostr` 0.44.8 (`nips::nip44::v2`) refuses any plaintext over 65,408
//!   bytes, so all three `valid.encrypt_decrypt_long_msg` vectors (65,535,
//!   65,535 and 65,532 bytes) fail, against the specification's 65,535-byte
//!   limit; it compares the MAC with `!=`, not in constant time; its
//!   conversation key is `Copy` and never zeroised; and it would bring the C
//!   `libsecp256k1` into a signer that is pure Rust today.
//! - `nip44` 0.3.2 has no public encryption with a caller-chosen nonce, so
//!   the official encryption vectors cannot be run against it, accepts only
//!   UTF-8 text, and also brings in `libsecp256k1`.
//!
//! Review when a maintained crate passes every section of the official file
//! through its public interface; the tests below can then be pointed at it.

use base64::Engine as _;
use chacha20::cipher::{KeyIvInit as _, StreamCipher as _};
use chacha20::ChaCha20;
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit as _, Mac as _};
use k256::ecdh::diffie_hellman;
use k256::{PublicKey, SecretKey};
use sha2::Sha256;
use subtle::ConstantTimeEq as _;
use zeroize::Zeroizing;

/// NIP-44 version 2 marker byte.
const NIP44_VERSION: u8 = 0x02;
/// HKDF salt specified by NIP-44 v2.
const NIP44_SALT: &[u8] = b"nip44-v2";
/// Minimum plaintext length allowed by NIP-44 v2.
const MIN_PLAINTEXT_LEN: usize = 1;
/// Maximum plaintext length allowed by NIP-44 v2.
const MAX_PLAINTEXT_LEN: usize = 65_535;
/// Minimum decoded binary payload length: 1 (ver) + 32 (nonce) + 2 (len) + 32 (min pad) + 32 (mac).
const MIN_RAW_LEN: usize = 99;

/// Why a NIP-44 v2 operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Nip44Error {
    /// Invalid secp256k1 secret or x-only public key.
    #[error("invalid secp256k1 key material")]
    InvalidKey,
    /// Plaintext length is outside `1..=65535`.
    #[error("plaintext length out of NIP-44 range")]
    PlaintextLength,
    /// Ciphertext payload is malformed, unsupported version, or fails MAC check.
    #[error("invalid or tampered NIP-44 payload")]
    InvalidPayload,
}

/// Derives the 32-byte NIP-44 v2 conversation key between `secret` and
/// `peer_xonly` (`HKDF-Extract(salt="nip44-v2", ikm=ecdh_x)`).
pub(crate) fn conversation_key(
    secret: &[u8; 32],
    peer_xonly: &[u8; 32],
) -> Result<Zeroizing<[u8; 32]>, Nip44Error> {
    let sk = SecretKey::from_bytes(secret.into()).map_err(|_| Nip44Error::InvalidKey)?;
    let mut sec1 = [0u8; 33];
    sec1[0] = 0x02;
    sec1[1..33].copy_from_slice(peer_xonly);
    let pk = PublicKey::from_sec1_bytes(&sec1).map_err(|_| Nip44Error::InvalidKey)?;
    let shared = diffie_hellman(sk.to_nonzero_scalar(), pk.as_affine());
    let (prk, _) = Hkdf::<Sha256>::extract(Some(NIP44_SALT), shared.raw_secret_bytes().as_slice());
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(prk.as_slice());
    Ok(out)
}

/// Computes the NIP-44 v2 padded length for an unpadded length in `1..=65535`.
fn calc_padded_len(unpadded_len: usize) -> usize {
    if unpadded_len <= 32 {
        return 32;
    }
    let next_power = 1usize << ((unpadded_len - 1).ilog2() + 1);
    let chunk = if next_power <= 256 {
        32
    } else {
        next_power / 8
    };
    chunk * (((unpadded_len - 1) / chunk) + 1)
}

struct MessageKeys {
    chacha_key: Zeroizing<[u8; 32]>,
    chacha_nonce: Zeroizing<[u8; 12]>,
    hmac_key: Zeroizing<[u8; 32]>,
}

fn message_keys(conv_key: &[u8; 32], nonce: &[u8; 32]) -> Result<MessageKeys, Nip44Error> {
    let hk = Hkdf::<Sha256>::from_prk(conv_key).map_err(|_| Nip44Error::InvalidKey)?;
    let mut okm = Zeroizing::new([0u8; 76]);
    hk.expand(nonce, okm.as_mut_slice())
        .map_err(|_| Nip44Error::InvalidKey)?;
    let mut chacha_key = Zeroizing::new([0u8; 32]);
    let mut chacha_nonce = Zeroizing::new([0u8; 12]);
    let mut hmac_key = Zeroizing::new([0u8; 32]);
    chacha_key.copy_from_slice(&okm[0..32]);
    chacha_nonce.copy_from_slice(&okm[32..44]);
    hmac_key.copy_from_slice(&okm[44..76]);
    Ok(MessageKeys {
        chacha_key,
        chacha_nonce,
        hmac_key,
    })
}

fn hmac_sha256(
    key: &[u8; 32],
    nonce: &[u8; 32],
    ciphertext: &[u8],
) -> Result<[u8; 32], Nip44Error> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| Nip44Error::InvalidKey)?;
    mac.update(nonce);
    mac.update(ciphertext);
    let tag = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(tag.as_slice());
    Ok(out)
}

/// Encrypts `plaintext` with `conv_key` and `nonce` into a base64 NIP-44 v2 payload.
pub(crate) fn encrypt(
    conv_key: &[u8; 32],
    plaintext: &[u8],
    nonce: &[u8; 32],
) -> Result<String, Nip44Error> {
    if !(MIN_PLAINTEXT_LEN..=MAX_PLAINTEXT_LEN).contains(&plaintext.len()) {
        return Err(Nip44Error::PlaintextLength);
    }
    let len_u16 = u16::try_from(plaintext.len()).map_err(|_| Nip44Error::PlaintextLength)?;
    let padded_len = calc_padded_len(plaintext.len());
    let mut buf = vec![0u8; 2 + padded_len];
    buf[0..2].copy_from_slice(&len_u16.to_be_bytes());
    buf[2..2 + plaintext.len()].copy_from_slice(plaintext);

    let MessageKeys {
        chacha_key,
        chacha_nonce,
        hmac_key,
    } = message_keys(conv_key, nonce)?;
    let mut cipher = ChaCha20::new((&*chacha_key).into(), (&*chacha_nonce).into());
    cipher.apply_keystream(&mut buf);

    let mac = hmac_sha256(&hmac_key, nonce, &buf)?;
    let mut raw = Vec::with_capacity(1 + 32 + buf.len() + 32);
    raw.push(NIP44_VERSION);
    raw.extend_from_slice(nonce);
    raw.extend_from_slice(&buf);
    raw.extend_from_slice(&mac);
    Ok(base64::engine::general_purpose::STANDARD.encode(raw))
}

/// Decrypts and verifies a base64 NIP-44 v2 `payload` using `conv_key`.
pub(crate) fn decrypt(conv_key: &[u8; 32], payload: &str) -> Result<Vec<u8>, Nip44Error> {
    if payload.starts_with('#') || payload.len() < 132 || payload.len() > 87_472 {
        return Err(Nip44Error::InvalidPayload);
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(payload)
        .map_err(|_| Nip44Error::InvalidPayload)?;
    if raw.len() < MIN_RAW_LEN || raw[0] != NIP44_VERSION {
        return Err(Nip44Error::InvalidPayload);
    }
    let mut nonce = [0u8; 32];
    nonce.copy_from_slice(&raw[1..33]);
    let mac_offset = raw.len() - 32;
    let ciphertext = &raw[33..mac_offset];
    let presented_mac = &raw[mac_offset..];

    let MessageKeys {
        chacha_key,
        chacha_nonce,
        hmac_key,
    } = message_keys(conv_key, &nonce)?;
    let expected_mac = hmac_sha256(&hmac_key, &nonce, ciphertext)?;
    if !bool::from(expected_mac.ct_eq(presented_mac)) {
        return Err(Nip44Error::InvalidPayload);
    }

    let mut padded = ciphertext.to_vec();
    let mut cipher = ChaCha20::new((&*chacha_key).into(), (&*chacha_nonce).into());
    cipher.apply_keystream(&mut padded);
    if padded.len() < 2 {
        return Err(Nip44Error::InvalidPayload);
    }
    let unpadded_len = usize::from(u16::from_be_bytes([padded[0], padded[1]]));
    if !(MIN_PLAINTEXT_LEN..=MAX_PLAINTEXT_LEN).contains(&unpadded_len) {
        return Err(Nip44Error::InvalidPayload);
    }
    if 2 + calc_padded_len(unpadded_len) != padded.len() {
        return Err(Nip44Error::InvalidPayload);
    }
    Ok(padded[2..2 + unpadded_len].to_vec())
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use sha2::{Digest as _, Sha256};
    use stratum_node_core::NostrSecretKey;

    use super::{calc_padded_len, conversation_key, decrypt, encrypt, message_keys, Nip44Error};

    /// The official NIP-44 v2 test vectors, `nip44.vectors.json` from
    /// <https://github.com/paulmillr/nip44> (the `main` branch as fetched on
    /// 12 December 2026, SHA-256
    /// `269ed0f69e4c192512cc779e78c555090cebc7c785b609e338a62afc3ce25040`),
    /// unmodified.
    const VECTORS: &str = include_str!("../tests/vectors/nip44.vectors.json");

    /// The SHA-256 recorded for the vendored file, here and in
    /// `tests/vectors/README.md`.
    const VECTORS_SHA256: &str = "269ed0f69e4c192512cc779e78c555090cebc7c785b609e338a62afc3ce25040";

    /// Every section of the official file, each run by one test below.
    const EXERCISED_SECTIONS: [&str; 8] = [
        "valid.get_conversation_key",
        "valid.get_message_keys",
        "valid.calc_padded_len",
        "valid.encrypt_decrypt",
        "valid.encrypt_decrypt_long_msg",
        "invalid.encrypt_msg_lengths",
        "invalid.get_conversation_key",
        "invalid.decrypt",
    ];

    fn vectors() -> Value {
        let all: Value = serde_json::from_str(VECTORS).expect("the vector file is JSON");
        all["v2"].clone()
    }

    /// The vendored file is the official one, byte for byte: an edited vector
    /// cannot make a test pass.
    #[test]
    fn nip44_vectors_file_is_the_recorded_official_file() {
        assert_eq!(
            hex::encode(Sha256::digest(VECTORS.as_bytes())),
            VECTORS_SHA256
        );
    }

    /// Every section of the file is run: a section added upstream fails here
    /// until a test exercises it.
    #[test]
    fn nip44_vectors_every_section_is_exercised() {
        let all: Value = serde_json::from_str(VECTORS).expect("the vector file is JSON");
        let versions = all.as_object().expect("an object of versions");
        assert_eq!(
            versions.keys().collect::<Vec<_>>(),
            ["v2"],
            "only NIP-44 v2"
        );
        let mut found = Vec::new();
        for (validity, sections) in vectors().as_object().expect("valid and invalid") {
            for name in sections.as_object().expect("sections").keys() {
                found.push(format!("{validity}.{name}"));
            }
        }
        found.sort();
        let mut expected: Vec<String> =
            EXERCISED_SECTIONS.iter().map(|s| (*s).to_owned()).collect();
        expected.sort();
        assert_eq!(found, expected);
    }

    /// Crates the non-test code of this module may import: `RustCrypto`
    /// primitives, `subtle`, and plain encoding and memory hygiene.
    const ALLOWED_IMPORT_ROOTS: [&str; 9] = [
        "base64", "chacha20", "hkdf", "hmac", "k256", "sha2", "subtle", "zeroize", "super",
    ];

    /// Dependency names that would mean a NIP-44 library or a non-RustCrypto
    /// primitive has been swapped in (D07 amendment of 20 December 2026).
    const FORBIDDEN_DEPENDENCIES: [&str; 8] = [
        "nostr",
        "nostr-sdk",
        "nip44",
        "secp256k1",
        "libsecp256k1",
        "ring",
        "openssl",
        "aes-gcm",
    ];

    /// The owner's acceptance of the composition holds only while every
    /// primitive comes from `RustCrypto`: this module imports nothing outside
    /// the allowed crates and the crate declares no NIP-44 library.
    #[test]
    fn nip44_primitives_come_only_from_rustcrypto_crates() {
        let source = include_str!("nip44.rs");
        let production = source
            .split("#[cfg(test)]")
            .next()
            .expect("the module has production code");
        let mut imports = 0;
        for line in production.lines() {
            let Some(rest) = line.strip_prefix("use ") else {
                continue;
            };
            imports += 1;
            let root = rest.split("::").next().expect("a path");
            assert!(
                ALLOWED_IMPORT_ROOTS.contains(&root),
                "nip44.rs imports `{root}`, which is not an allowed RustCrypto crate"
            );
        }
        assert!(imports >= 8, "the import scan found only {imports} imports");

        let manifest = include_str!("../Cargo.toml");
        let dependencies = manifest
            .split("[dependencies]")
            .nth(1)
            .and_then(|rest| rest.split("\n[").next())
            .expect("a [dependencies] table");
        for line in dependencies.lines() {
            let name = line.split(['.', ' ', '=']).next().unwrap_or("");
            assert!(
                !FORBIDDEN_DEPENDENCIES.contains(&name),
                "stratum-signer must not depend on `{name}`"
            );
        }
    }

    fn text<'a>(case: &'a Value, field: &str) -> &'a str {
        case[field]
            .as_str()
            .unwrap_or_else(|| panic!("{field} in {case}"))
    }

    fn bytes32(hex_text: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        out.copy_from_slice(&hex::decode(hex_text).expect("hex"));
        out
    }

    fn x_only_public(secret: &[u8; 32]) -> [u8; 32] {
        *NostrSecretKey::from_bytes(secret)
            .expect("a valid secret")
            .public()
            .as_bytes()
    }

    /// `valid.get_conversation_key`: the conversation key from `sec1` and the
    /// x-only public key `pub2`.
    #[test]
    fn nip44_vectors_conversation_keys() {
        let cases = vectors()["valid"]["get_conversation_key"].clone();
        let cases = cases.as_array().expect("cases");
        assert_ne!(cases.len(), 0, "the vector file has cases");
        for case in cases {
            let key = conversation_key(&bytes32(text(case, "sec1")), &bytes32(text(case, "pub2")))
                .expect("a valid pair");
            assert_eq!(hex::encode(*key), text(case, "conversation_key"), "{case}");
        }
    }

    /// `invalid.get_conversation_key`: a secret of 0 or at least the curve
    /// order, and a public key that is not on the curve, are refused.
    #[test]
    fn nip44_vectors_invalid_conversation_keys_are_refused() {
        let cases = vectors()["invalid"]["get_conversation_key"].clone();
        let cases = cases.as_array().expect("cases");
        assert_ne!(cases.len(), 0, "the vector file has cases");
        for case in cases {
            assert_eq!(
                conversation_key(&bytes32(text(case, "sec1")), &bytes32(text(case, "pub2"))),
                Err(Nip44Error::InvalidKey),
                "{case}"
            );
        }
    }

    /// `valid.get_message_keys`: the `ChaCha20` key and nonce and the HMAC key
    /// from a conversation key and a nonce.
    #[test]
    fn nip44_vectors_message_keys() {
        let set = vectors()["valid"]["get_message_keys"].clone();
        let conv = bytes32(text(&set, "conversation_key"));
        let cases = set["keys"].as_array().expect("keys");
        assert_ne!(cases.len(), 0, "the vector file has cases");
        for case in cases {
            let keys = message_keys(&conv, &bytes32(text(case, "nonce"))).expect("keys");
            assert_eq!(hex::encode(*keys.chacha_key), text(case, "chacha_key"));
            assert_eq!(hex::encode(*keys.chacha_nonce), text(case, "chacha_nonce"));
            assert_eq!(hex::encode(*keys.hmac_key), text(case, "hmac_key"));
        }
    }

    /// `valid.calc_padded_len`: every `[unpadded, padded]` pair.
    #[test]
    fn nip44_vectors_padding_lengths() {
        let cases = vectors()["valid"]["calc_padded_len"].clone();
        let cases = cases.as_array().expect("cases");
        assert_ne!(cases.len(), 0, "the vector file has cases");
        for case in cases {
            let unpadded = usize::try_from(case[0].as_u64().expect("unpadded")).expect("fits");
            let padded = usize::try_from(case[1].as_u64().expect("padded")).expect("fits");
            assert_eq!(calc_padded_len(unpadded), padded, "{unpadded}");
        }
    }

    /// `valid.encrypt_decrypt`: the conversation key from the two secrets,
    /// the payload from the plaintext and the fixed nonce, and the plaintext
    /// back from the payload (with either party's key).
    #[test]
    fn nip44_vectors_encrypt_and_decrypt() {
        let cases = vectors()["valid"]["encrypt_decrypt"].clone();
        let cases = cases.as_array().expect("cases");
        assert_ne!(cases.len(), 0, "the vector file has cases");
        for case in cases {
            let sec1 = bytes32(text(case, "sec1"));
            let sec2 = bytes32(text(case, "sec2"));
            let conv = conversation_key(&sec1, &x_only_public(&sec2)).expect("key");
            assert_eq!(hex::encode(*conv), text(case, "conversation_key"), "{case}");
            let reverse = conversation_key(&sec2, &x_only_public(&sec1)).expect("key");
            assert_eq!(*conv, *reverse, "the key is symmetric");

            let payload = encrypt(
                &conv,
                text(case, "plaintext").as_bytes(),
                &bytes32(text(case, "nonce")),
            )
            .expect("encrypts");
            assert_eq!(payload, text(case, "payload"), "{case}");
            let plain = decrypt(&reverse, text(case, "payload")).expect("decrypts");
            assert_eq!(plain, text(case, "plaintext").as_bytes(), "{case}");
        }
    }

    /// `valid.encrypt_decrypt_long_msg`: a 65,535-byte message, checked by
    /// the digests of its plaintext and its payload.
    #[test]
    fn nip44_vectors_the_longest_message() {
        let cases = vectors()["valid"]["encrypt_decrypt_long_msg"].clone();
        let cases = cases.as_array().expect("cases");
        assert_ne!(cases.len(), 0, "the vector file has cases");
        for case in cases {
            let conv = bytes32(text(case, "conversation_key"));
            let repeat = usize::try_from(case["repeat"].as_u64().expect("repeat")).expect("fits");
            let plaintext = text(case, "pattern").repeat(repeat);
            assert_eq!(
                hex::encode(Sha256::digest(plaintext.as_bytes())),
                text(case, "plaintext_sha256"),
                "the vector's own plaintext digest"
            );
            let payload =
                encrypt(&conv, plaintext.as_bytes(), &bytes32(text(case, "nonce"))).expect("ok");
            assert_eq!(
                hex::encode(Sha256::digest(payload.as_bytes())),
                text(case, "payload_sha256")
            );
            assert_eq!(
                decrypt(&conv, &payload).expect("decrypts"),
                plaintext.as_bytes()
            );
        }
    }

    /// `invalid.encrypt_msg_lengths`: a plaintext of 0 bytes, or of more than
    /// 65,535, is refused; 1 and 65,535 are not.
    #[test]
    fn nip44_vectors_plaintext_lengths_outside_the_range_are_refused() {
        let lengths = vectors()["invalid"]["encrypt_msg_lengths"].clone();
        let lengths = lengths.as_array().expect("lengths");
        assert_ne!(lengths.len(), 0, "the vector file has cases");
        let conv = [7u8; 32];
        let nonce = [9u8; 32];
        for length in lengths {
            let length = usize::try_from(length.as_u64().expect("length")).expect("fits");
            assert_eq!(
                encrypt(&conv, &vec![b'a'; length], &nonce),
                Err(Nip44Error::PlaintextLength),
                "{length}"
            );
        }
        for length in [1usize, 65_535] {
            assert!(
                encrypt(&conv, &vec![b'a'; length], &nonce).is_ok(),
                "{length}"
            );
        }
    }

    /// `invalid.decrypt`: a payload with an unknown version, bad base64, a
    /// bad MAC, a bad padding or a bad length is refused.
    #[test]
    fn nip44_vectors_invalid_payloads_are_refused() {
        let cases = vectors()["invalid"]["decrypt"].clone();
        let cases = cases.as_array().expect("cases");
        assert_ne!(cases.len(), 0, "the vector file has cases");
        for case in cases {
            assert_eq!(
                decrypt(
                    &bytes32(text(case, "conversation_key")),
                    text(case, "payload")
                ),
                Err(Nip44Error::InvalidPayload),
                "{}",
                text(case, "note")
            );
        }
        // The payload size bounds of the specification: 132 to 87,472
        // characters of base64.
        let conv = [1u8; 32];
        assert_eq!(
            decrypt(&conv, &"A".repeat(131)),
            Err(Nip44Error::InvalidPayload)
        );
        assert_eq!(
            decrypt(&conv, &"A".repeat(87_473)),
            Err(Nip44Error::InvalidPayload)
        );
    }

    #[test]
    fn ecdh_roundtrip_and_tamper_rejection() {
        let sk_a = [0x11u8; 32];
        let sk_b = [0x22u8; 32];
        let pk_a = NostrSecretKey::from_bytes(&sk_a).expect("a").public();
        let pk_b = NostrSecretKey::from_bytes(&sk_b).expect("b").public();

        let ck_ab = conversation_key(&sk_a, pk_b.as_bytes()).expect("ck ab");
        let ck_ba = conversation_key(&sk_b, pk_a.as_bytes()).expect("ck ba");
        assert_eq!(*ck_ab, *ck_ba, "ECDH conversation key must be symmetric");

        let nonce = [0x55u8; 32];
        let msg = b"hello federated stratum peer";
        let ct = encrypt(&ck_ab, msg, &nonce).expect("encrypt");
        let pt = decrypt(&ck_ba, &ct).expect("decrypt");
        assert_eq!(pt, msg, "roundtrip plaintext matches");

        // Flip one character in the base64 ciphertext -> MAC failure
        let mut tampered = ct.into_bytes();
        let last = tampered.len() - 4;
        tampered[last] = if tampered[last] == b'A' { b'B' } else { b'A' };
        let tampered = String::from_utf8(tampered).expect("utf8");
        assert_eq!(
            decrypt(&ck_ba, &tampered),
            Err(Nip44Error::InvalidPayload),
            "tampered ciphertext is rejected"
        );
    }
}
