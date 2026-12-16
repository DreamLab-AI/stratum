//! The library behind `stratum`, the client for a Stratum node: the
//! administrator's commands on the loopback API, and a tenant's commands
//! through the gate.
//!
//! **Pre-release:** this is `0.1.0-alpha`. The commands, output and API may
//! change before 0.1.0. It runs against working nodes; the repository README says what has been run on a host.
//!
//! A Stratum node serves an administrative API on loopback only. `stratum`
//! talks to that API over plain HTTP and holds the operator's own Nostr key;
//! it never sees the node key or the node's state volume, except that
//! `stratum setup` reads the bootstrap token file the operator points it at.
//! A tenant uses the same binary with their own key to join a node and to
//! read, write and export their pod through the node's gate.
//!
//! - **Terminal interface.** `stratum tui` (type `TuiOptions`, method
//!   `Session::tui`) is built by the `tui` Cargo feature, which is on by
//!   default and compiles `ratatui` and `crossterm` into the crate. A library
//!   user who does not want them depends on this crate with
//!   `default-features = false`.
//!   It opens with a short splash, which `--no-splash`, `STRATUM_NO_SPLASH`,
//!   `NO_COLOR`, `TERM=dumb`, a non-terminal standard output or a terminal
//!   smaller than 64 by 18 skips (`TuiOptions::no_splash`).
//! - **URLs.** [`LoopbackUrl`] accepts `http://` URLs whose host is an
//!   IPv4 address in `127.0.0.0/8`, `[::1]` or `localhost`, and nothing
//!   else: Step 1 has no TLS. `localhost` is connected to `127.0.0.1`
//!   without a name lookup.
//! - **Operator keys.** [`generate_key_file`] writes a fresh key as one
//!   `nsec1…` line to a file created exclusively with mode `0600`;
//!   [`load_key_file`] refuses symbolic links and modes wider than `0600`.
//!   The secret is never printed, logged or returned as text.
//! - **Changes.** [`parse_changes`] reads `--set path=value` arguments typed
//!   by the schema in `stratum-node-config`.
//! - **Commands.** [`Session`] runs each command against one node: `status`,
//!   `config` (`schema`, `show`, `preview`, `apply`), `setup`,
//!   `guide` (`describe`, `check`, `apply`; see below),
//!   `sign-challenge`, `audit checkpoint`, `backup`, `invite`
//!   (`create`, `list`, `revoke`), `member` (`list`, `show`, `repair`,
//!   `cancel`, `suspend`, `resume`, `archive`, `remove`, `wipe-workspace`,
//!   `release-workspace`; see [`SuspendOptions`], [`RemoveOptions`],
//!   [`WipeWorkspaceOptions`] and [`ReleaseWorkspaceOptions`]), `workspace` (`list`, `reinstate`),
//!   `application` (`add`, `list`, `withdraw`, `approve`, `disable`; see
//!   [`ApplicationAction`]; `application egress` sets an application's
//!   egress approvals) and `installations`. The forum-tier and
//!   federation commands are `steward` (`invite`), `attach`, `federation`
//!   (`peer`, `send`, `messages`) and `memory` (`grant`, `remote`). A member's
//!   folder of notes is mirrored into their own pod by `vault` (`push`,
//!   `pull`, `sync`, `status`, `repair`); see [`VaultOptions`].
//!   Every authenticated request is signed with
//!   [`NostrSecretKey::sign_request_with_nonce`](stratum_node_core::NostrSecretKey::sign_request_with_nonce)
//!   over the exact URL, method and body bytes sent, with a fresh random
//!   nonce so no two signings are the same event.
//! - **Guided setup.** `guide describe` ([`GuideDescribeOptions`]) prints
//!   what a model in the operator's own harness needs to propose
//!   configuration: the schema, the node's current values of the fields a
//!   plan may change (nothing secret, and by default nothing reserved), the
//!   constraints and the proposal format. `guide check`
//!   ([`GuideCheckOptions`]) reads the proposal as untrusted input (at most
//!   [`MAX_PROPOSAL_BYTES`], only the documented members, only fields a
//!   plan may change, no value with the shape of a secret or with a
//!   character that does not print as itself), has the node dry-run it, and
//!   writes a plan bound to the configuration it was checked against.
//!   `guide apply` ([`GuideApplyOptions`]) applies only such a plan, shows
//!   its changes on standard error with the question, requires the plan's
//!   SHA-256 when nobody is asked, and refuses a plan that was changed or
//!   whose node has moved on ([`CliError::PlanStale`]). The client starts
//!   no model and makes no request but to the node.
//! - **Tenant commands.** `join`, `pod` (`ls`, `get`, `put`, `rm`, `acl get`,
//!   `acl put`), `vault`, `export`, `profile init` and `profile show` take a
//!   [`GateTarget`]: the node's
//!   [`CanonicalOrigin`], which every request is signed for and named in
//!   `Host`, and either a loopback [`ConnectAddress`] the request is sent
//!   to over plain HTTP, or, from another machine, TLS 1.3 to the public
//!   origin ([`GateTarget::over_tls`], [`TlsOptions`]). Every pod path is checked as a
//!   [`PodPath`](stratum_node_core::PodPath) before anything is sent.
//! - **Applications.** `app` (`catalogue`, `install`, `list`, `show`,
//!   `jobs`, `run`, `schedule`, `secret`, `egress`, `egress-consent`,
//!   `withdraw`, `cleanup`, `resume`) installs and withdraws
//!   applications in the tenant's own pod. `install` ([`InstallOptions`])
//!   checks the offered grant by rendering it again with
//!   [`render_offered`](stratum_node_core::render_offered), reads the ACL
//!   that governs each granted container, builds its new ACL (the owner's
//!   control, existing rules kept, inherited `acl:default` rules
//!   materialised, the offered rule), refuses any statement it does not
//!   evaluate and any `Control` for the application, previews the diffs and
//!   [`OPERATOR_STATEMENT`], writes each ACL conditionally after rereading
//!   what governs it, reads it back, and consents only if every read-back
//!   matches. An installation that asks for a workspace is shown the least
//!   usable size and that workspaces are not backed up before the member
//!   agrees, and the slot and its exact size after consent. `withdraw` and
//!   `cleanup` edit the installation's
//!   authorisation out of each ACL with `If-Match` and report each
//!   container as it is cleaned. Turtle is parsed with `oxttl`. Every `app`
//!   command shows a withdrawn grant whose cleanup is not yet reported.
//! - **The public profile.** `join` and `profile init` write the card
//!   `/pods/<pk>/profile/card.jsonld` and its public-read ACL (both plain
//!   JSON-LD) with the exact texts
//!   of [`profile_card`](stratum_node_core::profile_card) and
//!   [`profile_acl`](stratum_node_core::profile_acl), reading first and
//!   creating only what is missing ([`ProfileInitOptions`]). `profile show`
//!   reads anyone's card with an unsigned request and needs no key.
//! - **Memory grants** (Step 4e). `memory grant` (`create`, `list`,
//!   `revoke`; see [`MemoryGrantOptions`]) grants a principal on a trusted
//!   peer node read access to named namespaces of the member's memory, and
//!   shows [`MEMORY_GRANT_STATEMENT`] before it does. `memory remote`
//!   (`search`, `retrieve`, `show`; see [`MemoryAskOptions`]) asks a
//!   granting node through the member's own node: the request is signed
//!   for the granting node's canonical origin and carried over
//!   federation, and its answer read back once. Each answer status has an
//!   exit code of its own ([`exit::MEMORY_REFUSED`] to
//!   [`exit::MEMORY_EXPIRED`]).
//! - **Exit codes.** Failures are [`CliError`]s, each mapped to a stable
//!   code in [`exit`]; [`CliError::hint`] adds advice for the codes that
//!   need it.
//!
//! The crate targets Unix: key files rely on Unix permission bits.
//!
//! # Example
//!
//! ```no_run
//! use stratum_node_cli::{Output, OutputFormat, Session};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let output = Output::new(OutputFormat::Human);
//! let session = Session::new("http://127.0.0.1:7460".parse()?, Some("operator.nsec".into()), output);
//! let code = session.status().unwrap_or_else(|err| {
//!     output.error(&err);
//!     err.exit_code()
//! });
//! std::process::exit(i32::from(code));
//! # }
//! ```

#[cfg(all(not(unix), not(windows)))]
compile_error!("stratum-node-cli supports Unix only: key files rely on Unix permission bits");

#[cfg(windows)]
compile_error!(
    "stratum-node-cli does not support native Windows yet (key-file custody checks require POSIX permissions); use WSL2"
);

mod acl;
mod admin;
mod app;
mod application;
mod attach;
mod backups;
mod changes;
mod claim;
mod client;
mod connect;
#[cfg(feature = "tui")]
mod debug_log;
mod error;
pub mod exit;
mod export;
mod federation;
mod gate;
mod guide;
mod join;
mod key;
mod lifecycle;
mod listing;
mod memory;
mod origin;
mod output;
mod pod;
mod private_file;
mod profile;
mod questions;
mod redact;
mod resume;
mod session;
mod setup;
mod ssh;
mod steward;
mod tls;
mod token;
#[cfg(feature = "tui")]
mod tui;
#[cfg(test)]
mod tui_map;
mod unix;
mod url;
mod vault;
mod views;
mod wire;
mod workspace;

pub use admin::{parse_duration, InviteOptions, MAX_INVITATION_LIFETIME};
pub use app::{
    InstallOptions, ScheduleCommand, ScheduleOptions, SecretDeleteOptions, SecretSetOptions,
    SecretSource, ServiceAction, EGRESS_STATEMENT, OPERATOR_STATEMENT, SCHEDULE_STATEMENT,
    SECRET_STATEMENT, WORKSPACE_STATEMENT,
};
pub use application::ApplicationAction;
pub use attach::AttachOptions;
pub use changes::{parse_changes, ParseChangeError};
pub use claim::{claim_check, claim_check_at, CheckedClaim, ClaimRefusal};
pub use connect::{ConnectOptions, ConnectVia};
pub use error::CliError;
pub use export::{
    ExportOptions, MANIFEST_FORMAT, MANIFEST_FORMAT_VERSION, MANIFEST_SUFFIX, MAX_EXPORT_BYTES,
    MAX_EXPORT_ENTRIES,
};
pub use federation::{FederationAddPeerOptions, FederationSendOptions};
pub use guide::{GuideApplyOptions, GuideCheckOptions, GuideDescribeOptions, MAX_PROPOSAL_BYTES};
pub use join::{JoinOptions, DEFAULT_WAIT};
pub use key::{generate_key_file, load_key_file, KeyFileError};
pub use lifecycle::{RemoveOptions, SuspendOptions, DEFAULT_ENFORCEMENT_WAIT};
pub use memory::{
    GrantExpiry, MemoryAskOptions, MemoryGrantOptions, MemoryQuery, MEMORY_GRANT_STATEMENT,
};
pub use origin::{
    CanonicalOrigin, ConnectAddress, GateTarget, GateTransport, ParseConnectError,
    ParseOriginError, Scheme,
};
pub use output::{Output, OutputFormat};
pub use pod::{PutOptions, WriteCondition};
pub use private_file::PrivateFileError;
pub use profile::ProfileInitOptions;
pub use session::{ApplyOptions, Confirmation, Session, SetupOptions};
pub use steward::{StewardInviteOptions, MAX_STEWARD_INVITATION_LIFETIME, STEWARD_INVITATIONS};
pub use tls::{KeyExchange, TlsOptions};
pub use token::{BootstrapToken, TokenFileError};
#[cfg(feature = "tui")]
pub use tui::TuiOptions;
pub use url::{LoopbackUrl, ParseUrlError};
pub use vault::{VaultOptions, DEFAULT_VAULT_NAME};
pub use workspace::{ReleaseWorkspaceOptions, WipeWorkspaceOptions, WIPE_REQUEST_TIMEOUT};

/// The default node URL: the loopback address the controller listens on by
/// default.
pub const DEFAULT_URL: &str = "http://127.0.0.1:7460";

/// Compiles the README's examples as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
