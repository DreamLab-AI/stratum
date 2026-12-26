//! The kit's `Signer`, over [`ProposalSigner`], so that the request is built
//! by the kit's own builder (AR20, AR21, AR22).

use std::sync::Mutex;
use std::sync::PoisonError;

use async_trait::async_trait;
use nostr_bbs_core::event::{
    verify_event_strict, NostrEvent, UnsignedEvent, MAX_CREATED_AT_DRIFT_SECS,
};
use nostr_bbs_core::governance::KIND_ACTION_REQUEST;
use nostr_bbs_core::{Signer, SignerError};

use crate::traits::ProposalSigner;

pub(crate) struct Bridge<'a, S> {
    signer: &'a S,
    public_key: String,
    /// The injected clock.
    now: u64,
    /// Tags the kit's request builder does not write yet.
    tags: Vec<Vec<String>>,
    /// The kit turns a signer's error into a string; the reason is kept here.
    refusal: Mutex<Option<String>>,
}

impl<'a, S: ProposalSigner> Bridge<'a, S> {
    pub(crate) fn new(signer: &'a S, public_key: String, now: u64, tags: Vec<Vec<String>>) -> Self {
        Self {
            signer,
            public_key,
            now,
            tags,
            refusal: Mutex::new(None),
        }
    }

    /// Why the last signature was refused.
    pub(crate) fn refusal(&self) -> Option<String> {
        self.refusal
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn refuse(&self, reason: String) -> SignerError {
        *self.refusal.lock().unwrap_or_else(PoisonError::into_inner) = Some(reason.clone());
        SignerError::Backend(reason)
    }
}

/// What is wrong with a signer's answer, or `None` when it is the event asked
/// for.
fn fault(asked: &UnsignedEvent, signed: &NostrEvent) -> Option<&'static str> {
    if signed.kind != asked.kind {
        Some("the answer is of another kind")
    } else if signed.tags != asked.tags {
        Some("the answer has other tags")
    } else if signed.content != asked.content {
        Some("the answer has other content")
    } else if signed.pubkey != asked.pubkey {
        Some("the answer is by another author")
    } else if verify_event_strict(signed).is_err() {
        Some("the answer does not verify")
    } else if signed.created_at < asked.created_at {
        Some("the answer is dated earlier than asked")
    } else if signed.created_at > asked.created_at.saturating_add(MAX_CREATED_AT_DRIFT_SECS) {
        Some("the answer is dated more than seven days ahead")
    } else {
        None
    }
}

#[async_trait(?Send)]
impl<S: ProposalSigner> Signer for Bridge<'_, S> {
    fn public_key(&self) -> &str {
        &self.public_key
    }

    async fn sign_event(&self, mut unsigned: UnsignedEvent) -> Result<NostrEvent, SignerError> {
        if unsigned.kind != KIND_ACTION_REQUEST {
            let kind = unsigned.kind;
            return Err(self.refuse(format!("kind {kind} is not one the responder signs")));
        }
        unsigned.created_at = self.now;
        unsigned.tags.extend(self.tags.iter().cloned());
        let asked = unsigned.clone();
        let signed = self
            .signer
            .sign(unsigned)
            .await
            .map_err(|refused| self.refuse(refused.reason))?;
        match fault(&asked, &signed) {
            Some(fault) => Err(self.refuse(fault.to_owned())),
            None => Ok(signed),
        }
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

    fn raw_key_bytes(&self) -> Option<[u8; 32]> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::traits::SignRefusal;

    #[derive(Default)]
    struct Counting(AtomicUsize);

    #[expect(clippy::unused_async_trait_impl, reason = "a synthetic signer")]
    impl ProposalSigner for Counting {
        fn public_key(&self) -> String {
            "ab".repeat(32)
        }

        async fn sign(&self, _: UnsignedEvent) -> Result<NostrEvent, SignRefusal> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(SignRefusal {
                reason: "asked".to_owned(),
            })
        }
    }

    #[tokio::test]
    async fn ar21_no_other_kind_reaches_the_signer() {
        let signer = Counting::default();
        let bridge = Bridge::new(&signer, signer.public_key(), 1, Vec::new());
        let unsigned = |kind| UnsignedEvent {
            pubkey: signer.public_key(),
            created_at: 0,
            kind,
            tags: Vec::new(),
            content: String::new(),
        };
        for kind in [0, 1, 5, 30301, 30302, 31400, 31401, 31403, 31404, 38000] {
            assert!(bridge.sign_event(unsigned(kind)).await.is_err(), "{kind}");
            assert_eq!(signer.0.load(Ordering::SeqCst), 0, "{kind} reached it");
        }
        assert!(bridge
            .sign_event(unsigned(KIND_ACTION_REQUEST))
            .await
            .is_err());
        assert_eq!(signer.0.load(Ordering::SeqCst), 1, "the request is asked");
    }

    #[tokio::test]
    async fn ar21_the_bridge_neither_encrypts_nor_gives_a_key() {
        let signer = Counting::default();
        let bridge = Bridge::new(&signer, signer.public_key(), 1, Vec::new());
        assert!(matches!(
            bridge.nip44_encrypt("a", "b").await,
            Err(SignerError::Unavailable)
        ));
        assert!(matches!(
            bridge.nip44_decrypt("a", "b").await,
            Err(SignerError::Unavailable)
        ));
        assert!(matches!(
            bridge.nip04_encrypt("a", "b").await,
            Err(SignerError::Unavailable)
        ));
        assert!(matches!(
            bridge.nip04_decrypt("a", "b").await,
            Err(SignerError::Unavailable)
        ));
        assert_eq!(bridge.raw_key_bytes(), None);
    }
}
