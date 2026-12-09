//! The pure logic of the Stratum web front page.
//!
//! Nothing here touches a browser. The crate decides what the page does:
//! which screen a fragment names ([`Route`]), what each request is and what
//! exactly is signed for it ([`Request`], [`EventTemplate`]), whether the
//! event a NIP-07 extension returned may be sent ([`authorise`]), what each
//! answer means ([`Listing`], [`CardState`], [`Refusal`]) and how the page's
//! state changes ([`Model`], [`Msg`], [`update`]). The view layer,
//! `stratum-web`, performs the [`Effect`]s and draws the [`Model`].
//!
//! The current time and every random byte are passed in ([`Env`]), so each
//! decision can be tested natively. Identifiers, pod paths, the profile card
//! and the signed-event verifier are `stratum-node-core`'s, so the page and
//! the node share one definition of each.

// One consumer, `stratum-web`, draws every state and performs every effect.
// Its matches are exhaustive on purpose, so that a new state cannot be added
// here without the view failing to compile.
#![expect(
    clippy::exhaustive_enums,
    reason = "the view layer must handle every variant; a wildcard arm there would hide a new one"
)]

mod api;
mod failure;
mod files;
mod format;
mod join;
mod listing;
mod profile;
mod route;
mod sign;
mod state;
mod tenant;

pub use api::{Auth, Body, Method, Precondition, ReadAs, Request, ACCEPT_ANY, JSON, LD_JSON};
pub use failure::{describe, Failure, Intent, Refusal};
pub use files::{
    chunk_ranges, content_type_for, folder_target, preview_for, suggest_name, upload_target,
    NameProblem, PreviewKind, HASH_CHUNK_BYTES, MAX_DOWNLOAD_BYTES, MAX_PREVIEW_IMAGE_BYTES,
    MAX_PREVIEW_TEXT_BYTES, MAX_UPLOAD_BYTES,
};
pub use format::{bytes, installation_schedule, schedule, short_key, utc};
pub use join::{
    check_notice, check_operation, parse_invitation, parse_operation, InvitationProblem, Notice,
    NoticeProblem, Operation, OperationProblem,
};
pub use listing::{Entry, EntryKind, Listing};
pub use profile::{assess_acl, assess_card, public_card_url, AclState, CardProblem, CardState};
pub use route::Route;
pub use sign::{
    authorise, Authorised, EventTemplate, SignRequest, SignedEventProblem, NONCE_BYTES,
};
pub use state::{
    attach_command, update, Apps, Banner, BannerKind, CardStep, Effect, Env, Field,
    InstallationDetail, Join, JoinStage, KeyRefusal, Load, Model, Msg, Pod, Preview, Profile,
    Purpose, Reply, Session, Tag, Upload, UploadStage,
};
pub use tenant::{
    parse_catalogue, parse_installation, parse_installations, parse_jobs, parse_run,
    parse_withdraw, ParseAnswerError,
};
