//! The host half of the split claim: stages S6, S8, S9 and S10.
//!
//! The host flow asks the node for a claim challenge for the operator's DID,
//! puts it in the exchange directory for the operator's machine to sign, checks
//! what comes back with the node's own request verifier, and only then submits
//! it with the bootstrap token, which it reads into its own memory and sends
//! to the node's loopback admin API and nowhere else. Contract: rows GD40 to
//! GD46 of `docs/expectations/guided-deployment.md`.
//!
//! **Nothing here has been run on a host.** The stages are tested against a
//! fake host, a node built on the real store, and a stand-in operator that
//! signs with the client library.
//!
//! The four stages, in order:
//!
//! - **S6 node up** starts the node project, waits for `/readyz`, requires an
//!   unclaimed node (`unconfigured`, revision 0) and records the node's DID.
//!   That record is what every later check compares with (row `GD40a`).
//! - **S8 claim** is the split claim itself.
//! - **S9 origin restart** restarts the node so the pod server reads the
//!   canonical origin, and waits until `/readyz` shows the pod server
//!   reachable (GD46).
//! - **S10 signer recipients** sets the signer's recipient list to the public
//!   recipient already named in `backup.age_recipients` (GD45). A list equal
//!   to it is left alone, an empty one is set, and a different one is shown
//!   and left alone unless `--replace-signer-recipients` is given.
//!
//! Every stage is resumable and checks before it acts. The token appears in
//! this module only inside `read_token` and the one [`NodeApi::claim`] call.
//!
//! **Who answers on the port.** The node's identity and its state come from
//! `/readyz`, which any process that holds the port can fake. So before the
//! flow asks for a challenge, before it reads the token and again just before
//! it sends the token, a check reads the kernel's table of
//! listening sockets and requires that every socket that could answer
//! `127.0.0.1:<port>` belongs to the node daemon account (the node's rootless
//! daemon publishes the port as that account). Nothing is sent otherwise. The
//! check cannot close the gap between the check and the connect: a process
//! that takes the port in those milliseconds, after the node's own socket is
//! gone, is not seen. A rootful engine, whose published port belongs to root,
//! is refused. No public identity file of the node exists on its state volume
//! (its DID is held by the signer), so the DID the host pinned at S6 is
//! compared with what `/readyz` says, and the socket owner is what ties that
//! answer to the node.

use std::io::Read as _;

use stratum_node_config::exchange::{
    initial_config_sha256, parse_authorization, ChallengeFile, ResultFile, SettledFile,
    AUTHORIZATION_FILE, CHALLENGE_FILE, EXCHANGE_VERSION, RESULT_FILE, SETTLED_FILE,
};
use stratum_node_config::{preview, schema, Change};
use stratum_node_core::{
    verify_request, ClaimBody, DidNostr, ExpectedRequest, RequestPolicy, UnixTime,
    VerifyRequestError,
};
use zeroize::Zeroizing;

use crate::error::DeployError;
use crate::exchange::{ExchangeDir, ExchangeRoot};
use crate::exec::{Command, Executor};
use crate::facts::Facts;
use crate::instance::Instance;
use crate::names::AgeRecipient;
use crate::node::{NodeApi, NodeError, Token, CLAIM_PATH};
use crate::stages::{wrapper, Check, Effect, Env, Options};
use crate::state::{Record, Status, Store};
use crate::ui::Ui;

/// How long the flow waits between two looks at a file or at `/readyz`.
const POLL_SECS: u64 = 2;
/// How many looks at `/readyz` before a start or a restart is called failed.
const READY_POLLS: u32 = 60;
/// The node's challenge lifetime, which is also how long the oldest of a
/// full set of challenges can still hold the cap.
const CHALLENGE_TTL_SECS: u64 = 300;
/// The name of the saved claim request in the state directory.
pub const SAVED_REQUEST: &str = "stratum-deploy.claim-request";
/// The version of the saved claim request.
const SAVED_VERSION: u32 = 1;
/// The host's own copy of the challenge it issued, in the root-only state
/// directory. The copy in the exchange directory belongs to the operator's
/// login and is never trusted: a reused challenge is read from here.
pub const CHALLENGE_COPY: &str = "stratum-deploy.claim-challenge";
/// The node's path to its bootstrap token, inside its container.
const TOKEN_PATH: &str = "node:/var/lib/stratum/state/bootstrap-token";

/// What the claim phase needs beyond the G2 options.
#[derive(Debug, Clone)]
pub struct ClaimOptions {
    /// The initial `node.name`, or `None` to keep the seed's.
    pub node_name: Option<String>,
    /// The initial `node.canonical_origin` (an `https://` origin), or `None`
    /// when there is no public name yet. It is fixed when the first member
    /// joins.
    pub canonical_origin: Option<String>,
    /// Where the exchange directory is made, and for whom.
    pub exchange: ExchangeRoot,
    /// Allows stage S10 to replace a signer recipient list that is not empty
    /// and differs from the backup recipient (`--replace-signer-recipients`).
    /// `--yes` never does.
    pub replace_signer_recipients: bool,
    /// The operator's login, for the command printed for their machine.
    pub operator_login: String,
}

/// The stages of the claim phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ClaimStage {
    /// S6: start the node, wait for it, record its DID.
    NodeUp,
    /// S8: the split claim.
    Claim,
    /// S9: restart for the canonical origin and wait for the pod server.
    OriginRestart,
    /// S10: the signer's recipients.
    SignerRecipients,
}

/// The claim phase's stages, in order.
pub const CLAIM_STAGES: [ClaimStage; 4] = [
    ClaimStage::NodeUp,
    ClaimStage::Claim,
    ClaimStage::OriginRestart,
    ClaimStage::SignerRecipients,
];

impl ClaimStage {
    /// The id used in the state file.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::NodeUp => "node_up",
            Self::Claim => "claim",
            Self::OriginRestart => "origin_restart",
            Self::SignerRecipients => "signer_recipients",
        }
    }

    /// A short title.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::NodeUp => "S6 node up: start the node and record its identity",
            Self::Claim => "S8 claim: the host half of the split claim",
            Self::OriginRestart => "S9 restart for the canonical origin",
            Self::SignerRecipients => "S10 signer recipients",
        }
    }

    /// What the stage does and why.
    #[must_use]
    pub fn what(self) -> &'static str {
        match self {
            Self::NodeUp => "Starts the node project and waits until the node answers. It must report `unconfigured` at revision 0; its DID is then written to the state file. Every later check compares the node with that DID, so a different node, or a node claimed in between, is noticed. From this stage until the claim, whoever can read the bootstrap token (root, and the node daemon account) can claim the node, so the claim follows at once.",
            Self::Claim => "Asks the node for a claim challenge for your public key, with the initial node name, canonical origin and backup recipient. The challenge and the change list go to the exchange directory, a directory this flow creates for your own login. Your machine checks them against its own derivation of the configuration and signs the claim there; your key never comes to this host. This flow then checks the signature with the node's own request verifier, for exactly the request it will send, and submits it with the bootstrap token, which it reads into its own memory and sends only to the node's loopback API. The token is never written to a file, a command line or the screen. The operator seat cannot be moved to another key: a lost key, or a claim made with the wrong key, means a new node.",
            Self::OriginRestart => "The canonical origin is read when the node starts, so the node is restarted after the claim and the flow waits until `/readyz` shows the pod server reachable.",
            Self::SignerRecipients => "Reads the signer's export recipient list and, when it is empty, sets it to the same public recipient as `backup.age_recipients`, by the signer's one-off recipients command, as the node account. A list that already is exactly that recipient is left alone. A different, non-empty list is shown and left alone: replacing it needs --replace-signer-recipients, which --yes does not imply. Without a list a backup is refused.",
        }
    }
}

/// The claim phase's environment: the G2 one plus the node and the options.
pub struct ClaimEnv<'a, 'u> {
    /// Facts, commands, the screen, the instance and the state record.
    pub env: Env<'a, 'u>,
    /// The node's admin API.
    pub node: &'a dyn NodeApi,
    /// The claim options.
    pub copts: &'a ClaimOptions,
}

impl std::fmt::Debug for ClaimEnv<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaimEnv").finish_non_exhaustive()
    }
}

/// The saved claim request (GD43c): what must be sent again, byte for byte,
/// after a lost response. It holds no token and is kept in the root-only state
/// directory until the result is known.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedClaim {
    version: u32,
    url: String,
    authorization: String,
    claim_body: String,
}

fn saved_claim(store: &Store) -> Result<Option<SavedClaim>, DeployError> {
    let Some(bytes) = store.read_aux(SAVED_REQUEST)? else {
        return Ok(None);
    };
    let saved: SavedClaim = serde_json::from_slice(&bytes).map_err(|_| {
        DeployError::failed(format!(
            "the saved claim request {} is not understood; it was not used. Move it aside to start the claim again",
            store.aux_path(SAVED_REQUEST).display()
        ))
    })?;
    if saved.version != SAVED_VERSION {
        return Err(DeployError::failed(
            "the saved claim request is of another version; it was not used",
        ));
    }
    Ok(Some(saved))
}

fn claim_url(inst: &Instance) -> String {
    format!("http://127.0.0.1:{}{CLAIM_PATH}", inst.node_port)
}

fn operator_did(rec: &Record) -> Result<DidNostr, DeployError> {
    rec.input("operator_did")
        .and_then(|d| d.parse().ok())
        .ok_or_else(|| {
            DeployError::failed("the operator's DID is not recorded: run stage S1 first")
        })
}

fn recorded_node(rec: &Record) -> Option<DidNostr> {
    rec.input("node_did").and_then(|d| d.parse().ok())
}

/// Runs the claim phase.
///
/// # Errors
/// The error carries the exit status, as for [`crate::runner::run`].
#[expect(
    clippy::too_many_arguments,
    reason = "one runner step needs the whole environment; a wrapper struct would only rename these"
)]
pub fn run(
    facts: &dyn Facts,
    exec: &mut dyn Executor,
    node: &dyn NodeApi,
    ui: &mut Ui<'_>,
    store: &Store,
    opts: &Options,
    copts: &ClaimOptions,
    inst: &Instance,
) -> Result<(), DeployError> {
    if let Some(origin) = &copts.canonical_origin {
        stratum_node_core::check_https_origin(origin).map_err(|err| {
            DeployError::refused(format!("the canonical origin is not acceptable: {err}"))
        })?;
    }
    if let Some(name) = &copts.node_name {
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err(DeployError::refused(
                "the node name may hold only letters, digits, dots, underscores and hyphens, at most 64",
            ));
        }
    }
    let _lock = if opts.dry_run {
        None
    } else {
        Some(store.lock()?)
    };
    let mut rec = store.load()?;
    for stage in CLAIM_STAGES {
        run_stage(
            stage, facts, exec, node, ui, store, opts, copts, inst, &mut rec,
        )?;
    }
    ui.line("")?;
    ui.line("The host half of the claim is done. The first backup and the first invitation are made from your machine by `stratum connect`; the terminal interface is not built yet.")?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "one runner step needs the whole environment; a wrapper struct would only rename these"
)]
fn run_stage(
    stage: ClaimStage,
    facts: &dyn Facts,
    exec: &mut dyn Executor,
    node: &dyn NodeApi,
    ui: &mut Ui<'_>,
    store: &Store,
    opts: &Options,
    copts: &ClaimOptions,
    inst: &Instance,
    rec: &mut Record,
) -> Result<(), DeployError> {
    // A `settled.json` left by an earlier run is not evidence about this one:
    // the first stage of a run takes it away, and only the end of the run
    // writes a new one.
    if stage == ClaimStage::NodeUp && !opts.dry_run {
        forget_settled(copts, inst, rec)?;
    }
    run_stage_inner(stage, facts, exec, node, ui, store, opts, copts, inst, rec)?;
    // The node has been claimed and restarted (or needed no restart): say so to
    // the operator's machine, which waits for this before it sends a signed
    // request through its forward.
    if stage == ClaimStage::OriginRestart && !opts.dry_run && rec.input("claimed_by").is_some() {
        let mut c = ClaimEnv {
            env: Env {
                facts,
                exec,
                ui,
                inst,
                opts,
                rec,
                store,
            },
            node,
            copts,
        };
        write_settled(&mut c)?;
    }
    Ok(())
}

/// Removes the [`SETTLED_FILE`] of an earlier run, if the exchange directory
/// this flow made is still there.
fn forget_settled(copts: &ClaimOptions, inst: &Instance, rec: &Record) -> Result<(), DeployError> {
    if let Some(identity) = rec.input("exchange_dir") {
        if let Some(dir) = copts.exchange.adopt(&inst.name, identity)? {
            dir.remove(SETTLED_FILE)?;
        }
    }
    Ok(())
}

/// Writes [`SETTLED_FILE`], only after the port's owner and the node's DID
/// have been checked now.
fn write_settled(c: &mut ClaimEnv<'_, '_>) -> Result<(), DeployError> {
    check_listener_owner(c)?;
    let pinned = recorded_node(c.env.rec).ok_or_else(|| {
        DeployError::failed("the node's DID is not recorded: stage S6 has not run")
    })?;
    let ready = c
        .node
        .readyz()
        .map_err(|err| DeployError::failed(format!("the node did not answer: {err}")))?;
    if ready.node_did != pinned {
        return Err(another_node(c, pinned, ready.node_did));
    }
    let dir = open_exchange(c)?;
    let file = SettledFile {
        version: EXCHANGE_VERSION,
        node_did: pinned,
        node_account: Some(c.env.inst.node_user.clone()),
        written_at: Some(UnixTime::from_secs(c.env.facts.now_unix())),
    };
    dir.write(SETTLED_FILE, &file.to_bytes())?;
    c.env.ui.line(&format!(
        "  {SETTLED_FILE}: written in {} (the operator's machine waits for it)",
        dir.path().display()
    ))
}

#[expect(
    clippy::too_many_arguments,
    reason = "one runner step needs the whole environment; a wrapper struct would only rename these"
)]
fn run_stage_inner(
    stage: ClaimStage,
    facts: &dyn Facts,
    exec: &mut dyn Executor,
    node: &dyn NodeApi,
    ui: &mut Ui<'_>,
    store: &Store,
    opts: &Options,
    copts: &ClaimOptions,
    inst: &Instance,
    rec: &mut Record,
) -> Result<(), DeployError> {
    let mut c = ClaimEnv {
        env: Env {
            facts,
            exec,
            ui,
            inst,
            opts,
            rec,
            store,
        },
        node,
        copts,
    };
    c.env.ui.line(&format!("\n{}", stage.title()))?;
    let recorded = c.env.rec.stage(stage.id());
    match check(stage, &mut c)? {
        Check::Done => {
            c.env.ui.line("  already done")?;
            if recorded != Some(Status::Done) && !opts.dry_run {
                c.env
                    .rec
                    .set_stage(stage.id(), Status::Done, facts.now_unix());
                store.save(c.env.rec)?;
            }
            return Ok(());
        }
        Check::Unknown(reason) => {
            c.env.ui.line(&format!("  cannot be checked: {reason}"))?;
            show_plan(stage, &mut c)?;
            if opts.dry_run {
                return Ok(());
            }
        }
        Check::Pending(reason) => {
            if recorded == Some(Status::Done) {
                c.env
                    .ui
                    .line(&format!("  DRIFT: recorded as done, but now: {reason}"))?;
            } else {
                c.env.ui.line(&format!("  to do: {reason}"))?;
            }
            show_plan(stage, &mut c)?;
            if opts.dry_run {
                return Ok(());
            }
            if recorded == Some(Status::Done)
                && !c.env.ui.strict_yes_no(
                    "The host has drifted from what was recorded. Do this stage again?",
                )?
            {
                return Err(DeployError::stopped(
                    "stopped at your answer; nothing further was done",
                ));
            }
        }
    }
    if !c.env.ui.yes_no("Go ahead with this stage?")? {
        return Err(DeployError::stopped(
            "stopped at your answer; nothing further was done",
        ));
    }
    match execute(stage, &mut c) {
        Ok(()) => {
            c.env
                .rec
                .set_stage(stage.id(), Status::Done, facts.now_unix());
            store.save(c.env.rec)?;
            c.env.ui.line("  done")
        }
        Err(err) => {
            if err.exit_code() != 3 {
                c.env
                    .rec
                    .set_stage(stage.id(), Status::Failed, facts.now_unix());
                store.save(c.env.rec)?;
            }
            Err(err)
        }
    }
}

fn show_plan(stage: ClaimStage, c: &mut ClaimEnv<'_, '_>) -> Result<(), DeployError> {
    c.env.ui.block(2, "what and why:")?;
    c.env.ui.block(4, stage.what())?;
    c.env.ui.block(2, "commands and changes:")?;
    for line in preview_lines(stage, c) {
        c.env.ui.line(&format!("    {line}"))?;
    }
    Ok(())
}

fn preview_lines(stage: ClaimStage, c: &ClaimEnv<'_, '_>) -> Vec<String> {
    let name = &c.env.inst.name;
    match stage {
        ClaimStage::NodeUp => vec![wrapper(&c.env, &["node", "up", "-d"], Effect::Changes).display()],
        ClaimStage::Claim => vec![
            "(no command for the challenge: an unsigned request to the node's loopback admin API)".to_owned(),
            format!("create the exchange directory for `{name}` (mode 0700, owned by {}), write challenge.json", c.copts.operator_login),
            "wait for the signed request from your machine, verify it, save it in the state directory".to_owned(),
            format!(
                "{}   (the output is read into memory, never shown or stored)",
                wrapper(&c.env, &["node", "cp", TOKEN_PATH, "-"], Effect::Reads).display()
            ),
            "submit the claim to the node's loopback admin API and write result.json".to_owned(),
        ],
        ClaimStage::OriginRestart => {
            vec![wrapper(&c.env, &["node", "restart", "node"], Effect::Changes).display()]
        }
        ClaimStage::SignerRecipients => {
            let mut lines = vec![signer_command(c, "show", None).display()];
            if let Ok(recipient) = recorded_recipient(c) {
                lines.push(format!(
                    "{}   (only if the list is empty{})",
                    signer_command(c, "set", Some(&recipient)).display(),
                    if c.copts.replace_signer_recipients {
                        ", or differs: --replace-signer-recipients was given"
                    } else {
                        "; a different list is shown and left alone unless --replace-signer-recipients is given"
                    }
                ));
            }
            lines
        }
    }
}

fn check(stage: ClaimStage, c: &mut ClaimEnv<'_, '_>) -> Result<Check, DeployError> {
    match stage {
        ClaimStage::NodeUp => check_node_up(c),
        ClaimStage::Claim => check_claim(c),
        ClaimStage::OriginRestart => Ok(check_restart(c)),
        ClaimStage::SignerRecipients => check_recipients(c),
    }
}

fn execute(stage: ClaimStage, c: &mut ClaimEnv<'_, '_>) -> Result<(), DeployError> {
    match stage {
        ClaimStage::NodeUp => execute_node_up(c),
        ClaimStage::Claim => execute_claim(c),
        ClaimStage::OriginRestart => execute_restart(c),
        ClaimStage::SignerRecipients => execute_recipients(c),
    }
}

// ---------------------------------------------------------------- S6

fn check_node_up(c: &mut ClaimEnv<'_, '_>) -> Result<Check, DeployError> {
    let Some(recorded) = recorded_node(c.env.rec) else {
        return Ok(Check::Pending("the node's DID is not recorded".to_owned()));
    };
    match c.node.readyz() {
        Ok(ready) if ready.node_did == recorded => Ok(Check::Done),
        Ok(ready) => Err(another_node(c, recorded, ready.node_did)),
        Err(err) => Ok(Check::Pending(format!(
            "the node's identity is recorded, but {err}"
        ))),
    }
}

fn execute_node_up(c: &mut ClaimEnv<'_, '_>) -> Result<(), DeployError> {
    let cmd = wrapper(&c.env, &["node", "up", "-d"], Effect::Changes);
    let out = c
        .env
        .exec
        .run(&cmd)
        .map_err(|e| DeployError::failed(format!("{}: {}", cmd.display(), e.kind())))?;
    if !out.success() {
        c.env
            .ui
            .external(4, &format!("{}{}", out.stdout, out.stderr))?;
        return Err(DeployError::failed(format!(
            "{} exited {}",
            cmd.display(),
            out.code
        )));
    }
    // Not `unconfigured` is not the same as claimed: a node whose signer has not
    // answered yet reports `degraded` at revision 0. Wait for one or the other.
    let ready = wait_ready(c, |r| r.status == "unconfigured" || is_claimed(r))?;
    // What `/readyz` says counts only when the node itself said it.
    check_listener_owner(c)?;
    if let Some(recorded) = recorded_node(c.env.rec) {
        // The pin is made once. A resume compares and never overwrites it.
        if ready.node_did != recorded {
            return Err(another_node(c, recorded, ready.node_did));
        }
        let ours = c.env.rec.input("claimed_by").is_some() || saved_claim(c.env.store)?.is_some();
        if is_claimed(&ready) && !ours {
            return Err(already_claimed(c));
        }
        if !is_claimed(&ready) && c.env.rec.input("claimed_by").is_some() {
            return Err(DeployError::failed(
                "this flow recorded the claim of this node, but it now reports `unconfigured` at revision 0 with the same identity. The state it keeps may have been replaced. Nothing was changed and nothing was sent; do not delete anything, and check the node's state volume",
            ));
        }
        return c
            .env
            .ui
            .line("  the node is up and is the node recorded at the start; its recorded identity was kept");
    }
    if is_claimed(&ready) {
        return Err(already_claimed(c));
    }
    c.env.rec.set_input("node_did", &ready.node_did.to_string());
    c.env.store.save(c.env.rec)?;
    c.env
        .ui
        .line(&format!("  recorded the node's DID: {}", ready.node_did))
}

/// The refusal for a node whose identity is not the recorded one.
fn another_node(c: &ClaimEnv<'_, '_>, recorded: DidNostr, found: DidNostr) -> DeployError {
    DeployError::refused(format!(
        "the node at 127.0.0.1:{} reports {found}, not {recorded}, the node this flow started. It is another node, or the state volume was replaced. Nothing was sent and nothing was changed. If the volume was replaced on purpose, move the state file aside and run the flow again",
        c.env.inst.node_port
    ))
}

/// Refuses unless every listening socket that could answer
/// `127.0.0.1:<node port>` belongs to the node daemon account (GD41).
///
/// The bootstrap token is the only secret a local process could use to take the
/// node, and it goes to whatever answers on that port. The owner column of the
/// kernel's socket table is the one fact about the listener that the listener
/// cannot choose, so it is the one that is checked: no listener, a listener of
/// another user, or two owners are all refusals, and a rootful engine's
/// root-owned proxy is one of them. Nothing is sent, and the token is not
/// read, when this fails.
fn check_listener_owner(c: &ClaimEnv<'_, '_>) -> Result<(), DeployError> {
    listener_owner(c.env.facts, &c.env.inst.node_user, c.env.inst.node_port).map(|_| ())
}

/// The check behind [`check_listener_owner`], with the account and port given:
/// it is also what `stratum-deploy check-node` runs for the operator's machine.
/// Returns the node account's user ID.
///
/// # Errors
/// A refusal when the account is not an unprivileged one or a socket of another
/// user answers the port; a failure when the table cannot be read or nothing
/// listens.
pub(crate) fn listener_owner(facts: &dyn Facts, user: &str, port: u16) -> Result<u32, DeployError> {
    let expected = facts
        .account(user)
        .map(|a| a.uid)
        .filter(|uid| *uid != 0)
        .ok_or_else(|| {
            DeployError::refused(format!(
                "the node daemon account {user} is not an unprivileged account on this host, so the owner of the node's port cannot be checked. Nothing was sent"
            ))
        })?;
    match facts.loopback_listener_uids(port) {
        None => Err(DeployError::failed(
            "the kernel's table of listening sockets could not be read, so the owner of the node's port cannot be checked. Nothing was sent",
        )),
        Some(uids) if uids.is_empty() => Err(DeployError::failed(format!(
            "nothing is listening on 127.0.0.1:{port}, so the node is not answering there. Nothing was sent"
        ))),
        Some(uids) if uids.iter().all(|uid| *uid == expected) => Ok(expected),
        Some(uids) => {
            let mut owners = uids;
            owners.sort_unstable();
            owners.dedup();
            Err(DeployError::refused(format!(
                "127.0.0.1:{port} is answered by a socket of user ID {owners:?}, not only by the node daemon account {user} (user ID {expected}). It may be another process that took the port, or an engine that is not the node account's rootless one, which this flow does not support. Nothing was sent and the bootstrap token was not read. See what holds the port with: ss -ltnp"
            )))
        }
    }
}

/// Whether `/readyz` shows a claimed node: `ready`, or any revision beyond the
/// seed (a claim commits revision 1). `degraded` at revision 0 is an unclaimed
/// node that is not well yet, and is never taken for a claimed one.
fn is_claimed(ready: &crate::node::Ready) -> bool {
    ready.status == "ready" || ready.head_revision > 0
}

/// Polls `/readyz` until it answers and `accept` approves it.
fn wait_ready(
    c: &mut ClaimEnv<'_, '_>,
    accept: impl Fn(&crate::node::Ready) -> bool,
) -> Result<crate::node::Ready, DeployError> {
    let mut last = String::from("no answer yet");
    for _ in 0..READY_POLLS {
        match c.node.readyz() {
            Ok(ready) if accept(&ready) => return Ok(ready),
            Ok(_) => {
                "answering, but not in the state this stage waits for".clone_into(&mut last);
            }
            Err(err) => last = err.to_string(),
        }
        c.env.facts.sleep_secs(POLL_SECS);
    }
    Err(DeployError::failed(format!(
        "the node did not reach the state this stage waits for within {} seconds ({last}). Look at its logs, for example: {}",
        u64::from(READY_POLLS) * POLL_SECS,
        wrapper(&c.env, &["node", "logs", "--tail", "50", "node"], Effect::Reads).display()
    )))
}

// ---------------------------------------------------------------- S8

/// The refusal for a node that reports itself claimed when this flow's own
/// state holds no claim of this deployment (`GD40a`).
///
/// `/readyz` cannot say who administers the node, so this never says "someone
/// else": it says what is known. When the state file records this
/// deployment's own claim the start-again commands are not printed at all,
/// because following them would delete the operator's own node.
fn already_claimed(c: &ClaimEnv<'_, '_>) -> DeployError {
    if c.env.rec.input("claimed_by").is_some() {
        return DeployError::failed(
            "the node does not report the state this flow left it in, although this deployment's own claim is recorded. Nothing was sent and nothing was changed. Do not remove its volumes: look at its logs and its state first",
        );
    }
    let down = wrapper(&c.env, &["node", "down", "--volumes"], Effect::Changes).display();
    DeployError::refused(format!(
        "the node no longer reports `unconfigured` at revision 0, so it is claimed, and this flow's state records no claim made by this deployment. Nothing was sent. The node's health report cannot say who administers it: if it is your node (a state file that was lost, a claim made by hand), check its administrator with your own key before anything else. If it is not yours, the only way on is a node from a fresh state volume. These commands start again; none was run, and the first deletes the node's volumes, the claimed state included: (1) {down}, (2) mv {} {}.old   (so the recorded node identity is forgotten), then run stratum-deploy again",
        c.env.store.path().display(),
        c.env.store.path().display()
    ))
}

fn initial_changes(c: &ClaimEnv<'_, '_>) -> Result<Vec<Change>, DeployError> {
    let recipient = c.env.rec.input("age_recipient").ok_or_else(|| {
        DeployError::failed("the backup recipient is not recorded: run stage S1 first")
    })?;
    let mut changes = Vec::new();
    if let Some(name) = c
        .copts
        .node_name
        .as_deref()
        .or(c.env.rec.input("node_name"))
    {
        changes.push(Change::new("node.name", name));
    }
    if let Some(origin) = c
        .copts
        .canonical_origin
        .as_deref()
        .or(c.env.rec.input("canonical_origin"))
    {
        changes.push(Change::new("node.canonical_origin", origin));
    }
    changes.push(Change::new(
        "backup.age_recipients",
        vec![recipient.to_owned()],
    ));
    Ok(changes)
}

fn check_claim(c: &mut ClaimEnv<'_, '_>) -> Result<Check, DeployError> {
    if saved_claim(c.env.store)?.is_some() {
        return Ok(Check::Pending(
            "a saved claim request is waiting: its answer was not received".to_owned(),
        ));
    }
    let Some(node_did) = recorded_node(c.env.rec) else {
        return Ok(Check::Pending(
            "the node's DID is not recorded: stage S6 has not run".to_owned(),
        ));
    };
    if let Some(admin) = c.env.rec.input("claimed_by") {
        let written = exchange_for(c)
            .and_then(|dir| dir.map_or(Ok(false), |d| Ok(d.exists(RESULT_FILE))))
            .unwrap_or(false);
        return Ok(if written {
            Check::Done
        } else {
            Check::Pending(format!(
                "the node was claimed for {admin}, but result.json is not written"
            ))
        });
    }
    match c.node.readyz() {
        Err(err) => Ok(Check::Pending(format!("{err}"))),
        Ok(ready) if ready.node_did != node_did => Err(another_node(c, node_did, ready.node_did)),
        Ok(ready) if is_claimed(&ready) => Err(already_claimed(c)),
        Ok(ready) if ready.status != "unconfigured" => Ok(Check::Pending(format!(
            "the node is not claimed, but reports `{}`, not `unconfigured`: it must be well before a claim is asked for",
            ready.status
        ))),
        Ok(_) => Ok(Check::Pending("the node is unclaimed".to_owned())),
    }
}

/// Re-opens the exchange directory this flow recorded, if it did.
fn exchange_for(c: &ClaimEnv<'_, '_>) -> Result<Option<ExchangeDir>, DeployError> {
    match c.env.rec.input("exchange_dir") {
        Some(identity) => c.copts.exchange.adopt(&c.env.inst.name, identity),
        None => Ok(None),
    }
}

fn open_exchange(c: &mut ClaimEnv<'_, '_>) -> Result<ExchangeDir, DeployError> {
    if let Some(dir) = exchange_for(c)? {
        c.env.ui.line(&format!(
            "  exchange directory {}: already present (made by this flow)",
            dir.path().display()
        ))?;
        return Ok(dir);
    }
    if c.env.rec.input("exchange_dir").is_some() {
        c.env.ui.line("  the exchange directory this flow made is gone (/run is cleared at boot); making it again")?;
    }
    let dir = c.copts.exchange.create(&c.env.inst.name)?;
    c.env.rec.set_input("exchange_dir", dir.identity());
    c.env.store.save(c.env.rec)?;
    c.env.ui.line(&format!(
        "  exchange directory {}: created (mode 0700, owned by {})",
        dir.path().display(),
        c.copts.operator_login
    ))?;
    Ok(dir)
}

/// The re-check of row `GD40a`: unconfigured, revision 0, the recorded node.
fn recheck_unclaimed(c: &mut ClaimEnv<'_, '_>, node_did: DidNostr) -> Result<(), DeployError> {
    check_listener_owner(c)?;
    let ready = c
        .node
        .readyz()
        .map_err(|err| DeployError::failed(format!("{err}")))?;
    if ready.node_did != node_did {
        return Err(another_node(c, node_did, ready.node_did));
    }
    if is_claimed(&ready) {
        return Err(already_claimed(c));
    }
    if ready.status != "unconfigured" {
        // Not claimed, so no start-again commands: the node is simply not well.
        return Err(DeployError::failed(format!(
            "the node is not claimed, but it reports `{}`, not `unconfigured`, so nothing was sent. Look at its logs, for example: {}",
            ready.status,
            wrapper(&c.env, &["node", "logs", "--tail", "50", "node"], Effect::Reads).display()
        )));
    }
    Ok(())
}

fn execute_claim(c: &mut ClaimEnv<'_, '_>) -> Result<(), DeployError> {
    // A saved request: resend it, and only that (GD43c).
    if let Some(saved) = saved_claim(c.env.store)? {
        return resend(c, &saved);
    }
    // The claim was made earlier but result.json is missing: write it.
    if c.env.rec.input("claimed_by").is_some() {
        return write_result_from_record(c);
    }
    let node_did = recorded_node(c.env.rec)
        .ok_or_else(|| DeployError::failed("the node's DID is not recorded: run stage S6 first"))?;
    let operator = operator_did(c.env.rec)?;
    let changes = initial_changes(c)?;
    show_change(c, &changes)?;
    if !c
        .env
        .ui
        .strict_yes_no("Ask the node for a claim challenge with this initial configuration?")?
    {
        return Err(DeployError::stopped(
            "not confirmed; nothing was sent to the node",
        ));
    }
    if let Some(name) = &c.copts.node_name {
        c.env.rec.set_input("node_name", name);
    }
    if let Some(origin) = &c.copts.canonical_origin {
        c.env.rec.set_input("canonical_origin", origin);
    }
    let url = claim_url(c.env.inst);
    let dir = open_exchange(c)?;
    loop {
        let challenge = obtain_challenge(c, &dir, node_did, operator, &changes, &url)?;
        match wait_for_signature(c, &dir, &challenge, &url, node_did, operator)? {
            Waited::Signed(authorization) => {
                return submit(
                    c,
                    &dir,
                    &challenge,
                    &authorization,
                    node_did,
                    operator,
                    &url,
                );
            }
            Waited::Expired => {
                c.env
                    .ui
                    .line("  the challenge expired before a valid signature arrived")?;
                if !c.env.ui.strict_yes_no("Request a new challenge? (it counts towards the node's cap until the old one lapses)")? {
                    return Err(DeployError::stopped("stopped at your answer; the expired challenge is harmless"));
                }
            }
        }
    }
}

fn show_change(c: &mut ClaimEnv<'_, '_>, changes: &[Change]) -> Result<(), DeployError> {
    let derived = preview(&schema().seed_text(), changes).map_err(|err| {
        DeployError::failed(format!(
            "the initial configuration cannot be derived: {err}"
        ))
    })?;
    if !derived.is_valid() {
        return Err(DeployError::failed(
            "the initial configuration is not valid; nothing was sent",
        ));
    }
    c.env
        .ui
        .line("  the initial configuration this claim binds, as a change from the seed:")?;
    c.env.ui.external(4, derived.diff())?;
    if c.copts.canonical_origin.is_some() || c.env.rec.input("canonical_origin").is_some() {
        c.env.ui.line("  note: the canonical origin is fixed when the first member joins; choose the name you will serve from.")?;
    }
    Ok(())
}

/// What the operator runs on their own machine, and the hash it will be shown.
fn print_connect_command(
    c: &mut ClaimEnv<'_, '_>,
    file: &ChallengeFile,
    node_did: DidNostr,
    dir: &ExchangeDir,
) -> Result<(), DeployError> {
    if let Ok(body) = stratum_node_core::ClaimBody::parse(file.claim_body.as_bytes()) {
        c.env.ui.line(&format!(
            "  the configuration hash this claim binds: {}",
            body.config_sha256()
        ))?;
    }
    c.env.ui.line("  on your own machine, run (this flow cannot run it for you). `stratum connect` shows you what it is about to sign and asks; to run it without being asked, add --yes --expect-config-sha256 <the hash above>:")?;
    c.env.ui.line(&format!(
        "    stratum connect --ssh {}@<this-host> --expect-node {node_did} --admin-port {} --gate-port {} --exchange {}",
        c.copts.operator_login,
        c.env.inst.node_port,
        c.env.inst.gate_port,
        dir.path().display()
    ))?;
    Ok(())
}

fn obtain_challenge(
    c: &mut ClaimEnv<'_, '_>,
    dir: &ExchangeDir,
    node_did: DidNostr,
    operator: DidNostr,
    changes: &[Change],
    url: &str,
) -> Result<ChallengeFile, DeployError> {
    // A live challenge for the same request is reused (resume after an
    // interruption), from the host's own copy: the exchange directory belongs to
    // the operator's login, so what is in it is never read back. The copy is
    // checked again as when it was issued, and the exchange file is rewritten
    // from it.
    if let Some(bytes) = c.env.store.read_aux(CHALLENGE_COPY)? {
        if let Ok(file) = ChallengeFile::from_bytes(&bytes) {
            let live = file.expires_at.as_secs() > c.env.facts.now_unix();
            let reply = crate::node::Challenge {
                challenge_id: file.challenge_id,
                claim_body: file.claim_body.clone(),
                url: file.url.clone(),
                method: file.method.clone(),
                expires_at: file.expires_at,
            };
            if live
                && file.node == node_did
                && file.claimant == operator
                && file.url == url
                && file.changes == changes
                && file.instance == c.env.inst.name
                && check_challenge(c, &reply, url, node_did, operator, changes).is_ok()
            {
                dir.write(CHALLENGE_FILE, &file.to_bytes())?;
                c.env.ui.line(
                    "  challenge.json: the challenge issued earlier is still valid; written again from the host's own copy",
                )?;
                return Ok(file);
            }
        }
    }
    let mut retried = false;
    let reply = loop {
        // Immediately before each request, the first and the one after a wait.
        recheck_unclaimed(c, node_did)?;
        match c.node.challenge(&operator, 0, changes) {
            Ok(reply) => break reply,
            Err(NodeError::TooManyChallenges) if !retried => {
                c.env.ui.line("  the node refused: too many outstanding challenges. Something else on this host is requesting challenges from the unclaimed node. To see what is connected to the admin port:")?;
                c.env.ui.line(&format!(
                    "    ss -tnp state established '( sport = :{} )'",
                    c.env.inst.node_port
                ))?;
                if !c.env.ui.strict_yes_no("Wait for the oldest challenge to expire (up to 300 seconds) and try once more?")? {
                    return Err(DeployError::stopped("stopped at your answer; no challenge was issued"));
                }
                let mut waited = 0;
                while waited <= CHALLENGE_TTL_SECS {
                    c.env.facts.sleep_secs(POLL_SECS * 5);
                    waited += POLL_SECS * 5;
                }
                retried = true;
            }
            Err(NodeError::TooManyChallenges) => {
                return Err(DeployError::failed(
                    "the node still has too many outstanding challenges after the wait. Something else on this host keeps requesting them from the unclaimed node; find it with ss (see above), stop it, and run the flow again",
                ));
            }
            Err(err) => {
                return Err(DeployError::failed(format!(
                    "the challenge request failed: {err}"
                )))
            }
        }
    };
    check_challenge(c, &reply, url, node_did, operator, changes)?;
    let file = ChallengeFile {
        version: EXCHANGE_VERSION,
        instance: c.env.inst.name.clone(),
        node: node_did,
        claimant: operator,
        challenge_id: reply.challenge_id,
        claim_body: reply.claim_body,
        url: url.to_owned(),
        method: "POST".to_owned(),
        expires_at: reply.expires_at,
        host_time: UnixTime::from_secs(c.env.facts.now_unix()),
        admin_port: c.env.inst.node_port,
        base_revision: 0,
        changes: changes.to_vec(),
    };
    // A new challenge replaces the old files rather than adding to them. The
    // host's own copy is written first and is the one it trusts.
    c.env.store.write_aux(CHALLENGE_COPY, &file.to_bytes())?;
    dir.remove(AUTHORIZATION_FILE)?;
    dir.write(CHALLENGE_FILE, &file.to_bytes())?;
    c.env.ui.line(&format!(
        "  challenge for node {node_did} and claimant {operator}, expires at {}; the claim body binds the configuration shown above",
        file.expires_at
    ))?;
    c.env.ui.line(&format!(
        "  {CHALLENGE_FILE}: created in {}",
        dir.path().display()
    ))?;
    print_connect_command(c, &file, node_did, dir)?;
    Ok(file)
}

/// The checks of `stratum setup`'s `check_challenge`, on the host: the body
/// is for this node and this claimant, not expired, at the seed revision, the
/// nonce and expiry are the challenge's, the URL and method are the claim's,
/// and the configuration hash is the hash of the configuration the change list
/// derives.
fn check_challenge(
    c: &ClaimEnv<'_, '_>,
    reply: &crate::node::Challenge,
    url: &str,
    node_did: DidNostr,
    operator: DidNostr,
    changes: &[Change],
) -> Result<(), DeployError> {
    let bad = |why: &str| {
        DeployError::refused(format!(
            "the node's challenge is not acceptable: {why}. Nothing was written for your machine"
        ))
    };
    if reply.method != "POST" {
        return Err(bad("it names a claim method other than POST"));
    }
    if reply.url != url {
        return Err(bad("it names a claim URL other than this host's own"));
    }
    let body = ClaimBody::parse(reply.claim_body.as_bytes())
        .map_err(|_| bad("the claim body is malformed"))?;
    body.check(
        UnixTime::from_secs(c.env.facts.now_unix()),
        &node_did,
        &operator,
    )
    .map_err(|_| bad("the claim body is for another node or claimant, or has expired"))?;
    if body.nonce() != reply.challenge_id {
        return Err(bad("the claim body's nonce is not the challenge ID"));
    }
    if body.expires_at() != reply.expires_at {
        return Err(bad("the claim body's expiry differs from the challenge's"));
    }
    if body.base_revision().get() != 0 {
        return Err(bad("the claim body is not based on the seed revision"));
    }
    let derived = initial_config_sha256(changes)
        .map_err(|_| bad("the change list does not derive a valid configuration"))?;
    if body.config_sha256() != derived {
        return Err(bad(
            "the claim body binds a configuration other than the one the change list derives",
        ));
    }
    Ok(())
}

enum Waited {
    Signed(String),
    Expired,
}

/// Why a signed request was refused by the host. Never carries the value.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// The signature is outside the 60 second window: sign again.
    Stale,
    /// The challenge has expired.
    Expired,
    /// Signed by another key than the operator's.
    WrongSigner,
    /// Anything else the verifier refused; the text is the verifier's.
    Invalid(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stale => f.write_str("the signature is older than the 60 second signed-request window (or from the future): it must be signed again, and arrive within 60 seconds of signing"),
            Self::Expired => f.write_str("the challenge has expired"),
            Self::WrongSigner => f.write_str("the request is signed by another key than the operator's DID given at the start"),
            Self::Invalid(why) => write!(f, "the signed request is not valid for the request this host will send ({why})"),
        }
    }
}

/// Checks a signed request before it may be sent (GD43): it must verify with
/// the node's own request verifier for exactly `POST url` with exactly `body`
/// (so another URL, another body or a truncated value fails), inside the
/// 60 second window, be signed by `operator`, and the challenge must not have
/// expired. Nothing is reimplemented: this calls
/// [`stratum_node_core::verify_request`] and [`ClaimBody::check`].
///
/// # Errors
/// A [`Refusal`] naming the first check that failed.
pub fn verify_signed_claim(
    authorization: &str,
    url: &str,
    body: &ClaimBody,
    node: &DidNostr,
    operator: &DidNostr,
    now: UnixTime,
) -> Result<(), Refusal> {
    let expected = ExpectedRequest::new("POST", url, Some(body.as_bytes()));
    let verified =
        verify_request(authorization, &expected, now, &RequestPolicy::new()).map_err(|err| {
            match err {
                VerifyRequestError::CreatedTooLongAgo { .. }
                | VerifyRequestError::CreatedTooFarInFuture { .. } => Refusal::Stale,
                other => Refusal::Invalid(other.to_string()),
            }
        })?;
    if verified.signer() != *operator {
        return Err(Refusal::WrongSigner);
    }
    body.check(now, node, operator).map_err(|err| match err {
        stratum_node_core::CheckClaimError::Expired { .. } => Refusal::Expired,
        other => Refusal::Invalid(other.to_string()),
    })
}

fn wait_for_signature(
    c: &mut ClaimEnv<'_, '_>,
    dir: &ExchangeDir,
    challenge: &ChallengeFile,
    url: &str,
    node_did: DidNostr,
    operator: DidNostr,
) -> Result<Waited, DeployError> {
    let body = ClaimBody::parse(challenge.claim_body.as_bytes())
        .map_err(|_| DeployError::failed("the challenge file's claim body is malformed"))?;
    c.env.ui.line(&format!(
        "  waiting for the signed request: {AUTHORIZATION_FILE} in {}. The file is looked at every {POLL_SECS} seconds; press Enter to look at once, or paste the Authorization value. It must arrive within 60 seconds of signing; the challenge lives until {}.",
        dir.path().display(),
        challenge.expires_at
    ))?;
    loop {
        let now = c.env.facts.now_unix();
        if now >= challenge.expires_at.as_secs() {
            return Ok(Waited::Expired);
        }
        let value = match dir.read_authorization()? {
            Some(bytes) => Some((bytes, true)),
            None if c.env.ui.interactive() => {
                // The file is looked at every few seconds whether or not anyone
                // types, so a signature that arrives is used inside its 60
                // second window and not when someone next presses Enter.
                let line = c.env.ui.text_within(
                    "  press Enter to look for the file now, or paste the Authorization value:",
                    POLL_SECS,
                )?;
                // Time must move between two empty answers, so the challenge's
                // expiry is always reached.
                c.env.facts.sleep_secs(1);
                match line.as_deref().map(str::trim) {
                    Some(text) if !text.is_empty() => Some((text.as_bytes().to_vec(), false)),
                    _ => None,
                }
            }
            // Reached only by a caller that has no terminal; `execute_claim`
            // asks its strict questions first and so never gets here without one.
            None => {
                c.env.facts.sleep_secs(POLL_SECS);
                None
            }
        };
        let Some((bytes, from_file)) = value else {
            continue;
        };
        let verdict = parse_authorization(&bytes)
            .map_err(|err| Refusal::Invalid(err.to_string()))
            .and_then(|text| {
                verify_signed_claim(
                    text,
                    url,
                    &body,
                    &node_did,
                    &operator,
                    UnixTime::from_secs(c.env.facts.now_unix()),
                )
                .map(|()| text.to_owned())
            });
        if from_file {
            // Whatever it was, the file is spent: a refused value is not read twice.
            dir.remove(AUTHORIZATION_FILE)?;
        }
        match verdict {
            Ok(text) => return Ok(Waited::Signed(text)),
            Err(Refusal::Expired) => return Ok(Waited::Expired),
            Err(refusal) => {
                c.env
                    .ui
                    .line(&format!("  refused, and not sent: {refusal}"))?;
                c.env.ui.line("  waiting for a fresh signature")?;
            }
        }
    }
}

fn submit(
    c: &mut ClaimEnv<'_, '_>,
    dir: &ExchangeDir,
    challenge: &ChallengeFile,
    authorization: &str,
    node_did: DidNostr,
    operator: DidNostr,
    url: &str,
) -> Result<(), DeployError> {
    // The second look (GD40a), the last thing before the token is read.
    recheck_unclaimed(c, node_did)?;
    // The window can close while the checks above ran: look at the value once more.
    let body = ClaimBody::parse(challenge.claim_body.as_bytes())
        .map_err(|_| DeployError::failed("the challenge file's claim body is malformed"))?;
    verify_signed_claim(
        authorization,
        url,
        &body,
        &node_did,
        &operator,
        UnixTime::from_secs(c.env.facts.now_unix()),
    )
    .map_err(|r| {
        DeployError::failed(format!(
            "not sent: {r}. Run the flow again for a fresh challenge"
        ))
    })?;
    let token = read_token(c)?;
    // The last look, after the token is in memory and before it leaves: the
    // owner of the port is checked again, so the token is not sent to a
    // process that took the port while the token was being read.
    check_listener_owner(c)?;
    let saved = SavedClaim {
        version: SAVED_VERSION,
        url: url.to_owned(),
        authorization: authorization.to_owned(),
        claim_body: challenge.claim_body.clone(),
    };
    let bytes = serde_json::to_vec(&saved)
        .map_err(|_| DeployError::failed("the saved claim request does not encode"))?;
    c.env.store.write_aux(SAVED_REQUEST, &bytes)?;
    c.env.ui.line("  sending the claim to the node (the bootstrap token goes in this one request and nowhere else)")?;
    let result = c.node.claim(
        url,
        saved.claim_body.as_bytes(),
        authorization,
        Some(&token),
    );
    drop(token);
    finish(c, dir, &saved, result, operator, node_did)
}

/// Resends the saved request, without the token (GD43c): a node that
/// committed the claim answers a repeat from its stored response before it
/// looks at a token or at the clock.
fn resend(c: &mut ClaimEnv<'_, '_>, saved: &SavedClaim) -> Result<(), DeployError> {
    let body = ClaimBody::parse(saved.claim_body.as_bytes())
        .map_err(|_| DeployError::failed("the saved claim's body is malformed; it was not sent"))?;
    let operator = operator_did(c.env.rec)?;
    let node_did = recorded_node(c.env.rec)
        .ok_or_else(|| DeployError::failed("the node's DID is not recorded"))?;
    if body.claimant() != operator || body.node() != node_did {
        return Err(DeployError::refused(
            "the saved claim request is not for the recorded operator and node; it was not sent. Move it aside to start again",
        ));
    }
    c.env
        .ui
        .line("  resending the saved claim request, byte for byte, without the token")?;
    let dir = open_exchange(c)?;
    check_listener_owner(c)?;
    let result = c.node.claim(
        &saved.url,
        saved.claim_body.as_bytes(),
        &saved.authorization,
        None,
    );
    finish(c, &dir, saved, result, operator, node_did)
}

fn finish(
    c: &mut ClaimEnv<'_, '_>,
    dir: &ExchangeDir,
    saved: &SavedClaim,
    result: Result<crate::node::ClaimReply, NodeError>,
    operator: DidNostr,
    node_did: DidNostr,
) -> Result<(), DeployError> {
    match result {
        Err(NodeError::Unreachable(why)) => Err(DeployError::failed(format!(
            "no answer to the claim ({why}). The node may or may not have committed it. The signed request is kept in {}; run the flow again to resend it and show the node's stored answer",
            c.env.store.aux_path(SAVED_REQUEST).display()
        ))),
        Err(NodeError::Protocol(why)) => Err(DeployError::failed(format!(
            "the node's answer to the claim is not understood ({why}). The signed request is kept; run the flow again to resend it"
        ))),
        // A server error is not an answer about the claim: it may have committed
        // (as `stratum setup` also keeps its saved request on a 5xx).
        Err(NodeError::Refused { status, .. }) if status >= 500 => Err(DeployError::failed(format!(
            "the node answered HTTP {status}, which says nothing about whether the claim committed. The signed request is kept; run the flow again to resend it"
        ))),
        Err(err @ (NodeError::Refused { .. } | NodeError::TooManyChallenges)) => {
            // A refusal is an answer: the identical request cannot turn into a success.
            c.env.store.remove_aux(SAVED_REQUEST)?;
            c.env.store.remove_aux(CHALLENGE_COPY)?;
            Err(DeployError::failed(format!(
                "the node refused the claim: {err}. The saved request was removed, because sending it again cannot succeed. If a resend after a lost answer was refused, the node never stored this claim; run the flow again for a fresh challenge"
            )))
        }
        Ok(reply) => {
            if reply.administrator != operator || reply.node_did != node_did {
                c.env.store.remove_aux(SAVED_REQUEST)?;
                c.env.store.remove_aux(CHALLENGE_COPY)?;
                return Err(DeployError::refused(format!(
                    "the node reports administrator {} of {}, not {operator} of {node_did}. Nothing further was done",
                    reply.administrator, reply.node_did
                )));
            }
            c.env.rec.set_input("claimed_by", &reply.administrator.to_string());
            c.env.rec.set_input("claim_revision", &reply.revision.to_string());
            c.env.rec.set_input("claim_hash", &reply.public_config_hash.to_string());
            c.env.store.save(c.env.rec)?;
            c.env.store.remove_aux(SAVED_REQUEST)?;
            c.env.store.remove_aux(CHALLENGE_COPY)?;
            c.env.ui.line(&format!("  administrator: {}", reply.administrator))?;
            c.env.ui.line(&format!("  node: {}", reply.node_did))?;
            c.env.ui.line(&format!("  revision: {}", reply.revision))?;
            c.env.ui.line(&format!("  public config hash: {}", reply.public_config_hash))?;
            let _ = saved;
            let file = ResultFile {
                version: EXCHANGE_VERSION,
                administrator: reply.administrator,
                node_did: reply.node_did,
                revision: reply.revision,
                public_config_hash: reply.public_config_hash,
            };
            dir.write(RESULT_FILE, &file.to_bytes())?;
            dir.remove(AUTHORIZATION_FILE)?;
            c.env.ui.line(&format!("  {RESULT_FILE}: created in {}", dir.path().display()))
        }
    }
}

fn write_result_from_record(c: &mut ClaimEnv<'_, '_>) -> Result<(), DeployError> {
    let bad = || {
        DeployError::failed(
            "the recorded claim result is not understood; move the state file aside",
        )
    };
    let dir = open_exchange(c)?;
    let file = ResultFile {
        version: EXCHANGE_VERSION,
        administrator: c
            .env
            .rec
            .input("claimed_by")
            .and_then(|d| d.parse().ok())
            .ok_or_else(bad)?,
        node_did: recorded_node(c.env.rec).ok_or_else(bad)?,
        revision: c
            .env
            .rec
            .input("claim_revision")
            .and_then(|r| r.parse().ok())
            .ok_or_else(bad)?,
        public_config_hash: c
            .env
            .rec
            .input("claim_hash")
            .and_then(|h| h.parse().ok())
            .ok_or_else(bad)?,
    };
    dir.write(RESULT_FILE, &file.to_bytes())?;
    c.env.ui.line(&format!(
        "  {RESULT_FILE}: created in {}",
        dir.path().display()
    ))
}

/// Reads the bootstrap token into this process's memory (GD41).
///
/// The command is `stratum-instance <instance> node cp <token path> -`, which
/// runs as the node daemon account and writes a one-entry `tar` stream to its
/// standard output. The stream is read through a pipe by the executor's
/// secret seam, parsed here, and checked as 64 lowercase hexadecimal
/// characters. Nothing reaches a file, an argument, the environment, the screen or an
/// error message: every failure below is a fixed sentence.
fn read_token(c: &mut ClaimEnv<'_, '_>) -> Result<Token, DeployError> {
    let cmd: Command = wrapper(&c.env, &["node", "cp", TOKEN_PATH, "-"], Effect::Reads);
    let out = c.env.exec.run_secret(&cmd).map_err(|e| {
        DeployError::failed(format!(
            "the command that reads the bootstrap token could not run ({})",
            e.kind()
        ))
    })?;
    if out.code != 0 {
        return Err(DeployError::failed(format!(
            "the command that reads the bootstrap token exited {} ({}). Its output is not shown. Is the node running, and has it already been claimed?",
            out.code,
            cmd.display()
        )));
    }
    let fixed = || {
        DeployError::failed(
            "the bootstrap token's archive is not a single small file named bootstrap-token",
        )
    };
    let mut archive = tar::Archive::new(&out.stdout[..]);
    let mut entries = archive.entries().map_err(|_| fixed())?;
    let mut entry = entries.next().ok_or_else(fixed)?.map_err(|_| fixed())?;
    // One regular entry (no link, directory or sparse entry) of exactly the size
    // a token file has: 64 characters, with or without the newline.
    if entry.header().entry_type() != tar::EntryType::Regular || !matches!(entry.size(), 64 | 65) {
        return Err(fixed());
    }
    // `docker cp` of one file to `-` names the entry by the file's own name. A
    // path with a directory in it, a long-name extension or any other name is
    // not that file.
    let name_ok = entry
        .path()
        .map_err(|_| fixed())?
        .as_os_str()
        .to_str()
        // One leading `./`, which a `tar` of a file may carry, and nothing else.
        .is_some_and(|n| n.strip_prefix("./").unwrap_or(n) == "bootstrap-token");
    if !name_ok {
        return Err(fixed());
    }
    // Sized once, so growing never leaves an unzeroised copy behind.
    let mut bytes = Zeroizing::new(Vec::with_capacity(129));
    (&mut entry)
        .take(129)
        .read_to_end(&mut bytes)
        .map_err(|_| fixed())?;
    drop(entry);
    if entries.next().is_some() {
        return Err(fixed());
    }
    Token::from_bytes(bytes).map_err(DeployError::failed)
}

// ---------------------------------------------------------------- S9

fn check_restart(c: &mut ClaimEnv<'_, '_>) -> Check {
    if c.env.rec.input("claimed_by").is_none() {
        return Check::Pending("the node has not been claimed yet".to_owned());
    }
    if c.copts.canonical_origin.is_none() && c.env.rec.input("canonical_origin").is_none() {
        return Check::Done;
    }
    match c.node.readyz() {
        Ok(ready) if ready.pod.as_ref().is_some_and(|p| p.reachable) => Check::Done,
        Ok(_) => Check::Pending(
            "the canonical origin is set, but the pod server is not reachable: the node has not been restarted since".to_owned(),
        ),
        Err(err) => Check::Pending(format!("{err}")),
    }
}

fn execute_restart(c: &mut ClaimEnv<'_, '_>) -> Result<(), DeployError> {
    let cmd = wrapper(&c.env, &["node", "restart", "node"], Effect::Changes);
    let out = c
        .env
        .exec
        .run(&cmd)
        .map_err(|e| DeployError::failed(format!("{}: {}", cmd.display(), e.kind())))?;
    if !out.success() {
        c.env
            .ui
            .external(4, &format!("{}{}", out.stdout, out.stderr))?;
        return Err(DeployError::failed(format!(
            "{} exited {}",
            cmd.display(),
            out.code
        )));
    }
    wait_ready(c, |r| r.pod.as_ref().is_some_and(|p| p.reachable))?;
    Ok(())
}

// ---------------------------------------------------------------- S10

fn signer_command(c: &ClaimEnv<'_, '_>, action: &str, recipient: Option<&str>) -> Command {
    let mut args = vec![
        "node",
        "run",
        "--rm",
        "-T",
        "signer-recipients",
        "recipients",
        "--keys",
        "/keys",
        action,
    ];
    if let Some(recipient) = recipient {
        args.push(recipient);
    }
    wrapper(
        &c.env,
        &args,
        // Both are `compose run --rm`: a container, not a read.
        Effect::Changes,
    )
}

fn recorded_recipient(c: &ClaimEnv<'_, '_>) -> Result<String, DeployError> {
    let text = c.env.rec.input("age_recipient").ok_or_else(|| {
        DeployError::failed("the backup recipient is not recorded: run stage S1 first")
    })?;
    AgeRecipient::parse(text).map(|a| a.as_str().to_owned())
}

fn check_recipients(c: &mut ClaimEnv<'_, '_>) -> Result<Check, DeployError> {
    // Once this stage has set or confirmed the list, it is the operator's: a
    // later, different list (a deliberate rotation) is not this flow's business.
    if c.env.rec.stage(ClaimStage::SignerRecipients.id()) == Some(Status::Done) {
        c.env.ui.line("  recorded as done: the signer's list is not read again, and a list changed since is yours to manage")?;
        return Ok(Check::Done);
    }
    // Reading the list starts a one-off container (`compose run` of a service
    // that mounts the keys volume read-write, and creates the project's volumes
    // if they are missing), so a check, which runs before the question and in a
    // dry run, never does it. The stage reads the list when it runs.
    Ok(Check::Unknown(
        "the signer's list is read by a one-off container, which a check never starts: this stage reads it when it runs, and sets it only if it is empty".to_owned(),
    ))
}

fn execute_recipients(c: &mut ClaimEnv<'_, '_>) -> Result<(), DeployError> {
    let recipient = recorded_recipient(c)?;
    let show = signer_command(c, "show", None);
    let shown = c
        .env
        .exec
        .run(&show)
        .map_err(|e| DeployError::failed(format!("{}: {}", show.display(), e.kind())))?;
    if !shown.success() {
        c.env
            .ui
            .external(4, &format!("{}{}", shown.stdout, shown.stderr))?;
        return Err(DeployError::failed(format!(
            "{} exited {}",
            show.display(),
            shown.code
        )));
    }
    // `show` prints one recipient per line. Anything else is not understood, and
    // nothing is set on a list that was not understood.
    let mut current: Vec<&str> = Vec::new();
    for line in shown
        .stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
    {
        if AgeRecipient::parse(line).is_err() {
            return Err(DeployError::failed(
                "the signer's recipients command printed something that is not a list of recipients, one per line. Nothing was set",
            ));
        }
        current.push(line);
    }
    if current == [recipient.as_str()] {
        return c.env.ui.line(
            "  the signer's recipient list is exactly the backup recipient: nothing changed",
        );
    }
    if !current.is_empty() {
        c.env
            .ui
            .line("  the signer's recipient list is not the backup recipient. It holds:")?;
        for line in &current {
            c.env.ui.line(&format!("    {line}"))?;
        }
        c.env
            .ui
            .line("  setting it would replace that list with:")?;
        c.env.ui.line(&format!("    {recipient}"))?;
        if !c.copts.replace_signer_recipients {
            return Err(DeployError::refused(
                "the signer's recipient list was left as it is, and this stage is not recorded as done. To replace it with the backup recipient recorded at S1, run the flow again with --replace-signer-recipients (--yes does not answer this). This flow has no way to accept the list that is there in this slice: if it is the one you want, leave this stage and set `backup.age_recipients` on the node to match yourself",
            ));
        }
        c.env
            .ui
            .line("  --replace-signer-recipients was given: replacing it")?;
    }
    let cmd = signer_command(c, "set", Some(&recipient));
    let out = c
        .env
        .exec
        .run(&cmd)
        .map_err(|e| DeployError::failed(format!("{}: {}", cmd.display(), e.kind())))?;
    if out.success() {
        c.env
            .ui
            .line("  the signer's recipient list is now the backup recipient: set")
    } else {
        c.env
            .ui
            .external(4, &format!("{}{}", out.stdout, out.stderr))?;
        Err(DeployError::failed(format!(
            "{} exited {}",
            cmd.display(),
            out.code
        )))
    }
}
