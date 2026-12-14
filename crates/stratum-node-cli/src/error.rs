//! The error type of every `stratum` command.

use std::path::PathBuf;

use stratum_node_core::ASK_THE_OPERATOR;

use crate::exit;
use crate::key::KeyFileError;
use crate::private_file::PrivateFileError;
use crate::token::TokenFileError;
use crate::url::ParseUrlError;

/// Why a `stratum` command failed.
///
/// Each variant maps to a stable process exit code through
/// [`exit_code`](Self::exit_code) and to a short machine-readable code
/// through [`code`](Self::code). A server error displays as
/// `code: message`, exactly as the node sent it (with control characters
/// escaped). No variant ever carries the operator's secret key or the
/// bootstrap token.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CliError {
    /// The command line asks for something impossible, such as an unknown
    /// configuration path or a value of the wrong type.
    #[error("{0}")]
    Usage(String),
    /// The `--url` value was refused.
    #[error("invalid --url")]
    Url(#[source] ParseUrlError),
    /// A command needs the operator key and no `--key-file` was given.
    #[error("this command needs the operator key: pass --key-file or set STRATUM_KEY_FILE")]
    MissingKeyFile,
    /// The operator key file could not be created or loaded.
    #[error("key file {}", path.display())]
    KeyFile {
        /// The key file.
        path: PathBuf,
        /// What went wrong.
        #[source]
        source: KeyFileError,
    },
    /// The bootstrap token file could not be read.
    #[error("token file {}", path.display())]
    TokenFile {
        /// The token file.
        path: PathBuf,
        /// What went wrong.
        #[source]
        source: TokenFileError,
    },
    /// A file other than the key or token file (resume file, claim body
    /// file) could not be created, read or removed.
    #[error("file {}", path.display())]
    File {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        #[source]
        source: PrivateFileError,
    },
    /// A file was readable but its contents are not what the command needs.
    #[error("file {}: {message}", path.display())]
    FileContents {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        message: String,
    },
    /// The node could not be reached.
    #[error("cannot reach the node at {url}: {message}")]
    Unreachable {
        /// The URL that was tried.
        url: String,
        /// The transport error.
        message: String,
    },
    /// The node answered with something the API contract does not allow.
    #[error("unexpected response from the node: {0}")]
    Protocol(String),
    /// The node refused the request with an error from the API contract.
    #[error("{code}: {message}")]
    Server {
        /// The HTTP status.
        status: u16,
        /// The `error.code` member.
        code: String,
        /// The `error.message` member.
        message: String,
        /// Validation errors sent with an `invalid` error, as `path: message`,
        /// or the entries that blocked a wipe, as `path: reason`.
        details: Vec<String>,
    },
    /// A local check refused what the node sent: a claim body naming
    /// another claimant or node, an expired claim, a manifest with a bad
    /// signature or another author, an admission notice for another node or
    /// with another hash, a probe that did not read back, an answer naming
    /// another member or state than the one acted on, or an existing
    /// profile card that does not name its owner.
    #[error("refused: {0}")]
    Refused(String),
    /// A secret was refused locally or by the node: the node's signature
    /// over its secret recipient did not verify, the name is not one the
    /// application declares, or the node answered `secret_undeclared`,
    /// `secret_invalid` or `secret_stale`. Nothing was stored.
    #[error("refused: {0}")]
    SecretRefused(String),
    /// The egress terms cannot be consented to: the client's own check of
    /// what the node offered failed, or the node answered `terms_changed`.
    /// Nothing was consented.
    #[error("refused: {0}")]
    TermsChanged(String),
    /// A preview reported validation errors, so nothing was sent to apply.
    #[error("the previewed configuration is invalid")]
    InvalidPreview {
        /// The validation errors, as `path: message`.
        details: Vec<String>,
    },
    /// Changes were previewed but not confirmed, so nothing was applied. Also
    /// returned by every other command that asks first (`join`, `pod rm`,
    /// `member repair`, `member cancel`): nothing was sent.
    #[error("not applied: confirm interactively or pass --yes")]
    NotConfirmed,
    /// A bounded wait ran out: `join` waited for the node to provision the
    /// pod (rerunning `join` continues from where it stopped), or
    /// `member suspend --wait` waited for the suspension to be `enforced`.
    #[error("{0}")]
    TimedOut(String),
    /// `export` wrote its archive and manifest, but entries changed,
    /// vanished or were skipped during the walk; the manifest lists them.
    #[error("{0}")]
    ExportIncomplete(String),
    /// Writing output, reading the clock or the random source, or signing
    /// failed.
    #[error("{0}")]
    Local(String),
    /// `app install`: a container's ACL did not read back as it was
    /// written, so consent was not sent. The message names the container.
    #[error("{0}")]
    ReadBackMismatch(String),
    /// `app install`: consent was refused, by the node or because the
    /// installation stopped being `pending_consent` before a write. The
    /// message says which, and lists anything written that could not be
    /// removed.
    #[error("{0}")]
    ConsentRefused(String),
    /// `app withdraw` or `app cleanup`: the withdrawn grant's ACL cleanup
    /// is still pending for at least one container.
    #[error("{0}")]
    CleanupPending(String),
    /// An ACL the client would have to rewrite holds a statement it does
    /// not evaluate, so it wrote nothing to that ACL. The message names the
    /// ACL and the statement.
    #[error("{0}")]
    AclNotEvaluated(String),
    /// `guide check` or `guide apply`: the proposal or plan file was
    /// refused by a local check, and nothing about it was sent to the node.
    /// A proposal is refused for anything but the documented members, a
    /// field that is unknown, reserved or given twice, a value of the wrong
    /// type or with the shape of a secret; a plan also when it was changed
    /// after it was written.
    #[error("{message}")]
    GuideRefused {
        /// What was refused.
        message: String,
        /// Every problem found, one per line; never a proposed value.
        details: Vec<String>,
    },
    /// `guide apply`: the node, or its configuration, is not what the plan
    /// was checked against, so nothing was applied.
    #[error("the plan is stale: {0}")]
    PlanStale(String),
    /// A `vault` command that changes things found another one running on
    /// the same folder (it holds the folder's lock). Nothing was changed;
    /// running the command again once the other has finished is safe.
    #[error("{0}")]
    VaultBusy(String),
}

impl CliError {
    /// Returns the process exit code; see [`exit`](crate::exit).
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_cli::{exit, CliError};
    ///
    /// let err = CliError::Server {
    ///     status: 409,
    ///     code: "conflict".into(),
    ///     message: "stale base revision".into(),
    ///     details: Vec::new(),
    /// };
    /// assert_eq!(err.to_string(), "conflict: stale base revision");
    /// assert_eq!(err.exit_code(), exit::CONFLICT);
    /// ```
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(_) | Self::Url(_) | Self::MissingKeyFile => exit::USAGE,
            Self::KeyFile { .. }
            | Self::TokenFile { .. }
            | Self::File { .. }
            | Self::FileContents { .. }
            | Self::Local(_) => exit::FAILURE,
            Self::Unreachable { .. } => exit::UNREACHABLE,
            Self::Protocol(_) => exit::PROTOCOL,
            Self::Server { code, .. } => exit::for_server_code(code),
            Self::Refused(_) => exit::REFUSED,
            Self::SecretRefused(_) => exit::SECRET_REFUSED,
            Self::TermsChanged(_) => exit::TERMS_CHANGED,
            Self::InvalidPreview { .. } => exit::INVALID,
            Self::NotConfirmed => exit::NOT_CONFIRMED,
            Self::TimedOut(_) => exit::TIMED_OUT,
            Self::ExportIncomplete(_) => exit::EXPORT_INCOMPLETE,
            Self::ReadBackMismatch(_) | Self::ConsentRefused(_) => exit::GRANT_NOT_CONFIRMED,
            Self::CleanupPending(_) => exit::CLEANUP_PENDING,
            Self::AclNotEvaluated(_) => exit::ACL_NOT_EVALUATED,
            Self::GuideRefused { .. } => exit::GUIDE_REFUSED,
            Self::PlanStale(_) => exit::PLAN_STALE,
            Self::VaultBusy(_) => exit::VAULT_BUSY,
        }
    }

    /// Returns a short machine-readable code: the server's `error.code`, or
    /// one of `usage`, `local`, `unreachable`, `protocol`, `refused`,
    /// `invalid`, `not_confirmed`, `timed_out`, `export_incomplete`,
    /// `read_back_mismatch`, `consent_refused`, `cleanup_pending`,
    /// `acl_not_evaluated`, `guide_refused`, `plan_stale` and `vault_busy` for failures
    /// found by the client.
    pub fn code(&self) -> &str {
        match self {
            Self::Usage(_) | Self::Url(_) | Self::MissingKeyFile => "usage",
            Self::KeyFile { .. }
            | Self::TokenFile { .. }
            | Self::File { .. }
            | Self::FileContents { .. }
            | Self::Local(_) => "local",
            Self::Unreachable { .. } => "unreachable",
            Self::Protocol(_) => "protocol",
            Self::Server { code, .. } => code,
            Self::Refused(_) => "refused",
            Self::SecretRefused(_) => "secret_refused",
            Self::TermsChanged(_) => "terms_changed",
            Self::InvalidPreview { .. } => "invalid",
            Self::NotConfirmed => "not_confirmed",
            Self::TimedOut(_) => "timed_out",
            Self::ExportIncomplete(_) => "export_incomplete",
            Self::ReadBackMismatch(_) => "read_back_mismatch",
            Self::ConsentRefused(_) => "consent_refused",
            Self::CleanupPending(_) => "cleanup_pending",
            Self::AclNotEvaluated(_) => "acl_not_evaluated",
            Self::GuideRefused { .. } => "guide_refused",
            Self::PlanStale(_) => "plan_stale",
            Self::VaultBusy(_) => "vault_busy",
        }
    }

    /// Returns advice for a failure whose code alone does not say what to do
    /// next, or `None`: a server error a person can meet, or one of the
    /// client's own grant and cleanup failures. The code, message and exit
    /// code are not changed; the hint is printed after them.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_cli::CliError;
    ///
    /// let err = CliError::Server {
    ///     status: 409,
    ///     code: "archive_required".into(),
    ///     message: "no archive for this suspension".into(),
    ///     details: Vec::new(),
    /// };
    /// assert!(err.hint().is_some_and(|hint| hint.contains("--no-archive")));
    /// assert_eq!(CliError::NotConfirmed.hint(), None);
    /// ```
    pub fn hint(&self) -> Option<&'static str> {
        let code =
            match self {
                // A refusal that sends the member to the operator (a host
                // directory the workspace needs is missing) is not about
                // slots, so the slot advice would contradict its message.
                Self::Server { code, message, .. }
                    if code == "workspace_unavailable" && message.contains(ASK_THE_OPERATOR) =>
                {
                    return Some(
                        "the node cannot start your workspace because of how it is set up, not \
                         because of your request: tell the node's administrator what the error says, \
                         then start the session again",
                    )
                }
                Self::Server { code, .. } => code.as_str(),
                Self::ReadBackMismatch(_) => return Some(
                    "a granted container's ACL did not read back as written, so consent was not \
                     sent and what was written was removed; another writer may have changed it. \
                     Run `stratum app install` again, or withdraw the pending installation with \
                     `stratum app withdraw`",
                ),
                Self::ConsentRefused(_) => return Some(
                    "the installation was not consented to and what this run wrote was removed; \
                     `stratum app show <installation>` reports its state. Anything listed as not \
                     removed can be edited with `stratum pod acl get` and `stratum pod acl put`",
                ),
                Self::CleanupPending(_) => return Some(
                    "the application's authorisation is still in at least one container's ACL; \
                     its key is disabled, so the grant is inert, but run `stratum app cleanup \
                     <installation>` to remove it and report the cleanup",
                ),
                Self::AclNotEvaluated(_) => return Some(
                    "the client writes only ACLs it can reason about: remove or rewrite the named \
                     statement with `stratum pod acl get` and `stratum pod acl put`, then run the \
                     command again",
                ),
                Self::PlanStale(_) => {
                    return Some(
                        "a plan applies only to the configuration it was checked against: run \
                     `stratum guide check` on the proposal again to see the change against the \
                     node as it is now, and apply the new plan",
                    )
                }
                _ => return None,
            };
        server_hint(code)
    }

    /// Returns the lines attached to a failure: the validation errors of an
    /// `invalid` failure as `path: message`, the entries that blocked a
    /// wipe (`workspace_wipe_incomplete`) as `path: reason`, or every
    /// problem of a refused proposal or plan. Empty for every other
    /// failure.
    pub fn details(&self) -> &[String] {
        match self {
            Self::Server { details, .. }
            | Self::InvalidPreview { details }
            | Self::GuideRefused { details, .. } => details,
            _ => &[],
        }
    }
}

/// The advice for a server error code a person can meet, or `None`.
#[expect(
    clippy::too_many_lines,
    reason = "one arm of advice for each server code a person can meet"
)]
fn server_hint(code: &str) -> Option<&'static str> {
    let hint = {
        match code {
            "suspended" => {
                "the node's administrator has suspended a membership this request depends on: \
                 yours, or that of the pod's owner. Signed requests by or to a suspended member \
                 are refused until the administrator resumes it; a public profile stays readable \
                 with `stratum profile show`"
            }
            "archive_required" => {
                "removal needs an archive taken during the member's current suspension: run \
                 `stratum member archive <did>` first, or pass --no-archive to remove without \
                 one (the waiver is signed and recorded)"
            }
            "pod_data_present" => {
                "this key's pod data from an earlier membership is still on disk: the operator \
                 must run `stratumd purge --member <did>` once its grace period has passed, and \
                 then issue a new invitation"
            }
            "gate_unavailable" => {
                "the gate cannot serve this request now: pod writes are paused for a backup or \
                 archive, or the gate has not heard from the node's controller in time; nothing \
                 was forwarded. Retry shortly; if it persists, the operator should check that \
                 stratumd is running"
            }
            "pod_unavailable" => {
                "the node's pod server could not be reached, or the node has no pods or no \
                 canonical origin yet; nothing about your membership changed. Retry shortly; \
                 if it persists, tell the operator"
            }
            "insufficient_storage" => {
                "writes are refused: the pod is over its storage quota (PUT is refused; reading \
                 and deleting still work), or the node's pod volume is low. Delete data, or ask \
                 the administrator to raise limits.pod_bytes_per_tenant"
            }
            "app_forbidden" => {
                "this key is not permitted on this listener or path: application keys reach only \
                 non-ACL paths in their owner's pod through the proxy listener, and member keys \
                 reach only the member listener"
            }
            "rate_limited" => {
                "the gate refused the signed pod request because the principal, application-key \
                 or node rate limit is exhausted (wait for Retry-After seconds and try again); \
                 or an installation's schedule was changed more than ten times within an hour \
                 (the message says when the next change is accepted)"
            }
            "workspace_unavailable" => {
                "this node has no workspace slot for the installation: it has no slots, or none \
                 is free. Install again with --workspace none, or ask the administrator, who \
                 sees the slots with `stratum workspace list`"
            }
            "workspace_present" => {
                "this key's workspace slot from an earlier membership has not been wiped: the \
                 administrator runs `stratum member wipe-workspace <did>` (after `stratumd purge \
                 --member <did>`), or `stratum member release-workspace <did>` to free a \
                 removed member's slot before the purge, and then issues a new invitation"
            }
            "workspace_in_use" => {
                "a container of the slot's owner, or one that mounts the slot, still exists, so \
                 nothing was deleted and the release or wipe has not completed: the slot stays \
                 waiting for its wipe. The node removes finished containers within about 30 s; \
                 once the workspace is no longer in use, send the same request again with the \
                 same --operation-id, or run `stratum member release-workspace <did>` (or \
                 `stratum member wipe-workspace <did>`) again"
            }
            "workspace_wipe_incomplete" => {
                "the wipe stopped at the entry named above and the slot keeps its state; what \
                 was already deleted stays deleted. Clear what blocks it from the host shell (a \
                 mount inside the slot is unmounted by root), then send the same request again"
            }
            "workspace_mismatch" => {
                "the slot's marker or filesystem is not what the request expects, and the node \
                 has quarantined the slot. `stratum workspace list` shows the cause and whom the \
                 marker names; then `stratum workspace reinstate <slot>` returns it to its \
                 owner, or `stratum member wipe-workspace --slot <slot> --quarantined` empties \
                 it. (`stratum member release-workspace <did>` frees a removed member's slot \
                 that is not quarantined)"
            }
            "application_unavailable" => {
                "the application is withdrawn or disabled and cannot be installed now; \
                 `stratum app catalogue` lists the applications that can"
            }
            "image_absent" => {
                "the tenant daemon does not hold the manifest's image ID: load the image into the \
                 tenant daemon as the tenant daemon user from the host shell, then approve again"
            }
            "image_has_volumes" => {
                "the image declares a VOLUME, which would give each job an unlimited anonymous \
                 volume: rebuild the image without VOLUME and approve the new image ID"
            }
            "runner_unavailable" => {
                "the node's runner could not be reached or refused. An approval stored nothing: \
                 approve again shortly. A consent may have been recorded, and the message says \
                 which; a wipe may still be running. In each case send the same request again \
                 with the same --operation-id; if it persists the operator should check the \
                 stratum-runner service"
            }
            "signer_unavailable" => {
                "the node recorded the request, but its signer has not yet made or enabled the \
                 application key. After an install, run `stratum app install` again with the \
                 same --operation-id (or `stratum app list`) to finish it; after a consent the \
                 node keeps trying, and `stratum app show` reports when it is active"
            }
            _ => return step_4f_hint(code),
        }
    };
    Some(hint)
}

/// The advice for the server error codes of Step 4f, slice 2 (secrets),
/// or `None`.
fn secret_hint(code: &str) -> Option<&'static str> {
    match code {
        "secret_undeclared" => Some(
            "the application's manifest does not declare a secret of that name: \
             `stratum app secret list <installation>` shows the ones it does. Nothing was stored",
        ),
        "secret_invalid" => Some(
            "the node's signer did not accept the value: it must be 1 to 4096 bytes, encrypted \
             for the signer's recipient, in a request signed by you and not more than a minute \
             old. Check the clock of this machine and set it again. Nothing was stored",
        ),
        "secret_stale" => Some(
            "a request signed later than this one is already stored for the secret, so this \
             one was not applied: set it again to replace what is stored",
        ),
        _ => None,
    }
}

/// The advice for the server error codes of Step 4f: schedules, secrets and
/// approved egress.
fn step_4f_hint(code: &str) -> Option<&'static str> {
    schedule_hint(code)
        .or_else(|| secret_hint(code))
        .or_else(|| egress_hint(code))
}

/// The advice for the server error code of Step 4f, slice 3 (approved
/// egress), or `None`.
fn egress_hint(code: &str) -> Option<&'static str> {
    match code {
        "terms_changed" => Some(
            "the egress terms are not the ones you were shown, or the consent carried none: \
             nothing was consented. `stratum app egress <installation>` shows the terms the node \
             offers now; run install again to read and agree to them",
        ),
        _ => None,
    }
}

/// The advice for the server error codes of Step 4f (calendar schedules
/// and the fair limits), or `None`.
fn schedule_hint(code: &str) -> Option<&'static str> {
    match code {
        "schedule_too_frequent" => Some(
            "the schedule runs more often than this node or this application allows; the \
             message above gives the smallest gap accepted. Nothing was stored: choose a \
             schedule whose closest two runs are at least that far apart (midnight and month \
             ends count)",
        ),
        "schedule_fixed" => Some(
            "the schedule cannot be what was asked. Either the installation was made manual or \
             on an interval, which it keeps for life (install the application again with \
             --calendar), or the application allows only `--missed skip` on a calendar \
             schedule and no interval. Nothing was stored",
        ),
        "member_limit" => Some(
            "you already hold the most installations this node allows a member \
             (limits.installations_per_tenant), counting those waiting for consent. Nothing \
             was stored: withdraw one with `stratum app withdraw`, or ask the administrator to \
             raise the limit",
        ),
        _ => None,
    }
}
