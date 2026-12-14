//! The two halves of a claim that a front end on another machine needs:
//! checking a challenge the node issued against the change list it was
//! issued for, and signing the claim request for a URL the caller names.
//!
//! `stratum setup` does both in one process, against the node it can reach.
//! A split claim does not: the machine that reaches the node holds the
//! bootstrap token and asks for the challenge, and the machine that holds
//! the operator key signs. The signer cannot ask the node what it would
//! derive, so [`claim_check`] re-derives the initial configuration from the
//! change list with this client's own seed, exactly as `setup` does, and
//! compares the hash the claim body binds. A host that built the challenge
//! from another version, or changed a value the change list does not show,
//! is refused before anything is signed.
//!
//! Nothing here is a new wire format. The claim body is
//! [`ClaimBody`], the signature is the NIP-98 request signature every other
//! command makes, and the body check is [`ClaimBody::check`].

use std::fmt;

use stratum_node_config::Change;
use stratum_node_core::{ClaimBody, DidNostr, Sha256Digest, UnixTime};

use crate::client;
use crate::error::CliError;
use crate::session::{Session, CLAIM};
use crate::setup::derive_initial;
use crate::url::LoopbackUrl;

/// Why [`claim_check`] refused a claim body. Nothing was signed.
///
/// The enum is `#[non_exhaustive]`: match it with a wildcard arm.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ClaimRefusal {
    /// The text is not a claim body of the supported version.
    NotAClaimBody,
    /// The claim has expired: `now` is at or after its expiry.
    Expired {
        /// The first second at which the claim is no longer accepted.
        expires_at: UnixTime,
        /// The time it was checked against.
        now: UnixTime,
    },
    /// The claim names another node than the one expected.
    WrongNode {
        /// The node the operator expects.
        expected: DidNostr,
        /// The node the claim body names.
        actual: DidNostr,
    },
    /// The claim names another claimant than this key.
    WrongClaimant {
        /// This key's DID.
        expected: DidNostr,
        /// The claimant the claim body names.
        actual: DidNostr,
    },
    /// The claim is not based on the seed revision, so it is not a first
    /// claim and the change list cannot account for its configuration.
    BaseRevision {
        /// The revision the claim body is based on.
        base_revision: u64,
    },
    /// The change list does not derive a valid initial configuration.
    InvalidChanges {
        /// What is wrong, one entry per problem.
        details: Vec<String>,
    },
    /// The claim binds a configuration other than the one the change list
    /// derives with this client's own seed.
    ConfigHashDiffers {
        /// The SHA-256 of the configuration this client derived.
        derived: Sha256Digest,
        /// The SHA-256 the claim body binds.
        claimed: Sha256Digest,
    },
    /// The system clock is before 1970, so expiry cannot be judged.
    ClockUnavailable,
}

impl fmt::Display for ClaimRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAClaimBody => f.write_str("the claim body is not acceptable"),
            Self::Expired { expires_at, now } => {
                write!(f, "claim expired at {expires_at} (now {now})")
            }
            Self::WrongNode { expected, actual } => {
                write!(
                    f,
                    "the claim body is for node {actual}, not the expected {expected}"
                )
            }
            Self::WrongClaimant { expected, actual } => {
                write!(
                    f,
                    "the claim body names claimant {actual}, but this key is {expected}"
                )
            }
            Self::BaseRevision { base_revision } => write!(
                f,
                "the claim body is based on revision {base_revision}, not the seed revision 0"
            ),
            Self::InvalidChanges { details } => write!(
                f,
                "the change list does not give a valid initial configuration: {}",
                details.join("; ")
            ),
            Self::ConfigHashDiffers { derived, claimed } => write!(
                f,
                "the claim body binds configuration {claimed}, but the change list gives {derived} \
                 with this client's own seed; the host and this client may be built on different \
                 versions; nothing was signed"
            ),
            Self::ClockUnavailable => f.write_str("the system clock is before 1970"),
        }
    }
}

impl std::error::Error for ClaimRefusal {}

impl From<ClaimRefusal> for CliError {
    fn from(refusal: ClaimRefusal) -> Self {
        CliError::Refused(refusal.to_string())
    }
}

/// A claim body that passed [`claim_check`], with what the operator is
/// asked to approve.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CheckedClaim {
    /// The claim body, exactly as issued. These are the bytes to sign.
    pub body: ClaimBody,
    /// The initial configuration text this client derived, whose SHA-256
    /// the claim binds.
    pub config_text: String,
    /// The difference between the seed configuration and `config_text`.
    pub diff: String,
}

/// Checks a claim body against the change list it was issued for, with the
/// system clock.
///
/// See [`claim_check_at`] for the checks and for a form that takes the time.
///
/// # Errors
///
/// A [`ClaimRefusal`] naming the first check that failed;
/// [`ClaimRefusal::ClockUnavailable`] when the clock is unreadable.
pub fn claim_check(
    claim_body: &str,
    expected_node: &DidNostr,
    claimant: &DidNostr,
    changes: &[Change],
) -> Result<CheckedClaim, ClaimRefusal> {
    let now = client::now().map_err(|_| ClaimRefusal::ClockUnavailable)?;
    claim_check_at(claim_body, expected_node, claimant, changes, now)
}

/// Checks a claim body against the change list it was issued for, at `now`.
///
/// In order: the text is a claim body; [`ClaimBody::check`] (not expired,
/// for `expected_node`, for `claimant`); the base revision is the seed
/// revision; the initial configuration is re-derived from `changes` with
/// this client's own `stratum-node-config` seed, as `stratum setup` does,
/// and must be valid; and the body's `config_sha256` must be the SHA-256 of
/// that derivation. Nothing is sent and nothing is signed.
///
/// # Errors
///
/// A [`ClaimRefusal`] naming the first check that failed.
///
/// # Examples
///
/// ```
/// use stratum_node_config::schema;
/// use stratum_node_core::{
///     ChallengeId, ClaimBody, ClaimFields, NostrSecretKey, Revision, Sha256Digest, UnixTime,
/// };
/// use stratum_node_cli::{claim_check_at, ClaimRefusal};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let node = NostrSecretKey::from_hex(&"06".repeat(32))?.public();
/// let operator = NostrSecretKey::from_hex(&"07".repeat(32))?.public();
/// let body = ClaimBody::new(ClaimFields {
///     nonce: ChallengeId::from_bytes([9; 16]),
///     node,
///     claimant: operator,
///     expires_at: UnixTime::from_secs(1_700_000_300),
///     base_revision: Revision::new(0),
///     // The seed configuration, as a claim with an empty change list binds it.
///     config_sha256: Sha256Digest::of(schema().seed_text().as_bytes()),
/// });
/// let text = std::str::from_utf8(body.as_bytes())?;
/// let now = UnixTime::from_secs(1_700_000_000);
/// let checked = claim_check_at(text, &node, &operator, &[], now)?;
/// assert_eq!(checked.body.node(), node);
/// // Another node than the one the operator expects is refused.
/// let other = NostrSecretKey::from_hex(&"08".repeat(32))?.public();
/// assert!(matches!(
///     claim_check_at(text, &other, &operator, &[], now),
///     Err(ClaimRefusal::WrongNode { .. })
/// ));
/// # Ok(())
/// # }
/// ```
pub fn claim_check_at(
    claim_body: &str,
    expected_node: &DidNostr,
    claimant: &DidNostr,
    changes: &[Change],
    now: UnixTime,
) -> Result<CheckedClaim, ClaimRefusal> {
    let body = ClaimBody::parse(claim_body.as_bytes()).map_err(|_| ClaimRefusal::NotAClaimBody)?;
    if let Err(err) = body.check(now, expected_node, claimant) {
        return Err(match err {
            stratum_node_core::CheckClaimError::Expired { expires_at, now } => {
                ClaimRefusal::Expired { expires_at, now }
            }
            stratum_node_core::CheckClaimError::NodeMismatch => ClaimRefusal::WrongNode {
                expected: *expected_node,
                actual: body.node(),
            },
            stratum_node_core::CheckClaimError::ClaimantMismatch => ClaimRefusal::WrongClaimant {
                expected: *claimant,
                actual: body.claimant(),
            },
            _ => ClaimRefusal::NotAClaimBody,
        });
    }
    if body.base_revision().get() != 0 {
        return Err(ClaimRefusal::BaseRevision {
            base_revision: body.base_revision().get(),
        });
    }
    let (derived, _raw) = derive_initial(changes).map_err(|err| ClaimRefusal::InvalidChanges {
        details: vec![err.to_string()],
    })?;
    if !derived.errors.is_empty() {
        return Err(ClaimRefusal::InvalidChanges {
            details: derived
                .errors
                .iter()
                .map(|entry| match &entry.path {
                    Some(path) => format!("{path}: {}", entry.message),
                    None => entry.message.clone(),
                })
                .collect(),
        });
    }
    let derived_hash = Sha256Digest::of(derived.text.as_bytes());
    if body.config_sha256() != derived_hash {
        return Err(ClaimRefusal::ConfigHashDiffers {
            derived: derived_hash,
            claimed: body.config_sha256(),
        });
    }
    Ok(CheckedClaim {
        body,
        config_text: derived.text,
        diff: derived.diff,
    })
}

impl Session {
    /// Signs a claim request for `url` and returns the `Authorization`
    /// header value (a NIP-98 event, usable once, valid for the node's 60
    /// second signature window).
    ///
    /// The URL is the one given, not this session's: a host that reaches the
    /// node through its own address names that address, and the signature is
    /// bound to it. To keep this from being a signer for any route, `url`
    /// must be a canonical loopback `http://` URL whose path is exactly
    /// `/api/v1/bootstrap/claim`, and `body` must name this key as its
    /// claimant. The method is `POST` and the signed body is
    /// [`ClaimBody::as_bytes`], byte for byte.
    ///
    /// This does not check the body against a change list: call
    /// [`claim_check`] first, and sign only what it returned.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a URL that is not the canonical claim URL,
    /// [`CliError::Refused`] when the body names another claimant, and key
    /// and clock errors.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use stratum_node_cli::{Output, OutputFormat, Session};
    /// use stratum_node_core::{
    ///     ChallengeId, ClaimBody, ClaimFields, NostrSecretKey, Revision, Sha256Digest, UnixTime,
    /// };
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let session = Session::new(
    ///     "http://127.0.0.1:7460".parse()?,
    ///     Some("operator.nsec".into()),
    ///     Output::new(OutputFormat::Human),
    /// );
    /// // In practice the body is the one `claim_check` returned.
    /// let node = NostrSecretKey::from_hex(&"06".repeat(32))?.public();
    /// let operator = stratum_node_cli::load_key_file(std::path::Path::new("operator.nsec"))?.public();
    /// let body = ClaimBody::new(ClaimFields {
    ///     nonce: ChallengeId::from_bytes([9; 16]),
    ///     node,
    ///     claimant: operator,
    ///     expires_at: UnixTime::from_secs(1_700_000_300),
    ///     base_revision: Revision::new(0),
    ///     config_sha256: Sha256Digest::of(b"seed"),
    /// });
    /// // Signs the host's own forward, not the session's URL.
    /// let authorization =
    ///     session.claim_sign("http://127.0.0.1:7460/api/v1/bootstrap/claim", &body)?;
    /// # let _ = authorization;
    /// # Ok(())
    /// # }
    /// ```
    pub fn claim_sign(&self, url: &str, body: &ClaimBody) -> Result<String, CliError> {
        let not_claim_url = || {
            CliError::Usage(format!(
                "claim_sign signs only the claim route: the url must be a canonical loopback \
                 http url ending in {CLAIM}"
            ))
        };
        let parsed: LoopbackUrl = url.parse().map_err(|_| not_claim_url())?;
        if parsed.path() != CLAIM || parsed.to_url_string() != url {
            return Err(not_claim_url());
        }
        let key = self.key()?;
        if body.claimant() != key.public() {
            return Err(CliError::Refused(format!(
                "the claim body names claimant {}, but this key is {}",
                body.claimant(),
                key.public()
            )));
        }
        client::sign(&key, "POST", url, Some(body.as_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use stratum_node_core::{
        verify_request, ChallengeId, ClaimFields, ExpectedRequest, NostrSecretKey, RequestPolicy,
        Revision,
    };

    use super::*;
    use crate::output::{Output, OutputFormat};

    const NOW: u64 = 1_700_000_000;

    fn node() -> DidNostr {
        NostrSecretKey::from_hex(&"06".repeat(32))
            .expect("key")
            .public()
    }

    fn operator_key() -> NostrSecretKey {
        NostrSecretKey::from_hex(&"07".repeat(32)).expect("key")
    }

    fn change(path: &str, value: &str) -> Vec<Change> {
        crate::changes::parse_changes(&[format!("{path}={value}")]).expect("change")
    }

    fn body_for(changes: &[Change], mutate: impl FnOnce(&mut ClaimFields)) -> ClaimBody {
        let (derived, _raw) = derive_initial(changes).expect("derive");
        let mut fields = ClaimFields {
            nonce: ChallengeId::from_bytes([9; 16]),
            node: node(),
            claimant: operator_key().public(),
            expires_at: UnixTime::from_secs(NOW + 300),
            base_revision: Revision::new(0),
            config_sha256: Sha256Digest::of(derived.text.as_bytes()),
        };
        mutate(&mut fields);
        ClaimBody::new(fields)
    }

    fn text(body: &ClaimBody) -> &str {
        std::str::from_utf8(body.as_bytes()).expect("utf8")
    }

    fn check(body: &ClaimBody, changes: &[Change]) -> Result<CheckedClaim, ClaimRefusal> {
        claim_check_at(
            text(body),
            &node(),
            &operator_key().public(),
            changes,
            UnixTime::from_secs(NOW),
        )
    }

    #[test]
    fn a_body_for_the_change_list_is_accepted_with_its_diff() {
        let changes = change("node.name", "ward-9");
        let body = body_for(&changes, |_| {});
        let checked = check(&body, &changes).expect("accepted");
        assert_eq!(checked.body.as_bytes(), body.as_bytes());
        assert!(
            checked.config_text.contains("ward-9"),
            "{}",
            checked.config_text
        );
        assert!(checked.diff.contains("ward-9"), "{}", checked.diff);
        assert_eq!(
            checked.body.config_sha256(),
            Sha256Digest::of(checked.config_text.as_bytes())
        );
    }

    #[test]
    fn a_body_for_another_node_is_refused() {
        let other = NostrSecretKey::from_hex(&"08".repeat(32))
            .expect("key")
            .public();
        let body = body_for(&[], |f| f.node = other);
        assert_eq!(
            check(&body, &[]).expect_err("refused"),
            ClaimRefusal::WrongNode {
                expected: node(),
                actual: other
            }
        );
    }

    #[test]
    fn a_body_for_another_claimant_is_refused() {
        let other = NostrSecretKey::from_hex(&"08".repeat(32))
            .expect("key")
            .public();
        let body = body_for(&[], |f| f.claimant = other);
        assert_eq!(
            check(&body, &[]).expect_err("refused"),
            ClaimRefusal::WrongClaimant {
                expected: operator_key().public(),
                actual: other
            }
        );
    }

    #[test]
    fn an_expired_body_is_refused_at_and_after_its_expiry() {
        let body = body_for(&[], |f| f.expires_at = UnixTime::from_secs(NOW));
        assert_eq!(
            check(&body, &[]).expect_err("refused"),
            ClaimRefusal::Expired {
                expires_at: UnixTime::from_secs(NOW),
                now: UnixTime::from_secs(NOW)
            }
        );
    }

    #[test]
    fn a_hash_other_than_the_derivation_is_refused_naming_versions() {
        // The host changed a value the change list does not show.
        let shown = change("node.name", "ward-9");
        let body = body_for(&change("node.name", "ward-10"), |_| {});
        let refusal = check(&body, &shown).expect_err("refused");
        assert!(
            matches!(refusal, ClaimRefusal::ConfigHashDiffers { .. }),
            "{refusal:?}"
        );
        assert!(
            refusal
                .to_string()
                .contains("may be built on different versions"),
            "{refusal}"
        );
        // And a body for the seed, checked against a non-empty change list.
        let body = body_for(&[], |_| {});
        assert!(matches!(
            check(&body, &shown).expect_err("refused"),
            ClaimRefusal::ConfigHashDiffers { .. }
        ));
    }

    #[test]
    fn a_body_that_is_not_the_seed_revision_is_refused() {
        let body = body_for(&[], |f| f.base_revision = Revision::new(3));
        assert_eq!(
            check(&body, &[]).expect_err("refused"),
            ClaimRefusal::BaseRevision { base_revision: 3 }
        );
    }

    #[test]
    fn a_change_list_that_derives_nothing_valid_is_refused() {
        let invalid = change("node.name", "");
        let body = body_for(&[], |_| {});
        assert!(matches!(
            check(&body, &invalid).expect_err("refused"),
            ClaimRefusal::InvalidChanges { .. }
        ));
        assert_eq!(
            claim_check_at(
                "{}",
                &node(),
                &operator_key().public(),
                &[],
                UnixTime::from_secs(NOW)
            )
            .expect_err("refused"),
            ClaimRefusal::NotAClaimBody
        );
    }

    #[test]
    fn a_refusal_becomes_a_refused_error_with_the_same_words() {
        let refusal = ClaimRefusal::BaseRevision { base_revision: 3 };
        let text = refusal.to_string();
        assert!(matches!(CliError::from(refusal), CliError::Refused(m) if m == text));
    }

    fn session(dir: &tempfile::TempDir) -> (Session, NostrSecretKey) {
        let path = dir.path().join("operator.nsec");
        let key = crate::key::generate_key_file(&path).expect("key file");
        let session = Session::new(
            "http://127.0.0.1:9".parse().expect("url"),
            Some(path),
            Output::new(OutputFormat::Human),
        );
        (session, key)
    }

    fn body_naming(claimant: DidNostr) -> ClaimBody {
        body_for(&[], |f| f.claimant = claimant)
    }

    fn verifies(authorization: &str, url: &str, body: &ClaimBody) -> bool {
        verify_request(
            authorization,
            &ExpectedRequest::new("POST", url, Some(body.as_bytes())),
            client::now().expect("now"),
            &RequestPolicy::default(),
        )
        .is_ok()
    }

    #[test]
    fn claim_sign_signs_exactly_the_url_it_is_given() {
        let dir = tempfile::tempdir().expect("dir");
        let (session, key) = session(&dir);
        let body = body_naming(key.public());
        // A port other than the session's own: the forward the host named.
        let url = "http://127.0.0.1:7460/api/v1/bootstrap/claim";
        let authorization = session.claim_sign(url, &body).expect("signed");
        assert!(
            verifies(&authorization, url, &body),
            "verifies for the given url"
        );
        assert!(
            !verifies(
                &authorization,
                "http://127.0.0.1:9/api/v1/bootstrap/claim",
                &body
            ),
            "not for the session's own url"
        );
        let other = body_naming(key.public());
        let other = ClaimBody::new(ClaimFields {
            nonce: ChallengeId::from_bytes([1; 16]),
            ..*other.fields()
        });
        assert!(
            !verifies(&authorization, url, &other),
            "not for another body"
        );
    }

    #[test]
    fn claim_sign_refuses_other_routes_and_other_claimants() {
        let dir = tempfile::tempdir().expect("dir");
        let (session, key) = session(&dir);
        let body = body_naming(key.public());
        for url in [
            "http://127.0.0.1:7460",
            "http://127.0.0.1:7460/api/v1/config/apply",
            "http://127.0.0.1:7460/api/v1/bootstrap/claim/",
            "http://127.0.0.1:7460/api/v1/bootstrap/claim?x=1",
            "https://stratum.example/api/v1/bootstrap/claim",
            "http://192.0.2.7:7460/api/v1/bootstrap/claim",
        ] {
            assert!(
                matches!(session.claim_sign(url, &body), Err(CliError::Usage(_))),
                "{url}"
            );
        }
        let stranger = NostrSecretKey::from_hex(&"08".repeat(32))
            .expect("key")
            .public();
        assert!(matches!(
            session.claim_sign(
                "http://127.0.0.1:7460/api/v1/bootstrap/claim",
                &body_naming(stranger)
            ),
            Err(CliError::Refused(_))
        ));
    }
}
