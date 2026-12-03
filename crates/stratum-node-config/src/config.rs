//! Typed accessors over a validated configuration.

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use crate::error::{ValidationError, ValidationErrorKind};
use crate::rules;
use crate::schema::schema;
use crate::value::Value;

/// An opaque reference to a secret held by a custody service.
///
/// The reference names where a secret lives; it is not the secret, and this
/// library never resolves it. `Debug` is redacted so the reference does not
/// leak into logs by accident; read it explicitly with [`SecretRef::as_str`].
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SecretRef(String);

impl SecretRef {
    /// Returns the reference text, for handing to the custody service.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretRef(<redacted>)")
    }
}

/// The effective configuration of a valid document, with one strongly typed
/// getter per schema field.
///
/// Obtained from [`ConfigDocument::config`](crate::ConfigDocument::config).
/// Every value has already passed validation, so the getters cannot fail.
///
/// # Examples
///
/// ```
/// use stratum_node_config::{schema, ConfigDocument};
///
/// let doc = ConfigDocument::parse(&schema().seed_text())?;
/// let config = doc.config();
/// assert_eq!(config.listen_address().port(), 7460);
/// assert!(config.listen_address().ip().is_loopback());
/// assert_eq!(config.canonical_origin(), None);
/// assert_eq!(config.max_body_bytes(), 262_144);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    node_name: String,
    canonical_origin: Option<String>,
    listen_address: SocketAddr,
    state_dir: PathBuf,
    backup_dir: PathBuf,
    age_recipients: Vec<String>,
    pod_admin_key_ref: Option<SecretRef>,
    federation_egress_enabled: bool,
    max_body_bytes: u32,
    max_outstanding_challenges: u32,
}

impl Config {
    /// Builds the typed view from effective values in schema order. Fails
    /// only if the values do not match the schema, which validation rules out.
    pub(crate) fn from_values(values: &[Value]) -> Result<Self, ValidationError> {
        let v = Lookup(values);
        let non_empty = |s: &str| (!s.is_empty()).then(|| s.to_owned());
        let listen = v.str("listen.address")?;
        Ok(Self {
            node_name: v.str("node.name")?.to_owned(),
            canonical_origin: non_empty(v.str("node.canonical_origin")?),
            listen_address: rules::parse_loopback(listen).map_err(|msg| {
                ValidationError::at(ValidationErrorKind::InvalidValue, "listen.address", msg)
            })?,
            state_dir: PathBuf::from(v.str("storage.state_dir")?),
            backup_dir: PathBuf::from(v.str("storage.backup_dir")?),
            age_recipients: v.list("backup.age_recipients")?.to_vec(),
            pod_admin_key_ref: non_empty(v.str("secrets.pod_admin_key_ref")?).map(SecretRef),
            federation_egress_enabled: v.bool("federation.egress_enabled")?,
            max_body_bytes: v.u32("limits.max_body_bytes")?,
            max_outstanding_challenges: v.u32("limits.max_outstanding_challenges")?,
        })
    }

    /// Returns `node.name`.
    pub fn node_name(&self) -> &str {
        &self.node_name
    }

    /// Returns `node.canonical_origin`, or `None` while it is empty.
    pub fn canonical_origin(&self) -> Option<&str> {
        self.canonical_origin.as_deref()
    }

    /// Returns `listen.address`, which is always a loopback address.
    pub fn listen_address(&self) -> SocketAddr {
        self.listen_address
    }

    /// Returns `storage.state_dir`, an absolute normalised path.
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// Returns `storage.backup_dir`, an absolute normalised path distinct from
    /// and not nested with [`Config::state_dir`].
    pub fn backup_dir(&self) -> &Path {
        &self.backup_dir
    }

    /// Returns `backup.age_recipients`; each is a structurally valid age
    /// post-quantum hybrid recipient beginning with `age1pq1`.
    pub fn age_recipients(&self) -> &[String] {
        &self.age_recipients
    }

    /// Returns `secrets.pod_admin_key_ref`, or `None` while it is empty.
    pub fn pod_admin_key_ref(&self) -> Option<&SecretRef> {
        self.pod_admin_key_ref.as_ref()
    }

    /// Returns `federation.egress_enabled`.
    pub fn federation_egress_enabled(&self) -> bool {
        self.federation_egress_enabled
    }

    /// Returns `limits.max_body_bytes`, in `1024..=1048576`.
    pub fn max_body_bytes(&self) -> u32 {
        self.max_body_bytes
    }

    /// Returns `limits.max_outstanding_challenges`, in `1..=64`.
    pub fn max_outstanding_challenges(&self) -> u32 {
        self.max_outstanding_challenges
    }
}

/// Typed lookup of effective values by schema path.
struct Lookup<'v>(&'v [Value]);

impl<'v> Lookup<'v> {
    fn get(&self, path: &'static str) -> Result<&'v Value, ValidationError> {
        schema()
            .index_of(path)
            .and_then(|i| self.0.get(i))
            .ok_or_else(|| {
                ValidationError::at(
                    ValidationErrorKind::UnknownKey,
                    path,
                    "field is not in the schema",
                )
            })
    }

    fn mismatch(path: &'static str, expected: &str) -> ValidationError {
        ValidationError::at(
            ValidationErrorKind::WrongType,
            path,
            format!("expected {expected}"),
        )
    }

    fn str(&self, path: &'static str) -> Result<&'v str, ValidationError> {
        self.get(path)?
            .as_str()
            .ok_or_else(|| Self::mismatch(path, "a string"))
    }

    fn list(&self, path: &'static str) -> Result<&'v [String], ValidationError> {
        self.get(path)?
            .as_string_list()
            .ok_or_else(|| Self::mismatch(path, "a list of strings"))
    }

    fn bool(&self, path: &'static str) -> Result<bool, ValidationError> {
        self.get(path)?
            .as_bool()
            .ok_or_else(|| Self::mismatch(path, "a boolean"))
    }

    fn u32(&self, path: &'static str) -> Result<u32, ValidationError> {
        self.get(path)?
            .as_integer()
            .and_then(|i| u32::try_from(i).ok())
            .ok_or_else(|| Self::mismatch(path, "an integer between 0 and 4294967295"))
    }
}
