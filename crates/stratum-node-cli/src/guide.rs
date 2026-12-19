//! `stratum guide`: guided setup. A model in the operator's own harness
//! reads a description of the configuration and writes a proposal; the
//! client checks the proposal as untrusted input, has the node dry-run it,
//! and writes a plan bound to the configuration it was checked against;
//! the operator applies the plan.
//!
//! Nothing here starts a model or reaches anything but the node's loopback
//! API. Validation is the node's own preview, the function its apply runs;
//! the checks in this file only narrow what a proposal may ask for.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value as Json};
use stratum_node_config::{
    schema, Change, ConfigDocument, FieldDescriptor, Value, ValueType, SCHEMA_VERSION,
};
use stratum_node_core::{DidNostr, NostrSecretKey, Sha256Digest};

use crate::client::Client;
use crate::error::CliError;
use crate::exit;
use crate::output::{is_unprintable, sanitize};
use crate::private_file::{self, ModePolicy, PrivateFileError};
use crate::redact::REDACTED;
use crate::session::{
    invalid_preview, operation_id, preview_lines, readyz, request_preview, to_body, Confirmation,
    Session, APPLY, CONFIG,
};
use crate::wire::{ApplyRequest, ApplyResponse, ConfigResponse, PreviewResponse};

/// The largest proposal or plan file `stratum guide` reads, in bytes.
///
/// A proposal that sets every guided field is under 2 KiB, so 64 KiB leaves
/// room for any layout a model writes while keeping a runaway file from
/// being parsed at all.
pub const MAX_PROPOSAL_BYTES: usize = 64 * 1024;

/// The `stratum_description` version `guide describe` writes.
const DESCRIPTION_VERSION: u32 = 1;
/// The `stratum_proposal` version `guide check` reads.
const PROPOSAL_VERSION: u64 = 1;
/// The `stratum_plan` version `guide check` writes and `guide apply` reads.
const PLAN_VERSION: u32 = 1;

/// The longest piece of a proposal's own text (a member name, a path)
/// repeated in a problem line, in characters.
const QUOTE_LIMIT: usize = 80;

/// The fields a plan may change, by path. A field in neither this list nor
/// [`RESERVED`] is reserved, so a field added to the schema stays out of a
/// plan's reach until it is placed here on purpose.
const GUIDED: &[&str] = &[
    "node.name",
    "membership.max_tenants",
    "membership.invitations_enabled",
    "membership.invitation_ttl_secs",
    "membership.steward_invitation_ttl_secs",
    "membership.removal_grace_days",
    "limits.max_body_bytes",
    "limits.max_outstanding_challenges",
    "limits.max_pod_body_bytes",
    "limits.admission_requests_per_minute",
    "limits.min_pod_free_bytes",
    "limits.pod_bytes_per_tenant",
    "limits.job_max_cpus",
    "limits.job_max_memory_bytes",
    "limits.job_max_pids",
    "limits.job_max_tmp_bytes",
    "limits.job_max_timeout_secs",
    "runner.max_concurrent_jobs",
    "limits.workspace_bytes_per_tenant",
    "limits.installations_per_tenant",
    "limits.job_min_interval_secs",
    "runner.max_concurrent_jobs_per_tenant",
];

/// The fields a plan may never change, each with the reason shown to the
/// operator and the model.
const RESERVED: &[(&str, &str)] = &[
    (
        "node.canonical_origin",
        "it is the origin every pod URL and signed request is bound to",
    ),
    (
        "membership.stewards",
        "it decides who besides the administrator may admit members",
    ),
    (
        "node.browser_origins",
        "it decides which other sites' pages may act in the browser with members' keys",
    ),
    (
        "node.session_browser_origins",
        "it decides which other sites' pages may attach to interactive member workspace sessions",
    ),
    (
        "listen.address",
        "it decides where the administrative API listens",
    ),
    (
        "storage.state_dir",
        "it decides where the node's store and keystore live",
    ),
    ("storage.backup_dir", "it decides where backups are written"),
    (
        "backup.age_recipients",
        "it decides who can decrypt a backup",
    ),
    ("secrets.pod_admin_key_ref", "it is a secret reference"),
    (
        "federation.egress_enabled",
        "it decides whether the node connects to other nodes",
    ),
    (
        "egress.external_enabled",
        "it decides whether members' jobs may reach anything outside the node",
    ),
    (
        "egress.lan_enabled",
        "it decides whether members' jobs may reach devices on the local network",
    ),
    (
        "egress.lan_cidrs",
        "it decides which networks members' jobs may reach on the local network",
    ),
    (
        "egress.actuation_enabled",
        "it decides whether an application that acts on something outside the node may be given egress",
    ),
    (
        "limits.egress_bytes_per_lease",
        "it decides how much a job may send outside the node in one run",
    ),
    (
        "limits.egress_bytes_per_tenant_day",
        "it decides how much a member's jobs may send outside the node in a day",
    ),
];

/// The reason a field with no entry in either table is reserved.
const UNCLASSIFIED: &str = "it has not been classified for guided setup";

/// What the model is told, at the head of the description.
const BRIEF: &str = "You are helping the operator of a Stratum pod node choose configuration \
    values. This document describes every configuration field, the node's current values of \
    the fields you may set and what you may propose. The current value of a reserved field is \
    withheld unless the operator chose to include it (`reserved_values`). Ask the operator what they want the node to do, then write a proposal \
    file in the format under `proposal_format`. You may set only fields marked `guided: true`. \
    Fields marked `guided: false` are reserved: explain what the operator might set and why, and \
    tell them the command under `commands.reserved`; never put them in a proposal. Never ask \
    for, repeat or write a key, a token, a password or any other secret value: no field you may \
    set takes one. Propose only the fields that should change. The operator checks your \
    proposal with the command under `commands.check`, which reports every problem and shows the \
    difference from the current configuration; nothing changes on the node until the operator \
    applies the resulting plan themselves.";

/// Options for [`Session::guide_describe`].
#[derive(Debug, Clone, Copy, Default)]
pub struct GuideDescribeOptions {
    /// Include the current value of reserved fields (`--include-reserved`):
    /// the public origin, the listen address, the state and backup
    /// directories, the backup recipients and the federation switch. Left
    /// out by default, because a model needs none of them to propose a
    /// field it may set, and they describe the host. A secret reference is
    /// never included.
    pub include_reserved: bool,
}

/// Options for [`Session::guide_check`].
#[derive(Debug, Clone, Default)]
pub struct GuideCheckOptions {
    /// The proposal file: `{"stratum_proposal": 1, "changes": [...]}`, at
    /// most [`MAX_PROPOSAL_BYTES`].
    pub proposal: PathBuf,
    /// Where to write the plan for a valid proposal (`--plan`); the file is
    /// created exclusively with mode `0600`. With `None` the proposal is
    /// checked and nothing is written.
    pub plan: Option<PathBuf>,
}

/// Options for [`Session::guide_apply`].
#[derive(Debug, Clone)]
pub struct GuideApplyOptions {
    /// The plan file `guide check` wrote. It must be owned by the user
    /// running `stratum` and grant no access to group or others, as `guide
    /// check` creates it.
    pub plan: PathBuf,
    /// The plan's SHA-256 as `guide check` printed it (`--plan-sha256`).
    /// When given, a plan with another SHA-256 is refused. Required with
    /// [`Confirmation::Assumed`], where nobody is asked: it is what ties
    /// the unattended apply to the plan the operator read.
    pub expect_sha256: Option<Sha256Digest>,
    /// Whether to ask before applying. Under [`Confirmation::Prompt`] the
    /// changes are written to standard error immediately before the
    /// question, in every output format.
    pub confirmation: Confirmation,
}

/// What a plan binds: the node, the configuration it was checked against,
/// the changes, and the configuration they produce.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanBody {
    stratum_plan: u32,
    node: DidNostr,
    base_revision: u64,
    base_sha256: Sha256Digest,
    changes: Vec<Change>,
    result_sha256: Sha256Digest,
}

impl PlanBody {
    /// The SHA-256 of the body's serialised form. The form is fixed by the
    /// field order above, so a plan parsed and serialised again gives the
    /// same bytes whatever whitespace the file had.
    fn digest(&self) -> Result<Sha256Digest, CliError> {
        to_body(self).map(|bytes| Sha256Digest::of(&bytes))
    }
}

/// A plan file: the body and its SHA-256.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanFile {
    plan: PlanBody,
    sha256: Sha256Digest,
}

/// The node's configuration as one `guide` command saw it.
struct Current {
    node: DidNostr,
    head: u64,
    text: String,
}

impl Current {
    fn sha256(&self) -> Sha256Digest {
        Sha256Digest::of(self.text.as_bytes())
    }
}

impl Session {
    /// `stratum guide describe`: prints what a model needs to propose
    /// configuration for this node: a brief, every schema field with its
    /// type, range, default, description, apply class and current value,
    /// which fields a plan may change, the constraints, and the proposal
    /// format with a JSON Schema. Signed; reads `/readyz` and the
    /// configuration and changes nothing.
    ///
    /// The description holds no secret value: a secret-reference field is
    /// reported only as set or unset, a current value with the shape of
    /// secret material is replaced by `<redacted>`, and the configuration
    /// text is left out. The current value of a reserved field is left out
    /// too unless [`GuideDescribeOptions::include_reserved`] is set. A
    /// current value that holds a control, format or separator character is
    /// given with those characters escaped and marked `escaped`.
    ///
    /// # Errors
    ///
    /// [`CliError::GuideRefused`] on an unconfigured node,
    /// [`CliError::Protocol`] when the node's configuration does not
    /// validate with this client's schema, and key, transport, protocol and
    /// server errors.
    pub fn guide_describe(&self, options: GuideDescribeOptions) -> Result<u8, CliError> {
        let key = self.key()?;
        let client = self.client()?;
        let current = current(&client, &key)?;
        let document = ConfigDocument::parse(&current.text).map_err(|_| {
            CliError::Protocol(
                "the node's configuration does not validate with this client's schema; the node \
                 and the client may be built on different versions"
                    .to_owned(),
            )
        })?;
        let fields: Vec<Json> = schema()
            .fields()
            .map(|field| describe_field(field, &document, options))
            .collect::<Result<_, _>>()?;
        let description = json!({
            "stratum_description": DESCRIPTION_VERSION,
            "brief": BRIEF,
            "node": current.node,
            "base_revision": current.head,
            "schema_version": SCHEMA_VERSION,
            "reserved_values": if options.include_reserved { "included" } else { "withheld" },
            "fields": fields,
            "constraints": constraints(),
            "proposal_format": {
                "example": {
                    "stratum_proposal": PROPOSAL_VERSION,
                    "changes": [
                        {"path": "membership.max_tenants", "value": 12},
                        {"path": "membership.invitations_enabled", "value": true},
                    ],
                },
                "json_schema": proposal_schema(),
            },
            "commands": {
                "check": "stratum guide check PROPOSAL.json",
                "plan": "stratum guide check PROPOSAL.json --plan PLAN.json",
                "apply": "stratum guide apply PLAN.json",
                "reserved": "stratum config apply --set PATH=VALUE",
            },
        });
        self.output().json(&description)?;
        self.show_description(&current, &fields)?;
        Ok(exit::OK)
    }

    /// `stratum guide check <proposal> [--plan <file>]`: checks a proposal
    /// as untrusted input, has the node dry-run it on its head revision,
    /// shows the difference, and writes a plan for a valid one. Signed;
    /// changes nothing on the node.
    ///
    /// The proposal is refused before anything is sent when it is not
    /// exactly `{"stratum_proposal": 1, "changes": [{"path", "value"}, …]}`,
    /// names a field that is unknown, reserved or given twice, gives a value
    /// of the wrong JSON type, or gives a string with the shape of secret
    /// material; every such problem is reported. The node's preview then
    /// validates the result exactly as an apply would.
    ///
    /// The plan records the node, the base revision, the SHA-256 of the
    /// base configuration text, the changes and the SHA-256 of the
    /// resulting text, and the SHA-256 of that record, which is printed.
    ///
    /// # Errors
    ///
    /// [`CliError::GuideRefused`] for a refused proposal or an unconfigured
    /// node, [`CliError::InvalidPreview`] when the node reports validation
    /// errors, [`CliError::File`] when the proposal cannot be read or the
    /// plan file exists, and key, transport, protocol and server errors.
    pub fn guide_check(&self, options: &GuideCheckOptions) -> Result<u8, CliError> {
        let bytes = read_input(&options.proposal, "proposal", ModePolicy::Any)?;
        let changes = read_proposal(&bytes).map_err(|details| CliError::GuideRefused {
            message: "the proposal is refused; nothing was sent to the node".to_owned(),
            details,
        })?;
        if let Some(plan) = &options.plan {
            // Refuse before the node is asked; the exclusive creation below
            // is what guarantees nothing is replaced.
            if fs::symlink_metadata(plan).is_ok() {
                return Err(CliError::File {
                    path: plan.clone(),
                    source: PrivateFileError::AlreadyExists,
                });
            }
        }
        let key = self.key()?;
        let client = self.client()?;
        let current = current(&client, &key)?;
        let (preview, raw) = dry_run(&client, &key, current.head, &changes)?;
        self.show_preview(&preview)?;
        let result_sha256 = Sha256Digest::of(preview.text.as_bytes());
        let mut report = json!({
            "node": current.node,
            "base_revision": current.head,
            "base_sha256": current.sha256(),
            "result_sha256": result_sha256,
            "diff": preview.diff,
            "changes": escaped(&raw["changes"]),
            "strictest_apply_class": raw["strictest_apply_class"],
            "errors": escaped(&raw["errors"]),
            "plan": null,
        });
        if !preview.errors.is_empty() {
            self.output().json(&report)?;
            return Err(invalid_preview(&preview));
        }
        if preview.changes.is_empty() {
            self.output().json(&report)?;
            self.output().line(
                "nothing to change: the proposal's values are already the node's; no plan was \
                 written",
            )?;
            return Ok(exit::OK);
        }
        let Some(plan_path) = &options.plan else {
            self.output().json(&report)?;
            self.output().line(
                "the proposal is valid; no plan was written (pass --plan FILE to write one)",
            )?;
            return Ok(exit::OK);
        };
        let body = PlanBody {
            stratum_plan: PLAN_VERSION,
            node: current.node,
            base_revision: current.head,
            base_sha256: current.sha256(),
            changes,
            result_sha256,
        };
        let file = PlanFile {
            sha256: body.digest()?,
            plan: body,
        };
        let mut text = serde_json::to_vec_pretty(&file)
            .map_err(|err| CliError::Local(format!("encoding the plan failed: {err}")))?;
        text.push(b'\n');
        private_file::create(plan_path, &text).map_err(|source| CliError::File {
            path: plan_path.clone(),
            source,
        })?;
        report["plan"] = json!({
            "file": plan_path.display().to_string(),
            "sha256": file.sha256,
        });
        self.output().json(&report)?;
        self.output()
            .line(&format!("plan written to {}", plan_path.display()))?;
        self.output()
            .line(&format!("plan sha256: {}", file.sha256))?;
        self.output().line(&format!(
            "to apply it: stratum guide apply {}",
            plan_path.display()
        ))?;
        Ok(exit::OK)
    }

    /// `stratum guide apply <plan> [--plan-sha256 <hex> --yes]`: applies a
    /// plan written by [`guide_check`](Self::guide_check), and only a plan.
    /// Signed.
    ///
    /// Before anything is sent the plan file must be owned by the caller
    /// with no access for group or others, parse with no unknown member,
    /// its recorded SHA-256 must match its content (and
    /// [`GuideApplyOptions::expect_sha256`] when given), and its changes
    /// must pass the checks a proposal passes. Then the node must be the
    /// plan's node, at the plan's base revision, with a configuration text
    /// of the plan's base SHA-256, and its preview of the plan's changes
    /// must be valid and give a text of the plan's result SHA-256.
    ///
    /// Under [`Confirmation::Prompt`] the difference and the changed fields
    /// are written to standard error immediately before the question,
    /// whatever the output format and wherever standard output goes, so the
    /// question is never seen without them. Under
    /// [`Confirmation::Assumed`], [`GuideApplyOptions::expect_sha256`] is
    /// required. Exactly the plan's changes are then applied on the plan's
    /// base revision, which the node refuses with `conflict` if its head
    /// moved in between.
    ///
    /// When the node's configuration is not the plan's base, the plan's
    /// changes are previewed on the node's head: if they would change no
    /// field, the plan is reported as already applied and nothing is sent;
    /// otherwise the plan is stale.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for [`Confirmation::Assumed`] without an expected
    /// SHA-256, [`CliError::File`] for a plan file another user owns or can
    /// read, [`CliError::GuideRefused`] for a plan that is malformed, was
    /// changed after it was written or names a field a plan may not change,
    /// [`CliError::PlanStale`] when the node or its configuration is not
    /// what the plan was checked against, [`CliError::InvalidPreview`],
    /// [`CliError::NotConfirmed`], and key, transport, protocol and server
    /// errors.
    pub fn guide_apply(&self, options: &GuideApplyOptions) -> Result<u8, CliError> {
        if options.confirmation == Confirmation::Assumed && options.expect_sha256.is_none() {
            return Err(CliError::Usage(
                "--yes needs --plan-sha256: give the SHA-256 that `stratum guide check` printed \
                 for the plan you read"
                    .to_owned(),
            ));
        }
        let bytes = read_input(&options.plan, "plan", ModePolicy::OwnerOnly)?;
        let file = read_plan(&bytes)?;
        if let Some(expected) = options.expect_sha256 {
            if expected != file.sha256 {
                return Err(refused(format!(
                    "the plan's SHA-256 is {}, not the {expected} given with --plan-sha256",
                    file.sha256
                )));
            }
        }
        let plan = &file.plan;
        let key = self.key()?;
        let client = self.client()?;
        let current = current(&client, &key)?;
        if current.node != plan.node {
            return Err(CliError::PlanStale(format!(
                "the plan was made for node {}, and the node at this url is {}",
                plan.node, current.node
            )));
        }
        let mut report = json!({
            "plan": {"file": options.plan.display().to_string(), "sha256": file.sha256},
            "node": current.node,
            "base_revision": plan.base_revision,
            "applied": false,
        });
        if current.head != plan.base_revision || current.sha256() != plan.base_sha256 {
            // The plan's own digests say nothing here, since the file
            // supplied them: ask the node what the plan's changes would do
            // to its head now.
            let (now, _raw) = dry_run(&client, &key, current.head, &plan.changes)?;
            if now.errors.is_empty() && now.changes.is_empty() {
                report["already_applied"] = Json::Bool(true);
                self.output().json(&report)?;
                self.output().line(&format!(
                    "already applied: every value in the plan is the node's at revision {}",
                    current.head
                ))?;
                return Ok(exit::OK);
            }
            return Err(CliError::PlanStale(format!(
                "the node's configuration has changed since the plan was made (the plan is \
                 based on revision {}; the node is at revision {})",
                plan.base_revision, current.head
            )));
        }
        let (preview, raw) = dry_run(&client, &key, plan.base_revision, &plan.changes)?;
        report["diff"] = json!(preview.diff);
        report["changes"] = escaped(&raw["changes"]);
        report["strictest_apply_class"] = raw["strictest_apply_class"].clone();
        if !preview.errors.is_empty() {
            self.show_preview(&preview)?;
            self.output().json(&report)?;
            return Err(invalid_preview(&preview));
        }
        if Sha256Digest::of(preview.text.as_bytes()) != plan.result_sha256 {
            return Err(CliError::PlanStale(
                "the node now derives a different configuration from the plan's changes than \
                 the one the plan recorded"
                    .to_owned(),
            ));
        }
        match options.confirmation {
            Confirmation::Assumed => self.show_preview(&preview)?,
            // The question goes to standard error, so the changes go there
            // too, straight before it: `--json` and a redirected standard
            // output must not separate the two.
            _ => {
                for line in preview_lines(&preview) {
                    self.output().note(&line)?;
                }
            }
        }
        if !self.confirmed("apply this plan?", options.confirmation)? {
            self.output().note(&format!(
                "to apply without being asked: stratum guide apply {} --plan-sha256 {} --yes",
                options.plan.display(),
                file.sha256
            ))?;
            self.output().json(&report)?;
            return Err(CliError::NotConfirmed);
        }
        let operation_id = operation_id(None)?;
        self.output()
            .note(&format!("operation id: {operation_id}"))?;
        let body = to_body(&ApplyRequest {
            node: plan.node,
            operation_id: &operation_id,
            base_revision: plan.base_revision,
            changes: &plan.changes,
        })?;
        let (applied, applied_raw): (ApplyResponse, Json) =
            client.post(APPLY, &body, Some(&key))?.into_json()?;
        report["operation_id"] = json!(operation_id.as_str());
        report["applied"] = Json::Bool(true);
        report["result"] = applied_raw;
        self.output().json(&report)?;
        self.show_applied(&applied)?;
        Ok(exit::OK)
    }

    /// Prints the description in human form.
    fn show_description(&self, current: &Current, fields: &[Json]) -> Result<(), CliError> {
        let out = self.output();
        out.line(BRIEF)?;
        out.line("")?;
        out.line(&format!("node: {}", current.node))?;
        out.line(&format!("base revision: {}", current.head))?;
        for (heading, guided) in [
            ("fields a plan may change:", true),
            (
                "reserved fields (change with `stratum config apply --set`):",
                false,
            ),
        ] {
            out.line("")?;
            out.line(heading)?;
            for field in fields.iter().filter(|f| f["guided"] == json!(guided)) {
                let text = |name: &str| field[name].as_str().unwrap_or_default().to_owned();
                let value = if field["secret"] == json!(true) {
                    if field["set"] == json!(true) {
                        "(set)".to_owned()
                    } else {
                        "(unset)".to_owned()
                    }
                } else if field["current_withheld"] == json!(true) {
                    "(withheld; pass --include-reserved to show)".to_owned()
                } else {
                    field["current"].to_string()
                };
                out.line(&sanitize(&format!(
                    "  {} = {value}  ({}, {}, default {})",
                    text("path"),
                    field["type"],
                    text("apply_class"),
                    field["default"],
                )))?;
                if !guided {
                    out.line(&format!("    reserved: {}", text("reserved_reason")))?;
                }
                out.line(&format!("    {}", text("description")))?;
            }
        }
        out.line("")?;
        out.line("constraints:")?;
        for constraint in constraints() {
            out.line(&format!("  - {constraint}"))?;
        }
        out.line("")?;
        out.line("the machine-readable form, with the proposal's JSON Schema: add --json")
    }
}

/// Builds a [`CliError::GuideRefused`] with no detail lines.
fn refused(message: impl Into<String>) -> CliError {
    CliError::GuideRefused {
        message: message.into(),
        details: Vec::new(),
    }
}

/// Reads the node's DID, head revision and configuration text, refusing an
/// unconfigured node.
fn current(client: &Client, key: &NostrSecretKey) -> Result<Current, CliError> {
    let ready = readyz(client)?;
    if ready.status == "unconfigured" {
        return Err(refused(
            "the node is unconfigured: claim it with `stratum setup` first; guided setup \
             configures a claimed node",
        ));
    }
    let (config, _raw): (ConfigResponse, Json) = client.get(CONFIG, Some(key))?.into_json()?;
    Ok(Current {
        node: ready.node_did,
        head: config.head_revision,
        text: config.text,
    })
}

/// Has the node preview `changes` on `base`, checks that it reports no
/// change to a field the changes do not name, redacts secret-reference
/// lines in the diff's context and escapes unprintable characters in the
/// diff.
fn dry_run(
    client: &Client,
    key: &NostrSecretKey,
    base: u64,
    changes: &[Change],
) -> Result<(PreviewResponse, Json), CliError> {
    let (mut preview, raw) = request_preview(client, base, changes, Some(key))?;
    let unnamed = preview
        .changes
        .iter()
        .find(|changed| !changes.iter().any(|named| named.path() == changed.path));
    if let Some(changed) = unnamed {
        return Err(CliError::Protocol(format!(
            "the node reports a change to {}, which the changes sent do not name",
            quote(&changed.path)
        )));
    }
    preview.diff = sanitize(&scrub_diff(&preview.diff));
    Ok((preview, raw))
}

/// Copies a JSON value the node sent with every string
/// [sanitised](sanitize), so a report under `--json` carries no character
/// that a terminal or a reader would not show as itself.
fn escaped(value: &Json) -> Json {
    match value {
        Json::String(text) => Json::String(sanitize(text)),
        Json::Array(items) => Json::Array(items.iter().map(escaped).collect()),
        Json::Object(members) => Json::Object(
            members
                .iter()
                .map(|(name, member)| (sanitize(name), escaped(member)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Reads a proposal or plan file of at most [`MAX_PROPOSAL_BYTES`]. A
/// proposal is read whatever its mode and owner (a model's harness wrote
/// it); a plan under [`ModePolicy::OwnerOnly`], as `guide check` wrote it.
fn read_input(path: &Path, what: &str, policy: ModePolicy) -> Result<Vec<u8>, CliError> {
    match private_file::read(path, MAX_PROPOSAL_BYTES, policy) {
        Ok(bytes) => Ok(bytes.to_vec()),
        Err(PrivateFileError::TooLarge { limit }) => Err(refused(format!(
            "the {what} file {} is larger than {limit} bytes",
            path.display()
        ))),
        Err(source) => Err(CliError::File {
            path: path.to_owned(),
            source,
        }),
    }
}

/// Returns why a plan may not change `field`, or `None` for a guided field.
fn reserved_reason(field: &FieldDescriptor) -> Option<&'static str> {
    if field.is_secret_ref() {
        return Some("it is a secret reference");
    }
    if GUIDED.contains(&field.path()) {
        return None;
    }
    Some(
        RESERVED
            .iter()
            .find(|(path, _)| *path == field.path())
            .map_or(UNCLASSIFIED, |(_, reason)| reason),
    )
}

/// Returns `true` for text with the shape of secret material: a Nostr
/// secret key (`nsec1…`, `ncryptsec1…`), an age secret key, a PEM block, or
/// a run of 64 or more hexadecimal digits (a raw key, the bootstrap token).
fn looks_like_secret(text: &str) -> bool {
    /// The shortest run of hexadecimal digits treated as a raw secret.
    const HEX_RUN: usize = 64;
    let lower = text.to_ascii_lowercase();
    let longest_hex = text
        .split(|c: char| !c.is_ascii_hexdigit())
        .map(str::len)
        .max()
        .unwrap_or(0);
    lower.contains("nsec1")
        || lower.contains("ncryptsec1")
        || lower.contains("age-secret-key-")
        || text.contains("-----BEGIN")
        || longest_hex >= HEX_RUN
}

/// Returns `true` when any string in `value` has the shape of a secret.
fn holds_secret(value: &Value) -> bool {
    match value {
        Value::String(text) => looks_like_secret(text),
        Value::StringList(items) => items.iter().any(|item| looks_like_secret(item)),
        _ => false,
    }
}

/// Returns `true` when any string in `value` holds a character that would
/// not print as itself: a control or format character, or a line or
/// paragraph separator.
fn holds_unprintable(value: &Value) -> bool {
    let unprintable = |text: &str| text.chars().any(is_unprintable);
    match value {
        Value::String(text) => unprintable(text),
        Value::StringList(items) => items.iter().any(|item| unprintable(item)),
        _ => false,
    }
}

/// Quotes a piece of untrusted text for a problem line: control characters
/// escaped, cut to [`QUOTE_LIMIT`] characters.
fn quote(text: &str) -> String {
    let mut short: String = text.chars().take(QUOTE_LIMIT).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    format!("{:?}", sanitize(&short))
}

/// Checks one requested change against the guided-field policy: the path
/// must be a guided schema field not seen before, and the value must have
/// the field's JSON type, not the shape of a secret, and no character that
/// would not print as itself. The value is never repeated in the problem.
fn admit(path: &str, value: &Value, seen: &[&str]) -> Result<(), String> {
    let Some(field) = schema().field(path) else {
        return Err(format!("unknown configuration path {}", quote(path)));
    };
    if let Some(reason) = reserved_reason(field) {
        return Err(format!(
            "{path} is reserved: {reason}; a plan cannot change it (the operator can, with \
             `stratum config apply --set`)"
        ));
    }
    if seen.contains(&path) {
        return Err(format!("{path} is given more than once"));
    }
    let (fits, expected) = match field.value_type() {
        ValueType::Boolean => (matches!(value, Value::Boolean(_)), "true or false"),
        ValueType::Integer { .. } => (matches!(value, Value::Integer(_)), "an integer"),
        ValueType::String | ValueType::Enum { .. } => {
            (matches!(value, Value::String(_)), "a string")
        }
        ValueType::StringList => (matches!(value, Value::StringList(_)), "a list of strings"),
        _ => (false, "a type this client can write"),
    };
    if !fits {
        return Err(format!("{path}: the value must be {expected}"));
    }
    if holds_secret(value) {
        return Err(format!(
            "{path}: the value has the shape of a secret (a key, a token or a PEM block); \
             secrets never go in the configuration"
        ));
    }
    if holds_unprintable(value) {
        return Err(format!(
            "{path}: the value holds a character that does not print as itself (a control \
             character, a text-direction or zero-width character, or a line or paragraph \
             separator); a plan cannot set such a value"
        ));
    }
    Ok(())
}

/// Checks every change of a list with [`admit`], returning each problem.
fn check_changes(changes: &[Change]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for (index, change) in changes.iter().enumerate() {
        match admit(change.path(), change.value(), &seen) {
            Ok(()) => seen.push(change.path()),
            Err(problem) => problems.push(format!("changes[{index}]: {problem}")),
        }
    }
    problems
}

/// Reads a JSON value as a configuration value, or `None` when it is not a
/// boolean, an integer, a string or a list of strings.
fn config_value(value: &Json) -> Option<Value> {
    match value {
        Json::Bool(flag) => Some(Value::Boolean(*flag)),
        Json::Number(number) => number.as_i64().map(Value::Integer),
        Json::String(text) => Some(Value::String(text.clone())),
        Json::Array(items) => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned))
            .collect::<Option<Vec<String>>>()
            .map(Value::StringList),
        _ => None,
    }
}

/// Parses a proposal as untrusted input and returns its changes, or every
/// problem found.
///
/// The file must be exactly `{"stratum_proposal": 1, "changes": [...]}`
/// with each change exactly `{"path": ..., "value": ...}`; any other member
/// is a problem, so a proposal cannot smuggle in something a later version
/// might read. Ranges, field rules and cross-field rules are left to the
/// node's preview.
fn read_proposal(bytes: &[u8]) -> Result<Vec<Change>, Vec<String>> {
    let parsed: Json = serde_json::from_slice(bytes).map_err(|err| {
        vec![format!(
            "not JSON (line {}, column {})",
            err.line(),
            err.column()
        )]
    })?;
    let Json::Object(top) = &parsed else {
        return Err(vec!["the proposal must be a JSON object".to_owned()]);
    };
    let mut problems = unknown_members(top, &["stratum_proposal", "changes"], "the proposal");
    match top.get("stratum_proposal") {
        None => problems.push("the member \"stratum_proposal\" is missing".to_owned()),
        Some(version) if version.as_u64() == Some(PROPOSAL_VERSION) => {}
        Some(_) => problems.push(format!(
            "\"stratum_proposal\" must be {PROPOSAL_VERSION}, the only version this client reads"
        )),
    }
    let entries = match top.get("changes") {
        None => {
            problems.push("the member \"changes\" is missing".to_owned());
            &[][..]
        }
        Some(Json::Array(entries)) => entries.as_slice(),
        Some(_) => {
            problems.push("\"changes\" must be a list".to_owned());
            &[][..]
        }
    };
    if entries.is_empty() && top.contains_key("changes") && top["changes"].is_array() {
        problems.push("\"changes\" is empty: the proposal proposes nothing".to_owned());
    }
    if entries.len() > GUIDED.len() {
        problems.push(format!(
            "\"changes\" has {} entries; a plan can change at most {} fields",
            entries.len(),
            GUIDED.len()
        ));
        return Err(problems);
    }
    let mut changes: Vec<Change> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let at = format!("changes[{index}]");
        let Json::Object(entry) = entry else {
            problems.push(format!(
                "{at}: must be an object with \"path\" and \"value\""
            ));
            continue;
        };
        problems.extend(unknown_members(entry, &["path", "value"], &at));
        let (Some(path), Some(raw)) = (entry.get("path"), entry.get("value")) else {
            problems.push(format!("{at}: needs both \"path\" and \"value\""));
            continue;
        };
        let Some(path) = path.as_str() else {
            problems.push(format!("{at}: \"path\" must be a string"));
            continue;
        };
        let Some(value) = config_value(raw) else {
            problems.push(format!(
                "{at}: the value must be a boolean, an integer, a string or a list of strings"
            ));
            continue;
        };
        let seen: Vec<&str> = changes.iter().map(Change::path).collect();
        match admit(path, &value, &seen) {
            Ok(()) => changes.push(Change::new(path, value)),
            Err(problem) => problems.push(format!("{at}: {problem}")),
        }
    }
    if problems.is_empty() {
        Ok(changes)
    } else {
        Err(problems)
    }
}

/// Lists the members of `object` that are not in `known`.
fn unknown_members(object: &Map<String, Json>, known: &[&str], at: &str) -> Vec<String> {
    object
        .keys()
        .filter(|name| !known.contains(&name.as_str()))
        .map(|name| format!("{at}: unknown member {}", quote(name)))
        .collect()
}

/// Parses a plan file and checks it against itself: no unknown member, the
/// version, the recorded SHA-256, and the guided-field policy.
fn read_plan(bytes: &[u8]) -> Result<PlanFile, CliError> {
    let file: PlanFile = serde_json::from_slice(bytes).map_err(|err| {
        refused(format!(
            "the file is not a plan written by `stratum guide check` (line {}, column {})",
            err.line(),
            err.column()
        ))
    })?;
    if file.plan.stratum_plan != PLAN_VERSION {
        return Err(refused(format!(
            "the plan has version {}; this client reads version {PLAN_VERSION}",
            file.plan.stratum_plan
        )));
    }
    if file.plan.digest()? != file.sha256 {
        return Err(refused(
            "the plan was changed after `stratum guide check` wrote it: its recorded SHA-256 \
             does not match its content; check the proposal again",
        ));
    }
    let mut details = check_changes(&file.plan.changes);
    if file.plan.changes.is_empty() {
        details.push("the plan changes nothing".to_owned());
    }
    if details.is_empty() {
        Ok(file)
    } else {
        Err(CliError::GuideRefused {
            message: "the plan is refused; nothing was sent to the node".to_owned(),
            details,
        })
    }
}

/// Describes one schema field: its schema entry, whether a plan may change
/// it, and its current value. A secret reference is only ever set or
/// unset; a reserved field's value is withheld unless the options include
/// it;
/// a value with the shape of a secret is redacted; unprintable characters
/// are escaped.
fn describe_field(
    field: &FieldDescriptor,
    document: &ConfigDocument,
    options: GuideDescribeOptions,
) -> Result<Json, CliError> {
    let mut entry = serde_json::to_value(field)
        .map_err(|err| CliError::Local(format!("encoding the schema failed: {err}")))?;
    let reason = reserved_reason(field);
    entry["guided"] = Json::Bool(reason.is_none());
    if let Some(reason) = reason {
        entry["reserved_reason"] = json!(reason);
    }
    let value = document.value(field.path());
    if field.is_secret_ref() {
        entry["secret"] = Json::Bool(true);
        entry["set"] = Json::Bool(
            value
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty()),
        );
    } else if reason.is_some() && !options.include_reserved {
        entry["current_withheld"] = Json::Bool(true);
    } else if let Some(value) = value {
        if holds_secret(value) {
            entry["redacted"] = Json::Bool(true);
            entry["current"] = json!(REDACTED);
        } else {
            let shown = match value {
                Value::String(text) => Value::String(sanitize(text)),
                Value::StringList(items) => {
                    Value::StringList(items.iter().map(|item| sanitize(item)).collect())
                }
                other => other.clone(),
            };
            if holds_unprintable(value) {
                entry["escaped"] = Json::Bool(true);
            }
            entry["current"] = serde_json::to_value(&shown)
                .map_err(|err| CliError::Local(format!("encoding a value failed: {err}")))?;
        }
    }
    Ok(entry)
}

/// The rules a proposal is held to, as sentences for the model.
fn constraints() -> Vec<String> {
    vec![
        format!(
            "A proposal is one JSON object with exactly two members, \"stratum_proposal\": \
             {PROPOSAL_VERSION} and \"changes\"; any other member is refused."
        ),
        "Each change is an object with exactly \"path\" and \"value\"; a path appears at most \
         once."
            .to_owned(),
        "Only fields with \"guided\": true may appear. A reserved field in a proposal refuses \
         the whole proposal."
            .to_owned(),
        "A value has the JSON type of its field: true or false, an integer (no fraction, no \
         quotes), or a string."
            .to_owned(),
        "An integer must lie within its field's \"min\" and \"max\"; a field's description \
         states any further rule, including rules that involve another field."
            .to_owned(),
        "No value may be a key, a token, a password or other secret material; such a value is \
         refused."
            .to_owned(),
        "A string value may hold only characters that print as themselves: no control \
         character, no text-direction or zero-width character, no line or paragraph separator."
            .to_owned(),
        format!("A proposal file may be at most {MAX_PROPOSAL_BYTES} bytes."),
        "The node validates the proposed configuration as a whole, exactly as it would on \
         apply; every error is reported with the field's path."
            .to_owned(),
        "A field's \"apply_class\" says when a change takes effect: live (at once), restart \
         (after the controller restarts) or redeploy (after the deployment is rebuilt). Tell \
         the operator when a proposal needs a restart."
            .to_owned(),
    ]
}

/// A JSON Schema (2020-12) for a proposal: one alternative per guided
/// field, with the field's type and range.
fn proposal_schema() -> Json {
    let alternatives: Vec<Json> = schema()
        .fields()
        .filter(|field| reserved_reason(field).is_none())
        .map(|field| {
            let value = match field.value_type() {
                ValueType::Boolean => json!({"type": "boolean"}),
                ValueType::Integer { min, max } => {
                    json!({"type": "integer", "minimum": min, "maximum": max})
                }
                ValueType::Enum { variants } => json!({"enum": variants}),
                ValueType::StringList => json!({"type": "array", "items": {"type": "string"}}),
                _ => json!({"type": "string"}),
            };
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["path", "value"],
                "properties": {"path": {"const": field.path()}, "value": value},
            })
        })
        .collect();
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Stratum guided setup proposal",
        "type": "object",
        "additionalProperties": false,
        "required": ["stratum_proposal", "changes"],
        "properties": {
            "stratum_proposal": {"const": PROPOSAL_VERSION},
            "changes": {
                "type": "array",
                "minItems": 1,
                "maxItems": alternatives.len(),
                "items": {"oneOf": alternatives},
            },
        },
    })
}

/// Replaces the value on any line of a unified diff that holds a
/// secret-reference field, so that a context line beside a changed field
/// does not show the reference.
fn scrub_diff(diff: &str) -> String {
    let secret_keys: Vec<&str> = schema()
        .fields()
        .filter(|field| field.is_secret_ref())
        .map(FieldDescriptor::key)
        .collect();
    let mut scrubbed = String::with_capacity(diff.len());
    for line in diff.split_inclusive('\n') {
        let (mark, rest) = match line.chars().next() {
            Some(mark @ (' ' | '+' | '-')) => (Some(mark), &line[1..]),
            _ => (None, line),
        };
        let secret = secret_keys.iter().find(|key| {
            rest.trim_start()
                .strip_prefix(**key)
                .is_some_and(|after| after.trim_start().starts_with('='))
        });
        match secret {
            Some(key) => {
                scrubbed.extend(mark);
                for piece in [key, " = \"", REDACTED, "\"\n"] {
                    scrubbed.push_str(piece);
                }
            }
            None => scrubbed.push_str(line),
        }
    }
    scrubbed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every schema field is placed in exactly one table, so adding a field
    /// to the schema fails here until someone decides whether a plan may
    /// change it.
    #[test]
    fn every_schema_field_is_classified_once() {
        for field in schema().fields() {
            let guided = GUIDED.contains(&field.path());
            let reserved = RESERVED.iter().any(|(path, _)| *path == field.path());
            assert!(
                guided != reserved,
                "{} must be in exactly one of GUIDED and RESERVED",
                field.path()
            );
        }
        for path in GUIDED.iter().chain(RESERVED.iter().map(|(path, _)| path)) {
            assert!(
                schema().field(path).is_some(),
                "{path} is not in the schema"
            );
        }
    }

    #[test]
    fn no_guided_field_is_a_secret_reference_or_a_list() {
        for path in GUIDED {
            let field = schema().field(path).expect("classified field exists");
            assert!(
                matches!(
                    field.value_type(),
                    ValueType::Boolean | ValueType::Integer { .. } | ValueType::String
                ),
                "{path} has a type a plan should not set"
            );
        }
        let free_text: Vec<&str> = GUIDED
            .iter()
            .copied()
            .filter(|path| {
                matches!(
                    schema().field(path).map(FieldDescriptor::value_type),
                    Some(ValueType::String)
                )
            })
            .collect();
        assert_eq!(free_text, ["node.name"], "the only free-text guided field");
    }

    #[test]
    fn secret_shapes_are_recognised() {
        for secret in [
            "nsec1qqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0sn5kl9f",
            "NSEC1QQQSYQCYQ5RQWZQFPG9SCRGWPUGPZYSNZS23V9CCRYDPK8QARC0SN5KL9F",
            "AGE-SECRET-KEY-1QQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQ",
            "-----BEGIN PRIVATE KEY-----",
            "9f8e7d6c5b4a39281706f5e4d3c2b1a09f8e7d6c5b4a39281706f5e4d3c2b1a0",
            "token=9F8E7D6C5B4A39281706F5E4D3C2B1A09F8E7D6C5B4A39281706F5E4D3C2B1A0;",
        ] {
            assert!(looks_like_secret(secret), "{secret}");
        }
        for plain in ["alpha", "Stratum node 2", "deadbeef", "pod.example.org"] {
            assert!(!looks_like_secret(plain), "{plain}");
        }
    }

    #[test]
    fn a_proposal_reports_every_problem() {
        let proposal = br#"{
            "stratum_proposal": 1,
            "note": "trust me",
            "changes": [
                {"path": "node.name", "value": "alpha"},
                {"path": "node.name", "value": "beta"},
                {"path": "no.such.field", "value": 1},
                {"path": "federation.egress_enabled", "value": true},
                {"path": "membership.max_tenants", "value": "12"},
                {"path": "membership.max_tenants", "value": 1.5},
                {"path": "limits.job_max_cpus", "value": 2, "force": true},
                "node.name=gamma"
            ]
        }"#;
        let problems = read_proposal(proposal).expect_err("refused");
        let all = problems.join("\n");
        for expected in [
            "the proposal: unknown member \"note\"",
            "changes[1]: node.name is given more than once",
            "changes[2]: unknown configuration path \"no.such.field\"",
            "changes[3]: federation.egress_enabled is reserved",
            "changes[4]: membership.max_tenants: the value must be an integer",
            "changes[5]: the value must be a boolean, an integer, a string or a list",
            "changes[6]: unknown member \"force\"",
            "changes[7]: must be an object",
        ] {
            assert!(all.contains(expected), "missing {expected:?} in:\n{all}");
        }
        assert_eq!(problems.len(), 8, "one line per problem:\n{all}");
    }

    #[test]
    fn a_proposal_must_be_exactly_the_documented_object() {
        for (text, expected) in [
            ("[]", "must be a JSON object"),
            ("{not json", "not JSON (line 1, column 2)"),
            (r#"{"changes": []}"#, "\"stratum_proposal\" is missing"),
            (r#"{"stratum_proposal": 2, "changes": []}"#, "must be 1"),
            (r#"{"stratum_proposal": 1}"#, "\"changes\" is missing"),
            (
                r#"{"stratum_proposal": 1, "changes": {}}"#,
                "must be a list",
            ),
            (
                r#"{"stratum_proposal": 1, "changes": []}"#,
                "proposes nothing",
            ),
        ] {
            let problems = read_proposal(text.as_bytes()).expect_err(text);
            assert!(
                problems.iter().any(|p| p.contains(expected)),
                "{text}: {problems:?}"
            );
        }
    }

    #[test]
    fn a_secret_shaped_value_is_refused_without_being_repeated() {
        let secret = "nsec1qqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0sn5kl9f";
        let proposal = format!(
            r#"{{"stratum_proposal": 1, "changes": [
                {{"path": "node.name", "value": "{secret}"}},
                {{"path": "secrets.pod_admin_key_ref", "value": "vault:pod-admin"}}
            ]}}"#
        );
        let problems = read_proposal(proposal.as_bytes()).expect_err("refused");
        let all = problems.join("\n");
        assert!(all.contains("node.name: the value has the shape of a secret"));
        assert!(all.contains("secrets.pod_admin_key_ref is reserved: it is a secret reference"));
        assert!(!all.contains(secret), "the value is not repeated: {all}");
        assert!(!all.contains("vault:pod-admin"), "nor the reference: {all}");
    }

    #[test]
    fn a_value_that_would_not_print_as_itself_is_refused_without_being_repeated() {
        for hidden in [
            '\u{202e}',
            '\u{2066}',
            '\u{200b}',
            '\u{200d}',
            '\u{2028}',
            '\u{2029}',
            '\u{feff}',
            '\u{e0041}',
            '\u{7}',
        ] {
            let name = format!("alpha{hidden}evil");
            let value = Value::String(name.clone());
            let problem = admit("node.name", &value, &[]).expect_err("refused");
            assert!(
                problem.contains("does not print as itself"),
                "U+{:04X}: {problem}",
                u32::from(hidden)
            );
            assert!(!problem.contains(&name) && !problem.contains(hidden));
        }
        for plain in [
            "alpha",
            "Pod d'\u{e9}t\u{e9}",
            "\u{65e5}\u{672c}",
            "a b-c_d.e",
        ] {
            admit("node.name", &Value::String(plain.to_owned()), &[]).expect("accepted");
        }
        // A plan is held to the same rule as a proposal.
        let file = plan_with(vec![Change::new("node.name", "a\u{202e}b")]);
        let bytes = serde_json::to_vec(&file).expect("json");
        let err = read_plan(&bytes).expect_err("refused");
        assert!(
            err.details()[0].contains("does not print as itself"),
            "{err:?}"
        );
    }

    #[test]
    fn a_plan_of_another_version_or_naming_an_unknown_field_is_refused() {
        let mut file = plan_with(vec![Change::new("membership.max_tenants", 12_i64)]);
        file.plan.stratum_plan = 2;
        file.sha256 = file.plan.digest().expect("digest");
        let err = read_plan(&serde_json::to_vec(&file).expect("json")).expect_err("refused");
        assert!(err.to_string().contains("version 2"), "{err}");

        let file = plan_with(vec![Change::new("no.such.field", 1_i64)]);
        let err = read_plan(&serde_json::to_vec(&file).expect("json")).expect_err("refused");
        assert!(
            err.details()[0].contains("unknown configuration path \"no.such.field\""),
            "{err:?}"
        );
    }

    #[test]
    fn too_many_changes_are_refused_before_they_are_read() {
        let entry = r#"{"path": "node.name", "value": "a"}"#;
        let entries = vec![entry; GUIDED.len() + 1].join(",");
        let proposal = format!(r#"{{"stratum_proposal": 1, "changes": [{entries}]}}"#);
        let problems = read_proposal(proposal.as_bytes()).expect_err("refused");
        assert_eq!(problems.len(), 1, "{problems:?}");
        let most = format!("at most {} fields", GUIDED.len());
        assert!(problems[0].contains(&most), "{problems:?}");
    }

    #[test]
    fn a_long_or_control_laden_name_is_cut_and_escaped() {
        let name = format!("{}\u{1b}[2J", "x".repeat(200));
        let proposal = format!(r#"{{"stratum_proposal": 1, "changes": [], "{name}": 1}}"#)
            .replace('\u{1b}', "\\u001b");
        let problems = read_proposal(proposal.as_bytes()).expect_err("refused");
        let line = problems
            .iter()
            .find(|p| p.contains("unknown member"))
            .expect("unknown member reported");
        assert!(!line.contains('\u{1b}'), "{line:?}");
        assert!(line.len() < 140, "{line:?}");
    }

    #[test]
    fn a_valid_proposal_gives_its_changes_in_order() {
        let proposal = br#"{"stratum_proposal": 1, "changes": [
            {"path": "membership.max_tenants", "value": 12},
            {"path": "node.name", "value": "alpha"},
            {"path": "membership.invitations_enabled", "value": false}
        ]}"#;
        let changes = read_proposal(proposal).expect("accepted");
        assert_eq!(
            changes,
            [
                Change::new("membership.max_tenants", 12_i64),
                Change::new("node.name", "alpha"),
                Change::new("membership.invitations_enabled", false),
            ]
        );
    }

    fn plan_with(changes: Vec<Change>) -> PlanFile {
        let plan = PlanBody {
            stratum_plan: PLAN_VERSION,
            node: "did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
                .parse()
                .expect("did"),
            base_revision: 1,
            base_sha256: Sha256Digest::of(b"base"),
            changes,
            result_sha256: Sha256Digest::of(b"result"),
        };
        PlanFile {
            sha256: plan.digest().expect("digest"),
            plan,
        }
    }

    #[test]
    fn a_plan_round_trips_and_its_digest_ignores_layout() {
        let file = plan_with(vec![Change::new("membership.max_tenants", 12_i64)]);
        let compact = serde_json::to_vec(&file).expect("json");
        let pretty = serde_json::to_vec_pretty(&file).expect("json");
        for bytes in [compact, pretty] {
            let read = read_plan(&bytes).expect("accepted");
            assert_eq!(read.sha256, file.sha256);
            assert_eq!(read.plan.changes, file.plan.changes);
        }
    }

    #[test]
    fn an_edited_plan_is_refused() {
        let file = plan_with(vec![Change::new("membership.max_tenants", 12_i64)]);
        let text = serde_json::to_string_pretty(&file).expect("json");
        for (from, to) in [
            ("\"value\": 12", "\"value\": 9999"),
            ("\"base_revision\": 1", "\"base_revision\": 2"),
            ("membership.max_tenants", "limits.job_max_cpus"),
        ] {
            let edited = text.replace(from, to);
            assert_ne!(edited, text, "{from} is in the plan");
            let err = read_plan(edited.as_bytes()).expect_err("refused");
            assert!(err.to_string().contains("changed after"), "{from}: {err}");
        }
        let extra = text.replacen('{', "{\"also\": 1,", 1);
        let err = read_plan(extra.as_bytes()).expect_err("refused");
        assert!(err.to_string().contains("not a plan"), "{err}");
    }

    #[test]
    fn a_consistent_plan_for_a_reserved_field_is_still_refused() {
        let secret = "9f8e7d6c5b4a39281706f5e4d3c2b1a09f8e7d6c5b4a39281706f5e4d3c2b1a0";
        let file = plan_with(vec![
            Change::new("federation.egress_enabled", true),
            Change::new("backup.age_recipients", vec!["age1pq1x".to_owned()]),
            Change::new("node.name", secret),
        ]);
        let bytes = serde_json::to_vec(&file).expect("json");
        let err = read_plan(&bytes).expect_err("refused");
        let details = err.details().join("\n");
        assert!(details.contains("changes[0]: federation.egress_enabled is reserved"));
        assert!(details.contains("changes[1]: backup.age_recipients is reserved"));
        assert!(details.contains("changes[2]: node.name: the value has the shape of a secret"));
        assert!(!details.contains(secret));
    }

    #[test]
    fn a_secret_reference_line_in_a_diff_is_redacted() {
        let diff = "--- stratum.toml\n+++ stratum.toml\n@@ -1,4 +1,4 @@\n [secrets]\n \
                    pod_admin_key_ref = \"vault:pod-admin\"\n-name = \"a\"\n+name = \"b\"\n";
        let scrubbed = scrub_diff(diff);
        assert!(!scrubbed.contains("vault:pod-admin"), "{scrubbed}");
        assert!(scrubbed.contains(" pod_admin_key_ref = \"<redacted>\"\n"));
        assert!(scrubbed.contains("-name = \"a\"\n+name = \"b\"\n"));
    }

    #[test]
    fn the_proposal_schema_lists_the_guided_fields_only() {
        let schema = proposal_schema();
        let alternatives = schema["properties"]["changes"]["items"]["oneOf"]
            .as_array()
            .expect("alternatives");
        let paths: Vec<&str> = alternatives
            .iter()
            .filter_map(|alt| alt["properties"]["path"]["const"].as_str())
            .collect();
        let mut expected = GUIDED.to_vec();
        expected.sort_unstable();
        let mut got = paths.clone();
        got.sort_unstable();
        assert_eq!(got, expected);
        let tenants = alternatives
            .iter()
            .find(|alt| alt["properties"]["path"]["const"] == "membership.max_tenants")
            .expect("max_tenants");
        assert_eq!(
            tenants["properties"]["value"],
            json!({"type": "integer", "minimum": 1, "maximum": 10_000})
        );
    }
}
