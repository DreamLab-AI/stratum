//! Why `respond` returned no proposal.

/// A refusal, each with a stable [`code`](Self::code).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// AR2: a relay gate is not known to enforce.
    #[error("the relay gates are not both known to enforce")]
    GatesNotEnforcing,
    /// AR3.
    #[error("the intent is malformed or does not verify")]
    BadIntent,
    /// AR4.
    #[error("the intent or the signer is not this responder's agent")]
    WrongTarget,
    /// AR5.
    #[error("the intent is too old or dated ahead")]
    OutOfDate,
    /// AR6.
    #[error("the intent is signed by an agent, not a person")]
    NotAPerson,
    /// AR7.
    #[error("the signer may not write to the board's zone")]
    NotPermitted,
    /// AR8.
    #[error("the agent has no active registry row")]
    AgentNotActive,
    /// AR8.
    #[error("no operator panel is bound to the agent")]
    AgentNotBound,
    /// AR8: the relay's approval gate would not bind the agent.
    #[error("the agent's key is a forum admin")]
    AgentIsAdmin,
    /// AR9.
    #[error("the board does not bind this agent to this column")]
    BoardNotBinding,
    /// AR10.
    #[error("no approval column directly follows the agent column")]
    NoApprovalColumn,
    /// AR11.
    #[error("the card is not the one the person signed for")]
    CardChanged,
    /// The card is encrypted to its zone, and the kit writes no request for
    /// such a card.
    #[error("the card is encrypted to its zone")]
    EncryptedCard,
    /// AR12.
    #[error("intent, card and board do not name one zone")]
    ZoneMismatch,
    /// AR13.
    #[error("the prompt is not the one the board names")]
    PromptMismatch,
    /// AR25: a name the approver would read breaks its rules.
    #[error("a title, id or zone is too long, has no visible text, or holds a character that is not allowed")]
    UnsafeText,
    /// The card's text is longer than a worker is given.
    #[error("the card's text is over 65,536 bytes")]
    CardTooLarge,
    /// The prompt is longer than a worker is given.
    #[error("the prompt is over 262,144 bytes")]
    PromptTooLarge,
    /// AR15: another intent has this card version.
    #[error("this card version was dispatched by another intent")]
    AlreadyDispatched,
    /// AR16: claimed by a run that stopped.
    #[error("a run of this intent stopped; a person must move the card again")]
    Interrupted,
    /// AR17: claimed by a call that is still running.
    #[error("this intent is being worked on")]
    InProgress,
    /// The intent was claimed by a run that failed; the reason is its code.
    #[error("this intent already failed with `{0}`; a person must move the card again")]
    ClaimSpent(String),
    /// The worker did not finish the task.
    #[error("the worker failed: {0}")]
    WorkerFailed(String),
    /// AR18: the board is another version than the one the work was done for.
    #[error("the board changed during the work")]
    BoardChanged,
    /// AR19.
    #[error("the worker's result or run reference is not acceptable")]
    BadResult,
    /// AR20: the signer's reason, or what was wrong with its answer.
    #[error("the signer refused: {0}")]
    SignerRefused(String),
    /// A lookup, or the state file, failed. Never read as an empty answer.
    #[error("unavailable: {0}")]
    Unavailable(String),
}

impl Refusal {
    /// The stable code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::GatesNotEnforcing => "gates_not_enforcing",
            Self::BadIntent => "bad_intent",
            Self::WrongTarget => "wrong_target",
            Self::OutOfDate => "out_of_date",
            Self::NotAPerson => "not_a_person",
            Self::NotPermitted => "not_permitted",
            Self::AgentNotActive => "agent_not_active",
            Self::AgentNotBound => "agent_not_bound",
            Self::AgentIsAdmin => "agent_is_admin",
            Self::BoardNotBinding => "board_not_binding",
            Self::NoApprovalColumn => "no_approval_column",
            Self::CardChanged => "card_changed",
            Self::EncryptedCard => "encrypted_card",
            Self::ZoneMismatch => "zone_mismatch",
            Self::PromptMismatch => "prompt_mismatch",
            Self::UnsafeText => "unsafe_text",
            Self::CardTooLarge => "card_too_large",
            Self::PromptTooLarge => "prompt_too_large",
            Self::AlreadyDispatched => "already_dispatched",
            Self::Interrupted => "interrupted",
            Self::InProgress => "in_progress",
            Self::ClaimSpent(_) => "claim_spent",
            Self::WorkerFailed(_) => "worker_failed",
            Self::BoardChanged => "board_changed",
            Self::BadResult => "bad_result",
            Self::SignerRefused(_) => "signer_refused",
            Self::Unavailable(_) => "unavailable",
        }
    }
}

/// A [`Refusal`], and whether the intent can still be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{refusal}")]
pub struct Error {
    /// Why.
    pub refusal: Refusal,
    /// `true` when this call found or made a claim on the intent: it will
    /// never run or be signed again. A refusal made before the state file is
    /// read (AR2 to AR4) says `false` even of an intent claimed earlier.
    pub spent: bool,
    /// `true` when this call refused to hand out a request that is stored:
    /// after the signature (AR27), or on a repeat (AR14).
    pub stored: bool,
}

impl Error {
    /// The stable code of the refusal.
    pub fn code(&self) -> &'static str {
        self.refusal.code()
    }

    /// Whether handing in the same intent again may succeed once a failed
    /// lookup works: a lookup failed (`unavailable`), and either the call
    /// never reached a claim or the request is already [stored](Self::stored),
    /// so a repeat can return it. A lookup that fails during the work is not
    /// retryable, because that claim is recorded as failed.
    pub fn is_retryable(&self) -> bool {
        (!self.spent || self.stored) && matches!(self.refusal, Refusal::Unavailable(_))
    }
}

impl From<Refusal> for Error {
    /// A refusal before the claim.
    fn from(refusal: Refusal) -> Self {
        Self {
            refusal,
            spent: false,
            stored: false,
        }
    }
}
