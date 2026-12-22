//! Whether a tool call cites a signed decision for exactly that call.
//!
//! A decision is a pair of forum events: a kind-31402 action request that
//! carries the digest of one call, and a kind-31403 response that approves
//! that request. Their ids, signatures and outcome are read by
//! `nostr-bbs-core`, the forum's own crate; nothing here is cryptography.
//!
//! # The binding is provisional and private to Stratum
//!
//! No forum document says how a request names a tool call. Until one does,
//! the request's content holds `fields.stratum_call_digest`: the lower-case
//! hex SHA-256 of the canonical JSON (keys sorted, no white space, as
//! `nostr_bbs_core::governance::canonical_json_string` writes it) of
//!
//! ```json
//! {"arguments": …, "member": "<64 hex>", "route": "…", "tool": "…", "v": 1}
//! ```
//!
//! where `arguments` is `null` for a call that has none. The call cites the
//! pair in `params._meta` under [`CITATION_KEY`], as
//! `{"request": <event>, "response": <event>}`. Nothing outside Stratum may
//! rely on either shape, and both may change without notice.

use std::fs;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nostr_bbs_core::event::{verify_event_strict, NostrEvent};
use nostr_bbs_core::governance::broker::DecisionOutcome;
use nostr_bbs_core::governance::{
    canonical_json_string, validate_governance_event, KIND_ACTION_REQUEST, KIND_ACTION_RESPONSE,
};
use nostr_bbs_core::kanban::decision_request_link;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use crate::config::ToolDecisions;
use crate::ledger::LedgerError;

/// Where a `tools/call` cites its decision, inside `params._meta`.
pub(crate) const CITATION_KEY: &str = "stratum/decision";
/// Where a kind-31402 request's `fields` hold the digest of the call.
const DIGEST_FIELD: &str = "stratum_call_digest";
/// How far ahead of the gateway's clock an approval may be dated.
const MAX_SKEW_SECS: u64 = 60;

/// One tool call, as a decision is about it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Call<'a> {
    pub(crate) member: &'a str,
    pub(crate) route: &'a str,
    pub(crate) tool: &'a str,
    pub(crate) arguments: &'a Value,
}

impl Call<'_> {
    /// The digest a decision for this call must carry.
    pub(crate) fn digest(&self) -> String {
        let call = json!({
            "arguments": self.arguments,
            "member": self.member,
            "route": self.route,
            "tool": self.tool,
            "v": 1,
        });
        hex::encode(Sha256::digest(canonical_json_string(&call).as_bytes()))
    }
}

/// The two events a call cites.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Citation {
    request: NostrEvent,
    response: NostrEvent,
}

/// A decision that approves one call. It is spent by [`Spent::spend`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decision {
    /// The id of the kind-31402 request, which is what may be used once.
    pub(crate) request: String,
    /// The id of the kind-31403 response.
    pub(crate) response: String,
}

/// Checks that `cited` approves the call of `member` whose digest is
/// `digest`, at `now` in Unix seconds. The member must have signed the
/// request and somebody else the approval. `Err` is the reason, for the log and the caller.
pub(crate) fn verify(
    cited: &str,
    digest: &str,
    member: &str,
    rules: &ToolDecisions,
    now: i64,
) -> Result<Decision, &'static str> {
    let Ok(Citation { request, response }) = serde_json::from_str(cited) else {
        return Err("malformed");
    };
    if request.kind != KIND_ACTION_REQUEST
        || response.kind != KIND_ACTION_RESPONSE
        || validate_governance_event(&request).is_err()
        || validate_governance_event(&response).is_err()
    {
        return Err("wrong_kind");
    }
    if verify_event_strict(&request).is_err() || verify_event_strict(&response).is_err() {
        return Err("bad_signature");
    }
    if decision_request_link(&response) != Some(request.id.as_str()) {
        return Err("other_request");
    }
    if !rules.approvers.contains(&response.pubkey) {
        return Err("not_an_approver");
    }
    // Hex reads the same in either case, so the comparison must too.
    if response.pubkey.eq_ignore_ascii_case(member)
        || response.pubkey.eq_ignore_ascii_case(&request.pubkey)
    {
        return Err("self_approved");
    }
    // Else any throw-away key could ask, and the request would show nothing
    // of who did.
    if !request.pubkey.eq_ignore_ascii_case(member) {
        return Err("not_the_members_request");
    }
    if DecisionOutcome::from_response_content(&response.content) != Some(DecisionOutcome::Approve) {
        return Err("not_approved");
    }
    let now = u64::try_from(now).unwrap_or(0);
    if response.created_at > now.saturating_add(MAX_SKEW_SECS)
        || response.created_at.saturating_add(rules.max_age_secs) < now
    {
        return Err("out_of_date");
    }
    let named = serde_json::from_str::<Value>(&request.content).ok();
    if named
        .as_ref()
        .and_then(|content| content["fields"][DIGEST_FIELD].as_str())
        != Some(digest)
    {
        return Err("other_call");
    }
    Ok(Decision {
        request: request.id,
        response: response.id,
    })
}

/// The decisions already used, in `<state_dir>/decisions.sqlite`. It is a
/// file of its own, opened only in enforce mode, so a gateway that reports
/// writes nothing new and an older build finds its usage database as it was.
#[derive(Debug)]
pub(crate) struct Spent {
    connection: Mutex<Connection>,
}

impl Spent {
    pub(crate) fn open(path: &Path) -> Result<Self, LedgerError> {
        // Created private before `SQLite` opens it, like the usage database.
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)
            .map_err(|source| LedgerError::Io {
                path: path.to_owned(),
                source,
            })?;
        let database = |error: rusqlite::Error| LedgerError::Database {
            path: PathBuf::from(path),
            reason: error.to_string(),
        };
        let connection = Connection::open(path).map_err(database)?;
        connection
            .execute_batch(
                "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;
                 CREATE TABLE IF NOT EXISTS spent (
                     request TEXT NOT NULL PRIMARY KEY,
                     response TEXT NOT NULL,
                     call_digest TEXT NOT NULL,
                     used_at INTEGER NOT NULL
                 ) WITHOUT ROWID;",
            )
            .map_err(database)?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    /// Records that `decision` is used, durably, before the call is sent.
    /// `Ok(false)` means it was used before. This blocks on the disk.
    pub(crate) fn spend(
        &self,
        decision: &Decision,
        digest: &str,
        now: i64,
    ) -> Result<bool, rusqlite::Error> {
        let connection = self
            .connection
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let added = connection.execute(
            "INSERT OR IGNORE INTO spent (request, response, call_digest, used_at)
             VALUES (?1, ?2, ?3, ?4)",
            (&decision.request, &decision.response, digest, now),
        )?;
        Ok(added == 1)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Call, Decision, Spent};

    /// The provisional format, fixed by a value worked out apart from this
    /// code: `printf '%s' '<canonical JSON>' | sha256sum`.
    #[test]
    fn g57_the_digest_is_of_the_canonical_call() {
        let arguments = json!({"b": [1, {"z": null, "a": "x"}], "a": true});
        let call = Call {
            member: "ab",
            route: "r",
            tool: "t",
            arguments: &arguments,
        };
        assert_eq!(
            call.digest(),
            "099cb610204a3fa7b3377699d5666e9816a29bb98d545461d8c760ab31349b08"
        );
        for other in [
            Call {
                member: "ac",
                ..call
            },
            Call { route: "s", ..call },
            Call { tool: "u", ..call },
            Call {
                arguments: &json!({"b": [1, {"z": null, "a": "x"}], "a": 1}),
                ..call
            },
        ] {
            assert_ne!(other.digest(), call.digest(), "{other:?}");
        }
    }

    #[test]
    fn g57_a_decision_stays_spent_when_the_file_is_opened_again() {
        let dir = tempfile::tempdir().expect("scratch");
        let path = dir.path().join("decisions.sqlite");
        let decision = Decision {
            request: "r".to_owned(),
            response: "a".to_owned(),
        };
        let spent = Spent::open(&path).expect("open");
        assert!(spent.spend(&decision, "d", 1).expect("spend"));
        assert!(!spent.spend(&decision, "d", 2).expect("spend again"));
        drop(spent);
        let spent = Spent::open(&path).expect("open again");
        let another_answer = Decision {
            response: "b".to_owned(),
            ..decision
        };
        assert!(
            !spent.spend(&another_answer, "d", 3).expect("spend"),
            "a second approval of the same request is not a second use"
        );
    }
}
