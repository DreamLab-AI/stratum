//! Private BIP-340 glue over `k256::schnorr`.
//!
//! Every signature this crate checks goes through [`verify`], and every
//! signature it makes goes through [`sign`]. No curve arithmetic happens here:
//! both delegate to `k256`.

use std::convert::Infallible;

use k256::elliptic_curve::rand_core::{TryCryptoRng, TryRng};
use k256::schnorr::signature::hazmat::RandomizedPrehashSigner;
use k256::schnorr::{Signature, SigningKey, VerifyingKey};

/// Returns `true` when `bytes` is the x-coordinate of a point on secp256k1.
pub(crate) fn is_valid_xonly(bytes: &[u8; 32]) -> bool {
    VerifyingKey::from_bytes(&(*bytes).into()).is_ok()
}

/// Verifies a BIP-340 signature over `message` by the x-only key `public_key`.
///
/// Returns `false` when the key is not a valid point, when the signature is
/// not a valid encoding (`r` not a field element, `s` not below the group
/// order) or when the signature does not verify.
pub(crate) fn verify(public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    let Ok(key) = VerifyingKey::from_bytes(&(*public_key).into()) else {
        return false;
    };
    let Ok(signature) = Signature::from_bytes(signature) else {
        return false;
    };
    key.verify_raw(message, &signature).is_ok()
}

/// Signs `message` with BIP-340 using the caller's 32 bytes of auxiliary
/// randomness.
///
/// Returns `None` only in the negligible case where the derived nonce is zero;
/// the caller should retry with fresh auxiliary randomness.
pub(crate) fn sign(key: &SigningKey, message: &[u8], aux_rand: &[u8; 32]) -> Option<[u8; 64]> {
    let mut rng = AuxRand::new(aux_rand);
    key.sign_prehash_with_rng(&mut rng, message)
        .ok()
        .map(|signature| signature.to_bytes())
}

/// A one-shot source that hands `k256` the caller's auxiliary randomness.
///
/// `k256` draws exactly 32 bytes of auxiliary data per BIP-340 signature
/// through its public randomised-signer interface. This adapter yields the
/// supplied bytes for the first 32-byte request and zeros afterwards; the
/// signing-vector tests pin that the supplied bytes are the ones used.
struct AuxRand {
    bytes: [u8; 32],
    used: bool,
}

impl AuxRand {
    fn new(bytes: &[u8; 32]) -> Self {
        Self {
            bytes: *bytes,
            used: false,
        }
    }
}

impl Drop for AuxRand {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.bytes);
    }
}

impl TryRng for AuxRand {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        let mut buf = [0u8; 4];
        self.try_fill_bytes(&mut buf)?;
        Ok(u32::from_le_bytes(buf))
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        let mut buf = [0u8; 8];
        self.try_fill_bytes(&mut buf)?;
        Ok(u64::from_le_bytes(buf))
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
        if !self.used && dst.len() == self.bytes.len() {
            dst.copy_from_slice(&self.bytes);
            self.used = true;
        } else {
            dst.fill(0);
        }
        Ok(())
    }
}

impl TryCryptoRng for AuxRand {}

#[cfg(test)]
mod tests {
    //! The official BIP-340 test vectors, run through [`verify`] and [`sign`].

    use super::*;

    /// The vectors file, with its provenance recorded beside it.
    const VECTORS: &str = include_str!("../tests/vectors/bip340-test-vectors.csv");

    struct Vector<'a> {
        index: &'a str,
        secret_key: &'a str,
        public_key: &'a str,
        aux_rand: &'a str,
        message: &'a str,
        signature: &'a str,
        expected: bool,
    }

    fn vectors() -> Vec<Vector<'static>> {
        VECTORS
            .lines()
            .skip(1)
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let fields: Vec<&str> = line.splitn(8, ',').collect();
                assert_eq!(fields.len(), 8, "malformed vector line {line:?}");
                Vector {
                    index: fields[0],
                    secret_key: fields[1],
                    public_key: fields[2],
                    aux_rand: fields[3],
                    message: fields[4],
                    signature: fields[5],
                    expected: match fields[6] {
                        "TRUE" => true,
                        "FALSE" => false,
                        other => panic!("unexpected verification result {other:?}"),
                    },
                }
            })
            .collect()
    }

    fn fixed<const N: usize>(hex_text: &str) -> [u8; N] {
        let bytes = hex::decode(hex_text).expect("vector field is hex");
        bytes
            .try_into()
            .unwrap_or_else(|b: Vec<u8>| panic!("expected {N} bytes, got {}", b.len()))
    }

    #[test]
    fn all_verification_vectors() {
        let vectors = vectors();
        assert_eq!(vectors.len(), 19, "the published file has 19 vectors");
        for v in &vectors {
            let public_key: [u8; 32] = fixed(v.public_key);
            let message = hex::decode(v.message).expect("message is hex");
            let signature: [u8; 64] = fixed(v.signature);
            assert_eq!(
                verify(&public_key, &message, &signature),
                v.expected,
                "vector {}",
                v.index
            );
        }
    }

    #[test]
    fn all_signing_vectors() {
        let mut signed = 0;
        for v in vectors().iter().filter(|v| !v.secret_key.is_empty()) {
            let secret: [u8; 32] = fixed(v.secret_key);
            let key = SigningKey::from_bytes(&secret.into()).expect("vector secret key is valid");
            let public_key: [u8; 32] = fixed(v.public_key);
            assert_eq!(
                <[u8; 32]>::from(key.verifying_key().to_bytes()),
                public_key,
                "vector {} public key",
                v.index
            );
            let message = hex::decode(v.message).expect("message is hex");
            let aux: [u8; 32] = fixed(v.aux_rand);
            let signature = sign(&key, &message, &aux).expect("vector signs");
            let want: [u8; 64] = fixed(v.signature);
            assert_eq!(signature, want, "vector {} signature", v.index);
            signed += 1;
        }
        assert_eq!(signed, 8, "the published file has 8 signing vectors");
    }
}
