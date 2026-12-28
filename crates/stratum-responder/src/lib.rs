//! The Stratum half of forum ADR-2035: a kanban agent column dispatches a
//! card, and the agent's result returns as a governed case.
//!
//! The acceptance contract is `docs/expectations/agent-responder.md`; its
//! cases are cited here as AR1 and onwards. This is a library for
//! **simulation only**: nothing in a node starts it, and it opens no network
//! connection, reads no key and publishes nothing. Everything it needs from
//! outside comes through four traits: [`ForumView`], [`PromptSource`],
//! [`Worker`] and [`ProposalSigner`].
//!
//! [`Responder::respond`] takes a person's kind-38000 agent intent and returns
//! a [`Proposal`]: one kind-31402 approval request, signed by the agent, which
//! carries the result. The agent signs no card: a person's client writes
//! `pending_move` and the move. The responder never signs a decision.
//!
//! Event kinds, tag names, builders, readers, validation and signatures are
//! those of `nostr-bbs-core`, pinned at `1.0.0-beta.29`: the intent is read by
//! the kit's `parse_agent_intent`, the card is folded by its
//! `fold_board_cards`, the agent column is read by its `agent_column`, and the
//! request is built by its `create_card_result_approval_request_signer`. The
//! responder's own rules run beside the kit's, and the stricter decides.
//! Nothing here is cryptography beyond a SHA-256 digest of the prompt bytes.
//!
//! # Limits of this version
//!
//! A card is refused as `unsafe_text` when its title, card id or a column id
//! holds a character on the list in AR25 or has no visible character. The
//! flags of England, Scotland and Wales and some rare name variants are among
//! what is refused.
//!
//! The request is dated with the `now` given to [`Responder::respond`], which
//! is from before the work.
//!
//! After the signature only the gates, the agent and the board author's
//! standing are read again. A card or board that changes while the signer
//! waits is not noticed here.
//!
//! The state file is what stops a second run: lose or replace it and an intent
//! still in date can run again.
//!
//! The futures are not `Send`: the kit's `Signer` trait is used as a trait
//! object whose futures are not, so neither is that of
//! [`Responder::respond`]. Drive it on the task that made it (`block_on`, a
//! `LocalSet` or `join!`), not with `tokio::spawn`.

mod bridge;
mod checks;
mod config;
mod refusal;
mod responder;
mod state;
mod text;
mod traits;

pub use config::{ActivationError, Config, Mode};
pub use refusal::{Error, Refusal};
pub use responder::{Proposal, Responder};
pub use traits::{
    AgentRow, ForumView, Gate, Gates, LookupError, PromptSource, ProposalSigner, SignRefusal, Task,
    WorkFailed, WorkResult, Worker,
};
