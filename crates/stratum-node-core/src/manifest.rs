//! Application manifests: the shape an administrator approves, its
//! validation, and the limits a job runs under.
//!
//! A manifest is JSON with unknown members refused. [`ValidManifest::parse`]
//! reads it member by member, so that a refusal names the member and the
//! rule it broke ([`ManifestError::field`], [`ManifestError::rule`]), then
//! applies the defaults and checks every limit against the node's
//! [`JobCeilings`]. [`Manifest`] is the accepted shape, with serde for
//! storage and display.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Number, Value};

use crate::app_egress::{
    EgressDestination, LanDestination, ManifestEgress, MAX_EGRESS_DESTINATIONS,
    MAX_LAN_DESTINATIONS,
};
use crate::app_secrets::{
    is_valid_secret_name, ManifestSecret, MAX_MANIFEST_SECRETS, MAX_SECRET_DESCRIPTION_CHARS,
};
use crate::calendar::{MissedPolicy, MIN_CALENDAR_GAP_SECS};
use crate::did::DidNostr;
use crate::encoding;
use crate::pod_path::{ParsePodPathError, PodPath};

/// The most containers one manifest may grant.
pub const MAX_CONTAINERS: usize = 8;

/// The shortest timeout a manifest may ask for, in seconds. It gives an
/// attempt at least 180 s of retry window before the 60 s cut-off.
pub const MIN_TIMEOUT_SECS: u64 = 240;

/// The smallest `memory_bytes` a manifest may ask for: 6 MiB, the least
/// the container engine accepts.
pub const MIN_MEMORY_BYTES: u64 = 6 * 1024 * 1024;

/// `memory_bytes` must be a multiple of this many bytes (one page). The
/// kernel rounds a memory limit down to a whole page, so any other value
/// could never be verified as applied.
pub const MEMORY_STEP_BYTES: u64 = 4096;

/// The longest `name` or `version`, in characters.
pub const MAX_LABEL_CHARS: usize = 128;

/// The prefix of an [`ImageId`].
const IMAGE_ID_PREFIX: &str = "sha256:";

/// A key that stands in for the owner when a manifest path is checked
/// (plan Q18): the path rule does not depend on the owner segment.
const STAND_IN_OWNER: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

/// A container image identifier: `sha256:` and 64 lower-case hex digits.
///
/// This is the image ID the tenant daemon reports, never a tag or a
/// repository digest. "The same image" means the same image ID.
///
/// # Examples
///
/// ```
/// use stratum_node_core::ImageId;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let id: ImageId = format!("sha256:{}", "ab".repeat(32)).parse()?;
/// assert_eq!(id.hex(), "ab".repeat(32));
/// assert!("sha256:AB".parse::<ImageId>().is_err());
/// assert!("ab".repeat(32).parse::<ImageId>().is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ImageId(String);

impl ImageId {
    /// Builds an image ID from the 32 bytes of its digest.
    pub fn from_digest(digest: [u8; 32]) -> Self {
        Self(format!("{IMAGE_ID_PREFIX}{}", hex::encode(digest)))
    }

    /// Returns the text form, `sha256:<64 hex>`.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns the 64 hex digits after `sha256:`.
    pub fn hex(&self) -> &str {
        &self.0[IMAGE_ID_PREFIX.len()..]
    }
}

impl FromStr for ImageId {
    type Err = ParseImageIdError;

    /// Parses exactly `sha256:` followed by 64 lower-case hex digits.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let digits = text
            .strip_prefix(IMAGE_ID_PREFIX)
            .ok_or(ParseImageIdError)?;
        if digits.len() == 64 && encoding::is_lower_hex(digits) {
            Ok(Self(text.to_owned()))
        } else {
            Err(ParseImageIdError)
        }
    }
}

impl fmt::Display for ImageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for ImageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ImageId({})", self.0)
    }
}

impl Serialize for ImageId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ImageId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// The text is not `sha256:` followed by 64 lower-case hex digits.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{ImageId, ParseImageIdError};
///
/// assert_eq!("latest".parse::<ImageId>(), Err(ParseImageIdError));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("image id is not sha256: followed by 64 lower-case hex digits")]
pub struct ParseImageIdError;

/// A CPU limit in thousandths of a CPU.
///
/// In JSON it is a decimal number of CPUs with at most three decimal places
/// (`1.5` is 1500 millicpus); nothing after parsing uses floating point. The
/// expected `cpu.max` is `<millicpus × 100> 100000` and Docker's `NanoCpus`
/// is millicpus × 10⁶.
///
/// # Examples
///
/// ```
/// use stratum_node_core::MilliCpus;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let cpus: MilliCpus = serde_json::from_str("1.5")?;
/// assert_eq!(cpus.get(), 1500);
/// assert_eq!(cpus.cpu_max(), "150000 100000");
/// assert_eq!(cpus.nano_cpus(), 1_500_000_000);
/// assert_eq!(serde_json::to_string(&cpus)?, "1.5");
/// assert!(serde_json::from_str::<MilliCpus>("0.0005").is_err());
/// assert!(serde_json::from_str::<MilliCpus>("-1").is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MilliCpus(u32);

impl MilliCpus {
    /// Wraps a count of millicpus.
    pub const fn new(millicpus: u32) -> Self {
        Self(millicpus)
    }

    /// Returns the count of millicpus.
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Returns the cgroup v2 `cpu.max` text the runner expects to read:
    /// `<millicpus × 100> 100000`.
    pub fn cpu_max(self) -> String {
        format!("{} 100000", u64::from(self.0) * 100)
    }

    /// Returns Docker's `NanoCpus`: millicpus × 10⁶.
    pub fn nano_cpus(self) -> u64 {
        u64::from(self.0) * 1_000_000
    }

    /// Reads a JSON number of CPUs.
    fn from_number(number: &Number) -> Result<Self, CpusError> {
        if let Some(whole) = number.as_u64() {
            return whole
                .checked_mul(1000)
                .and_then(|m| u32::try_from(m).ok())
                .map(Self)
                .ok_or(CpusError::TooLarge);
        }
        if number.as_i64().is_some() {
            return Err(CpusError::NotPositive);
        }
        let value = number.as_f64().ok_or(CpusError::Precision)?;
        if value.is_sign_negative() {
            return Err(CpusError::NotPositive);
        }
        // `Display` for f64 is the shortest text that reads back as the same
        // value and never uses an exponent, so the decimal places are
        // counted on the number's value, not on how the sender wrote it.
        let text = value.to_string();
        let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
        if fraction.len() > 3 {
            return Err(CpusError::Precision);
        }
        let whole: u32 = whole.parse().map_err(|_| CpusError::TooLarge)?;
        let mut thousandths = 0u32;
        for (place, digit) in fraction.bytes().enumerate() {
            let scale = match place {
                0 => 100,
                1 => 10,
                _ => 1,
            };
            thousandths += u32::from(digit - b'0') * scale;
        }
        whole
            .checked_mul(1000)
            .and_then(|m| m.checked_add(thousandths))
            .map(Self)
            .ok_or(CpusError::TooLarge)
    }
}

/// Why a JSON number is not a CPU count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CpusError {
    /// Negative.
    NotPositive,
    /// More than three decimal places.
    Precision,
    /// Beyond `u32::MAX` millicpus.
    TooLarge,
}

impl Serialize for MilliCpus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let whole = self.0 / 1000;
        let thousandths = self.0 % 1000;
        if thousandths == 0 {
            return serializer.serialize_u32(whole);
        }
        // The nearest f64 to a three-place decimal prints back as that
        // decimal, so this writes `1.5`, never `1.50000000001`.
        serializer.serialize_f64(f64::from(self.0) / 1000.0)
    }
}

impl<'de> Deserialize<'de> for MilliCpus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let number = Number::deserialize(deserializer)?;
        Self::from_number(&number).map_err(|e| {
            serde::de::Error::custom(match e {
                CpusError::NotPositive => "cpus is negative",
                CpusError::Precision => "cpus has more than three decimal places",
                CpusError::TooLarge => "cpus is too large",
            })
        })
    }
}

/// How a manifest runs, as a finite job or a supervised sidecar.
///
/// # Examples
///
/// ```
/// use stratum_node_core::ManifestProfile;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// assert_eq!(serde_json::to_string(&ManifestProfile::Job)?, "\"job\"");
/// assert!(serde_json::from_str::<ManifestProfile>("\"service\"").is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum ManifestProfile {
    /// A job: started for one period, it runs until it reports a result or
    /// its timeout.
    Job,
    /// A supervised, installation-private service with a bounded lease.
    Sidecar,
}

/// The most workspace an application may be given, or an installation
/// asks for: `"none"`, `"read"` or `"write"`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::WorkspaceMode;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// assert_eq!(WorkspaceMode::default(), WorkspaceMode::None);
/// assert!(WorkspaceMode::Read <= WorkspaceMode::Write);
/// assert_eq!(serde_json::from_str::<WorkspaceMode>("\"write\"")?, WorkspaceMode::Write);
/// assert_eq!(WorkspaceMode::None.as_str(), "none");
/// # Ok(())
/// # }
/// ```
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum WorkspaceMode {
    /// No workspace.
    #[default]
    None,
    /// The workspace mounted read-only.
    Read,
    /// The workspace mounted read-write.
    Write,
}

impl WorkspaceMode {
    /// Every mode, least to most.
    pub const ALL: [Self; 3] = [Self::None, Self::Read, Self::Write];

    /// Returns the lowercase name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Read => "read",
            Self::Write => "write",
        }
    }
}

impl fmt::Display for WorkspaceMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for WorkspaceMode {
    type Err = ParseNameError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|m| m.as_str() == text)
            .ok_or(ParseNameError)
    }
}

/// A WAC access mode a manifest may grant: `"Read"` or `"Write"`.
///
/// `Append` and `Control` are not grantable: an application key never holds
/// `Control`, so it can never change an ACL.
///
/// # Examples
///
/// ```
/// use stratum_node_core::AclMode;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// assert_eq!(serde_json::to_string(&AclMode::Read)?, "\"Read\"");
/// assert!(serde_json::from_str::<AclMode>("\"Control\"").is_err());
/// assert_eq!(AclMode::Write.iri(), "acl:Write");
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum AclMode {
    /// `acl:Read`.
    Read,
    /// `acl:Write`.
    Write,
}

impl AclMode {
    /// Returns the name as written in a manifest, `Read` or `Write`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "Read",
            Self::Write => "Write",
        }
    }

    /// Returns the prefixed IRI, `acl:Read` or `acl:Write`.
    pub fn iri(self) -> &'static str {
        match self {
            Self::Read => "acl:Read",
            Self::Write => "acl:Write",
        }
    }
}

impl fmt::Display for AclMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A pod operation a manifest may allow: `GET`, `HEAD`, `PUT` or `DELETE`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::PodMethod;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// assert_eq!("PUT".parse::<PodMethod>()?, PodMethod::Put);
/// assert!(PodMethod::Delete.needs_write());
/// assert!(!PodMethod::Head.needs_write());
/// assert!("POST".parse::<PodMethod>().is_err());
/// assert_eq!(serde_json::to_string(&PodMethod::Get)?, "\"GET\"");
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
#[non_exhaustive]
pub enum PodMethod {
    /// `GET`.
    Get,
    /// `HEAD`.
    Head,
    /// `PUT`.
    Put,
    /// `DELETE`.
    Delete,
}

impl PodMethod {
    /// Every operation.
    pub const ALL: [Self; 4] = [Self::Get, Self::Head, Self::Put, Self::Delete];

    /// Returns the method name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
        }
    }

    /// Returns `true` for `PUT` and `DELETE`, which need [`AclMode::Write`].
    pub fn needs_write(self) -> bool {
        matches!(self, Self::Put | Self::Delete)
    }
}

impl fmt::Display for PodMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PodMethod {
    type Err = ParseNameError;

    /// Parses an upper-case method name, exactly.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|m| m.as_str() == text)
            .ok_or(ParseNameError)
    }
}

/// The text is not one of the type's names. The match is exact and
/// case-sensitive.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{ParseNameError, PodMethod};
///
/// assert_eq!("get".parse::<PodMethod>(), Err(ParseNameError));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("not a recognised name")]
pub struct ParseNameError;

/// A manifest container path: relative to the owner's pod root, naming a
/// container.
///
/// The path rule: no leading `/`, exactly one terminal `/`, no empty inner
/// segment, no `.` or `..` segment and no `%`; it is case-sensitive and
/// never decoded. It is checked by prefixing `/pods/<owner>/` and applying
/// [`PodPath::parse`] to the result, which must be a container and not an
/// ACL. Its first segment may not be `profile`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{ContainerPath, DidNostr};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let path: ContainerPath = "reports/2026/".parse()?;
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// assert_eq!(path.under(&owner).as_str(), format!("/pods/{}/reports/2026/", owner.to_hex()));
///
/// for bad in ["", "/reports/", "reports", "reports//", "a/../b/", "a%2F/", "profile/", "Reports Ö/"] {
///     assert!(bad.parse::<ContainerPath>().is_err(), "{bad}");
/// }
/// assert!("profiles/".parse::<ContainerPath>().is_ok());
/// # Ok(())
/// # }
/// ```
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContainerPath(String);

impl ContainerPath {
    /// Checks `text` against the path rule.
    ///
    /// # Errors
    ///
    /// Returns the first rule the text breaks, as a [`ContainerPathError`].
    pub fn parse(text: &str) -> Result<Self, ContainerPathError> {
        if text.is_empty() {
            return Err(ContainerPathError::Empty);
        }
        if text.starts_with('/') {
            return Err(ContainerPathError::LeadingSlash);
        }
        if text.contains('%') {
            return Err(ContainerPathError::Percent);
        }
        if !text.ends_with('/') {
            return Err(ContainerPathError::NotAContainer);
        }
        let full = PodPath::parse(&format!("/pods/{STAND_IN_OWNER}/{text}"))
            .map_err(ContainerPathError::Shape)?;
        if !full.is_container() {
            return Err(ContainerPathError::NotAContainer);
        }
        if full.is_acl() {
            return Err(ContainerPathError::Acl);
        }
        if text.split('/').next() == Some("profile") {
            return Err(ContainerPathError::Profile);
        }
        Ok(Self(text.to_owned()))
    }

    /// Returns the relative path, ending in `/`.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns the full pod path of this container in `owner`'s pod.
    ///
    /// # Panics
    ///
    /// Never: the path rule was checked on construction with a stand-in
    /// owner, and the rule does not depend on the owner.
    pub fn under(&self, owner: &DidNostr) -> PodPath {
        PodPath::parse(&format!("/pods/{}/{}", owner.to_hex(), self.0))
            .expect("a checked container path is valid under every owner")
    }
}

impl FromStr for ContainerPath {
    type Err = ContainerPathError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl fmt::Display for ContainerPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for ContainerPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ContainerPath({})", self.0)
    }
}

impl AsRef<str> for ContainerPath {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Serialize for ContainerPath {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ContainerPath {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// The rule of the manifest path rule that a path breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ContainerPathError {
    /// The path is empty (the pod root is not grantable).
    #[error("container path is empty")]
    Empty,
    /// The path starts with `/`.
    #[error("container path starts with /")]
    LeadingSlash,
    /// The path holds `%`.
    #[error("container path holds %")]
    Percent,
    /// The path does not end in `/`.
    #[error("container path does not name a container")]
    NotAContainer,
    /// The pod path parser refused the prefixed path: a character outside
    /// `A–Z a–z 0–9 - . _ ~ /`, a `.` or `..` segment, or an empty segment.
    #[error("container path breaks the pod path rule: {0}")]
    Shape(ParsePodPathError),
    /// The path is an ACL.
    #[error("container path is an ACL")]
    Acl,
    /// The first segment is `profile`.
    #[error("container path is under profile/")]
    Profile,
}

/// One granted container: its path, the modes and the operations.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{AclMode, ContainerGrant, PodMethod};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let grant: ContainerGrant = serde_json::from_str(
///     r#"{"path":"reports/","modes":["Read","Write"],"operations":["GET","PUT"]}"#,
/// )?;
/// assert!(grant.allows(PodMethod::Put));
/// assert!(!grant.allows(PodMethod::Delete));
/// assert_eq!(grant.modes, [AclMode::Read, AclMode::Write]);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerGrant {
    /// The container, relative to the pod root.
    pub path: ContainerPath,
    /// `[Read]` or `[Read, Write]`.
    pub modes: Vec<AclMode>,
    /// The operations allowed on the container and below it.
    pub operations: Vec<PodMethod>,
}

impl ContainerGrant {
    /// Returns `true` when `method` is one of this grant's operations.
    pub fn allows(&self, method: PodMethod) -> bool {
        self.operations.contains(&method)
    }

    /// Returns `true` when the grant includes [`AclMode::Write`].
    pub fn writes(&self) -> bool {
        self.modes.contains(&AclMode::Write)
    }
}

/// The limits a manifest names; an absent limit takes its default.
///
/// # Examples
///
/// ```
/// use stratum_node_core::ManifestLimits;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let limits: ManifestLimits = serde_json::from_str(r#"{"cpus":0.5,"timeout_secs":300}"#)?;
/// assert_eq!(limits.cpus.map(|c| c.get()), Some(500));
/// assert_eq!(limits.memory_bytes, None);
/// assert_eq!(serde_json::to_string(&limits)?, r#"{"cpus":0.5,"timeout_secs":300}"#);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestLimits {
    /// CPUs, as millicpus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus: Option<MilliCpus>,
    /// Memory, in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
    /// Processes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pids: Option<u64>,
    /// The `/tmp` tmpfs size, in bytes; below `memory_bytes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmp_bytes: Option<u64>,
    /// The attempt's timeout, in seconds; at least [`MIN_TIMEOUT_SECS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// The limits a job actually runs under: the manifest's, with defaults
/// applied.
///
/// # Examples
///
/// ```
/// use stratum_node_core::JobLimits;
///
/// let d = JobLimits::DEFAULT;
/// assert_eq!(d.cpus.get(), 1000);
/// assert_eq!(d.memory_bytes, 512 * 1024 * 1024);
/// assert_eq!((d.pids, d.tmp_bytes, d.timeout_secs), (128, 64 * 1024 * 1024, 600));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobLimits {
    /// CPUs, as millicpus.
    pub cpus: MilliCpus,
    /// Memory, in bytes; swap is set equal, so `memory.swap.max` is 0.
    pub memory_bytes: u64,
    /// Processes.
    pub pids: u64,
    /// The `/tmp` tmpfs size, in bytes.
    pub tmp_bytes: u64,
    /// The attempt's timeout, in seconds.
    pub timeout_secs: u64,
}

impl JobLimits {
    /// The defaults for a limit a manifest omits: 1 CPU, 512 MiB, 128
    /// processes, 64 MiB scratch, 600 s.
    pub const DEFAULT: Self = Self {
        cpus: MilliCpus::new(1000),
        memory_bytes: 512 * 1024 * 1024,
        pids: 128,
        tmp_bytes: 64 * 1024 * 1024,
        timeout_secs: 600,
    };
}

/// The node's ceilings on job limits, from configuration
/// (`limits.job_max_*`). Approval refuses a manifest above them, and so does
/// launch, in case a ceiling was lowered since.
///
/// # Examples
///
/// ```
/// use stratum_node_core::JobCeilings;
///
/// let c = JobCeilings::DEFAULT;
/// assert_eq!(c.cpus.get(), 4000);
/// assert_eq!(c.memory_bytes, 4 * 1024 * 1024 * 1024);
/// assert_eq!((c.pids, c.tmp_bytes, c.timeout_secs), (512, 1024 * 1024 * 1024, 3600));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JobCeilings {
    /// CPUs, as millicpus.
    pub cpus: MilliCpus,
    /// Memory, in bytes.
    pub memory_bytes: u64,
    /// Processes.
    pub pids: u64,
    /// The `/tmp` tmpfs size, in bytes.
    pub tmp_bytes: u64,
    /// The attempt's timeout, in seconds.
    pub timeout_secs: u64,
}

impl JobCeilings {
    /// The contract's default ceilings: 4 CPUs, 4 GiB, 512 processes, 1 GiB
    /// scratch, 3600 s.
    pub const DEFAULT: Self = Self {
        cpus: MilliCpus::new(4000),
        memory_bytes: 4 * 1024 * 1024 * 1024,
        pids: 512,
        tmp_bytes: 1024 * 1024 * 1024,
        timeout_secs: 3600,
    };
}

/// An application manifest, in the shape an administrator approves.
///
/// Deserialising refuses unknown members and malformed values, but does not
/// check the cross-member rules or the ceilings; use [`ValidManifest::parse`]
/// on anything received. Serialising writes the members in this order.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{JobCeilings, ValidManifest};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let json = format!(
///     r#"{{"name":"report","version":"1.0.0","image_id":"sha256:{}","profile":"job",
///        "containers":[{{"path":"reports-input/","modes":["Read"],"operations":["GET"]}},
///                      {{"path":"reports/","modes":["Read","Write"],"operations":["GET","HEAD","PUT"]}}],
///        "workspace":"none","max_body_bytes":65536,"limits":{{"timeout_secs":300}}}}"#,
///     "ab".repeat(32)
/// );
/// let valid = ValidManifest::parse(json.as_bytes(), &JobCeilings::DEFAULT)?;
/// assert_eq!(valid.limits().timeout_secs, 300);
/// assert_eq!(valid.limits().pids, 128);
/// assert_eq!(valid.manifest().containers.len(), 2);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// The application's name; a label only.
    pub name: String,
    /// The application's version; a label only. A new version is a new
    /// application.
    pub version: String,
    /// The image the runner starts.
    pub image_id: ImageId,
    /// The execution profile. A sidecar serves calls over its lease socket.
    pub profile: ManifestProfile,
    /// Tool names for a sidecar. Empty and omitted for a one-shot job.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// One to eight granted containers.
    pub containers: Vec<ContainerGrant>,
    /// The most workspace the application may be given.
    pub workspace: WorkspaceMode,
    /// The largest request body the application may send, in bytes; the
    /// proxy applies the smaller of this and `limits.max_pod_body_bytes`.
    pub max_body_bytes: u64,
    /// The limits; absent members take their defaults.
    #[serde(default)]
    pub limits: ManifestLimits,
    /// The bounds on a member's schedule; absent, the node's own apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<ManifestSchedule>,
    /// The secrets a member may set for an installation, at most
    /// [`MAX_MANIFEST_SECRETS`](crate::MAX_MANIFEST_SECRETS) (Step 4f).
    /// Absent, the manifest declares none and serialises without the
    /// member, byte for byte as before it existed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<ManifestSecret>,
    /// The external destinations the application may ask to reach (Step 4f,
    /// slice 3). Declaring grants nothing: the administrator approves the
    /// class, the node switches it on and the member consents. Absent, the
    /// manifest serialises without the member, byte for byte as before it
    /// existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress: Option<ManifestEgress>,
}

/// The bounds an application's manifest sets on the schedule a member may
/// choose at install (Step 4f). The member picks the schedule; the author
/// says how often is too often and whether a late run is acceptable.
///
/// A manifest without `schedule` serialises without the member, byte for
/// byte as before the member existed.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{ManifestSchedule, MissedPolicy};
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let bounds: ManifestSchedule =
///     serde_json::from_str(r#"{"min_interval_secs":3600,"missed":"skip"}"#)?;
/// assert_eq!(bounds.min_interval_secs, Some(3600));
/// assert_eq!(bounds.missed, Some(MissedPolicy::Skip));
/// assert!(bounds.forbids_late_runs());
/// assert_eq!(serde_json::to_string(&ManifestSchedule::default())?, "{}");
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestSchedule {
    /// The smallest gap between two runs the application accepts, in
    /// seconds: [`MIN_CALENDAR_GAP_SECS`] to
    /// [`MAX_MANIFEST_SCHEDULE_INTERVAL_SECS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_interval_secs: Option<u64>,
    /// `skip` when the application must never run late; no other value is
    /// accepted, because `run_latest` is what a member may already choose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed: Option<MissedPolicy>,
}

impl ManifestSchedule {
    /// Returns `true` when the manifest says `"missed": "skip"`: a member
    /// may then install only with the `skip` policy.
    pub fn forbids_late_runs(&self) -> bool {
        self.missed == Some(MissedPolicy::Skip)
    }
}

/// The largest `schedule.min_interval_secs` a manifest may state: 365 days,
/// the smallest gap of a schedule that runs once a year.
pub const MAX_MANIFEST_SCHEDULE_INTERVAL_SECS: u64 = 31_536_000;

/// A manifest that passed validation, with its effective limits.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{JobCeilings, ManifestRule, MilliCpus, ValidManifest};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let json = format!(
///     r#"{{"name":"n","version":"1","image_id":"sha256:{}","profile":"job",
///        "containers":[{{"path":"a/","modes":["Read"],"operations":["PUT"]}}],
///        "workspace":"none","max_body_bytes":1}}"#,
///     "00".repeat(32)
/// );
/// let err = ValidManifest::parse(json.as_bytes(), &JobCeilings::DEFAULT).unwrap_err();
/// assert_eq!(err.rule(), ManifestRule::WriteOperationWithoutWrite);
/// assert_eq!(err.field(), "containers[0].operations");
///
/// // A lowered ceiling refuses a manifest that was valid before.
/// let ok = json.replace(r#""operations":["PUT"]"#, r#""operations":["GET"]"#);
/// let valid = ValidManifest::parse(ok.as_bytes(), &JobCeilings::DEFAULT)?;
/// let lowered = JobCeilings { cpus: MilliCpus::new(500), ..JobCeilings::DEFAULT };
/// assert_eq!(valid.check_ceilings(&lowered).unwrap_err().field(), "limits.cpus");
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ValidManifest {
    manifest: Manifest,
    limits: JobLimits,
}

impl ValidManifest {
    /// Parses and validates a manifest's JSON bytes against `ceilings`.
    ///
    /// # Errors
    ///
    /// Returns a [`ManifestError`] naming the first member that breaks a
    /// rule, checked in document order of the members listed under
    /// [`ManifestRule`].
    pub fn parse(json: &[u8], ceilings: &JobCeilings) -> Result<Self, ManifestError> {
        let value: Value =
            serde_json::from_slice(json).map_err(|_| ManifestError::new(ManifestRule::Json, ""))?;
        Self::from_value(&value, ceilings)
    }

    /// Validates a manifest already parsed as JSON, such as the `manifest`
    /// member of an approval request.
    ///
    /// # Errors
    ///
    /// As [`ValidManifest::parse`].
    pub fn from_value(value: &Value, ceilings: &JobCeilings) -> Result<Self, ManifestError> {
        let manifest = read_manifest(value)?;
        let limits = effective_limits(&manifest.limits);
        check_limits(&limits, ceilings)?;
        Ok(Self { manifest, limits })
    }

    /// Re-checks the effective limits against `ceilings`, as launch does.
    ///
    /// # Errors
    ///
    /// [`ManifestRule::LimitAboveCeiling`] naming the first limit above its
    /// ceiling.
    pub fn check_ceilings(&self, ceilings: &JobCeilings) -> Result<(), ManifestError> {
        check_limits(&self.limits, ceilings)
    }

    /// Returns the manifest.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Returns the effective limits.
    pub fn limits(&self) -> JobLimits {
        self.limits
    }

    /// Returns the manifest, consuming the validated wrapper.
    pub fn into_manifest(self) -> Manifest {
        self.manifest
    }

    /// Returns the manifest serialised as compact JSON, the form the store
    /// keeps and [`ValidManifest::parse`] reads back.
    ///
    /// # Panics
    ///
    /// Never: every member serialises.
    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.manifest).expect("a manifest always serialises")
    }
}

/// The validation rule a manifest broke.
///
/// Each row of the contract's validation list has one variant, so a refusal
/// table can name its case; the shape rules (JSON, members, types) have
/// their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ManifestRule {
    /// The bytes are not a JSON object.
    Json,
    /// A member the manifest does not define.
    UnknownMember,
    /// A required member is absent.
    MissingMember,
    /// A member has the wrong JSON type.
    WrongType,
    /// `name` or `version` is empty, longer than [`MAX_LABEL_CHARS`] or
    /// holds a control character.
    Label,
    /// `image_id` is not `sha256:` and 64 lower-case hex digits.
    ImageId,
    /// Unknown profile, invalid tool list or incompatible profile options.
    Profile,
    /// Zero containers, or more than [`MAX_CONTAINERS`].
    ContainerCount,
    /// A path that fails the path rule.
    Path,
    /// A mode other than `Read` or `Write` (so no `Control` and no
    /// `Append`).
    Mode,
    /// Modes other than exactly `["Read"]` or `["Read","Write"]`.
    ModeSet,
    /// An operation not in `GET`, `HEAD`, `PUT`, `DELETE`.
    Operation,
    /// No operation, or one listed twice.
    OperationSet,
    /// `PUT` or `DELETE` on a container without `Write`.
    WriteOperationWithoutWrite,
    /// Two entries for one path.
    DuplicatePath,
    /// `workspace` is not `"none"`, `"read"` or `"write"`.
    Workspace,
    /// `max_body_bytes` is zero or negative.
    MaxBodyBytes,
    /// A limit that is zero or negative, or `cpus` that is not a number of
    /// CPUs with at most three decimal places.
    LimitNotPositive,
    /// A limit above the node's ceiling.
    LimitAboveCeiling,
    /// `memory_bytes` below [`MIN_MEMORY_BYTES`], or not a multiple of
    /// [`MEMORY_STEP_BYTES`].
    MemoryNotUsable,
    /// `tmp_bytes` at or above `memory_bytes`.
    TmpNotBelowMemory,
    /// `timeout_secs` below [`MIN_TIMEOUT_SECS`].
    TimeoutTooShort,
    /// `schedule.min_interval_secs` below [`MIN_CALENDAR_GAP_SECS`] or above
    /// [`MAX_MANIFEST_SCHEDULE_INTERVAL_SECS`].
    ScheduleInterval,
    /// `schedule.missed` is not `"skip"`.
    ScheduleMissed,
    /// `secrets` holds more than eight entries, or an entry is neither an
    /// object with a name and the optional `required` and `description`
    /// nor within their bounds: the name outside `[a-z][a-z0-9_]{0,31}`,
    /// a repeated name, or a description over 200 characters or holding a
    /// control character.
    Secrets,
    /// `egress` is not an object whose `external` (up to eight exact DNS
    /// names and ports; no wildcard, no IP literal) and `lan` (up to eight
    /// DNS names or canonical IP literals in private space, with ports; no
    /// wildcard) lists hold at least one destination between them, with no
    /// duplicate and no host in both lists; or `max_bytes` is not
    /// positive; or `actuates` is not a boolean, or is `true` without a
    /// destination or without `schedule.missed` being `"skip"`.
    Egress,
}

impl ManifestRule {
    /// Returns a short, stable name for the rule, such as
    /// `duplicate_path`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::UnknownMember => "unknown_member",
            Self::MissingMember => "missing_member",
            Self::WrongType => "wrong_type",
            Self::Label => "label",
            Self::ImageId => "image_id",
            Self::Profile => "profile",
            Self::ContainerCount => "container_count",
            Self::Path => "path",
            Self::Mode => "mode",
            Self::ModeSet => "mode_set",
            Self::Operation => "operation",
            Self::OperationSet => "operation_set",
            Self::WriteOperationWithoutWrite => "write_operation_without_write",
            Self::DuplicatePath => "duplicate_path",
            Self::Workspace => "workspace",
            Self::MaxBodyBytes => "max_body_bytes",
            Self::LimitNotPositive => "limit_not_positive",
            Self::LimitAboveCeiling => "limit_above_ceiling",
            Self::MemoryNotUsable => "memory_not_usable",
            Self::TmpNotBelowMemory => "tmp_not_below_memory",
            Self::TimeoutTooShort => "timeout_too_short",
            Self::ScheduleInterval => "schedule_interval",
            Self::ScheduleMissed => "schedule_missed",
            Self::Secrets => "secrets",
            Self::Egress => "egress",
        }
    }
}

impl fmt::Display for ManifestRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A manifest refusal: the rule and the member it concerns.
///
/// The controller answers it as 400 `invalid` with `error.field` set to
/// [`field`](Self::field). The message never echoes a member's value.
#[derive(Debug, Clone, PartialEq, Eq, Hash, thiserror::Error)]
#[error("manifest refused at {field}: {rule}")]
pub struct ManifestError {
    rule: ManifestRule,
    field: String,
}

impl ManifestError {
    fn new(rule: ManifestRule, field: impl Into<String>) -> Self {
        Self {
            rule,
            field: field.into(),
        }
    }

    /// Returns the rule broken.
    pub fn rule(&self) -> ManifestRule {
        self.rule
    }

    /// Returns the member, as a path such as `containers[1].modes` or
    /// `limits.cpus`; empty for [`ManifestRule::Json`].
    pub fn field(&self) -> &str {
        &self.field
    }
}

/// The members of a manifest, in order.
const MANIFEST_MEMBERS: [&str; 12] = [
    "name",
    "version",
    "image_id",
    "profile",
    "tools",
    "containers",
    "workspace",
    "max_body_bytes",
    "limits",
    "schedule",
    "secrets",
    "egress",
];

/// The members of `egress`.
const EGRESS_MEMBERS: [&str; 4] = ["external", "lan", "actuates", "max_bytes"];

/// The members of a destination.
const DESTINATION_MEMBERS: [&str; 2] = ["host", "port"];

/// The members of a `secrets` entry.
const SECRET_MEMBERS: [&str; 3] = ["name", "required", "description"];

/// The members of `schedule`.
const SCHEDULE_MEMBERS: [&str; 2] = ["min_interval_secs", "missed"];

/// The members of a container entry.
const CONTAINER_MEMBERS: [&str; 3] = ["path", "modes", "operations"];

/// The members of `limits`.
const LIMIT_MEMBERS: [&str; 5] = ["cpus", "memory_bytes", "pids", "tmp_bytes", "timeout_secs"];

fn object<'v>(value: &'v Value, field: &str) -> Result<&'v Map<String, Value>, ManifestError> {
    value
        .as_object()
        .ok_or_else(|| ManifestError::new(ManifestRule::WrongType, field))
}

fn no_unknown(map: &Map<String, Value>, known: &[&str], prefix: &str) -> Result<(), ManifestError> {
    match map.keys().find(|k| !known.contains(&k.as_str())) {
        Some(key) => Err(ManifestError::new(
            ManifestRule::UnknownMember,
            join_field(prefix, key),
        )),
        None => Ok(()),
    }
}

fn join_field(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

fn required<'v>(
    map: &'v Map<String, Value>,
    key: &str,
    field: &str,
) -> Result<&'v Value, ManifestError> {
    map.get(key)
        .ok_or_else(|| ManifestError::new(ManifestRule::MissingMember, field))
}

fn string<'v>(value: &'v Value, field: &str) -> Result<&'v str, ManifestError> {
    value
        .as_str()
        .ok_or_else(|| ManifestError::new(ManifestRule::WrongType, field))
}

fn label(value: &Value, field: &str) -> Result<String, ManifestError> {
    let text = string(value, field)?;
    if text.is_empty()
        || text.chars().count() > MAX_LABEL_CHARS
        || text.chars().any(char::is_control)
    {
        return Err(ManifestError::new(ManifestRule::Label, field));
    }
    Ok(text.to_owned())
}

/// A positive integer member. A non-number is [`ManifestRule::WrongType`];
/// zero, a negative or a fractional number is `not_positive`.
fn positive(value: &Value, field: &str, not_positive: ManifestRule) -> Result<u64, ManifestError> {
    let number = value
        .as_number()
        .ok_or_else(|| ManifestError::new(ManifestRule::WrongType, field))?;
    number
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(|| ManifestError::new(not_positive, field))
}

/// A portable MCP tool suffix, namespaced by installation on discovery.
pub fn valid_tool_name(name: &str) -> bool {
    (1..=24).contains(&name.len())
        && name.as_bytes()[0].is_ascii_lowercase()
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
}

fn read_manifest(value: &Value) -> Result<Manifest, ManifestError> {
    let map = value
        .as_object()
        .ok_or_else(|| ManifestError::new(ManifestRule::Json, ""))?;
    no_unknown(map, &MANIFEST_MEMBERS, "")?;
    let name = label(required(map, "name", "name")?, "name")?;
    let version = label(required(map, "version", "version")?, "version")?;
    let image_id = string(required(map, "image_id", "image_id")?, "image_id")?
        .parse()
        .map_err(|_| ManifestError::new(ManifestRule::ImageId, "image_id"))?;
    let profile = match string(required(map, "profile", "profile")?, "profile")? {
        "job" => ManifestProfile::Job,
        "sidecar" => ManifestProfile::Sidecar,
        _ => return Err(ManifestError::new(ManifestRule::Profile, "profile")),
    };
    let containers = read_containers(required(map, "containers", "containers")?)?;
    let workspace = string(required(map, "workspace", "workspace")?, "workspace")?
        .parse()
        .map_err(|_| ManifestError::new(ManifestRule::Workspace, "workspace"))?;
    let max_body_bytes = positive(
        required(map, "max_body_bytes", "max_body_bytes")?,
        "max_body_bytes",
        ManifestRule::MaxBodyBytes,
    )?;
    let limits = match map.get("limits") {
        Some(limits) => read_limits(limits)?,
        None => ManifestLimits::default(),
    };
    let schedule = map.get("schedule").map(read_schedule).transpose()?;
    let secrets = match map.get("secrets") {
        Some(value) => read_secrets(value)?,
        None => Vec::new(),
    };
    let egress = map.get("egress").map(read_egress).transpose()?;
    if egress.as_ref().is_some_and(|egress| egress.actuates)
        && schedule.as_ref().and_then(|schedule| schedule.missed) != Some(MissedPolicy::Skip)
    {
        return Err(ManifestError::new(ManifestRule::Egress, "egress.actuates"));
    }
    let tools = match profile {
        ManifestProfile::Job if map.contains_key("tools") => {
            return Err(ManifestError::new(ManifestRule::Profile, "tools"));
        }
        ManifestProfile::Job => Vec::new(),
        ManifestProfile::Sidecar => {
            // Sidecars are continuously supervised, never calendar-triggered.
            // They keep state in granted pod containers, not a member's checkout.
            if schedule.is_some() || workspace != WorkspaceMode::None {
                return Err(ManifestError::new(
                    ManifestRule::Profile,
                    if schedule.is_some() {
                        "schedule"
                    } else {
                        "workspace"
                    },
                ));
            }
            let bad = || ManifestError::new(ManifestRule::Profile, "tools");
            let list = required(map, "tools", "tools")?
                .as_array()
                .ok_or_else(bad)?;
            if !(1..=16).contains(&list.len()) {
                return Err(bad());
            }
            let mut names = Vec::new();
            for item in list {
                let name = item.as_str().ok_or_else(bad)?;
                if !valid_tool_name(name) || names.iter().any(|old| old == name) {
                    return Err(bad());
                }
                names.push(name.to_owned());
            }
            names
        }
    };
    Ok(Manifest {
        name,
        version,
        image_id,
        profile,
        tools,
        containers,
        workspace,
        max_body_bytes,
        limits,
        schedule,
        secrets,
        egress,
    })
}

/// Reads `egress`: up to eight exact external destinations, up to eight LAN
/// destinations (at least one destination in all), whether the application
/// says it actuates, and an optional positive byte ceiling.
fn read_egress(value: &Value) -> Result<ManifestEgress, ManifestError> {
    let map = object(value, "egress")?;
    no_unknown(map, &EGRESS_MEMBERS, "egress")?;
    let external: Vec<EgressDestination> = match map.get("external") {
        None => Vec::new(),
        Some(list) => read_destinations(
            list,
            "egress.external",
            MAX_EGRESS_DESTINATIONS,
            |host, port| EgressDestination::new(host, port).map_err(egress_field),
        )?,
    };
    let lan: Vec<LanDestination> = match map.get("lan") {
        None => Vec::new(),
        Some(list) => read_destinations(list, "egress.lan", MAX_LAN_DESTINATIONS, |host, port| {
            LanDestination::new(host, port).map_err(egress_field)
        })?,
    };
    if external.is_empty() && lan.is_empty() {
        return Err(ManifestError::new(ManifestRule::Egress, "egress"));
    }
    if external
        .iter()
        .any(|outside| lan.iter().any(|inside| inside.host() == outside.host()))
    {
        return Err(ManifestError::new(ManifestRule::Egress, "egress.lan"));
    }
    let actuates = match map.get("actuates") {
        None => false,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| ManifestError::new(ManifestRule::WrongType, "egress.actuates"))?,
    };
    let max_bytes = match map.get("max_bytes") {
        None => None,
        Some(value) => Some(positive(value, "egress.max_bytes", ManifestRule::Egress)?),
    };
    Ok(ManifestEgress {
        external,
        lan,
        actuates,
        max_bytes,
    })
}

/// Which part of a destination a refusal names.
fn egress_field(err: crate::EgressDestinationError) -> &'static str {
    match err {
        crate::EgressDestinationError::Port => "port",
        _ => "host",
    }
}

/// Reads one list of destinations: an array of at most `max` objects with
/// exactly a `host` and a `port`, each made by `make`, none repeated.
fn read_destinations<T: PartialEq>(
    value: &Value,
    list_field: &str,
    max: usize,
    make: impl Fn(String, u16) -> Result<T, &'static str>,
) -> Result<Vec<T>, ManifestError> {
    let entries = value
        .as_array()
        .ok_or_else(|| ManifestError::new(ManifestRule::WrongType, list_field))?;
    if entries.is_empty() || entries.len() > max {
        return Err(ManifestError::new(ManifestRule::Egress, list_field));
    }
    let mut found: Vec<T> = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let prefix = format!("{list_field}[{index}]");
        let entry = object(entry, &prefix)?;
        no_unknown(entry, &DESTINATION_MEMBERS, &prefix)?;
        let host_field = format!("{prefix}.host");
        let host = string(required(entry, "host", &host_field)?, &host_field)?;
        let port_field = format!("{prefix}.port");
        let port = required(entry, "port", &port_field)?
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .ok_or_else(|| ManifestError::new(ManifestRule::Egress, port_field.clone()))?;
        let destination = make(host.to_owned(), port).map_err(|part| {
            let field = if part == "port" {
                port_field
            } else {
                host_field
            };
            ManifestError::new(ManifestRule::Egress, field)
        })?;
        if found.contains(&destination) {
            return Err(ManifestError::new(ManifestRule::Egress, prefix));
        }
        found.push(destination);
    }
    Ok(found)
}

/// Reads `secrets`: up to eight objects, each with a unique name.
fn read_secrets(value: &Value) -> Result<Vec<ManifestSecret>, ManifestError> {
    let entries = value
        .as_array()
        .ok_or_else(|| ManifestError::new(ManifestRule::WrongType, "secrets"))?;
    if entries.len() > MAX_MANIFEST_SECRETS {
        return Err(ManifestError::new(ManifestRule::Secrets, "secrets"));
    }
    let mut secrets: Vec<ManifestSecret> = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let prefix = format!("secrets[{index}]");
        let map = object(entry, &prefix)?;
        no_unknown(map, &SECRET_MEMBERS, &prefix)?;
        let field = format!("{prefix}.name");
        let name = string(required(map, "name", &field)?, &field)?;
        if !is_valid_secret_name(name) || secrets.iter().any(|s| s.name == name) {
            return Err(ManifestError::new(ManifestRule::Secrets, field));
        }
        let required_flag = match map.get("required") {
            None => false,
            Some(value) => value.as_bool().ok_or_else(|| {
                ManifestError::new(ManifestRule::WrongType, format!("{prefix}.required"))
            })?,
        };
        let description = match map.get("description") {
            None => None,
            Some(value) => {
                let field = format!("{prefix}.description");
                let text = string(value, &field)?;
                if text.chars().count() > MAX_SECRET_DESCRIPTION_CHARS
                    || text.chars().any(char::is_control)
                {
                    return Err(ManifestError::new(ManifestRule::Secrets, field));
                }
                Some(text.to_owned())
            }
        };
        secrets.push(ManifestSecret {
            name: name.to_owned(),
            required: required_flag,
            description,
        });
    }
    Ok(secrets)
}

/// Reads `schedule`: an object with an optional floor and an optional
/// `"missed": "skip"`.
fn read_schedule(value: &Value) -> Result<ManifestSchedule, ManifestError> {
    let map = object(value, "schedule")?;
    no_unknown(map, &SCHEDULE_MEMBERS, "schedule")?;
    let min_interval_secs = match map.get("min_interval_secs") {
        None => None,
        Some(value) => {
            let field = "schedule.min_interval_secs";
            let secs = positive(value, field, ManifestRule::ScheduleInterval)?;
            if !(MIN_CALENDAR_GAP_SECS..=MAX_MANIFEST_SCHEDULE_INTERVAL_SECS).contains(&secs) {
                return Err(ManifestError::new(ManifestRule::ScheduleInterval, field));
            }
            Some(secs)
        }
    };
    let missed = match map.get("missed") {
        None => None,
        Some(value) => match string(value, "schedule.missed")? {
            "skip" => Some(MissedPolicy::Skip),
            _ => {
                return Err(ManifestError::new(
                    ManifestRule::ScheduleMissed,
                    "schedule.missed",
                ))
            }
        },
    };
    Ok(ManifestSchedule {
        min_interval_secs,
        missed,
    })
}

fn read_containers(value: &Value) -> Result<Vec<ContainerGrant>, ManifestError> {
    let entries = value
        .as_array()
        .ok_or_else(|| ManifestError::new(ManifestRule::WrongType, "containers"))?;
    if entries.is_empty() || entries.len() > MAX_CONTAINERS {
        return Err(ManifestError::new(
            ManifestRule::ContainerCount,
            "containers",
        ));
    }
    let mut grants: Vec<ContainerGrant> = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let prefix = format!("containers[{index}]");
        let grant = read_container(entry, &prefix)?;
        if grants.iter().any(|g| g.path == grant.path) {
            return Err(ManifestError::new(
                ManifestRule::DuplicatePath,
                format!("{prefix}.path"),
            ));
        }
        grants.push(grant);
    }
    Ok(grants)
}

fn read_container(value: &Value, prefix: &str) -> Result<ContainerGrant, ManifestError> {
    let map = object(value, prefix)?;
    no_unknown(map, &CONTAINER_MEMBERS, prefix)?;
    let path_field = format!("{prefix}.path");
    let path = string(required(map, "path", &path_field)?, &path_field)?
        .parse()
        .map_err(|_| ManifestError::new(ManifestRule::Path, path_field.as_str()))?;
    let modes = read_modes(map, prefix)?;
    let operations = read_operations(map, prefix)?;
    if operations.iter().any(|op| op.needs_write()) && !modes.contains(&AclMode::Write) {
        return Err(ManifestError::new(
            ManifestRule::WriteOperationWithoutWrite,
            format!("{prefix}.operations"),
        ));
    }
    Ok(ContainerGrant {
        path,
        modes,
        operations,
    })
}

fn string_list<'v>(
    map: &'v Map<String, Value>,
    key: &str,
    field: &str,
) -> Result<Vec<&'v str>, ManifestError> {
    let list = required(map, key, field)?
        .as_array()
        .ok_or_else(|| ManifestError::new(ManifestRule::WrongType, field))?;
    list.iter().map(|item| string(item, field)).collect()
}

fn read_modes(map: &Map<String, Value>, prefix: &str) -> Result<Vec<AclMode>, ManifestError> {
    let field = format!("{prefix}.modes");
    let names = string_list(map, "modes", &field)?;
    let mut modes = Vec::with_capacity(names.len());
    for name in names {
        modes.push(match name {
            "Read" => AclMode::Read,
            "Write" => AclMode::Write,
            _ => return Err(ManifestError::new(ManifestRule::Mode, field)),
        });
    }
    if modes != [AclMode::Read] && modes != [AclMode::Read, AclMode::Write] {
        return Err(ManifestError::new(ManifestRule::ModeSet, field));
    }
    Ok(modes)
}

fn read_operations(
    map: &Map<String, Value>,
    prefix: &str,
) -> Result<Vec<PodMethod>, ManifestError> {
    let field = format!("{prefix}.operations");
    let names = string_list(map, "operations", &field)?;
    let mut operations: Vec<PodMethod> = Vec::with_capacity(names.len());
    for name in names {
        let op: PodMethod = name
            .parse()
            .map_err(|_| ManifestError::new(ManifestRule::Operation, field.as_str()))?;
        if operations.contains(&op) {
            return Err(ManifestError::new(ManifestRule::OperationSet, field));
        }
        operations.push(op);
    }
    if operations.is_empty() {
        return Err(ManifestError::new(ManifestRule::OperationSet, field));
    }
    Ok(operations)
}

fn read_limits(value: &Value) -> Result<ManifestLimits, ManifestError> {
    let map = object(value, "limits")?;
    no_unknown(map, &LIMIT_MEMBERS, "limits")?;
    let cpus = match map.get("cpus") {
        None => None,
        Some(value) => {
            let number = value
                .as_number()
                .ok_or_else(|| ManifestError::new(ManifestRule::WrongType, "limits.cpus"))?;
            let cpus = MilliCpus::from_number(number)
                .ok()
                .filter(|c| c.get() > 0)
                .ok_or_else(|| ManifestError::new(ManifestRule::LimitNotPositive, "limits.cpus"))?;
            Some(cpus)
        }
    };
    let int = |key: &str| -> Result<Option<u64>, ManifestError> {
        let field = format!("limits.{key}");
        map.get(key)
            .map(|v| positive(v, &field, ManifestRule::LimitNotPositive))
            .transpose()
    };
    Ok(ManifestLimits {
        cpus,
        memory_bytes: int("memory_bytes")?,
        pids: int("pids")?,
        tmp_bytes: int("tmp_bytes")?,
        timeout_secs: int("timeout_secs")?,
    })
}

fn effective_limits(limits: &ManifestLimits) -> JobLimits {
    let d = JobLimits::DEFAULT;
    JobLimits {
        cpus: limits.cpus.unwrap_or(d.cpus),
        memory_bytes: limits.memory_bytes.unwrap_or(d.memory_bytes),
        pids: limits.pids.unwrap_or(d.pids),
        tmp_bytes: limits.tmp_bytes.unwrap_or(d.tmp_bytes),
        timeout_secs: limits.timeout_secs.unwrap_or(d.timeout_secs),
    }
}

fn check_limits(limits: &JobLimits, ceilings: &JobCeilings) -> Result<(), ManifestError> {
    let above = |field: &str| ManifestError::new(ManifestRule::LimitAboveCeiling, field);
    if limits.cpus > ceilings.cpus {
        return Err(above("limits.cpus"));
    }
    if limits.memory_bytes > ceilings.memory_bytes {
        return Err(above("limits.memory_bytes"));
    }
    if limits.pids > ceilings.pids {
        return Err(above("limits.pids"));
    }
    if limits.tmp_bytes > ceilings.tmp_bytes {
        return Err(above("limits.tmp_bytes"));
    }
    if limits.timeout_secs > ceilings.timeout_secs {
        return Err(above("limits.timeout_secs"));
    }
    if limits.memory_bytes < MIN_MEMORY_BYTES
        || !limits.memory_bytes.is_multiple_of(MEMORY_STEP_BYTES)
    {
        return Err(ManifestError::new(
            ManifestRule::MemoryNotUsable,
            "limits.memory_bytes",
        ));
    }
    if limits.tmp_bytes >= limits.memory_bytes {
        return Err(ManifestError::new(
            ManifestRule::TmpNotBelowMemory,
            "limits.tmp_bytes",
        ));
    }
    if limits.timeout_secs < MIN_TIMEOUT_SECS {
        return Err(ManifestError::new(
            ManifestRule::TimeoutTooShort,
            "limits.timeout_secs",
        ));
    }
    Ok(())
}
