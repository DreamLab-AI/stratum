//! The error codes Steps 3a and 3b add to the JSON error shape, with their
//! HTTP statuses.

use std::fmt;

/// An error code and the HTTP status it is sent with.
///
/// Every Stratum error response is `{"error":{"code","message"}}`. The codes
/// defined before Step 3a are written by the crate that sends them. This
/// type gives the codes Steps 3a and 3b add one definition, shared by the
/// controller, the gate, the proxy, the signer and the runner that send
/// them and the client and the job library that read them. Signer-internal
/// codes (`stale_revision`, `no_recipients`) and outcomes that are never an
/// HTTP answer (`limits_not_applied`, `keys_inconsistent`) are not here.
///
/// # Examples
///
/// ```
/// use stratum_node_core::ErrorCode;
///
/// assert_eq!(ErrorCode::SUSPENDED.as_str(), "suspended");
/// assert_eq!(ErrorCode::SUSPENDED.status(), 403);
/// assert_eq!(ErrorCode::from_code("archive_required"), Some(ErrorCode::ARCHIVE_REQUIRED));
/// assert_eq!(ErrorCode::from_code("conflict"), None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ErrorCode {
    code: &'static str,
    status: u16,
}

impl ErrorCode {
    /// `suspended`, 403: the requester, or the owner of the pod in the path,
    /// is suspended. Also the answer to `redeem` and `confirm` by a
    /// suspended key, decided before any stored response is looked up.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::SUSPENDED.to_string(), "suspended");
    /// ```
    pub const SUSPENDED: Self = Self {
        code: "suspended",
        status: 403,
    };

    /// `archive_required`, 409: `remove` requires an archive, and none was
    /// taken for the member's current generation and suspension number.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::ARCHIVE_REQUIRED.status(), 409);
    /// ```
    pub const ARCHIVE_REQUIRED: Self = Self {
        code: "archive_required",
        status: 409,
    };

    /// `pod_data_present`, 409: an invitation or redemption for a `removed`
    /// or `cancelled` key whose old pod data has not been purged.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::POD_DATA_PRESENT.as_str(), "pod_data_present");
    /// ```
    pub const POD_DATA_PRESENT: Self = Self {
        code: "pod_data_present",
        status: 409,
    };

    /// `app_forbidden`, 403: an application key used on a route, listener or
    /// pod it may not reach, or a member key sent to the gate's proxy
    /// listener.
    pub const APP_FORBIDDEN: Self = Self {
        code: "app_forbidden",
        status: 403,
    };

    /// `rate_limited`, 429: a principal, all application keys together, or
    /// the whole node exceeded its signed-pod-request rate limit; or an
    /// installation's schedule was changed more often than the node
    /// accepts (Step 4f).
    pub const RATE_LIMITED: Self = Self {
        code: "rate_limited",
        status: 429,
    };

    /// `lease_revoked`, 403: the lease was revoked by withdrawal, suspension, application disable or removal. A job exits at once.
    pub const LEASE_REVOKED: Self = Self {
        code: "lease_revoked",
        status: 403,
    };

    /// `outside_grant`, 403: the request's method or path is outside the installation's grant, or the path is an ACL.
    pub const OUTSIDE_GRANT: Self = Self {
        code: "outside_grant",
        status: 403,
    };

    /// `lease_starting`, 503: the lease is claimed but not yet started: the runner has not verified the container's limits or the signing window is not open. A job retries.
    pub const LEASE_STARTING: Self = Self {
        code: "lease_starting",
        status: 503,
    };

    /// `lease_expired`, 503: the proxy holds no live lease view: the controller has not answered its poll within the 300 s view lease. A job retries until its cut-off.
    pub const LEASE_EXPIRED: Self = Self {
        code: "lease_expired",
        status: 503,
    };

    /// `busy`, 503: the proxy (or a signer socket) is at its concurrency limit. A job retries.
    pub const BUSY: Self = Self {
        code: "busy",
        status: 503,
    };

    /// `pod_auth_refused`, 503: the pod server answered 401, which the proxy relays as retryable: its replay cache is full. A job retries.
    pub const POD_AUTH_REFUSED: Self = Self {
        code: "pod_auth_refused",
        status: 503,
    };

    /// `key_disabled`, 403: the signer refuses the key: it is disabled, destroyed, unknown or the node key.
    pub const KEY_DISABLED: Self = Self {
        code: "key_disabled",
        status: 403,
    };

    /// `no_window`, 403: the signer has no signing window open for this key and lease.
    pub const NO_WINDOW: Self = Self {
        code: "no_window",
        status: 403,
    };

    /// `outside_pod`, 403: the signer refuses a URL that is not the key's origin followed by a non-ACL path in its owner's pod.
    pub const OUTSIDE_POD: Self = Self {
        code: "outside_pod",
        status: 403,
    };

    /// `payload_rule`, 400: the signer refuses a `payload_sha256` that is malformed, present without a body or absent with one.
    pub const PAYLOAD_RULE: Self = Self {
        code: "payload_rule",
        status: 400,
    };

    /// `application_unavailable`, 409: an installation names an application that is not `approved`.
    pub const APPLICATION_UNAVAILABLE: Self = Self {
        code: "application_unavailable",
        status: 409,
    };

    /// `image_has_volumes`, 409: the image's configuration declares a volume, refused at approval and again at create.
    pub const IMAGE_HAS_VOLUMES: Self = Self {
        code: "image_has_volumes",
        status: 409,
    };

    /// `image_absent`, 409: the runner reports the image ID absent from the tenant daemon.
    pub const IMAGE_ABSENT: Self = Self {
        code: "image_absent",
        status: 409,
    };

    /// `workspace_unavailable`, 409: an installation asks for a workspace and no slot is available: the node has no runner or no slot, or no free slot passes its checks.
    pub const WORKSPACE_UNAVAILABLE: Self = Self {
        code: "workspace_unavailable",
        status: 409,
    };

    /// `container_identity_conflict`, 409: the runner found a container with the lease's name whose labels or effective profile differ from the request; it neither starts, stops nor removes it.
    pub const CONTAINER_IDENTITY_CONFLICT: Self = Self {
        code: "container_identity_conflict",
        status: 409,
    };

    /// `create_expired`, 409: the runner received a create after the controller's monotonic `not_after` and did not begin it.
    pub const CREATE_EXPIRED: Self = Self {
        code: "create_expired",
        status: 409,
    };

    /// `runner_unavailable`, 503: the controller could not complete a step
    /// that needs the runner (an application's approval queries the image
    /// on the tenant daemon): no runner is configured, the runner did not
    /// answer, or it refused. Nothing was stored; the request can be sent
    /// again once the runner answers.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::RUNNER_UNAVAILABLE.as_str(), "runner_unavailable");
    /// assert_eq!(ErrorCode::RUNNER_UNAVAILABLE.status(), 503);
    /// ```
    pub const RUNNER_UNAVAILABLE: Self = Self {
        code: "runner_unavailable",
        status: 503,
    };

    /// `signer_unavailable`, 503: an installation's create or consent was
    /// committed but the signer did not finish its step (making the
    /// application key, or confirming it enabled). The commit stays;
    /// sending the same request again, with the same operation ID, finishes
    /// it and answers once the signer has.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::SIGNER_UNAVAILABLE.as_str(), "signer_unavailable");
    /// assert_eq!(ErrorCode::SIGNER_UNAVAILABLE.status(), 503);
    /// ```
    pub const SIGNER_UNAVAILABLE: Self = Self {
        code: "signer_unavailable",
        status: 503,
    };

    /// `workspace_present`, 409: an invitation or redemption for a key that a
    /// workspace slot still names (in the store or in a slot's marker), in a
    /// state that holds data or with a wipe begun and not finished. The
    /// administrator wipes the slot first.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::WORKSPACE_PRESENT.as_str(), "workspace_present");
    /// assert_eq!(ErrorCode::WORKSPACE_PRESENT.status(), 409);
    /// ```
    pub const WORKSPACE_PRESENT: Self = Self {
        code: "workspace_present",
        status: 409,
    };

    /// `workspace_in_use`, 409: a wipe was asked for while a container of
    /// the slot's owner exists, in any state, or a container mounts the
    /// slot. Nothing was deleted.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::WORKSPACE_IN_USE.as_str(), "workspace_in_use");
    /// assert_eq!(ErrorCode::WORKSPACE_IN_USE.status(), 409);
    /// ```
    pub const WORKSPACE_IN_USE: Self = Self {
        code: "workspace_in_use",
        status: 409,
    };

    /// `workspace_mismatch`, 409: a slot's marker or filesystem disagrees
    /// with the request; the slot is quarantined.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::WORKSPACE_MISMATCH.as_str(), "workspace_mismatch");
    /// assert_eq!(ErrorCode::WORKSPACE_MISMATCH.status(), 409);
    /// ```
    pub const WORKSPACE_MISMATCH: Self = Self {
        code: "workspace_mismatch",
        status: 409,
    };

    /// `workspace_wipe_incomplete`, 409: the wipe stopped at an entry it
    /// could not remove; the slot keeps its state and marker, and
    /// `error.errors` names the entry (each item is a
    /// [`WipeBlockedEntry`](crate::WipeBlockedEntry)).
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::WORKSPACE_WIPE_INCOMPLETE.as_str(), "workspace_wipe_incomplete");
    /// assert_eq!(ErrorCode::WORKSPACE_WIPE_INCOMPLETE.status(), 409);
    /// ```
    pub const WORKSPACE_WIPE_INCOMPLETE: Self = Self {
        code: "workspace_wipe_incomplete",
        status: 409,
    };

    /// `schedule_too_frequent`, 409: the smallest gap between two runs of
    /// the schedule asked for is below the largest of 300 s, the node's
    /// `limits.job_min_interval_secs` and the manifest's
    /// `schedule.min_interval_secs` (Step 4f). Nothing was stored.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::SCHEDULE_TOO_FREQUENT.as_str(), "schedule_too_frequent");
    /// assert_eq!(ErrorCode::SCHEDULE_TOO_FREQUENT.status(), 409);
    /// ```
    pub const SCHEDULE_TOO_FREQUENT: Self = Self {
        code: "schedule_too_frequent",
        status: 409,
    };

    /// `schedule_fixed`, 409: the schedule cannot be what was asked: the
    /// installation has no calendar schedule to change (it is manual or on
    /// an interval), or the application's manifest says `"missed": "skip"`
    /// and the request asked for late runs (Step 4f).
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::SCHEDULE_FIXED.as_str(), "schedule_fixed");
    /// assert_eq!(ErrorCode::SCHEDULE_FIXED.status(), 409);
    /// ```
    pub const SCHEDULE_FIXED: Self = Self {
        code: "schedule_fixed",
        status: 409,
    };

    /// `member_limit`, 409: the member already holds
    /// `limits.installations_per_tenant` installations that are
    /// `pending_consent` or `active` (Step 4f). Nothing was stored.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::MEMBER_LIMIT.as_str(), "member_limit");
    /// assert_eq!(ErrorCode::MEMBER_LIMIT.status(), 409);
    /// ```
    pub const MEMBER_LIMIT: Self = Self {
        code: "member_limit",
        status: 409,
    };

    /// `secret_undeclared`, 400: the secret's name is not one the
    /// application's manifest declares (Step 4f, slice 2). Nothing was
    /// stored.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::SECRET_UNDECLARED.as_str(), "secret_undeclared");
    /// assert_eq!(ErrorCode::SECRET_UNDECLARED.status(), 400);
    /// ```
    pub const SECRET_UNDECLARED: Self = Self {
        code: "secret_undeclared",
        status: 400,
    };

    /// `secret_invalid`, 400: the signer refused the secret: the name is
    /// outside its grammar, the request is not the owner's, the value is
    /// not an `age` file for the signer's recipient or its length is
    /// outside 1 to 4,096 bytes (Step 4f, slice 2). The message never
    /// says which, so a refusal teaches nothing about the signer's
    /// identity or about any stored value.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::SECRET_INVALID.as_str(), "secret_invalid");
    /// assert_eq!(ErrorCode::SECRET_INVALID.status(), 400);
    /// ```
    pub const SECRET_INVALID: Self = Self {
        code: "secret_invalid",
        status: 400,
    };

    /// `secret_stale`, 409: the signer holds a secret of this name that
    /// was set by a request signed later than this one (Step 4f, slice
    /// 2). A resend of the request that is stored is not stale.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::SECRET_STALE.as_str(), "secret_stale");
    /// assert_eq!(ErrorCode::SECRET_STALE.status(), 409);
    /// ```
    pub const SECRET_STALE: Self = Self {
        code: "secret_stale",
        status: 409,
    };

    /// `terms_changed`, 409: a consent's egress terms are not the ones the
    /// node computes now, or are missing where the installation has egress.
    /// Nothing was committed; the member reads the terms again.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::TERMS_CHANGED.as_str(), "terms_changed");
    /// assert_eq!(ErrorCode::TERMS_CHANGED.status(), 409);
    /// ```
    pub const TERMS_CHANGED: Self = Self {
        code: "terms_changed",
        status: 409,
    };

    /// Every code this type defines.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert!(ErrorCode::ALL.iter().all(|c| ErrorCode::from_code(c.as_str()) == Some(*c)));
    /// ```
    pub const ALL: [Self; 34] = [
        Self::SUSPENDED,
        Self::ARCHIVE_REQUIRED,
        Self::POD_DATA_PRESENT,
        Self::APP_FORBIDDEN,
        Self::RATE_LIMITED,
        Self::LEASE_REVOKED,
        Self::OUTSIDE_GRANT,
        Self::LEASE_STARTING,
        Self::LEASE_EXPIRED,
        Self::BUSY,
        Self::POD_AUTH_REFUSED,
        Self::KEY_DISABLED,
        Self::NO_WINDOW,
        Self::OUTSIDE_POD,
        Self::PAYLOAD_RULE,
        Self::APPLICATION_UNAVAILABLE,
        Self::IMAGE_HAS_VOLUMES,
        Self::IMAGE_ABSENT,
        Self::WORKSPACE_UNAVAILABLE,
        Self::CONTAINER_IDENTITY_CONFLICT,
        Self::CREATE_EXPIRED,
        Self::RUNNER_UNAVAILABLE,
        Self::SIGNER_UNAVAILABLE,
        Self::WORKSPACE_PRESENT,
        Self::WORKSPACE_IN_USE,
        Self::WORKSPACE_MISMATCH,
        Self::WORKSPACE_WIPE_INCOMPLETE,
        Self::SCHEDULE_TOO_FREQUENT,
        Self::SCHEDULE_FIXED,
        Self::MEMBER_LIMIT,
        Self::SECRET_UNDECLARED,
        Self::TERMS_CHANGED,
        Self::SECRET_INVALID,
        Self::SECRET_STALE,
    ];

    /// Returns the code as it appears in `error.code`.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::POD_DATA_PRESENT.as_str(), "pod_data_present");
    /// ```
    pub const fn as_str(self) -> &'static str {
        self.code
    }

    /// Returns the HTTP status the code is sent with.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::ARCHIVE_REQUIRED.status(), 409);
    /// ```
    pub const fn status(self) -> u16 {
        self.status
    }

    /// Returns the code named `code`, if this type defines it. The match is
    /// exact and case-sensitive.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ErrorCode;
    ///
    /// assert_eq!(ErrorCode::from_code("suspended"), Some(ErrorCode::SUSPENDED));
    /// assert_eq!(ErrorCode::from_code("Suspended"), None);
    /// ```
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|known| known.code == code)
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code)
    }
}

/// The closing words of a refusal that only the node's operator can put
/// right (a host directory the workspace needs is missing). The controller
/// ends such a `workspace_unavailable` message with it and the client keys
/// its advice on it, so both name this one constant.
///
/// ```
/// assert!(stratum_node_core::ASK_THE_OPERATOR.starts_with("ask"));
/// ```
pub const ASK_THE_OPERATOR: &str = "ask the operator";
