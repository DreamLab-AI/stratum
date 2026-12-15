//! The claim phase's test rig: a node built on the real store and the real
//! request verifier, a stand-in operator that signs through the client
//! library, and a fake host.

#![allow(
    dead_code,
    reason = "each test binary uses some of the rig, not all of it"
)]
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use stratum_deploy::claim::{self, ClaimOptions};
use stratum_deploy::error::DeployError;
use stratum_deploy::exchange::ExchangeRoot;
use stratum_deploy::instance::Instance;
use stratum_deploy::node::{
    Challenge, ClaimReply, NodeApi, NodeError, PodState, Ready, Token, CLAIM_PATH,
};
use stratum_deploy::stages::Options;
use stratum_deploy::state::{Record, Store};
use stratum_deploy::testing::{clean_account, FakeHost, Hook};
use stratum_deploy::ui::{Prompter, Ui};
use stratum_node_cli::{claim_check_at, generate_key_file, Output, OutputFormat, Session};
use stratum_node_config::exchange::{ChallengeFile, AUTHORIZATION_FILE, CHALLENGE_FILE};
use stratum_node_config::{preview, schema, Change};
use stratum_node_core::{
    verify_request, ChallengeId, ClaimBody, DidNostr, ExpectedRequest, NostrSecretKey,
    RequestPolicy, Sha256Digest, UnixTime, VerifyRequestError,
};
use stratum_store::{ClaimError, Mutation, Outcome, StoredResponse};

use super::{host as fake_host, me, options};

/// A token with a shape nothing else in the run has, so a search for it means something.
pub(crate) const TOKEN: &str = "c0ffee5eed1e55c0de0badf00dcafe7e57ab1ec0ffee5eed1e55c0de0badf00d";

pub(crate) fn real_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// A recipient the node's validation accepts.
pub(crate) fn pq_recipient() -> String {
    age::pq::Identity::generate().to_public().to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClaimCall {
    pub(crate) had_token: bool,
}

pub(crate) struct FakeNode {
    pub(crate) store: RefCell<stratum_store::Store>,
    pub(crate) host: FakeHost,
    pub(crate) key: NostrSecretKey,
    pub(crate) port: u16,
    pub(crate) cap: Cell<usize>,
    pub(crate) challenge_requests: Cell<u32>,
    pub(crate) claim_calls: RefCell<Vec<ClaimCall>>,
    /// The next claim commits, and then the answer is lost.
    pub(crate) drop_answer_after_commit: Cell<bool>,
    /// The next claim never reaches the store (the connection fails first).
    pub(crate) lose_request: Cell<bool>,
    /// Changes the challenge on its way back to the host.
    #[expect(clippy::type_complexity, reason = "a test hook")]
    pub(crate) tamper: RefCell<Option<Box<dyn Fn(&mut Challenge)>>>,
    pub(crate) readyz_calls: Cell<u32>,
    /// The pod server never becomes reachable, restart or not.
    pub(crate) pod_never: Cell<bool>,
    /// When set, another user's socket takes the port while `/readyz` is answered.
    pub(crate) squat_during_readyz: Cell<bool>,
    /// An unclaimed node that reports `degraded` (its signer has not answered).
    pub(crate) degraded: Cell<bool>,
    /// The next claim gets HTTP 500 before the node looks at it.
    pub(crate) server_error_once: Cell<bool>,
}

impl FakeNode {
    fn now(&self) -> UnixTime {
        UnixTime::from_secs(self.host.0.borrow().now)
    }

    pub(crate) fn did(&self) -> DidNostr {
        self.key.public()
    }

    pub(crate) fn claimed(&self) -> bool {
        self.store.borrow().administrator().unwrap().is_some()
    }

    pub(crate) fn administrator(&self) -> Option<DidNostr> {
        self.store
            .borrow()
            .administrator()
            .unwrap()
            .map(|a| a.did())
    }

    /// An attacker who holds the token claims the node with their own key.
    pub(crate) fn claim_as_other(&self, other: &NostrSecretKey) {
        let changes = [];
        let ch = self.challenge(&other.public(), 0, &changes).unwrap();
        let url = format!("http://127.0.0.1:{}{CLAIM_PATH}", self.port);
        let body = ch.claim_body.as_bytes();
        let auth = other
            .sign_request(
                &ExpectedRequest::new("POST", &url, Some(body)),
                self.now(),
                &[7; 32],
            )
            .unwrap();
        let token = Token::from_bytes(zeroize::Zeroizing::new(TOKEN.as_bytes().to_vec())).unwrap();
        let got = self.claim(&url, body, &auth, Some(&token));
        self.claim_calls.borrow_mut().pop();
        got.unwrap();
    }

    fn respond(stored: &StoredResponse) -> Result<ClaimReply, NodeError> {
        if stored.status() == 200 {
            serde_json::from_slice(stored.body()).map_err(|_| NodeError::Protocol("body".into()))
        } else {
            Err(NodeError::Refused {
                status: stored.status(),
                code: String::new(),
            })
        }
    }
}

impl NodeApi for FakeNode {
    fn readyz(&self) -> Result<Ready, NodeError> {
        self.readyz_calls.set(self.readyz_calls.get() + 1);
        if !self.host.0.borrow().node_started {
            return Err(NodeError::Unreachable("connection failed".into()));
        }
        let store = self.store.borrow();
        let claimed = store.administrator().unwrap().is_some();
        let restarted = self.host.0.borrow().node_restarts > 0;
        if self.squat_during_readyz.get() {
            self.host
                .with(|w| w.listener_override = Some(vec![900, 1001]));
        }
        Ok(Ready {
            status: if claimed {
                "ready"
            } else if self.degraded.get() {
                "degraded"
            } else {
                "unconfigured"
            }
            .into(),
            head_revision: store.head_revision().unwrap().get(),
            node_did: self.key.public(),
            pod: Some(PodState {
                reachable: claimed && restarted && !self.pod_never.get(),
            }),
        })
    }

    fn challenge(
        &self,
        did: &DidNostr,
        base_revision: u64,
        changes: &[Change],
    ) -> Result<Challenge, NodeError> {
        self.challenge_requests
            .set(self.challenge_requests.get() + 1);
        let mut store = self.store.borrow_mut();
        if store.administrator().unwrap().is_some() {
            return Err(NodeError::Refused {
                status: 409,
                code: "conflict".into(),
            });
        }
        let head = store.head_revision().unwrap();
        if base_revision != head.get() {
            return Err(NodeError::Refused {
                status: 409,
                code: "conflict".into(),
            });
        }
        // Revision 0 is the seed text, as the controller's `revision_text` has it.
        let base = store.config_text(head).unwrap().unwrap_or_else(schema_seed);
        let result = preview(&base, changes).map_err(|_| NodeError::Refused {
            status: 422,
            code: "invalid".into(),
        })?;
        if !result.is_valid() {
            return Err(NodeError::Refused {
                status: 422,
                code: "invalid".into(),
            });
        }
        let mut nonce = [0_u8; 16];
        getrandom_fill(&mut nonce);
        let now = self.now();
        let expires = UnixTime::from_secs(now.as_secs() + 300);
        let body = ClaimBody::new(stratum_node_core::ClaimFields {
            nonce: ChallengeId::from_bytes(nonce),
            node: self.key.public(),
            claimant: *did,
            expires_at: expires,
            base_revision: head,
            config_sha256: Sha256Digest::of(result.text().as_bytes()),
        });
        store
            .create_challenge(&body, result.text(), now, self.cap.get())
            .map_err(|err| match err {
                stratum_store::ChallengeError::TooManyOutstanding { .. } => {
                    NodeError::TooManyChallenges
                }
                _ => NodeError::Refused {
                    status: 500,
                    code: "internal".into(),
                },
            })?;
        let mut reply = Challenge {
            challenge_id: body.nonce(),
            claim_body: String::from_utf8(body.as_bytes().to_vec()).unwrap(),
            url: format!("http://127.0.0.1:{}{CLAIM_PATH}", self.port),
            method: "POST".into(),
            expires_at: expires,
        };
        if let Some(t) = self.tamper.borrow().as_ref() {
            t(&mut reply);
        }
        Ok(reply)
    }

    #[expect(clippy::too_many_lines, reason = "the controller's handler, in order")]
    #[expect(
        clippy::panic_in_result_fn,
        reason = "the fake asserts what the host sends"
    )]
    fn claim(
        &self,
        url: &str,
        body: &[u8],
        authorization: &str,
        token: Option<&Token>,
    ) -> Result<ClaimReply, NodeError> {
        self.claim_calls.borrow_mut().push(ClaimCall {
            had_token: token.is_some(),
        });
        if self.server_error_once.replace(false) {
            return Err(NodeError::Refused {
                status: 500,
                code: "internal".into(),
            });
        }
        if self.lose_request.replace(false) {
            return Err(NodeError::Unreachable("connection failed".into()));
        }
        let now = self.now();
        let own = format!("http://127.0.0.1:{}{CLAIM_PATH}", self.port);
        assert_eq!(url, own, "the host sends the claim to its own URL");
        let expected = ExpectedRequest::new("POST", &own, Some(body));
        let policy = RequestPolicy::new();
        let mut store = self.store.borrow_mut();
        // The controller's order: signature, then the stored response by event
        // ID (before any token or freshness check), then the store's checks.
        let verified = match verify_request(authorization, &expected, now, &policy) {
            Ok(v) => v,
            Err(
                VerifyRequestError::CreatedTooLongAgo { created_at, .. }
                | VerifyRequestError::CreatedTooFarInFuture { created_at, .. },
            ) => {
                let stale = || NodeError::Refused {
                    status: 401,
                    code: "request_stale".into(),
                };
                let v = verify_request(authorization, &expected, created_at, &policy)
                    .map_err(|_| stale())?;
                return match store.stored_response(v.event_id()).unwrap() {
                    Some(stored) => Self::respond(&stored),
                    None => Err(stale()),
                };
            }
            Err(_) => {
                return Err(NodeError::Refused {
                    status: 401,
                    code: "unauthorized".into(),
                })
            }
        };
        if let Some(stored) = store.stored_response(verified.event_id()).unwrap() {
            return Self::respond(&stored);
        }
        if let Some(admin) = store.administrator().unwrap() {
            if admin.did() != verified.signer() {
                return Err(NodeError::Refused {
                    status: 403,
                    code: "forbidden".into(),
                });
            }
        }
        let parsed = ClaimBody::parse(body).map_err(|_| NodeError::Refused {
            status: 400,
            code: "bad_request".into(),
        })?;
        let mutation = Mutation::from_verified(&verified, now);
        let node_did = self.key.public();
        let outcome = store
            .claim(
                &mutation,
                &parsed,
                token.map(|t| t.expose().as_bytes()),
                |receipt| {
                    StoredResponse::new(
                        200,
                        serde_json::to_vec(&serde_json::json!({
                            "administrator": receipt.administrator(),
                            "node_did": node_did,
                            "revision": receipt.revision().get(),
                            "public_config_hash": receipt.config_sha256(),
                        }))
                        .unwrap(),
                    )
                },
            )
            .map_err(|err| {
                let (status, code) = match err {
                    ClaimError::AlreadyBound
                    | ClaimError::ChallengeExpired
                    | ClaimError::StaleBase { .. } => (409, "conflict"),
                    ClaimError::TokenMissing
                    | ClaimError::TokenRejected
                    | ClaimError::UnknownChallenge
                    | ClaimError::BodyMismatch
                    | ClaimError::ClaimantMismatch
                    | ClaimError::NodeMismatch => (403, "forbidden"),
                    _ => (500, "internal"),
                };
                NodeError::Refused {
                    status,
                    code: code.into(),
                }
            })?;
        let response = match outcome {
            Outcome::Fresh { response, .. } => {
                // The node removes the token file when the claim commits.
                self.host.0.borrow_mut().token = None;
                if self.drop_answer_after_commit.replace(false) {
                    return Err(NodeError::Unreachable("the connection broke".into()));
                }
                response
            }
            Outcome::Replayed(stored) => stored,
            _ => unreachable!("only fresh and replayed outcomes exist"),
        };
        Self::respond(&response)
    }
}

fn getrandom_fill(buf: &mut [u8]) {
    use std::io::Read as _;
    std::fs::File::open("/dev/urandom")
        .unwrap()
        .read_exact(buf)
        .unwrap();
}

/// The stand-in operator: it holds the key file and signs through the client
/// library, exactly as `stratum connect` will.
pub(crate) struct Operator {
    pub(crate) key: NostrSecretKey,
    pub(crate) key_file: PathBuf,
    pub(crate) dir: PathBuf,
    pub(crate) host: FakeHost,
    pub(crate) expect_node: DidNostr,
    pub(crate) signed: Cell<u32>,
}

impl Operator {
    pub(crate) fn did(&self) -> DidNostr {
        self.key.public()
    }

    pub(crate) fn challenge(&self) -> Option<ChallengeFile> {
        let bytes = std::fs::read(self.dir.join(CHALLENGE_FILE)).ok()?;
        ChallengeFile::from_bytes(&bytes).ok()
    }

    /// Checks the challenge against the client's own derivation and signs it,
    /// as `stratum connect` does, and returns the `Authorization` value.
    pub(crate) fn sign(&self) -> Option<String> {
        let file = self.challenge()?;
        let now = UnixTime::from_secs(self.host.0.borrow().now);
        let checked = claim_check_at(
            &file.claim_body,
            &self.expect_node,
            &self.did(),
            &file.changes,
            now,
        )
        .expect("the client's own check passes the host's challenge");
        let session = Session::new(
            "http://127.0.0.1:1".parse().unwrap(),
            Some(self.key_file.clone()),
            Output::new(OutputFormat::Human),
        );
        self.signed.set(self.signed.get() + 1);
        Some(session.claim_sign(&file.url, &checked).expect("signs"))
    }

    /// Signs the host's challenge at an explicit time with the same core
    /// library the client calls, for cases where the host's clock has moved.
    pub(crate) fn sign_at(&self, created_at: u64, key: &NostrSecretKey) -> String {
        let file = self.challenge().expect("a challenge is waiting");
        key.sign_request(
            &ExpectedRequest::new("POST", &file.url, Some(file.claim_body.as_bytes())),
            UnixTime::from_secs(created_at),
            &[3; 32],
        )
        .unwrap()
    }

    pub(crate) fn write(&self, authorization: &str) {
        std::fs::write(
            self.dir.join(AUTHORIZATION_FILE),
            format!("{authorization}\n"),
        )
        .unwrap();
    }

    /// Writes as the exchange directory's rule says: to a temporary name in the
    /// directory, then renamed into place.
    pub(crate) fn write_by_rename(&self, authorization: &str) {
        let temporary = self.dir.join(".authorization.partial");
        std::fs::write(&temporary, format!("{authorization}\n")).unwrap();
        std::fs::rename(&temporary, self.dir.join(AUTHORIZATION_FILE)).unwrap();
    }

    /// Signs and writes, once per challenge.
    pub(crate) fn act(&self) {
        if self.dir.join(AUTHORIZATION_FILE).exists() || self.challenge().is_none() {
            return;
        }
        // The client signs with the system clock. When the host's clock has been
        // moved on by waits, sign for the host's time with the same core call.
        let host_now = self.host.0.borrow().now;
        let signed = if host_now.abs_diff(real_now()) <= 5 {
            self.sign()
        } else {
            Some(self.sign_at(host_now, &self.key))
        };
        if let Some(a) = signed {
            self.write(&a);
        }
    }
}

/// A person at the terminal: answers yes unless told otherwise, and acts as
/// the operator's machine when asked to press Enter.
pub(crate) struct Person {
    pub(crate) on_enter: Rc<RefCell<dyn FnMut()>>,
    pub(crate) no_to: Vec<&'static str>,
    pub(crate) asked: Rc<RefCell<Vec<String>>>,
    /// After this many Enter prompts the input ends.
    pub(crate) eof_after: Option<usize>,
    pub(crate) enters: usize,
}

impl Prompter for Person {
    fn is_terminal(&self) -> bool {
        true
    }
    fn read_line(&mut self, question: &str) -> std::io::Result<Option<String>> {
        self.asked.borrow_mut().push(question.to_owned());
        if question.contains("press Enter") {
            self.enters += 1;
            if self.eof_after.is_some_and(|n| self.enters > n) {
                return Ok(None);
            }
            (self.on_enter.borrow_mut())();
            return Ok(Some(String::new()));
        }
        if question.ends_with("[yes/no]") {
            let no = self.no_to.iter().any(|n| question.contains(n));
            return Ok(Some(if no { "no" } else { "yes" }.into()));
        }
        Ok(Some("yes".into()))
    }
}

pub(crate) struct Rig {
    pub(crate) tmp: tempfile::TempDir,
    pub(crate) host: FakeHost,
    pub(crate) node: Rc<FakeNode>,
    pub(crate) operator: Rc<Operator>,
    pub(crate) inst: Instance,
    pub(crate) opts: Options,
    pub(crate) copts: ClaimOptions,
    pub(crate) recipient: String,
    pub(crate) asked: Rc<RefCell<Vec<String>>>,
}

pub(crate) struct Ran {
    pub(crate) result: Result<(), DeployError>,
    pub(crate) out: String,
}

impl Rig {
    pub(crate) fn state_dir(&self) -> PathBuf {
        self.tmp.path().join("state")
    }

    pub(crate) fn exchange_dir(&self) -> PathBuf {
        self.tmp.path().join("run").join("forum")
    }

    pub(crate) fn store(&self) -> Store {
        Store::new(&self.state_dir(), me())
    }

    /// One run of the claim phase with the operator signing when asked.
    pub(crate) fn run(&self) -> Ran {
        let operator = Rc::clone(&self.operator);
        self.run_with(Person {
            on_enter: Rc::new(RefCell::new(move || operator.act())),
            no_to: Vec::new(),
            asked: Rc::clone(&self.asked),
            eof_after: None,
            enters: 0,
        })
    }

    /// A person who runs `act` when asked to press Enter.
    pub(crate) fn person(&self, act: impl FnMut() + 'static) -> Person {
        Person {
            on_enter: Rc::new(RefCell::new(act)),
            no_to: Vec::new(),
            asked: Rc::clone(&self.asked),
            eof_after: None,
            enters: 0,
        }
    }

    pub(crate) fn run_with(&self, mut person: impl Prompter) -> Ran {
        let _serial = super::one_flow_at_a_time();
        let mut out = Vec::new();
        let mut exec = self.host.clone();
        let store = self.store();
        let result = {
            let mut ui = Ui::new(&mut out, &mut person);
            claim::run(
                &self.host,
                &mut exec,
                self.node.as_ref(),
                &mut ui,
                &store,
                &self.opts,
                &self.copts,
                &self.inst,
            )
        };
        Ran {
            result,
            out: String::from_utf8_lossy(&out).into_owned(),
        }
    }

    pub(crate) fn dry(&mut self) -> Ran {
        self.opts.dry_run = true;
        let ran = self.run();
        self.opts.dry_run = false;
        ran
    }

    pub(crate) fn record(&self) -> Record {
        self.store().load().unwrap()
    }
}

/// A rig for instance `forum`: the host, a node on the real store, an operator.
pub(crate) fn rig() -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let host = fake_host(tmp.path());
    host.with(|w| {
        w.now = real_now();
        w.token = Some(TOKEN.to_owned());
        w.accounts.insert("stratum-node".into(), clean_account(900));
        w.sleep_hook = Hook::default();
    });
    let node_key = NostrSecretKey::from_hex(&"06".repeat(32)).unwrap();
    let mut store = stratum_store::Store::open(tmp.path().join("node.db")).unwrap();
    let now = UnixTime::from_secs(real_now());
    store
        .set_node_did_if_absent(node_key.public(), now)
        .unwrap();
    store
        .install_bootstrap_token(TOKEN.as_bytes(), now)
        .unwrap();
    let node = Rc::new(FakeNode {
        store: RefCell::new(store),
        host: host.clone(),
        key: node_key,
        port: 7470,
        cap: Cell::new(3),
        challenge_requests: Cell::new(0),
        claim_calls: RefCell::new(Vec::new()),
        drop_answer_after_commit: Cell::new(false),
        lose_request: Cell::new(false),
        tamper: RefCell::new(None),
        readyz_calls: Cell::new(0),
        pod_never: Cell::new(false),
        squat_during_readyz: Cell::new(false),
        degraded: Cell::new(false),
        server_error_once: Cell::new(false),
    });
    let key_file = tmp.path().join("operator.nsec");
    let op_key = generate_key_file(&key_file).unwrap();
    let operator = Rc::new(Operator {
        key: op_key,
        key_file,
        dir: tmp.path().join("run").join("forum"),
        host: host.clone(),
        expect_node: node.did(),
        signed: Cell::new(0),
    });
    let recipient = pq_recipient();
    let mut opts = options();
    opts.operator = Some(operator.did().to_string());
    opts.age_recipient = Some(recipient.clone());
    let inst = Instance::load(&host, &opts.instance_dir, &opts.instance).unwrap();
    let store = Store::new(&inst.state_dir, me());
    let mut rec = Record::default();
    rec.set_input("instance", "forum");
    rec.set_input("operator_did", &operator.did().to_string());
    rec.set_input("age_recipient", &recipient);
    store.save(&rec).unwrap();
    let gid = rustix::process::getegid().as_raw();
    let copts = ClaimOptions {
        node_name: Some("alpha".into()),
        canonical_origin: Some("https://stratum.example".into()),
        replace_signer_recipients: false,
        exchange: ExchangeRoot::new(&tmp.path().join("run"), me(), me(), gid),
        operator_login: "alice".into(),
    };
    Rig {
        tmp,
        host,
        node,
        operator,
        inst,
        opts,
        copts,
        recipient,
        asked: Rc::new(RefCell::new(Vec::new())),
    }
}

/// Every file under `root`, with its bytes.
pub(crate) fn all_files(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                found.push((path.clone(), std::fs::read(&path).unwrap_or_default()));
            }
        }
    }
    found
}

pub(crate) fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

pub(crate) fn schema_seed() -> String {
    schema().seed_text()
}
