//! Approved egress for jobs (Step 4f, slices 3 and 4): the destinations a
//! manifest declares, the terms a member consents to, and the wire types of
//! the approval and of the member's view.
//!
//! A job has no network. What it may reach is the **intersection** of four
//! things: the manifest's list, the administrator's approval of the class
//! for that application, the node's switch, and the set the member
//! consented to. There are two classes of destination, **external** (a DNS
//! name that must resolve to public addresses) and **LAN** (a DNS name or an
//! IP literal that must lie inside the ranges the node's operator wrote down;
//! see [`lan`](crate::Cidr)), and a separate declaration that the job
//! **actuates** something outside the node, which has its own approval, its
//! own node switch and its own line in the consent. This module defines the
//! first (the grammar of a destination and of the manifest's `egress`
//! member) and the last (the canonical text and hash of a consent), and the
//! wire types that carry them. The intersection itself is computed by the
//! node, in one place, from rows it holds; nothing here lets a request
//! widen it. An approval that widens **after** a consent adds nothing to
//! that installation until the member consents again.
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
use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use crate::did::DidNostr;
use crate::id::{OperationId, Sha256Digest};
use crate::installations::{ApplicationId, InstallationId};
use crate::lan::{lan_address_allowed, lan_literal_allowed, Cidr};

/// The most destinations one manifest may declare.
pub const MAX_EGRESS_DESTINATIONS: usize = 8;

/// The longest host name, in bytes.
pub const MAX_EGRESS_HOST_LEN: usize = 253;

/// The first line of the canonical text of the terms.
const TERMS_VERSION_LINE: &str = "stratum-egress-terms/v2";

/// The most LAN destinations one manifest may declare.
pub const MAX_LAN_DESTINATIONS: usize = 8;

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
/// assert!(stratum_node_core::EGRESS_STATEMENT.contains("consent again"));
/// ```
pub const EGRESS_STATEMENT: &str = "While it runs, this application's job can send whatever it \
     can read, the secrets you set for it included, to the destinations listed here. An \
     external destination is a name, not a place: whoever publishes the name decides which \
     public address it points to, and a shared host or content network may serve other content \
     under it, so the list limits the names the job can ask for and not what answers to them. \
     The node checks that the first message of an external connection names the same server \
     as the destination; that stops a job asking for one name and being served another by \
     name alone, but it cannot see inside the encrypted connection, so a request addressed to \
     a different site on a shared front end is not caught; only the first message is \
     checked, and what follows it is not inspected. A LAN destination is an address \
     inside the ranges the node's operator wrote down; given as a name, it can be pointed \
     by whoever publishes the name at any device inside those ranges on the listed port. \
     The egress service never connects to loopback, to any link-local address, to the \
     cloud metadata addresses on its list (169.254.169.254, fd00:ec2::254, 100.100.100.200 \
     and fd20:ce::254), or to a network it is itself attached to, whatever those ranges \
     say. It does not exclude the node's own addresses on the local network or on its \
     other networks, and a device on the LAN receives whatever the job sends it. A job \
     that says it \
     acts on something outside the node (switches a device, sends a message) is shown to you \
     as such and you consent to that too; Stratum cannot tell whether an application that \
     does not say so acts. If the administrator later lets this application reach more, this \
     installation does not gain it until you consent again. The node's controller decides \
     what the egress service allows; if it stops answering, a change made to the list can take \
     up to 300 seconds to reach connections already open. The node's operator can read the \
     traffic's metadata and the job's memory, and the egress service and the host's firewall \
     are trusted to hold to the list; Stratum states this and does not prevent it. Nothing is \
     stored on this machine about it.";

/// Whether `host` is a destination name a manifest may declare: DNS labels
/// of lower-case letters, digits and hyphens (not at either end), each of
/// 1 to 63 bytes, at least two labels, at most 253 bytes in all, and a last
/// label that starts with a letter. A name whose last label starts with a
/// digit is refused because some resolvers read it as an IPv4 address in an
/// old notation (`1.0x2`, `0xc0.0xa8.0xa.0x7`, `10.1`); no top-level domain
/// starts with a digit.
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
/// assert!(!is_valid_egress_host("0xc0.0xa8.0xa.0x7"));
/// assert!(!is_valid_egress_host("1.0x2"));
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
        .and_then(|last| last.bytes().next())
        .is_some_and(|first| first.is_ascii_lowercase())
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

/// Whether `host` is a LAN destination a manifest may declare: an exact DNS
/// name ([`is_valid_egress_host`]), or an IP literal in the **canonical text**
/// of its family (no leading zeros, no zone, no brackets, lower-case
/// compressed IPv6) that lies in private space and is never in the table of
/// addresses no class may reach ([`lan_literal_allowed`](crate::lan_literal_allowed)).
/// IPv4-mapped, NAT64, 6to4 and the other forms that carry another address
/// are refused as literals, not unwrapped.
///
/// # Examples
///
/// ```
/// use stratum_node_core::is_valid_lan_host;
///
/// assert!(is_valid_lan_host("printer.home.example"));
/// assert!(is_valid_lan_host("192.168.10.7"));
/// assert!(is_valid_lan_host("fd12:3456::7"));
/// for refused in ["127.0.0.1", "169.254.169.254", "8.8.8.8", "192.168.010.7", "::ffff:192.168.10.7",
///                 "[fd12:3456::7]", "fd12:3456::7%eth0", "FD12:3456::7", "224.0.0.1", "*.example.org"] {
///     assert!(!is_valid_lan_host(refused), "{refused}");
/// }
/// ```
pub fn is_valid_lan_host(host: &str) -> bool {
    match host.parse::<IpAddr>() {
        Ok(ip) => ip.to_string() == host && lan_literal_allowed(ip),
        Err(_) => is_valid_egress_host(host),
    }
}

/// One LAN destination: an exact DNS name or an IP literal, and a TCP port.
///
/// # Examples
///
/// ```
/// use stratum_node_core::LanDestination;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let device = LanDestination::new("192.168.10.7", 8080)?;
/// assert_eq!(device.to_string(), "192.168.10.7:8080");
/// assert!(device.ip().is_some());
/// let named = LanDestination::new("nas.home.example", 443)?;
/// assert!(named.ip().is_none());
/// assert!(LanDestination::new("127.0.0.1", 80).is_err());
/// let back: LanDestination = serde_json::from_str(r#"{"host":"192.168.10.7","port":8080}"#)?;
/// assert_eq!(back, device);
/// assert!(serde_json::from_str::<LanDestination>(r#"{"host":"169.254.169.254","port":80}"#).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct LanDestination {
    host: String,
    port: u16,
}

impl LanDestination {
    /// Makes a destination, refusing a host that is not
    /// [`is_valid_lan_host`] and port 0.
    ///
    /// # Errors
    ///
    /// [`EgressDestinationError`] says which.
    pub fn new(host: impl Into<String>, port: u16) -> Result<Self, EgressDestinationError> {
        let host = host.into();
        if !is_valid_lan_host(&host) {
            return Err(EgressDestinationError::Host);
        }
        if port == 0 {
            return Err(EgressDestinationError::Port);
        }
        Ok(Self { host, port })
    }

    /// Returns the host: a lower-case DNS name or a canonical IP literal.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Returns the TCP port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Returns the address when the host is an IP literal.
    pub fn ip(&self) -> Option<IpAddr> {
        self.host.parse().ok()
    }
}

impl fmt::Display for LanDestination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.host, self.port)
    }
}

impl<'de> Deserialize<'de> for LanDestination {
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
/// application may ask to reach, the LAN destinations it may ask to reach,
/// whether it says it acts on something outside the node, and an optional
/// ceiling on the bytes of one lease.
///
/// Declaring a destination grants nothing: the administrator approves the
/// class for the application, the node switches it on, and the member
/// consents. A manifest without `egress` serialises without the member.
/// `actuates` is the **author's own declaration**: the node cannot tell
/// whether an application that does not make it acts on anything.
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
/// assert!(!egress.actuates);
/// let heating: ManifestEgress = serde_json::from_str(
///     r#"{"lan":[{"host":"192.168.10.7","port":8080}],"actuates":true}"#,
/// )?;
/// assert!(heating.actuates && heating.external.is_empty());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ManifestEgress {
    /// Up to eight exact destinations, by name; no wildcard, no IP
    /// literal, no duplicate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external: Vec<EgressDestination>,
    /// Up to eight destinations on the LAN, by name or IP literal; no
    /// wildcard, no duplicate, none also in `external`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lan: Vec<LanDestination>,
    /// Whether the application says its job acts on something outside the
    /// node. It needs the administrator's separate approval of actuation
    /// and the member's consent to it; without them the application is
    /// offered no egress at all. The manifest must also say
    /// `schedule.missed: "skip"`, so that a late run never acts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub actuates: bool,
    /// The most bytes, both ways together, one lease may carry; the node's
    /// own limits apply as well, and the smaller wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
}

/// The administrator's approval of egress for one application, and the
/// node's own switches in the same shape.
///
/// All default to off. `external` approves the manifest's external list,
/// `lan` its LAN list, and `actuation` the application's declaration that it
/// acts on something outside the node; the last is a separate approval, not
/// implied by the first two.
///
/// # Examples
///
/// ```
/// use stratum_node_core::EgressApproval;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// assert!(EgressApproval::default().is_off());
/// let on: EgressApproval = serde_json::from_str(r#"{"external":true,"lan":true}"#)?;
/// assert!(on.external && on.lan && !on.actuation);
/// assert!(serde_json::from_str::<EgressApproval>(r#"{"wan":true}"#).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressApproval {
    /// Whether the manifest's `egress.external` list is approved.
    #[serde(default)]
    pub external: bool,
    /// Whether the manifest's `egress.lan` list is approved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lan: bool,
    /// Whether the application's declaration that it acts on something
    /// outside the node is approved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub actuation: bool,
}

impl EgressApproval {
    /// Whether nothing is approved; used to leave the member out of a
    /// serialised view.
    pub fn is_off(&self) -> bool {
        !self.external && !self.lan && !self.actuation
    }
}

/// What a member agrees to when they consent to an installation with
/// egress: which destinations the application may send data to (external and
/// LAN), whether it acts on something outside the node, and which secrets it
/// may be given.
///
/// The canonical text, hashed by [`sha256`](Self::sha256), is a version
/// line, a hash of the statement the member is shown, the installation, the
/// application, the external destinations sorted by host then port, the LAN
/// destinations the same way, a line `actuates:true` when the application
/// acts on something outside the node, and the secret names sorted, one per
/// line. It is the one definition the node and the client share: the node
/// builds the terms from its rows, the client rebuilds them from what it
/// printed.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{ApplicationId, EgressDestination, EgressTerms, InstallationId, LanDestination};
///
/// let i = InstallationId::from_bytes([1; 16]);
/// let a = ApplicationId::from_bytes([2; 16]);
/// let d1 = EgressDestination::new("a.example.org", 443).unwrap();
/// let d2 = EgressDestination::new("b.example.org", 8443).unwrap();
/// let one = EgressTerms::new(i, a, vec![d1.clone(), d2.clone()], vec!["x".into(), "y".into()]);
/// let two = EgressTerms::new(i, a, vec![d2, d1.clone()], vec!["y".into(), "x".into()]);
/// assert_eq!(one.sha256(), two.sha256(), "the order given does not matter");
/// let other = EgressTerms::new(i, a, vec![d1.clone()], vec!["x".into(), "y".into()]);
/// assert_ne!(one.sha256(), other.sha256());
/// // A LAN destination, or the declaration that the job acts, changes the hash.
/// let lan = LanDestination::new("192.168.10.7", 8080).unwrap();
/// let with_lan = other.clone().with_lan(vec![lan]);
/// assert_ne!(with_lan.sha256(), other.sha256());
/// assert_ne!(with_lan.clone().with_actuation().sha256(), with_lan.sha256());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressTerms {
    installation: InstallationId,
    application: ApplicationId,
    destinations: Vec<EgressDestination>,
    lan: Vec<LanDestination>,
    actuates: bool,
    secrets: Vec<String>,
}

impl EgressTerms {
    /// Builds the terms of external destinations and secrets, sorting and
    /// removing repeats; add the LAN class and the actuation declaration
    /// with [`with_lan`](Self::with_lan) and
    /// [`with_actuation`](Self::with_actuation).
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
            lan: Vec::new(),
            actuates: false,
            secrets,
        }
    }

    /// Sets the LAN destinations, sorting and removing repeats.
    #[must_use]
    pub fn with_lan(mut self, mut lan: Vec<LanDestination>) -> Self {
        lan.sort();
        lan.dedup();
        self.lan = lan;
        self
    }

    /// Says that the application acts on something outside the node.
    #[must_use]
    pub fn with_actuation(mut self) -> Self {
        self.actuates = true;
        self
    }

    /// Whether there are no destinations of either class. Terms without
    /// destinations have nothing to consent to, and the node asks no hash
    /// of such a consent.
    pub fn is_empty(&self) -> bool {
        self.destinations.is_empty() && self.lan.is_empty()
    }

    /// Returns the external destinations, sorted.
    pub fn destinations(&self) -> &[EgressDestination] {
        &self.destinations
    }

    /// Returns the LAN destinations, sorted.
    pub fn lan(&self) -> &[LanDestination] {
        &self.lan
    }

    /// Whether the application acts on something outside the node.
    pub fn actuates(&self) -> bool {
        self.actuates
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
        for destination in &self.lan {
            let _ = writeln!(text, "lan:{destination}");
        }
        if self.actuates {
            let _ = writeln!(text, "actuates:true");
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
            lan: self.lan.clone(),
            actuates: self.actuates,
            secrets: self.secrets.clone(),
            terms_sha256: self.sha256(),
        }
    }
}

/// The terms the node offers a member with the answer to creating an
/// installation whose egress is not empty, or when it offers more than the
/// member consented to: what the client prints, and the hash it must
/// recompute before it consents.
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
    /// The external destinations, sorted.
    pub destinations: Vec<EgressDestination>,
    /// The LAN destinations, sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lan: Vec<LanDestination>,
    /// Whether the application says its job acts on something outside the
    /// node.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub actuates: bool,
    /// The secret names the application may be given, sorted.
    pub secrets: Vec<String>,
    /// The node's hash of the terms. A client does not send this back: it
    /// recomputes the hash from the rest and sends its own.
    pub terms_sha256: Sha256Digest,
}

impl OfferedEgress {
    /// Rebuilds the terms from what was offered, for the installation and
    /// application the client is consenting to.
    pub fn terms(&self, installation: InstallationId, application: ApplicationId) -> EgressTerms {
        let terms = EgressTerms::new(
            installation,
            application,
            self.destinations.clone(),
            self.secrets.clone(),
        )
        .with_lan(self.lan.clone());
        if self.actuates {
            terms.with_actuation()
        } else {
            terms
        }
    }
}

/// The body of `POST /api/v1/applications/{id}/egress`.
///
/// `lan` and `actuation` default to `false`, so a client that knows only
/// the external class and sends `{"external":true}` leaves the others off.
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
/// assert!(body.external && !body.lan && !body.actuation);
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
    /// Whether the manifest's LAN list is approved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lan: bool,
    /// Whether the application's declaration that it acts on something
    /// outside the node is approved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub actuation: bool,
}

/// The answer to `POST /api/v1/applications/{id}/egress`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ApplicationEgressResponse {
    /// The approval after the change.
    pub egress_approval: EgressApproval,
}

/// The body of `POST /api/v1/installations/{id}/egress-consent`: the member
/// consents again, to the terms the node offers now, of an installation
/// that is already active. Only a hash travels, as at the first consent.
///
/// # Examples
///
/// ```
/// use stratum_node_core::ReconsentRequest;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let hash = "ab".repeat(32);
/// let body: ReconsentRequest = serde_json::from_str(&format!(
///     r#"{{"operation_id":"r-1","egress_terms_sha256":"{hash}"}}"#
/// ))?;
/// assert_eq!(body.operation_id.as_str(), "r-1");
/// assert!(serde_json::from_str::<ReconsentRequest>(r#"{"operation_id":"r-1"}"#).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReconsentRequest {
    /// The member's operation ID.
    pub operation_id: OperationId,
    /// The hash of the egress terms the client computed from what it
    /// showed the member; refused with 409 `terms_changed` when it differs
    /// from the node's own computation at that moment.
    pub egress_terms_sha256: Sha256Digest,
}

/// The answer to `POST /api/v1/installations/{id}/egress-consent`: the hash
/// of the terms the node now holds as the member's consent (the node's own
/// computation, equal to the hash the member sent).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReconsentResponse {
    /// The hash of the consent now stored.
    pub terms_sha256: Sha256Digest,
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
/// assert!(!view.reconsent);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InstallationEgressView {
    /// The external destinations the member consented to; never grows
    /// except by the member's own consent.
    pub consented: Vec<EgressDestination>,
    /// What a lease of this installation may reach now: the consented set
    /// within the manifest, the approval and the node's switch.
    pub in_force: Vec<EgressDestination>,
    /// The LAN destinations the member consented to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consented_lan: Vec<LanDestination>,
    /// The LAN destinations a lease of this installation may reach now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub in_force_lan: Vec<LanDestination>,
    /// Whether the member consented to the application acting on something
    /// outside the node.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub actuates_consented: bool,
    /// Whether that is in force now (consented, approved and switched on).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub actuates_in_force: bool,
    /// The secret names the consent covered.
    pub secrets: Vec<String>,
    /// What the node would offer for a consent now: for an installation
    /// that is still `pending_consent` and whose egress is not empty (the
    /// way for a client to read the terms again after `terms_changed`), and
    /// for an `active` one whose consent no longer covers what is offered
    /// (see [`reconsent`](Self::reconsent)).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offered: Option<OfferedEgress>,
    /// Whether the node now offers more than the member consented to (a
    /// destination or an actuation declaration the consent does not cover),
    /// so that `stratum app egress-consent` would change what is in force.
    /// Nothing is widened until the member does it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reconsent: bool,
    /// The hash of the consented terms; absent without a consent to egress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms_sha256: Option<Sha256Digest>,
    /// The bytes the member's jobs carried today (UTC), as the egress
    /// service reported them.
    pub bytes_today: u64,
    /// The node's daily limit per member, in bytes.
    pub day_limit_bytes: u64,
}

/// What an application could offer a member before anyone has consented, by
/// class.
///
/// # Examples
///
/// ```
/// use stratum_node_core::EgressOffered;
///
/// assert!(EgressOffered::default().is_empty());
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EgressOffered {
    /// The external destinations.
    pub external: Vec<EgressDestination>,
    /// The LAN destinations.
    pub lan: Vec<LanDestination>,
    /// Whether the application's declaration that it acts on something
    /// outside the node is offered (declared, approved and switched on, and
    /// with a destination to act on).
    pub actuates: bool,
}

impl EgressOffered {
    /// Whether nothing is offered.
    pub fn is_empty(&self) -> bool {
        self.external.is_empty() && self.lan.is_empty()
    }
}

/// What an application could offer a member before anyone has consented:
/// the manifest's lists if the administrator approved the class **and** the
/// node has it switched on, otherwise nothing.
///
/// `approval` is the administrator's, per application; `node` is the node's
/// own switches, in the same shape; `lan_ranges` are the node's
/// `egress.lan_cidrs`. This is the one function that applies the manifest,
/// the approval and the switch. The consent's terms, the member's view and
/// the egress service's view all start from it. Three rules shape it:
///
/// * a LAN destination that is an IP literal is offered only if it lies in
///   one of `lan_ranges` (and is never in the table of addresses no class may
///   reach), so a member is never asked to consent to a destination the
///   service would refuse;
/// * a manifest that says it **actuates** is offered no destination at all
///   unless the administrator approved actuation **and** the node has it
///   switched on (it is a separate gate, not implied by the classes);
/// * `actuates` is offered only with a destination to act on.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{egress_offer, Cidr, EgressApproval, EgressDestination, LanDestination, ManifestEgress};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let manifest = ManifestEgress {
///     external: vec![EgressDestination::new("api.example.org", 443)?],
///     lan: vec![
///         LanDestination::new("192.168.10.7", 8080)?,
///         LanDestination::new("192.168.99.7", 8080)?,
///         LanDestination::new("nas.home.example", 443)?,
///     ],
///     ..ManifestEgress::default()
/// };
/// let ranges = [Cidr::parse("192.168.10.0/24")?];
/// let on = EgressApproval { external: true, lan: true, actuation: false };
/// let offer = egress_offer(Some(&manifest), on, on, &ranges);
/// assert_eq!(offer.external.len(), 1);
/// // The literal outside the ranges is not offered; the name is.
/// assert_eq!(offer.lan.iter().map(ToString::to_string).collect::<Vec<_>>(),
///            ["192.168.10.7:8080", "nas.home.example:443"]);
/// // No LAN switch on the node: no LAN destination.
/// let node = EgressApproval { lan: false, ..on };
/// assert!(egress_offer(Some(&manifest), on, node, &ranges).lan.is_empty());
/// // An application that actuates is offered nothing without that approval.
/// let acts = ManifestEgress { actuates: true, ..manifest };
/// assert!(egress_offer(Some(&acts), on, on, &ranges).is_empty());
/// let approved = EgressApproval { actuation: true, ..on };
/// assert!(egress_offer(Some(&acts), approved, approved, &ranges).actuates);
/// # Ok(())
/// # }
/// ```
pub fn egress_offer(
    manifest: Option<&ManifestEgress>,
    approval: EgressApproval,
    node: EgressApproval,
    lan_ranges: &[Cidr],
) -> EgressOffered {
    let Some(egress) = manifest else {
        return EgressOffered::default();
    };
    if egress.actuates && !(approval.actuation && node.actuation) {
        return EgressOffered::default();
    }
    let mut external = if approval.external && node.external {
        egress.external.clone()
    } else {
        Vec::new()
    };
    external.sort();
    external.dedup();
    // The ranges come from the node's configuration, which refuses a bad
    // one; a range that is not acceptable is dropped here as well.
    let lan_ranges: Vec<Cidr> = lan_ranges
        .iter()
        .copied()
        .filter(|range| range.lan_refusal().is_none())
        .collect();
    let mut lan: Vec<LanDestination> = if approval.lan && node.lan {
        egress
            .lan
            .iter()
            .filter(|destination| match destination.ip() {
                Some(ip) => lan_address_allowed(ip, &lan_ranges, &[]),
                None => !lan_ranges.is_empty(),
            })
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    lan.sort();
    lan.dedup();
    let actuates = egress.actuates && !(external.is_empty() && lan.is_empty());
    EgressOffered {
        external,
        lan,
        actuates,
    }
}

/// What a lease may reach in the external class: the destinations offered
/// now that the member also consented to. An approval that widens later adds
/// nothing to an installation consented earlier; one that narrows takes
/// effect at once.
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
    intersect(offered, consented)
}

/// [`egress_in_force`] for the LAN class.
pub fn lan_in_force(
    offered: &[LanDestination],
    consented: &[LanDestination],
) -> Vec<LanDestination> {
    intersect(offered, consented)
}

fn intersect<T: Clone + Ord>(offered: &[T], consented: &[T]) -> Vec<T> {
    let mut in_force: Vec<T> = offered
        .iter()
        .filter(|destination| consented.contains(destination))
        .cloned()
        .collect();
    in_force.sort();
    in_force.dedup();
    in_force
}

/// What a member consented to, by class, as [`egress_widens`] compares it
/// with an offer.
///
/// # Examples
///
/// ```
/// use stratum_node_core::EgressConsented;
///
/// assert!(!EgressConsented::default().actuates);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EgressConsented<'a> {
    /// The external destinations consented to.
    pub external: &'a [EgressDestination],
    /// The LAN destinations consented to.
    pub lan: &'a [LanDestination],
    /// Whether the consent covered the application acting on something
    /// outside the node.
    pub actuates: bool,
}

/// Whether the node offers more than a consent covers: a destination of
/// either class, or the actuation declaration, that the consent does not
/// hold. Only the member can close the difference, by consenting again.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{egress_widens, EgressConsented, EgressDestination, EgressOffered};
///
/// let a = EgressDestination::new("a.example.org", 443).unwrap();
/// let b = EgressDestination::new("b.example.org", 443).unwrap();
/// let offered = EgressOffered { external: vec![a.clone(), b], ..EgressOffered::default() };
/// let held = EgressConsented { external: std::slice::from_ref(&a), ..EgressConsented::default() };
/// assert!(egress_widens(&offered, &held));
/// let narrower = EgressOffered { external: vec![a.clone()], ..EgressOffered::default() };
/// assert!(!egress_widens(&narrower, &held));
/// ```
pub fn egress_widens(offered: &EgressOffered, consented: &EgressConsented<'_>) -> bool {
    offered
        .external
        .iter()
        .any(|destination| !consented.external.contains(destination))
        || offered
            .lan
            .iter()
            .any(|destination| !consented.lan.contains(destination))
        || (offered.actuates && !consented.actuates)
}
