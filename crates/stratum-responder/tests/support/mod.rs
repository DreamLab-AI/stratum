//! Synthetic keys, a synthetic forum, prompt source, worker and signer. Every
//! event is built by the kit's builders, the person's intent included. The one
//! exception is the intent for a deleted card, which the kit's builder
//! refuses to write: [`handmade_intent_by`].
#![allow(
    dead_code,
    unreachable_pub,
    clippy::unused_async_trait_impl,
    reason = "each test binary uses its own part of this module"
)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use nostr_bbs_core::event::{NostrEvent, UnsignedEvent};
use nostr_bbs_core::keys::{Keypair, SecretKey};
use nostr_bbs_core::{
    agent_intent_d, board_coord, card_coord, create_agent_prompt_intent_signer,
    create_board_signer, create_card_signer, CardInput, IntentReaders, KanbanCard, PinnedRef,
    PrfSigner, Signer, SignerError, AGENT_COL_TAG, AGENT_INTENT_TTL_SECS, CARD_VERSION_TAG,
    KIND_AGENT_INTENT, PROMPT_TAG,
};
use sha2::{Digest as _, Sha256};
use stratum_responder::{
    AgentRow, Config, Error, ForumView, Gate, Gates, LookupError, PromptSource, Proposal,
    ProposalSigner, Responder, SignRefusal, Task, WorkFailed, WorkResult, Worker,
};

/// The synthetic clock.
pub const NOW: u64 = 1_800_000_000;
pub const DISPATCHER: u8 = 1;
pub const MAINTAINER: u8 = 2;
pub const AGENT: u8 = 3;
pub const SECOND_AGENT: u8 = 4;
pub const APPROVER: u8 = 5;
pub const PROMPT: &[u8] = b"Summarise the card.";
pub const RUN: &str = "https://pod.example/runs/1";
pub const ZONE: &str = "family";

pub fn key(n: u8) -> PrfSigner {
    let secret = SecretKey::from_bytes([n; 32]).expect("a synthetic key");
    let public = secret.public_key();
    PrfSigner::new(Keypair { secret, public })
}

pub fn pubkey(n: u8) -> String {
    key(n).public_key().to_owned()
}

pub fn result_ref() -> String {
    format!("https://pod.example/results/1#sha256={}", "ab".repeat(32))
}

pub fn prompt_ref() -> String {
    format!(
        "https://pod.example/prompts/1#sha256={}",
        hex::encode(Sha256::digest(PROMPT))
    )
}

/// The kit's `Signer` with a chosen date, which changes what a builder made
/// before it is signed: how a test writes what the kit's builders would not.
pub struct Editing<'a> {
    inner: PrfSigner,
    at: u64,
    edit: &'a dyn Fn(&mut UnsignedEvent),
}

pub fn editing(n: u8, at: u64, edit: &dyn Fn(&mut UnsignedEvent)) -> Editing<'_> {
    Editing {
        inner: key(n),
        at,
        edit,
    }
}

#[async_trait(?Send)]
impl Signer for Editing<'_> {
    fn public_key(&self) -> &str {
        self.inner.public_key()
    }
    async fn sign_event(&self, mut unsigned: UnsignedEvent) -> Result<NostrEvent, SignerError> {
        unsigned.created_at = self.at;
        (self.edit)(&mut unsigned);
        self.inner.sign_event(unsigned).await
    }
    async fn nip44_encrypt(&self, _: &str, _: &str) -> Result<String, SignerError> {
        Err(SignerError::Unavailable)
    }
    async fn nip44_decrypt(&self, _: &str, _: &str) -> Result<String, SignerError> {
        Err(SignerError::Unavailable)
    }
    async fn nip04_encrypt(&self, _: &str, _: &str) -> Result<String, SignerError> {
        Err(SignerError::Unavailable)
    }
    async fn nip04_decrypt(&self, _: &str, _: &str) -> Result<String, SignerError> {
        Err(SignerError::Unavailable)
    }
}

pub fn keep(_: &mut UnsignedEvent) {}

/// Replaces every tag `name` with the given ones.
pub fn retag(unsigned: &mut UnsignedEvent, name: &str, with: &[&[&str]]) {
    unsigned.tags.retain(|tag| tag[0] != name);
    for values in with {
        let mut tag = vec![name.to_owned()];
        tag.extend(values.iter().map(|v| (*v).to_owned()));
        unsigned.tags.push(tag);
    }
}

/// The board: `todo`, the agent column `agent`, the approval column `review`,
/// then `done`.
pub async fn board(edit: &dyn Fn(&mut UnsignedEvent)) -> NostrEvent {
    board_by(MAINTAINER, NOW - 100, edit).await
}

pub async fn board_by(author: u8, at: u64, edit: &dyn Fn(&mut UnsignedEvent)) -> NostrEvent {
    let columns: Vec<(String, String)> = ["todo", "agent", "review", "done"]
        .iter()
        .map(|c| ((*c).to_owned(), (*c).to_uppercase()))
        .collect();
    let with_agent = |unsigned: &mut UnsignedEvent| {
        unsigned.tags.push(vec![
            AGENT_COL_TAG.to_owned(),
            "agent".to_owned(),
            pubkey(AGENT),
            prompt_ref(),
        ]);
        edit(unsigned);
    };
    create_board_signer(
        &editing(author, at, &with_agent),
        "Sprint",
        "",
        &columns,
        &["review".to_owned()],
        &[pubkey(author)],
        Some(ZONE),
        Some("board".to_owned()),
    )
    .await
    .expect("a board")
}

pub fn coordinate() -> String {
    board_coord(&pubkey(MAINTAINER), "board")
}

pub fn card_input() -> CardInput {
    CardInput {
        d_tag: Some("card".to_owned()),
        board: coordinate(),
        title: "Fix the gate".to_owned(),
        description: "Details in the thread".to_owned(),
        column: "agent".to_owned(),
        rank: 7,
        assignees: vec![pubkey(MAINTAINER)],
        due: Some(NOW + 5000),
        zone: Some(ZONE.to_owned()),
        pending_move: None,
        deleted: false,
    }
}

pub async fn card_by(
    author: u8,
    at: u64,
    input: &CardInput,
    edit: &dyn Fn(&mut UnsignedEvent),
) -> NostrEvent {
    create_card_signer(&editing(author, at, edit), input)
        .await
        .expect("a card")
}

pub async fn card() -> NostrEvent {
    card_by(DISPATCHER, NOW - 50, &card_input(), &keep).await
}

pub fn parsed(event: &NostrEvent) -> KanbanCard {
    KanbanCard::from_event(event).expect("a card event")
}

/// The first value of the tag `name`.
fn first_value(unsigned: &UnsignedEvent, name: &str) -> Option<String> {
    let tag = unsigned.tags.iter().find(|tag| tag[0] == name)?;
    tag.get(1).cloned()
}

/// Gives an edited intent the `d` the kit derives from what it now says, as a
/// client that had written those values would. Without a card version or an
/// agent there is nothing to derive it from, and the `d` is left as it was.
pub fn readdress(unsigned: &mut UnsignedEvent) {
    let (Some(version), Some(agent)) = (
        first_value(unsigned, CARD_VERSION_TAG),
        first_value(unsigned, "p"),
    ) else {
        return;
    };
    let prompt = first_value(unsigned, PROMPT_TAG);
    let d = agent_intent_d(&version, &agent, prompt.as_deref(), &unsigned.content);
    for tag in unsigned.tags.iter_mut().filter(|tag| tag[0] == "d") {
        tag.truncate(1);
        tag.push(d.clone());
    }
}

/// The intent of [`intent_by`] written by hand, tag for tag as the kit's
/// builder writes it. The kit's builder refuses a deleted card, so this is how
/// a test hands the responder an intent that a careless client could send.
pub async fn handmade_intent_by(
    signer: u8,
    at: u64,
    card: &NostrEvent,
    edit: &dyn Fn(&mut UnsignedEvent),
) -> NostrEvent {
    let version = parsed(card);
    let agent = pubkey(AGENT);
    let content = r#"{"instructions":"Be brief","type":"kanban_card_task"}"#.to_owned();
    let mut tags = [
        [
            "d",
            &agent_intent_d(&version.id, &agent, Some(&prompt_ref()), &content),
        ],
        ["p", &agent],
        ["actor", &agent],
        ["a", &card_coord(&version.pubkey, &version.d_tag)],
        ["board", &version.board],
        ["card_d", &version.d_tag],
        [CARD_VERSION_TAG, &version.id],
    ]
    .map(|tag| tag.map(str::to_owned).to_vec())
    .to_vec();
    if let Some(zone) = &version.zone {
        tags.push(vec!["zone".to_owned(), zone.clone()]);
    }
    tags.push(vec![PROMPT_TAG.to_owned(), prompt_ref()]);
    tags.push(vec![
        "expiration".to_owned(),
        (at + AGENT_INTENT_TTL_SECS).to_string(),
    ]);
    let unsigned = UnsignedEvent {
        pubkey: pubkey(signer),
        created_at: at,
        kind: KIND_AGENT_INTENT,
        tags,
        content,
    };
    let edited = |unsigned: &mut UnsignedEvent| {
        edit(unsigned);
        readdress(unsigned);
    };
    editing(signer, at, &edited)
        .sign_event(unsigned)
        .await
        .expect("an intent")
}

/// The kit's intent for the version `card`, dated `at`, after `edit`.
async fn kit_intent(
    signer: u8,
    at: u64,
    card: &NostrEvent,
    edit: &dyn Fn(&mut UnsignedEvent),
) -> NostrEvent {
    let dated = |unsigned: &mut UnsignedEvent| {
        // The kit dates the expiry from the system clock. The tests' clock
        // is synthetic, so the tag is set to what the kit would write at `at`.
        let expiry = (at + AGENT_INTENT_TTL_SECS).to_string();
        retag(unsigned, "expiration", &[&[&expiry]]);
        edit(unsigned);
    };
    create_agent_prompt_intent_signer(
        &editing(signer, at, &dated),
        card,
        &pubkey(AGENT),
        &PinnedRef::parse(&prompt_ref()).expect("a prompt reference"),
        IntentReaders::WithinCardReaders,
        "Be brief",
    )
    .await
    .expect("an intent")
}

/// The person's intent for the version `card`, built by the kit's own builder
/// (`create_agent_prompt_intent_signer`). After `edit` the intent is given the
/// `d` that belongs to what it then says ([`readdress`]), so that a test of
/// one fault is not refused for a stale `d` instead.
pub async fn intent_by(
    signer: u8,
    at: u64,
    card: &NostrEvent,
    edit: &dyn Fn(&mut UnsignedEvent),
) -> NostrEvent {
    if parsed(card).deleted {
        return handmade_intent_by(signer, at, card, edit).await;
    }
    let edited = |unsigned: &mut UnsignedEvent| {
        edit(unsigned);
        readdress(unsigned);
    };
    kit_intent(signer, at, card, &edited).await
}

/// [`intent_by`] signed exactly as `edit` leaves it, stale `d` and all.
pub async fn intent_as_edited(
    signer: u8,
    at: u64,
    card: &NostrEvent,
    edit: &dyn Fn(&mut UnsignedEvent),
) -> NostrEvent {
    kit_intent(signer, at, card, edit).await
}

pub async fn intent_for(card: &NostrEvent) -> NostrEvent {
    intent_by(DISPATCHER, NOW - 10, card, &keep).await
}

#[derive(Debug)]
pub struct ForumState {
    pub gates: Gates,
    pub agents: HashMap<String, AgentRow>,
    pub admins: Vec<String>,
    pub writers: Vec<String>,
    pub board: Option<NostrEvent>,
    pub cards: Vec<NostrEvent>,
    /// The lookup that fails.
    pub down: Option<&'static str>,
}

#[derive(Debug, Clone)]
pub struct Forum(Arc<Mutex<ForumState>>);

pub fn enforcing() -> Gates {
    Gates {
        panel_binding: Gate::Enforcing,
        kanban_approval: Gate::Enforcing,
    }
}

pub fn row() -> AgentRow {
    AgentRow {
        active: true,
        panel_address: Some(format!("31400:{}:panel", pubkey(MAINTAINER))),
    }
}

impl Forum {
    pub fn state(&self) -> MutexGuard<'_, ForumState> {
        self.0.lock().expect("forum state")
    }

    fn up(&self, what: &str) -> Result<MutexGuard<'_, ForumState>, LookupError> {
        let state = self.state();
        match state.down {
            Some(down) if down == what => Err(LookupError(format!("{what} is down"))),
            _ => Ok(state),
        }
    }
}

impl ForumView for Forum {
    async fn gates(&self) -> Result<Gates, LookupError> {
        Ok(self.up("gates")?.gates)
    }
    async fn agent(&self, pubkey: &str) -> Result<Option<AgentRow>, LookupError> {
        Ok(self.up("agent")?.agents.get(pubkey).cloned())
    }
    async fn is_admin(&self, pubkey: &str) -> Result<bool, LookupError> {
        let state = self.up("is_admin")?;
        // `author` fails the question about the board's author alone.
        if state.down == Some("author") && pubkey == self::pubkey(MAINTAINER) {
            return Err(LookupError("author is down".to_owned()));
        }
        Ok(state.admins.iter().any(|a| a == pubkey))
    }
    async fn may_write(&self, pubkey: &str, zone: Option<&str>) -> Result<bool, LookupError> {
        let state = self.up("may_write")?;
        Ok(zone == Some(ZONE) && state.writers.iter().any(|w| w == pubkey))
    }
    async fn board(&self, _: &str) -> Result<Option<NostrEvent>, LookupError> {
        Ok(self.up("board")?.board.clone())
    }
    async fn card_versions(&self, _: &str, _: &str) -> Result<Vec<NostrEvent>, LookupError> {
        Ok(self.up("cards")?.cards.clone())
    }
}

#[derive(Debug, Clone)]
pub struct Prompts(pub Arc<Mutex<Result<Vec<u8>, LookupError>>>);

impl PromptSource for Prompts {
    async fn fetch(&self, _: &str) -> Result<Vec<u8>, LookupError> {
        self.0.lock().expect("prompt state").clone()
    }
}

type During = Box<dyn FnOnce(&Forum) + Send>;

/// What the worker does, and how often it was asked.
#[derive(Clone)]
pub struct Work {
    pub runs: Arc<AtomicUsize>,
    pub tasks: Arc<Mutex<Vec<Task>>>,
    pub outcome: Arc<Mutex<Result<WorkResult, WorkFailed>>>,
    /// Run once, while the work is being done.
    pub during: Arc<Mutex<Option<During>>>,
    /// The work never ends.
    pub hang: Arc<Mutex<bool>>,
    forum: Forum,
}

impl Work {
    pub fn count(&self) -> usize {
        self.runs.load(Ordering::SeqCst)
    }
    pub fn then(&self, during: impl FnOnce(&Forum) + Send + 'static) {
        *self.during.lock().expect("during") = Some(Box::new(during));
    }
}

impl Worker for Work {
    async fn run(&self, task: &Task) -> Result<WorkResult, WorkFailed> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        self.tasks.lock().expect("tasks").push(task.clone());
        // Lets another call run while this one holds its claim.
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        if *self.hang.lock().expect("hang") {
            std::future::pending::<()>().await;
        }
        if let Some(during) = self.during.lock().expect("during").take() {
            during(&self.forum);
        }
        self.outcome.lock().expect("outcome").clone()
    }
}

/// How the signer answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Honest,
    Later,
    Refuses,
    Earlier,
    OtherKind,
    OtherTags,
    OtherContent,
    OtherAuthor,
    BadSignature,
    /// Signed this many seconds after the date asked.
    Delayed(u64),
}

type Waiting = Box<dyn FnOnce() + Send>;

#[derive(Clone)]
pub struct Signing {
    pub key: Arc<Mutex<u8>>,
    pub answer: Arc<Mutex<Answer>>,
    /// The kinds asked for.
    pub asked: Arc<Mutex<Vec<u64>>>,
    /// Run once, while the signer waits for its person.
    pub waiting: Arc<Mutex<Option<Waiting>>>,
    /// What a refusal says.
    pub reason: Arc<Mutex<String>>,
}

impl ProposalSigner for Signing {
    fn public_key(&self) -> String {
        pubkey(*self.key.lock().expect("key"))
    }

    async fn sign(&self, mut unsigned: UnsignedEvent) -> Result<NostrEvent, SignRefusal> {
        self.asked.lock().expect("asked").push(unsigned.kind);
        if let Some(meanwhile) = self.waiting.lock().expect("waiting").take() {
            meanwhile();
        }
        let mut n = *self.key.lock().expect("key");
        let answer = *self.answer.lock().expect("answer");
        match answer {
            Answer::Honest | Answer::BadSignature => {}
            Answer::Later => unsigned.created_at += 30,
            Answer::Delayed(secs) => unsigned.created_at += secs,
            Answer::Refuses => {
                return Err(SignRefusal {
                    reason: self.reason.lock().expect("reason").clone(),
                })
            }
            Answer::Earlier => unsigned.created_at -= 1,
            Answer::OtherKind => unsigned.kind += 1,
            Answer::OtherTags => unsigned.tags.truncate(unsigned.tags.len() - 1),
            Answer::OtherContent => unsigned.content.push(' '),
            Answer::OtherAuthor => {
                n = SECOND_AGENT;
                unsigned.pubkey = pubkey(n);
            }
        }
        let mut signed = key(n)
            .sign_event(unsigned)
            .await
            .expect("a synthetic signature");
        if answer == Answer::BadSignature {
            let other = if signed.sig.starts_with('0') {
                "1"
            } else {
                "0"
            };
            signed.sig.replace_range(..1, other);
        }
        Ok(signed)
    }
}

pub type Subject = Responder<Forum, Prompts, Work, Signing>;

/// A forum in which the dispatch is in order, and the handles to disturb it.
pub struct World {
    pub dir: tempfile::TempDir,
    pub forum: Forum,
    pub prompts: Prompts,
    pub work: Work,
    pub signing: Signing,
}

pub fn config() -> Config {
    Config {
        enabled: true,
        agent: pubkey(AGENT),
        ..Config::default()
    }
}

impl World {
    pub async fn new() -> Self {
        let forum = Forum(Arc::new(Mutex::new(ForumState {
            gates: enforcing(),
            agents: HashMap::from([(pubkey(AGENT), row())]),
            admins: vec![pubkey(APPROVER), pubkey(MAINTAINER)],
            writers: vec![pubkey(DISPATCHER), pubkey(MAINTAINER)],
            board: Some(board(&keep).await),
            cards: vec![card().await],
            down: None,
        })));
        Self {
            dir: tempfile::tempdir().expect("scratch"),
            prompts: Prompts(Arc::new(Mutex::new(Ok(PROMPT.to_vec())))),
            work: Work {
                runs: Arc::default(),
                tasks: Arc::default(),
                outcome: Arc::new(Mutex::new(Ok(WorkResult {
                    result: result_ref(),
                    run: RUN.to_owned(),
                }))),
                during: Arc::default(),
                hang: Arc::default(),
                forum: forum.clone(),
            },
            signing: Signing {
                key: Arc::new(Mutex::new(AGENT)),
                answer: Arc::new(Mutex::new(Answer::Honest)),
                asked: Arc::default(),
                waiting: Arc::default(),
                reason: Arc::new(Mutex::new("policy forbids this kind".to_owned())),
            },
            forum,
        }
    }

    pub fn state_file(&self) -> PathBuf {
        self.dir.path().join("dispatch.sqlite")
    }

    pub fn open(&self, path: &Path) -> Subject {
        Responder::new(
            config(),
            path,
            self.forum.clone(),
            self.prompts.clone(),
            self.work.clone(),
            self.signing.clone(),
        )
        .expect("a responder")
    }

    pub fn responder(&self) -> Subject {
        self.open(&self.state_file())
    }

    /// The card the forum holds first.
    pub fn card(&self) -> NostrEvent {
        self.forum.state().cards[0].clone()
    }

    pub async fn intent(&self) -> NostrEvent {
        intent_for(&self.card()).await
    }

    pub fn signatures(&self) -> usize {
        self.signing.asked.lock().expect("asked").len()
    }

    pub fn answers(&self, answer: Answer) {
        *self.signing.answer.lock().expect("answer") = answer;
    }

    /// The refusal of `intent`, checking that nothing was run or signed and
    /// that the intent was left usable.
    pub async fn refused_unclaimed(&self, responder: &Subject, intent: &NostrEvent) -> Error {
        let error = responder.respond(intent, NOW).await.expect_err("a refusal");
        assert_eq!(self.work.count(), 0, "{error}: the worker ran");
        assert_eq!(self.signatures(), 0, "{error}: signed");
        assert!(!error.spent, "{error}: the intent was spent");
        error
    }
}

pub fn tag_values<'a>(event: &'a NostrEvent, name: &str) -> Vec<&'a str> {
    event
        .tags
        .iter()
        .filter(|tag| tag[0] == name)
        .map(|tag| tag[1].as_str())
        .collect()
}

pub fn bytes(proposal: &Proposal) -> String {
    serde_json::to_string(proposal).expect("json")
}
