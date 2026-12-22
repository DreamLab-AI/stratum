//! [`Responder::respond`]: check, claim, work, check again, sign.

use std::path::Path;

use nostr_bbs_core::create_card_approval_request_signer;
use nostr_bbs_core::event::NostrEvent;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::bridge::Bridge;
use crate::checks::{self, unavailable, Intent, Snapshot};
use crate::config::{ActivationError, Config, Mode};
use crate::provisional::{CARD_VERSION_TAG, RESULT_TAG, RUN_TAG};
use crate::refusal::{Error, Refusal};
use crate::state::{Claim, Entry, Store};
use crate::text::{digest_of, is_result_reference, is_run_reference};
use crate::traits::{ForumView, PromptSource, ProposalSigner, Task, WorkResult, Worker};

/// The longest prompt given to the worker, in bytes.
const MAX_PROMPT_BYTES: usize = 262_144;
/// The longest reason kept from a worker or a signer, in characters.
const MAX_REASON_CHARS: usize = 500;

/// The signed event of one dispatch. It has not been published.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Proposal {
    /// The kind-31402 approval request, which carries the result.
    pub request: NostrEvent,
}

/// The responder of one agent. See the [crate](crate) documentation.
pub struct Responder<F, P, W, S> {
    agent: String,
    max_intent_age_secs: u64,
    store: Store,
    forum: F,
    prompts: P,
    worker: W,
    signer: S,
}

impl<F, P, W, S> std::fmt::Debug for Responder<F, P, W, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Responder")
            .field("agent", &self.agent)
            .finish_non_exhaustive()
    }
}

impl<F, P, W, S> Responder<F, P, W, S>
where
    F: ForumView,
    P: PromptSource,
    W: Worker,
    S: ProposalSigner,
{
    /// Builds an enabled, simulating responder whose claims are kept in the
    /// file `state`, created with mode 0600 if absent. Its directory must
    /// exist. `<state>.lock` is created beside it and held while the
    /// responder lives.
    ///
    /// # Errors
    ///
    /// [`ActivationError`]; nothing is created unless the configuration is
    /// enabled, in simulation and names an agent.
    pub fn new(
        config: Config,
        state: &Path,
        forum: F,
        prompts: P,
        worker: W,
        signer: S,
    ) -> Result<Self, ActivationError> {
        if !config.enabled {
            return Err(ActivationError::Disabled);
        }
        match config.mode {
            Mode::Simulation => {}
            Mode::Live => return Err(ActivationError::LiveNotAvailable),
        }
        let lower_hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if config.agent.len() != 64 || !config.agent.bytes().all(lower_hex) {
            return Err(ActivationError::BadAgent);
        }
        Ok(Self {
            agent: config.agent,
            max_intent_age_secs: config.max_intent_age_secs,
            store: Store::open(state)?,
            forum,
            prompts,
            worker,
            signer,
        })
    }

    /// Acts on a person's kind-38000 intent at `now` (Unix seconds) and
    /// returns the signed proposal, which the caller publishes.
    ///
    /// The gates, the intent's own form and its target are checked, then the
    /// state file is asked about this intent. A finished one is answered with
    /// the same event, however old the intent is by now or whatever the card
    /// has become, provided the agent still passes AR8 and the board's author
    /// is still a forum admin. Otherwise the remaining
    /// checks run, the intent is claimed, the worker runs, the forum is read
    /// again and the request is signed.
    ///
    /// `now` dates the request, so the date is from before the work however
    /// long that took; a signer may date it later.
    ///
    /// The gates, the agent's standing and the board author's (AR2, AR8, AR9)
    /// are checked once more after the signature, which may have waited for a
    /// person (AR27). If
    /// they fail the signed event is stored but not returned.
    ///
    /// # Errors
    ///
    /// [`Error`], with a stable code. When [`Error::spent`] is `true` this
    /// intent will never run or be signed again; if its request was stored, a
    /// repeat may still be answered with it (AR14).
    pub async fn respond(&self, intent: &NostrEvent, now: u64) -> Result<Proposal, Error> {
        checks::gates_enforce(&self.forum).await?;
        let intent = checks::read_intent(intent)?;
        checks::targets(&intent, &self.agent, &self.signer.public_key())?;
        if let Some(entry) = self.store.lookup(&intent.id)? {
            return self.answer(entry, &intent.board).await;
        }

        checks::in_date(&intent, now, self.max_intent_age_secs)?;
        let before = checks::inspect(&self.forum, &intent, &self.agent).await?;
        let prompt = self.prompt(&intent.prompt).await?;

        let card = &before.card;
        let held = match self
            .store
            .claim(&intent.id, &card.board, &card.d_tag, &card.id, now)?
        {
            Claim::Taken(held) => held,
            Claim::Intent(entry) => return self.answer(entry, &intent.board).await,
            Claim::Card => return Err(Refusal::AlreadyDispatched.into()),
        };
        let outcome = match self.work(&intent, &before, prompt, now).await {
            Ok(proposal) => self.store.finish(&held, &proposal).map(|()| proposal),
            Err(refusal) => Err(refusal),
        };
        let proposal = outcome.map_err(|refusal| {
            // Should this write fail too, the claim reads as interrupted:
            // spent either way, and the first failure is the one to report.
            let _ = self.store.fail(&held, refusal.code());
            Error {
                refusal,
                spent: true,
                stored: false,
            }
        })?;
        // AR27: the signer may have waited hours for a person. The claim stays
        // finished, so AR14 answers a repeat.
        self.still_stands(&intent.board).await.map_err(withheld)?;
        Ok(proposal)
    }

    /// AR2, AR8 and the board's author under AR9.
    async fn still_stands(&self, board: &str) -> Result<(), Refusal> {
        checks::gates_enforce(&self.forum).await?;
        self.parties_stand(board).await
    }

    /// AR8, and the board's author under AR9.
    async fn parties_stand(&self, board: &str) -> Result<(), Refusal> {
        checks::agent_stands(&self.forum, &self.agent).await?;
        checks::author_stands(&self.forum, board, &self.agent).await
    }

    /// The answer to an intent that already has a claim.
    async fn answer(&self, entry: Entry, board: &str) -> Result<Proposal, Error> {
        let refusal = match entry {
            Entry::Finished(proposal) => {
                // AR14: a stored request is not handed out once the agent or
                // the board's author no longer stands.
                self.parties_stand(board).await.map_err(withheld)?;
                return Ok(*proposal);
            }
            Entry::Live => Refusal::InProgress,
            Entry::Stopped => Refusal::Interrupted,
            Entry::Failed(code) => Refusal::ClaimSpent(code),
        };
        Err(Error {
            refusal,
            spent: true,
            stored: false,
        })
    }

    /// AR13's bytes.
    async fn prompt(&self, address: &str) -> Result<Vec<u8>, Refusal> {
        let bytes = self.prompts.fetch(address).await.map_err(unavailable)?;
        if bytes.len() > MAX_PROMPT_BYTES {
            return Err(Refusal::PromptTooLarge);
        }
        let actual = hex::encode(Sha256::digest(&bytes));
        if !digest_of(address).is_some_and(|named| named.eq_ignore_ascii_case(&actual)) {
            return Err(Refusal::PromptMismatch);
        }
        Ok(bytes)
    }

    /// Everything that happens under the claim.
    async fn work(
        &self,
        intent: &Intent,
        before: &Snapshot,
        prompt: Vec<u8>,
        now: u64,
    ) -> Result<Proposal, Refusal> {
        let task = Task {
            intent_id: intent.id.clone(),
            board: before.card.board.clone(),
            card_d: before.card.d_tag.clone(),
            title: before.card.title.clone(),
            description: before.card.description.clone(),
            instructions: intent.signed.instructions.clone(),
            prompt,
        };
        let done = self
            .worker
            .run(&task)
            .await
            .map_err(|failed| Refusal::WorkerFailed(cut(failed.0)))?;
        if !is_result_reference(&done.result) || !is_run_reference(&done.run) {
            return Err(Refusal::BadResult);
        }

        // AR18: everything that could have changed is read again.
        checks::gates_enforce(&self.forum).await?;
        checks::targets(intent, &self.agent, &self.signer.public_key())?;
        let after = checks::inspect(&self.forum, intent, &self.agent).await?;
        if after.board_id != before.board_id {
            return Err(Refusal::BoardChanged);
        }
        self.sign(&after, &done, now).await
    }

    /// The one signature (AR22).
    async fn sign(
        &self,
        snapshot: &Snapshot,
        done: &WorkResult,
        now: u64,
    ) -> Result<Proposal, Refusal> {
        let bridge = Bridge::new(
            &self.signer,
            self.agent.clone(),
            now,
            vec![
                vec![RESULT_TAG.to_owned(), done.result.clone()],
                vec![RUN_TAG.to_owned(), done.run.clone()],
                vec![CARD_VERSION_TAG.to_owned(), snapshot.card.id.clone()],
            ],
        );
        let note = format!(
            "SIMULATION. Result: {}. Run record: {}",
            done.result, done.run
        );
        let request = create_card_approval_request_signer(
            &bridge,
            &snapshot.card,
            &snapshot.approval_column,
            &note,
        )
        .await
        .map_err(|error| {
            Refusal::SignerRefused(cut(bridge.refusal().unwrap_or_else(|| error.to_string())))
        })?;
        Ok(Proposal { request })
    }
}

/// The first [`MAX_REASON_CHARS`] characters of `reason`.
fn cut(mut reason: String) -> String {
    if let Some((end, _)) = reason.char_indices().nth(MAX_REASON_CHARS) {
        reason.truncate(end);
    }
    reason
}

/// A stored request that is not handed out.
fn withheld(refusal: Refusal) -> Error {
    Error {
        refusal,
        spent: true,
        stored: true,
    }
}
