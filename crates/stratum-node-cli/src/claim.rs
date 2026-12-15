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

use stratum_node_config::exchange::initial_config_sha256;
use stratum_node_config::Change;
use stratum_node_core::{ClaimBody, DidNostr, Sha256Digest, UnixTime};

use crate::client;
use crate::error::CliError;
use crate::output::sanitize;
use crate::session::{preview_lines, validation_line};
use crate::session::{Session, CLAIM};
use crate::setup::{derive_initial, SEED_REVISION};
use crate::url::LoopbackUrl;
use crate::wire::PreviewResponse;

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
    /// The body failed a check this client version does not know by name.
    /// Nothing was signed. The text is `stratum-node-core`'s own.
    UnrecognisedCheck {
        /// The reason, as `stratum-node-core` states it.
        reason: String,
    },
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
            Self::UnrecognisedCheck { reason } => write!(
                f,
                "the claim body failed a check this client does not recognise ({}); the host and \
                 this client may be built on different versions; nothing was signed",
                sanitize(reason)
            ),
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
///
/// The fields are private and the only constructors are [`claim_check`] and
/// [`claim_check_at`], so a value of this type is proof that a body was
/// checked; [`Session::claim_sign`] takes it and nothing else. Neither
/// building one nor replacing its body compiles outside this crate:
///
/// ```compile_fail
/// use stratum_node_cli::CheckedClaim;
/// use stratum_node_core::ClaimBody;
/// fn replace(mut checked: CheckedClaim, other: ClaimBody) {
///     checked.body = other;
/// }
/// ```
///
/// ```compile_fail
/// use stratum_node_cli::CheckedClaim;
/// use stratum_node_core::ClaimBody;
/// fn forge(body: ClaimBody) -> CheckedClaim {
///     CheckedClaim { body, config_text: String::new(), diff: String::new() }
/// }
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CheckedClaim {
    body: ClaimBody,
    preview: PreviewResponse,
    trailing_whitespace: bool,
}

impl CheckedClaim {
    /// The claim body, exactly as issued. These are the bytes that are signed.
    pub fn body(&self) -> &ClaimBody {
        &self.body
    }

    /// The initial configuration text this client derived, whose SHA-256 the
    /// claim binds.
    ///
    /// This is data derived from what the host's change list said and is not
    /// sanitised: do not write it to a terminal as it is. Use
    /// [`display_lines`](Self::display_lines) for that.
    pub fn config_text(&self) -> &str {
        &self.preview.text
    }

    /// The difference between the seed configuration and
    /// [`config_text`](Self::config_text).
    ///
    /// Not sanitised, as for [`config_text`](Self::config_text).
    pub fn diff(&self) -> &str {
        &self.preview.diff
    }

    /// The lines to show the operator before signing: the diff and the
    /// changes, with escape sequences and bidirectional controls written as
    /// escapes, exactly as `stratum setup` shows them.
    pub fn display_lines(&self) -> Vec<String> {
        preview_lines(&self.preview)
    }

    /// Whether the claim body text ended in whitespace. The node compares
    /// the exact bytes it issued, so a trailing newline added by an editor
    /// makes the signature fail there; a front end should warn, as
    /// `stratum sign-challenge` does.
    pub fn trailing_whitespace(&self) -> bool {
        self.trailing_whitespace
    }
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
/// assert_eq!(checked.body().node(), node);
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
            other => ClaimRefusal::UnrecognisedCheck {
                reason: other.to_string(),
            },
        });
    }
    if body.base_revision().get() != SEED_REVISION {
        return Err(ClaimRefusal::BaseRevision {
            base_revision: body.base_revision().get(),
        });
    }
    let (derived, _raw) = derive_initial(changes).map_err(|err| ClaimRefusal::InvalidChanges {
        details: vec![sanitize(&err.to_string())],
    })?;
    if !derived.errors.is_empty() {
        return Err(ClaimRefusal::InvalidChanges {
            details: derived.errors.iter().map(validation_line).collect(),
        });
    }
    // The hash is the one derivation the host half of a split claim also calls
    // (`stratum_node_config::exchange::initial_config_sha256`), so the two halves
    // cannot disagree about what a change list derives. `derive_initial` above
    // stays for what is shown, and for its validation errors.
    let derived_hash =
        initial_config_sha256(changes).map_err(|err| ClaimRefusal::InvalidChanges {
            details: vec![sanitize(&err.to_string())],
        })?;
    if body.config_sha256() != derived_hash {
        return Err(ClaimRefusal::ConfigHashDiffers {
            derived: derived_hash,
            claimed: body.config_sha256(),
        });
    }
    Ok(CheckedClaim {
        body,
        preview: derived,
        trailing_whitespace: claim_body
            .as_bytes()
            .last()
            .is_some_and(u8::is_ascii_whitespace),
    })
}

impl Session {
    /// Signs a claim request for `url` and returns the `Authorization`
    /// header value (a NIP-98 event, usable once, valid for the node's 60
    /// second signature window).
    ///
    /// It takes a [`CheckedClaim`], which only [`claim_check`] and
    /// [`claim_check_at`] can make, so a body that was not checked against
    /// the change list cannot be signed. The URL is the one given, not this
    /// session's: a host that reaches the node through its own address names
    /// that address, and the signature is bound to it. To keep this from
    /// being a signer for any route, `url` must be a canonical loopback
    /// `http://` URL whose path is exactly `/api/v1/bootstrap/claim`, and the
    /// claim must name this key as its claimant. The method is `POST` and the
    /// signed body is the claim body's bytes, byte for byte.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a URL that is not the canonical claim URL,
    /// [`CliError::Refused`] when the claim names another claimant, and key
    /// and clock errors.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use stratum_node_cli::{claim_check, load_key_file, Output, OutputFormat, Session};
    /// use stratum_node_core::NostrSecretKey;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let key_file = std::path::Path::new("operator.nsec");
    /// let session = Session::new(
    ///     "http://127.0.0.1:7460".parse()?,
    ///     Some(key_file.into()),
    ///     Output::new(OutputFormat::Human),
    /// );
    /// let operator = load_key_file(key_file)?.public();
    /// let node = NostrSecretKey::from_hex(&"06".repeat(32))?.public();
    /// // The claim body the host issued, and the change list it was issued for.
    /// let issued = std::fs::read_to_string("claim-body.json")?;
    /// let checked = claim_check(&issued, &node, &operator, &[])?;
    /// // Signs the host's own forward, not the session's URL.
    /// let authorization =
    ///     session.claim_sign("http://127.0.0.1:7460/api/v1/bootstrap/claim", &checked)?;
    /// # let _ = authorization;
    /// # Ok(())
    /// # }
    /// ```
    pub fn claim_sign(&self, url: &str, claim: &CheckedClaim) -> Result<String, CliError> {
        let body = claim.body();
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
        assert_eq!(checked.body().as_bytes(), body.as_bytes());
        assert!(
            checked.config_text().contains("ward-9"),
            "{}",
            checked.config_text()
        );
        assert!(checked.diff().contains("ward-9"), "{}", checked.diff());
        assert_eq!(
            checked.body().config_sha256(),
            Sha256Digest::of(checked.config_text().as_bytes())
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

    /// A checked claim whose claimant is `claimant`, checked as that claimant.
    fn checked_for(claimant: DidNostr) -> CheckedClaim {
        let body = body_naming(claimant);
        claim_check_at(
            text(&body),
            &node(),
            &claimant,
            &[],
            UnixTime::from_secs(NOW),
        )
        .expect("accepted")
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
        let checked = checked_for(key.public());
        let body = checked.body().clone();
        // A port other than the session's own: the forward the host named.
        let url = "http://127.0.0.1:7460/api/v1/bootstrap/claim";
        let authorization = session.claim_sign(url, &checked).expect("signed");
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
        let other = ClaimBody::new(ClaimFields {
            nonce: ChallengeId::from_bytes([1; 16]),
            ..*body.fields()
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
        let checked = checked_for(key.public());
        for url in [
            "http://127.0.0.1:7460",
            "http://127.0.0.1:7460/api/v1/config/apply",
            "http://127.0.0.1:7460/api/v1/bootstrap/claim/",
            "http://127.0.0.1:7460/api/v1/bootstrap/claim?x=1",
            "https://stratum.example/api/v1/bootstrap/claim",
            "http://192.0.2.7:7460/api/v1/bootstrap/claim",
        ] {
            assert!(
                matches!(session.claim_sign(url, &checked), Err(CliError::Usage(_))),
                "{url}"
            );
        }
        let stranger = NostrSecretKey::from_hex(&"08".repeat(32))
            .expect("key")
            .public();
        assert!(matches!(
            session.claim_sign(
                "http://127.0.0.1:7460/api/v1/bootstrap/claim",
                &checked_for(stranger)
            ),
            Err(CliError::Refused(_))
        ));
    }

    #[test]
    fn host_text_in_a_refusal_or_a_display_is_written_as_escapes() {
        // Two changes for one path make the config crate's duplicate-path
        // message, which prints the path as it is.
        let hostile = "node.name\u{1b}[2J\u{202e}";
        let changes = [Change::new(hostile, "a"), Change::new(hostile, "b")];
        let refusal = check(&body_for(&[], |_| {}), &changes).expect_err("refused");
        let shown = refusal.to_string();
        assert!(
            matches!(refusal, ClaimRefusal::InvalidChanges { .. }),
            "{shown}"
        );
        assert!(
            !shown.contains('\u{1b}') && !shown.contains('\u{202e}'),
            "{shown:?}"
        );
        // The config crate refuses control characters in a value, so the
        // display path is exercised with a bidirectional override, which
        // `sanitize` escapes and the getter keeps raw.
        let changes = change("node.name", "ward\u{202e}9");
        let checked = check(&body_for(&changes, |_| {}), &changes).expect("accepted");
        assert!(checked.diff().contains('\u{202e}'), "{}", checked.diff());
        for line in checked.display_lines() {
            assert!(!line.contains('\u{202e}'), "{line:?}");
        }
        assert!(checked
            .display_lines()
            .iter()
            .any(|l| l.contains("\\u{202e}")));
    }

    #[test]
    fn trailing_whitespace_in_the_body_text_is_reported() {
        let body = body_for(&[], |_| {});
        let clean = check(&body, &[]).expect("accepted");
        assert!(!clean.trailing_whitespace());
        let padded = format!("{}\n", text(&body));
        let checked = claim_check_at(
            &padded,
            &node(),
            &operator_key().public(),
            &[],
            UnixTime::from_secs(NOW),
        )
        .expect("accepted");
        assert!(checked.trailing_whitespace());
        assert_eq!(checked.body().as_bytes(), padded.as_bytes());
    }
}
