//! `stratum connect`: the operator's half of a split claim.
//!
//! The host flow (`stratum-deploy`) holds the bootstrap token and asks the node
//! for a claim challenge for this key's DID. This machine holds the key. They
//! meet in an exchange directory on the host that only the operator's login and
//! root can write. [`Session::connect_exchange`] reads the challenge from it,
//! checks everything it can before it signs, shows the operator what is being
//! signed, asks, signs with the local key file and writes the signed request
//! back. The key never leaves this machine and this machine never sees the
//! token.
//!
//! The exchange directory is treated as hostile: files are read with a size
//! bound and refused if they are links or not regular files, unknown members
//! and other versions are refused, and the challenge must bind this node, this
//! key, this admin port, the host's own claim URL and the change list whose
//! derivation hashes to the claim body's configuration hash.

use std::io::{self, BufRead as _, IsTerminal as _, Write as _};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use stratum_node_config::exchange::{
    ChallengeFile, ResultFile, SettledFile, CHALLENGE_FILE, MAX_CHALLENGE_BYTES, MAX_RESULT_BYTES,
    MAX_SETTLED_BYTES, RESULT_FILE, SETTLED_FILE,
};
use stratum_node_core::{ClaimBody, DidNostr, Sha256Digest, UnixTime};

use crate::admin::InviteOptions;
use crate::claim::{claim_check_at, CheckedClaim};
use crate::client;
use crate::error::CliError;
use crate::exit;
use crate::origin::ConnectAddress;
use crate::output::sanitize;
use crate::session::{check_expected_node, readyz, CONFIG};
use crate::session::{Confirmation, Session, CLAIM};
use crate::ssh;
use crate::ssh::{
    check_account, check_destination, instance_of, quote, LocalRemote, Read, Remote, SshRemote,
    Tunnel,
};
use crate::url::LoopbackUrl;
use crate::wire::Readyz;

/// The most seconds the host's clock and this machine's may differ before
/// `stratum connect` refuses to sign.
pub(crate) const MAX_CLOCK_SKEW_SECS: u64 = 30;

/// The default time to wait for the host to write `result.json` after the
/// signed request has been written.
pub(crate) const DEFAULT_RESULT_WAIT: Duration = Duration::from_secs(120);

/// The phrase typed to accept a key kept on the host (`--local`).
pub(crate) const LOCAL_PHRASE: &str = "the key is readable by root";

/// The sentence printed wherever the operator is asked to commit to a key.
pub(crate) const NO_REBIND_STATEMENT: &str =
    "There is no rebind: the key that signs this claim becomes the node's only \
     administrator for good. If the key file is lost, or the wrong key claims the node, the \
     only remedy is a new node. Keep a copy of the key file under your own custody.";

/// Whether the host's clock reading and this machine's differ by more than
/// [`MAX_CLOCK_SKEW_SECS`]: exactly the limit is accepted.
pub(crate) fn clock_skew_exceeded(host: u64, ours: u64) -> bool {
    host.abs_diff(ours) > MAX_CLOCK_SKEW_SECS
}

#[cfg(test)]
mod skew_tests {
    use super::clock_skew_exceeded;

    #[test]
    fn the_limit_itself_is_accepted_and_one_second_more_is_refused() {
        assert!(!clock_skew_exceeded(1_000, 1_000));
        assert!(!clock_skew_exceeded(1_030, 1_000));
        assert!(!clock_skew_exceeded(1_000, 1_030));
        assert!(clock_skew_exceeded(1_031, 1_000));
        assert!(clock_skew_exceeded(1_000, 1_031));
    }

    /// The session must make the comparison through `clock_skew_exceeded`,
    /// the function the test above covers: a second comparison written
    /// inline, with another constant, would not be caught by that test, so
    /// this reads the source and finds exactly one place that takes the
    /// difference and the call that uses it.
    #[test]
    fn the_session_compares_the_clocks_only_through_the_tested_function() {
        let source = include_str!("connect.rs");
        let diff = concat!("abs", "_diff(");
        assert_eq!(
            source.matches(diff).count(),
            1,
            "one place takes the difference"
        );
        let call = concat!("if clock_skew", "_exceeded(host, ours)");
        assert_eq!(source.matches(call).count(), 1, "and the session calls it");
        let limit = concat!("MAX_CLOCK", "_SKEW_SECS");
        assert!(
            source
                .lines()
                .filter(|l| l.contains(limit) && l.contains(" > "))
                .count()
                == 1,
            "and the limit appears in one comparison"
        );
    }
}

/// How `stratum connect` reaches the host.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConnectVia {
    /// The system `ssh` to this destination (`user@host`, or a name from your
    /// own ssh configuration).
    Ssh(String),
    /// This machine is the host (`--local`).
    Local,
}

/// Options for [`Session::connect_exchange`] and [`Session::connect`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ConnectOptions {
    /// How to reach the host.
    pub via: ConnectVia,
    /// The `ssh` program to run. Default `ssh`, found on `PATH`.
    pub ssh_program: PathBuf,
    /// The exchange directory on the host, as the host flow printed it.
    pub exchange: String,
    /// The node DID the claim must name, as the host flow printed it.
    pub expect_node: DidNostr,
    /// The node's loopback admin port on the host.
    pub admin_port: u16,
    /// Whether to ask, or to proceed on the operator's word. With
    /// [`Confirmation::Assumed`] the operator must also give
    /// [`expect_config_sha256`](Self::expect_config_sha256).
    pub confirmation: Confirmation,
    /// The hash of the initial configuration the operator has read on the host
    /// flow's screen. Required without a terminal or with `--yes`: a claim is
    /// then signed only if it binds exactly this configuration.
    pub expect_config_sha256: Option<Sha256Digest>,
    /// How long to wait for `result.json` after signing.
    pub result_wait: Duration,
    /// How often to look for it.
    pub poll: Duration,
    /// The host's gate port, printed in the forward a member needs when the
    /// node has no public name.
    pub gate_port: Option<u16>,
    /// The identity to invite first. `None` asks at a terminal and otherwise
    /// skips the invitation.
    pub invitee: Option<DidNostr>,
    /// How long to wait for the node to report itself ready after the claim.
    pub ready_wait: Duration,
}

impl ConnectOptions {
    /// Options with the defaults: the system `ssh`, a prompt, a two minute wait.
    #[must_use]
    pub fn new(via: ConnectVia, exchange: &str, expect_node: DidNostr, admin_port: u16) -> Self {
        Self {
            via,
            ssh_program: PathBuf::from("ssh"),
            exchange: exchange.to_owned(),
            expect_node,
            admin_port,
            confirmation: Confirmation::Prompt,
            expect_config_sha256: None,
            result_wait: DEFAULT_RESULT_WAIT,
            poll: Duration::from_secs(2),
            gate_port: None,
            invitee: None,
            ready_wait: Duration::from_secs(300),
        }
    }

    pub(crate) fn remote(&self) -> Result<Remote, CliError> {
        match &self.via {
            ConnectVia::Ssh(destination) => {
                check_destination(destination)?;
                Ok(Remote::Ssh(SshRemote::new(
                    self.ssh_program.clone(),
                    destination,
                    &self.exchange,
                )?))
            }
            ConnectVia::Local => Ok(Remote::Local(LocalRemote::new(&self.exchange)?)),
        }
    }
}

impl Session {
    /// The claim exchange of `stratum connect`: reads the challenge the host
    /// wrote, checks it, shows it, asks, signs and writes the signed request.
    /// Then it waits for `result.json` and checks it against this key.
    ///
    /// In order, and each check refuses before anything is signed:
    ///
    /// 1. this machine's clock and the host's differ by at most
    ///    30 seconds;
    /// 2. `challenge.json` is a regular file within its size bound, of this
    ///    format version, with no unknown member;
    /// 3. it names `--expect-node`, this key as claimant, the admin port given,
    ///    the host's own claim URL with method `POST`, the directory's instance
    ///    name, and the nonce and expiry of its own claim body;
    /// 4. [`claim_check_at`] re-derives the initial configuration from the
    ///    change list with this client's own seed and compares the hash;
    /// 5. the operator is shown the node, the key, the origin, the name, the
    ///    backup recipient, the hash and the changes, and agrees.
    ///
    /// `result.json` is written into a directory the operator's login can write and
    /// carries nothing that ties it to the challenge just signed, so this function
    /// can report a stale or forged file as done; [`Session::connect`] checks the
    /// claim against the node's own `/readyz` and is the entry point to use.
    ///
    /// This function does not look at the node: whether it is already claimed is
    /// [`Session::connect`]'s question, and a challenge file left from a claim
    /// that has happened is checked and signed like any other.
    ///
    /// # Errors
    ///
    /// [`CliError::Refused`] for any failed check, [`CliError::NotConfirmed`],
    /// [`CliError::TimedOut`] when `ssh` or the host is too slow, and the
    /// key-file and clock errors.
    pub fn connect_exchange(&self, options: &ConnectOptions) -> Result<ResultFile, CliError> {
        let remote = options.remote()?;
        self.exchange(&remote, options)
    }

    pub(crate) fn exchange(
        &self,
        remote: &Remote,
        options: &ConnectOptions,
    ) -> Result<ResultFile, CliError> {
        let key = self.key()?;
        let claimant = key.public();
        let host = remote.clock()?;
        let ours = client::now()?.as_secs();
        if clock_skew_exceeded(host, ours) {
            return Err(CliError::Refused(format!(
                "the host's clock reads {host} and this machine's reads {ours} (Unix seconds): \
                 they differ by more than {MAX_CLOCK_SKEW_SECS} seconds, and the node accepts a \
                 signature for only 60. Nothing was signed. Set the clock on whichever machine is \
                 wrong (for example with NTP) and run the command again"
            )));
        }
        let (file, checked) = read_challenge(remote, options, &claimant, ours)?;
        let hash = checked.body().config_sha256();
        self.show_challenge(&file, &checked, claimant)?;
        self.agree(options, hash)?;
        // The signature is made now, not when the challenge was read: the node
        // accepts it for 60 seconds from this moment.
        let authorization = self.claim_sign(&file.url, &checked)?;
        remote.write_authorization(&authorization)?;
        self.output().note(
            "signed, and written to the exchange directory by a temporary name and a rename. \
             Waiting for the host to send it to the node",
        )?;
        Self::wait_result(remote, options, &file, claimant)
    }

    fn show_challenge(
        &self,
        file: &ChallengeFile,
        checked: &CheckedClaim,
        claimant: DidNostr,
    ) -> Result<(), CliError> {
        let out = self.output();
        let value = |path: &str| {
            file.changes
                .iter()
                .rev()
                .find(|change| change.path() == path)
                .map_or_else(
                    || "(not set)".to_owned(),
                    |change| match change.value() {
                        stratum_node_config::Value::String(s) => sanitize(s),
                        stratum_node_config::Value::StringList(list) => sanitize(&list.join(", ")),
                        other => sanitize(&format!("{other:?}")),
                    },
                )
        };
        out.note("You are about to sign the claim of a Stratum node. Check every line:")?;
        out.note(&format!("  node             {}", file.node))?;
        out.note(&format!(
            "  administrator    {claimant}  (this key; it becomes the only administrator)"
        ))?;
        out.note(&format!("  instance         {}", sanitize(&file.instance)))?;
        out.note(&format!("  node name        {}", value("node.name")))?;
        out.note(&format!(
            "  canonical origin {}  (fixed when the first member joins)",
            value("node.canonical_origin")
        ))?;
        out.note(&format!(
            "  backup recipient {}",
            value("backup.age_recipients")
        ))?;
        out.note(&format!(
            "  config sha256    {}",
            checked.body().config_sha256()
        ))?;
        out.note(&format!(
            "  request          POST {}  (expires at {} Unix time)",
            file.url,
            checked.body().expires_at()
        ))?;
        out.note("  the initial configuration, derived here from the change list:")?;
        for line in checked.display_lines() {
            out.note(&format!("    {line}"))?;
        }
        out.note(NO_REBIND_STATEMENT)?;
        Ok(())
    }

    /// Asks, or, without a terminal or with `--yes`, requires the hash the
    /// operator read on the host.
    fn agree(&self, options: &ConnectOptions, hash: Sha256Digest) -> Result<(), CliError> {
        let hint = format!(
            "pass --yes --expect-config-sha256 {hash} only if that is the hash the host flow showed you"
        );
        match (options.confirmation, options.expect_config_sha256) {
            (Confirmation::Assumed, None) => Err(CliError::Refused(format!(
                "--yes alone does not sign a claim: the display above is for you to read. \
                 {hint}. Nothing was signed"
            ))),
            (Confirmation::Assumed, Some(expected)) if expected != hash => {
                Err(CliError::Refused(format!(
                    "the claim binds configuration {hash}, not the {expected} you gave. Nothing \
                     was signed"
                )))
            }
            (Confirmation::Assumed, Some(_)) => Ok(()),
            (_, expected) => {
                if let Some(expected) = expected {
                    if expected != hash {
                        return Err(CliError::Refused(format!(
                            "the claim binds configuration {hash}, not the {expected} you gave. \
                             Nothing was signed"
                        )));
                    }
                }
                match self
                    .output()
                    .confirm("Sign this claim with your key and let the host send it?")?
                {
                    Some(true) => Ok(()),
                    Some(false) => Err(CliError::NotConfirmed),
                    None => Err(CliError::Refused(format!(
                        "standard input is not a terminal, so the claim cannot be confirmed; \
                         {hint}. Nothing was signed"
                    ))),
                }
            }
        }
    }

    fn wait_result(
        remote: &Remote,
        options: &ConnectOptions,
        file: &ChallengeFile,
        claimant: DidNostr,
    ) -> Result<ResultFile, CliError> {
        let started = Instant::now();
        loop {
            match remote.read(RESULT_FILE, MAX_RESULT_BYTES)? {
                Read::Bytes(bytes) => {
                    let result = ResultFile::from_bytes(&bytes).map_err(|err| {
                        CliError::Refused(format!("{err}; the claim is not reported as done"))
                    })?;
                    return check_result(&result, options, claimant);
                }
                Read::Absent => {}
            }
            // A new challenge replaces the old one: this signature is for the
            // old one, and nothing here signs a new challenge unasked.
            if let Read::Bytes(bytes) = remote.read(CHALLENGE_FILE, MAX_CHALLENGE_BYTES)? {
                if ChallengeFile::from_bytes(&bytes)
                    .is_ok_and(|now| now.challenge_id != file.challenge_id)
                {
                    return Err(CliError::Refused(
                        "the host issued a new challenge while this one was waiting; run \
                         stratum connect again to check and sign it"
                            .to_owned(),
                    ));
                }
            }
            if started.elapsed() >= options.result_wait {
                return Err(CliError::TimedOut(
                    "the host has not reported the claim as done. Look at the host flow's screen: \
                     if it asked for a fresh signature (a value older than 60 seconds is refused), \
                     run stratum connect again while the challenge is still valid"
                        .to_owned(),
                ));
            }
            std::thread::sleep(options.poll);
        }
    }
}

impl Session {
    /// `stratum connect`: the whole operator side of a guided deployment.
    ///
    /// It opens the forward to the node's admin port (a Unix socket in a
    /// private directory; nothing listens on a TCP port here), reads
    /// `/readyz` and refuses before anything is signed if the node is not the
    /// one `--expect-node` names. Then:
    ///
    /// - on an unclaimed node it runs [`connect_exchange`](Self::connect_exchange)
    ///   and checks the host's report against the node's own `/readyz`;
    /// - on a claimed node it never asks for a challenge. It proves with one
    ///   signed read-only request that this key is the administrator, and
    ///   refuses, naming both DIDs when it can, if it is not;
    ///
    /// Before the first signed request of a run, and again after each wait that
    /// can span a node restart, it runs the host's own check over the same
    /// authenticated channel (`stratum-deploy check-node`: only the node's
    /// account owns the admin port, and the node there is the one named) and
    /// reads the answer from that command's output. `settled.json` is only the
    /// signal that the host has finished; a host with no such command is
    /// refused with the remedy, before anything is signed.
    ///
    /// It then makes the first backup through the forward (verifying its
    /// signed manifest and printing the command that copies it off the host).
    /// If the backup fails it stops there, with the backup's remedy and no
    /// invitation. Otherwise it issues a first invitation for
    /// [`ConnectOptions::invitee`] and prints the last screen.
    ///
    /// # Errors
    ///
    /// Those of [`connect_exchange`](Self::connect_exchange), and
    /// [`CliError::Local`] or [`CliError::TimedOut`] when the forward does not
    /// come up.
    pub fn connect(&self, options: &ConnectOptions) -> Result<u8, CliError> {
        let remote = options.remote()?;
        if options.via == ConnectVia::Local {
            self.local_key_gate()?;
        }
        let key = self.key()?;
        let me = key.public();
        let url: LoopbackUrl = format!("http://127.0.0.1:{}", options.admin_port)
            .parse()
            .map_err(|_| CliError::Usage("--admin-port is not a port".to_owned()))?;
        let (tunnel, node) = match &options.via {
            ConnectVia::Ssh(destination) => {
                let tunnel = Tunnel::open(&options.ssh_program, destination, options.admin_port)?;
                let node = self.for_node(url, Some(tunnel.socket().to_owned()));
                (Some(tunnel), node)
            }
            ConnectVia::Local => (None, self.for_node(url, None)),
        };
        let client = node.client()?;
        let ready = readyz(&client).map_err(|err| forward_error(options, &err))?;
        // Before anything is signed: the node at the end of the forward is the
        // one the operator named.
        check_expected_node(ready.node_did, Some(&options.expect_node))?;
        let vouch = if is_claimed(&ready) {
            let vouch = Self::await_settled(&node, &remote, options)?;
            vouch.check(&node)?;
            self.prove_administrator(&node, &remote, me)?;
            vouch
        } else {
            self.claim_over_the_forward(&node, &remote, options, me)?
        };
        Self::wait_ready(&node, options)?;
        // The node may have restarted while it was waited for.
        vouch.check(&node)?;
        // Without a backup there is nothing the operator can rely on yet, and
        // nothing about this node that the manifest's signature has vouched for:
        // stop here, with the backup's own remedy, and make no invitation.
        if let Err(err) = self.first_backup(&node, options) {
            drop(tunnel);
            self.output().error(&err);
            return Ok(err.exit_code());
        }
        self.first_invitation(&node, options, &vouch)?;
        self.last_screen(&node)?;
        drop(tunnel);
        Ok(exit::OK)
    }

    /// The unclaimed half of [`connect`](Self::connect): the exchange, then the
    /// checks of what the host reports against the node's own `/readyz`, then
    /// the wait for the host's `settled.json`.
    fn claim_over_the_forward<'a>(
        &self,
        node: &Session,
        remote: &'a Remote,
        options: &'a ConnectOptions,
        me: DidNostr,
    ) -> Result<HostVouch<'a>, CliError> {
        let result = self.exchange(remote, options)?;
        // The host restarts the node after the claim when an origin was set,
        // so a refused connection here is waited out, not an error.
        let after = Self::await_answer(node, options)?;
        check_expected_node(after.node_did, Some(&options.expect_node))?;
        if !is_claimed(&after) || after.head_revision < result.revision {
            return Err(CliError::Refused(
                "the host reports the claim as done but the node does not: it still reports \
                 itself unclaimed. Nothing further was done"
                    .to_owned(),
            ));
        }
        if after.head_revision == result.revision
            && after
                .public_config_hash
                .as_deref()
                .is_some_and(|hash| hash != result.public_config_hash.to_string())
        {
            return Err(CliError::Refused(
                "the node's public configuration hash is not the one the host reported".to_owned(),
            ));
        }
        self.output().line(&format!(
            "claimed: {me} is the administrator of {} at revision {}",
            result.node_did, result.revision
        ))?;
        Self::await_settled(node, remote, options)
    }

    /// Reads `/readyz` through the forward until it answers, for up to the
    /// wait: a node that is restarting refuses connections for a while.
    fn await_answer(node: &Session, options: &ConnectOptions) -> Result<Readyz, CliError> {
        let started = Instant::now();
        loop {
            match node.client().and_then(|client| readyz(&client)) {
                Ok(ready) => return Ok(ready),
                Err(err) if started.elapsed() >= options.ready_wait => {
                    return Err(CliError::TimedOut(format!(
                        "the node did not answer through the forward within the wait ({err}). \
                         Look at the host flow's screen, then run stratum connect again"
                    )))
                }
                Err(_) => std::thread::sleep(options.poll),
            }
        }
    }

    /// Waits for `settled.json`, the host's statement that the claim and the
    /// node's restart are over, and reads from it the node account the host
    /// will check. The file is only that signal. It is written once, in a
    /// directory the operator's login can write, and a copy from an earlier run
    /// says nothing about who answers the port now, so it is never taken as
    /// proof: the returned [`HostVouch`] asks the host, in this run, over the
    /// authenticated ssh channel, and reads the answer from that command's own
    /// output. A host whose file names no account (an older host) is refused
    /// with the remedy. Then `/readyz` is read again and the DID compared once
    /// more.
    ///
    /// The residual is a local user who takes the port in the milliseconds
    /// between the host's last check and the next signed request. The reply
    /// that matters most is verified (the backup manifest is signed by the
    /// node); the invitation's origin and token are not, and the node field of
    /// an invitation proves nothing against a squatter, which echoes the public
    /// DID it reads from `/readyz`. A signed request is good for 60 seconds.
    fn await_settled<'a>(
        node: &Session,
        remote: &'a Remote,
        options: &'a ConnectOptions,
    ) -> Result<HostVouch<'a>, CliError> {
        let started = Instant::now();
        let account = loop {
            if let Read::Bytes(bytes) = remote.read(SETTLED_FILE, MAX_SETTLED_BYTES)? {
                let settled = SettledFile::from_bytes(&bytes)
                    .map_err(|err| CliError::Refused(format!("{err}; nothing signed was sent")))?;
                if settled.node_did != options.expect_node {
                    return Err(CliError::Refused(format!(
                        "{SETTLED_FILE} names node {}, not the expected {}. Nothing signed was sent",
                        settled.node_did, options.expect_node
                    )));
                }
                let Some(account) = settled.node_account else {
                    let label = match &options.via {
                        ConnectVia::Ssh(destination) => destination.as_str(),
                        ConnectVia::Local => "this host",
                    };
                    return Err(ssh::old_host(label));
                };
                check_account(&account)?;
                break account;
            }
            if started.elapsed() >= options.ready_wait {
                return Err(CliError::TimedOut(format!(
                    "the host has not written {SETTLED_FILE}: its flow has not finished the restart \
                     stage, or it is an older version. No signed request was sent. Let the host \
                     flow finish (or run it again), then run stratum connect again"
                )));
            }
            std::thread::sleep(options.poll);
        };
        let again = Self::await_answer(node, options)?;
        check_expected_node(again.node_did, Some(&options.expect_node))?;
        if !is_claimed(&again) {
            return Err(CliError::Refused(
                "the node no longer reports itself claimed. Nothing signed was sent".to_owned(),
            ));
        }
        Ok(HostVouch {
            remote,
            options,
            account,
        })
    }

    /// `stratum connect --local`: before generating or using any key on the
    /// host, says what that means and asks for a typed confirmation. A key
    /// that lives on the host can be read by root and by anyone with console
    /// access to it. Without a terminal this refuses.
    ///
    /// # Errors
    ///
    /// [`CliError::NotConfirmed`] unless the phrase is typed at a terminal;
    /// key-file errors when the key has to be generated.
    fn local_key_gate(&self) -> Result<(), CliError> {
        self.output().note(
            "WARNING: --local runs stratum connect on the host itself. A key made or kept on the \
             host can be read by root, and by anyone with console access to this machine or its \
             disk (a cloud provider's console included). Anyone who can read it can act as the \
             administrator of this node. Use --ssh from your own machine unless you accept that.",
        )?;
        if !typed_confirmation(
            "Do you accept that the operator key will be readable by root on this host?",
            LOCAL_PHRASE,
        )? {
            return Err(CliError::NotConfirmed);
        }
        if std::fs::symlink_metadata(self.key_path()?).is_err() {
            self.key_generate(self.key_path()?)?;
        }
        Ok(())
    }

    /// `stratum connect --prepare`: before the host flow, makes the operator
    /// key file on this machine if it does not exist, prints the DID to give
    /// the host flow, and says what is needed to keep the node usable: the
    /// no-rebind rule, a copy of the key file under your own custody, and an
    /// `age` identity that never leaves your machine.
    ///
    /// # Errors
    ///
    /// [`CliError::MissingKeyFile`] without a key file path, and key-file errors.
    pub fn connect_prepare(&self) -> Result<u8, CliError> {
        let path = self.key_path()?;
        if std::fs::symlink_metadata(path).is_ok() {
            self.output()
                .note("using the key file that is already there")?;
            self.key_show()?;
        } else {
            self.key_generate(path)?;
        }
        let out = self.output();
        out.note(NO_REBIND_STATEMENT)?;
        out.note(&format!(
            "Copy {} somewhere only you control (an encrypted drive, a password manager) now, \
             before the node is claimed.",
            sanitize(&path.display().to_string())
        ))?;
        out.note(
            "Make a post-quantum age identity on this machine too, for backups: \
             `age-keygen -pq -o backup-identity.txt`. Give the host flow only the public \
             recipient (age1pq1...); the identity file stays here.",
        )?;
        out.note(
            "Then run the host flow on the host as root: stratum-deploy --claim, and give it the DID above.",
        )?;
        Ok(exit::OK)
    }

    /// One signed read-only request: only the administrator may read the
    /// configuration. `result.json` is a report in a directory the login can
    /// write, so it is used only to name the other administrator.
    fn prove_administrator(
        &self,
        node: &Session,
        remote: &Remote,
        me: DidNostr,
    ) -> Result<(), CliError> {
        let key = self.key()?;
        let client = node.client()?;
        let response = client.get(CONFIG, Some(&key))?;
        if (200..300).contains(&response.status) {
            self.output().note(
                "the node is already claimed, and this key is its administrator: no new challenge \
                 is requested. Continuing with the first backup",
            )?;
            return Ok(());
        }
        let other = match remote.read(RESULT_FILE, MAX_RESULT_BYTES) {
            Ok(Read::Bytes(bytes)) => ResultFile::from_bytes(&bytes).ok().map(|r| r.administrator),
            _ => None,
        };
        Err(CliError::Refused(match other {
            Some(other) if other != me => format!(
                "this node is already claimed by {other} (as the host reports it), and this key \
                 is {me}. There is no rebind; nothing was signed"
            ),
            _ => format!(
                "this node is already claimed and the node does not accept this key ({me}) as its \
                 administrator (HTTP {}). There is no rebind; nothing was signed",
                response.status
            ),
        }))
    }

    /// Waits for a claimed node to answer as such: `ready`, or `degraded` once
    /// claimed (the work services the claim does not need, the runner and the
    /// proxy, may not be running; the backup says what it needs, and the node
    /// refuses it if it cannot make one). Restarts after the claim (the host
    /// flow restarts the node when an origin was set) are waited out.
    fn wait_ready(node: &Session, options: &ConnectOptions) -> Result<(), CliError> {
        let started = Instant::now();
        loop {
            let ready = node.client().and_then(|client| readyz(&client));
            match ready {
                Ok(ready) if ready.status == "ready" => return Ok(()),
                Ok(ready) if ready.status == "degraded" && is_claimed(&ready) => {
                    node.output().note(
                        "the node reports `degraded` (a service other than the claim, such as the \
                         work plane, is not reachable); continuing, and the backup will say if it \
                         cannot be made",
                    )?;
                    return Ok(());
                }
                _ if started.elapsed() >= options.ready_wait => {
                    return Err(CliError::TimedOut(
                        "the node did not answer as a claimed node within the wait. Look at the \
                         host flow's screen, then run stratum connect again"
                            .to_owned(),
                    ))
                }
                _ => std::thread::sleep(options.poll),
            }
        }
    }

    /// The first backup, through the forward, with its manifest verified by
    /// [`Session::backup`]; and the command that copies it off the host.
    fn first_backup(&self, node: &Session, options: &ConnectOptions) -> Result<(), CliError> {
        self.output()
            .note("making the first backup through the forward...")?;
        match node.backup_in(None, Some(&options.expect_node)) {
            Ok((_, directory)) => {
                self.print_copy_off(options, &directory)?;
                Ok(())
            }
            Err(err) => {
                self.output().note(
                    "the first backup was not made. If the host flow has not finished its backup \
                     recipient stage, finish it and run stratum connect again: a claimed node \
                     goes straight to this step",
                )?;
                Err(err)
            }
        }
    }

    /// The node's backup directory is a path inside the node's own container,
    /// in a named volume of the node account's daemon: not a path the operator's
    /// login can read. The documented copy-off is `node cp` as root on the host
    /// (through `stratum-instance`), then a copy from there.
    fn print_copy_off(&self, options: &ConnectOptions, directory: &str) -> Result<(), CliError> {
        const ROOT: &str = "/var/lib/stratum/backups/";
        let name = directory.strip_prefix(ROOT).unwrap_or("");
        let plain = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            && name != "."
            && name != "..";
        if !plain {
            self.output().line(&format!(
                "the node says it wrote the backup to {}; that is not a directory under {ROOT}, so no copy command is printed. Copy it off the volume as the deploy guide describes",
                sanitize(directory)
            ))?;
            return Ok(());
        }
        let instance = instance_of(&options.exchange).unwrap_or("INSTANCE");
        // `stratum-instance ... node` runs `docker compose` as the node account in
        // the release's deploy directory, so a destination path in its arguments
        // would be resolved there. The stream form writes a tar archive to
        // standard output instead, and the redirection is done by the login's own
        // shell, in the login's own directory, as the login.
        let copy =
            format!("sudo stratum-instance {instance} node cp node:{ROOT}{name} - > {name}.tar");
        let ConnectVia::Ssh(destination) = &options.via else {
            self.output()
                .line(&format!("copy it off the volume, on this host:\n  {copy}"))?;
            return Ok(());
        };
        self.output().line(&format!(
            "the backup is inside the node's volume on the host, so copy it off in two steps. On the host, as the login you gave --ssh:\n  {copy}\nthen from your machine:\n  scp -- {} .",
            quote(&format!("{destination}:{name}.tar"))
        ))?;
        Ok(())
    }

    /// The first invitation. The question for the invitee can wait for a person
    /// for any length of time, so the host is asked after the answer, immediately
    /// before the first signed request; with no invitee nothing is signed and
    /// the host is not asked.
    fn first_invitation(
        &self,
        node: &Session,
        options: &ConnectOptions,
        vouch: &HostVouch<'_>,
    ) -> Result<(), CliError> {
        let asked = if options.invitee.is_none() {
            Self::ask_invitee()?
        } else {
            options.invitee
        };
        let Some(subject) = asked else {
            self.output().line(
                "no invitation was made. When you want one: stratum invite create <member DID>, \
                 over the same forward (stratum connect --invite <DID> makes it for you)",
            )?;
            return Ok(());
        };
        vouch.check(node)?;
        let gate = options
            .gate_port
            .and_then(|port| format!("127.0.0.1:{port}").parse::<ConnectAddress>().ok());
        node.invite_create(&InviteOptions {
            subject,
            expires_in: None,
            operation_id: None,
            expect_node: Some(options.expect_node),
            gate,
        })?;
        if let (ConnectVia::Ssh(destination), Some(port)) = (&options.via, options.gate_port) {
            self.output().line(&format!(
                "if the node has no public name, the member reaches it through a forward of their \
                 own, with the login they were given on the host, which stays open while they join:\n  ssh -N -L {port}:127.0.0.1:{port} -- MEMBER_LOGIN@{}",
                destination.rsplit('@').next().unwrap_or(destination)
            ))?;
        }
        Ok(())
    }

    fn ask_invitee() -> Result<Option<DidNostr>, CliError> {
        let stdin = io::stdin();
        if !stdin.is_terminal() {
            return Ok(None);
        }
        {
            let mut err = io::stderr().lock();
            write!(err, "DID of the first member to invite (Enter to skip): ")
                .and_then(|()| err.flush())
                .map_err(|err| CliError::Local(format!("writing the question failed: {err}")))?;
        }
        let mut line = String::new();
        stdin
            .lock()
            .read_line(&mut line)
            .map_err(|err| CliError::Local(format!("reading the answer failed: {err}")))?;
        let line = line.trim();
        if line.is_empty() {
            return Ok(None);
        }
        line.parse::<DidNostr>()
            .map(Some)
            .map_err(|_| CliError::Usage("that is not a did:nostr identity".to_owned()))
    }

    /// The last screen: what the node reports, and what to do next.
    fn last_screen(&self, node: &Session) -> Result<(), CliError> {
        self.output().line("")?;
        node.status()?;
        self.output().line(
            "Next: keep tuning the configuration with `stratum guide` (see the guided-setup page). \
             To open the terminal interface against this node, run \
             `stratum tui --ssh <destination> --exchange <DIR> --expect-node <DID>` (it makes the \
             same host check as this command; without `--exchange` it does not).",
        )?;
        Ok(())
    }
}

/// The host's own, fresh evidence that the node account owns the node's port
/// and that the node there is the one pinned, obtained over the authenticated
/// channel in this run. See [`Remote::check_node`].
struct HostVouch<'a> {
    remote: &'a Remote,
    options: &'a ConnectOptions,
    account: String,
}

impl HostVouch<'_> {
    /// Asks the host now.
    fn check(&self, node: &Session) -> Result<(), CliError> {
        self.remote.check_node(
            self.options.admin_port,
            &self.account,
            self.options.expect_node,
        )?;
        node.output().note(
            "the host confirms that only the node's own account answers the admin port, and that \
             the node there is the one you named",
        )
    }
}

/// What a failed first request through the forward most likely means. The
/// forward comes up even when the host will not carry it: OpenSSH learns of a
/// refusal when the first connection is opened, so the first request fails
/// like any other and ssh's own message (`administratively prohibited`, `open
/// failed`) is on standard error above.
fn forward_error(options: &ConnectOptions, err: &CliError) -> CliError {
    match &options.via {
        ConnectVia::Ssh(destination) => CliError::Local(format!(
            "no answer through the ssh forward to {destination} ({err}). If ssh printed \
             \"administratively prohibited\" or \"open failed\", the host forbids this forward for \
             this login: it needs AllowTcpForwarding to allow local forwarding and a PermitOpen \
             that includes 127.0.0.1:{}. Otherwise the node is not answering on that port. \
             Nothing was sent to the node",
            options.admin_port
        )),
        ConnectVia::Local => CliError::Local(format!(
            "the node does not answer on 127.0.0.1:{} ({err})",
            options.admin_port
        )),
    }
}

/// Whether `/readyz` describes a claimed node: `ready`, or past revision 0.
/// An unclaimed node whose signer has not answered reports `degraded` at
/// revision 0 and is not claimed.
fn is_claimed(ready: &Readyz) -> bool {
    ready.status == "ready" || ready.head_revision > 0
}

/// Checks `result.json` against this key and the node the operator named. The
/// file is written into a directory the operator's login owns, so it is a
/// report to compare, not proof; the node's own `/readyz` is checked next.
pub(crate) fn check_result(
    result: &ResultFile,
    options: &ConnectOptions,
    claimant: DidNostr,
) -> Result<ResultFile, CliError> {
    if result.node_did != options.expect_node {
        return Err(CliError::Refused(format!(
            "result.json names node {}, not the expected {}",
            result.node_did, options.expect_node
        )));
    }
    if result.administrator != claimant {
        return Err(CliError::Refused(format!(
            "this node's administrator is {}, not this key's {claimant}; there is no rebind",
            result.administrator
        )));
    }
    Ok(result.clone())
}

/// Reads `challenge.json` and binds every field before the claim check.
fn read_challenge(
    remote: &Remote,
    options: &ConnectOptions,
    claimant: &DidNostr,
    now: u64,
) -> Result<(ChallengeFile, CheckedClaim), CliError> {
    let bytes = match remote.read(CHALLENGE_FILE, MAX_CHALLENGE_BYTES)? {
        Read::Absent => {
            return Err(CliError::Refused(format!(
                "there is no {CHALLENGE_FILE} in {} yet. Run the host flow to its claim stage \
                 (stratum-deploy --claim) first; it writes the challenge there",
                sanitize(&options.exchange)
            )))
        }
        Read::Bytes(bytes) => bytes,
    };
    let file =
        ChallengeFile::from_bytes(&bytes).map_err(|err| CliError::Refused(err.to_string()))?;
    let refuse = |why: String| CliError::Refused(format!("{why}. Nothing was signed"));
    if file.node != options.expect_node {
        return Err(refuse(format!(
            "the host's challenge is for node {}, not the expected {}",
            file.node, options.expect_node
        )));
    }
    if file.claimant != *claimant {
        return Err(refuse(format!(
            "the host's challenge is for claimant {}, but this key is {claimant}",
            file.claimant
        )));
    }
    if file.admin_port != options.admin_port {
        return Err(refuse(format!(
            "the challenge is for admin port {}, not the {} you gave",
            file.admin_port, options.admin_port
        )));
    }
    let want_url = format!("http://127.0.0.1:{}{CLAIM}", options.admin_port);
    if file.url != want_url || file.method != "POST" {
        return Err(refuse(format!(
            "the challenge asks for a signature on {} {}, not POST {want_url}",
            sanitize(&file.method),
            sanitize(&file.url)
        )));
    }
    if instance_of(&options.exchange) != Some(file.instance.as_str()) {
        return Err(refuse(
            "the challenge is for another instance than the exchange directory's".to_owned(),
        ));
    }
    if file.base_revision != 0 {
        return Err(refuse("the challenge is not for a first claim".to_owned()));
    }
    let body = ClaimBody::parse(file.claim_body.as_bytes())
        .map_err(|_| refuse("the claim body is not acceptable".to_owned()))?;
    if body.nonce() != file.challenge_id || body.expires_at() != file.expires_at {
        return Err(refuse(
            "the challenge file and its claim body disagree about the nonce or the expiry"
                .to_owned(),
        ));
    }
    let checked = claim_check_at(
        &file.claim_body,
        &options.expect_node,
        claimant,
        &file.changes,
        UnixTime::from_secs(now),
    )?;
    Ok((file, checked))
}

/// Asks for a typed phrase on standard input, for the one question a yes
/// would be too easy an answer to. Returns `false` without a terminal.
pub(crate) fn typed_confirmation(question: &str, phrase: &str) -> Result<bool, CliError> {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        return Ok(false);
    }
    {
        let mut err = io::stderr().lock();
        write!(err, "{question}\nType \"{phrase}\" to continue: ")
            .and_then(|()| err.flush())
            .map_err(|err| CliError::Local(format!("writing the question failed: {err}")))?;
    }
    let mut answer = String::new();
    stdin
        .lock()
        .read_line(&mut answer)
        .map_err(|err| CliError::Local(format!("reading the answer failed: {err}")))?;
    Ok(answer.trim() == phrase)
}
