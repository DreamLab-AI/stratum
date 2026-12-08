//! The asking node's side of a federated memory request (Step 4e).
//!
//! A member asks their own node to carry a request to a peer
//! (`POST /api/v1/memory/remote`, `api/memory.rs`); the node queues it and
//! keeps a `pending` row under the rumor ID. The answer arrives as a rumor
//! of [`MEMORY_ANSWER_KIND`] whose `e` tag names the request. It is stored
//! only if it names a pending request sent to the node that answered, and
//! only within [`MEMORY_REMOTE_PENDING_SECS`] of the request; anything else
//! is dropped and counted (MG29, MG30).

use std::sync::atomic::Ordering;

use stratum_node_core::{
    DidNostr, MemoryAnswer, UnixTime, MEMORY_ANSWER_KIND, MEMORY_REMOTE_PENDING_SECS,
};

use crate::server::App;

/// The request rumor an answer names: its first `e` tag, if that is 64
/// lowercase hexadecimal digits.
pub(crate) fn answered_rumor(tags: &[Vec<String>]) -> Option<&str> {
    let value = tags
        .iter()
        .find(|tag| tag.first().map(String::as_str) == Some("e"))?
        .get(1)?;
    let is_id = value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    is_id.then_some(value.as_str())
}

/// Stores an inbound answer against the pending request it names, or
/// drops it. Returns whether it was stored.
pub(crate) fn accept_answer(
    app: &App,
    sender: DidNostr,
    tags: &[Vec<String>],
    content: &str,
    now: UnixTime,
) -> bool {
    let stored = answered_rumor(tags)
        .filter(|_| serde_json::from_str::<MemoryAnswer>(content).is_ok())
        .is_some_and(|rumor| {
            // Taken while fewer than the pending window's seconds have
            // passed, as the status route reads it: at the window's end
            // the request is already `expired`.
            let pending_since = UnixTime::from_secs(
                now.as_secs()
                    .saturating_sub(MEMORY_REMOTE_PENDING_SECS.saturating_sub(1)),
            );
            app.core()
                .store
                .record_memory_remote_answer(rumor, sender, content, pending_since, now)
                .unwrap_or_else(|err| {
                    tracing::warn!(error = %err, "memory answer not stored");
                    false
                })
        });
    if stored {
        tracing::info!(peer = %sender, "memory answer stored for the member who asked");
    } else {
        let dropped = app.memory.answers_dropped.fetch_add(1, Ordering::Relaxed) + 1;
        tracing::info!(
            peer = %sender,
            kind = MEMORY_ANSWER_KIND,
            dropped,
            "memory answer names no pending request from this peer; dropped"
        );
    }
    stored
}

#[cfg(test)]
mod tests {
    use super::answered_rumor;

    fn tags(pairs: &[(&str, &str)]) -> Vec<Vec<String>> {
        pairs
            .iter()
            .map(|(name, value)| vec![(*name).to_owned(), (*value).to_owned()])
            .collect()
    }

    #[test]
    fn the_answered_rumor_is_the_first_e_tag_when_it_is_a_rumor_id() {
        let id = "ab".repeat(32);
        assert_eq!(
            answered_rumor(&tags(&[("p", "x"), ("e", &id)])),
            Some(id.as_str())
        );
        assert_eq!(answered_rumor(&tags(&[("p", "x")])), None, "no e tag");
        assert_eq!(answered_rumor(&tags(&[("e", &"AB".repeat(32))])), None);
        assert_eq!(answered_rumor(&tags(&[("e", &"ab".repeat(31))])), None);
        assert_eq!(answered_rumor(&[vec!["e".to_owned()]]), None, "no value");
    }
}
