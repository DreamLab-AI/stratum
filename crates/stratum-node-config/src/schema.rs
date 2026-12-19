//! The schema table: the single source of every field's type, default,
//! description and apply class.

use std::fmt;
use std::iter::FusedIterator;

use serde::ser::{Serialize, SerializeStruct, Serializer};

use crate::error::{ValidationError, ValidationErrorKind};
use crate::rules;
use crate::value::Value;

/// The version of the `stratum.toml` schema this library implements.
///
/// A document must carry `schema_version = 1`; any other value is rejected.
pub const SCHEMA_VERSION: u32 = 1;

/// The largest number of entries `backup.age_recipients` may hold.
///
/// A Stratum node encrypts its keystore to every listed recipient in each
/// backup and refuses to write a backup to more than 32 of them, so a longer
/// list is rejected here, when the configuration is validated, rather than
/// at backup time. The field's [`FieldDescriptor::description`] states the
/// same limit.
///
/// # Examples
///
/// ```
/// use stratum_node_config::{schema, Value, MAX_BACKUP_RECIPIENTS};
///
/// let field = schema().field("backup.age_recipients").expect("field exists");
/// let too_many = vec!["age1pq1…".to_owned(); MAX_BACKUP_RECIPIENTS + 1];
/// let err = field.validate(&Value::from(too_many)).unwrap_err();
/// assert_eq!(err.message(), "must hold at most 32 recipients, found 33");
/// ```
pub const MAX_BACKUP_RECIPIENTS: usize = 32;

/// The largest number of entries `node.browser_origins` may hold: 8.
///
/// Each entry is a browser origin whose pages may call the node's pod,
/// admission and steward routes. The list is short on purpose: every entry
/// is a site trusted to run script with a member's key in the page.
///
/// # Examples
///
/// ```
/// use stratum_node_config::{schema, Value, MAX_BROWSER_ORIGINS};
///
/// let field = schema().field("node.browser_origins").expect("field exists");
/// let many: Vec<String> = (0..=MAX_BROWSER_ORIGINS)
///     .map(|i| format!("https://forum{i}.example"))
///     .collect();
/// let err = field.validate(&Value::from(many)).unwrap_err();
/// assert_eq!(err.message(), "must hold at most 8 origins, found 9");
/// ```
pub const MAX_BROWSER_ORIGINS: usize = stratum_node_core::MAX_BROWSER_ORIGINS;

/// The largest number of entries `membership.stewards` may hold: 4.
///
/// A steward may issue invitations within the node's free capacity, so
/// every entry is a key that can fill the node's free slots.
pub const MAX_STEWARDS: usize = 4;

/// When a changed field takes effect.
///
/// The variants are ordered from least to most disruptive, so the strictest
/// class of a set of changes is their maximum.
///
/// # Examples
///
/// ```
/// use stratum_node_config::ApplyClass;
///
/// let classes = [ApplyClass::Live, ApplyClass::Redeploy, ApplyClass::Restart];
/// assert_eq!(classes.into_iter().max(), Some(ApplyClass::Redeploy));
/// assert_eq!(ApplyClass::Restart.to_string(), "restart");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum ApplyClass {
    /// Takes effect in the running node without a restart.
    Live,
    /// Takes effect when the controller process restarts.
    Restart,
    /// Takes effect only after the deployment around the node is rebuilt,
    /// for example the tunnel or the public origin.
    Redeploy,
}

impl ApplyClass {
    /// Returns the lowercase name: `live`, `restart` or `redeploy`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Restart => "restart",
            Self::Redeploy => "redeploy",
        }
    }
}

impl fmt::Display for ApplyClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The type of a schema field, including any range or variant set.
///
/// Serialises with a `kind` tag, for example
/// `{"kind": "integer", "min": 1, "max": 64}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ValueType {
    /// A UTF-8 string.
    String,
    /// An integer in `min..=max`.
    Integer {
        /// The smallest accepted value.
        min: i64,
        /// The largest accepted value.
        max: i64,
    },
    /// A boolean.
    Boolean,
    /// A string that must be one of a fixed set.
    Enum {
        /// The accepted strings.
        variants: &'static [&'static str],
    },
    /// A list of strings.
    StringList,
    /// An opaque reference to a secret held by a custody service.
    ///
    /// This library never resolves it. Secret-reference fields are excluded
    /// from the [`PublicConfig`](crate::PublicConfig) and its hash, and their
    /// values are redacted in change lists.
    SecretRef,
}

impl ValueType {
    fn name(self) -> &'static str {
        match self {
            Self::String | Self::Enum { .. } | Self::SecretRef => "a string",
            Self::Integer { .. } => "an integer",
            Self::Boolean => "a boolean",
            Self::StringList => "a list of strings",
        }
    }

    /// Checks that `value` has this type and lies within its range or set.
    fn check(self, value: &Value) -> Result<(), (ValidationErrorKind, String)> {
        let found = value.kind_name();
        let wrong = || {
            (
                ValidationErrorKind::WrongType,
                format!("expected {}, found {found}", self.name()),
            )
        };
        match (self, value) {
            (Self::String | Self::SecretRef, Value::String(_))
            | (Self::Boolean, Value::Boolean(_))
            | (Self::StringList, Value::StringList(_)) => Ok(()),
            (Self::Integer { min, max }, Value::Integer(i)) => {
                if (min..=max).contains(i) {
                    Ok(())
                } else {
                    Err((
                        ValidationErrorKind::OutOfRange,
                        format!("must be between {min} and {max}"),
                    ))
                }
            }
            (Self::Enum { variants }, Value::String(s)) => {
                if variants.contains(&s.as_str()) {
                    Ok(())
                } else {
                    let list: Vec<String> = variants.iter().map(|v| format!("\"{v}\"")).collect();
                    Err((
                        ValidationErrorKind::InvalidValue,
                        format!("must be one of {}", list.join(", ")),
                    ))
                }
            }
            _ => Err(wrong()),
        }
    }
}

/// A default as it can be written in a `static` table.
#[derive(Debug, Clone, Copy)]
enum StaticDefault {
    Str(&'static str),
    Int(i64),
    Bool(bool),
    List(&'static [&'static str]),
}

impl StaticDefault {
    fn to_value(self) -> Value {
        match self {
            Self::Str(s) => Value::from(s),
            Self::Int(i) => Value::Integer(i),
            Self::Bool(b) => Value::Boolean(b),
            Self::List(l) => Value::from(l),
        }
    }
}

/// A field-specific rule applied after the type check.
type Rule = fn(&Value) -> Result<(), String>;

/// One field of the schema: its path, type, default, description and apply
/// class.
///
/// Descriptors are obtained from [`Schema::fields`] or [`Schema::field`]; they
/// cannot be constructed outside this crate.
///
/// # Examples
///
/// ```
/// use stratum_node_config::{schema, ApplyClass, Value};
///
/// let field = schema().field("limits.max_body_bytes").ok_or("missing field")?;
/// assert_eq!(field.apply_class(), ApplyClass::Restart);
/// assert_eq!(field.default_value(), Value::Integer(262_144));
/// assert!(field.validate(&Value::Integer(10)).is_err());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct FieldDescriptor {
    path: &'static str,
    value_type: ValueType,
    default: StaticDefault,
    description: &'static str,
    apply_class: ApplyClass,
    rule: Option<Rule>,
}

impl FieldDescriptor {
    /// Returns the dotted path, such as `listen.address`.
    pub fn path(&self) -> &'static str {
        self.path
    }

    /// Returns the table the field lives in: the part of the path before the
    /// first dot.
    pub fn section(&self) -> &'static str {
        self.split().0
    }

    /// Returns the key within its table: the part of the path after the
    /// first dot.
    pub fn key(&self) -> &'static str {
        self.split().1
    }

    fn split(&self) -> (&'static str, &'static str) {
        self.path.split_once('.').unwrap_or((self.path, ""))
    }

    /// Returns the field's type.
    pub fn value_type(&self) -> ValueType {
        self.value_type
    }

    /// Returns the value the field takes when a document omits it.
    pub fn default_value(&self) -> Value {
        self.default.to_value()
    }

    /// Returns the one-paragraph, plain-text description.
    pub fn description(&self) -> &'static str {
        self.description
    }

    /// Returns when a change to this field takes effect.
    pub fn apply_class(&self) -> ApplyClass {
        self.apply_class
    }

    /// Returns `true` if the field holds a secret reference.
    pub fn is_secret_ref(&self) -> bool {
        matches!(self.value_type, ValueType::SecretRef)
    }

    /// Checks `value` against this field's type, range and rule.
    ///
    /// Cross-field rules, such as the state and backup directories having to
    /// differ, are only checked by [`ConfigDocument::parse`](crate::ConfigDocument::parse).
    ///
    /// # Errors
    ///
    /// Returns a [`ValidationError`] at this field's path when the value has
    /// the wrong type, is out of range, or breaks the field's rule.
    pub fn validate(&self, value: &Value) -> Result<(), ValidationError> {
        self.value_type
            .check(value)
            .map_err(|(kind, msg)| ValidationError::at(kind, self.path, msg))?;
        match self.rule {
            Some(rule) => rule(value).map_err(|msg| {
                ValidationError::at(ValidationErrorKind::InvalidValue, self.path, msg)
            }),
            None => Ok(()),
        }
    }
}

/// Shows the path, type, default and apply class; the description and rule
/// are elided.
impl fmt::Debug for FieldDescriptor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FieldDescriptor")
            .field("path", &self.path)
            .field("value_type", &self.value_type)
            .field("default", &self.default_value())
            .field("apply_class", &self.apply_class)
            .finish_non_exhaustive()
    }
}

impl Serialize for FieldDescriptor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("FieldDescriptor", 5)?;
        s.serialize_field("path", self.path)?;
        s.serialize_field("type", &self.value_type)?;
        s.serialize_field("default", &self.default_value())?;
        s.serialize_field("description", self.description)?;
        s.serialize_field("apply_class", &self.apply_class)?;
        s.end()
    }
}

/// The complete `stratum.toml` schema.
///
/// There is one schema per library version; obtain it with [`schema`]. It
/// serialises as `{"schema_version": 1, "fields": [...]}` for the HTTP schema
/// endpoint, and every other part of this crate (validation, the seed
/// document, the public view) is derived from the same table.
///
/// # Examples
///
/// ```
/// use stratum_node_config::schema;
///
/// for field in schema().fields() {
///     println!("{} ({}): {}", field.path(), field.apply_class(), field.description());
/// }
/// assert!(schema().field("listen.address").is_some());
/// ```
pub struct Schema {
    fields: &'static [FieldDescriptor],
}

impl Schema {
    /// Returns [`SCHEMA_VERSION`].
    pub fn version(&self) -> u32 {
        SCHEMA_VERSION
    }

    /// Iterates over every field in schema order.
    pub fn fields(&self) -> Fields {
        Fields {
            inner: self.fields.iter(),
        }
    }

    /// Looks a field up by its dotted path.
    pub fn field(&self, path: &str) -> Option<&'static FieldDescriptor> {
        self.fields.iter().find(|f| f.path == path)
    }

    /// Returns the schema-order index of a field.
    pub(crate) fn index_of(&self, path: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.path == path)
    }

    /// Returns the schema's field table.
    pub(crate) fn table(&self) -> &'static [FieldDescriptor] {
        self.fields
    }

    /// Iterates over the section names in order of first appearance.
    pub(crate) fn sections(&self) -> impl Iterator<Item = &'static str> {
        let fields = self.fields;
        fields
            .iter()
            .enumerate()
            .filter(move |(i, f)| !fields[..*i].iter().any(|g| g.section() == f.section()))
            .map(|(_, f)| f.section())
    }
}

/// Shows the version and the field paths.
impl fmt::Debug for Schema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let paths: Vec<&str> = self.fields.iter().map(|d| d.path).collect();
        f.debug_struct("Schema")
            .field("version", &SCHEMA_VERSION)
            .field("fields", &paths)
            .finish()
    }
}

impl Serialize for Schema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("Schema", 2)?;
        s.serialize_field("schema_version", &SCHEMA_VERSION)?;
        s.serialize_field("fields", self.fields)?;
        s.end()
    }
}

/// Iterator over the schema's [`FieldDescriptor`]s, returned by
/// [`Schema::fields`].
#[derive(Debug, Clone)]
pub struct Fields {
    inner: std::slice::Iter<'static, FieldDescriptor>,
}

impl Iterator for Fields {
    type Item = &'static FieldDescriptor;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl DoubleEndedIterator for Fields {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.inner.next_back()
    }
}

impl ExactSizeIterator for Fields {}

impl FusedIterator for Fields {}

/// Returns the `stratum.toml` schema.
pub fn schema() -> &'static Schema {
    &SCHEMA
}

static SCHEMA: Schema = Schema { fields: FIELDS };

static FIELDS: &[FieldDescriptor] = &[
    FieldDescriptor {
        path: "node.name",
        value_type: ValueType::String,
        default: StaticDefault::Str("stratum"),
        description: "Human-readable name of this node, shown on the setup page, in \
            status output and to members. It is a label only and carries no authority. \
            It must be 1 to 64 characters with no control characters.",
        apply_class: ApplyClass::Live,
        rule: Some(rules::node_name),
    },
    FieldDescriptor {
        path: "node.canonical_origin",
        value_type: ValueType::String,
        default: StaticDefault::Str(""),
        description: "Public HTTPS origin the node is reached at, such as \
            https://pod.example.org. Leave it empty until the public origin is set up. \
            When set it must be an https:// origin with a lowercase host, an optional \
            non-default port, and no path, query, fragment or trailing slash. An IPv6 host \
            is written in brackets in its canonical RFC 5952 form, such as [2001:db8::1].",
        apply_class: ApplyClass::Redeploy,
        rule: Some(rules::canonical_origin),
    },
    FieldDescriptor {
        path: "node.browser_origins",
        value_type: ValueType::StringList,
        default: StaticDefault::List(&[]),
        description: "Browser origins, other than the node's own, whose pages may call the \
            node's pod, admission and steward routes, such as https://forum.example. The \
            gate answers their preflight requests itself and names the calling origin in \
            Access-Control-Allow-Origin; it never allows credentials and never answers \
            with *. Every request is still authenticated by its signature. Each entry must \
            pass the node.canonical_origin rule (https:// only, a lowercase host, an \
            optional non-default port, no path, query, fragment or trailing slash) and \
            differ from node.canonical_origin; null, * and wildcards are refused. At most 8 \
            entries, none twice. Empty, the default, turns the feature off.",
        apply_class: ApplyClass::Live,
        rule: Some(rules::browser_origins),
    },
    FieldDescriptor {
        path: "node.session_browser_origins",
        value_type: ValueType::StringList,
        default: StaticDefault::List(&[]),
        description: "Browser origins, other than the node's own, whose pages may attach to \
            interactive member workspace sessions (/api/v1/sessions/attach and \
            /api/v1/sessions/stream via a single-use browser WebSocket ticket). Kept \
            separate from node.browser_origins so pod access never implicitly grants shell \
            access. Same validation rules as node.browser_origins; empty, the default, \
            turns the feature off.",
        apply_class: ApplyClass::Live,
        rule: Some(rules::browser_origins),
    },
    FieldDescriptor {
        path: "listen.address",
        value_type: ValueType::String,
        default: StaticDefault::Str("127.0.0.1:7460"),
        description: "Socket address the controller's administrative API and setup page \
            listen on, written as ip:port. The IP must be a loopback address \
            (127.0.0.0/8 or [::1]); the API is never exposed on another interface.",
        apply_class: ApplyClass::Restart,
        rule: Some(rules::loopback_socket_address),
    },
    FieldDescriptor {
        path: "storage.state_dir",
        value_type: ValueType::String,
        default: StaticDefault::Str("/var/lib/stratum/state"),
        description: "Directory holding the node's store, keystore and bootstrap token. \
            It must be an absolute, normalised POSIX path (starting with /, no trailing \
            slash, no empty, . or .. components) and must neither equal, contain nor lie \
            inside storage.backup_dir. The running state directory is given on the \
            daemon's command line, not read from this field.",
        apply_class: ApplyClass::Restart,
        rule: Some(rules::absolute_path),
    },
    FieldDescriptor {
        path: "storage.backup_dir",
        value_type: ValueType::String,
        default: StaticDefault::Str("/var/lib/stratum/backups"),
        description: "Directory backups are written into, one subdirectory per backup. \
            It must be an absolute, normalised POSIX path and must neither equal, contain \
            nor lie inside storage.state_dir.",
        apply_class: ApplyClass::Restart,
        rule: Some(rules::absolute_path),
    },
    FieldDescriptor {
        path: "backup.age_recipients",
        value_type: ValueType::StringList,
        default: StaticDefault::List(&[]),
        description: "age public keys the keystore is encrypted to in each backup. Every \
            entry must be a post-quantum hybrid age recipient (ML-KEM-768 with X25519, as \
            written by age 0.13 and later), a lowercase Bech32 string beginning with age1pq1; \
            classical age1 recipients are refused. The list holds at most 32 entries. While \
            the list is empty, backups are refused.",
        apply_class: ApplyClass::Live,
        rule: Some(rules::age_recipients),
    },
    FieldDescriptor {
        path: "secrets.pod_admin_key_ref",
        value_type: ValueType::SecretRef,
        default: StaticDefault::Str(""),
        description: "Reserved and not read: the node generates the pod administration \
            key itself. The field is kept so that existing documents stay valid. Like every \
            secret reference it is left out of the public configuration and its hash and is \
            redacted in change lists. It must not contain whitespace or control characters.",
        apply_class: ApplyClass::Restart,
        rule: Some(rules::secret_ref),
    },
    FieldDescriptor {
        path: "federation.egress_enabled",
        value_type: ValueType::Boolean,
        default: StaticDefault::Bool(false),
        description: "Whether the node may open outbound federation connections to other \
            nodes. Off by default.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "membership.max_tenants",
        value_type: ValueType::Integer {
            min: 1,
            max: 10_000,
        },
        default: StaticDefault::Int(8),
        description: "Largest number of tenants the node admits. Members that are \
            reserved, provisioned, active or suspended count against it; a cancelled or \
            removed member does not. \
            A redemption that would exceed it is refused and its invitation stays issued. \
            Lowering it below the current count admits nobody new and removes nobody.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "membership.invitations_enabled",
        value_type: ValueType::Boolean,
        default: StaticDefault::Bool(true),
        description: "Whether the administrator may issue invitations and invitees may \
            redeem them. Turning it off refuses both; existing members keep working.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "membership.invitation_ttl_secs",
        value_type: ValueType::Integer {
            min: 60,
            max: 2_592_000,
        },
        default: StaticDefault::Int(604_800),
        description: "Lifetime, in seconds, of an invitation issued without an explicit \
            expiry: 604800 is seven days. At least 60 and at most 2592000 (30 days).",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "membership.stewards",
        value_type: ValueType::StringList,
        default: StaticDefault::List(&[]),
        description: "Keys, besides the administrator's, that may issue invitations through \
            the node's public steward route, never more than the free capacity: \
            membership.max_tenants less the members holding a slot and the invitations \
            still outstanding. A steward can do nothing else: it cannot suspend, remove, \
            revoke, list members or change configuration. Each entry is an x-only public \
            key in 64 lower-case hexadecimal digits, with no npub or did:nostr: prefix. At \
            most 4, none twice. Empty, the default, turns the steward route off. Removing \
            a key refuses its next request; invitations it issued stay redeemable until \
            they expire or the administrator revokes them.",
        apply_class: ApplyClass::Live,
        rule: Some(rules::stewards),
    },
    FieldDescriptor {
        path: "membership.steward_invitation_ttl_secs",
        value_type: ValueType::Integer {
            min: 60,
            max: 604_800,
        },
        default: StaticDefault::Int(86_400),
        description: "Longest lifetime, in seconds, a steward may give an invitation, and \
            the lifetime of one issued without an explicit expiry: 86400 is one day. At \
            least 60 and at most 604800 (seven days).",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "membership.removal_grace_days",
        value_type: ValueType::Integer { min: 0, max: 3650 },
        default: StaticDefault::Int(30),
        description: "Days after a member is removed or cancelled before `stratumd purge` may \
            delete their pod data. The grace is fixed when the member is removed or \
            cancelled, from the value configured then, so changing it later does not \
            shorten a grace already given. Zero is allowed; the node never allows less \
            than 120 seconds. Purge is always an explicit offline command: nothing deletes \
            pod data when the grace ends. At most 3650.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.max_body_bytes",
        value_type: ValueType::Integer {
            min: 1024,
            max: 1_048_576,
        },
        default: StaticDefault::Int(262_144),
        description: "Largest request body, in bytes, the administrative API accepts. \
            Larger requests are refused before they are read in full.",
        apply_class: ApplyClass::Restart,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.max_outstanding_challenges",
        value_type: ValueType::Integer { min: 1, max: 64 },
        default: StaticDefault::Int(16),
        description: "Largest number of unexpired bootstrap challenges held at once. A \
            request for a new challenge beyond this limit is refused.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.max_pod_body_bytes",
        value_type: ValueType::Integer {
            min: 1024,
            max: 52_428_800,
        },
        default: StaticDefault::Int(16_777_216),
        description: "Largest request body, in bytes, the gate accepts on a pod route: \
            16777216 is 16 MiB. A larger body is refused with 413 before it is forwarded. \
            At least 1024 and at most 52428800 (50 MiB), the largest body the pod server \
            itself accepts.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.admission_requests_per_minute",
        value_type: ValueType::Integer { min: 1, max: 6000 },
        default: StaticDefault::Int(30),
        description: "Largest number of redemption requests the gate passes to the node \
            per minute. Requests over the limit are refused with 429 and a Retry-After \
            header.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.min_pod_free_bytes",
        value_type: ValueType::Integer {
            min: 0,
            max: i64::MAX,
        },
        default: StaticDefault::Int(1_073_741_824),
        description: "Free space, in bytes, below which the pod volume counts as low: \
            1073741824 is 1 GiB. While it is low the gate refuses every pod write with 507 \
            and reads continue. Zero turns the check off.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.pod_bytes_per_tenant",
        value_type: ValueType::Integer {
            min: 0,
            max: i64::MAX,
        },
        default: StaticDefault::Int(10_737_418_240),
        description: "Size limit, in bytes, of each tenant's pod: 10737418240 is 10 GiB. \
            The node measures every pod periodically; a pod whose files total strictly \
            more than this is over quota, and the gate then refuses PUT to it with 507 \
            while GET, HEAD and DELETE continue. The limit is soft: writes that land \
            between two measurements can overshoot it. Zero means no limit.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.job_max_cpus",
        value_type: ValueType::Integer { min: 1, max: 64 },
        default: StaticDefault::Int(4),
        description: "Ceiling on the CPUs an application's job may ask for, in whole CPUs. \
            Approving a manifest whose cpus is above it is refused, and so is launching a job \
            if the ceiling was lowered since. At least 1 and at most 64.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.job_max_memory_bytes",
        value_type: ValueType::Integer {
            min: 1_048_576,
            max: 1_099_511_627_776,
        },
        default: StaticDefault::Int(4_294_967_296),
        description: "Ceiling on a job's memory, in bytes: 4294967296 is 4 GiB. Swap is \
            set equal to it, so a job never swaps. Approval and launch refuse a manifest \
            above it. At least 1048576 (1 MiB) and at most 1099511627776 (1 TiB).",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.job_max_pids",
        value_type: ValueType::Integer {
            min: 1,
            max: 65_536,
        },
        default: StaticDefault::Int(512),
        description: "Ceiling on the number of processes a job may run at once. Approval \
            and launch refuse a manifest above it. At least 1 and at most 65536.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.job_max_tmp_bytes",
        value_type: ValueType::Integer {
            min: 1_048_576,
            max: 1_099_511_627_776,
        },
        default: StaticDefault::Int(1_073_741_824),
        description: "Ceiling on the size of a job's /tmp scratch space, in bytes: \
            1073741824 is 1 GiB. Scratch pages are charged to the job's memory, so a \
            manifest's tmp_bytes must also be below its memory_bytes. At least 1048576 \
            (1 MiB) and at most 1099511627776 (1 TiB).",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.job_max_timeout_secs",
        value_type: ValueType::Integer {
            min: 240,
            max: 43_200,
        },
        default: StaticDefault::Int(3_600),
        description: "Ceiling on a job attempt's timeout, in seconds. The attempt's \
            deadline is its claim time plus the timeout, and the signer opens a signing \
            window until that deadline. At least 240, the shortest timeout a manifest may \
            ask for, and at most 43200 (12 hours), well inside the one day the signer \
            allows a window.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "runner.max_concurrent_jobs",
        value_type: ValueType::Integer { min: 1, max: 256 },
        default: StaticDefault::Int(4),
        description: "Largest number of job containers the node runs at once, across \
            every member. A job beyond it stays pending until a running one ends. Lowering \
            it stops no running job. At least 1 and at most 256.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.workspace_bytes_per_tenant",
        value_type: ValueType::Integer {
            min: 67_108_864,
            max: 1_099_511_627_776,
        },
        default: StaticDefault::Int(10_737_418_240),
        description:
            "Usable bytes each workspace slot must show when empty: 10737418240 is 10 GiB. \
            The host script sizes each slot to it (--usable-size must be the same value); a slot \
            whose measured usable size is below it is never reserved. At least 67108864 (64 MiB, \
            the host script's floor) and at most 1099511627776 (1 TiB).",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.installations_per_tenant",
        value_type: ValueType::Integer { min: 1, max: 1024 },
        default: StaticDefault::Int(16),
        description: "Largest number of installations one member may hold that are waiting             for consent or active. A further install is refused with 409 member_limit;             withdrawn and removed installations do not count. Lowering it takes nothing             away: a member already above it keeps what they have and cannot add. At least 1             and at most 1024.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.job_min_interval_secs",
        value_type: ValueType::Integer {
            min: 300,
            max: 31_536_000,
        },
        default: StaticDefault::Int(300),
        description: "Smallest gap, in seconds, between two scheduled runs of one             installation. An install or a schedule change whose schedule runs more often is             refused with 409 schedule_too_frequent; an application's manifest may ask for a             larger gap. Raising it changes no existing installation. At least 300 and at             most 31536000 (365 days).",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "runner.max_concurrent_jobs_per_tenant",
        value_type: ValueType::Integer { min: 1, max: 256 },
        default: StaticDefault::Int(2),
        description: "Largest number of job containers one member may have running at             once. A member's further jobs stay pending while other members' jobs are             claimed; the member with the fewest running jobs is served first. A value at or             above runner.max_concurrent_jobs lets one member fill the node. Lowering it             stops no running job. At least 1 and at most 256.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "egress.external_enabled",
        value_type: ValueType::Boolean,
        default: StaticDefault::Bool(false),
        description: "Whether jobs may reach external destinations at all. Off by default. \
            Even when on, a job reaches only the destinations its application's manifest \
            declares, the administrator approved for that application and the member \
            consented to; this switch is one of the four that must all agree. The node also \
            needs the egress service running (the egress profile of the Compose file). \
            Turning it off takes effect at the egress service's next poll, within seconds.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "egress.lan_enabled",
        value_type: ValueType::Boolean,
        default: StaticDefault::Bool(false),
        description: "Whether jobs may reach destinations on the local network at all. Off by \
            default. Even when on, a job reaches only the LAN destinations its application's \
            manifest declares, the administrator approved for that application's LAN class, \
            and the member consented to, and only addresses inside egress.lan_cidrs. \
            Loopback, link-local addresses, the named cloud metadata addresses (169.254.169.254, fd00:ec2::254, 100.100.100.200, fd20:ce::254), multicast, the egress service's own \
            networks and any address in a translated form are refused whatever the ranges \
            say. The egress service also refuses every address it is given as one of the node host's own (STRATUM_EGRESS_HOST_ADDRESSES, read at start), and a range that holds one is refused at apply; keep egress.lan_cidrs off every address the host holds, including any it gains later (no firewall form is documented or measured for rootless Docker). Needs the egress service and at least one range. Turning it off takes effect \
            at the egress service's next poll, within seconds.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "egress.lan_cidrs",
        value_type: ValueType::StringList,
        default: StaticDefault::List(&[]),
        description: "The only networks the LAN class may reach, each written address/prefix \
            in canonical form with no bits set below the prefix (for example 192.168.10.0/24 \
            or fd12:3456::/48), at most 16, each inside private space (10.0.0.0/8, \
            172.16.0.0/12, 192.168.0.0/16, 100.64.0.0/10 or fc00::/7) and overlapping nothing \
            no class may reach (loopback, link-local, multicast, the reserved and translated blocks; the \
            named cloud metadata addresses are refused one by one, so a range that holds them \
            stays writable). Write the narrowest ranges that hold the devices, and keep them \
            off every address this node holds itself: the egress service refuses an address on \
            a network it is itself attached to (its Docker bridge, whose gateway is the host) \
            and any address listed in STRATUM_EGRESS_HOST_ADDRESSES (the host's own addresses, \
            read at start), and a range that holds one of those is refused when applied. An \
            address the host gains after the start is not on the list, and a job allowed to \
            reach a range that holds one can reach every port the node publishes there. No \
            firewall rule has been run on a host (the rootful rules are documented but unmeasured, and no rootless form exists), so no range may cover any address the host holds. The network and broadcast address of each IPv4 range are never \
            reached.",
        apply_class: ApplyClass::Live,
        rule: Some(rules::lan_cidrs),
    },
    FieldDescriptor {
        path: "egress.actuation_enabled",
        value_type: ValueType::Boolean,
        default: StaticDefault::Bool(false),
        description: "Whether an application that declares it acts on something outside the \
            node (switches a device, sends a message) may be given egress at all. Off by \
            default. An application that makes that declaration is offered no destination \
            unless this switch is on, the administrator approved actuation for it, and the \
            member consented to it; the declaration is the author's own and the node cannot \
            tell whether an application that does not make it acts. Turning it off takes effect \
            at the egress service's next poll, within seconds.",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.egress_bytes_per_lease",
        value_type: ValueType::Integer {
            min: 1,
            max: 1_099_511_627_776,
        },
        default: StaticDefault::Int(268_435_456),
        description: "Most bytes, both directions of every tunnel together, one job attempt may \
            carry to approved destinations: 268435456 is 256 MiB. The manifest may ask for \
            less; the smaller of the two applies. At least 1 and at most 1099511627776 (1 TiB).",
        apply_class: ApplyClass::Live,
        rule: None,
    },
    FieldDescriptor {
        path: "limits.egress_bytes_per_tenant_day",
        value_type: ValueType::Integer {
            min: 1,
            max: 1_099_511_627_776,
        },
        default: StaticDefault::Int(1_073_741_824),
        description: "Most bytes one member's jobs may carry to approved destinations in one \
            UTC day: 1073741824 is 1 GiB. Counted from what the egress service reports, so a \
            lease already running may carry past it by what one poll interval allows. At \
            least 1 and at most 1099511627776 (1 TiB).",
        apply_class: ApplyClass::Live,
        rule: None,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    static COLOURS: FieldDescriptor = FieldDescriptor {
        path: "test.colour",
        value_type: ValueType::Enum {
            variants: &["red", "green"],
        },
        default: StaticDefault::Str("red"),
        description: "Test-only enum field.",
        apply_class: ApplyClass::Live,
        rule: None,
    };

    #[test]
    fn enum_type_accepts_listed_variants_only() {
        assert!(
            COLOURS.validate(&Value::from("green")).is_ok(),
            "listed variant"
        );
        let err = COLOURS
            .validate(&Value::from("blue"))
            .expect_err("unlisted variant must fail");
        assert_eq!(err.kind(), ValidationErrorKind::InvalidValue, "kind");
        assert_eq!(err.message(), r#"must be one of "red", "green""#, "message");
        let err = COLOURS
            .validate(&Value::Integer(1))
            .expect_err("integer must fail");
        assert_eq!(err.kind(), ValidationErrorKind::WrongType, "kind");
        assert_eq!(err.path(), Some("test.colour"), "path");
    }

    #[test]
    fn sections_are_unique_and_in_order() {
        let sections: Vec<&str> = schema().sections().collect();
        assert_eq!(
            sections,
            [
                "node",
                "listen",
                "storage",
                "backup",
                "secrets",
                "federation",
                "membership",
                "limits",
                "runner",
                "egress"
            ],
            "section order"
        );
    }
}
