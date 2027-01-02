//! `stratum`: the client for a Stratum node, for its administrator on the
//! loopback API and for tenants through the gate.
//!
//! This file only parses the command line; the commands live in the
//! `stratum_node_cli` library.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, Parser, Subcommand, ValueEnum};
use stratum_node_cli::{
    exit, parse_duration, ApplicationAction, ApplyOptions, AttachOptions, CanonicalOrigin,
    CliError, Confirmation, ConnectAddress, ConnectOptions, ConnectVia, ExportOptions,
    FederationAddPeerOptions, FederationSendOptions, GateTarget, GrantExpiry, GuideApplyOptions,
    GuideCheckOptions, GuideDescribeOptions, InstallOptions, InviteOptions, JoinOptions,
    KeyExchange, LoopbackUrl, MemoryAskOptions, MemoryGrantOptions, MemoryQuery, Output,
    OutputFormat, ProfileInitOptions, PutOptions, ReleaseWorkspaceOptions, RemoveOptions,
    ScheduleCommand, ScheduleOptions, Scheme, SecretDeleteOptions, SecretSetOptions, SecretSource,
    ServiceAction, Session, SetupOptions, StewardInviteOptions, SuspendOptions, TlsOptions,
    VaultOptions, WipeWorkspaceOptions, WriteCondition, DEFAULT_ENFORCEMENT_WAIT, DEFAULT_URL,
    DEFAULT_VAULT_NAME,
};
use stratum_node_core::{
    ApplicationId, CalendarSchedule, DidNostr, EgressApproval, EventId, FederationDirection,
    InstallationId, InvitationId, MissedPolicy, Sha256Digest, UnixTime, WorkspaceMode,
    DEFAULT_FEDERATION_KIND, DEFAULT_SESSION_NAME, MEMORY_REMOTE_PENDING_SECS,
};

/// The exit-code table shown at the end of `--help`.
const EXIT_CODES: &str = "\
Exit codes:
   0  success; for `status`, the node is ready
   1  local failure (key, token or resume file, clock, output)
   2  the node could not be reached, or attach's terminal stream was cut
   3  status: the node is unconfigured
   4  status: the node is degraded
   5  the node's response does not follow the API contract
   6  previewed but not applied: no confirmation (pass --yes)
   7  a local check refused the node's answer (claim body, backup manifest,
      admission notice, join probe, a profile card that does not name you,
      an offered grant the manifest does not render), or an ACL that would
      give an application acl:Control
   8  a bounded wait ran out: join (pod not provisioned within --wait-secs;
      rerun to continue), member suspend --wait (not yet enforced) or
      memory remote (no answer yet; memory remote show reads it later)
   9  export: written, but entries changed, vanished or were skipped
  10  bad_request            11  unauthorized          12  forbidden
  13  not_found              14  conflict              15  payload_too_large
  16  unsupported_media_type 17  invalid (also an invalid preview)
  18  too_many_challenges    19  backup_refused        20  internal
  21  unknown server error code                    22  request_timeout
  23  capacity_exhausted     24  invitation_refused    25  invitations_disabled
  26  gate_unavailable       27  too_many_requests     28  misdirected_request
  29  method_not_allowed     30  insufficient_storage  31  precondition_failed
  32  bad_gateway            33  gateway_timeout       34  suspended
  35  archive_required       36  pod_data_present      38  pod_unavailable
  39  workspace_unavailable  40  application_unavailable
  41  image_absent or image_has_volumes
  42  app install: an ACL did not read back as written, or consent was refused
      (what was written is removed)
  43  app withdraw/cleanup: the ACL cleanup is still pending
  44  an ACL holds a statement the client does not evaluate (nothing written)
  45  runner_unavailable: the runner could not be reached or refused. An
      approval stored nothing; a consent may have been recorded, and the
      client says which
  46  signer_unavailable
  47  workspace_present (the key's earlier workspace has not been wiped)
  48  workspace_in_use       49  workspace_wipe_incomplete (each blocked
      entry is printed)      50  workspace_mismatch
  51  guide: the proposal or plan file was refused by a local check
      (nothing about it was sent)
  52  guide apply: the plan is stale (nothing was applied)
  53  memory remote: the granting node answered refused
  54  memory remote: stale (the signed request was over 60 s old on arrival)
  55  memory remote: busy (over 30 requests a minute on the grant)
  56  memory remote: unavailable (the grantor's memory could not be read)
  57  memory remote: no answer within 120 s of sending (expired)
  58  schedule_too_frequent or schedule_fixed (the schedule runs too often, or cannot be changed to what was asked; nothing stored)
  59  member_limit (the member holds the most installations the node allows; nothing stored)
  60  no_capacity (steward invite: no free capacity; nothing stored)
  61  self_invitation        62  subject_removed       63  subject_is_member
  64  invalid command line
  65  app secret: the secret was refused (the node's signature over its
      recipient did not verify, the name is not declared, or the node
      answered secret_undeclared, secret_invalid or secret_stale)
  66  app secret list: a required secret has no value
  67  terms_changed: the egress terms cannot be consented to (the node's hash is not the hash of the terms it sent, or they moved)
  68  app egress: you consented to destinations and none is in force now

Server errors are printed as `code: message`.";

/// The client for a Stratum node.
///
/// Administrator commands talk to the node's loopback API (--url) over plain
/// HTTP and sign requests with the operator's Nostr key. Tenant commands
/// (join, pod, export, profile, app, attach, memory, steward) reach the node's gate and sign
/// with the tenant's own key: over TLS 1.3 at an https:// --origin, or over
/// plain HTTP at a loopback --connect on the node's own host. `profile show`
/// needs no key at all.
/// PRE-RELEASE (0.1.0-alpha): commands and output may change.
#[derive(Debug, Parser)]
#[command(name = "stratum", version, after_help = EXIT_CODES)]
struct Cli {
    /// Node API URL; the host must be an address in 127.0.0.0/8 (such as
    /// 127.0.0.1), `[::1]` or localhost, which is dialled as 127.0.0.1
    /// without a name lookup (no TLS in Step 1). For sign-challenge: the
    /// claim URL.
    #[arg(long, global = true, env = "STRATUM_URL", default_value = DEFAULT_URL)]
    url: LoopbackUrl,

    /// Key file (one nsec line, mode 0600): the operator's for administrator
    /// commands, the tenant's own for join, pod, export and profile init.
    #[arg(long, global = true, env = "STRATUM_KEY_FILE", value_name = "FILE")]
    key_file: Option<PathBuf>,

    /// Write machine-readable JSON to standard output.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create or inspect an operator key file.
    Key {
        #[command(subcommand)]
        command: KeyCommand,
    },
    /// Show the node's readiness (exit 0 ready, 3 unconfigured, 4 degraded,
    /// 2 unreachable).
    Status,
    /// Read, preview and apply configuration.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Claim an unconfigured node with the bootstrap token and this key.
    Setup(SetupArgs),
    /// Guided setup: describe the configuration for a model in your own
    /// harness, check the proposal it writes, and apply the resulting plan.
    ///
    /// stratum starts no model and sends nothing anywhere but to the node.
    /// A proposal is untrusted: it may set only the fields `describe` marks
    /// as guided, and never a secret.
    Guide {
        #[command(subcommand)]
        command: GuideCommand,
    },
    /// The operator's half of a guided deployment: sign the claim the host
    /// flow prepared, then make the first backup and the first invitation
    /// through an ssh forward (see docs/crates/stratum-node-cli.md).
    ///
    /// Run it on your own machine with --ssh. Nothing it runs on the host
    /// needs root. The key never leaves this machine and the bootstrap token
    /// never reaches it.
    Connect(ConnectArgs),
    /// Open the operator terminal UI (requires the `tui` feature).
    #[cfg(feature = "tui")]
    Tui(TuiArgs),
    /// Sign a claim body offline and print the Authorization header value.
    ///
    /// Refuses a body that names another claimant, another node than
    /// --expect-node, or has expired. The configuration hash in the body
    /// cannot be checked offline and is signed as issued; `stratum setup`
    /// checks it. Uses --url as the claim URL: a bare origin gets
    /// /api/v1/bootstrap/claim appended, and a URL with a path must end in
    /// exactly that path. It must equal the `url` in the challenge
    /// response. No network access.
    SignChallenge {
        /// File holding the claim body bytes exactly as the node issued them.
        #[arg(long, value_name = "FILE")]
        claim_body_file: PathBuf,

        /// The node DID the claim must name, as stratumd printed it at start
        /// (never taken from the claim file).
        #[arg(long, value_name = "DID")]
        expect_node: DidNostr,
    },
    /// Audit log operations.
    Audit {
        #[command(subcommand)]
        command: AuditCommand,
    },
    /// Ask the node for a backup and verify its signed manifest; or list
    /// or delete the backups it holds.
    ///
    /// With no subcommand this makes a new backup. `backup list` and
    /// `backup delete` are for the administrator.
    #[command(args_conflicts_with_subcommands = true)]
    Backup {
        #[command(subcommand)]
        command: Option<BackupCommand>,

        /// Operation ID to reuse when retrying; random when omitted.
        #[arg(long, value_name = "ID")]
        operation_id: Option<String>,

        /// Refuse unless /readyz reports this node DID.
        #[arg(long, value_name = "DID")]
        expect_node: Option<DidNostr>,
    },
    /// Issue, list and revoke invitations (administrator).
    Invite {
        #[command(subcommand)]
        command: InviteCommand,
    },
    /// List, show, repair, cancel, suspend, resume, archive and remove
    /// members, and wipe or release a member's workspace (administrator).
    Member {
        #[command(subcommand)]
        command: MemberCommand,
    },
    /// List workspace slots and reinstate a quarantined one (administrator).
    ///
    /// A slot is quarantined when the marker beside it, or its filesystem,
    /// disagrees with what the node recorded; nothing mounts it until the
    /// administrator reinstates it or wipes it (`member wipe-workspace
    /// --slot <slot> --quarantined`).
    Workspace {
        #[command(subcommand)]
        command: WorkspaceCommand,
    },
    /// Redeem an invitation with this key and activate the pod (tenant).
    ///
    /// Shows the node's admission notice and checks it is the one this
    /// client knows and that the node is the one the invitation names, asks
    /// for confirmation, redeems, waits for the pod, writes and reads a
    /// probe, and confirms. Safe to rerun after a partial run.
    Join(JoinArgs),
    /// Steward commands: issue an invitation within the node's free
    /// capacity, through the gate, signed with the steward's own key.
    Steward {
        #[command(subcommand)]
        command: StewardCommand,
    },
    /// Read and write resources in a pod (tenant).
    ///
    /// PATH is relative to your own pod root, or absolute `/pods/<pk>/…` for
    /// another member's pod (which needs their grant). Names may use only
    /// A-Z a-z 0-9 - . _ ~ (no spaces, no percent-encoding).
    Pod {
        #[command(subcommand)]
        command: PodCommand,
    },
    /// Mirror a folder that a note editor edits into your own pod (tenant).
    ///
    /// Every write is conditional and signed with your own key; a conflict
    /// keeps both versions; a revision is a manifest written last, so a
    /// reader of the pod sees only complete revisions.
    Vault {
        #[command(subcommand)]
        command: VaultCommand,
    },
    /// Export your own pod to a .tar.zst archive and a manifest (tenant).
    Export(ExportArgs),
    /// Write your public profile document, or read anyone's.
    ///
    /// The profile is `/pods/<pk>/profile/card.jsonld`: a short JSON-LD
    /// document saying which key owns the pod, readable by anyone without
    /// a signature, even while the owner is suspended.
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },
    /// Install, inspect, run and withdraw applications in your pod (tenant).
    ///
    /// Every `app` command also shows any withdrawn installation whose ACL
    /// cleanup has not been reported yet.
    App {
        #[command(subcommand)]
        command: AppCommand,
    },
    /// Approve, list, withdraw and disable applications (administrator).
    Application {
        #[command(subcommand)]
        command: ApplicationCommand,
    },
    /// List every installation on the node: owner, application, state, key
    /// reasons, job counts and grant state (administrator).
    Installations,
    /// Attach your terminal to your persistent interactive workspace (`tmux`
    /// inside `/workspace`) through the gate (tenant).
    Attach(AttachArgs),
    /// Manage trusted federation peers and NIP-59 messages (administrator).
    Federation {
        #[command(subcommand)]
        command: FederationCommand,
    },
    /// Grant a principal on a trusted peer node read access to your memory,
    /// and ask a peer's member for theirs under a grant to your key
    /// (tenant).
    ///
    /// Requests and answers travel between the two nodes as federation
    /// messages of kinds 24510 and 24511 (provisional numbers); both nodes'
    /// administrators must trust each other for both kinds, in both
    /// directions.
    Memory {
        #[command(subcommand)]
        command: MemoryCommand,
    },
}

#[derive(Debug, Subcommand)]
enum MemoryCommand {
    /// Create, list and revoke your grants of read access to your memory.
    Grant {
        #[command(subcommand)]
        command: MemoryGrantCommand,
    },
    /// Ask a granting node, through your own node, under a grant made to
    /// your key; or read the answer to a request you sent.
    Remote {
        #[command(subcommand)]
        command: MemoryRemoteCommand,
    },
}

#[derive(Debug, Subcommand)]
enum MemoryGrantCommand {
    /// Grant a principal on a trusted peer node read access to named
    /// namespaces of your memory until an expiry (at most 90 days).
    ///
    /// The grant replaces any live grant of yours to the same peer and
    /// grantee; you hold at most 32. Before asking, it says what a grant
    /// cannot promise: if the peer node holds the grantee's key it is the
    /// grantee, and answers rest in plaintext on the asking node, readable
    /// by its operator, for about ten minutes (at most eleven) when unread.
    /// Prints the grant and the
    /// command the grantee runs.
    Create(MemoryGrantArgs),
    /// List your grants, live and revoked, newest first (at most 64).
    List {
        #[command(flatten)]
        gate: GateArgs,
    },
    /// Revoke one of your grants: the next request under it is refused.
    Revoke(MemoryRevokeArgs),
}

#[derive(Debug, Args)]
struct MemoryGrantArgs {
    /// The trusted peer node the grantee asks through (did:nostr). Your
    /// node's administrator must trust it in both directions for kinds
    /// 24510 and 24511.
    #[arg(long, value_name = "DID")]
    peer: DidNostr,

    /// The principal on that node: the key that signs each request
    /// (did:nostr).
    #[arg(long, value_name = "DID")]
    grantee: DidNostr,

    /// A namespace granted; repeat for more (1 to 16, each 1 to 128 bytes,
    /// never "*").
    #[arg(long = "namespace", value_name = "NAME", required = true)]
    namespaces: Vec<String>,

    /// How long the grant lasts: seconds, or a number with s, m, h or d (at
    /// most 90d).
    #[arg(
        long,
        value_name = "DURATION",
        value_parser = parse_duration,
        required_unless_present = "expires_at",
        conflicts_with = "expires_at"
    )]
    expires_in: Option<Duration>,

    /// When the grant ends, as Unix time. To retry with --operation-id,
    /// pass the value the first run printed, so the same request is sent.
    #[arg(long, value_name = "UNIX_SECONDS")]
    expires_at: Option<u64>,

    /// Operation ID to reuse when retrying; random when omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    #[command(flatten)]
    gate: GateArgs,

    /// Grant without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Args)]
struct MemoryRevokeArgs {
    /// The grant (64 hexadecimal characters), as `memory grant list` shows
    /// it.
    grant: EventId,

    /// Operation ID to reuse when retrying; random when omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    #[command(flatten)]
    gate: GateArgs,

    /// Revoke without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Subcommand)]
enum MemoryRemoteCommand {
    /// Search a namespace of the grantor's memory on the granting node and
    /// print the matching entries' snippets (at most 300 characters each).
    ///
    /// The request is signed with your key for the granting node's origin,
    /// carried there by your node, and answered once. Exit 0 for an answer
    /// (with or without results); 53 refused, 54 stale, 55 busy, 56
    /// unavailable, 57 expired; 8 when --wait-secs ends first.
    Search(MemorySearchArgs),
    /// Read one entry of the grantor's memory on the granting node (a value
    /// over about 3,000 bytes arrives cut, with its stored length).
    ///
    /// Exit codes as for search.
    Retrieve(MemoryRetrieveArgs),
    /// Show a request you sent: pending, answered (the answer is shown
    /// once, then deleted) or expired.
    Show {
        /// The request's identifier (64 lowercase hexadecimal characters),
        /// as search or retrieve printed it.
        rumor_id: String,

        #[command(flatten)]
        gate: GateArgs,
    },
}

/// Where a federated memory request goes, shared by search and retrieve.
#[derive(Debug, Args)]
struct MemoryRemoteArgs {
    /// The granting node (did:nostr), a peer your node trusts for memory
    /// requests.
    #[arg(long, value_name = "DID")]
    peer: DidNostr,

    /// The member on the granting node who made the grant (did:nostr).
    #[arg(long, value_name = "DID")]
    grantor: DidNostr,

    /// The granting node's canonical origin, such as
    /// `https://stratum.example`; the request is signed for it.
    #[arg(long, value_name = "ORIGIN")]
    grantor_origin: CanonicalOrigin,

    /// The namespace asked about; the grant must name it.
    #[arg(long, value_name = "NAME")]
    namespace: String,

    /// How long to wait for the answer (0 to 120); 0 sends the request and
    /// prints its identifier for `memory remote show`.
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = 30,
        value_parser = clap::value_parser!(u64).range(0..=MEMORY_REMOTE_PENDING_SECS)
    )]
    wait_secs: u64,

    #[command(flatten)]
    gate: GateArgs,
}

#[derive(Debug, Args)]
struct MemorySearchArgs {
    /// The search text (1 to 512 bytes).
    query: String,

    /// Results asked for (1 to 10); the granting node's default is 5.
    #[arg(long, value_name = "N")]
    limit: Option<u32>,

    #[command(flatten)]
    remote: MemoryRemoteArgs,
}

#[derive(Debug, Args)]
struct MemoryRetrieveArgs {
    /// The entry's key (1 to 256 bytes).
    key: String,

    #[command(flatten)]
    remote: MemoryRemoteArgs,
}

#[derive(Debug, Subcommand)]
enum FederationCommand {
    /// Introduce, list or withdraw trusted federation peers.
    Peer {
        #[command(subcommand)]
        command: FederationPeerCommand,
    },
    /// Send a NIP-59 gift-wrapped message to a trusted peer node.
    Send {
        /// Recipient peer node DID (`did:nostr:<hex>`).
        peer: DidNostr,
        /// Plaintext message content: at most 4096 bytes as escaped in the
        /// rumor, where a quote, backslash or control character counts two
        /// bytes or more.
        #[arg(long, short = 'm', value_name = "TEXT")]
        message: String,
        /// Inner rumor kind.
        #[arg(long, default_value_t = DEFAULT_FEDERATION_KIND)]
        kind: u16,
        /// Optional recipient member DID.
        #[arg(long, value_name = "DID")]
        recipient_member: Option<DidNostr>,
        /// Operation ID to reuse when retrying; random when omitted.
        #[arg(long, value_name = "ID")]
        operation_id: Option<String>,
        /// Proceed without asking.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// List outbound and inbound federation messages.
    Messages,
    /// Release a restored node from its hold (administrator).
    ///
    /// A node restored from a backup opens no relay connection, answers no
    /// federated request and takes no inbound wrap until this command
    /// succeeds; a configuration apply does not end the hold. The node
    /// refuses until `stratumd verify-restore` has passed for this restore.
    /// Run it only once the original node is gone: it signs as the same identity, and
    /// two running nodes with one identity cannot be told apart by a peer.
    ReleaseHold {
        /// Operation ID to reuse when retrying; random when omitted.
        #[arg(long, value_name = "ID")]
        operation_id: Option<String>,
        /// Proceed without asking.
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
enum FederationPeerCommand {
    /// Introduce or update a trusted federation peer.
    Add {
        /// Peer node DID (`did:nostr:<hex>`).
        peer: DidNostr,
        /// `wss://` relay URL for exchanging NIP-59 gift wraps.
        #[arg(long, value_name = "WSS_URL")]
        relay: String,
        /// Allowed message directions (`both`, `inbound` or `outbound`).
        #[arg(long, default_value = "both", value_parser = parse_direction)]
        directions: FederationDirection,
        /// Allowed inner rumor kinds (repeatable; replaces the default list).
        /// Add 24512 on both nodes for delivery receipts: a message the
        /// peer's node has committed then shows `state=committed`.
        #[arg(long = "kind", default_values_t = [DEFAULT_FEDERATION_KIND])]
        kinds: Vec<u16>,
        /// Operation ID to reuse when retrying; random when omitted.
        #[arg(long, value_name = "ID")]
        operation_id: Option<String>,
        /// Proceed without asking.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// List configured federation peers.
    List,
    /// Withdraw trust from a federation peer.
    Withdraw {
        /// Peer node DID (`did:nostr:<hex>`).
        peer: DidNostr,
        /// Operation ID to reuse when retrying; random when omitted.
        #[arg(long, value_name = "ID")]
        operation_id: Option<String>,
        /// Proceed without asking.
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

fn parse_direction(raw: &str) -> Result<FederationDirection, String> {
    match raw {
        "both" => Ok(FederationDirection::Both),
        "inbound" => Ok(FederationDirection::Inbound),
        "outbound" => Ok(FederationDirection::Outbound),
        other => Err(format!(
            "invalid direction '{other}' (expected both, inbound or outbound)"
        )),
    }
}

#[derive(Debug, Args)]
struct AttachArgs {
    /// Private tmux session name inside the workspace worker (1..=32 ASCII
    /// letters, digits, '-' or '_').
    #[arg(default_value = DEFAULT_SESSION_NAME)]
    session: String,

    /// Explicit terminal width in columns (detected from TTY when omitted).
    #[arg(long, value_name = "COLS")]
    cols: Option<u16>,

    /// Explicit terminal height in rows (detected from TTY when omitted).
    #[arg(long, value_name = "ROWS")]
    rows: Option<u16>,

    #[command(flatten)]
    gate: GateArgs,
}

#[derive(Debug, Subcommand)]
enum AppCommand {
    /// Discover your services and the tools that are currently answering.
    Capabilities {
        #[command(flatten)]
        gate: GateArgs,
    },
    /// Resume supervision of an installed sidecar.
    Start(InstallationArgs),
    /// Stop supervision and revoke the running lease. Keeps the installation.
    Stop(InstallationArgs),
    /// Execute one approved tool as the member. Reads JSON arguments on stdin.
    Invoke {
        #[command(flatten)]
        options: InstallationArgs,
        /// Tool name from app capabilities.
        tool: String,
    },
    /// Serve one installation's tools over MCP stdio. Each call executes as this member.
    Mcp {
        installation: InstallationId,
        #[command(flatten)]
        gate: GateArgs,
    },

    /// List the applications this node has approved, with their manifests.
    Catalogue {
        #[command(flatten)]
        gate: GateArgs,
    },
    /// Install an application: preview the ACL changes, ask, write each
    /// granted container's ACL conditionally, read it back, then consent.
    ///
    /// Prints the diff of each ACL, the owner, the application, its version
    /// and image ID, and the operator's access (root on the host). The
    /// application is never given acl:Control. An ACL holding a statement
    /// the client does not evaluate is refused (exit 44).
    Install(InstallArgs),
    /// List your installations.
    List {
        #[command(flatten)]
        gate: GateArgs,
    },
    /// Show one installation: state, key, grant, pending cleanup,
    /// enforcement and job counts.
    Show {
        /// The installation (32 hex characters).
        installation: InstallationId,

        #[command(flatten)]
        gate: GateArgs,
    },
    /// List an installation's jobs and their results.
    Jobs {
        /// The installation (32 hex characters).
        installation: InstallationId,

        #[command(flatten)]
        gate: GateArgs,
    },
    /// Create the job for one period now, if it has none.
    ///
    /// An installation on a calendar schedule needs no --period: the node
    /// takes the current minute (UTC). There are never two runs at once: a
    /// run while another job of the installation is pending or running is
    /// refused.
    Run(RunArgs),
    /// Show, set, pause or resume an installation's calendar schedule.
    ///
    /// A one-off schedule uses "once YYYY-MM-DDTHH:MMZ" with UTC.
    /// A recurring schedule uses five cron fields, read in UTC or in the zone --tz names (set keeps the zone it has): minute, hour,
    /// day of month, month, day of week (0 to 6, Sunday 0). After downtime
    /// or a suspension at most the latest missed run is made up, once, and
    /// there are never two runs at once.
    Schedule(ScheduleArgs),
    /// List, set or delete an installation's secrets: credentials the
    /// application's jobs are given, one at a time, while they run.
    ///
    /// A value is encrypted on this machine to the node's signer and never
    /// printed. The node's operator can read every secret.
    #[command(subcommand)]
    Secret(SecretCommand),
    /// Show the egress an installation consented to: the destinations its
    /// jobs may reach, the secret names the consent covered, what is in
    /// force now and the bytes carried today.
    ///
    /// A job reaches only destinations the application declares, the
    /// administrator approved, the node allows and you consented to. Exit
    /// 68 when you consented to destinations and none is in force now.
    Egress {
        /// The installation (32 hex characters).
        installation: InstallationId,

        #[command(flatten)]
        gate: GateArgs,
    },
    /// Consent again to the egress the node now offers an installation.
    ///
    /// When the administrator approves more for an application (a class of
    /// destination, or that it acts on something outside the node) after you
    /// installed it, nothing of that is in force for your installation: it
    /// keeps what you consented to. This shows the terms on offer, checks
    /// them against the application's manifest, asks, and sends the hash of
    /// what it showed. Exit 67 when the terms are not the ones shown.
    EgressConsent(EgressConsentArgs),
    /// Withdraw an installation, then remove its authorisation from each
    /// granted container's ACL and report the cleanup.
    Withdraw(InstallationArgs),
    /// Finish an interrupted ACL cleanup of a withdrawn installation.
    Cleanup(CleanupArgs),
    /// Enable an installation's key again after a restore.
    Resume(InstallationArgs),
}

#[derive(Debug, Args)]
struct InstallArgs {
    /// The application (32 hex characters), as `app catalogue` lists it.
    application: ApplicationId,

    /// Run every SECONDS (300 to 604800); 0, the default, is manual runs
    /// only.
    #[arg(
        long = "schedule",
        value_name = "SECONDS",
        default_value_t = 0,
        conflicts_with = "calendar"
    )]
    schedule_secs: u64,

    /// Run once with "once YYYY-MM-DDTHH:MMZ" in UTC, or use five cron fields, read in UTC (or --tz), "minute hour
    /// day-of-month month day-of-week" (weekday 0 to 6, Sunday 0), each *,
    /// a number, a list a,b, a range a-b, or a step */n or a-b/n. Names,
    /// @ macros, L, W, # and ? are refused, and so is a schedule that
    /// restricts both day fields. Times are UTC unless --tz names a zone, which
    /// then follows that zone's summer time; there are never two runs at
    /// once.
    #[arg(long, value_name = "CRON")]
    calendar: Option<CalendarSchedule>,

    /// With --calendar: the IANA time zone the fields are read in, such as
    /// Europe/London. UTC if omitted. Where clocks change, a time that does
    /// not exist runs once at the change and a time that happens twice runs
    /// once, at the earlier instant.
    #[arg(long, value_name = "ZONE", requires = "calendar")]
    tz: Option<String>,

    /// With --calendar: what becomes of runs missed while the node was
    /// down or the member suspended. run-latest (the default) makes up at
    /// most the latest missed run, once, however late; skip makes no run
    /// more than 300 s late. An application may allow only skip.
    #[arg(long, value_name = "POLICY", value_parser = parse_missed, requires = "calendar")]
    missed: Option<MissedPolicy>,

    /// The workspace to grant: none (default), read or write; no more than
    /// the manifest allows. Before asking, install shows the least usable
    /// size and that workspaces are not backed up; after consent, the slot
    /// and its exact size.
    #[arg(long, value_name = "MODE", default_value = "none")]
    workspace: WorkspaceMode,

    /// Operation ID of the create request, to continue an installation an
    /// earlier run created (repeat its --schedule or --calendar, --missed
    /// and --workspace). After
    /// exit 45 or 46 at consent, this is how the consent is sent again.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    #[command(flatten)]
    gate: GateArgs,

    /// Write the ACLs and consent without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Args)]
struct RunArgs {
    /// The installation (32 hex characters).
    installation: InstallationId,

    /// The period to run. Required for a manual or interval installation.
    /// Without it, an installation on a calendar schedule runs for the
    /// current minute (UTC).
    #[arg(long, value_name = "N")]
    period: Option<u64>,

    /// Operation ID to reuse when retrying; random when omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    #[command(flatten)]
    gate: GateArgs,

    /// Proceed without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Args)]
struct ScheduleArgs {
    /// The installation (32 hex characters).
    installation: InstallationId,

    #[command(subcommand)]
    action: ScheduleAction,
}

#[derive(Debug, Subcommand)]
enum ScheduleAction {
    /// Show the schedule, its missed-run rule, whether it is paused and
    /// its next three runs in UTC.
    Show {
        #[command(flatten)]
        gate: GateArgs,
    },
    /// Replace the schedule. It starts again from now: nothing that fell
    /// earlier runs.
    Set(ScheduleSetArgs),
    /// Make no run until resumed; `stratum app run` still works.
    Pause(ScheduleToggleArgs),
    /// Make runs again, from now: nothing that fell during the pause runs.
    Resume(ScheduleToggleArgs),
}

#[derive(Debug, Args)]
struct ScheduleSetArgs {
    /// The new schedule accepts "once YYYY-MM-DDTHH:MMZ" with --tz UTC or five cron fields, "minute hour day-of-month month
    /// day-of-week" (weekday 0 to 6, Sunday 0). Times are read in the zone
    /// the installation has now unless --tz names one.
    #[arg(long, value_name = "CRON")]
    calendar: CalendarSchedule,

    /// The IANA time zone the fields are read in, such as Europe/London.
    /// Omitted, the installation keeps the zone it has now; UTC resets it.
    /// Where clocks change, a time that does not exist runs once at the
    /// change and a time that happens twice runs once, at the earlier
    /// instant.
    #[arg(long, value_name = "ZONE")]
    tz: Option<String>,

    /// What becomes of missed runs: run-latest makes up at most the latest
    /// missed run, once; skip makes no run more than 300 s late. Omitted,
    /// the rule in force is kept.
    #[arg(long, value_name = "POLICY", value_parser = parse_missed)]
    missed: Option<MissedPolicy>,

    /// Operation ID to reuse when retrying; random when omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    #[command(flatten)]
    gate: GateArgs,

    /// Proceed without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Args)]
struct ScheduleToggleArgs {
    /// Operation ID to reuse when retrying; random when omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    #[command(flatten)]
    gate: GateArgs,

    /// Proceed without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Subcommand)]
enum SecretCommand {
    /// List the secrets the application declares and whether each has a
    /// value. Exits 66 when a required one has none. Never prints a value.
    List(SecretListArgs),
    /// Set or replace a secret. The value is read from --file or standard
    /// input, exactly as it is (a trailing newline is part of it: use
    /// printf '%s'), never from an argument. It is encrypted here, to the
    /// node's signer, after its fresh signature over the recipient is
    /// verified against the DID you give with --node.
    Set(SecretSetArgs),
    /// Delete a secret. A job that requires it then fails until it is set
    /// again.
    Delete(SecretDeleteArgs),
}

#[derive(Debug, Args)]
struct SecretListArgs {
    /// The installation (32 hex characters).
    installation: InstallationId,

    #[command(flatten)]
    gate: GateArgs,
}

#[derive(Debug, Args)]
struct SecretSetArgs {
    /// The installation (32 hex characters).
    installation: InstallationId,

    /// The secret's name, one the application declares: a lower-case
    /// letter, then up to 31 lower-case letters, digits or underscores.
    name: String,

    /// The node DID the administrator gave you, as `join --node` takes it.
    /// Required: the value is encrypted only for the node that signs its
    /// recipient with this DID, and the node reached must report it. A DID
    /// read from the node itself would let whoever answers for it name
    /// their own.
    #[arg(long, env = "STRATUM_NODE", value_name = "DID", required = true)]
    node: DidNostr,

    /// Read the value from this file. Without it, from standard input.
    #[arg(long, value_name = "PATH")]
    file: Option<PathBuf>,

    #[command(flatten)]
    gate: GateArgs,

    /// Proceed without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Args)]
struct SecretDeleteArgs {
    /// The installation (32 hex characters).
    installation: InstallationId,

    /// The secret's name.
    name: String,

    /// Operation ID to reuse when retrying; random when omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    #[command(flatten)]
    gate: GateArgs,

    /// Proceed without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

/// Reads `calendar`'s fields in the zone `--tz` names, UTC when it is absent.
fn with_zone(calendar: CalendarSchedule, tz: Option<&str>) -> Result<CalendarSchedule, CliError> {
    let Some(tz) = tz else {
        return Ok(calendar);
    };
    CalendarSchedule::parse(calendar.as_str(), tz).map_err(|error| {
        CliError::Usage(format!(
            "--tz {tz:?}: {error}; use an IANA name such as Europe/London, spelt as the database spells it"
        ))
    })
}

/// Parses `--missed`: `run-latest` or `skip`.
fn parse_missed(text: &str) -> Result<MissedPolicy, String> {
    match text {
        "run-latest" => Ok(MissedPolicy::RunLatest),
        "skip" => Ok(MissedPolicy::Skip),
        _ => Err("the policy is run-latest or skip".to_owned()),
    }
}

#[derive(Debug, Args)]
struct CleanupArgs {
    /// The installation (32 hex characters).
    installation: InstallationId,

    #[command(flatten)]
    gate: GateArgs,

    /// Proceed without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Args)]
struct EgressConsentArgs {
    /// The installation (32 hex characters).
    installation: InstallationId,

    #[command(flatten)]
    gate: GateArgs,

    /// Proceed without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

impl YesFlag for EgressConsentArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

#[derive(Debug, Args)]
struct InstallationArgs {
    /// The installation (32 hex characters).
    installation: InstallationId,

    /// Operation ID to reuse when retrying; random when omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    #[command(flatten)]
    gate: GateArgs,

    /// Proceed without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Subcommand)]
enum ApplicationCommand {
    /// Approve the application a manifest describes. The node refuses it
    /// unless the image is present on the tenant daemon and declares no
    /// volumes.
    Add(ApplicationAddArgs),
    /// Set the approvals for an application's egress classes: external (the
    /// destinations its manifest declares, which its jobs may reach once a
    /// member consents; required), and LAN and actuation (each off when
    /// omitted, so leaving one out withdraws it). Egress is off when an
    /// application is approved unless `application add --approve-egress`
    /// says otherwise.
    Egress(ApplicationEgressArgs),
    /// List every application with its state and installation count.
    List,
    /// Stop new installations of an application; existing ones keep running.
    Withdraw(ApplicationArgs),
    /// Make a withdrawn application installable again.
    Approve(ApplicationArgs),
    /// Emergency stop, final: disable every installation's key and stop its
    /// jobs.
    Disable(ApplicationArgs),
}

/// An egress class the administrator may approve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum EgressClass {
    /// The destinations the manifest's `egress.external` lists.
    External,
    /// The destinations the manifest's `egress.lan` lists.
    Lan,
    /// The application's declaration that it acts on something outside the
    /// node. Without it an application that makes the declaration is
    /// offered no egress at all.
    Actuation,
}

/// On or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum OnOff {
    On,
    Off,
}

#[derive(Debug, Args)]
struct ApplicationEgressArgs {
    /// The application (32 hex characters).
    application: ApplicationId,

    /// Approve (on) or withdraw (off) the external egress list.
    #[arg(long, value_enum)]
    external: OnOff,

    /// Approve (on) or withdraw (off) the LAN egress list. Off if omitted.
    #[arg(long, value_enum)]
    lan: Option<OnOff>,

    /// Approve (on) or withdraw (off) the application's declaration that it
    /// acts on something outside the node. Off if omitted.
    #[arg(long, value_enum)]
    actuation: Option<OnOff>,

    /// Operation ID to reuse when retrying; random when omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    /// Proceed without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Args)]
struct ApplicationAddArgs {
    /// The manifest, JSON (at most 256 KiB).
    manifest: PathBuf,

    /// Approve an egress class for this application, as it is approved: the
    /// manifest's list for the class, as a whole. Off unless named; it can
    /// be changed later with `application egress`.
    #[arg(long, value_enum, value_name = "CLASS")]
    approve_egress: Vec<EgressClass>,

    /// Operation ID to reuse when retrying; random when omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    /// Proceed without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Args)]
struct ApplicationArgs {
    /// The application (32 hex characters).
    application: ApplicationId,

    /// Operation ID to reuse when retrying; random when omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    /// Proceed without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Subcommand)]
enum ProfileCommand {
    /// Write the standard profile card and its public-read ACL into your
    /// own pod (tenant), changing nothing already right.
    ///
    /// A card that names you is left alone and only a missing ACL is
    /// written; an existing ACL is never changed. A card that does not name
    /// you is reported and left alone unless --replace. Running it again
    /// changes nothing. `join` does this for you.
    Init {
        /// Replace an existing card that does not name you with the
        /// standard card (only if it has not changed since it was read).
        #[arg(long)]
        replace: bool,

        #[command(flatten)]
        gate: GateArgs,
    },
    /// Print a member's public profile, read without a signature (no key
    /// needed). Exit 13 when there is no public profile.
    Show {
        /// The member's did:nostr.
        did: DidNostr,

        #[command(flatten)]
        gate: GateArgs,
    },
}

#[derive(Debug, Subcommand)]
enum StewardCommand {
    /// Issue an invitation for one identity, as a steward listed in the
    /// node's `membership.stewards`, and print the join link.
    Invite {
        /// The did:nostr of the person invited.
        subject: DidNostr,

        #[command(flatten)]
        gate: GateArgs,

        /// Lifetime: seconds, or a number with s, m, h or d (at most 7d,
        /// and the node's `membership.steward_invitation_ttl_secs`); that
        /// setting when omitted.
        #[arg(long, value_name = "DURATION", value_parser = parse_duration)]
        expires_in: Option<Duration>,

        /// Operation ID to reuse when retrying; random when omitted.
        #[arg(long, value_name = "ID")]
        operation_id: Option<String>,

        /// Refuse unless the node's admission notice names this node DID.
        #[arg(long, value_name = "DID")]
        expect_node: Option<DidNostr>,
    },
}

#[derive(Debug, Subcommand)]
enum InviteCommand {
    /// Issue an invitation for one identity and print the invitee's
    /// `stratum join` command line.
    Create {
        /// The did:nostr of the person invited.
        did: DidNostr,

        /// Lifetime: seconds, or a number with s, m, h or d (at most 30d);
        /// the node's `membership.invitation_ttl_secs` when omitted.
        #[arg(long, value_name = "DURATION", value_parser = parse_duration)]
        expires_in: Option<Duration>,

        /// The gate address printed in the invitee's command line;
        /// 127.0.0.1:7461 when omitted.
        #[arg(long, value_name = "HOST:PORT")]
        connect: Option<ConnectAddress>,

        /// Operation ID to reuse when retrying; random when omitted.
        #[arg(long, value_name = "ID")]
        operation_id: Option<String>,

        /// Refuse unless /readyz reports this node DID.
        #[arg(long, value_name = "DID")]
        expect_node: Option<DidNostr>,
    },
    /// List invitations and their state.
    List,
    /// Revoke an invitation that is still issued.
    Revoke {
        /// The invitation identifier (32 hex characters).
        invitation: InvitationId,

        /// Operation ID to reuse when retrying; random when omitted.
        #[arg(long, value_name = "ID")]
        operation_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum MemberCommand {
    /// List members, their state and pod, and the capacity in use.
    List,
    /// Show one member now: state, generation, suspension, enforcement,
    /// quota, last measurement, purge time, archive and workspace slot.
    Show {
        /// The member's did:nostr.
        did: DidNostr,
    },
    /// Run provisioning again for a member (restores a missing root ACL).
    Repair(MemberArgs),
    /// Cancel a reserved member, releasing its slot.
    Cancel(MemberArgs),
    /// Suspend a provisioned or active member: every signed request by
    /// them, or to their pod, is refused. Needs no member key.
    ///
    /// Reports `enforcing` (the gate may still admit new requests) or
    /// `enforced` (it admits none). --wait reads the member until enforced.
    Suspend(SuspendArgs),
    /// Return a suspended member to the state they had.
    Resume(MemberArgs),
    /// Take the node's encrypted archive of a suspended member's pod (the
    /// suspension must be enforced; writes pause while it runs).
    Archive(MemberArgs),
    /// Remove a suspended member: frees the slot, makes the pod
    /// unreachable; the data stays on disk until the operator purges it.
    ///
    /// Requires an archive taken during this suspension unless
    /// --no-archive. Other members' ACLs naming the key are not changed.
    Remove(RemoveArgs),
    /// Delete everything in a workspace slot and free it. Cannot be undone;
    /// workspaces are in no backup.
    ///
    /// With DID alone: the slot that member left waiting for a wipe when
    /// they were removed and purged. With --slot SLOT --quarantined: a
    /// quarantined slot, whoever its marker names (add DID to require that
    /// the slot names that member). The node refuses while a container of
    /// the owner, or one mounting the slot, exists (exit 48), and names the
    /// entry a wipe could not remove (exit 49). A wipe may take up to 30
    /// minutes; a rerun with the same --operation-id attaches to it.
    WipeWorkspace(WipeWorkspaceArgs),
    /// Free a removed or cancelled member's workspace slot now, before the
    /// grace ends: deletes everything in it. Cannot be undone; workspaces
    /// are in no backup.
    ///
    /// The member's pod data, record and purge time are not touched; the pod
    /// data stays until `stratumd purge`. Refused (exit 48) while a
    /// container of the member, or one mounting the slot, exists. If the
    /// request is lost, run it again with the same --operation-id, or use
    /// `member wipe-workspace DID`.
    ReleaseWorkspace(ReleaseWorkspaceArgs),
}

#[derive(Debug, Args)]
struct ReleaseWorkspaceArgs {
    /// The removed or cancelled member's did:nostr.
    did: DidNostr,

    /// Why, recorded in the node's audit trail (1 to 200 characters).
    #[arg(long, value_name = "TEXT")]
    reason: Option<String>,

    /// Operation ID to reuse when retrying; random when omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    /// Release without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Args)]
struct WipeWorkspaceArgs {
    /// The member's did:nostr; may be omitted with --slot and --quarantined.
    did: Option<DidNostr>,

    /// The slot, such as slot1 (`stratum workspace list` shows them).
    #[arg(long, value_name = "SLOT")]
    slot: Option<String>,

    /// Wipe a quarantined slot rather than one waiting for a wipe; needs
    /// --slot.
    #[arg(long, requires = "slot")]
    quarantined: bool,

    /// Operation ID to reuse when retrying; random when omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    /// Wipe without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Subcommand)]
enum WorkspaceCommand {
    /// List every slot: state, owner, generation, usable size, why it is
    /// quarantined, what the runner last reported, and an unfinished wipe.
    List,
    /// Return a quarantined slot to the owner its marker names, contents
    /// unchanged; refused (exit 50) unless marker and filesystem match.
    Reinstate(ReinstateArgs),
}

#[derive(Debug, Args)]
struct ReinstateArgs {
    /// The slot, such as slot1.
    slot: String,

    /// Operation ID to reuse when retrying; random when omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    /// Proceed without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

// `--wait`'s default below is written as text; keep it equal to the library's.
const _: () = assert!(
    DEFAULT_ENFORCEMENT_WAIT.as_secs() == 330,
    "--wait's default_missing_value must equal DEFAULT_ENFORCEMENT_WAIT"
);

#[derive(Debug, Args)]
struct SuspendArgs {
    #[command(flatten)]
    member: MemberArgs,

    /// After suspending, wait until the suspension is enforced, for at
    /// most SECONDS (330 when given without a value). Write --wait=SECONDS.
    #[arg(
        long,
        value_name = "SECONDS",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "330"
    )]
    wait: Option<u64>,
}

#[derive(Debug, Args)]
struct RemoveArgs {
    #[command(flatten)]
    member: MemberArgs,

    /// Remove without an archive. The waiver is part of the signed request
    /// and the node records who waived it.
    #[arg(long)]
    no_archive: bool,
}

#[derive(Debug, Args)]
struct MemberArgs {
    /// The member's did:nostr.
    did: DidNostr,

    /// Operation ID to reuse when retrying; random when omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    /// Proceed without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

/// Where tenant commands reach the node.
#[derive(Debug, Args)]
struct GateArgs {
    /// The node's canonical origin, such as `https://stratum.visionclaw.pro`;
    /// every request is signed for it and names it in Host.
    #[arg(long, env = "STRATUM_ORIGIN", value_name = "ORIGIN")]
    origin: CanonicalOrigin,

    /// The loopback address of the gate, such as 127.0.0.1:7461; plain HTTP
    /// is sent there, for use on the node's own host. Without it an
    /// https:// origin is reached over TLS 1.3 at its own name.
    #[arg(long, env = "STRATUM_CONNECT", value_name = "HOST:PORT")]
    connect: Option<ConnectAddress>,

    /// Trust the certificates in this PEM file instead of the built-in
    /// public roots, for a private deployment whose origin is signed by its
    /// own authority. Certificate verification cannot be turned off.
    #[arg(long, env = "STRATUM_CA_FILE", value_name = "FILE")]
    ca_file: Option<PathBuf>,

    /// Refuse a TLS session that does not use the hybrid post-quantum key
    /// exchange X25519MLKEM768. Without this the hybrid group is preferred
    /// and a classical one accepted when the server offers nothing else.
    #[arg(long, env = "STRATUM_REQUIRE_HYBRID")]
    require_hybrid: bool,
}

impl GateArgs {
    fn target(self) -> Result<GateTarget, CliError> {
        if self.connect.is_none() && self.origin.scheme() == Scheme::Https {
            let mut options = TlsOptions::new();
            if let Some(path) = self.ca_file {
                options = options.with_ca_file(path);
            }
            if self.require_hybrid {
                options = options.with_key_exchange(KeyExchange::RequireHybrid);
            }
            return GateTarget::over_tls(self.origin, options);
        }
        if self.ca_file.is_some() || self.require_hybrid {
            return Err(CliError::Usage(
                "--ca-file and --require-hybrid apply to an https:// origin reached over tls; \
                 they have no effect on plain http to a loopback address, so they are refused \
                 with --connect and with an http:// origin"
                    .to_owned(),
            ));
        }
        GateTarget::new(self.origin, self.connect)
    }
}

#[derive(Debug, Args)]
struct JoinArgs {
    /// The invitation identifier the administrator gave you.
    #[arg(long, value_name = "ID")]
    invitation: InvitationId,

    /// The node DID the administrator gave you; the node reached must
    /// report it.
    #[arg(long, value_name = "DID")]
    node: DidNostr,

    #[command(flatten)]
    gate: GateArgs,

    /// How long to wait for the pod to be provisioned.
    #[arg(long, value_name = "SECONDS", default_value_t = 120)]
    wait_secs: u64,

    /// Accept the notice without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Subcommand)]
enum PodCommand {
    /// List a container (your pod root when PATH is omitted).
    Ls {
        /// The container.
        #[arg(default_value = "")]
        path: String,

        #[command(flatten)]
        gate: GateArgs,
    },
    /// Read a resource to standard output or a new file.
    Get {
        /// The resource.
        path: String,

        /// Write the bytes to this new file (mode 0600) instead.
        #[arg(short = 'o', long = "output", value_name = "FILE")]
        output: Option<PathBuf>,

        #[command(flatten)]
        gate: GateArgs,
    },
    /// Write a file to a resource.
    Put(PutArgs),
    /// Delete a resource or an empty container.
    Rm(RmArgs),
    /// Read or write the ACL beside a resource or container.
    Acl {
        #[command(subcommand)]
        command: AclCommand,
    },
}

#[derive(Debug, Subcommand)]
enum VaultCommand {
    /// Publish the folder's changes as a new revision of the vault. Refuses
    /// (exit 31) when the pod holds a newer revision: pull first. Exit 69
    /// when a file was skipped.
    Push(VaultArgs),
    /// Apply the pod's current revision to the folder, keeping both versions
    /// of anything changed on both sides. Never writes to the pod. Exit 69
    /// when a conflict was kept.
    Pull(VaultArgs),
    /// A pull, then a push.
    Sync(VaultArgs),
    /// Show what a pull and a push would do; writes nothing anywhere.
    Status(VaultArgs),
    /// Write again any blob the pod's current manifest names that is missing
    /// from the pod, from the files of this folder that hold the same bytes.
    /// Changes neither the folder nor the manifest. Exit 69 when a blob
    /// cannot be repaired from this folder.
    Repair(VaultArgs),
}

#[derive(Debug, Args)]
struct VaultArgs {
    /// The folder a note editor edits.
    dir: PathBuf,

    /// The vault's name: it lives at `vault/<name>/` in your own pod
    /// (a-z 0-9 -, at most 64 characters).
    #[arg(long, default_value = DEFAULT_VAULT_NAME, value_name = "NAME")]
    name: String,

    /// Sync the editor configuration folder `.obsidian/` too. Decided when
    /// the folder is first synced.
    #[arg(long)]
    include_obsidian_config: bool,

    #[command(flatten)]
    gate: GateArgs,
}

#[derive(Debug, Args)]
struct RmArgs {
    /// The resource or container.
    path: String,

    #[command(flatten)]
    gate: GateArgs,

    /// Delete without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Subcommand)]
enum AclCommand {
    /// Read the ACL beside PATH (the root ACL `/pods/<pk>.acl` for the pod
    /// root, an empty PATH).
    Get {
        /// The resource or container whose ACL is read.
        #[arg(default_value = "")]
        path: String,

        /// Write the bytes to this new file (mode 0600) instead.
        #[arg(short = 'o', long = "output", value_name = "FILE")]
        output: Option<PathBuf>,

        #[command(flatten)]
        gate: GateArgs,
    },
    /// Write FILE as the ACL beside PATH (text/turtle unless
    /// --content-type is given).
    Put(PutArgs),
}

#[derive(Debug, Args)]
struct PutArgs {
    /// The resource (for `acl put`: the resource or container whose ACL is
    /// written; "" for the pod root).
    path: String,

    /// The file whose bytes are written (at most 50 MiB, the most a node can be set to accept; the node refuses a body over its `limits.max_pod_body_bytes`, 16 MiB by default).
    file: PathBuf,

    /// The content type; guessed from the file name when omitted.
    #[arg(long, value_name = "TYPE")]
    content_type: Option<String>,

    /// Write only if the resource's entity tag is still this one.
    #[arg(long, value_name = "ETAG", conflicts_with = "create_only")]
    if_match: Option<String>,

    /// Write only if nothing is there yet.
    #[arg(long)]
    create_only: bool,

    #[command(flatten)]
    gate: GateArgs,
}

impl PutArgs {
    fn into_parts(self) -> (PutOptions, GateArgs) {
        let condition = match (self.if_match, self.create_only) {
            (Some(etag), _) => WriteCondition::IfMatch(etag),
            (None, true) => WriteCondition::CreateOnly,
            (None, false) => WriteCondition::Always,
        };
        (
            PutOptions {
                path: self.path,
                file: self.file,
                content_type: self.content_type,
                condition,
            },
            self.gate,
        )
    }
}

#[derive(Debug, Args)]
struct ExportArgs {
    /// The archive to write, such as pod.tar.zst; the manifest goes beside
    /// it as ARCHIVE.manifest.json.
    #[arg(short = 'o', long = "output", value_name = "ARCHIVE")]
    output: PathBuf,

    /// Replace an existing archive and manifest.
    #[arg(long)]
    force: bool,

    #[command(flatten)]
    gate: GateArgs,
}

#[derive(Debug, Subcommand)]
enum KeyCommand {
    /// Generate a new operator key into a new 0600 file; prints its DID and
    /// npub only.
    Generate {
        /// The key file to create; an existing file is never overwritten.
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
    },
    /// Print the DID and npub of the key in --key-file.
    Show,
}

#[derive(Debug, Subcommand)]
enum ConfigCommand {
    /// Print the configuration schema.
    Schema,
    /// Print the effective configuration and revisions.
    Show,
    /// Show what a change would do, without applying it.
    Preview(PreviewArgs),
    /// Preview a change, confirm, then apply it.
    Apply(ApplyArgs),
}

#[derive(Debug, Subcommand)]
enum GuideCommand {
    /// Print the schema, the node's current values of the fields a plan may
    /// change (no secret among them), the constraints and the proposal
    /// format; with --json, as one document to give a model.
    Describe {
        /// Also include the current value of reserved fields: the public
        /// origin, the listen address, the state and backup directories,
        /// the backup recipients and the federation switch. They describe
        /// this host; leave them out unless you want advice on them.
        #[arg(long)]
        include_reserved: bool,
    },
    /// Check a proposal file and show what it would change, without
    /// changing anything; with --plan, write a plan for a valid proposal.
    Check {
        /// The proposal file, in the format `guide describe` documents, at
        /// most 64 KiB.
        #[arg(value_name = "PROPOSAL")]
        proposal: PathBuf,

        /// Write the plan here (created with mode 0600; an existing file is
        /// never replaced). Without it, nothing is written.
        #[arg(long, value_name = "FILE")]
        plan: Option<PathBuf>,
    },
    /// Apply a plan written by `guide check`. The changes are shown on
    /// standard error with the question. Refused if the plan was changed,
    /// or if the node's configuration has changed since.
    Apply(GuideApplyArgs),
}

#[derive(Debug, Args)]
struct GuideApplyArgs {
    /// The plan file: owned by you, with no access for group or others,
    /// as `guide check` wrote it.
    #[arg(value_name = "PLAN")]
    plan: PathBuf,

    /// The plan's SHA-256 as `guide check` printed it; a plan with another
    /// is refused. Required with --yes.
    #[arg(long, value_name = "HEX")]
    plan_sha256: Option<Sha256Digest>,

    /// Apply without asking. Needs --plan-sha256, which ties the apply to
    /// the plan you read.
    #[arg(long, short = 'y', requires = "plan_sha256")]
    yes: bool,
}

#[derive(Debug, Subcommand)]
enum BackupCommand {
    /// List the backups the node holds, newest first: name, creation time,
    /// format, audit checkpoint, size, and whether the signed manifest
    /// verifies for the node (administrator). Nothing secret is shown.
    List,
    /// Delete one backup the node holds (administrator).
    ///
    /// Deleting is permanent. A copy kept off the node is yours to keep:
    /// take it before you delete. The node writes one audit record and
    /// answers a resend of the same operation without deleting anything
    /// more.
    Delete {
        /// The backup's directory name, as `backup list` shows it.
        name: String,
        /// Operation ID to reuse when retrying; random when omitted.
        #[arg(long, value_name = "ID")]
        operation_id: Option<String>,
        /// Proceed without asking.
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
enum AuditCommand {
    /// Print the audit checkpoint `<seq>:<hex>` and the node DID.
    Checkpoint,
    /// Print a bounded page of audit records oldest first.
    Tail {
        /// Return records strictly after this sequence number.
        #[arg(long, value_name = "SEQ")]
        after: Option<u64>,
        /// Maximum number of records to return (bounded by the node).
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
    },
}

/// `--set` and `--base-revision`, shared by preview and apply.
#[derive(Debug, Args)]
struct ChangeArgs {
    /// A change, typed by the schema: booleans `true`/`false`, integers in
    /// decimal, strings as given; lists comma-separated or by repeating
    /// --set for the same path (`path=` is the empty list).
    #[arg(long = "set", value_name = "PATH=VALUE")]
    sets: Vec<String>,

    /// The revision the change is based on; the node's head when omitted.
    #[arg(long, value_name = "N")]
    base_revision: Option<u64>,
}

#[derive(Debug, Args)]
struct PreviewArgs {
    #[command(flatten)]
    changes: ChangeArgs,
}

#[derive(Debug, Args)]
struct ApplyArgs {
    #[command(flatten)]
    changes: ChangeArgs,

    /// Operation ID to reuse when retrying; random (and printed) when
    /// omitted.
    #[arg(long, value_name = "ID")]
    operation_id: Option<String>,

    /// Apply without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

#[derive(Debug, Args)]
struct SetupArgs {
    /// The node's bootstrap token file, STATE_DIR/bootstrap-token.
    #[arg(long, value_name = "FILE")]
    token_file: PathBuf,

    /// An initial configuration change (as for `config apply`); optional:
    /// with none, the node is claimed with its seed configuration.
    #[arg(long = "set", value_name = "PATH=VALUE")]
    sets: Vec<String>,

    /// The node DID stratumd printed at start. The bootstrap token is sent
    /// only if /readyz reports it. Without it, setup trusts whatever answers
    /// on the loopback port.
    #[arg(long, value_name = "DID")]
    expect_node: Option<DidNostr>,

    /// Also print the full configuration text whose SHA-256 the claim binds.
    #[arg(long)]
    show_text: bool,

    /// Where the signed claim is saved before sending (0600); defaults to
    /// KEY_FILE.setup-resume. If it exists, it is resent unchanged.
    #[arg(long, value_name = "FILE")]
    resume_file: Option<PathBuf>,

    /// Claim without asking.
    #[arg(long, short = 'y')]
    yes: bool,
}

/// `stratum connect`.
#[derive(Debug, clap::Args)]
#[command(group(clap::ArgGroup::new("how").required(true).args(["ssh", "local", "prepare"])))]
struct ConnectArgs {
    /// The host: `user@host` or a name from your ssh configuration, reached
    /// with the system ssh and your own ssh configuration.
    #[arg(long, value_name = "DESTINATION", group = "how")]
    ssh: Option<String>,

    /// Run on the host itself. A key kept on the host can be read by root:
    /// the command warns and asks for a typed confirmation first.
    #[arg(long, group = "how")]
    local: bool,

    /// Before the host flow: make the operator key file here and say how to
    /// keep it. Contacts nothing.
    #[arg(long, group = "how")]
    prepare: bool,

    /// The node DID the host flow printed.
    #[arg(long, value_name = "DID", required_unless_present = "prepare")]
    expect_node: Option<DidNostr>,

    /// The node's loopback admin port on the host.
    #[arg(long, value_name = "PORT", required_unless_present = "prepare")]
    admin_port: Option<u16>,

    /// The host's gate port (only printed, in the forward a member needs).
    #[arg(long, value_name = "PORT")]
    gate_port: Option<u16>,

    /// The exchange directory the host flow printed.
    #[arg(long, value_name = "DIR", required_unless_present = "prepare")]
    exchange: Option<String>,

    /// Do not ask. Needs --expect-config-sha256: a claim is never signed on
    /// --yes alone.
    #[arg(long, short = 'y')]
    yes: bool,

    /// The hash of the initial configuration, as the host flow showed it. The
    /// claim is signed only if it binds exactly this configuration.
    #[arg(long, value_name = "SHA256")]
    expect_config_sha256: Option<Sha256Digest>,

    /// The first member to invite, once the node is claimed.
    #[arg(long, value_name = "DID")]
    invite: Option<DidNostr>,
}

impl YesFlag for ConnectArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

/// Maps the `--yes` flag of a command that changes the node.
trait YesFlag {
    /// Returns the flag's value.
    fn yes(&self) -> bool;

    /// Returns [`Confirmation::Assumed`] under `--yes`, else
    /// [`Confirmation::Prompt`].
    fn confirmation(&self) -> Confirmation {
        if self.yes() {
            Confirmation::Assumed
        } else {
            Confirmation::Prompt
        }
    }
}

impl YesFlag for ScheduleSetArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for SecretSetArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for SecretDeleteArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for ScheduleToggleArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for ApplyArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for GuideApplyArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for SetupArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for MemberArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for WipeWorkspaceArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for ReleaseWorkspaceArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for ReinstateArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for JoinArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for RmArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for InstallArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for RunArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for InstallationArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for ApplicationArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for CleanupArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for MemoryGrantArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for MemoryRevokeArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for ApplicationEgressArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

impl YesFlag for ApplicationAddArgs {
    fn yes(&self) -> bool {
        self.yes
    }
}

fn run_connect(session: &Session, args: &ConnectArgs) -> Result<u8, CliError> {
    if args.prepare {
        return session.connect_prepare();
    }
    let via = match args.ssh.clone() {
        Some(destination) => ConnectVia::Ssh(destination),
        None => ConnectVia::Local,
    };
    // clap requires these unless --prepare.
    let (Some(node), Some(port), Some(exchange)) =
        (args.expect_node, args.admin_port, args.exchange.clone())
    else {
        return Err(CliError::Usage(
            "--expect-node, --admin-port and --exchange are required".to_owned(),
        ));
    };
    let mut options = ConnectOptions::new(via, &exchange, node, port);
    options.confirmation = args.confirmation();
    options.expect_config_sha256 = args.expect_config_sha256;
    options.gate_port = args.gate_port;
    options.invitee = args.invite;
    session.connect(&options)
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            let code = if err.use_stderr() {
                exit::USAGE
            } else {
                exit::OK
            };
            // Nothing useful can be done if printing the usage message fails.
            let _printed = err.print();
            return ExitCode::from(code);
        }
    };
    let output = Output::new(if cli.json {
        OutputFormat::Json
    } else {
        OutputFormat::Human
    });
    let session = Session::new(cli.url, cli.key_file, output);
    let result = match cli.command {
        Command::Key {
            command: KeyCommand::Generate { out },
        } => session.key_generate(&out),
        Command::Key {
            command: KeyCommand::Show,
        } => session.key_show(),
        Command::Status => session.status(),
        Command::Config { command } => run_config(&session, command),
        Command::Setup(args) => session.setup(&SetupOptions {
            confirmation: args.confirmation(),
            token_file: args.token_file,
            sets: args.sets,
            resume_file: args.resume_file,
            expect_node: args.expect_node,
            show_text: args.show_text,
        }),
        Command::Connect(args) => run_connect(&session, &args),
        #[cfg(feature = "tui")]
        Command::Tui(args) => run_tui(&session, &args),
        Command::Guide { command } => run_guide(&session, command),
        Command::SignChallenge {
            claim_body_file,
            expect_node,
        } => session.sign_challenge(&claim_body_file, &expect_node),
        Command::Audit { command } => run_audit(&session, &command),
        Command::Backup {
            command,
            operation_id,
            expect_node,
        } => run_backup(
            &session,
            command,
            operation_id.as_deref(),
            expect_node.as_ref(),
        ),
        Command::Invite { command } => run_invite(&session, command),
        Command::Steward { command } => run_steward(&session, command),
        Command::Member { command } => run_member(&session, command),
        Command::Workspace { command } => run_workspace(&session, command),
        Command::Join(args) => {
            let confirmation = args.confirmation();
            args.gate.target().and_then(|target| {
                session.join(
                    &target,
                    &JoinOptions {
                        invitation: args.invitation,
                        node: args.node,
                        wait: Duration::from_secs(args.wait_secs),
                        confirmation,
                    },
                )
            })
        }
        Command::Pod { command } => run_pod(&session, command),
        Command::Vault { command } => run_vault(&session, command),
        Command::Profile { command } => run_profile(&session, command),
        Command::App { command } => run_app(&session, command),
        Command::Application { command } => run_application(&session, command),
        Command::Installations => session.installations(),
        Command::Attach(args) => run_attach(&session, args),
        Command::Federation { command } => run_federation(&session, command),
        Command::Memory { command } => run_memory(&session, command),
        Command::Export(args) => args.gate.target().and_then(|target| {
            session.export(
                &target,
                &ExportOptions {
                    output: args.output,
                    force: args.force,
                },
            )
        }),
    };
    match result {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            output.error(&err);
            ExitCode::from(err.exit_code())
        }
    }
}

/// Runs a `config` command.
fn run_config(session: &Session, command: ConfigCommand) -> Result<u8, CliError> {
    match command {
        ConfigCommand::Schema => session.config_schema(),
        ConfigCommand::Show => session.config_show(),
        ConfigCommand::Preview(args) => {
            session.config_preview(&args.changes.sets, args.changes.base_revision)
        }
        ConfigCommand::Apply(args) => session.config_apply(&ApplyOptions {
            confirmation: args.confirmation(),
            sets: args.changes.sets,
            base_revision: args.changes.base_revision,
            operation_id: args.operation_id,
        }),
    }
}

/// Runs a `guide` command.
fn run_guide(session: &Session, command: GuideCommand) -> Result<u8, CliError> {
    match command {
        GuideCommand::Describe { include_reserved } => {
            session.guide_describe(GuideDescribeOptions { include_reserved })
        }
        GuideCommand::Check { proposal, plan } => {
            session.guide_check(&GuideCheckOptions { proposal, plan })
        }
        GuideCommand::Apply(args) => session.guide_apply(&GuideApplyOptions {
            confirmation: args.confirmation(),
            plan: args.plan,
            expect_sha256: args.plan_sha256,
        }),
    }
}

/// Runs an `attach` command.
fn run_attach(session: &Session, args: AttachArgs) -> Result<u8, CliError> {
    args.gate.target().and_then(|target| {
        session.attach(
            &target,
            &AttachOptions {
                session: args.session,
                cols: args.cols,
                rows: args.rows,
            },
        )
    })
}

/// Runs a `federation` command.
fn run_federation(session: &Session, command: FederationCommand) -> Result<u8, CliError> {
    match command {
        FederationCommand::Peer {
            command:
                FederationPeerCommand::Add {
                    peer,
                    relay,
                    directions,
                    kinds,
                    operation_id,
                    yes,
                },
        } => session.federation_peer_add(&FederationAddPeerOptions {
            peer,
            relay_url: relay,
            directions,
            allowed_kinds: kinds,
            operation_id,
            confirmation: if yes {
                Confirmation::Assumed
            } else {
                Confirmation::Prompt
            },
        }),
        FederationCommand::Peer {
            command: FederationPeerCommand::List,
        } => session.federation_peer_list(),
        FederationCommand::Peer {
            command:
                FederationPeerCommand::Withdraw {
                    peer,
                    operation_id,
                    yes,
                },
        } => session.federation_peer_withdraw(
            peer,
            operation_id.as_deref(),
            if yes {
                Confirmation::Assumed
            } else {
                Confirmation::Prompt
            },
        ),
        FederationCommand::Send {
            peer,
            message,
            kind,
            recipient_member,
            operation_id,
            yes,
        } => session.federation_send(&FederationSendOptions {
            peer,
            content: message,
            kind,
            recipient_member,
            operation_id,
            confirmation: if yes {
                Confirmation::Assumed
            } else {
                Confirmation::Prompt
            },
        }),
        FederationCommand::Messages => session.federation_messages(),
        FederationCommand::ReleaseHold { operation_id, yes } => session.federation_release_hold(
            operation_id.as_deref(),
            if yes {
                Confirmation::Assumed
            } else {
                Confirmation::Prompt
            },
        ),
    }
}

/// Runs `backup`: a new backup with no subcommand, else `list` or `delete`.
fn run_backup(
    session: &Session,
    command: Option<BackupCommand>,
    operation_id: Option<&str>,
    expect_node: Option<&DidNostr>,
) -> Result<u8, CliError> {
    match command {
        None => session.backup(operation_id, expect_node),
        Some(BackupCommand::List) => session.backup_list(),
        Some(BackupCommand::Delete {
            name,
            operation_id,
            yes,
        }) => session.backup_delete(
            &name,
            operation_id.as_deref(),
            if yes {
                Confirmation::Assumed
            } else {
                Confirmation::Prompt
            },
        ),
    }
}

/// Runs a `memory` command.
fn run_memory(session: &Session, command: MemoryCommand) -> Result<u8, CliError> {
    match command {
        MemoryCommand::Grant {
            command: MemoryGrantCommand::Create(args),
        } => {
            let confirmation = args.confirmation();
            let expiry = match (args.expires_at, args.expires_in) {
                (Some(at), _) => GrantExpiry::At(UnixTime::from_secs(at)),
                (None, Some(span)) => GrantExpiry::In(span),
                (None, None) => {
                    return Err(CliError::Usage(
                        "give --expires-in or --expires-at".to_owned(),
                    ))
                }
            };
            session.memory_grant_create(
                &args.gate.target()?,
                &MemoryGrantOptions {
                    peer: args.peer,
                    grantee: args.grantee,
                    namespaces: args.namespaces,
                    expiry,
                    operation_id: args.operation_id,
                    confirmation,
                },
            )
        }
        MemoryCommand::Grant {
            command: MemoryGrantCommand::List { gate },
        } => session.memory_grant_list(&gate.target()?),
        MemoryCommand::Grant {
            command: MemoryGrantCommand::Revoke(args),
        } => {
            let confirmation = args.confirmation();
            session.memory_grant_revoke(
                &args.gate.target()?,
                args.grant,
                args.operation_id.as_deref(),
                confirmation,
            )
        }
        MemoryCommand::Remote {
            command: MemoryRemoteCommand::Search(args),
        } => ask(
            session,
            args.remote,
            MemoryQuery::Search {
                query: args.query,
                limit: args.limit,
            },
        ),
        MemoryCommand::Remote {
            command: MemoryRemoteCommand::Retrieve(args),
        } => ask(
            session,
            args.remote,
            MemoryQuery::Retrieve { key: args.key },
        ),
        MemoryCommand::Remote {
            command: MemoryRemoteCommand::Show { rumor_id, gate },
        } => session.memory_remote_show(&gate.target()?, &rumor_id),
    }
}

/// Runs `memory remote search` or `retrieve`.
fn ask(session: &Session, remote: MemoryRemoteArgs, query: MemoryQuery) -> Result<u8, CliError> {
    session.memory_remote_ask(
        &remote.gate.target()?,
        &MemoryAskOptions {
            peer: remote.peer,
            grantor: remote.grantor,
            grantor_origin: remote.grantor_origin,
            namespace: remote.namespace,
            query,
            wait: Duration::from_secs(remote.wait_secs),
        },
    )
}

/// Runs an `invite` command.
fn run_invite(session: &Session, command: InviteCommand) -> Result<u8, CliError> {
    match command {
        InviteCommand::Create {
            did,
            expires_in,
            connect,
            operation_id,
            expect_node,
        } => session.invite_create(&InviteOptions {
            subject: did,
            expires_in,
            operation_id,
            expect_node,
            gate: connect,
        }),
        InviteCommand::List => session.invite_list(),
        InviteCommand::Revoke {
            invitation,
            operation_id,
        } => session.invite_revoke(&invitation, operation_id.as_deref()),
    }
}

/// Runs a `steward` command.
fn run_steward(session: &Session, command: StewardCommand) -> Result<u8, CliError> {
    match command {
        StewardCommand::Invite {
            subject,
            gate,
            expires_in,
            operation_id,
            expect_node,
        } => gate.target().and_then(|target| {
            session.steward_invite(
                &target,
                &StewardInviteOptions {
                    subject,
                    expires_in,
                    operation_id,
                    expect_node,
                },
            )
        }),
    }
}

/// Runs a `member` command.
fn run_member(session: &Session, command: MemberCommand) -> Result<u8, CliError> {
    match command {
        MemberCommand::List => session.member_list(),
        MemberCommand::Show { did } => session.member_show(&did),
        MemberCommand::Suspend(args) => session.member_suspend(&SuspendOptions {
            member: args.member.did,
            confirmation: args.member.confirmation(),
            operation_id: args.member.operation_id,
            wait: args.wait.map(Duration::from_secs),
        }),
        MemberCommand::Resume(args) => {
            session.member_resume(&args.did, args.operation_id.as_deref(), args.confirmation())
        }
        MemberCommand::Archive(args) => {
            session.member_archive(&args.did, args.operation_id.as_deref(), args.confirmation())
        }
        MemberCommand::Remove(args) => session.member_remove(&RemoveOptions {
            member: args.member.did,
            confirmation: args.member.confirmation(),
            operation_id: args.member.operation_id,
            require_archive: !args.no_archive,
        }),
        MemberCommand::Repair(args) => {
            session.member_repair(&args.did, args.operation_id.as_deref(), args.confirmation())
        }
        MemberCommand::Cancel(args) => {
            session.member_cancel(&args.did, args.operation_id.as_deref(), args.confirmation())
        }
        MemberCommand::WipeWorkspace(args) => {
            session.member_wipe_workspace(&WipeWorkspaceOptions {
                confirmation: args.confirmation(),
                member: args.did,
                slot: args.slot,
                quarantined: args.quarantined,
                operation_id: args.operation_id,
            })
        }
        MemberCommand::ReleaseWorkspace(args) => {
            session.member_release_workspace(&ReleaseWorkspaceOptions {
                confirmation: args.confirmation(),
                member: args.did,
                reason: args.reason,
                operation_id: args.operation_id,
            })
        }
    }
}

/// Runs a `workspace` command.
fn run_workspace(session: &Session, command: WorkspaceCommand) -> Result<u8, CliError> {
    match command {
        WorkspaceCommand::List => session.workspace_list(),
        WorkspaceCommand::Reinstate(args) => session.workspace_reinstate(
            &args.slot,
            args.operation_id.as_deref(),
            args.confirmation(),
        ),
    }
}

/// Runs a `profile` command.
fn run_profile(session: &Session, command: ProfileCommand) -> Result<u8, CliError> {
    match command {
        ProfileCommand::Init { replace, gate } => gate
            .target()
            .and_then(|target| session.profile_init(&target, ProfileInitOptions { replace })),
        ProfileCommand::Show { did, gate } => gate
            .target()
            .and_then(|target| session.profile_show(&target, &did)),
    }
}

/// Runs `app schedule`.
fn run_app_schedule(session: &Session, args: ScheduleArgs) -> Result<u8, CliError> {
    let installation = args.installation;
    let (target, options) = match args.action {
        ScheduleAction::Show { gate } => {
            return session.app_schedule_show(&gate.target()?, &installation);
        }
        ScheduleAction::Set(set) => {
            let confirmation = set.confirmation();
            // Without --tz the schedule keeps the zone it is read in now
            // (`--tz UTC` resets it): the wire reads an absent zone as UTC,
            // so the client asks and sends the zone it means.
            let target = set.gate.target()?;
            let zone = match &set.tz {
                Some(tz) => tz.clone(),
                None => session.app_schedule_zone(&target, &installation)?,
            };
            (
                target,
                ScheduleOptions {
                    command: ScheduleCommand::Set {
                        calendar: with_zone(set.calendar, Some(&zone))?,
                        missed: set.missed,
                    },
                    operation_id: set.operation_id,
                    confirmation,
                },
            )
        }
        ScheduleAction::Pause(toggle) => {
            let confirmation = toggle.confirmation();
            (
                toggle.gate.target()?,
                ScheduleOptions {
                    command: ScheduleCommand::Pause,
                    operation_id: toggle.operation_id,
                    confirmation,
                },
            )
        }
        ScheduleAction::Resume(toggle) => {
            let confirmation = toggle.confirmation();
            (
                toggle.gate.target()?,
                ScheduleOptions {
                    command: ScheduleCommand::Resume,
                    operation_id: toggle.operation_id,
                    confirmation,
                },
            )
        }
    };
    session.app_schedule_change(&target, &installation, &options)
}

/// Runs `app secret`.
fn run_app_secret(session: &Session, command: SecretCommand) -> Result<u8, CliError> {
    match command {
        SecretCommand::List(list) => {
            session.app_secret_list(&list.gate.target()?, &list.installation)
        }
        SecretCommand::Set(set) => {
            let confirmation = set.confirmation();
            session.app_secret_set(
                &set.gate.target()?,
                &set.installation,
                &SecretSetOptions {
                    name: set.name,
                    node: set.node,
                    source: set.file.map_or(SecretSource::Stdin, SecretSource::File),
                    confirmation,
                },
            )
        }
        SecretCommand::Delete(delete) => {
            let confirmation = delete.confirmation();
            session.app_secret_delete(
                &delete.gate.target()?,
                &delete.installation,
                &SecretDeleteOptions {
                    name: delete.name,
                    operation_id: delete.operation_id,
                    confirmation,
                },
            )
        }
    }
}

/// Runs an `app` command.
fn run_app(session: &Session, command: AppCommand) -> Result<u8, CliError> {
    match command {
        AppCommand::Capabilities { gate } => session.app_capabilities(&gate.target()?),
        AppCommand::Start(a) => {
            let confirmation = a.confirmation();
            session.app_service(
                &a.gate.target()?,
                &a.installation,
                ServiceAction::Start,
                a.operation_id.as_deref(),
                confirmation,
            )
        }
        AppCommand::Stop(a) => {
            let confirmation = a.confirmation();
            session.app_service(
                &a.gate.target()?,
                &a.installation,
                ServiceAction::Stop,
                a.operation_id.as_deref(),
                confirmation,
            )
        }
        AppCommand::Invoke { options: a, tool } => {
            if !a.yes {
                return Err(CliError::Usage(
                    "app invoke reads JSON on stdin and requires --yes".into(),
                ));
            }
            session.app_invoke(
                &a.gate.target()?,
                &a.installation,
                &tool,
                a.operation_id.as_deref(),
            )
        }
        AppCommand::Mcp { installation, gate } => session.app_mcp(&gate.target()?, &installation),
        AppCommand::Catalogue { gate } => session.app_catalogue(&gate.target()?),
        AppCommand::Install(args) => {
            let confirmation = args.confirmation();
            session.app_install(
                &args.gate.target()?,
                &InstallOptions {
                    application: args.application,
                    schedule_secs: args.schedule_secs,
                    calendar: args
                        .calendar
                        .map(|calendar| with_zone(calendar, args.tz.as_deref()))
                        .transpose()?,
                    missed: args.missed,
                    workspace: args.workspace,
                    operation_id: args.operation_id,
                    confirmation,
                },
            )
        }
        AppCommand::List { gate } => session.app_list(&gate.target()?),
        AppCommand::Show { installation, gate } => session.app_show(&gate.target()?, &installation),
        AppCommand::Jobs { installation, gate } => session.app_jobs(&gate.target()?, &installation),
        AppCommand::Run(args) => {
            let confirmation = args.confirmation();
            session.app_run(
                &args.gate.target()?,
                &args.installation,
                args.period,
                args.operation_id.as_deref(),
                confirmation,
            )
        }
        AppCommand::Schedule(args) => run_app_schedule(session, args),
        AppCommand::Egress { installation, gate } => {
            session.app_egress(&gate.target()?, &installation)
        }
        AppCommand::EgressConsent(args) => {
            let confirmation = args.confirmation();
            session.app_egress_consent(&args.gate.target()?, &args.installation, confirmation)
        }
        AppCommand::Secret(command) => run_app_secret(session, command),
        AppCommand::Withdraw(args) => {
            let confirmation = args.confirmation();
            session.app_withdraw(
                &args.gate.target()?,
                &args.installation,
                args.operation_id.as_deref(),
                confirmation,
            )
        }
        AppCommand::Cleanup(args) => {
            let confirmation = args.confirmation();
            session.app_cleanup(&args.gate.target()?, &args.installation, confirmation)
        }
        AppCommand::Resume(args) => {
            let confirmation = args.confirmation();
            session.app_resume(
                &args.gate.target()?,
                &args.installation,
                args.operation_id.as_deref(),
                confirmation,
            )
        }
    }
}

/// Runs an `application` command.
fn run_application(session: &Session, command: ApplicationCommand) -> Result<u8, CliError> {
    let action = |args: ApplicationArgs, action: ApplicationAction| {
        session.application_action(
            &args.application,
            action,
            args.operation_id.as_deref(),
            args.confirmation(),
        )
    };
    match command {
        ApplicationCommand::Add(args) => session.application_add(
            &args.manifest,
            EgressApproval {
                external: args.approve_egress.contains(&EgressClass::External),
                lan: args.approve_egress.contains(&EgressClass::Lan),
                actuation: args.approve_egress.contains(&EgressClass::Actuation),
            },
            args.operation_id.as_deref(),
            args.confirmation(),
        ),
        ApplicationCommand::Egress(args) => session.application_egress(
            &args.application,
            EgressApproval {
                external: args.external == OnOff::On,
                lan: args.lan == Some(OnOff::On),
                actuation: args.actuation == Some(OnOff::On),
            },
            args.operation_id.as_deref(),
            args.confirmation(),
        ),
        ApplicationCommand::List => session.application_list(),
        ApplicationCommand::Withdraw(args) => action(args, ApplicationAction::Withdraw),
        ApplicationCommand::Approve(args) => action(args, ApplicationAction::Approve),
        ApplicationCommand::Disable(args) => action(args, ApplicationAction::Disable),
    }
}

/// Runs a `vault` command.
fn run_vault(session: &Session, command: VaultCommand) -> Result<u8, CliError> {
    let (which, args) = match command {
        VaultCommand::Push(args) => ("push", args),
        VaultCommand::Pull(args) => ("pull", args),
        VaultCommand::Sync(args) => ("sync", args),
        VaultCommand::Status(args) => ("status", args),
        VaultCommand::Repair(args) => ("repair", args),
    };
    let options = VaultOptions {
        dir: args.dir,
        name: args.name,
        include_obsidian_config: args.include_obsidian_config,
    };
    let target = args.gate.target()?;
    match which {
        "push" => session.vault_push(&target, &options),
        "pull" => session.vault_pull(&target, &options),
        "sync" => session.vault_sync(&target, &options),
        "repair" => session.vault_repair(&target, &options),
        _ => session.vault_status(&target, &options),
    }
}

/// Runs a `pod` command.
fn run_pod(session: &Session, command: PodCommand) -> Result<u8, CliError> {
    match command {
        PodCommand::Ls { path, gate } => session.pod_ls(&gate.target()?, &path),
        PodCommand::Get { path, output, gate } => {
            session.pod_get(&gate.target()?, &path, output.as_deref())
        }
        PodCommand::Put(args) => {
            let (options, gate) = args.into_parts();
            session.pod_put(&gate.target()?, &options)
        }
        PodCommand::Rm(args) => {
            let confirmation = args.confirmation();
            session.pod_rm(&args.gate.target()?, &args.path, confirmation)
        }
        PodCommand::Acl {
            command: AclCommand::Get { path, output, gate },
        } => session.pod_acl_get(&gate.target()?, &path, output.as_deref()),
        PodCommand::Acl {
            command: AclCommand::Put(args),
        } => {
            let (options, gate) = args.into_parts();
            session.pod_acl_put(&gate.target()?, &options)
        }
    }
}

fn run_audit(session: &Session, command: &AuditCommand) -> Result<u8, CliError> {
    match *command {
        AuditCommand::Checkpoint => session.audit_checkpoint(),
        AuditCommand::Tail { after, limit } => session.audit_tail(after, limit),
    }
}

#[cfg(feature = "tui")]
#[derive(Debug, Args)]
struct TuiArgs {
    /// SSH destination (`user@host` or SSH config alias) to forward the node's
    /// loopback admin port over a private Unix socket.
    #[arg(long, value_name = "DESTINATION")]
    ssh: Option<String>,

    /// Remote loopback admin port forwarded when `--ssh` is given.
    #[arg(long, default_value_t = 7460, value_name = "PORT")]
    admin_port: u16,

    /// The exchange directory the host flow printed, as for `stratum connect`.
    /// With `--ssh`, the TUI then also makes the host check
    /// (`stratum-deploy check-node`, on connect and on each reconnect), taking
    /// the node account from its `settled.json`. Without it the host check is
    /// not made and the screen says so; for a node not deployed by the host
    /// flow.
    #[arg(long, value_name = "DIR", requires = "ssh")]
    exchange: Option<String>,

    /// Expected node DID to pin before any signed request.
    #[arg(long, value_name = "DID")]
    expect_node: Option<DidNostr>,

    /// Optional file to append redacted request debug lines to (none written
    /// by default).
    #[arg(long, value_name = "FILE")]
    debug_log: Option<PathBuf>,

    /// Skip the start-up splash. It is also skipped on terminals smaller than
    /// 64 by 18 or when `STRATUM_NO_SPLASH` or `NO_COLOR` is non-empty.
    /// The TUI requires interactive input and output and refuses `TERM=dumb`.
    #[arg(long)]
    no_splash: bool,

    /// Read the System and Activity panels from this SSH host instead of the node host.
    #[arg(long, value_name = "DESTINATION")]
    telemetry_ssh: Option<String>,
    /// HTTPS member gate to open from the Coding tab.
    #[arg(long, requires = "member_key_file")]
    member_origin: Option<CanonicalOrigin>,
    /// Member key for Coding workspace attach, separate from the operator key.
    #[arg(long, requires = "member_origin", value_name = "FILE")]
    member_key_file: Option<PathBuf>,
}

#[cfg(feature = "tui")]
fn run_tui(session: &Session, args: &TuiArgs) -> Result<u8, CliError> {
    let mut options = stratum_node_cli::TuiOptions::default();
    options.ssh.clone_from(&args.ssh);
    options.admin_port = args.admin_port;
    options.exchange.clone_from(&args.exchange);
    options.expect_node = args.expect_node;
    options.debug_log.clone_from(&args.debug_log);
    options.no_splash = args.no_splash;
    options.telemetry_ssh.clone_from(&args.telemetry_ssh);
    options.member_origin.clone_from(&args.member_origin);
    options.member_key_file.clone_from(&args.member_key_file);
    session.tui(&options)
}
