//! Approved egress for jobs (Step 4f, slice 3): the destinations a manifest
//! declares, the terms a member consents to, and the wire types of the
//! approval and of the member's view.
//!
//! A job has no network. What it may reach is the **intersection** of four
//! things: the manifest's list, the administrator's approval of the class
//! for that application, the node's switch, and the set the member
//! consented to. This module defines the first (the grammar of a
//! destination and of the manifest's `egress` member) and the last (the
//! canonical text and hash of a consent), and the wire types that carry
//! them. The intersection itself is computed by the node, in one place,
//! from rows it holds; nothing here lets a request widen it.
//!
//! # The consent binds what the node enforces
//!
//! [`EgressTerms`] is the single definition of what a member agrees to. The
//! node builds it from its own rows; the client **recomputes** it from the
//! destinations it prints and sends only the hash. The node recomputes it
//! again when the consent arrives and refuses (`terms_changed`) if the two
//! differ, and the set it stores as the installation's consented
//! destinations is the one it computed, never anything the request says.
//!
//! # Examples
//!
//! ```
//! use stratum_node_core::{ApplicationId, EgressDestination, EgressTerms, InstallationId};
//!
//! let terms = EgressTerms::new(
//!     InstallationId::from_bytes([1; 16]),
//!     ApplicationId::from_bytes([2; 16]),
//!     vec![EgressDestination::new("api.example.org", 443).unwrap()],
//!     vec!["api_token".to_owned()],
//! );
//! assert!(!terms.is_empty());
//! assert_eq!(terms.sha256(), terms.clone().sha256());
//! ```

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::did::DidNostr;
use crate::id::{OperationId, Sha256Digest};
use crate::installations::{ApplicationId, InstallationId};

/// The most destinations one manifest may declare.
pub const MAX_EGRESS_DESTINATIONS: usize = 8;

/// The longest host name, in bytes.
pub const MAX_EGRESS_HOST_LEN: usize = 253;

/// The first line of the canonical text of the terms.
const TERMS_VERSION_LINE: &str = "stratum-egress-terms/v1";

/// What a member is told about approved egress, before consent, in addition
/// to the destinations and secret names themselves. The client prints it and
/// the node's terms hash covers it (as `statement:<SHA-256 of this text>`
/// in the canonical text), so a client that prints other words computes
/// another hash and the node answers `terms_changed`: the member consents to
/// the words the node holds.
///
/// It says what the list is: names, not endpoints.
///
/// # Examples
///
/// ```
/// assert!(stratum_node_core::EGRESS_STATEMENT.contains("whatever it can read"));
/// assert!(stratum_node_core::EGRESS_STATEMENT.contains("300 seconds"));
/// ```
pub const EGRESS_STATEMENT: &str = "While it runs, this application's job can send whatever it \
     can read, the secrets you set for it included, to the destinations listed here. Each is a \
     name, not a place: whoever publishes the name decides where it points, and a shared host \
     or content network may serve other content under it, so the list limits the names the job \
     can ask for and not what answers to them. The node's controller decides what the egress \
     service allows; if it stops answering, a change made to the list can take up to 300 \
     seconds to reach connections already open. The node's operator can read the traffic's \
     metadata and the job's memory, and the egress service and the host's firewall are trusted \
     to hold to the list; Stratum states this and does not prevent it. Nothing is stored on \
     this machine about it.";

/// Whether `host` is a destination name a manifest may declare: DNS labels
/// of lower-case letters, digits and hyphens (not at either end), each of
/// 1 to 63 bytes, at least two labels, at most 253 bytes in all, and a last
/// label that is not all digits (which would make it an IPv4 literal).
///
/// A wildcard, an IP literal of either family and an upper-case letter are
/// all refused, so that the comparison the service makes is exact.
///
/// # Examples
///
/// ```
/// use stratum_node_core::is_valid_egress_host;
///
/// assert!(is_valid_egress_host("api.example.org"));
/// assert!(!is_valid_egress_host("*.example.org"));
/// assert!(!is_valid_egress_host("192.0.2.1"));
/// assert!(!is_valid_egress_host("::1"));
/// assert!(!is_valid_egress_host("localhost"));
/// assert!(!is_valid_egress_host("API.example.org"));
/// assert!(!is_valid_egress_host("a..example.org"));
/// assert!(!is_valid_egress_host("-a.example.org"));
/// ```
pub fn is_valid_egress_host(host: &str) -> bool {
    if host.is_empty() || host.len() > MAX_EGRESS_HOST_LEN {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let label_ok = |label: &&str| {
        let bytes = label.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 63
            && bytes.first() != Some(&b'-')
            && bytes.last() != Some(&b'-')
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    };
    if !labels.iter().all(label_ok) {
        return false;
    }
    labels
        .last()
        .is_some_and(|last| !last.bytes().all(|b| b.is_ascii_digit()))
}

/// Why a destination was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EgressDestinationError {
    /// The host is not a name [`is_valid_egress_host`] accepts.
    #[error("the host is not an exact DNS name")]
    Host,
    /// The port is 0.
    #[error("the port is 0")]
    Port,
}

/// One destination: an exact DNS name and a TCP port.
///
/// # Examples
///
/// ```
/// use stratum_node_core::EgressDestination;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let d = EgressDestination::new("api.example.org", 443)?;
/// assert_eq!(d.to_string(), "api.example.org:443");
/// assert!(EgressDestination::new("*.example.org", 443).is_err());
/// assert!(EgressDestination::new("api.example.org", 0).is_err());
/// let back: EgressDestination = serde_json::from_str(r#"{"host":"api.example.org","port":443}"#)?;
/// assert_eq!(back, d);
/// assert!(serde_json::from_str::<EgressDestination>(r#"{"host":"*.example.org","port":443}"#).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct EgressDestination {
    host: String,
    port: u16,
}

impl EgressDestination {
    /// Makes a destination, refusing a host that is not an exact name and
    /// port 0.
    ///
    /// # Errors
    ///
    /// [`EgressDestinationError`] says which.
    pub fn new(host: impl Into<String>, port: u16) -> Result<Self, EgressDestinationError> {
        let host = host.into();
        if !is_valid_egress_host(&host) {
            return Err(EgressDestinationError::Host);
        }
        if port == 0 {
            return Err(EgressDestinationError::Port);
        }
        Ok(Self { host, port })
    }

    /// Returns the host name, lower case.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Returns the TCP port.
    pub fn port(&self) -> u16 {
        self.port
    }
}

impl fmt::Display for EgressDestination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.host, self.port)
    }
}

impl<'de> Deserialize<'de> for EgressDestination {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            host: String,
            port: u16,
        }
        let raw = Raw::deserialize(deserializer)?;
        Self::new(raw.host, raw.port).map_err(serde::de::Error::custom)
    }
}

/// The `egress` member of a manifest: the external destinations the
/// application may ask to reach, and an optional ceiling on the bytes of
/// one lease.
///
/// Declaring a destination grants nothing: the administrator approves the
/// class for the application, the node switches it on, and the member
/// consents. A manifest without `egress` serialises without the member.
///
/// # Examples
///
/// ```
/// use stratum_node_core::ManifestEgress;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let egress: ManifestEgress = serde_json::from_str(
///     r#"{"external":[{"host":"api.example.org","port":443}],"max_bytes":1048576}"#,
/// )?;
/// assert_eq!(egress.external.len(), 1);
/// assert_eq!(egress.max_bytes, Some(1_048_576));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestEgress {
    /// One to eight exact destinations, by name; no wildcard, no IP
    /// literal, no duplicate.
    pub external: Vec<EgressDestination>,
    /// The most bytes, both ways together, one lease may carry; the node's
    /// own limits apply as well, and the smaller wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
}

/// The administrator's approval of egress classes for one application.
///
/// Both default to off. Slice 3 has the external class only.
///
/// # Examples
///
/// ```
/// use stratum_node_core::EgressApproval;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// assert!(!EgressApproval::default().external);
/// let on: EgressApproval = serde_json::from_str(r#"{"external":true}"#)?;
/// assert!(on.external);
/// assert!(serde_json::from_str::<EgressApproval>(r#"{"lan":true}"#).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressApproval {
    /// Whether the manifest's `egress.external` list is approved.
    #[serde(default)]
    pub external: bool,
}

impl EgressApproval {
    /// Whether nothing is approved; used to leave the member out of a
    /// serialised view.
    pub fn is_off(&self) -> bool {
        !self.external
    }
}

/// What a member agrees to when they consent to an installation with
/// egress: which destinations the application may send data to, and which
/// secrets it may be given.
///
/// The canonical text, hashed by [`sha256`](Self::sha256), is a version
/// line, the installation, the application, the destinations sorted by host
/// then port and the secret names sorted, one per line. It is the one
/// definition the node and the client share: the node builds the terms from
/// its rows, the client rebuilds them from what it printed.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{ApplicationId, EgressDestination, EgressTerms, InstallationId};
///
/// let i = InstallationId::from_bytes([1; 16]);
/// let a = ApplicationId::from_bytes([2; 16]);
/// let d1 = EgressDestination::new("a.example.org", 443).unwrap();
/// let d2 = EgressDestination::new("b.example.org", 8443).unwrap();
/// let one = EgressTerms::new(i, a, vec![d1.clone(), d2.clone()], vec!["x".into(), "y".into()]);
/// let two = EgressTerms::new(i, a, vec![d2, d1.clone()], vec!["y".into(), "x".into()]);
/// assert_eq!(one.sha256(), two.sha256(), "the order given does not matter");
/// let other = EgressTerms::new(i, a, vec![d1], vec!["x".into(), "y".into()]);
/// assert_ne!(one.sha256(), other.sha256());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressTerms {
    installation: InstallationId,
    application: ApplicationId,
    destinations: Vec<EgressDestination>,
    secrets: Vec<String>,
}

impl EgressTerms {
    /// Builds the terms, sorting and removing repeats.
    pub fn new(
        installation: InstallationId,
        application: ApplicationId,
        mut destinations: Vec<EgressDestination>,
        mut secrets: Vec<String>,
    ) -> Self {
        destinations.sort();
        destinations.dedup();
        secrets.sort();
        secrets.dedup();
        Self {
            installation,
            application,
            destinations,
            secrets,
        }
    }

    /// Whether there are no destinations. Terms without destinations have
    /// nothing to consent to, and the node asks no hash of such a consent.
    pub fn is_empty(&self) -> bool {
        self.destinations.is_empty()
    }

    /// Returns the destinations, sorted.
    pub fn destinations(&self) -> &[EgressDestination] {
        &self.destinations
    }

    /// Returns the secret names, sorted.
    pub fn secrets(&self) -> &[String] {
        &self.secrets
    }

    /// Returns the canonical text that is hashed.
    pub fn canonical_text(&self) -> String {
        use std::fmt::Write as _;
        let mut text = String::new();
        let _ = writeln!(text, "{TERMS_VERSION_LINE}");
        let _ = writeln!(
            text,
            "statement:{}",
            Sha256Digest::of(EGRESS_STATEMENT.as_bytes())
        );
        let _ = writeln!(text, "installation:{}", self.installation);
        let _ = writeln!(text, "application:{}", self.application);
        for destination in &self.destinations {
            let _ = writeln!(text, "external:{destination}");
        }
        for secret in &self.secrets {
            let _ = writeln!(text, "secret:{secret}");
        }
        text
    }

    /// Returns the SHA-256 of [`canonical_text`](Self::canonical_text).
    pub fn sha256(&self) -> Sha256Digest {
        Sha256Digest::of(self.canonical_text().as_bytes())
    }

    /// Returns the terms as the node offers them on the wire.
    pub fn offered(&self) -> OfferedEgress {
        OfferedEgress {
            destinations: self.destinations.clone(),
            secrets: self.secrets.clone(),
            terms_sha256: self.sha256(),
        }
    }
}

/// The terms the node offers a member with the answer to creating an
/// installation whose egress is not empty: what the client prints, and the
/// hash it must recompute before it consents.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{ApplicationId, EgressDestination, EgressTerms, InstallationId};
///
/// let i = InstallationId::from_bytes([1; 16]);
/// let a = ApplicationId::from_bytes([2; 16]);
/// let terms = EgressTerms::new(i, a, vec![EgressDestination::new("a.example.org", 443).unwrap()], vec![]);
/// let offered = terms.offered();
/// // The client rebuilds the terms from what it prints and compares.
/// assert_eq!(offered.terms(i, a).sha256(), offered.terms_sha256);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OfferedEgress {
    /// The destinations, sorted.
    pub destinations: Vec<EgressDestination>,
    /// The secret names the application may be given, sorted.
    pub secrets: Vec<String>,
    /// The node's hash of the terms. A client does not send this back: it
    /// recomputes the hash from `destinations` and `secrets` and sends its
    /// own.
    pub terms_sha256: Sha256Digest,
}

impl OfferedEgress {
    /// Rebuilds the terms from what was offered, for the installation and
    /// application the client is consenting to.
    pub fn terms(&self, installation: InstallationId, application: ApplicationId) -> EgressTerms {
        EgressTerms::new(
            installation,
            application,
            self.destinations.clone(),
            self.secrets.clone(),
        )
    }
}

/// The body of `POST /api/v1/applications/{id}/egress`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::ApplicationEgressRequest;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let body: ApplicationEgressRequest = serde_json::from_str(
///     r#"{"node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","operation_id":"e-1","external":true}"#,
/// )?;
/// assert!(body.external);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplicationEgressRequest {
    /// The node the request is addressed to.
    pub node: DidNostr,
    /// The administrator's operation ID.
    pub operation_id: OperationId,
    /// Whether the manifest's external list is approved.
    pub external: bool,
}

/// The answer to `POST /api/v1/applications/{id}/egress`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ApplicationEgressResponse {
    /// The approval after the change.
    pub egress_approval: EgressApproval,
}

/// The answer to `GET /api/v1/installations/{id}/egress`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::InstallationEgressView;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let view: InstallationEgressView = serde_json::from_str(
///     r#"{"consented":[],"in_force":[],"secrets":[],"bytes_today":0,"day_limit_bytes":1073741824}"#,
/// )?;
/// assert!(view.terms_sha256.is_none());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InstallationEgressView {
    /// What the member consented to; never grows after the consent.
    pub consented: Vec<EgressDestination>,
    /// What a lease of this installation may reach now: the consented set
    /// within the manifest, the approval and the node's switch.
    pub in_force: Vec<EgressDestination>,
    /// The secret names the consent covered.
    pub secrets: Vec<String>,
    /// What the node would offer for a consent now, for an installation
    /// that is still `pending_consent` and whose egress is not empty: the
    /// way for a client to read the terms again after `terms_changed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offered: Option<OfferedEgress>,
    /// The hash of the consented terms; absent without a consent to egress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms_sha256: Option<Sha256Digest>,
    /// The bytes the member's jobs carried today (UTC), as the egress
    /// service reported them.
    pub bytes_today: u64,
    /// The node's daily limit per member, in bytes.
    pub day_limit_bytes: u64,
}

/// What an application could offer a member before anyone has consented:
/// the manifest's external list if the administrator approved the class
/// **and** the node has it switched on, otherwise nothing.
///
/// `approval` is the administrator's, per application; `node` is the
/// node's own switch, in the same shape. This is the one function that
/// applies the manifest, the approval and the switch. The consent's terms,
/// the member's view and the egress service's view all start from it.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{egress_offered, EgressApproval, EgressDestination, ManifestEgress};
///
/// let manifest = ManifestEgress {
///     external: vec![EgressDestination::new("api.example.org", 443).unwrap()],
///     max_bytes: None,
/// };
/// let on = EgressApproval { external: true };
/// let off = EgressApproval::default();
/// assert_eq!(egress_offered(Some(&manifest), on, on).len(), 1);
/// assert!(egress_offered(Some(&manifest), on, off).is_empty(), "the node's switch");
/// assert!(egress_offered(Some(&manifest), off, on).is_empty(), "the approval");
/// assert!(egress_offered(None, on, on).is_empty(), "the manifest");
/// ```
pub fn egress_offered(
    manifest: Option<&ManifestEgress>,
    approval: EgressApproval,
    node: EgressApproval,
) -> Vec<EgressDestination> {
    match manifest {
        Some(egress) if approval.external && node.external => {
            let mut offered = egress.external.clone();
            offered.sort();
            offered.dedup();
            offered
        }
        _ => Vec::new(),
    }
}

/// What a lease may reach: the destinations offered now that the member
/// also consented to. An approval that widens later adds nothing to an
/// installation consented earlier; one that narrows takes effect at once.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{egress_in_force, EgressDestination};
///
/// let a = EgressDestination::new("a.example.org", 443).unwrap();
/// let b = EgressDestination::new("b.example.org", 443).unwrap();
/// // Offered now: a and b. Consented earlier: a only.
/// assert_eq!(egress_in_force(&[a.clone(), b.clone()], &[a.clone()]), vec![a.clone()]);
/// // Narrowed since: b only is offered, a was consented.
/// assert!(egress_in_force(&[b], &[a]).is_empty());
/// ```
pub fn egress_in_force(
    offered: &[EgressDestination],
    consented: &[EgressDestination],
) -> Vec<EgressDestination> {
    let mut in_force: Vec<EgressDestination> = offered
        .iter()
        .filter(|destination| consented.contains(destination))
        .cloned()
        .collect();
    in_force.sort();
    in_force.dedup();
    in_force
}
