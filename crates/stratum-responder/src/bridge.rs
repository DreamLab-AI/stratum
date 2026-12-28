//! The kit's `Signer`, over [`ProposalSigner`], so that the request is built
//! by the kit's own builder (AR20, AR21, AR22).
//!
//! The bridge adds nothing to what the kit built. It sets the date, and it
//! lets the signer see one thing only: a kind-31402 that the kit's own reader
//! takes as a result request and whose readable text carries the simulation
//! note.

use std::sync::Mutex;
use std::sync::PoisonError;

use async_trait::async_trait;
use nostr_bbs_core::event::{
    verify_event_strict, NostrEvent, UnsignedEvent, MAX_CREATED_AT_DRIFT_SECS,
};
use nostr_bbs_core::governance::KIND_ACTION_REQUEST;
use nostr_bbs_core::{check_request_form, read_card_result, Signer, SignerError};
use serde_json::Value;

use crate::traits::ProposalSigner;

pub(crate) struct Bridge<'a, S> {
    signer: &'a S,
    public_key: String,
    /// The injected clock.
    now: u64,
    /// The note every request must show its approver (AR22).
    note: &'static str,
    /// The kit turns a signer's error into a string; the reason is kept here.
    refusal: Mutex<Option<String>>,
}

impl<'a, S: ProposalSigner> Bridge<'a, S> {
    pub(crate) fn new(signer: &'a S, public_key: String, now: u64, note: &'static str) -> Self {
        Self {
            signer,
            public_key,
            now,
            note,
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

/// What the bridge says of a request it does not let through.
pub(crate) const NOT_LABELLED: &str =
    "the request is not a result request with the simulation note";

/// Whether `request` is a kind-31402 result request as the kit reads one,
/// with `note` closing the first line of its readable text. A title, a card
/// id and a column hold no line break (AR25), so `note` followed by the
/// result line can stand nowhere else.
///
/// The kit's readers judge the kind, the tags and the content. They do not
/// look at the id or the signature, and neither does this.
pub(crate) fn is_labelled_result(request: &NostrEvent, note: &str) -> bool {
    let labelled = serde_json::from_str::<Value>(&request.content).is_ok_and(|content| {
        content["reasoning"]
            .as_str()
            .is_some_and(|text| text.contains(&format!(" \u{2014} {note}\nResult: ")))
    });
    request.kind == KIND_ACTION_REQUEST
        && labelled
        && check_request_form(request).is_ok()
        && matches!(read_card_result(request), Ok(Some(_)))
}

/// `unsigned` as the event it would be, for the kit's readers.
fn draft(unsigned: &UnsignedEvent) -> NostrEvent {
    NostrEvent {
        id: String::new(),
        pubkey: unsigned.pubkey.clone(),
        created_at: unsigned.created_at,
        kind: unsigned.kind,
        tags: unsigned.tags.clone(),
        content: unsigned.content.clone(),
        sig: String::new(),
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
        if !is_labelled_result(&draft(&unsigned), self.note) {
            return Err(self.refuse(NOT_LABELLED.to_owned()));
        }
        unsigned.created_at = self.now;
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

    use nostr_bbs_core::{
        create_card_approval_request_signer, create_card_result_approval_request_signer,
        KanbanCard, KanbanError, PinnedRef, RunRef,
    };

    use super::*;
    use crate::traits::SignRefusal;

    const NOTE: &str = "SIMULATION: a test";

    /// A change to a request before the bridge is asked.
    type Edit = Box<dyn Fn(&mut UnsignedEvent)>;

    /// Counts what it is asked, keeps the last of it, and signs nothing.
    #[derive(Default)]
    struct Counting(AtomicUsize, Mutex<Option<UnsignedEvent>>);

    #[expect(clippy::unused_async_trait_impl, reason = "a synthetic signer")]
    impl ProposalSigner for Counting {
        fn public_key(&self) -> String {
            "ab".repeat(32)
        }

        async fn sign(&self, unsigned: UnsignedEvent) -> Result<NostrEvent, SignRefusal> {
            self.0.fetch_add(1, Ordering::SeqCst);
            *self.1.lock().expect("the last asked") = Some(unsigned);
            Err(SignRefusal {
                reason: "asked".to_owned(),
            })
        }
    }

    /// A card version. The builders read its tags and content only, so it
    /// needs no key.
    fn card() -> NostrEvent {
        let author = "cd".repeat(32);
        let tags = [
            ["d", "card"],
            ["a", &format!("30301:{author}:board")],
            ["title", "Fix the gate"],
            ["s", "agent"],
        ];
        NostrEvent {
            id: "ef".repeat(32),
            pubkey: author,
            created_at: 1,
            kind: 30302,
            tags: tags.iter().map(|t| t.map(String::from).to_vec()).collect(),
            content: "Details".to_owned(),
            sig: String::new(),
        }
    }

    /// The kit's result request for [`card`] with `note`, asked of `bridge`.
    async fn ask(bridge: &Bridge<'_, Counting>, note: &str) -> Result<NostrEvent, KanbanError> {
        let result = format!("https://pod.example/r#sha256={}", "ab".repeat(32));
        create_card_result_approval_request_signer(
            bridge,
            &card(),
            "review",
            &PinnedRef::parse(&result).expect("a result"),
            &RunRef::parse("https://pod.example/run").expect("a run"),
            note,
        )
        .await
    }

    #[tokio::test]
    async fn ar21_no_other_kind_reaches_the_signer() {
        let signer = Counting::default();
        let bridge = Bridge::new(&signer, signer.public_key(), 1, NOTE);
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
        assert!(ask(&bridge, NOTE).await.is_err());
        assert_eq!(signer.0.load(Ordering::SeqCst), 1, "the request is asked");
        assert_eq!(bridge.refusal().as_deref(), Some("asked"));
    }

    #[tokio::test]
    async fn ar22_only_a_labelled_result_request_reaches_the_signer() {
        let signer = Counting::default();
        let bridge = Bridge::new(&signer, signer.public_key(), 1, NOTE);
        let refused = NOT_LABELLED;

        // A kind-31402 that is no request at all.
        let empty = UnsignedEvent {
            pubkey: signer.public_key(),
            created_at: 0,
            kind: KIND_ACTION_REQUEST,
            tags: Vec::new(),
            content: String::new(),
        };
        assert!(bridge.sign_event(empty).await.is_err());
        assert_eq!(bridge.refusal().as_deref(), Some(refused), "empty");

        // The kit's request without a result, although it shows the note.
        let card = KanbanCard::from_event(&card()).expect("a card");
        let plain = create_card_approval_request_signer(&bridge, &card, "review", NOTE).await;
        assert!(plain.is_err());
        assert_eq!(bridge.refusal().as_deref(), Some(refused), "no result");

        // A result request with no note, with another, and with the note
        // somewhere other than the end of its first line.
        for note in ["", "A live run", "SIMULATION: a test, they say"] {
            assert!(ask(&bridge, note).await.is_err(), "{note:?}");
            assert_eq!(bridge.refusal().as_deref(), Some(refused), "{note:?}");
        }
        assert_eq!(signer.0.load(Ordering::SeqCst), 0, "one reached the signer");
    }

    /// The reader's half alone: each of these shows the note at the end of
    /// its first line and has a request's form, and the kit's reader takes
    /// none of them as a result request.
    #[tokio::test]
    async fn ar22_the_note_alone_does_not_reach_the_signer() {
        let signer = Counting::default();
        let bridge = Bridge::new(&signer, signer.public_key(), 1, NOTE);
        assert!(
            ask(&bridge, NOTE).await.is_err(),
            "the signer signs nothing"
        );
        let asked = signer.1.lock().expect("asked").take().expect("the request");
        assert_eq!(signer.0.load(Ordering::SeqCst), 1, "the request is asked");

        let without = |name: &'static str| {
            move |unsigned: &mut UnsignedEvent| unsigned.tags.retain(|tag| tag[0] != name)
        };
        let field = |name: &'static str, value: Option<&'static str>| {
            move |unsigned: &mut UnsignedEvent| {
                let mut content: Value = serde_json::from_str(&unsigned.content).expect("json");
                match value {
                    Some(value) => content["fields"][name] = value.into(),
                    None => {
                        content["fields"]
                            .as_object_mut()
                            .expect("fields")
                            .remove(name);
                    }
                }
                unsigned.content = content.to_string();
            }
        };
        let other_run = |unsigned: &mut UnsignedEvent| {
            for tag in unsigned.tags.iter_mut().filter(|tag| tag[0] == "run") {
                tag[1].push_str("/other");
            }
        };
        let cases: [(&str, Edit); 8] = [
            ("no result tag", Box::new(without("result"))),
            ("no run tag", Box::new(without("run"))),
            ("no card version tag", Box::new(without("card_version"))),
            ("a run tag that is not the text's", Box::new(other_run)),
            ("no result field", Box::new(field("result", None))),
            ("no run field", Box::new(field("run", None))),
            (
                "another result field",
                Box::new(field("result", Some("https://pod.example/other"))),
            ),
            (
                "no card version field",
                Box::new(field("card_version", None)),
            ),
        ];
        for (case, edit) in cases {
            let mut unsigned = asked.clone();
            edit(&mut unsigned);
            let text: Value = serde_json::from_str(&unsigned.content).expect("json");
            let text = text["reasoning"].as_str().expect("the text");
            assert!(
                text.contains(&format!(" \u{2014} {NOTE}\nResult: ")),
                "{case}: the note"
            );
            assert!(
                check_request_form(&draft(&unsigned)).is_ok(),
                "{case}: form"
            );
            assert!(bridge.sign_event(unsigned).await.is_err(), "{case}");
            assert_eq!(bridge.refusal().as_deref(), Some(NOT_LABELLED), "{case}");
        }
        assert_eq!(signer.0.load(Ordering::SeqCst), 1, "one reached the signer");
    }

    #[tokio::test]
    async fn ar21_the_bridge_neither_encrypts_nor_gives_a_key() {
        let signer = Counting::default();
        let bridge = Bridge::new(&signer, signer.public_key(), 1, NOTE);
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
