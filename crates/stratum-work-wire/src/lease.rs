//! Leases: the identifier, the secret a job presents, and the monotonic
//! `not_after` reading that bounds a create.

use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use crate::ids::{fill_random, hex16_id, RandomUnavailable};

hex16_id!(
    /// The identifier of one lease: 32 lower-case hex digits, from the
    /// controller's generator. It names the lease directory, the
    /// container (`stratum-<node tag>-<lease>`) and the signing window.
    ///
    /// It has the same bytes as `stratum_signer::wire::LeaseId`; the
    /// controller and the proxy convert with
    /// `stratum_signer::wire::LeaseId::from_bytes(*lease.as_bytes())`, so this
    /// crate (and the job library above it) never links the signer.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_work_wire::lease::LeaseId;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let lease: LeaseId = "0f".repeat(16).parse()?;
    /// assert_eq!(lease.as_bytes(), &[0x0f; 16]);
    /// assert!("0F".repeat(16).parse::<LeaseId>().is_err());
    /// # Ok(())
    /// # }
    /// ```
    LeaseId,
    "lease"
);

/// The name of the lease secret's variable in the job's environment.
pub const LEASE_SECRET_ENV: &str = "STRATUM_LEASE_SECRET";

/// The one lease secret type: 32 bytes from the operating system's
/// generator, written as 64 lower-case hex characters, given once to one
/// attempt's container.
///
/// The controller makes it, stores only [`sha256`](Self::sha256), and
/// passes it once to the runner inside the create request's job
/// environment. It is never stored, logged, audited or put in an error
/// body: `Debug` and `Display` print `LeaseSecret(<redacted>)`, it has no
/// general serde implementation, and [`expose_hex`](Self::expose_hex) is
/// the only way to read it. The bytes are zeroised on drop.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::lease::LeaseSecret;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let secret = LeaseSecret::generate()?;
/// assert_eq!(format!("{secret:?}"), "LeaseSecret(<redacted>)");
/// assert_eq!(secret.to_string(), "LeaseSecret(<redacted>)");
///
/// let stored = secret.sha256();
/// assert!(LeaseSecret::verify_presented(&secret.expose_hex(), &stored));
/// assert!(!LeaseSecret::verify_presented(&"00".repeat(32), &stored));
/// assert!(!LeaseSecret::verify_presented(&secret.expose_hex().to_uppercase(), &stored));
/// # Ok(())
/// # }
/// ```
pub struct LeaseSecret([u8; 32]);

impl LeaseSecret {
    /// Draws a new secret from the operating system's generator.
    ///
    /// # Errors
    ///
    /// [`RandomUnavailable`] when the generator cannot supply bytes.
    pub fn generate() -> Result<Self, RandomUnavailable> {
        let mut bytes = [0u8; 32];
        if let Err(err) = fill_random(&mut bytes) {
            bytes.zeroize();
            return Err(err);
        }
        Ok(Self(bytes))
    }

    /// Reads a secret written as 64 lower-case hex characters, as a job
    /// reads `STRATUM_LEASE_SECRET` from its environment.
    ///
    /// # Errors
    ///
    /// [`MalformedSecret`] for anything else. The error never carries the
    /// text.
    pub fn from_hex(text: &str) -> Result<Self, MalformedSecret> {
        let mut bytes = [0u8; 32];
        if !is_secret_text(text) || hex::decode_to_slice(text, &mut bytes).is_err() {
            bytes.zeroize();
            return Err(MalformedSecret);
        }
        Ok(Self(bytes))
    }

    /// Returns the secret as 64 lower-case hex characters, in memory that
    /// is zeroised when dropped. This is the only way to read the secret.
    pub fn expose_hex(&self) -> Zeroizing<String> {
        Zeroizing::new(hex::encode(self.0))
    }

    /// Returns the SHA-256 of the 32 secret bytes: the value the store, the
    /// lease view and the proxy hold.
    pub fn sha256(&self) -> [u8; 32] {
        Sha256::digest(self.0).into()
    }

    /// Checks a presented secret against a stored hash.
    ///
    /// Anything but 64 lower-case hex characters is refused before hashing.
    /// Otherwise the SHA-256 of the decoded bytes is compared with `stored`
    /// with `subtle::ConstantTimeEq`, so the comparison takes the same time
    /// whichever byte differs.
    pub fn verify_presented(presented: &str, stored: &[u8; 32]) -> bool {
        let Ok(secret) = Self::from_hex(presented) else {
            return false;
        };
        bool::from(secret.sha256().ct_eq(stored))
    }
}

/// Exactly 64 characters of `[0-9a-f]`.
fn is_secret_text(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Drop for LeaseSecret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for LeaseSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LeaseSecret(<redacted>)")
    }
}

impl fmt::Display for LeaseSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LeaseSecret(<redacted>)")
    }
}

/// A presented or transmitted lease secret is not 64 lower-case hex
/// characters. It never carries the text.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::lease::{LeaseSecret, MalformedSecret};
///
/// assert_eq!(LeaseSecret::from_hex("abc").err(), Some(MalformedSecret));
/// assert_eq!(MalformedSecret.to_string(), "lease secret is not 64 lower-case hex characters");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("lease secret is not 64 lower-case hex characters")]
pub struct MalformedSecret;

/// Serde for the secret inside the runner's job environment, and nowhere
/// else. Deserialising never echoes the value in an error.
pub(crate) mod secret_serde {
    use serde::{Deserialize, Deserializer, Serializer};
    use zeroize::Zeroizing;

    use super::LeaseSecret;

    pub(crate) fn serialize<S: Serializer>(secret: &LeaseSecret, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&secret.expose_hex())
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<LeaseSecret, D::Error> {
        let text = Zeroizing::new(String::deserialize(d)?);
        LeaseSecret::from_hex(&text)
            .map_err(|_| serde::de::Error::custom("STRATUM_LEASE_SECRET is malformed"))
    }
}

/// How long after the controller's reading a create may still begin: the
/// contract's 30 s.
pub const NOT_AFTER_MARGIN: Duration = Duration::from_secs(30);

/// A reading of `CLOCK_MONOTONIC`, in nanoseconds.
///
/// Containers on the node daemon and the tenant daemon share one time
/// namespace with zero offsets (host spike, X3), so a reading the controller
/// takes is comparable with one the runner takes. A reboot ends every
/// container and lease, so a reading that does not survive one is harmless.
/// On the wire it is a JSON integer.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::lease::{not_after, MonoNanos, NOT_AFTER_MARGIN};
///
/// let before = MonoNanos::now();
/// let bound = not_after();
/// assert!(bound.get() >= before.get() + 30_000_000_000);
/// assert!(!bound.has_passed(MonoNanos::now()));
/// assert!(bound.has_passed(MonoNanos::new(bound.get() + 1)));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MonoNanos(u64);

impl MonoNanos {
    /// Wraps a reading.
    pub const fn new(nanos: u64) -> Self {
        Self(nanos)
    }

    /// Returns the reading in nanoseconds.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Reads `CLOCK_MONOTONIC` now.
    ///
    /// # Panics
    ///
    /// Never on Linux: the monotonic clock is never negative, and its
    /// nanoseconds fit in a `u64` for 584 years of uptime.
    pub fn now() -> Self {
        let ts = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        let secs = u64::try_from(ts.tv_sec).expect("the monotonic clock is not negative");
        let nanos = u64::try_from(ts.tv_nsec).expect("tv_nsec is below one second");
        Self(secs.saturating_mul(1_000_000_000).saturating_add(nanos))
    }

    /// Returns this reading plus `duration`, saturating.
    #[must_use]
    pub fn saturating_add(self, duration: Duration) -> Self {
        let nanos = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        Self(self.0.saturating_add(nanos))
    }

    /// Returns `true` when `now` is after this bound.
    pub fn has_passed(self, now: MonoNanos) -> bool {
        now > self
    }
}

/// Returns the `not_after` bound of a create the controller sends now: its
/// `CLOCK_MONOTONIC` reading plus [`NOT_AFTER_MARGIN`]. The runner does not
/// begin a create whose bound has passed (409 `create_expired`).
pub fn not_after() -> MonoNanos {
    MonoNanos::now().saturating_add(NOT_AFTER_MARGIN)
}
