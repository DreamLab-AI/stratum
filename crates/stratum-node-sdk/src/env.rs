//! The job's fixed environment (contract, "Containers and limits", and
//! revision 2's two optional names).

use std::fmt;

use stratum_node_core::{DidNostr, InstallationId, PodPath, UnixTime};
use stratum_work_wire::lease::{LeaseSecret, LEASE_SECRET_ENV};

/// `STRATUM_LEASE_DEADLINE`: the lease deadline, Unix seconds.
pub const LEASE_DEADLINE_ENV: &str = "STRATUM_LEASE_DEADLINE";
/// `STRATUM_POD`: the owner's pod root path, `/pods/<owner hex>/`.
pub const POD_ENV: &str = "STRATUM_POD";
/// `STRATUM_INSTALLATION`: the installation, 32 lower-case hex.
pub const INSTALLATION_ENV: &str = "STRATUM_INSTALLATION";
/// `STRATUM_PERIOD`: the period number.
pub const PERIOD_ENV: &str = "STRATUM_PERIOD";
/// `STRATUM_PERIOD_START`: the period's start, Unix seconds; scheduled
/// installations only.
pub const PERIOD_START_ENV: &str = "STRATUM_PERIOD_START";
/// `STRATUM_PERIOD_END`: the period's end, Unix seconds; scheduled
/// installations only.
pub const PERIOD_END_ENV: &str = "STRATUM_PERIOD_END";

/// The start and end of a scheduled installation's period, `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PeriodBounds {
    /// The first second of the period.
    pub start: UnixTime,
    /// The first second after the period.
    pub end: UnixTime,
}

/// What the node hands a job in its environment.
///
/// `Debug` shows the secret as `LeaseSecret(<redacted>)`; the secret is
/// readable only through [`JobEnvironment::secret`] and
/// [`LeaseSecret::expose_hex`].
///
/// # Examples
///
/// ```
/// use stratum_node_sdk::env::JobEnvironment;
///
/// # fn main() -> Result<(), stratum_node_sdk::env::EnvError> {
/// let owner = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
/// let pod = format!("/pods/{owner}/");
/// let secret = "ab".repeat(32);
/// let installation = "01".repeat(16);
/// let lookup = |name: &str| match name {
///     "STRATUM_LEASE_SECRET" => Some(secret.clone()),
///     "STRATUM_LEASE_DEADLINE" => Some("1800000000".to_owned()),
///     "STRATUM_POD" => Some(pod.clone()),
///     "STRATUM_INSTALLATION" => Some(installation.clone()),
///     "STRATUM_PERIOD" => Some("7".to_owned()),
///     _ => None,
/// };
/// let env = JobEnvironment::from_lookup(lookup)?;
/// assert_eq!(env.period(), 7);
/// assert_eq!(env.period_bounds(), None);
/// assert!(!format!("{env:?}").contains(&"ab".repeat(32)));
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct JobEnvironment {
    secret: LeaseSecret,
    deadline: UnixTime,
    pod: PodPath,
    owner: DidNostr,
    installation: InstallationId,
    period: u64,
    period_bounds: Option<PeriodBounds>,
}

impl JobEnvironment {
    /// Reads the process environment.
    ///
    /// # Errors
    ///
    /// [`EnvError`] naming the first variable that is missing or malformed.
    pub fn from_process() -> Result<Self, EnvError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Reads the environment through `lookup`, which returns a variable's
    /// value or `None` when it is unset.
    ///
    /// # Errors
    ///
    /// [`EnvError`] naming the first variable that is missing or malformed,
    /// or the two period bounds when only one is set or they are out of
    /// order. An error never carries a value.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, EnvError> {
        let required = |name: &'static str| {
            lookup(name).ok_or(EnvError {
                name,
                problem: Problem::Missing,
            })
        };
        let malformed = |name: &'static str| EnvError {
            name,
            problem: Problem::Malformed,
        };

        let secret = {
            let text = zeroize::Zeroizing::new(required(LEASE_SECRET_ENV)?);
            LeaseSecret::from_hex(&text).map_err(|_| malformed(LEASE_SECRET_ENV))?
        };
        let deadline = UnixTime::from_secs(
            parse_decimal(&required(LEASE_DEADLINE_ENV)?)
                .ok_or_else(|| malformed(LEASE_DEADLINE_ENV))?,
        );
        let pod = PodPath::parse(&required(POD_ENV)?).map_err(|_| malformed(POD_ENV))?;
        let owner = pod.owner();
        if pod != PodPath::pod_root(&owner) {
            return Err(malformed(POD_ENV));
        }
        let installation = required(INSTALLATION_ENV)?
            .parse::<InstallationId>()
            .map_err(|_| malformed(INSTALLATION_ENV))?;
        let period = parse_decimal(&required(PERIOD_ENV)?).ok_or_else(|| malformed(PERIOD_ENV))?;
        let bound = |name: &'static str| -> Result<Option<UnixTime>, EnvError> {
            lookup(name)
                .map(|text| {
                    parse_decimal(&text)
                        .map(UnixTime::from_secs)
                        .ok_or_else(|| malformed(name))
                })
                .transpose()
        };
        let period_bounds = match (bound(PERIOD_START_ENV)?, bound(PERIOD_END_ENV)?) {
            (None, None) => None,
            (Some(start), Some(end)) if start < end => Some(PeriodBounds { start, end }),
            (Some(_), Some(_)) => {
                return Err(EnvError {
                    name: PERIOD_END_ENV,
                    problem: Problem::BoundsOutOfOrder,
                })
            }
            (Some(_), None) => {
                return Err(EnvError {
                    name: PERIOD_END_ENV,
                    problem: Problem::Missing,
                })
            }
            (None, Some(_)) => {
                return Err(EnvError {
                    name: PERIOD_START_ENV,
                    problem: Problem::Missing,
                })
            }
        };
        Ok(Self {
            secret,
            deadline,
            pod,
            owner,
            installation,
            period,
            period_bounds,
        })
    }

    /// The lease secret.
    pub fn secret(&self) -> &LeaseSecret {
        &self.secret
    }

    /// A copy of this environment presenting `secret` instead, for a probe
    /// that presents a wrong one.
    #[must_use]
    pub fn with_secret(&self, secret: LeaseSecret) -> Self {
        Self {
            secret,
            deadline: self.deadline,
            pod: self.pod.clone(),
            owner: self.owner,
            installation: self.installation,
            period: self.period,
            period_bounds: self.period_bounds,
        }
    }

    /// The lease deadline, from the controller's clock.
    pub fn deadline(&self) -> UnixTime {
        self.deadline
    }

    /// The owner's pod root path, `/pods/<owner hex>/`.
    pub fn pod(&self) -> &PodPath {
        &self.pod
    }

    /// The pod's owner.
    pub fn owner(&self) -> &DidNostr {
        &self.owner
    }

    /// The installation.
    pub fn installation(&self) -> InstallationId {
        self.installation
    }

    /// The period number.
    pub fn period(&self) -> u64 {
        self.period
    }

    /// The period's bounds, for a scheduled installation; `None` for a
    /// manual-only one.
    pub fn period_bounds(&self) -> Option<PeriodBounds> {
        self.period_bounds
    }
}

/// A decimal `u64` with no sign, no leading zero (except `0` itself) and no
/// surrounding space.
fn parse_decimal(text: &str) -> Option<u64> {
    let canonical = !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    canonical.then(|| text.parse().ok()).flatten()
}

/// Why a variable was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Problem {
    /// The variable is unset (or, for a period bound, set without the other).
    Missing,
    /// The value does not parse.
    Malformed,
    /// `STRATUM_PERIOD_START` is not before `STRATUM_PERIOD_END`.
    BoundsOutOfOrder,
}

/// A variable of the job's environment is missing or malformed. It names
/// the variable and never carries its value.
///
/// # Examples
///
/// ```
/// use stratum_node_sdk::env::{JobEnvironment, Problem};
///
/// let err = JobEnvironment::from_lookup(|_| None).unwrap_err();
/// assert_eq!(err.name(), "STRATUM_LEASE_SECRET");
/// assert_eq!(err.problem(), Problem::Missing);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub struct EnvError {
    name: &'static str,
    problem: Problem,
}

impl EnvError {
    /// The variable's name.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// What is wrong with it.
    pub fn problem(&self) -> Problem {
        self.problem
    }
}

impl fmt::Display for EnvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what = match self.problem {
            Problem::Missing => "is not set",
            Problem::Malformed => "is malformed",
            Problem::BoundsOutOfOrder => "is not after STRATUM_PERIOD_START",
        };
        write!(f, "{} {what}", self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

    fn base(name: &str) -> Option<String> {
        match name {
            "STRATUM_LEASE_SECRET" => Some("cd".repeat(32)),
            "STRATUM_LEASE_DEADLINE" => Some("1800000000".to_owned()),
            "STRATUM_POD" => Some(format!("/pods/{OWNER}/")),
            "STRATUM_INSTALLATION" => Some("0a".repeat(16)),
            "STRATUM_PERIOD" => Some("12".to_owned()),
            _ => None,
        }
    }

    fn with(name: &'static str, value: Option<&'static str>) -> impl Fn(&str) -> Option<String> {
        move |n: &str| {
            if n == name {
                value.map(str::to_owned)
            } else {
                base(n)
            }
        }
    }

    #[test]
    fn reads_the_five_names_and_both_bounds() {
        let env = JobEnvironment::from_lookup(|n| match n {
            "STRATUM_PERIOD_START" => Some("1799999700".to_owned()),
            "STRATUM_PERIOD_END" => Some("1800000000".to_owned()),
            other => base(other),
        })
        .expect("environment");
        assert_eq!(env.deadline(), UnixTime::from_secs(1_800_000_000));
        assert_eq!(env.owner().to_hex(), OWNER);
        assert_eq!(env.installation().to_string(), "0a".repeat(16));
        assert_eq!(env.period(), 12);
        assert_eq!(
            env.period_bounds(),
            Some(PeriodBounds {
                start: UnixTime::from_secs(1_799_999_700),
                end: UnixTime::from_secs(1_800_000_000),
            })
        );
        assert_eq!(env.secret().expose_hex().as_str(), "cd".repeat(32));
    }

    #[test]
    fn e3b_30_a_malformed_secret_is_named_and_never_echoed() {
        let err = JobEnvironment::from_lookup(with("STRATUM_LEASE_SECRET", Some("CANARYCANARY")))
            .expect_err("refused");
        assert_eq!(err.name(), "STRATUM_LEASE_SECRET");
        assert!(!format!("{err} {err:?}").contains("CANARY"));
        let env = JobEnvironment::from_lookup(base).expect("environment");
        let shown = format!("{env:?}");
        assert!(!shown.contains(&"cd".repeat(32)), "{shown}");
        assert!(shown.contains("LeaseSecret(<redacted>)"), "{shown}");
    }

    #[test]
    fn refuses_each_malformed_value() {
        for (name, value) in [
            ("STRATUM_LEASE_DEADLINE", "-1"),
            ("STRATUM_LEASE_DEADLINE", "01"),
            ("STRATUM_POD", "https://pod.example/pods/x/"),
            (
                "STRATUM_POD",
                "/pods/79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798/reports/",
            ),
            ("STRATUM_INSTALLATION", "0A0A"),
            ("STRATUM_PERIOD", " 3"),
        ] {
            let err = JobEnvironment::from_lookup(with(name, Some(value))).expect_err(value);
            assert_eq!(
                (err.name(), err.problem()),
                (name, Problem::Malformed),
                "{value}"
            );
        }
        for name in [
            "STRATUM_LEASE_DEADLINE",
            "STRATUM_POD",
            "STRATUM_INSTALLATION",
            "STRATUM_PERIOD",
        ] {
            let err = JobEnvironment::from_lookup(with(name, None)).expect_err(name);
            assert_eq!((err.name(), err.problem()), (name, Problem::Missing));
        }
    }

    #[test]
    fn period_bounds_come_in_pairs_and_in_order() {
        let one = JobEnvironment::from_lookup(|n| match n {
            "STRATUM_PERIOD_START" => Some("5".to_owned()),
            other => base(other),
        })
        .expect_err("one bound");
        assert_eq!(one.name(), "STRATUM_PERIOD_END");
        let reversed = JobEnvironment::from_lookup(|n| match n {
            "STRATUM_PERIOD_START" | "STRATUM_PERIOD_END" => Some("9".to_owned()),
            other => base(other),
        })
        .expect_err("empty period");
        assert_eq!(reversed.problem(), Problem::BoundsOutOfOrder);
    }
}
