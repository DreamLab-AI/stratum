//! Fixed-size identifiers written as 32 lower-case hex digits.

use std::fmt;

/// An identifier is not exactly 32 lower-case hex digits.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::ParseHexIdError;
/// use stratum_work_wire::lease::LeaseId;
///
/// let err = "x".parse::<LeaseId>().unwrap_err();
/// assert_eq!(err, ParseHexIdError { what: "lease" });
/// assert_eq!(err.to_string(), "lease is not 32 lower-case hex digits");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ParseHexIdError {
    /// What was being parsed.
    pub what: &'static str,
}

impl fmt::Display for ParseHexIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is not 32 lower-case hex digits", self.what)
    }
}

impl std::error::Error for ParseHexIdError {}

/// The operating system's random generator could not supply bytes.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::RandomUnavailable;
///
/// assert_eq!(RandomUnavailable.to_string(), "the operating system's random generator failed");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("the operating system's random generator failed")]
pub struct RandomUnavailable;

/// Fills `bytes` from the operating system's generator.
pub(crate) fn fill_random(bytes: &mut [u8]) -> Result<(), RandomUnavailable> {
    getrandom::fill(bytes).map_err(|_| RandomUnavailable)
}

/// Decodes exactly 32 lower-case hex digits.
pub(crate) fn decode_hex16(text: &str) -> Option<[u8; 16]> {
    if text.len() != 32 || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut out = [0u8; 16];
    hex::decode_to_slice(text, &mut out).ok()?;
    Some(out)
}

/// Defines a 16-byte identifier written as 32 lower-case hex digits, with
/// `from_bytes`, `as_bytes`, `to_hex`, `Display`, `Debug`, `FromStr` and
/// string serde.
macro_rules! hex16_id {
    ($(#[$doc:meta])* $name:ident, $what:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name([u8; 16]);

        impl $name {
            /// Wraps raw bytes.
            pub const fn from_bytes(bytes: [u8; 16]) -> Self {
                Self(bytes)
            }

            /// Returns the raw bytes.
            pub const fn as_bytes(&self) -> &[u8; 16] {
                &self.0
            }

            /// Returns the 32 lower-case hex digits.
            pub fn to_hex(&self) -> String {
                hex::encode(self.0)
            }
        }

        impl std::str::FromStr for $name {
            type Err = $crate::ParseHexIdError;

            /// Parses exactly 32 lower-case hex digits.
            fn from_str(text: &str) -> Result<Self, Self::Err> {
                $crate::ids::decode_hex16(text)
                    .map(Self)
                    .ok_or($crate::ParseHexIdError { what: $what })
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.to_hex())
            }
        }

        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self.to_hex())
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(&self.to_hex())
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let text = <String as serde::Deserialize>::deserialize(d)?;
                text.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

pub(crate) use hex16_id;

hex16_id!(
    /// A process's boot identifier: 16 random bytes drawn at start, so a
    /// restart is visible to every peer. The runner reports its own in
    /// `/v1/info`; the proxy sends its own on every lease-view poll.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_work_wire::BootId;
    ///
    /// let boot = BootId::from_bytes([9; 16]);
    /// assert_eq!(boot.to_string(), "09".repeat(16));
    /// ```
    BootId,
    "boot identifier"
);

hex16_id!(
    /// A controller epoch: 16 random bytes drawn at each controller start.
    /// Revisions count within one epoch.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_work_wire::Epoch;
    ///
    /// assert!("ab".repeat(16).parse::<Epoch>().is_ok());
    /// ```
    Epoch,
    "epoch"
);

impl BootId {
    /// Draws a new boot identifier from the operating system's generator.
    ///
    /// # Errors
    ///
    /// [`RandomUnavailable`] when the generator cannot supply bytes.
    pub fn generate() -> Result<Self, RandomUnavailable> {
        let mut bytes = [0u8; 16];
        fill_random(&mut bytes)?;
        Ok(Self(bytes))
    }
}

impl Epoch {
    /// Draws a new epoch from the operating system's generator.
    ///
    /// # Errors
    ///
    /// [`RandomUnavailable`] when the generator cannot supply bytes.
    pub fn generate() -> Result<Self, RandomUnavailable> {
        let mut bytes = [0u8; 16];
        fill_random(&mut bytes)?;
        Ok(Self(bytes))
    }
}

/// Serde for a key as 64 lower-case hex digits, for the wire members the
/// contract types `hex` (never `did:nostr:` text).
pub(crate) mod hex_pk {
    use serde::{Deserialize, Deserializer, Serializer};
    use stratum_node_core::DidNostr;

    pub(crate) fn serialize<S: Serializer>(pk: &DidNostr, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&pk.to_hex())
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DidNostr, D::Error> {
        let text = String::deserialize(d)?;
        DidNostr::from_hex(&text).map_err(serde::de::Error::custom)
    }
}
