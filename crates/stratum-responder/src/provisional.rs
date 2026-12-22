//! **Provisional.** The four tags forum ADR-2035 defines, and `card_version`
//! which the Stratum contract adds, none of which `nostr-bbs-core` has yet.
//!
//! The kit has no builder for an agent column's intent either. It is a
//! kind-38000 event with one each of `p`, `actor`, `a`, `board`, `card_d`,
//! `card_version` and `prompt`, the board's `zone`, and as content a JSON
//! object with `"type": "kanban_card_task"`, a string `instructions` and no
//! other field.
//!
//! Delete this module when the kit carries them; nothing outside Stratum may
//! rely on these shapes until it does.

/// On a board: `["agent_col", <col-id>, <agent-pubkey>, <prompt-ref>]`.
pub const AGENT_COL_TAG: &str = "agent_col";
/// On an intent: `["prompt", <prompt-ref>]`.
pub const PROMPT_TAG: &str = "prompt";
/// On a request: `["result", <https url>#sha256=<64 lower-case hex>]`.
pub const RESULT_TAG: &str = "result";
/// On a request: `["run", <https url>]`.
pub const RUN_TAG: &str = "run";
/// On an intent: `["card_version", <event id of the version dispatched>]`.
/// On a request: the same, naming the version worked from.
pub const CARD_VERSION_TAG: &str = "card_version";
