//! What the responder needs from outside. None of it is implemented here.
#![expect(
    async_fn_in_trait,
    reason = "static dispatch only, and the responder's future is not `Send` anyway"
)]

use nostr_bbs_core::event::{NostrEvent, UnsignedEvent};

/// A lookup failed. It may succeed later; it says nothing about what is there.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("lookup failed: {0}")]
pub struct LookupError(pub String);

/// What is known of one relay gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Gate {
    /// The relay is known to refuse what the gate refuses.
    Enforcing,
    /// The relay is known to let it through.
    NotEnforcing,
    /// Nothing says which. Counts as not enforcing (AR2).
    Unknown,
}

/// The two relay gates ADR-2035 decision 5 depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gates {
    /// `GOVERNANCE_PANEL_BINDING` (ADR-2024).
    pub panel_binding: Gate,
    /// `KANBAN_APPROVAL_GATE`.
    pub kanban_approval: Gate,
}

/// One row of the relay's `agent_registry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    /// `false` once revoked.
    pub active: bool,
    /// The panel an operator bound to the agent, `31400:<pubkey>:<d>`.
    pub panel_address: Option<String>,
}

/// What the forum holds. Every method answers from the present state, and a
/// failure is a [`LookupError`], never `None`, `false` or an empty list.
pub trait ForumView {
    /// Which relay gates enforce.
    async fn gates(&self) -> Result<Gates, LookupError>;
    /// The registry row of `pubkey`, or `None` when it has none.
    async fn agent(&self, pubkey: &str) -> Result<Option<AgentRow>, LookupError>;
    /// Whether `pubkey` is a forum admin now. The agent may not be one (AR8),
    /// and the author of a board with an agent column must be (AR9).
    async fn is_admin(&self, pubkey: &str) -> Result<bool, LookupError>;
    /// Whether `pubkey` may write to `zone`; `None` is an unzoned board.
    async fn may_write(&self, pubkey: &str, zone: Option<&str>) -> Result<bool, LookupError>;
    /// The current kind-30301 event at `coordinate` (`30301:<pubkey>:<d>`).
    async fn board(&self, coordinate: &str) -> Result<Option<NostrEvent>, LookupError>;
    /// Every stored kind-30302 version of the card `card_d` on the board,
    /// from all authors. A list that leaves one out can make an old version
    /// look current.
    async fn card_versions(
        &self,
        board: &str,
        card_d: &str,
    ) -> Result<Vec<NostrEvent>, LookupError>;
}

/// Where prompts are read.
pub trait PromptSource {
    /// The bytes at `address`, an `https` URL with its digest as fragment.
    /// The responder checks the digest; the source need not.
    async fn fetch(&self, address: &str) -> Result<Vec<u8>, LookupError>;
}

/// The task of one dispatched card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    /// The id of the intent that dispatched it.
    pub intent_id: String,
    /// The board coordinate.
    pub board: String,
    /// The card's `d` tag.
    pub card_d: String,
    /// The card's title.
    pub title: String,
    /// The card's text.
    pub description: String,
    /// The `instructions` the person signed, possibly empty.
    pub instructions: String,
    /// The prompt's bytes, already checked against the board's digest.
    pub prompt: Vec<u8>,
}

/// Where the work of a task can be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkResult {
    /// `https://…#sha256=<64 lower-case hex>`.
    pub result: String,
    /// The run record, an `https` URL.
    pub run: String,
}

/// The worker did not finish.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct WorkFailed(pub String);

/// What does the work.
pub trait Worker {
    /// Runs `task`. Called at most once for an intent.
    async fn run(&self, task: &Task) -> Result<WorkResult, WorkFailed>;
}

/// The signer would not sign.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{reason}")]
pub struct SignRefusal {
    /// The signer's own words.
    pub reason: String,
}

/// Holds the agent's key. The responder asks it for kind 31402 only (AR21).
pub trait ProposalSigner {
    /// The public key it signs with.
    fn public_key(&self) -> String;
    /// Signs `unsigned`, or says why not. The signed event may be dated later
    /// than asked, never earlier and never by more than seven days.
    async fn sign(&self, unsigned: UnsignedEvent) -> Result<NostrEvent, SignRefusal>;
}
