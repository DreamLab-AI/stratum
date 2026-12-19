//! Typed accessors over a validated configuration.

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::{ValidationError, ValidationErrorKind};
use crate::rules;
use crate::schema::schema;
use crate::value::Value;

/// Seconds in one day, for [`Config::removal_grace`].
const SECS_PER_DAY: u64 = 86_400;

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

/// The node's three egress switches, held together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EgressSwitches {
    external: bool,
    lan: bool,
    actuation: bool,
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
    browser_origins: Vec<String>,
    session_browser_origins: Vec<String>,
    listen_address: SocketAddr,
    state_dir: PathBuf,
    backup_dir: PathBuf,
    age_recipients: Vec<String>,
    pod_admin_key_ref: Option<SecretRef>,
    federation_egress_enabled: bool,
    max_tenants: u32,
    invitations_enabled: bool,
    invitation_ttl_secs: u32,
    stewards: Vec<String>,
    steward_invitation_ttl_secs: u32,
    removal_grace_days: u32,
    max_body_bytes: u32,
    max_outstanding_challenges: u32,
    max_pod_body_bytes: u32,
    admission_requests_per_minute: u32,
    min_pod_free_bytes: u64,
    pod_bytes_per_tenant: u64,
    job_max_cpus: u32,
    job_max_memory_bytes: u64,
    job_max_pids: u64,
    job_max_tmp_bytes: u64,
    job_max_timeout_secs: u64,
    max_concurrent_jobs: u32,
    workspace_bytes_per_tenant: u64,
    installations_per_tenant: u32,
    job_min_interval_secs: u64,
    max_concurrent_jobs_per_tenant: u32,
    egress_switches: EgressSwitches,
    egress_lan_cidrs: Vec<stratum_node_core::Cidr>,
    egress_bytes_per_lease: u64,
    egress_bytes_per_tenant_day: u64,
}

impl Config {
    /// Builds the typed view from effective values in schema order, one per
    /// schema field. Fails only if a value does not match its field, which
    /// validation rules out.
    ///
    /// # Panics
    ///
    /// Panics if `values` does not hold exactly one value per schema field,
    /// which is a bug in the caller.
    pub(crate) fn from_values(values: &[Value]) -> Result<Self, ValidationError> {
        let v = Lookup::new(values).expect("expected one value per schema field");
        let non_empty = |s: &str| (!s.is_empty()).then(|| s.to_owned());
        let listen = v.str("listen.address")?;
        Ok(Self {
            node_name: v.str("node.name")?.to_owned(),
            canonical_origin: non_empty(v.str("node.canonical_origin")?),
            browser_origins: v.list("node.browser_origins")?.to_vec(),
            session_browser_origins: v.list("node.session_browser_origins")?.to_vec(),
            listen_address: rules::parse_loopback(listen).map_err(|msg| {
                ValidationError::at(ValidationErrorKind::InvalidValue, "listen.address", msg)
            })?,
            state_dir: PathBuf::from(v.str("storage.state_dir")?),
            backup_dir: PathBuf::from(v.str("storage.backup_dir")?),
            age_recipients: v.list("backup.age_recipients")?.to_vec(),
            pod_admin_key_ref: non_empty(v.str("secrets.pod_admin_key_ref")?).map(SecretRef),
            federation_egress_enabled: v.bool("federation.egress_enabled")?,
            max_body_bytes: v.u32("limits.max_body_bytes")?,
            max_tenants: v.u32("membership.max_tenants")?,
            invitations_enabled: v.bool("membership.invitations_enabled")?,
            invitation_ttl_secs: v.u32("membership.invitation_ttl_secs")?,
            stewards: v.list("membership.stewards")?.to_vec(),
            steward_invitation_ttl_secs: v.u32("membership.steward_invitation_ttl_secs")?,
            removal_grace_days: v.u32("membership.removal_grace_days")?,
            max_outstanding_challenges: v.u32("limits.max_outstanding_challenges")?,
            max_pod_body_bytes: v.u32("limits.max_pod_body_bytes")?,
            admission_requests_per_minute: v.u32("limits.admission_requests_per_minute")?,
            min_pod_free_bytes: v.u64("limits.min_pod_free_bytes")?,
            pod_bytes_per_tenant: v.u64("limits.pod_bytes_per_tenant")?,
            job_max_cpus: v.u32("limits.job_max_cpus")?,
            job_max_memory_bytes: v.u64("limits.job_max_memory_bytes")?,
            job_max_pids: v.u64("limits.job_max_pids")?,
            job_max_tmp_bytes: v.u64("limits.job_max_tmp_bytes")?,
            job_max_timeout_secs: v.u64("limits.job_max_timeout_secs")?,
            max_concurrent_jobs: v.u32("runner.max_concurrent_jobs")?,
            workspace_bytes_per_tenant: v.u64("limits.workspace_bytes_per_tenant")?,
            installations_per_tenant: v.u32("limits.installations_per_tenant")?,
            job_min_interval_secs: v.u64("limits.job_min_interval_secs")?,
            max_concurrent_jobs_per_tenant: v.u32("runner.max_concurrent_jobs_per_tenant")?,
            egress_switches: EgressSwitches {
                external: v.bool("egress.external_enabled")?,
                lan: v.bool("egress.lan_enabled")?,
                actuation: v.bool("egress.actuation_enabled")?,
            },
            egress_lan_cidrs: stratum_node_core::parse_lan_cidrs(v.list("egress.lan_cidrs")?)
                .map_err(|(_, why)| {
                    ValidationError::at(
                        ValidationErrorKind::InvalidValue,
                        "egress.lan_cidrs",
                        why.to_string(),
                    )
                })?,
            egress_bytes_per_lease: v.u64("limits.egress_bytes_per_lease")?,
            egress_bytes_per_tenant_day: v.u64("limits.egress_bytes_per_tenant_day")?,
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

    /// Returns `node.browser_origins`: the browser origins, besides the
    /// canonical one, whose pages may call pod, admission and steward
    /// routes. Empty when the feature is off.
    pub fn browser_origins(&self) -> &[String] {
        &self.browser_origins
    }

    /// Returns `node.session_browser_origins`: the browser origins, besides
    /// the canonical one, whose pages may attach to interactive member
    /// workspace sessions. Empty when the feature is off.
    pub fn session_browser_origins(&self) -> &[String] {
        &self.session_browser_origins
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
    ///
    /// The field is reserved: a Stratum node generates its pod
    /// administration key itself and does not read this reference.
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

    /// Returns `membership.max_tenants`, in `1..=10000`.
    pub fn max_tenants(&self) -> u32 {
        self.max_tenants
    }

    /// Returns `membership.stewards`: x-only public keys, each 64
    /// lower-case hexadecimal digits, that may issue invitations within
    /// the free capacity. Empty when the steward route is off.
    pub fn stewards(&self) -> &[String] {
        &self.stewards
    }

    /// Whether `key`, 64 lower-case hexadecimal digits, is listed in
    /// `membership.stewards`.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_config::ConfigDocument;
    ///
    /// let key = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
    /// let doc = ConfigDocument::parse(&format!(
    ///     "schema_version = 1\n[membership]\nstewards = [\"{key}\"]\n"
    /// ))?;
    /// assert!(doc.config().is_steward(key));
    /// assert!(!doc.config().is_steward(&"ab".repeat(32)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn is_steward(&self, key: &str) -> bool {
        self.stewards.iter().any(|k| k == key)
    }

    /// Returns `membership.steward_invitation_ttl_secs`, in `60..=604800`.
    pub fn steward_invitation_ttl_secs(&self) -> u32 {
        self.steward_invitation_ttl_secs
    }

    /// Returns `membership.invitations_enabled`.
    pub fn invitations_enabled(&self) -> bool {
        self.invitations_enabled
    }

    /// Returns `membership.invitation_ttl_secs`, in `60..=2592000`.
    pub fn invitation_ttl_secs(&self) -> u32 {
        self.invitation_ttl_secs
    }

    /// Returns `limits.max_pod_body_bytes`, in `1024..=52428800`.
    pub fn max_pod_body_bytes(&self) -> u32 {
        self.max_pod_body_bytes
    }

    /// Returns `limits.admission_requests_per_minute`, in `1..=6000`.
    pub fn admission_requests_per_minute(&self) -> u32 {
        self.admission_requests_per_minute
    }

    /// Returns `limits.min_pod_free_bytes`; zero means the check is off.
    pub fn min_pod_free_bytes(&self) -> u64 {
        self.min_pod_free_bytes
    }

    /// Returns `membership.removal_grace_days`, in `0..=3650`.
    ///
    /// The node stores the earliest purge time when a member is removed or
    /// cancelled, from the value in force then, and never allows less than
    /// 120 seconds.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_config::{schema, ConfigDocument};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let doc = ConfigDocument::parse(&schema().seed_text())?;
    /// let config = doc.config();
    /// assert_eq!(config.removal_grace_days(), 30);
    /// assert_eq!(config.removal_grace().as_secs(), 30 * 86_400);
    /// # Ok(())
    /// # }
    /// ```
    pub fn removal_grace_days(&self) -> u32 {
        self.removal_grace_days
    }

    /// Returns `membership.removal_grace_days` as a duration of whole days.
    /// Zero days is a zero duration; the 120 second floor is the node's to
    /// apply.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_config::{preview, schema, Change};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let doc = preview(&schema().seed_text(), &[Change::new("membership.removal_grace_days", 0)])?
    ///     .into_document()
    ///     .ok_or("the edit is valid")?;
    /// assert!(doc.config().removal_grace().is_zero());
    /// # Ok(())
    /// # }
    /// ```
    pub fn removal_grace(&self) -> Duration {
        Duration::from_secs(u64::from(self.removal_grace_days) * SECS_PER_DAY)
    }

    /// Returns `limits.pod_bytes_per_tenant`; zero means no limit.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_config::{schema, ConfigDocument};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let doc = ConfigDocument::parse(&schema().seed_text())?;
    /// assert_eq!(doc.config().pod_bytes_per_tenant(), 10 * 1024 * 1024 * 1024);
    /// # Ok(())
    /// # }
    /// ```
    pub fn pod_bytes_per_tenant(&self) -> u64 {
        self.pod_bytes_per_tenant
    }

    /// Returns `limits.job_max_cpus`, in whole CPUs, `1..=64`. A manifest's
    /// `cpus` is held as millicpus, so the ceiling in millicpus is this
    /// times 1000.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_config::{schema, ConfigDocument};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let config = ConfigDocument::parse(&schema().seed_text())?.config().clone();
    /// assert_eq!(config.job_max_cpus(), 4);
    /// assert_eq!(config.job_max_memory_bytes(), 4 * 1024 * 1024 * 1024);
    /// assert_eq!(config.job_max_pids(), 512);
    /// assert_eq!(config.job_max_tmp_bytes(), 1024 * 1024 * 1024);
    /// assert_eq!(config.job_max_timeout_secs(), 3600);
    /// assert_eq!(config.max_concurrent_jobs(), 4);
    /// # Ok(())
    /// # }
    /// ```
    pub fn job_max_cpus(&self) -> u32 {
        self.job_max_cpus
    }

    /// Returns `limits.job_max_memory_bytes`, in bytes.
    pub fn job_max_memory_bytes(&self) -> u64 {
        self.job_max_memory_bytes
    }

    /// Returns `limits.job_max_pids`, `1..=65536`.
    pub fn job_max_pids(&self) -> u64 {
        self.job_max_pids
    }

    /// Returns `limits.job_max_tmp_bytes`, in bytes.
    pub fn job_max_tmp_bytes(&self) -> u64 {
        self.job_max_tmp_bytes
    }

    /// Returns `limits.job_max_timeout_secs`, `240..=43200`.
    pub fn job_max_timeout_secs(&self) -> u64 {
        self.job_max_timeout_secs
    }

    /// Returns `runner.max_concurrent_jobs`, `1..=256`: the most job
    /// containers the controller lets run at once, counted as current
    /// leases at claim.
    pub fn max_concurrent_jobs(&self) -> u32 {
        self.max_concurrent_jobs
    }

    /// Returns `limits.workspace_bytes_per_tenant`, in bytes,
    /// `67108864..=1099511627776`: the usable size every workspace slot
    /// must show when empty. The controller sends it to the runner as the
    /// least usable size of a reservation and offers no slot below it.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_config::{schema, ConfigDocument};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let seed = ConfigDocument::parse(&schema().seed_text())?;
    /// assert_eq!(seed.config().workspace_bytes_per_tenant(), 10 * 1024 * 1024 * 1024);
    /// let set = ConfigDocument::parse(
    ///     "schema_version = 1\n[limits]\nworkspace_bytes_per_tenant = 1073741824\n",
    /// )?;
    /// assert_eq!(set.config().workspace_bytes_per_tenant(), 1024 * 1024 * 1024);
    /// # Ok(())
    /// # }
    /// ```
    pub fn workspace_bytes_per_tenant(&self) -> u64 {
        self.workspace_bytes_per_tenant
    }

    /// Returns `limits.installations_per_tenant`, `1..=1024`: the most
    /// installations one member may hold that are `pending_consent` or
    /// `active`. Checked when an installation is created.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_config::{schema, ConfigDocument};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let seed = ConfigDocument::parse(&schema().seed_text())?;
    /// assert_eq!(seed.config().installations_per_tenant(), 16);
    /// assert_eq!(seed.config().job_min_interval_secs(), 300);
    /// assert_eq!(seed.config().max_concurrent_jobs_per_tenant(), 2);
    /// # Ok(())
    /// # }
    /// ```
    pub fn installations_per_tenant(&self) -> u32 {
        self.installations_per_tenant
    }

    /// Returns `limits.job_min_interval_secs`, `300..=31536000`: the
    /// smallest gap between two scheduled runs of one installation that
    /// the node accepts at install and at a schedule change.
    pub fn job_min_interval_secs(&self) -> u64 {
        self.job_min_interval_secs
    }

    /// Returns `runner.max_concurrent_jobs_per_tenant`, `1..=256`: the
    /// most current leases one member may hold, counted in the claim
    /// transaction beside [`max_concurrent_jobs`](Self::max_concurrent_jobs).
    pub fn max_concurrent_jobs_per_tenant(&self) -> u32 {
        self.max_concurrent_jobs_per_tenant
    }

    /// Returns `egress.external_enabled` (default `false`): whether jobs
    /// may reach external destinations at all. One of the four things that
    /// must agree before a lease may reach anything (Step 4f, slice 3).
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_config::{schema, ConfigDocument};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let seed = ConfigDocument::parse(&schema().seed_text())?;
    /// assert!(!seed.config().egress_external_enabled());
    /// assert_eq!(seed.config().egress_bytes_per_lease(), 256 * 1024 * 1024);
    /// assert_eq!(seed.config().egress_bytes_per_tenant_day(), 1024 * 1024 * 1024);
    /// # Ok(())
    /// # }
    /// ```
    pub fn egress_external_enabled(&self) -> bool {
        self.egress_switches.external
    }

    /// Returns `egress.lan_enabled` (default `false`): whether jobs may
    /// reach the LAN class at all (Step 4f, slice 4).
    pub fn egress_lan_enabled(&self) -> bool {
        self.egress_switches.lan
    }

    /// Returns `egress.lan_cidrs` (default none): the only networks the LAN
    /// class may reach. Each has passed the rules of
    /// [`Cidr::lan_refusal`](stratum_node_core::Cidr::lan_refusal).
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_config::{schema, ConfigDocument};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let seed = ConfigDocument::parse(&schema().seed_text())?;
    /// assert!(seed.config().egress_lan_cidrs().is_empty());
    /// assert!(!seed.config().egress_lan_enabled());
    /// assert!(!seed.config().egress_actuation_enabled());
    /// # Ok(())
    /// # }
    /// ```
    pub fn egress_lan_cidrs(&self) -> &[stratum_node_core::Cidr] {
        &self.egress_lan_cidrs
    }

    /// Returns `egress.actuation_enabled` (default `false`): whether an
    /// application that declares it acts on something outside the node may
    /// be given egress at all.
    pub fn egress_actuation_enabled(&self) -> bool {
        self.egress_switches.actuation
    }

    /// Returns `limits.egress_bytes_per_lease`, `1..=1 TiB`: the most bytes
    /// one lease may carry, both directions together.
    pub fn egress_bytes_per_lease(&self) -> u64 {
        self.egress_bytes_per_lease
    }

    /// Returns `limits.egress_bytes_per_tenant_day`, `1..=1 TiB`: the most
    /// bytes one member's jobs may carry in one UTC day.
    pub fn egress_bytes_per_tenant_day(&self) -> u64 {
        self.egress_bytes_per_tenant_day
    }

    /// Returns `true` when a pod of `pod_bytes` bytes is over quota: the
    /// limit is above zero and `pod_bytes` is strictly above it.
    ///
    /// This is the one definition of "over quota"; the controller decides
    /// the flag it publishes with it.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_config::{preview, schema, Change};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let limited = preview(&schema().seed_text(), &[Change::new("limits.pod_bytes_per_tenant", 100)])?
    ///     .into_document()
    ///     .ok_or("the edit is valid")?;
    /// assert!(!limited.config().is_over_quota(100));
    /// assert!(limited.config().is_over_quota(101));
    ///
    /// let unlimited = preview(&schema().seed_text(), &[Change::new("limits.pod_bytes_per_tenant", 0)])?
    ///     .into_document()
    ///     .ok_or("the edit is valid")?;
    /// assert!(!unlimited.config().is_over_quota(u64::MAX));
    /// # Ok(())
    /// # }
    /// ```
    pub fn is_over_quota(&self, pod_bytes: u64) -> bool {
        self.pod_bytes_per_tenant > 0 && pod_bytes > self.pod_bytes_per_tenant
    }
}

/// Typed lookup of effective values by schema path.
struct Lookup<'v>(&'v [Value]);

impl<'v> Lookup<'v> {
    /// Wraps `values`, or returns `None` unless it holds exactly one value
    /// per schema field.
    fn new(values: &'v [Value]) -> Option<Self> {
        (values.len() == schema().table().len()).then_some(Self(values))
    }

    /// Looks up `path`. Only an unknown path fails: [`Lookup::new`] checked
    /// that every schema field has a value.
    fn get(&self, path: &'static str) -> Result<&'v Value, ValidationError> {
        let index = schema().index_of(path).ok_or_else(|| {
            ValidationError::at(
                ValidationErrorKind::UnknownKey,
                path,
                "field is not in the schema",
            )
        })?;
        Ok(&self.0[index])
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

    /// A non-integer is [`ValidationErrorKind::WrongType`]; a negative
    /// integer is [`ValidationErrorKind::OutOfRange`].
    fn u64(&self, path: &'static str) -> Result<u64, ValidationError> {
        let i = self
            .get(path)?
            .as_integer()
            .ok_or_else(|| Self::mismatch(path, "an integer"))?;
        u64::try_from(i).map_err(|_| {
            ValidationError::at(
                ValidationErrorKind::OutOfRange,
                path,
                format!("must be between 0 and {}", i64::MAX),
            )
        })
    }

    /// A non-integer is [`ValidationErrorKind::WrongType`]; an integer
    /// outside `u32` is [`ValidationErrorKind::OutOfRange`].
    fn u32(&self, path: &'static str) -> Result<u32, ValidationError> {
        let i = self
            .get(path)?
            .as_integer()
            .ok_or_else(|| Self::mismatch(path, "an integer"))?;
        u32::try_from(i).map_err(|_| {
            ValidationError::at(
                ValidationErrorKind::OutOfRange,
                path,
                format!("must be between 0 and {}", u32::MAX),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::FieldDescriptor;

    /// The effective values of the default configuration, in schema order.
    fn defaults() -> Vec<Value> {
        schema()
            .fields()
            .map(FieldDescriptor::default_value)
            .collect()
    }

    fn with(path: &str, value: Value) -> Vec<Value> {
        let mut values = defaults();
        let i = schema().index_of(path).expect("path in schema");
        values[i] = value;
        values
    }

    #[test]
    fn integer_outside_u32_is_out_of_range() {
        for n in [-1, i64::from(u32::MAX) + 1] {
            let values = with("limits.max_body_bytes", Value::Integer(n));
            let e = Lookup::new(&values)
                .expect("full value list")
                .u32("limits.max_body_bytes")
                .expect_err("out of range");
            assert_eq!(e.kind(), ValidationErrorKind::OutOfRange, "{n}");
            assert_eq!(e.message(), "must be between 0 and 4294967295", "{n}");
        }
        let values = with("limits.max_body_bytes", Value::Integer(4_294_967_295));
        assert_eq!(
            Lookup::new(&values)
                .expect("full value list")
                .u32("limits.max_body_bytes"),
            Ok(u32::MAX),
            "upper bound"
        );
    }

    #[test]
    fn non_integer_is_wrong_type() {
        let values = with("limits.max_body_bytes", Value::from("many"));
        let e = Lookup::new(&values)
            .expect("full value list")
            .u32("limits.max_body_bytes")
            .expect_err("wrong type");
        assert_eq!(e.kind(), ValidationErrorKind::WrongType, "kind");
        assert_eq!(e.message(), "expected an integer", "message");
    }

    #[test]
    fn unknown_path_is_unknown_key() {
        let values = defaults();
        let e = Lookup::new(&values)
            .expect("full value list")
            .get("limits.nope")
            .expect_err("unknown");
        assert_eq!(e.kind(), ValidationErrorKind::UnknownKey, "kind");
    }

    #[test]
    #[should_panic(expected = "expected one value per schema field")]
    fn short_value_list_is_a_bug_not_an_unknown_key() {
        let mut values = defaults();
        values.pop();
        let _ = Config::from_values(&values);
    }

    #[test]
    fn defaults_build_a_config() {
        let config = Config::from_values(&defaults()).expect("defaults are valid");
        assert_eq!(config.max_body_bytes(), 262_144, "default");
    }
}
