//! NIP-44 v2 encryption and decryption (`secp256k1` ECDH + HKDF-SHA256 +
//! `ChaCha20` + HMAC-SHA256) used for NIP-59 gift-wrapped federation messages
//! inside `stratum-signer`.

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
    use stratum_node_core::NostrSecretKey;

    use super::{conversation_key, decrypt, encrypt, Nip44Error};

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
