//! `stratum connect` against the fake node, through a stand-in `ssh`: the
//! forward half of rows `GD44`, `GD44c`, `GD45`, `GD47`, `GD48` and `GD49` of
//! `docs/expectations/guided-deployment.md`, and the claim exchange end to end.
//!
//! The stand-in `ssh` is a script on `PATH`. With `-L <socket>:127.0.0.1:<port>`
//! it listens on the socket and relays to the fake node's port; otherwise it
//! runs the remote command with the local shell, as ssh would on the host.
//! Nothing here has run over a real ssh.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use stratum_node_config::exchange::{
    initial_config_sha256, ChallengeFile, ResultFile, SettledFile, AUTHORIZATION_FILE,
    CHALLENGE_FILE, EXCHANGE_VERSION, RESULT_FILE, SETTLED_FILE,
};
use stratum_node_config::{Change, ConfigDocument};
use stratum_node_core::{ChallengeId, ClaimBody, ClaimFields, Revision, Sha256Digest, UnixTime};
use support::{key, FakeNode, Fixture, Run, OPERATOR_SECRET_HEX, OTHER_SECRET_HEX};

/// The host's `stratum-deploy`, as far as `check-node` goes: it answers as the
/// file `check-mode` beside it says, and logs each call. No file, no command
/// (an older host).
const HOST_TOOL: &str = r#"#!/bin/sh
here=$(dirname "$0")
echo "$*" >> "$here/check.log"
[ "$1" = check-node ] || { echo "unknown subcommand" >&2; exit 2; }
did=""
while [ "$#" -gt 0 ]; do
  case "$1" in --expect-node) did="$2" ;; esac
  shift
done
mode=$(cat "$here/check-mode" 2>/dev/null || echo ok)
case "$mode" in
  pass:*)
    # Passes this many calls (counted from the log), then answers as a squatter.
    calls=$(wc -l < "$here/check.log")
    if [ "$calls" -gt "${mode#pass:}" ]; then
      echo "127.0.0.1:7468 is answered by a socket of user ID [1001], not only by the node daemon account" >&2
      exit 10
    fi
    printf 'stratum-check-node 1 %s 900\n' "$did" ;;
  ok) printf 'stratum-check-node 1 %s 900\n' "$did" ;;
  squatter)
    echo "127.0.0.1:7468 is answered by a socket of user ID [1001], not only by the node daemon account" >&2
    exit 10 ;;
  garbage) echo "fine" ;;
esac
"#;

const SSH: &str = r#"#!/bin/sh
PATH="$(dirname "$0"):$PATH"
tunnel=""
while [ "$1" != "--" ]; do
  case "$1" in -L) tunnel="$2"; shift ;; esac
  shift
done
shift
shift
if [ -z "$tunnel" ]; then
  # A login shell that is not POSIX: only `sh -c '<script>'` is understood.
  case "$1" in
    "sh -c '"*) ;;
    *) echo "fish: syntax error" >&2; exit 127 ;;
  esac
fi
if [ -n "$tunnel" ]; then
  exec python3 -I -c '
import os, socket, sys, threading
sock, host, port = sys.argv[1].rsplit(":", 2)
srv = socket.socket(socket.AF_UNIX)
srv.bind(sock)
os.chmod(sock, 0o600)
srv.listen(16)
def pipe(a, b):
    try:
        while True:
            d = a.recv(65536)
            if not d:
                break
            b.sendall(d)
    except OSError:
        pass
    finally:
        try:
            b.shutdown(socket.SHUT_WR)
        except OSError:
            pass
while True:
    c, _ = srv.accept()
    t = socket.create_connection((host, int(port)))
    threading.Thread(target=pipe, args=(c, t), daemon=True).start()
    threading.Thread(target=pipe, args=(t, c), daemon=True).start()
' "$tunnel"
fi
exec sh -c "$1"
"#;

struct Rig {
    fx: Fixture,
    node: FakeNode,
    bin: PathBuf,
    exchange: PathBuf,
}

impl Rig {
    fn new(node: FakeNode) -> Self {
        let fx = Fixture::new();
        let bin = fx.path("bin");
        fs::create_dir(&bin).expect("test step");
        let ssh = bin.join("ssh");
        fs::write(&ssh, SSH).expect("test step");
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).expect("test step");
        let tool = bin.join("stratum-deploy");
        fs::write(&tool, HOST_TOOL).expect("test step");
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).expect("test step");
        let exchange = fx.path("run").join("forum");
        fs::create_dir_all(&exchange).expect("test step");
        fs::set_permissions(&exchange, fs::Permissions::from_mode(0o700)).expect("test step");
        let rig = Self {
            fx,
            node,
            bin,
            exchange,
        };
        rig.settle();
        rig
    }

    /// The host's statement that the restart is over and the port was checked.
    fn settle(&self) {
        let file = SettledFile {
            version: EXCHANGE_VERSION,
            node_did: self.node.did(),
            node_account: Some("stratum-node".to_owned()),
            written_at: Some(UnixTime::from_secs(support::now().as_secs())),
        };
        fs::write(self.exchange.join(SETTLED_FILE), file.to_bytes()).expect("test step");
    }

    /// How the host's `check-node` answers from now on.
    fn host_check(&self, mode: &str) {
        fs::write(self.bin.join("check-mode"), mode).expect("test step");
    }

    /// What the host's `check-node` was asked, one line per call.
    fn host_checks(&self) -> Vec<String> {
        fs::read_to_string(self.bin.join("check.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn unsettle(&self) {
        fs::remove_file(self.exchange.join(SETTLED_FILE)).expect("test step");
    }

    /// The library entry point, in this process, with short waits: for the
    /// cases that depend on time.
    fn connect_in_process(
        &self,
        tune: impl FnOnce(&mut stratum_node_cli::ConnectOptions),
    ) -> Result<u8, stratum_node_cli::CliError> {
        let mut options = stratum_node_cli::ConnectOptions::new(
            stratum_node_cli::ConnectVia::Ssh("alice@host.example".into()),
            self.exchange.to_str().expect("test step"),
            self.node.did(),
            self.node.port,
        );
        options.ssh_program = self.bin.join("ssh");
        options.confirmation = stratum_node_cli::Confirmation::Assumed;
        options.ready_wait = std::time::Duration::from_secs(3);
        options.poll = std::time::Duration::from_millis(50);
        options.result_wait = std::time::Duration::from_secs(20);
        tune(&mut options);
        let session = stratum_node_cli::Session::new(
            "http://127.0.0.1:1".parse().expect("test step"),
            Some(self.fx.key_file.clone()),
            stratum_node_cli::Output::new(stratum_node_cli::OutputFormat::Human),
        );
        session.connect(&options)
    }

    fn connect(&self, extra: &[&str]) -> Run {
        self.connect_with(&self.fx.key_file, extra)
    }

    fn connect_with(&self, key_file: &Path, extra: &[&str]) -> Run {
        let port = self.node.port.to_string();
        let exchange = self.exchange.to_str().expect("test step");
        let node = self.node.did().to_string();
        let mut args = vec![
            "connect",
            "--ssh",
            "alice@host.example",
            "--expect-node",
            &node,
            "--admin-port",
            &port,
            "--gate-port",
            "7461",
            "--exchange",
            exchange,
        ];
        args.extend_from_slice(extra);
        let path = format!(
            "{}:{}",
            self.bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let tmp = self.fx.path("runtime");
        fs::create_dir_all(&tmp).expect("test step");
        let runtime = tmp.to_str().expect("test step").to_owned();
        self.fx.run_env(
            "http://127.0.0.1:1",
            &args,
            &[
                ("PATH", &path),
                ("XDG_RUNTIME_DIR", &runtime),
                ("STRATUM_KEY_FILE", key_file.to_str().expect("test step")),
            ],
        )
    }

    /// A challenge the way the host writes it, for the fake node and this key.
    fn write_challenge(&self, changes: Vec<Change>) -> Sha256Digest {
        self.write_challenge_for(self.node.did(), changes)
    }

    fn write_challenge_for(
        &self,
        node: stratum_node_core::DidNostr,
        changes: Vec<Change>,
    ) -> Sha256Digest {
        let operator = key(OPERATOR_SECRET_HEX).public();
        let hash = initial_config_sha256(&changes).expect("test step");
        let now = support::now().as_secs();
        let body = ClaimBody::new(ClaimFields {
            nonce: ChallengeId::from_bytes([9; 16]),
            node,
            claimant: operator,
            expires_at: UnixTime::from_secs(now + 280),
            base_revision: Revision::new(0),
            config_sha256: hash,
        });
        let file = ChallengeFile {
            version: EXCHANGE_VERSION,
            instance: "forum".into(),
            node,
            claimant: operator,
            challenge_id: ChallengeId::from_bytes([9; 16]),
            claim_body: String::from_utf8(body.as_bytes().to_vec()).expect("test step"),
            url: format!("http://127.0.0.1:{}/api/v1/bootstrap/claim", self.node.port),
            method: "POST".into(),
            expires_at: UnixTime::from_secs(now + 280),
            host_time: UnixTime::from_secs(now),
            admin_port: self.node.port,
            base_revision: 0,
            changes,
        };
        fs::write(self.exchange.join(CHALLENGE_FILE), file.to_bytes()).expect("test step");
        hash
    }

    fn requests(&self) -> Vec<String> {
        self.node
            .take()
            .into_iter()
            .map(|r| {
                format!(
                    "{} {}",
                    r.request_line.split(' ').next().expect("test step"),
                    r.path
                )
            })
            .collect()
    }
}

fn changes() -> Vec<Change> {
    vec![
        Change::new("node.name", "alpha"),
        Change::new("node.canonical_origin", "https://stratum.example"),
    ]
}

// ------------------------------------------------------------------- GD44

#[test]
fn gd44_a_node_at_the_end_of_the_forward_that_is_not_expect_node_is_refused_before_signing() {
    let rig = Rig::new(FakeNode::start());
    // The challenge is for `other` and agrees with `--expect-node`; only the node
    // at the end of the forward, which reports its real DID, is wrong. Without the
    // pin the flow would sign.
    let other_did = key(OTHER_SECRET_HEX).public();
    let hash = rig.write_challenge_for(other_did, changes());
    let other = other_did.to_string();
    let port = rig.node.port.to_string();
    let path = format!(
        "{}:{}",
        rig.bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let runtime = rig.fx.path("rt");
    fs::create_dir_all(&runtime).expect("test step");
    let run = rig.fx.run_env(
        "http://127.0.0.1:1",
        &[
            "connect",
            "--ssh",
            "alice@host.example",
            "--expect-node",
            &other,
            "--admin-port",
            &port,
            "--exchange",
            rig.exchange.to_str().expect("test step"),
            "--yes",
            "--expect-config-sha256",
            &hash.to_string(),
        ],
        &[
            ("PATH", &path),
            ("XDG_RUNTIME_DIR", runtime.to_str().expect("test step")),
        ],
    );
    assert_ne!(run.code, 0, "{}", run.stderr);
    assert!(run.stderr.contains(&other), "{}", run.stderr);
    assert!(
        run.stderr.contains(&rig.node.did().to_string()),
        "{}",
        run.stderr
    );
    assert!(!rig.exchange.join(AUTHORIZATION_FILE).exists());
    assert!(!rig.requests().iter().any(|r| r.contains("bootstrap")));
}

#[test]
fn gd44_a_claimed_node_that_is_not_expect_node_gets_no_signed_request_at_all() {
    let rig = Rig::new(FakeNode::start_bound());
    let other = key(OTHER_SECRET_HEX).public().to_string();
    let port = rig.node.port.to_string();
    let path = format!(
        "{}:{}",
        rig.bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let runtime = rig.fx.path("rt");
    fs::create_dir_all(&runtime).expect("test step");
    let run = rig.fx.run_env(
        "http://127.0.0.1:1",
        &[
            "connect",
            "--ssh",
            "alice@host.example",
            "--expect-node",
            &other,
            "--admin-port",
            &port,
            "--exchange",
            rig.exchange.to_str().expect("test step"),
            "--yes",
        ],
        &[
            ("PATH", &path),
            ("XDG_RUNTIME_DIR", runtime.to_str().expect("test step")),
        ],
    );
    assert_ne!(run.code, 0);
    assert!(run.stderr.contains(&other), "{}", run.stderr);
    assert_eq!(
        rig.requests(),
        ["GET /readyz"],
        "only the unsigned readiness read"
    );
}

// ------------------------------------------------------------------ GD44c

#[test]
fn gd44c_a_claimed_node_never_gets_a_challenge_and_the_administrator_continues_to_the_backup() {
    let rig = Rig::new(FakeNode::start_bound());
    let run = rig.connect(&[
        "--yes",
        "--invite",
        &key(OTHER_SECRET_HEX).public().to_string(),
    ]);
    assert_eq!(
        run.code, 0,
        "stderr: {}\nstdout: {}",
        run.stderr, run.stdout
    );
    let requests = rig.requests();
    assert!(
        !requests.iter().any(|r| r.contains("/bootstrap/")),
        "{requests:?}"
    );
    assert!(
        requests.iter().any(|r| r == "POST /api/v1/backup"),
        "{requests:?}"
    );
    assert!(!rig.exchange.join(AUTHORIZATION_FILE).exists());
    // GD45 (operator): the manifest was verified by the client's own check, and
    // the command that copies the backup off the host is printed.
    assert!(run.stdout.contains("manifest: event"), "{}", run.stdout);
    assert!(
        run.stdout.contains(
            "sudo stratum-instance forum node cp node:/var/lib/stratum/backups/backup-1-0a0b0c0d - > backup-1-0a0b0c0d.tar"
        ),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains("scp -- 'alice@host.example:backup-1-0a0b0c0d.tar' ."),
        "{}",
        run.stdout
    );
}

#[test]
fn gd44c_a_claimed_node_whose_administrator_is_another_key_is_refused_naming_both() {
    let rig = Rig::new(FakeNode::start_bound());
    // The host's own report names the administrator; the node's refusal of this
    // key's signed read is the proof.
    let other = key(OTHER_SECRET_HEX).public();
    rig.node.with(|st| st.admin = Some(other));
    let result = ResultFile {
        version: EXCHANGE_VERSION,
        administrator: other,
        node_did: rig.node.did(),
        revision: 1,
        public_config_hash: Sha256Digest::of(b"x"),
    };
    fs::write(rig.exchange.join(RESULT_FILE), result.to_bytes()).expect("test step");
    let run = rig.connect(&["--yes"]);
    assert_ne!(run.code, 0);
    assert!(run.stderr.contains(&other.to_string()), "{}", run.stderr);
    assert!(
        run.stderr
            .contains(&key(OPERATOR_SECRET_HEX).public().to_string()),
        "{}",
        run.stderr
    );
    let requests = rig.requests();
    assert!(
        !requests.iter().any(|r| r.contains("/bootstrap/")),
        "{requests:?}"
    );
    assert!(
        !requests.iter().any(|r| r == "POST /api/v1/backup"),
        "{requests:?}"
    );
}

#[test]
fn gd44c_a_forged_result_file_does_not_make_a_stranger_the_administrator() {
    // result.json says this key administers the node; the node says otherwise.
    let rig = Rig::new(FakeNode::start_bound());
    rig.node
        .with(|st| st.admin = Some(key(OTHER_SECRET_HEX).public()));
    let result = ResultFile {
        version: EXCHANGE_VERSION,
        administrator: key(OPERATOR_SECRET_HEX).public(),
        node_did: rig.node.did(),
        revision: 1,
        public_config_hash: Sha256Digest::of(b"x"),
    };
    fs::write(rig.exchange.join(RESULT_FILE), result.to_bytes()).expect("test step");
    let run = rig.connect(&["--yes"]);
    assert_ne!(run.code, 0);
    assert!(
        !rig.requests().iter().any(|r| r == "POST /api/v1/backup"),
        "no backup on a forged report"
    );
}

// ------------------------------------------------------------ GD47 and GD49

#[test]
fn gd47_the_first_invitation_is_made_through_the_forward_and_the_join_line_printed() {
    let rig = Rig::new(FakeNode::start_bound());
    let member = key(OTHER_SECRET_HEX).public().to_string();
    let run = rig.connect(&["--yes", "--invite", &member]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(rig
        .requests()
        .iter()
        .any(|r| r == "POST /api/v1/invitations"));
    assert!(
        run.stdout.contains("stratum join --invitation"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("--origin"), "{}", run.stdout);
    // No public name: the forward the member needs.
    assert!(
        run.stdout
            .contains("ssh -N -L 7461:127.0.0.1:7461 -- MEMBER_LOGIN@host.example"),
        "{}",
        run.stdout
    );
}

#[test]
fn f4_a_failed_first_backup_makes_no_invitation_and_stops_with_the_remedy() {
    let rig = Rig::new(FakeNode::start_bound());
    rig.node.with(|st| st.backup_refused = true);
    let member = key(OTHER_SECRET_HEX).public().to_string();
    let run = rig.connect(&["--yes", "--invite", &member]);
    assert_ne!(run.code, 0, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("the first backup was not made"),
        "{}",
        run.stderr
    );
    let requests = rig.requests();
    assert!(
        requests.iter().any(|r| r == "POST /api/v1/backup"),
        "{requests:?}"
    );
    assert!(
        !requests.iter().any(|r| r == "POST /api/v1/invitations"),
        "an invitation was made after a failed backup: {requests:?}"
    );
    assert!(!run.stdout.contains("stratum join"), "{}", run.stdout);
}

#[test]
fn gd49_the_last_screen_points_at_guide_and_prints_the_command_that_opens_the_tui() {
    let rig = Rig::new(FakeNode::start_bound());
    let run = rig.connect(&["--yes"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stdout.contains("stratum guide"), "{}", run.stdout);
    assert!(
        run.stdout
            .contains("stratum tui --ssh <destination> --exchange <DIR> --expect-node <DID>"),
        "{}",
        run.stdout
    );
    assert!(!run.stdout.contains("not built"), "{}", run.stdout);
}

// -------------------------------------------------------------- the claim

#[test]
fn the_claim_over_the_forward_signs_after_the_hash_is_given_and_reports_from_the_node() {
    let rig = Rig::new(FakeNode::start());
    let hash = rig.write_challenge(changes());
    // The host stand-in: when the signed value appears, the node is claimed and
    // result.json is written, as the host flow does after it sends the claim.
    let exchange = rig.exchange.clone();
    let state = std::sync::Arc::clone(&rig.node.state);
    let node_did = rig.node.did();
    let host = std::thread::spawn(move || {
        for _ in 0..600 {
            if exchange.join(AUTHORIZATION_FILE).exists() {
                let mut st = state.lock().expect("test step");
                st.admin = Some(key(OPERATOR_SECRET_HEX).public());
                "ready".clone_into(&mut st.status);
                st.head_revision = 1;
                let public = ConfigDocument::parse(&st.text)
                    .expect("test step")
                    .public_hash();
                drop(st);
                let result = ResultFile {
                    version: EXCHANGE_VERSION,
                    administrator: key(OPERATOR_SECRET_HEX).public(),
                    node_did,
                    revision: 1,
                    public_config_hash: public.to_string().parse().expect("test step"),
                };
                fs::write(exchange.join(RESULT_FILE), result.to_bytes()).expect("test step");
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        false
    });
    let run = rig.connect(&["--yes", "--expect-config-sha256", &hash.to_string()]);
    assert!(
        host.join().expect("test step"),
        "an authorization was written"
    );
    assert_eq!(
        run.code, 0,
        "stderr: {}\nstdout: {}",
        run.stderr, run.stdout
    );
    // What the operator was shown before the signature (to the error stream).
    for needed in [
        "You are about to sign the claim",
        &rig.node.did().to_string(),
        "https://stratum.example",
        &hash.to_string(),
        "There is no rebind",
    ] {
        assert!(run.stderr.contains(needed), "{needed}\n{}", run.stderr);
    }
    // The authorization was written by a rename: the file is one line and no
    // temporary name is left.
    let text = fs::read_to_string(rig.exchange.join(AUTHORIZATION_FILE)).expect("test step");
    assert!(text.starts_with("Nostr ") && text.ends_with('\n'));
    assert!(fs::read_dir(&rig.exchange)
        .expect("test step")
        .flatten()
        .all(|e| !e
            .file_name()
            .to_string_lossy()
            .starts_with(".authorization.")));
    assert!(run.stdout.contains("claimed:"), "{}", run.stdout);
}

#[test]
fn a_yes_without_the_hash_shows_the_claim_and_signs_nothing() {
    let rig = Rig::new(FakeNode::start());
    rig.write_challenge(changes());
    let run = rig.connect(&["--yes"]);
    assert_ne!(run.code, 0);
    assert!(
        run.stderr.contains("You are about to sign the claim"),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr.contains("--yes alone does not sign"),
        "{}",
        run.stderr
    );
    assert!(!rig.exchange.join(AUTHORIZATION_FILE).exists());
}

#[test]
fn without_a_terminal_and_without_yes_nothing_is_signed() {
    let rig = Rig::new(FakeNode::start());
    let hash = rig.write_challenge(changes());
    let run = rig.connect(&[]);
    assert_ne!(run.code, 0);
    assert!(run.stderr.contains("not a terminal"), "{}", run.stderr);
    assert!(run.stderr.contains(&hash.to_string()), "{}", run.stderr);
    assert!(!rig.exchange.join(AUTHORIZATION_FILE).exists());
}

#[test]
fn an_unclaimed_node_with_no_challenge_yet_says_to_run_the_host_flow() {
    let rig = Rig::new(FakeNode::start());
    let run = rig.connect(&["--yes"]);
    assert_ne!(run.code, 0);
    assert!(
        run.stderr.contains("stratum-deploy --claim"),
        "{}",
        run.stderr
    );
}

// ------------------------------------------------------------ ssh failures

#[test]
fn a_forward_whose_ssh_ends_at_once_fails_naming_what_ssh_said_and_does_not_hang() {
    let rig = Rig::new(FakeNode::start_bound());
    fs::write(
        rig.bin.join("ssh"),
        "#!/bin/sh\necho 'forwarding is not allowed' >&2\nexit 255\n",
    )
    .expect("test step");
    let started = std::time::Instant::now();
    let run = rig.connect(&["--yes"]);
    assert_ne!(run.code, 0);
    assert!(started.elapsed().as_secs() < 20);
    assert!(run.stderr.contains("ended at once"), "{}", run.stderr);
    assert!(
        run.stderr.contains("forwarding is not allowed"),
        "{}",
        run.stderr
    );
}

#[test]
fn a_destination_that_looks_like_an_option_is_refused_before_ssh_runs() {
    let rig = Rig::new(FakeNode::start_bound());
    let marker = rig.fx.path("ran");
    fs::write(
        rig.bin.join("ssh"),
        format!("#!/bin/sh\ntouch {}\nexit 0\n", marker.display()),
    )
    .expect("test step");
    let port = rig.node.port.to_string();
    let node = rig.node.did().to_string();
    let path = format!(
        "{}:{}",
        rig.bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let run = rig.fx.run_env(
        "http://127.0.0.1:1",
        &[
            "connect",
            "--ssh=-oProxyCommand=touch-x",
            "--expect-node",
            &node,
            "--admin-port",
            &port,
            "--exchange",
            rig.exchange.to_str().expect("test step"),
        ],
        &[("PATH", &path)],
    );
    assert_ne!(run.code, 0);
    assert!(!marker.exists(), "ssh must not run");
}

// ------------------------------------------------------------ GD44a, GD48

#[test]
fn gd44a_prepare_makes_the_key_says_there_is_no_rebind_and_to_keep_a_copy() {
    let fx = Fixture::new();
    let file = fx.path("fresh.nsec");
    let run = fx.run_env(
        "http://127.0.0.1:1",
        &["connect", "--prepare"],
        &[("STRATUM_KEY_FILE", file.to_str().expect("test step"))],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(file.exists(), "the key file was made");
    assert!(run.stderr.contains("There is no rebind"), "{}", run.stderr);
    assert!(
        run.stderr.contains("under your own custody"),
        "{}",
        run.stderr
    );
    assert!(run.stderr.contains("age-keygen -pq"), "{}", run.stderr);
    assert!(run.stdout.contains("did:nostr:"), "{}", run.stdout);
}

#[test]
fn gd44a_the_signing_screen_says_there_is_no_rebind() {
    let rig = Rig::new(FakeNode::start());
    rig.write_challenge(changes());
    let run = rig.connect(&["--yes"]);
    assert!(run.stderr.contains("There is no rebind"), "{}", run.stderr);
}

#[test]
fn gd48_local_warns_before_generating_anything_and_a_missing_confirmation_generates_nothing() {
    let fx = Fixture::new();
    let file = fx.path("host.nsec");
    let run = fx.run_env(
        "http://127.0.0.1:1",
        &[
            "connect",
            "--local",
            "--expect-node",
            &key(OPERATOR_SECRET_HEX).public().to_string(),
            "--admin-port",
            "7460",
            "--exchange",
            fx.path("run/forum").to_str().expect("test step"),
        ],
        &[("STRATUM_KEY_FILE", file.to_str().expect("test step"))],
    );
    assert_ne!(run.code, 0);
    assert!(run.stderr.contains("read by root"), "{}", run.stderr);
    assert!(
        !file.exists(),
        "no key was generated without the typed confirmation"
    );
}

#[test]
fn the_flags_the_host_flow_prints_are_flags_of_connect() {
    let fx = Fixture::new();
    let run = fx.run("http://127.0.0.1:1", &["connect", "--help"]);
    assert_eq!(run.code, 0);
    for flag in [
        "--ssh",
        "--local",
        "--prepare",
        "--expect-node",
        "--admin-port",
        "--gate-port",
        "--exchange",
        "--expect-config-sha256",
        "--yes",
        "--invite",
    ] {
        assert!(run.stdout.contains(flag), "{flag}\n{}", run.stdout);
    }
    // Options that switch off host-key checking are not offered at all.
    assert!(!run.stdout.contains("--ssh-option"), "{}", run.stdout);
}

/// A host stand-in that waits for the signed value and then does `act`.
fn host_after_signature(
    rig: &Rig,
    act: impl FnOnce(&Path, &FakeNode) + Send + 'static,
) -> std::thread::JoinHandle<bool> {
    let exchange = rig.exchange.clone();
    let state = std::sync::Arc::clone(&rig.node.state);
    let port = rig.node.port;
    let requests = std::sync::Arc::clone(&rig.node.requests);
    std::thread::spawn(move || {
        for _ in 0..600 {
            if exchange.join(AUTHORIZATION_FILE).exists() {
                let node = FakeNode {
                    port,
                    requests,
                    state,
                };
                act(&exchange, &node);
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        false
    })
}

fn claimed_result(node: &FakeNode, hash: Option<Sha256Digest>) -> ResultFile {
    let public = ConfigDocument::parse(&node.with(|st| st.text.clone()))
        .expect("test step")
        .public_hash()
        .to_string()
        .parse()
        .expect("test step");
    ResultFile {
        version: EXCHANGE_VERSION,
        administrator: key(OPERATOR_SECRET_HEX).public(),
        node_did: node.did(),
        revision: 1,
        public_config_hash: hash.unwrap_or(public),
    }
}

fn claim_node(node: &FakeNode) {
    node.with(|st| {
        st.admin = Some(key(OPERATOR_SECRET_HEX).public());
        "ready".clone_into(&mut st.status);
        st.head_revision = 1;
    });
}

#[test]
fn a_result_for_a_node_that_still_reports_itself_unclaimed_is_not_a_claim() {
    let rig = Rig::new(FakeNode::start());
    let hash = rig.write_challenge(changes());
    let host = host_after_signature(&rig, |dir, node| {
        // result.json is written, but the node was never claimed.
        fs::write(dir.join(RESULT_FILE), claimed_result(node, None).to_bytes()).expect("test step");
    });
    let run = rig.connect(&["--yes", "--expect-config-sha256", &hash.to_string()]);
    assert!(host.join().expect("test step"));
    assert_ne!(run.code, 0, "{}", run.stdout);
    assert!(run.stderr.contains("the node does not"), "{}", run.stderr);
    assert!(!rig.requests().iter().any(|r| r == "POST /api/v1/backup"));
}

#[test]
fn a_result_whose_public_hash_is_not_the_nodes_is_not_reported_as_done() {
    let rig = Rig::new(FakeNode::start());
    let hash = rig.write_challenge(changes());
    let host = host_after_signature(&rig, |dir, node| {
        claim_node(node);
        let forged = claimed_result(node, Some(Sha256Digest::of(b"another")));
        fs::write(dir.join(RESULT_FILE), forged.to_bytes()).expect("test step");
    });
    let run = rig.connect(&["--yes", "--expect-config-sha256", &hash.to_string()]);
    assert!(host.join().expect("test step"));
    assert_ne!(run.code, 0);
    assert!(
        run.stderr.contains("public configuration hash"),
        "{}",
        run.stderr
    );
    assert!(!rig.requests().iter().any(|r| r == "POST /api/v1/backup"));
}

#[test]
fn a_new_challenge_while_waiting_is_not_signed_unasked() {
    let rig = Rig::new(FakeNode::start());
    let hash = rig.write_challenge(changes());
    let host = host_after_signature(&rig, |dir, _| {
        let path = dir.join(CHALLENGE_FILE);
        let mut file =
            ChallengeFile::from_bytes(&fs::read(&path).expect("test step")).expect("test step");
        file.challenge_id = ChallengeId::from_bytes([7; 16]);
        fs::write(&path, file.to_bytes()).expect("test step");
    });
    let run = rig.connect(&["--yes", "--expect-config-sha256", &hash.to_string()]);
    assert!(host.join().expect("test step"));
    assert_ne!(run.code, 0);
    assert!(run.stderr.contains("new challenge"), "{}", run.stderr);
}

#[test]
fn an_unclaimed_node_that_reports_degraded_is_not_taken_for_a_claimed_one() {
    // A node whose signer has not answered is `degraded` at revision 0.
    let rig = Rig::new(FakeNode::start());
    rig.node.with(|st| "degraded".clone_into(&mut st.status));
    let run = rig.connect(&["--yes"]);
    assert_ne!(run.code, 0);
    assert!(
        run.stderr.contains("stratum-deploy --claim"),
        "{}",
        run.stderr
    );
    assert!(!rig.requests().iter().any(|r| r == "POST /api/v1/backup"));
}

#[test]
fn a_claimed_node_that_reports_degraded_still_gets_its_first_backup() {
    // The runner and the proxy of the work plane may not be running: the node
    // is claimed, `degraded`, and the claim does not need them.
    let rig = Rig::new(FakeNode::start_bound());
    rig.node.with(|st| "degraded".clone_into(&mut st.status));
    let started = std::time::Instant::now();
    let run = rig.connect(&["--yes"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        started.elapsed().as_secs() < 30,
        "it must not wait out the five minutes"
    );
    assert!(run.stderr.contains("degraded"), "{}", run.stderr);
    assert!(rig.requests().iter().any(|r| r == "POST /api/v1/backup"));
}

#[test]
fn gd42_a_login_that_cannot_enter_the_exchange_directory_is_told_so_not_that_the_file_is_missing() {
    if rustix::process::geteuid().is_root() {
        return; // root ignores directory modes
    }
    let rig = Rig::new(FakeNode::start());
    rig.write_challenge(changes());
    fs::set_permissions(&rig.exchange, fs::Permissions::from_mode(0o000)).expect("chmod");
    let run = rig.connect(&["--yes"]);
    fs::set_permissions(&rig.exchange, fs::Permissions::from_mode(0o700)).expect("chmod back");
    assert_ne!(run.code, 0);
    assert!(
        run.stderr.contains("cannot use the exchange directory"),
        "{}",
        run.stderr
    );
    assert!(run.stderr.contains("SUDO_USER"), "{}", run.stderr);
    assert!(
        !run.stderr.contains("stratum-deploy --claim"),
        "{}",
        run.stderr
    );
}

// ------------------------------------------------- the settled marker (S4)

/// Every request a refused run made was an unsigned readiness read.
fn only_readiness_reads(rig: &Rig) {
    let requests = rig.requests();
    assert!(
        requests.iter().all(|r| r == "GET /readyz"),
        "a signed request went out: {requests:?}"
    );
}

#[test]
fn s4_a_claimed_node_gets_no_signed_request_until_the_host_says_it_has_settled() {
    let rig = Rig::new(FakeNode::start_bound());
    rig.unsettle();
    let err = rig.connect_in_process(|_| {}).expect_err("no marker");
    assert!(err.to_string().contains(SETTLED_FILE), "{err}");
    only_readiness_reads(&rig);
}

#[test]
fn s4_after_a_claim_nothing_signed_is_sent_until_settled_json_appears() {
    let rig = Rig::new(FakeNode::start());
    rig.unsettle();
    let hash = rig.write_challenge(changes());
    let host = host_after_signature(&rig, |dir, node| {
        claim_node(node);
        fs::write(dir.join(RESULT_FILE), claimed_result(node, None).to_bytes()).expect("test step");
    });
    let err = rig
        .connect_in_process(|o| o.expect_config_sha256 = Some(hash))
        .expect_err("no marker");
    assert!(host.join().expect("test step"));
    assert!(err.to_string().contains(SETTLED_FILE), "{err}");
    only_readiness_reads(&rig);
}

#[test]
fn s4_a_settled_file_for_another_node_is_refused_before_any_signed_request() {
    let rig = Rig::new(FakeNode::start_bound());
    let file = SettledFile {
        version: EXCHANGE_VERSION,
        node_did: key(OTHER_SECRET_HEX).public(),
        node_account: Some("stratum-node".to_owned()),
        written_at: None,
    };
    fs::write(rig.exchange.join(SETTLED_FILE), file.to_bytes()).expect("test step");
    let err = rig.connect_in_process(|_| {}).expect_err("other node");
    assert!(err.to_string().contains("names node"), "{err}");
    only_readiness_reads(&rig);
}

#[test]
fn s4_a_node_that_answers_with_another_did_after_the_marker_is_refused_before_a_signed_request() {
    // The marker is right, then another node takes the port.
    let rig = Rig::new(FakeNode::start_bound());
    let other = key(OTHER_SECRET_HEX);
    rig.node.with(|st| st.node_key = other);
    let err = rig.connect_in_process(|_| {}).expect_err("another node");
    assert!(err.to_string().contains("not the expected"), "{err}");
    only_readiness_reads(&rig);
}

#[test]
fn s4_a_node_that_changes_did_between_the_marker_and_the_read_after_it_is_refused() {
    // The right node answers while the client waits for the marker; the marker
    // appears and another node has the port by the time `/readyz` is read again.
    let rig = Rig::new(FakeNode::start_bound());
    rig.unsettle();
    let settled = SettledFile {
        version: EXCHANGE_VERSION,
        node_did: rig.node.did(),
        node_account: Some("stratum-node".to_owned()),
        written_at: None,
    };
    let dir = rig.exchange.clone();
    let state = std::sync::Arc::clone(&rig.node.state);
    let swap = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        state.lock().expect("lock").node_key = key(OTHER_SECRET_HEX);
        fs::write(dir.join(SETTLED_FILE), settled.to_bytes()).expect("test step");
    });
    let err = rig.connect_in_process(|_| {}).expect_err("another node");
    swap.join().expect("test step");
    assert!(err.to_string().contains("not the expected"), "{err}");
    only_readiness_reads(&rig);
}

// ----------------------------- the host's own check, every run (post-merge F1)

#[test]
fn f1_a_stale_settled_file_and_a_squatter_on_the_port_get_no_signed_request() {
    // The host flow finished long ago, and its settled.json is still there. The
    // node is down and another login has taken its port: the host's check,
    // run in this run over ssh, says so.
    let rig = Rig::new(FakeNode::start_bound());
    rig.host_check("squatter");
    let err = rig.connect_in_process(|_| {}).expect_err("a squatter");
    assert!(err.to_string().contains("did not pass"), "{err}");
    assert!(!rig.host_checks().is_empty(), "the host was never asked");
    only_readiness_reads(&rig);
}

#[test]
fn f1_every_run_asks_the_host_before_each_group_of_signed_requests() {
    let port = |rig: &Rig| rig.node.port.to_string();
    // With an invitee: before the administrator proof, after the wait for
    // readiness, and again after the invitee is known, just before the first
    // signed invitation request.
    let rig = Rig::new(FakeNode::start_bound());
    rig.connect_in_process(|o| o.invitee = Some(key(OTHER_SECRET_HEX).public()))
        .expect("connects");
    let checks = rig.host_checks();
    assert_eq!(checks.len(), 3, "{checks:?}");
    for line in &checks {
        assert!(line.starts_with("check-node --admin-port "), "{line}");
        assert!(
            line.contains(&format!("--admin-port {} ", port(&rig))),
            "{line}"
        );
        assert!(line.contains("--account stratum-node "), "{line}");
        assert!(
            line.contains(&format!("--expect-node {}", rig.node.did())),
            "{line}"
        );
    }
    // With no invitee nothing more is signed, so the host is not asked again.
    let rig = Rig::new(FakeNode::start_bound());
    rig.connect_in_process(|o| o.invitee = None)
        .expect("connects");
    assert_eq!(rig.host_checks().len(), 2, "{:?}", rig.host_checks());
}

#[test]
fn f1_no_backup_request_follows_a_failed_second_check() {
    // The first check passes, the second finds a squatter: the signed backup
    // request, which the second check guards, must never go out.
    let rig = Rig::new(FakeNode::start_bound());
    rig.host_check("pass:1");
    let err = rig.connect_in_process(|_| {}).expect_err("second check");
    assert!(err.to_string().contains("did not pass"), "{err}");
    assert_eq!(rig.host_checks().len(), 2, "{:?}", rig.host_checks());
    let requests = rig.requests();
    assert!(
        !requests.iter().any(|r| r.contains("/api/v1/backup")),
        "a backup request followed a failed check: {requests:?}"
    );
    assert!(
        !requests.iter().any(|r| r.contains("/api/v1/invitations")),
        "{requests:?}"
    );
}

#[test]
fn f1_no_invitation_request_follows_a_failed_third_check() {
    // The first two checks pass (the backup is made), the third, taken after the
    // invitee is known, finds a squatter: no signed config read for the
    // invitation lifetime and no invitation may go out.
    let rig = Rig::new(FakeNode::start_bound());
    rig.host_check("pass:2");
    let err = rig
        .connect_in_process(|o| o.invitee = Some(key(OTHER_SECRET_HEX).public()))
        .expect_err("third check");
    assert!(err.to_string().contains("did not pass"), "{err}");
    assert_eq!(rig.host_checks().len(), 3, "{:?}", rig.host_checks());
    let requests = rig.requests();
    assert!(
        requests.iter().any(|r| r.contains("/api/v1/backup")),
        "the backup was expected before the third check: {requests:?}"
    );
    assert!(
        !requests.iter().any(|r| r.contains("/api/v1/invitations")),
        "an invitation followed a failed check: {requests:?}"
    );
    let configs = requests
        .iter()
        .filter(|r| r.contains("/api/v1/config"))
        .count();
    assert!(
        configs <= 1,
        "a signed config read followed the failed third check: {requests:?}"
    );
}

#[test]
fn f1_an_older_host_with_no_check_command_is_refused_naming_the_remedy() {
    let rig = Rig::new(FakeNode::start_bound());
    fs::remove_file(rig.bin.join("stratum-deploy")).expect("test step");
    let err = rig
        .connect_in_process(|_| {})
        .expect_err("no check command");
    let text = err.to_string();
    assert!(
        text.contains("upgrade stratum-deploy on the host"),
        "{text}"
    );
    only_readiness_reads(&rig);
    // The same for a host tool that is there but does not know the command.
    fs::write(
        rig.bin.join("stratum-deploy"),
        "#!/bin/sh\necho usage >&2\nexit 2\n",
    )
    .expect("test step");
    let err = rig
        .connect_in_process(|_| {})
        .expect_err("unknown subcommand");
    assert!(
        err.to_string()
            .contains("upgrade stratum-deploy on the host"),
        "{err}"
    );
    only_readiness_reads(&rig);
}

#[test]
fn f1_a_host_command_that_refuses_its_arguments_is_not_called_an_older_host() {
    // Status 12 is `check-node` refusing the arguments it was given: the
    // command exists, so the remedy must not say it is missing. Still no pass.
    let rig = Rig::new(FakeNode::start_bound());
    fs::write(
        rig.bin.join("stratum-deploy"),
        "#!/bin/sh\necho usage >&2\nexit 12\n",
    )
    .expect("test step");
    let err = rig.connect_in_process(|_| {}).expect_err("bad arguments");
    let text = err.to_string();
    assert!(text.contains("refused the arguments"), "{text}");
    assert!(!text.contains("has no `check-node` command"), "{text}");
    only_readiness_reads(&rig);
    // Status 2 is named in the older-host remedy.
    fs::write(
        rig.bin.join("stratum-deploy"),
        "#!/bin/sh\necho usage >&2\nexit 2\n",
    )
    .expect("test step");
    let err = rig.connect_in_process(|_| {}).expect_err("status 2");
    assert!(err.to_string().contains("status 2"), "{err}");
    only_readiness_reads(&rig);
}

#[test]
fn f1_a_settled_file_without_the_account_is_an_older_host_and_is_refused_the_same_way() {
    let rig = Rig::new(FakeNode::start_bound());
    let file = SettledFile {
        version: EXCHANGE_VERSION,
        node_did: rig.node.did(),
        node_account: None,
        written_at: None,
    };
    fs::write(rig.exchange.join(SETTLED_FILE), file.to_bytes()).expect("test step");
    let err = rig.connect_in_process(|_| {}).expect_err("older host");
    assert!(
        err.to_string()
            .contains("upgrade stratum-deploy on the host"),
        "{err}"
    );
    assert_eq!(rig.host_checks(), Vec::<String>::new());
    only_readiness_reads(&rig);
}

#[test]
fn f1_a_reply_that_is_not_the_strict_line_is_a_refusal_never_a_pass() {
    let rig = Rig::new(FakeNode::start_bound());
    rig.host_check("garbage");
    let err = rig.connect_in_process(|_| {}).expect_err("garbage");
    assert!(err.to_string().contains("did not give"), "{err}");
    only_readiness_reads(&rig);
}

#[test]
fn f1_an_account_name_in_settled_json_that_is_not_a_plain_name_is_refused_before_ssh_runs() {
    let rig = Rig::new(FakeNode::start_bound());
    let file = SettledFile {
        version: EXCHANGE_VERSION,
        node_did: rig.node.did(),
        node_account: Some("x; touch /tmp/owned".to_owned()),
        written_at: None,
    };
    fs::write(rig.exchange.join(SETTLED_FILE), file.to_bytes()).expect("test step");
    let err = rig.connect_in_process(|_| {}).expect_err("bad account");
    assert!(err.to_string().contains("account"), "{err}");
    assert_eq!(rig.host_checks(), Vec::<String>::new());
}

// ------------------------------------------- the restart after the claim (S2)

#[test]
fn s2_a_node_that_is_restarting_when_the_claim_ends_is_waited_for_not_an_error() {
    let rig = Rig::new(FakeNode::start());
    let hash = rig.write_challenge(changes());
    let host = host_after_signature(&rig, |dir, node| {
        // The claim commits and result.json is written; the node is then down
        // for a moment (the restart for the canonical origin).
        claim_node(node);
        node.force("/readyz", 503, "{\"error\":\"restarting\"}");
        fs::write(dir.join(RESULT_FILE), claimed_result(node, None).to_bytes()).expect("test step");
        std::thread::sleep(std::time::Duration::from_millis(1500));
        node.with(|st| {
            st.overrides.remove("/readyz");
        });
    });
    let result = rig.connect_in_process(|o| o.expect_config_sha256 = Some(hash));
    assert!(host.join().expect("test step"));
    assert_eq!(result.expect("the claim ends well"), 0);
    assert!(rig.requests().iter().any(|r| r == "POST /api/v1/backup"));
}

// ------------------------------------------- a host that refuses the forward (S3)

const CLOSING_RELAY: &str = r#"#!/bin/sh
tunnel=""
while [ "$1" != "--" ]; do
  case "$1" in -L) tunnel="$2"; shift ;; esac
  shift
done
exec python3 -I -c '
import os, socket, sys
sock = sys.argv[1].rsplit(":", 2)[0]
srv = socket.socket(socket.AF_UNIX)
srv.bind(sock)
os.chmod(sock, 0o600)
srv.listen(16)
while True:
    c, _ = srv.accept()
    sys.stderr.write("channel 2: open failed: administratively prohibited: open failed\n")
    c.close()
' "$tunnel"
"#;

#[test]
fn s3_a_host_that_accepts_the_forward_and_refuses_each_connection_gets_the_remedy() {
    let rig = Rig::new(FakeNode::start_bound());
    fs::write(rig.bin.join("ssh"), CLOSING_RELAY).expect("test step");
    let run = rig.connect(&["--yes"]);
    assert_ne!(run.code, 0);
    assert!(run.stderr.contains("AllowTcpForwarding"), "{}", run.stderr);
    assert!(run.stderr.contains("PermitOpen"), "{}", run.stderr);
    assert!(
        !run.stderr.contains("AllowStreamLocalForwarding"),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr.contains("administratively prohibited"),
        "{}",
        run.stderr
    );
}

// ------------------------------------------------------------ the copy-off (S1)

#[test]
fn s1_the_printed_copy_off_works_with_a_wrapper_that_runs_in_its_own_directory() {
    let rig = Rig::new(FakeNode::start_bound());
    let run = rig.connect(&["--yes"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let line = run
        .stdout
        .lines()
        .find(|l| l.contains("stratum-instance") && l.contains("node cp"))
        .expect("the host command is printed")
        .trim()
        .to_owned();
    let scp = run
        .stdout
        .lines()
        .find(|l| l.trim_start().starts_with("scp "))
        .expect("the scp command is printed")
        .trim()
        .to_owned();
    // A stand-in `stratum-instance` that behaves like the real wrapper: it
    // changes into the release's deploy directory, which the login does not own,
    // and `node cp node:<path> -` writes a tar stream of the path to standard
    // output. `sudo` runs its arguments.
    let stubs = rig.fx.path("stubs");
    let deploy = rig.fx.path("release/deploy");
    let home = rig.fx.path("home");
    for dir in [&stubs, &deploy, &home] {
        fs::create_dir_all(dir).expect("test step");
    }
    fs::write(stubs.join("sudo"), "#!/bin/sh\nexec \"$@\"\n").expect("test step");
    fs::write(
        stubs.join("stratum-instance"),
        format!(
            "#!/bin/sh\ncd {} || exit 1\nif [ \"$2\" = node ] && [ \"$3\" = cp ] && [ \"$5\" = - ]; then printf 'TAR-OF:%s' \"${{4#node:}}\"; else echo bad >&2; exit 2; fi\n",
            deploy.display()
        ),
    )
    .expect("test step");
    for name in ["sudo", "stratum-instance"] {
        fs::set_permissions(stubs.join(name), fs::Permissions::from_mode(0o755))
            .expect("test step");
    }
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(&line)
        .current_dir(&home)
        .env("PATH", format!("{}:/usr/bin:/bin", stubs.display()))
        .status()
        .expect("test step");
    assert!(status.success());
    // The archive is in the login's directory, and nothing was left in the
    // release directory.
    let archive = fs::read_dir(&home)
        .expect("test step")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| Path::new(n).extension().is_some_and(|e| e == "tar"))
        .expect("an archive in the login's directory");
    assert_eq!(
        fs::read_to_string(home.join(&archive)).expect("test step"),
        format!(
            "TAR-OF:/var/lib/stratum/backups/{}",
            archive.trim_end_matches(".tar")
        )
    );
    assert_eq!(fs::read_dir(&deploy).expect("test step").count(), 0);
    // The scp names that same file, relative to the login's home.
    assert!(scp.contains(&format!("host.example:{archive}")), "{scp}");
    assert!(!scp.contains(" -r "), "{scp}");
}

// ---------------------------------------------- hostile remote text, signals

#[test]
fn n1_control_sequences_from_the_remote_side_never_reach_the_terminal() {
    let rig = Rig::new(FakeNode::start());
    rig.write_challenge(changes());
    let script = fs::read_to_string(rig.bin.join("ssh")).expect("test step");
    let hostile = script.replacen(
        "exec sh -c \"$1\"",
        "printf '\\033[2J\\033[8mhidden\\n' >&2\nexec sh -c \"$1\"",
        1,
    );
    fs::write(rig.bin.join("ssh"), hostile).expect("test step");
    let run = rig.connect(&["--yes"]);
    assert_ne!(run.code, 0);
    assert!(!run.stderr.contains('\u{1b}'), "{:?}", run.stderr);
    assert!(run.stderr.contains("ssh: "), "{}", run.stderr);
    assert!(run.stderr.contains("\\u{1b}"), "{}", run.stderr);
}

#[test]
fn n2_an_authorization_that_is_a_directory_is_an_error_not_a_silent_loss() {
    let rig = Rig::new(FakeNode::start());
    let hash = rig.write_challenge(changes());
    fs::create_dir(rig.exchange.join(AUTHORIZATION_FILE)).expect("test step");
    let run = rig.connect(&["--yes", "--expect-config-sha256", &hash.to_string()]);
    assert_ne!(run.code, 0);
    assert!(
        run.stderr.contains("could not write the authorization"),
        "{}",
        run.stderr
    );
    assert_eq!(
        fs::read_dir(rig.exchange.join(AUTHORIZATION_FILE))
            .expect("test step")
            .count(),
        0,
        "nothing was moved into the directory"
    );
}

const HANGING: &str = r#"#!/bin/sh
tunnel=""
while [ "$1" != "--" ]; do
  case "$1" in -L) tunnel="$2"; shift ;; esac
  shift
done
shift
shift
if [ -n "$tunnel" ]; then
  exec python3 -I -c '
import os, socket, sys, time
sock = sys.argv[1].rsplit(":", 2)[0]
srv = socket.socket(socket.AF_UNIX)
srv.bind(sock)
os.chmod(sock, 0o600)
srv.listen(16)
time.sleep(600)
' "$tunnel"
fi
exec sleep 20
"#;

fn run_dirs(runtime: &Path) -> Vec<PathBuf> {
    fs::read_dir(runtime)
        .expect("test step")
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("stratum-"))
        })
        .collect()
}

fn process_mentions(needle: &str) -> bool {
    fs::read_dir("/proc")
        .expect("test step")
        .flatten()
        .any(|e| {
            fs::read(e.path().join("cmdline"))
                .is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(needle))
        })
}

/// What is left, for a failure message: the directory's contents and every
/// process whose command line mentions the run directory.
fn describe_processes(runtime: &Path) -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    for dir in run_dirs(runtime) {
        let names: Vec<_> = fs::read_dir(&dir)
            .map(|d| d.flatten().map(|e| e.file_name()).collect())
            .unwrap_or_default();
        let _ = write!(text, "{} holds {names:?}; ", dir.display());
    }
    let needle = runtime.display().to_string();
    for entry in fs::read_dir("/proc").expect("test step").flatten() {
        let Ok(cmdline) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let cmdline = String::from_utf8_lossy(&cmdline).replace('\0', " ");
        if cmdline.contains(&needle) {
            let stat = fs::read_to_string(entry.path().join("stat")).unwrap_or_default();
            let short: String = cmdline.chars().take(120).collect();
            let _ = write!(
                text,
                "[pid {} stat {} cmd {short}] ",
                entry.file_name().to_string_lossy(),
                stat.chars().take(60).collect::<String>()
            );
        }
    }
    text
}

/// Starts `stratum connect` against a stand-in `ssh` whose forward only
/// hangs, and waits until the forward's socket exists.
fn start_forward(rig: &Rig, script: &str) -> (std::process::Child, PathBuf, PathBuf) {
    fs::write(rig.bin.join("ssh"), script).expect("test step");
    let runtime = rig.fx.path("runtime");
    fs::create_dir_all(&runtime).expect("test step");
    let port = rig.node.port.to_string();
    let node = rig.node.did().to_string();
    let path = format!(
        "{}:{}",
        rig.bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_stratum"));
    let child = command
        .args([
            "connect",
            "--ssh",
            "alice@host.example",
            "--expect-node",
            &node,
            "--admin-port",
            &port,
            "--exchange",
            rig.exchange.to_str().expect("test step"),
            "--yes",
        ])
        .env_clear()
        .env("PATH", path)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("STRATUM_KEY_FILE", &rig.fx.key_file)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("test step");
    let started = std::time::Instant::now();
    let socket = loop {
        if let Some(dir) = run_dirs(&runtime).first() {
            let socket = dir.join("admin.sock");
            if socket.exists() {
                break socket;
            }
        }
        assert!(
            started.elapsed().as_secs() < 15,
            "the forward never came up"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    (child, socket, runtime)
}

/// Waits until the socket directory and every process that mentions the socket
/// are gone, and fails with what is left if they are not.
fn assert_cleaned_up(runtime: &Path, needle: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while (!run_dirs(runtime).is_empty() || process_mentions(needle))
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        run_dirs(runtime).is_empty(),
        "the socket directory was left behind: {}",
        describe_processes(runtime)
    );
    assert!(!process_mentions(needle), "ssh -N was left running");
}

fn gone_after_signal_with(signal: rustix::process::Signal, script: &str) {
    let rig = Rig::new(FakeNode::start());
    let (mut child, socket, runtime) = start_forward(&rig, script);
    let needle = socket.display().to_string();
    assert!(process_mentions(&needle), "the forward's ssh is running");
    let pid = rustix::process::Pid::from_raw(i32::try_from(child.id()).expect("test step"))
        .expect("test step");
    rustix::process::kill_process(pid, signal).expect("test step");
    let _ = child.wait();
    assert_cleaned_up(&runtime, &needle);
}

fn gone_after_signal(signal: rustix::process::Signal) {
    gone_after_signal_with(signal, HANGING);
}

/// A forward whose ssh ignores SIGTERM, as a process started under a CI runner
/// may: only the supervisor's KILL, a second after its TERM, ends it.
fn deaf_to_term() -> String {
    HANGING.replacen(
        "import os, socket, sys, time",
        "import os, signal, socket, sys, time\nsignal.signal(signal.SIGTERM, signal.SIG_IGN)",
        1,
    )
}

/// A forward that records the process group of ssh, of its supervisor and of
/// the client that started them, one per line, in `pgids` beside the stand-in.
fn recording_groups() -> String {
    HANGING.replacen(
        "if [ -n \"$tunnel\" ]; then\n",
        "if [ -n \"$tunnel\" ]; then\n\
         sup=$(ps -o ppid= -p $$ | tr -d ' ')\n\
         cli=$(ps -o ppid= -p \"$sup\" | tr -d ' ')\n\
         for p in $$ $sup $cli; do ps -o pgid= -p \"$p\" | tr -d ' '; done > \"$(dirname \"$0\")/pgids\"\n",
        1,
    )
}

#[test]
fn n5_sigterm_removes_the_socket_directory_and_ends_the_forward() {
    gone_after_signal(rustix::process::Signal::TERM);
}

#[test]
fn n5_sigkill_removes_the_socket_directory_and_ends_the_forward() {
    gone_after_signal(rustix::process::Signal::KILL);
}

#[test]
fn n5_sigint_removes_the_socket_directory_and_ends_the_forward() {
    gone_after_signal(rustix::process::Signal::INT);
}

#[test]
fn f3_an_ssh_that_ignores_term_is_killed_a_second_later_and_nothing_is_left() {
    // Whether the supervisor's `sh` is dash or bash depends on the machine; the
    // escalation is the same. The test prints which `sh` is first on PATH.
    let sh = std::env::var_os("PATH")
        .and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join("sh"))
                .find(|candidate| candidate.exists())
        })
        .and_then(|found| fs::canonicalize(found).ok());
    println!("the supervisor's sh is {sh:?}");
    for signal in [
        rustix::process::Signal::KILL,
        rustix::process::Signal::TERM,
        rustix::process::Signal::INT,
    ] {
        gone_after_signal_with(signal, &deaf_to_term());
    }
}

#[test]
fn f3_a_forward_that_is_dropped_normally_is_cleaned_up_even_when_sigterm_is_ignored() {
    // A CI runner starts its processes with SIGTERM ignored, and a shell cannot
    // trap a signal that was ignored when it started. The supervisor `sh` here
    // is such a shell, so the drop of the forward cannot rely on a TERM: it
    // removes the directory first, and the supervisor, which polls for it,
    // ends ssh and itself. The client ends with an error (nothing answers the
    // port), so it is the `Drop` path that runs, not a signal to the client.
    let rig = Rig::new(FakeNode::start());
    // An ssh that stays up and closes every connection at once: the client gets
    // an error, and the forward is still running when it is dropped.
    fs::write(
        rig.bin.join("ssh"),
        HANGING.replacen(
            "time.sleep(600)",
            "while True:\n    srv.accept()[0].close()",
            1,
        ),
    )
    .expect("test step");
    let shim = rig.bin.join("sh");
    fs::write(&shim, "#!/bin/sh\ntrap '' TERM\nexec /bin/sh \"$@\"\n").expect("test step");
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).expect("test step");
    let runtime = rig.fx.path("runtime");
    fs::create_dir_all(&runtime).expect("test step");
    let node = rig.node.did().to_string();
    let path = format!(
        "{}:{}",
        rig.bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_stratum"));
    let mut child = command
        .args([
            "connect",
            "--ssh",
            "alice@host.example",
            "--expect-node",
            &node,
            "--admin-port",
            "9",
            "--exchange",
            rig.exchange.to_str().expect("test step"),
            "--yes",
        ])
        .env_clear()
        .env("PATH", path)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("STRATUM_KEY_FILE", &rig.fx.key_file)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("test step");
    let started = std::time::Instant::now();
    let status = child.wait().expect("test step");
    assert!(!status.success(), "nothing answers port 9");
    // The outcome is what matters, not the speed: the drop ends the supervisor
    // through the missing directory and nothing is left behind. The generous
    // bound only catches a hang, so a loaded runner cannot fail the test.
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "the client waited for the supervisor for {:?}",
        started.elapsed()
    );
    assert_cleaned_up(&runtime, &runtime.display().to_string());
}

#[test]
fn f2_the_forwards_ssh_stays_in_the_foreground_group_of_the_client_so_it_can_prompt() {
    // A process in a background group is stopped by the terminal when it
    // prompts (SIGTTIN, SIGTTOU), so a passphrase, a password or a host-key
    // question could never be answered. ssh, its supervisor and the client must
    // share one group.
    let ps = std::process::Command::new("ps")
        .args(["-o", "pgid=", "-p", "1"])
        .output();
    if !ps.is_ok_and(|o| o.status.success()) {
        println!("skipped: no usable ps on this machine");
        return;
    }
    let rig = Rig::new(FakeNode::start());
    let (mut child, socket, runtime) = start_forward(&rig, &recording_groups());
    let needle = socket.display().to_string();
    let groups = fs::read_to_string(rig.bin.join("pgids")).expect("the stand-in wrote the groups");
    let groups: Vec<&str> = groups.lines().collect();
    assert_eq!(groups.len(), 3, "{groups:?}");
    assert!(
        groups.iter().all(|g| *g == groups[0]),
        "ssh, its supervisor and the client are not in one process group: {groups:?}"
    );
    let pid = rustix::process::Pid::from_raw(i32::try_from(child.id()).expect("test step"))
        .expect("test step");
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("test step");
    let _ = child.wait();
    assert_cleaned_up(&runtime, &needle);
}

// ---------------------------------------------------- exchange access (S6.5)

#[test]
fn gd42_a_login_that_cannot_write_the_exchange_directory_is_told_so_and_nothing_is_signed() {
    if rustix::process::geteuid().is_root() {
        return; // root ignores directory modes
    }
    let rig = Rig::new(FakeNode::start());
    let hash = rig.write_challenge(changes());
    fs::set_permissions(&rig.exchange, fs::Permissions::from_mode(0o500)).expect("chmod");
    let run = rig.connect(&["--yes", "--expect-config-sha256", &hash.to_string()]);
    fs::set_permissions(&rig.exchange, fs::Permissions::from_mode(0o700)).expect("chmod back");
    assert_ne!(run.code, 0);
    assert!(
        run.stderr.contains("cannot use the exchange directory"),
        "{}",
        run.stderr
    );
    assert!(!rig.exchange.join(AUTHORIZATION_FILE).exists());
}
